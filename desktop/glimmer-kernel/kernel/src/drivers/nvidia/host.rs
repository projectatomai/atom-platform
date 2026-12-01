//! `nvidia_glue::Host` on the Glimmer kernel: everything NVIDIA's resource
//! manager asks of the OS, answered with `kapi` and `pci`.
//!
//! State lives in statics (the host itself is a unit struct), so one
//! `static HOST: KernelHost` serves every GPU.

use crate::kapi::mem::{self, Cache as KCache, PAGE};
use crate::kapi::sync::SpinLock;
use crate::kapi::{irq, modules, time, work};
use crate::pci::Device;
use alloc::vec::Vec;
use boot_abi::{BootInfo, KERNEL_BASE, PHYS_OFFSET};
use core::arch::asm;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering::*};
use nvidia_glue::host::IrqHandler;
use nvidia_glue::{BootFramebuffer, Cache, Host, PciAddr, PhysBlock};

pub struct KernelHost;

pub static HOST: KernelHost = KernelHost;

// ------------------------------------------------------------ boot state

static BOOT_INFO: AtomicPtr<BootInfo> = AtomicPtr::new(core::ptr::null_mut());
/// Every PCI function the kernel found (recorded as `probe` sees them).
static DEVICES: SpinLock<Vec<Device>> = SpinLock::new(Vec::new());

/// Give the host the loader's hand-off (ACPI, framebuffer). Optional: the
/// RM starts without it; only `acpi_rsdp` and `boot_framebuffer` need it.
pub fn set_boot_info(info: &'static BootInfo) {
    BOOT_INFO.store(info as *const _ as *mut _, Release);
}

fn boot_info() -> Option<&'static BootInfo> {
    unsafe { BOOT_INFO.load(Acquire).as_ref() }
}

/// Remember a PCI function so config-space calls can reach it.
pub fn add_device(d: &Device) {
    let mut v = DEVICES.lock();
    if !v.iter().any(|x| same(x, d)) {
        v.push(*d);
    }
}

/// Every NVIDIA display-class PCI function seen so far.
pub fn nvidia_gpus() -> Vec<PciAddr> {
    DEVICES
        .lock()
        .iter()
        .filter(|d| d.vendor == 0x10de && d.class == 0x03)
        .map(|d| PciAddr { segment: d.seg, bus: d.bus, device: d.dev, function: d.func })
        .collect()
}

fn same(a: &Device, b: &Device) -> bool {
    (a.seg, a.bus, a.dev, a.func) == (b.seg, b.bus, b.dev, b.func)
}

fn device(a: PciAddr) -> Option<Device> {
    DEVICES.lock().iter().find(|d| (d.seg, d.bus, d.dev, d.func) == (a.segment, a.bus, a.device, a.function)).copied()
}

// ------------------------------------------------------------ CPU helpers

fn rflags() -> u64 {
    let f: u64;
    unsafe { asm!("pushfq; pop {}", out(reg) f, options(nomem, preserves_flags)) };
    f
}
const IF: u64 = 1 << 9;

/// Depth of NVIDIA interrupt handlers running (one CPU for now).
static IN_IRQ: AtomicUsize = AtomicUsize::new(0);

fn rdrand64() -> Option<u64> {
    static HAS: AtomicUsize = AtomicUsize::new(2); // 2 = not checked yet
    if HAS.load(Relaxed) == 2 {
        let ecx = core::arch::x86_64::__cpuid(1).ecx;
        HAS.store((ecx >> 30 & 1) as usize, Relaxed);
    }
    if HAS.load(Relaxed) == 0 {
        return None;
    }
    for _ in 0..10 {
        let (v, ok): (u64, u8);
        unsafe { asm!("rdrand {v}", "setc {ok}", v = out(reg) v, ok = out(reg_byte) ok, options(nomem, nostack)) };
        if ok != 0 {
            return Some(v);
        }
    }
    None
}

/// Translate any mapped kernel virtual address by walking the live page
/// tables (direct map, heap, kernel image, MMIO mappings).
fn walk(v: u64) -> u64 {
    let cr3: u64;
    unsafe { asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags)) };
    let addr = 0x000f_ffff_ffff_f000u64;
    let mut t = cr3 & addr;
    for (level, shift) in [(4, 39u64), (3, 30), (2, 21), (1, 12)] {
        let e = unsafe { *((t + PHYS_OFFSET + (v >> shift & 511) * 8) as *const u64) };
        if e & 1 == 0 {
            return 0;
        }
        if level == 1 || (level < 4 && e & 0x80 != 0) {
            let mask = (1u64 << shift) - 1;
            return (e & addr & !mask) | (v & mask);
        }
        t = e & addr;
    }
    0
}

// ------------------------------------------------------------ deferred poll

/// A `driver::poll` run is already queued on the worker.
static POLL_QUEUED: AtomicBool = AtomicBool::new(false);
/// The one pending poll timer: (deadline ns, generation, kapi timer id).
static POLL_TIMER: SpinLock<Option<(u64, u64, work::TimerId)>> = SpinLock::new(None);
static TIMER_GEN: AtomicU64 = AtomicU64::new(1);

fn run_poll(_: usize) {
    POLL_QUEUED.store(false, SeqCst);
    nvidia_glue::driver::poll();
}

fn timer_fired(generation: usize) {
    {
        let mut t = POLL_TIMER.lock();
        if matches!(*t, Some((_, g, _)) if g == generation as u64) {
            *t = None;
        }
    }
    nvidia_glue::driver::poll();
}

// ------------------------------------------------------------ interrupts

#[derive(Clone, Copy)]
struct IrqSlot {
    vector: u8,
    dev: Option<Device>,
    handler: Option<IrqHandler>,
    arg: usize,
}
const NO_SLOT: IrqSlot = IrqSlot { vector: 0, dev: None, handler: None, arg: 0 };
static IRQS: SpinLock<[IrqSlot; 16]> = SpinLock::new([NO_SLOT; 16]);

fn irq_entry(slot: usize) {
    let s = IRQS.lock()[slot];
    if let Some(h) = s.handler {
        IN_IRQ.fetch_add(1, SeqCst);
        unsafe { h(s.arg as *mut c_void) };
        IN_IRQ.fetch_sub(1, SeqCst);
    }
}

// ------------------------------------------------------------ the host

impl Host for KernelHost {
    fn log(&self, line: &str) {
        crate::log!("{}", line);
    }

    fn alloc_contig(&self, pages: usize, below_4g: bool) -> Option<PhysBlock> {
        let pages = pages.max(1) as u64;
        let mut rejected: [(u64, u64); 8] = [(0, 0); 8];
        let mut nrej = 0;
        // kapi has no "below 4 GiB" allocator yet: take blocks until one
        // fits, then give the misses back.
        let found = loop {
            match mem::alloc_frames(pages, PAGE) {
                Some(p) if below_4g && p + pages * PAGE > 1 << 32 => {
                    if nrej == rejected.len() {
                        mem::free_frames(p, pages);
                        break None;
                    }
                    rejected[nrej] = (p, pages);
                    nrej += 1;
                }
                r => break r,
            }
        };
        for &(p, n) in &rejected[..nrej] {
            mem::free_frames(p, n);
        }
        let phys = found?;
        let virt = mem::phys_to_virt(phys) as *mut u8;
        unsafe { core::ptr::write_bytes(virt, 0, (pages * PAGE) as usize) };
        Some(PhysBlock { virt, phys })
    }

    fn free_contig(&self, block: PhysBlock, pages: usize) {
        mem::free_frames(block.phys, pages.max(1) as u64);
    }

    fn virt_to_phys(&self, virt: *const u8) -> u64 {
        let v = virt as u64;
        if (PHYS_OFFSET..KERNEL_BASE).contains(&v) && v - PHYS_OFFSET < 1 << 46 {
            return mem::virt_to_phys(v);
        }
        walk(v)
    }

    fn map_phys(&self, phys: u64, size: u64, cache: Cache) -> *mut u8 {
        let c = match cache {
            Cache::Uncached => KCache::Uncached,
            Cache::WriteCombined => KCache::WriteCombining,
            Cache::WriteBack => KCache::WriteBack,
        };
        mem::map_mmio(phys, size.max(1), c) as *mut u8
    }

    fn unmap_phys(&self, virt: *mut u8, size: u64) {
        let v = virt as u64;
        if (PHYS_OFFSET..KERNEL_BASE).contains(&v) {
            mem::unmap_mmio(v, size.max(1));
        }
    }

    fn copy_from_user(&self, dst: *mut u8, src: u64, len: usize) -> bool {
        crate::proc::read_current(src, unsafe { core::slice::from_raw_parts_mut(dst, len) })
    }

    fn copy_to_user(&self, dst: u64, src: *const u8, len: usize) -> bool {
        crate::proc::write_current(dst, unsafe { core::slice::from_raw_parts(src, len) })
    }

    fn pci_present(&self, addr: PciAddr) -> bool {
        device(addr).is_some()
    }

    fn pci_read(&self, addr: PciAddr, offset: u16, width: u8) -> u32 {
        let Some(d) = device(addr) else { return !0 };
        let v = d.read32(offset & !3);
        let sh = (offset & 3) * 8;
        match width {
            1 => v >> sh & 0xff,
            2 => v >> sh & 0xffff,
            _ => v,
        }
    }

    fn pci_write(&self, addr: PciAddr, offset: u16, width: u8, value: u32) {
        let Some(d) = device(addr) else { return };
        let sh = (offset & 3) * 8;
        match width {
            1 => {
                let old = d.read32(offset & !3);
                d.write32(offset & !3, (old & !(0xff << sh)) | (value & 0xff) << sh);
            }
            2 => d.write16(offset, value as u16),
            _ => d.write32(offset & !3, value),
        }
    }

    fn port_read(&self, port: u16, width: u8) -> u32 {
        unsafe {
            match width {
                1 => {
                    let v: u8;
                    asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack, preserves_flags));
                    v as u32
                }
                2 => {
                    let v: u16;
                    asm!("in ax, dx", out("ax") v, in("dx") port, options(nomem, nostack, preserves_flags));
                    v as u32
                }
                _ => {
                    let v: u32;
                    asm!("in eax, dx", out("eax") v, in("dx") port, options(nomem, nostack, preserves_flags));
                    v
                }
            }
        }
    }

    fn port_write(&self, port: u16, width: u8, value: u32) {
        unsafe {
            match width {
                1 => asm!("out dx, al", in("dx") port, in("al") value as u8, options(nomem, nostack, preserves_flags)),
                2 => asm!("out dx, ax", in("dx") port, in("ax") value as u16, options(nomem, nostack, preserves_flags)),
                _ => asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags)),
            }
        }
    }

    fn now_ns(&self) -> u64 {
        time::now_ns()
    }

    fn delay_us(&self, us: u64) {
        time::sleep_us(us);
    }

    fn relax(&self) {
        if self.can_schedule() {
            crate::sched::yield_now();
        } else {
            core::hint::spin_loop();
        }
    }

    fn sleep_us(&self, us: u64) {
        // The scheduler sleeps in 10 ms ticks: sleep the whole ticks, spin
        // the rest (and everything when we may not schedule).
        let tick_us = 1_000_000 / time::TICK_HZ;
        if us >= tick_us && self.can_schedule() {
            let end = time::now_ns() + us * 1000;
            crate::sched::sleep_ms(us / 1000);
            let now = time::now_ns();
            if now < end {
                time::sleep_us((end - now) / 1000);
            }
        } else {
            time::sleep_us(us);
        }
    }

    fn irq_save(&self) -> usize {
        let f = rflags();
        unsafe { asm!("cli", options(nomem, nostack)) };
        f as usize
    }

    fn irq_restore(&self, saved: usize) {
        if saved as u64 & IF != 0 {
            unsafe { asm!("sti", options(nomem, nostack)) };
        }
    }

    fn in_interrupt(&self) -> bool {
        IN_IRQ.load(SeqCst) != 0 || crate::kapi::irq::in_interrupt()
    }

    fn wall_ns(&self) -> u64 {
        crate::proc::unix_now_ns()
    }

    fn random(&self, buf: &mut [u8]) {
        let mut x = time::now_ns() ^ 0x9e37_79b9_7f4a_7c15;
        for chunk in buf.chunks_mut(8) {
            let v = rdrand64().unwrap_or_else(|| {
                // xorshift over the TSC-derived clock: not cryptographic.
                x ^= time::now_ns().rotate_left(17);
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x
            });
            chunk.copy_from_slice(&v.to_le_bytes()[..chunk.len()]);
        }
    }

    fn wake_poll(&self, in_ns: u64) {
        if in_ns == 0 {
            if !POLL_QUEUED.swap(true, SeqCst) {
                work::queue(run_poll, 0);
            }
            return;
        }
        let deadline = time::now_ns() + in_ns;
        let mut t = POLL_TIMER.lock();
        if let Some((at, _, id)) = *t {
            if at <= deadline {
                return; // an earlier (or equal) poll is already armed
            }
            work::cancel(id);
        }
        let generation = TIMER_GEN.fetch_add(1, Relaxed);
        let id = work::after(in_ns, timer_fired, generation as usize);
        *t = Some((deadline, generation, id));
    }

    fn request_irq(&self, dev: PciAddr, handler: IrqHandler, arg: *mut c_void) -> Option<u32> {
        let d = device(dev)?;
        let slot = {
            let mut s = IRQS.lock();
            let i = s.iter().position(|x| x.handler.is_none())?;
            s[i] = IrqSlot { vector: 0, dev: Some(d), handler: Some(handler), arg: arg as usize };
            i
        };
        let release = || IRQS.lock()[slot] = NO_SLOT;
        let Some(v) = irq::alloc_vector(irq_entry, slot) else {
            release();
            return None;
        };
        IRQS.lock()[slot].vector = v;
        if !d.enable_msi(v) && !d.enable_msix(0, v) {
            irq::free_vector(v);
            release();
            return None;
        }
        Some(v as u32)
    }

    fn free_irq(&self, irq_no: u32) {
        let v = irq_no as u8;
        let dev = {
            let mut s = IRQS.lock();
            let Some(i) = s.iter().position(|x| x.handler.is_some() && x.vector == v) else { return };
            let d = s[i].dev;
            s[i] = NO_SLOT;
            d
        };
        if let Some(d) = dev {
            // Turn the device's MSI / MSI-X off before the vector is reused.
            if let Some(c) = d.capability(0x05) {
                d.write16(c + 2, d.read16(c + 2) & !1);
            }
            if let Some(c) = d.capability(0x11) {
                d.write16(c + 2, d.read16(c + 2) & !0x8000);
            }
        }
        irq::free_vector(v);
    }

    fn firmware(&self, name: &str) -> Option<&'static [u8]> {
        modules::get(name)
    }

    fn acpi_rsdp(&self) -> u64 {
        boot_info().map(|i| i.rsdp).unwrap_or(0)
    }

    fn boot_framebuffer(&self) -> Option<BootFramebuffer> {
        let i = boot_info()?;
        if i.has_framebuffer != 1 {
            return None;
        }
        let f = i.framebuffer;
        Some(BootFramebuffer {
            phys: f.base,
            width: f.width,
            height: f.height,
            depth: 32,
            pitch: f.stride * 4,
            size: f.size,
        })
    }
}

impl KernelHost {
    /// May the caller block or yield? Not with interrupts off (a spinlock
    /// or `irq_save` is held), not in an interrupt handler.
    fn can_schedule(&self) -> bool {
        rflags() & IF != 0 && !self.in_interrupt()
    }
}
