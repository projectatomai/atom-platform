//! [`GpuOps`] on the ported RM: the `rm_gpu_ops_*` calls that Linux's
//! nvidia-uvm reaches through `nvUvmInterface*` (nv_uvm_interface.c, which
//! only wraps each call with an alternate stack; we pass a null stack).
//!
//! Per GPU this brings up what nvidia-uvm 620.70.06 brings up for a GPU it
//! registers, trimmed to the one channel the explicit-memory path needs:
//!
//! - `get_gpu_info` with the caller's client, `device_create`,
//!   `query_caps` (uvm_gpu.c `gpu_retain_by_uuid_locked`, `init_gpu`).
//! - UVM's own address space, `address_space_create(0, 128 TiB)` as
//!   `uvm_ada.c` / `uvm_ampere.c` set `rm_va_base` / `rm_va_size`.
//! - One copy-engine channel for page-table writes (the MEMOPS pool of
//!   uvm_channel.c): first usable CE from `query_ces_caps`,
//!   `tsg_allocate` + `channel_allocate` with GPFIFO and GPPUT in vidmem
//!   and 1024 GPFIFO entries (the x86 defaults), a sysmem pushbuffer from
//!   `memory_alloc_sys` + `memory_cpu_map` (`uvm_rm_mem`), and the init
//!   push (CE class on subchannel 0, GP100_UVM_SW on subchannel 5).
//! - Page tables are contiguous vidmem from `memory_alloc_fb`; RM reports
//!   the physical address in `gpuPhysOffset`. (nvidia-uvm takes them from
//!   PMA; this is the RM-side equivalent without PMA's sub-allocation.)
//!
//! Each [`GpuOps::commit`] encodes one or more pushes, writes a GPFIFO
//! entry, bumps GPPUT, rings the doorbell exactly like
//! `uvm_hal_turing_host_write_gpu_put`, then spins on a CE semaphore
//! release in the pushbuffer's tail page while watching the channel's
//! error notifier.
//!
//! rmCtrlFd is not checked, as in nvidia-uvm (its "Bug 1624521" TODO), so
//! no fd resolution is needed here.
//!
//! Nothing here has run on a GPU yet. What was checked: it builds for
//! x86_64-unknown-none against nvidia-glue's bindgen signatures, and the
//! method encodings and page-tree logic it relies on are covered by the
//! host tests in `uvm.rs`.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::mem::zeroed;
use core::ptr::{null_mut, read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use nvidia_glue::uvm::bindings::*;
use nvidia_glue::uvm::{close_gpu_by_uuid, open_gpu_by_uuid};

use crate::uvm::push::{self, Push};
use crate::uvm::*;

const SP: *mut nvidia_stack_t = null_mut();
const NV_TRUE: NvBool = 1;
const NV_FALSE: NvBool = 0;

/// `rm_va_size` for Ampere and Ada.
const RM_VA_SIZE: u64 = 128 << 40;
/// UVM_GPU_CHANNEL_ENGINE_TYPE_CE
const ENGINE_TYPE_CE: u32 = 2;
/// UVM_BUFFER_LOCATION_SYS / _VID
#[allow(dead_code)]
const LOC_SYS: u32 = 1;
const LOC_VID: u32 = 2;
/// Where GPFIFO and GPPUT live. nvidia-uvm's default on a non-coherent x86
/// GPU is vidmem (`uvm_channel_gpfifo_loc=auto`); `LOC_SYS` is what
/// `uvm_channel_gpfifo_loc=sys uvm_channel_gpput_loc=sys` would give.
const GPFIFO_LOC: u32 = LOC_VID;
/// UVM_CHANNEL_NUM_GPFIFO_ENTRIES_DEFAULT
const GPFIFO_ENTRIES: u32 = 1024;
/// Pushbuffer bytes; the last page holds the completion semaphore.
const PB_SIZE: u64 = 256 << 10;
const SEM_OFFSET: u64 = PB_SIZE - 4096;
/// Room left at the end of a push for the invalidate and the release.
const PUSH_TAIL: usize = 256;
const PUSH_MAX: usize = SEM_OFFSET as usize - PUSH_TAIL;
/// PTE bytes fetched from RM per call (uvm_map_external.c MAX_PTE_BUFFER_SIZE
/// plays the same role).
const PTE_BUFFER_BYTES: u64 = 64 << 10;
/// Spins before giving up on a push. There is no clock here; this is a
/// bound, not a time.
const SPIN_LIMIT: u64 = 1 << 31;

/// A sysmem buffer mapped for both the GPU (UVM's VA space) and the CPU.
struct RmMem {
    gpu_va: u64,
    cpu: *mut u8,
}

struct Gpu {
    refs: u32,
    caps: GpuCaps,
    device: nvgpuDeviceHandle_t,
    /// UVM's own (RM-managed) address space: pushbuffer and tables live here.
    va: nvgpuAddressSpaceHandle_t,
    host_class: u32,
    ce_class: u32,
    tsg: nvgpuTsgHandle_t,
    channel: nvgpuChannelHandle_t,
    info: UvmGpuChannelInfo,
    put: u32,
    pb: Option<RmMem>,
    sem_payload: u32,
    /// Page-table physical address → its VA in `va` (for memory_free).
    tables: BTreeMap<u64, u64>,
}

impl Gpu {
    fn empty() -> Self {
        Gpu {
            refs: 0,
            caps: GpuCaps::default(),
            device: null_mut(),
            va: null_mut(),
            host_class: 0,
            ce_class: 0,
            tsg: null_mut(),
            channel: null_mut(),
            info: unsafe { zeroed() },
            put: 0,
            pb: None,
            sem_payload: 0,
            tables: BTreeMap::new(),
        }
    }

    /// Undo whatever `bring_up` got through, in reverse.
    fn tear_down(&mut self) {
        unsafe {
            if !self.channel.is_null() {
                rm_gpu_ops_channel_destroy(SP, self.channel);
            }
            if !self.tsg.is_null() {
                rm_gpu_ops_tsg_destroy(SP, self.tsg);
            }
            if let Some(pb) = self.pb.take() {
                if !pb.cpu.is_null() {
                    rm_gpu_ops_memory_cpu_ummap(SP, self.va, pb.cpu as *mut c_void);
                }
                rm_gpu_ops_memory_free(SP, self.va, pb.gpu_va);
            }
            for (_, gpu_va) in core::mem::take(&mut self.tables) {
                rm_gpu_ops_memory_free(SP, self.va, gpu_va);
            }
            if !self.va.is_null() {
                rm_gpu_ops_address_space_destroy(SP, self.va);
            }
            if !self.device.is_null() {
                rm_gpu_ops_device_destroy(SP, self.device);
            }
        }
        self.channel = null_mut();
        self.tsg = null_mut();
        self.va = null_mut();
        self.device = null_mut();
    }

    fn bring_up(&mut self, session: nvgpuSessionHandle_t, uuid: &[u8; 16], client: RmObject) -> Result<(), u32> {
        let puuid = NvProcessorUuid { uuid: *uuid };
        let client_info = UvmGpuClientInfo { hClient: client.h_client, hSmcPartRef: client.h_object };
        let mut info: UvmGpuInfo = unsafe { zeroed() };
        ok(unsafe { rm_gpu_ops_get_gpu_info(SP, &puuid, &client_info, &mut info) })?;
        // GMMU v2 hosts only (Turing, Ampere, Ada). Hopper+ use MMU v3.
        if !matches!(info.hostClass, push::TURING_CHANNEL_GPFIFO_A | push::AMPERE_CHANNEL_GPFIFO_A) {
            return Err(NV_ERR_NOT_SUPPORTED);
        }
        if info.smcEnabled != 0 {
            // SMC partitions need a second, partition-scoped device.
            return Err(NV_ERR_NOT_SUPPORTED);
        }
        self.host_class = info.hostClass;
        self.ce_class = info.ceClass;

        ok(unsafe { rm_gpu_ops_device_create(SP, session, &info, &puuid, &mut self.device, NV_FALSE) })?;

        let mut caps: UvmGpuCaps = unsafe { zeroed() };
        ok(unsafe { rm_gpu_ops_query_caps(SP, self.device, &mut caps) })?;
        self.caps = GpuCaps { numa_enabled: caps.numaEnabled != 0, numa_node: caps.numaNodeId as i32 };

        let mut va_info: UvmGpuAddressSpaceInfo = unsafe { zeroed() };
        ok(unsafe { rm_gpu_ops_address_space_create(SP, self.device, 0, RM_VA_SIZE, NV_FALSE, &mut self.va, &mut va_info) })?;

        let ce = self.pick_ce()?;
        let tsg_params = UvmGpuTsgAllocParams { engineType: ENGINE_TYPE_CE, engineIndex: ce };
        ok(unsafe { rm_gpu_ops_tsg_allocate(SP, self.va, &tsg_params, &mut self.tsg) })?;
        let ch_params =
            UvmGpuChannelAllocParams { numGpFifoEntries: GPFIFO_ENTRIES, gpFifoLoc: GPFIFO_LOC, gpPutLoc: GPFIFO_LOC };
        ok(unsafe { rm_gpu_ops_channel_allocate(SP, self.tsg, &ch_params, &mut self.channel, &mut self.info) })?;
        if self.info.gpFifoEntries.is_null() || self.info.gpPut.is_null() || self.info.workSubmissionOffset.is_null() {
            return Err(NV_ERR_INVALID_STATE);
        }

        // Pushbuffer + semaphore page (uvm_rm_mem_alloc_and_map_cpu, SYS).
        let mut alloc: UvmGpuAllocInfo = unsafe { zeroed() };
        alloc.pageSize = PAGE_64K;
        alloc.bUnprotected = NV_TRUE;
        let mut gpu_va = 0u64;
        ok(unsafe { rm_gpu_ops_memory_alloc_sys(SP, self.va, PB_SIZE, &mut gpu_va, &mut alloc) })?;
        self.pb = Some(RmMem { gpu_va, cpu: null_mut() });
        let mut cpu: *mut c_void = null_mut();
        ok(unsafe { rm_gpu_ops_memory_cpu_map(SP, self.va, gpu_va, PB_SIZE, &mut cpu, PAGE_4K as u32) })?;
        if cpu.is_null() {
            return Err(NV_ERR_INVALID_STATE);
        }
        self.pb = Some(RmMem { gpu_va, cpu: cpu as *mut u8 });
        unsafe { write_volatile(cpu.cast::<u8>().add(SEM_OFFSET as usize).cast::<u32>(), 0) };

        let mut p = Push::new(self.host_class, self.ce_class);
        p.init_channel();
        self.run(p)
    }

    /// `ce_is_usable` + MEMOPS ordering (no preference past usage, and we
    /// are the only user): the first supported, non-graphics CE. Every CE
    /// must reach sysmem for the semaphore (`ces_validate`).
    fn pick_ce(&self) -> Result<u32, u32> {
        let mut caps: UvmGpuCopyEnginesCaps = unsafe { zeroed() };
        ok(unsafe { rm_gpu_ops_query_ces_caps(SP, self.device, &mut caps) })?;
        caps.copyEngineCaps
            .iter()
            .position(|c| c.supported() != 0 && c.grce() == 0 && c.sysmem() != 0)
            .map(|i| i as u32)
            .ok_or(NV_ERR_NOT_SUPPORTED)
    }

    /// Finish `p` with the semaphore release, submit it and wait.
    fn run(&mut self, mut p: Push) -> Result<(), u32> {
        let pb = self.pb.as_ref().ok_or(NV_ERR_INVALID_STATE)?;
        self.sem_payload = self.sem_payload.wrapping_add(1).max(1);
        let payload = self.sem_payload;
        p.ce_semaphore_release(pb.gpu_va + SEM_OFFSET, payload);
        let bytes = p.bytes();
        if bytes > SEM_OFFSET as usize {
            return Err(NV_ERR_INVALID_STATE);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(p.words.as_ptr(), pb.cpu.cast::<u32>(), p.words.len());
            let entries = self.info.gpFifoEntries.cast::<u64>();
            write_volatile(entries.add(self.put as usize), push::gpfifo_entry(pb.gpu_va, bytes as u32, false));
            self.put = (self.put + 1) % self.info.numGpFifoEntries.max(1);
            // Pushbuffer and GPFIFO entry before GPPUT (uvm_channel.c mb()).
            fence(Ordering::SeqCst);
            // uvm_hal_turing_host_write_gpu_put
            if !self.info.dummyBar1Mapping.is_null() {
                let _ = read_volatile(self.info.dummyBar1Mapping);
            }
            write_volatile(self.info.gpPut, self.put);
            fence(Ordering::SeqCst);
            let token = if self.info.pWorkSubmissionToken.is_null() {
                self.info.workSubmissionToken
            } else {
                read_volatile(self.info.pWorkSubmissionToken)
            };
            write_volatile(self.info.workSubmissionOffset, token);
        }
        let sem = unsafe { pb.cpu.add(SEM_OFFSET as usize).cast::<u32>() };
        let mut spins = 0u64;
        loop {
            if unsafe { read_volatile(sem) } == payload {
                fence(Ordering::SeqCst);
                return Ok(());
            }
            if spins & 0xfff == 0 && !self.info.errorNotifier.is_null() {
                // uvm_channel_check_errors: RC'd channel.
                if unsafe { read_volatile(&(*self.info.errorNotifier).status) } != 0 {
                    return Err(NV_ERR_RC_ERROR);
                }
            }
            spins += 1;
            if spins > SPIN_LIMIT {
                return Err(NV_ERR_TIMEOUT);
            }
            core::hint::spin_loop();
        }
    }
}

fn ok(st: NV_STATUS) -> Result<(), u32> {
    if st == 0 { Ok(()) } else { Err(st) }
}

fn pte_size(page: u64) -> u32 {
    // uvm_mmu_pte_size: a 2 MiB PTE fills a dual PDE0 slot.
    if page == PAGE_2M { 16 } else { 8 }
}

/// Fill `Ptes` for `[offset, offset + size)` in chunks of
/// [`PTE_BUFFER_BYTES`] (uvm_pte_buffer_get).
fn fetch_ptes(
    offset: u64,
    size: u64,
    page: u64,
    mut info: UvmGpuExternalMappingInfo,
    mut call: impl FnMut(u64, u64, &mut UvmGpuExternalMappingInfo) -> NV_STATUS,
) -> Result<Ptes, u32> {
    if page == 0 || size % page != 0 || offset % page != 0 {
        return Err(NV_ERR_INVALID_ARGUMENT);
    }
    let psize = pte_size(page) as u64;
    let per_call = (PTE_BUFFER_BYTES / psize).max(1);
    let total = size / page;
    let mut words: Vec<u64> = Vec::new();
    words.try_reserve_exact((total * psize / 8) as usize).map_err(|_| NV_ERR_NO_MEMORY)?;
    let mut buf: Vec<u64> = alloc::vec![0; (per_call * psize / 8) as usize];
    let mut done = 0;
    while done < total {
        let n = per_call.min(total - done);
        info.pteBuffer = buf.as_mut_ptr();
        info.pteBufferSize = n * psize;
        info.numWrittenPtes = 0;
        info.numRemainingPtes = 0;
        ok(call(offset + done * page, n * page, &mut info))?;
        if info.pteSize != 0 && info.pteSize as u64 != psize {
            return Err(NV_ERR_INVALID_STATE);
        }
        words.extend_from_slice(&buf[..(n * psize / 8) as usize]);
        done += n;
    }
    Ok(Ptes { words, pte_size: psize as u32 })
}

/// The `nvidia` feature's [`GpuOps`].
pub struct RmGpuOps {
    session: nvgpuSessionHandle_t,
    gpus: BTreeMap<[u8; 16], Gpu>,
}

// RM handles are plain pointers owned by this struct; the caller serializes
// access (UvmLite sits behind the kernel's lock).
unsafe impl Send for RmGpuOps {}

impl RmGpuOps {
    pub const fn new() -> Self {
        RmGpuOps { session: null_mut(), gpus: BTreeMap::new() }
    }

    fn gpu(&mut self, uuid: &[u8; 16]) -> Result<&mut Gpu, u32> {
        self.gpus.get_mut(uuid).ok_or(NV_ERR_INVALID_DEVICE)
    }
}

impl Default for RmGpuOps {
    fn default() -> Self {
        Self::new()
    }
}

/// The nvidia-uvm replacement the kernel installs as `/dev/nvidia-uvm`.
pub fn new_uvm() -> UvmLite<RmGpuOps> {
    UvmLite::new(RmGpuOps::new())
}

impl GpuOps for RmGpuOps {
    fn retain_gpu(&mut self, uuid: &[u8; 16], client: RmObject) -> Result<GpuCaps, u32> {
        if let Some(g) = self.gpus.get_mut(uuid) {
            g.refs += 1;
            return Ok(g.caps);
        }
        // nvUvmInterfaceRegisterGpu = nvidia_dev_get_uuid
        open_gpu_by_uuid(uuid).ok_or(NV_ERR_GPU_UUID_NOT_FOUND)?;
        if self.session.is_null() {
            if let Err(e) = ok(unsafe { rm_gpu_ops_create_session(SP, &mut self.session) }) {
                close_gpu_by_uuid(uuid);
                return Err(e);
            }
        }
        let mut g = Gpu::empty();
        if let Err(e) = g.bring_up(self.session, uuid, client) {
            g.tear_down();
            close_gpu_by_uuid(uuid);
            return Err(e);
        }
        g.refs = 1;
        let caps = g.caps;
        self.gpus.insert(*uuid, g);
        Ok(caps)
    }

    fn release_gpu(&mut self, uuid: &[u8; 16]) {
        let Some(g) = self.gpus.get_mut(uuid) else { return };
        g.refs -= 1;
        if g.refs == 0 {
            let mut g = self.gpus.remove(uuid).unwrap();
            g.tear_down();
            close_gpu_by_uuid(uuid);
        }
    }

    fn dup_vaspace(&mut self, uuid: &[u8; 16], vaspace: RmObject) -> Result<VaInfo, u32> {
        let g = self.gpu(uuid)?;
        let mut va: nvgpuAddressSpaceHandle_t = null_mut();
        let mut info: UvmGpuAddressSpaceInfo = unsafe { zeroed() };
        ok(unsafe { rm_gpu_ops_dup_address_space(SP, g.device, vaspace.h_client, vaspace.h_object, &mut va, &mut info) })?;
        Ok(VaInfo { handle: va as u64, big_page_size: info.bigPageSize })
    }

    fn destroy_vaspace(&mut self, va: u64) {
        unsafe { rm_gpu_ops_address_space_destroy(SP, va as nvgpuAddressSpaceHandle_t) };
    }

    fn set_page_directory(&mut self, va: u64, root: u64, entries: u32) -> Result<(), u32> {
        let mut dma = 0u64;
        // vidmem root, no PASID (-1), as uvm_gpu_va_space set_page_dir.
        ok(unsafe {
            rm_gpu_ops_set_page_directory(SP, va as nvgpuAddressSpaceHandle_t, root, entries, NV_TRUE, u32::MAX, &mut dma)
        })
    }

    fn unset_page_directory(&mut self, va: u64) {
        unsafe { rm_gpu_ops_unset_page_directory(SP, va as nvgpuAddressSpaceHandle_t) };
    }

    fn alloc_table(&mut self, uuid: &[u8; 16], size: u64) -> Result<u64, u32> {
        let g = self.gpu(uuid)?;
        let mut alloc: UvmGpuAllocInfo = unsafe { zeroed() };
        alloc.bContiguousPhysAlloc = NV_TRUE;
        alloc.alignment = size.max(4096);
        alloc.pageSize = PAGE_4K;
        let mut gpu_va = 0u64;
        ok(unsafe { rm_gpu_ops_memory_alloc_fb(SP, g.va, size, &mut gpu_va, &mut alloc) })?;
        let phys = alloc.gpuPhysOffset;
        if phys % 4096 != 0 || g.tables.contains_key(&phys) {
            unsafe { rm_gpu_ops_memory_free(SP, g.va, gpu_va) };
            return Err(NV_ERR_INVALID_STATE);
        }
        g.tables.insert(phys, gpu_va);
        Ok(phys)
    }

    fn free_table(&mut self, uuid: &[u8; 16], table: u64) {
        if let Ok(g) = self.gpu(uuid) {
            if let Some(gpu_va) = g.tables.remove(&table) {
                unsafe { rm_gpu_ops_memory_free(SP, g.va, gpu_va) };
            }
        }
    }

    fn commit(&mut self, uuid: &[u8; 16], ops: &[PtOp], invalidate: Option<(u64, Membar)>) -> Result<(), u32> {
        let g = self.gpu(uuid)?;
        let pb_va = g.pb.as_ref().ok_or(NV_ERR_INVALID_STATE)?.gpu_va;
        // Split into pushes that fit; each one is waited for, so order holds.
        let mut start = 0;
        loop {
            let mut end = start;
            let mut bytes = 0;
            while end < ops.len() && (end == start || bytes + push::op_bytes(&ops[end]) <= PUSH_MAX) {
                bytes += push::op_bytes(&ops[end]);
                end += 1;
            }
            let mut p = Push::new(g.host_class, g.ce_class);
            p.page_table_ops(pb_va, &ops[start..end]);
            let last = end == ops.len();
            if last {
                if let Some((pdb, membar)) = invalidate {
                    // uvm_pte_batch_end (vidmem tables: membar GPU), then
                    // uvm_tlb_batch_end.
                    p.wfi_membar(Membar::Gpu);
                    p.tlb_invalidate_all(pdb, true, 0, membar);
                }
            }
            g.run(p)?;
            if last {
                return Ok(());
            }
            start = end;
        }
    }

    fn dup_memory(&mut self, uuid: &[u8; 16], h_client: u32, h_memory: u32) -> Result<(u64, MemInfo), u32> {
        let g = self.gpu(uuid)?;
        let mut h: NvHandle = 0;
        let mut info: UvmGpuMemoryInfo = unsafe { zeroed() };
        ok(unsafe { rm_gpu_ops_dup_memory(SP, g.device, h_client, h_memory, &mut h, &mut info) })?;
        Ok((h as u64, MemInfo { size: info.size, page_size: info.pageSize, sysmem: info.sysmem != 0 }))
    }

    fn free_memory(&mut self, uuid: &[u8; 16], mem: u64) {
        if let Ok(g) = self.gpu(uuid) {
            unsafe { rm_gpu_ops_free_duped_handle(SP, g.device, mem as NvHandle) };
        }
    }

    fn external_ptes(&mut self, va: u64, mem: u64, offset: u64, size: u64, page_size: u64, attrs: MapAttrs)
        -> Result<Ptes, u32>
    {
        let mut info: UvmGpuExternalMappingInfo = unsafe { zeroed() };
        info.cachingType = attrs.caching;
        info.mappingType = attrs.mapping;
        info.formatType = attrs.format;
        info.elementBits = attrs.element_bits;
        info.compressionType = attrs.compression;
        info.mappingPageSize = page_size;
        fetch_ptes(offset, size, page_size, info, |off, len, mi| unsafe {
            rm_gpu_ops_get_external_alloc_ptes(SP, va as nvgpuAddressSpaceHandle_t, mem as NvHandle, off, len, mi)
        })
    }

    fn retain_channel(&mut self, va: u64, h_client: u32, h_channel: u32) -> Result<ChannelInstance, u32> {
        let mut retained: *mut c_void = null_mut();
        let mut info: UvmGpuChannelInstanceInfo = unsafe { zeroed() };
        ok(unsafe {
            rm_gpu_ops_retain_channel(SP, va as nvgpuAddressSpaceHandle_t, h_client, h_channel, &mut retained, &mut info)
        })?;
        let n = (info.resourceCount as usize).min(info.resourceInfo.len());
        let resources = info.resourceInfo[..n]
            .iter()
            .map(|r| ChannelResource {
                descriptor: r.resourceDescriptor as u64,
                id: r.resourceId,
                alignment: r.alignment,
                size: r.resourceInfo.size,
                page_size: r.resourceInfo.pageSize,
                sysmem: r.resourceInfo.sysmem != 0,
            })
            .collect();
        Ok(ChannelInstance {
            handle: retained as u64,
            runlist: info.runlistId,
            tsg: (info.bTsgChannel != 0).then_some(info.tsgId),
            resources,
        })
    }

    fn channel_ptes(&mut self, va: u64, descriptor: u64, offset: u64, size: u64, page_size: u64) -> Result<Ptes, u32> {
        // Channel ranges leave mappingPageSize 0 (uvm_pte_buffer_init).
        let info: UvmGpuExternalMappingInfo = unsafe { zeroed() };
        fetch_ptes(offset, size, page_size, info, |off, len, mi| unsafe {
            rm_gpu_ops_get_channel_resource_ptes(SP, va as nvgpuAddressSpaceHandle_t, descriptor as NvP64, off, len, mi)
        })
    }

    fn bind_channel(&mut self, channel: u64, resources: &[(u32, u64)]) -> Result<(), u32> {
        // RM walks the retained channel's resourceCount entries.
        let mut params: Vec<UvmGpuChannelResourceBindParams> =
            resources.iter().map(|&(id, va)| UvmGpuChannelResourceBindParams { resourceId: id, resourceVa: va }).collect();
        ok(unsafe { rm_gpu_ops_bind_channel_resources(SP, channel as *mut c_void, params.as_mut_ptr()) })
    }

    fn stop_channel(&mut self, channel: u64) {
        unsafe { rm_gpu_ops_stop_channel(SP, channel as *mut c_void, NV_FALSE) };
    }

    fn release_channel(&mut self, channel: u64) {
        unsafe { rm_gpu_ops_release_channel(SP, channel as *mut c_void) };
    }
}
