//! One NVIDIA GPU: its `nv_state_t`, probe and start (Linux: nv-pci.c
//! `nv_pci_probe` and nv.c `nv_start_device`), interrupts, and the per-GPU
//! `nv_*` queries.

use crate::bindings::*;
use crate::host::{host, PciAddr};
use crate::os::mem::heap_new;
use crate::status::*;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use crate::kms;

/// Glimmer's side of a GPU (Linux: `nv_linux_state_t`). `nv_state_t.os_state`
/// points here.
pub struct Gpu {
    pub nv: *mut nv_state_t,
    pub pci: PciAddr,
    pub minor: u32,
    pub irq: Option<u32>,
    /// `nv_dma_device_t` the RM hands back to the nv_dma_* calls.
    pub dma_dev: *mut nv_dma_device_t,
    pub dma_bits: AtomicU32,
    pub bh_pending: AtomicBool,
    pub bh_unlocked_pending: AtomicBool,
    pub started: bool,
    /// Open references (Linux `nvl->usage_count`): files and kernel clients.
    pub users: AtomicU32,
}

unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

/// What `nv_dma_device_t` points at (opaque to the RM).
#[repr(C)]
pub struct DmaDev {
    pub gpu: *mut Gpu,
}

static mut GPUS: Vec<&'static mut Gpu> = Vec::new();

/// All probed GPUs, in probe order (minor number = index).
pub fn gpus() -> &'static [&'static mut Gpu] {
    #[allow(static_mut_refs)]
    unsafe {
        &GPUS
    }
}

pub(crate) fn gpus_mut() -> &'static mut Vec<&'static mut Gpu> {
    #[allow(static_mut_refs)]
    unsafe {
        &mut GPUS
    }
}

pub fn gpu_of(nv: *mut nv_state_t) -> Option<&'static mut Gpu> {
    if nv.is_null() {
        return None;
    }
    let os = unsafe { (*nv).os_state } as *mut Gpu;
    if os.is_null() { None } else { Some(unsafe { &mut *os }) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeError {
    NotNvidia,
    NotSupported,
    NoBar0,
    NoMemory,
    Locks,
    PrivateState,
    NoInterrupt,
    InitAdapter,
}

// PCI config space offsets.
const PCI_COMMAND: u16 = 0x04;
const PCI_CLASS_REV: u16 = 0x08;
const PCI_HEADER_TYPE: u16 = 0x0e;
const PCI_SUBSYS: u16 = 0x2c;
const PCI_ROM: u16 = 0x30;
const PCI_INTERRUPT_LINE: u16 = 0x3c;
const CMD_MEMORY: u32 = 1 << 1;
const CMD_MASTER: u32 = 1 << 2;

/// A memory BAR: config offset, physical address, size.
#[derive(Clone, Copy, Debug)]
pub struct Bar {
    pub cfg_offset: u32,
    pub addr: u64,
    pub size: u64,
}

/// Read and size the memory BARs (in order, 64-bit BARs counted once), as
/// Linux's PCI core does: write all-ones with decoding off, read back.
pub fn memory_bars(a: PciAddr) -> Vec<Bar> {
    let h = host();
    let cmd = h.pci_read(a, PCI_COMMAND, 2);
    h.pci_write(a, PCI_COMMAND, 2, cmd & !(CMD_MEMORY | 1));
    let mut bars = Vec::new();
    let mut i = 0u16;
    while i < 6 {
        let off = 0x10 + i * 4;
        let lo = h.pci_read(a, off, 4);
        if lo & 1 != 0 {
            i += 1; // I/O BAR
            continue;
        }
        let is64 = (lo >> 1) & 3 == 2;
        h.pci_write(a, off, 4, !0);
        let lo_mask = h.pci_read(a, off, 4) & !0xf;
        h.pci_write(a, off, 4, lo);
        let (addr, mask) = if is64 {
            let hi = h.pci_read(a, off + 4, 4);
            h.pci_write(a, off + 4, 4, !0);
            let hi_mask = h.pci_read(a, off + 4, 4);
            h.pci_write(a, off + 4, 4, hi);
            (((hi as u64) << 32) | (lo & !0xf) as u64, ((hi_mask as u64) << 32) | lo_mask as u64)
        } else {
            ((lo & !0xf) as u64, 0xffff_ffff_0000_0000 | lo_mask as u64)
        };
        let size = if mask == 0 || mask == 0xffff_ffff_0000_0000 { 0 } else { (!mask).wrapping_add(1) };
        if size != 0 {
            bars.push(Bar { cfg_offset: off as u32, addr, size });
        }
        i += if is64 { 2 } else { 1 };
    }
    h.pci_write(a, PCI_COMMAND, 2, cmd);
    bars
}

/// Probe one PCI function (Linux: nv_pci_probe). On success the GPU is
/// registered and its RM private state exists; call [`start`] to bring it up.
pub fn probe(a: PciAddr) -> Result<&'static mut Gpu, ProbeError> {
    let h = host();
    let id = h.pci_read(a, 0, 4);
    if id as u16 != 0x10de {
        return Err(ProbeError::NotNvidia);
    }
    let class = h.pci_read(a, PCI_CLASS_REV, 4) >> 8;
    let header = h.pci_read(a, PCI_HEADER_TYPE, 1) & 0x7f;
    if header != 0 || (class >> 16) != 0x03 {
        return Err(ProbeError::NotNvidia); // not a display controller
    }
    let sub = h.pci_read(a, PCI_SUBSYS, 4);
    unsafe {
        // Linux checks this first, before touching anything else.
        if rm_is_supported_pci_device(
            ((class >> 16) & 0xff) as NvU8,
            ((class >> 8) & 0xff) as NvU8,
            id as NvU16,
            (id >> 16) as NvU16,
            (sub >> 16) as NvU16,
            sub as NvU16,
            0,
        ) == 0
        {
            crate::nvlog!("{:04x}:{:02x}:{:02x}.{} {:04x} is a legacy GPU the open driver does not support",
                a.segment, a.bus, a.device, a.function, id >> 16);
            return Err(ProbeError::NotSupported);
        }
    }
    let bars = memory_bars(a);
    if bars.is_empty() || bars[0].addr == 0 {
        return Err(ProbeError::NoBar0);
    }
    // pci_enable_device + pci_set_master.
    let cmd = h.pci_read(a, PCI_COMMAND, 2);
    h.pci_write(a, PCI_COMMAND, 2, cmd | CMD_MEMORY | CMD_MASTER);

    unsafe {
        let nv = heap_new::<nv_state_t>();
        let dma_dev = heap_new::<DmaDev>() as *mut nv_dma_device_t;
        if nv.is_null() || dma_dev.is_null() {
            return Err(ProbeError::NoMemory);
        }
        let minor = gpus().len() as u32;
        let gpu: &'static mut Gpu = Box::leak(Box::new(Gpu {
            nv,
            pci: a,
            minor,
            irq: None,
            dma_dev,
            dma_bits: AtomicU32::new(64),
            bh_pending: AtomicBool::new(false),
            bh_unlocked_pending: AtomicBool::new(false),
            started: false,
            users: AtomicU32::new(0),
        }));
        (*(dma_dev as *mut DmaDev)).gpu = gpu as *mut Gpu;
        let n = &mut *nv;
        let vb = b"??.??.??.??.??\0";
        core::ptr::copy_nonoverlapping(vb.as_ptr() as *const i8, n.cached_gpu_info.vbios_version.as_mut_ptr(), 15);
        n.os_state = gpu as *mut Gpu as *mut c_void;
        n.handle = crate::os::pci::pci_handle(a);
        n.dma_dev = dma_dev;
        n.pci_info.domain = a.segment as NvU32;
        n.pci_info.bus = a.bus;
        n.pci_info.slot = a.device;
        n.pci_info.function = a.function;
        n.pci_info.vendor_id = id as NvU16;
        n.pci_info.device_id = (id >> 16) as NvU16;
        n.subsystem_vendor = sub as NvU16;
        n.subsystem_id = (sub >> 16) as NvU16;
        n.cpu_numa_node_id = -1;
        n.dma_mask = !0;
        // Config space snapshot (the RM restores it after resets).
        for i in 0..16 {
            n.pci_cfg_space[i] = h.pci_read(a, (i * 4) as u16, 4);
        }
        // BAR0 = registers, then FB (BAR1) and instance memory (BAR3).
        for (j, b) in bars.iter().take(NV_GPU_NUM_BARS as usize).enumerate() {
            n.bars[j].offset = b.cfg_offset;
            n.bars[j].cpu_address = b.addr;
            n.bars[j].size = b.size;
        }
        n.regs = &mut n.bars[NV_GPU_BAR_INDEX_REGS as usize];
        n.fb = &mut n.bars[NV_GPU_BAR_INDEX_FB as usize];
        n.interrupt_line = h.pci_read(a, PCI_INTERRUPT_LINE, 1) & 0xff;
        // The primary VGA device has a shadowed ROM at 0xC0000 (Linux:
        // IORESOURCE_ROM_SHADOW). With UEFI GOP the GPU that owns the boot
        // framebuffer is the console device.
        n.primary_vga = 0;
        if let Some(fb) = h.boot_framebuffer() {
            for b in &bars {
                if fb.phys >= b.addr && fb.phys < b.addr + b.size {
                    n.console_device = 1;
                    n.primary_vga = 1;
                }
            }
        }
        let _ = PCI_ROM;

        if rm_init_event_locks(core::ptr::null_mut(), nv) == 0 {
            return Err(ProbeError::Locks);
        }
        let st = rm_is_supported_device(core::ptr::null_mut(), nv);
        if st != NV_OK {
            crate::nvlog!("rm_is_supported_device: {:#x}", st);
            return Err(ProbeError::NotSupported);
        }
        if rm_init_private_state(core::ptr::null_mut(), nv) == 0 {
            return Err(ProbeError::PrivateState);
        }
        rm_get_gpu_uuid_raw(core::ptr::null_mut(), nv);
        rm_set_rm_firmware_requested(core::ptr::null_mut(), nv);

        let gp = gpu as *mut Gpu;
        #[allow(static_mut_refs)]
        GPUS.push(gpu);
        crate::nvlog!(
            "GPU {:04x}:{:02x}:{:02x}.{} [{:04x}:{:04x}] BAR0 {:#x} ({} MiB), BAR1 {:#x} ({} MiB)",
            a.segment, a.bus, a.device, a.function, id as u16, id >> 16,
            n.bars[0].cpu_address, n.bars[0].size >> 20, n.bars[1].cpu_address, n.bars[1].size >> 20
        );
        kms::register_gpu(kms::Gpu {
            gpu_id: n.gpu_id,
            pci: a,
            os_device: gp as *mut c_void,
            is_soc_display: false,
            open: dev_get,
            close: dev_put,
        });
        Ok(&mut *gp)
    }
}

// ------------------------------------------------------- opening a device

/// Linux `nv_open_device`: start the GPU on first use, then count the user.
/// Glimmer keeps a started GPU running when the last user leaves (as Linux
/// does in persistence mode), so `close_device` only drops the count.
pub fn open_device(gpu: &'static mut Gpu) -> Result<(), ProbeError> {
    let nv = gpu.nv;
    if unsafe { (*nv).flags } & NV_FLAG_EXCLUDE as i32 != 0 {
        return Err(ProbeError::NotSupported);
    }
    let gp = gpu as *mut Gpu;
    if !unsafe { (*gp).started } {
        start(unsafe { &mut *gp })?;
    } else if unsafe { rm_is_device_sequestered(core::ptr::null_mut(), nv) } != 0 {
        return Err(ProbeError::NotSupported);
    }
    unsafe { (*gp).users.fetch_add(1, AcqRel) };
    Ok(())
}

pub fn close_device(gpu: &Gpu) {
    let _ = gpu.users.try_update(AcqRel, Acquire, |u| u.checked_sub(1));
}

pub fn by_gpu_id(gpu_id: u32) -> Option<&'static mut Gpu> {
    let g = gpus_mut().iter_mut().find(|g| unsafe { (*g.nv).gpu_id } == gpu_id)?;
    Some(unsafe { &mut *(*g as *mut Gpu) })
}

/// Linux `nvidia_dev_get`: a kernel client (the display core) opens a GPU.
pub unsafe fn dev_get(gpu_id: u32, reset_aware: bool) -> bool {
    let Some(gpu) = by_gpu_id(gpu_id) else { return false };
    let nv = gpu.nv;
    if open_device(gpu).is_err() {
        return false;
    }
    if !reset_aware {
        unsafe { rm_set_external_kernel_client_count(core::ptr::null_mut(), nv, 1) };
    }
    true
}

/// Linux `nvidia_dev_put`.
pub unsafe fn dev_put(gpu_id: u32, reset_aware: bool) {
    let Some(gpu) = by_gpu_id(gpu_id) else { return };
    close_device(gpu);
    if !reset_aware {
        unsafe { rm_set_external_kernel_client_count(core::ptr::null_mut(), gpu.nv, 0) };
    }
}

// ------------------------------------------------------------- interrupts

unsafe extern "C" fn isr(arg: *mut c_void) -> bool {
    let gpu = unsafe { &*(arg as *const Gpu) };
    let nv = gpu.nv;
    let mut faults: NvU32 = 0;
    let mut need_bh: NvU32 = 0;
    unsafe {
        rm_gpu_handle_mmu_faults(core::ptr::null_mut(), nv, &mut faults);
        let handled = rm_isr(core::ptr::null_mut(), nv, &mut need_bh) != 0;
        if need_bh != 0 {
            if !gpu.bh_pending.swap(true, AcqRel) {
                crate::os::work::defer(bottom_half, arg);
            }
        } else if faults != 0 && !gpu.bh_unlocked_pending.swap(true, AcqRel) {
            crate::os::work::defer(bottom_half_unlocked, arg);
        }
        handled || faults != 0
    }
}

unsafe fn bottom_half(arg: *mut c_void) {
    let gpu = unsafe { &*(arg as *const Gpu) };
    gpu.bh_pending.store(false, Release);
    unsafe { rm_isr_bh(core::ptr::null_mut(), gpu.nv) };
}

unsafe fn bottom_half_unlocked(arg: *mut c_void) {
    let gpu = unsafe { &*(arg as *const Gpu) };
    gpu.bh_unlocked_pending.store(false, Release);
    unsafe { rm_isr_bh_unlocked(core::ptr::null_mut(), gpu.nv) };
}

/// Bring a probed GPU up (Linux: nv_start_device): interrupts, then
/// rm_init_adapter, which boots the GSP firmware and initializes the chip.
pub fn start(gpu: &'static mut Gpu) -> Result<(), ProbeError> {
    if gpu.started {
        return Ok(());
    }
    let nv = gpu.nv;
    let h = host();
    unsafe {
        let arg = gpu as *mut Gpu as *mut c_void;
        gpu.irq = h.request_irq(gpu.pci, isr, arg);
        match gpu.irq {
            // The host chooses MSI when the device has it.
            Some(_) => (*nv).flags |= NV_FLAG_USES_MSI as i32,
            None => {
                crate::nvlog!("no interrupt for the GPU; continuing with polling only");
            }
        }
        if rm_init_adapter(core::ptr::null_mut(), nv) == 0 {
            crate::nvlog!("rm_init_adapter failed");
            if let Some(irq) = gpu.irq.take() {
                h.free_irq(irq);
            }
            return Err(ProbeError::InitAdapter);
        }
        rm_get_gpu_uuid_raw(core::ptr::null_mut(), nv);
        (*nv).flags |= NV_FLAG_INITIALIZED as i32;
        rm_request_dnotifier_state(core::ptr::null_mut(), nv);
        rm_unref_dynamic_power(core::ptr::null_mut(), nv, nv_dynamic_power_mode_t_NV_DYNAMIC_PM_FINE);
    }
    gpu.started = true;
    let name = unsafe {
        let n = &*nv;
        crate::os::mem::c_str(rm_get_device_name(n.pci_info.device_id, n.subsystem_vendor, n.subsystem_id))
    };
    crate::nvlog!("GPU {} started: {}", gpu.minor, name);
    Ok(())
}

/// Run the ISR by hand (for a host without interrupts yet, from poll).
pub fn service_interrupts() {
    for g in gpus() {
        if g.started && g.irq.is_none() {
            unsafe { isr(*g as *const Gpu as *mut c_void) };
        }
    }
}

// ------------------------------------------------------------ nv_ exports

#[unsafe(no_mangle)]
pub extern "C" fn nv_get_adapter_state(domain: NvU32, bus: NvU8, slot: NvU8) -> *mut nv_state_t {
    for g in gpus() {
        if g.pci.segment as u32 == domain && g.pci.bus == bus && g.pci.device == slot {
            return g.nv;
        }
    }
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_get_ctl_state() -> *mut nv_state_t {
    crate::driver::ctl_state()
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_get_dev_minor(nv: *mut nv_state_t) -> NvU32 {
    gpu_of(nv).map_or(!0, |g| g.minor)
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_is_gpu_accessible(_nv: *mut nv_state_t) -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_match_gpu_os_info(nv: *mut nv_state_t, os_info: *mut c_void) -> NvBool {
    gpu_of(nv).is_some_and(|g| g as *mut Gpu as *mut c_void == os_info) as NvBool
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_set_dma_address_size(nv: *mut nv_state_t, bits: NvU32) {
    if let Some(g) = gpu_of(nv) {
        g.dma_bits.store(bits, Relaxed);
        unsafe { (*nv).dma_mask = if bits >= 64 { !0 } else { (1u64 << bits) - 1 } };
    }
}

/// No IOMMU: DMA addresses are physical addresses.
#[unsafe(no_mangle)]
pub extern "C" fn nv_requires_dma_remap(_nv: *mut nv_state_t) -> NvBool {
    0
}

/// The firmware's framebuffer, so the RM keeps the boot console intact in
/// video memory until a display driver takes over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_get_screen_info(
    nv: *mut nv_state_t,
    phys: *mut NvU64,
    width: *mut NvU32,
    height: *mut NvU32,
    depth: *mut NvU32,
    pitch: *mut NvU32,
    size: *mut NvU64,
) {
    unsafe {
        *phys = 0;
        *width = 0;
        *height = 0;
        *depth = 0;
        *pitch = 0;
        *size = 0;
        let Some(fb) = host().boot_framebuffer() else { return };
        // Only if it lives in one of this GPU's BARs (NV_IS_CONSOLE_MAPPED).
        let n = &*nv;
        let mapped = n.bars.iter().any(|b| b.size != 0 && fb.phys >= b.cpu_address && fb.phys < b.cpu_address + b.size);
        if !mapped {
            return;
        }
        *phys = fb.phys;
        *width = fb.width;
        *height = fb.height;
        *depth = fb.depth;
        *pitch = fb.pitch;
        *size = fb.size;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_get_updated_emu_seg(start: *mut NvU32, end: *mut NvU32) {
    // Legacy VGA BIOS emulation window (0xC0000-0xFFFFF), as on Linux x86.
    unsafe {
        *start = 0xc0000;
        *end = 0xfffff;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_get_device_memory_config(
    _nv: *mut nv_state_t,
    _a: *mut NvU64,
    _b: *mut NvU64,
    _c: *mut NvU64,
    _d: *mut NvU64,
    _e: *mut NvU32,
    _f: *mut NvS32,
) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED // coherent (Grace) memory only
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_get_egm_info(_nv: *mut nv_state_t, _a: *mut NvU64, _b: *mut NvU64, _c: *mut NvS32) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_get_carveout_info(_a: *mut NvU64, _b: *mut NvU64) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_pci_read_gpu_pdi_from_dvsec(_nv: *mut nv_state_t, _pdi: *mut NvU64) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_get_current_irq_priv_data(_nv: *mut nv_state_t, data: *mut NvU32) -> NV_STATUS {
    unsafe { *data = 0 };
    NV_OK
}

// Power management: Glimmer keeps the GPU powered (no runtime D3).
#[unsafe(no_mangle)]
pub extern "C" fn nv_dynamic_power_available(_nv: *mut nv_state_t) -> NvBool {
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_indicate_idle(_nv: *mut nv_state_t) -> NV_STATUS {
    NV_OK
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_indicate_not_idle(_nv: *mut nv_state_t) -> NV_STATUS {
    NV_OK
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_idle_holdoff(_nv: *mut nv_state_t) {}
#[unsafe(no_mangle)]
pub extern "C" fn nv_audio_dynamic_power(_nv: *mut nv_state_t) {}
#[unsafe(no_mangle)]
pub extern "C" fn nv_allow_runtime_suspend(_nv: *mut nv_state_t) {}
#[unsafe(no_mangle)]
pub extern "C" fn nv_disallow_runtime_suspend(_nv: *mut nv_state_t) {}

// Mappings of the GPU into processes: revocation is a no-op until user
// processes map GPU memory (CUDA), which `rmapi` will track.
#[unsafe(no_mangle)]
pub extern "C" fn nv_revoke_gpu_mappings(_nv: *mut nv_state_t) -> NV_STATUS {
    NV_OK
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_acquire_mmap_lock(_nv: *mut nv_state_t) {}
#[unsafe(no_mangle)]
pub extern "C" fn nv_release_mmap_lock(_nv: *mut nv_state_t) {}
#[unsafe(no_mangle)]
pub extern "C" fn nv_get_all_mappings_revoked_locked(_nv: *mut nv_state_t) -> NvBool {
    1
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_set_safe_to_mmap_locked(_nv: *mut nv_state_t, _safe: NvBool) {}

/// UVM bottom half: there is no nvidia-uvm; CUDA's UVM replacement lives
/// in linux-abi and polls its own fault buffers.
#[unsafe(no_mangle)]
pub extern "C" fn nv_schedule_uvm_isr(_nv: *mut nv_state_t) {}
