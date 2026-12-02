//! The compute layer on top of [`RmBackend`]: device open, memory, channels,
//! fences and kernel launches. Modeled on tinygrad's `ops_nv.py` NV backend,
//! with one deliberate difference: no nvidia-uvm.
//!
//! # GPU virtual memory without nvidia-uvm
//!
//! tinygrad (like CUDA) creates its VA space with `IS_EXTERNALLY_OWNED |
//! ENABLE_PAGE_FAULTING` and lets nvidia-uvm own the page tables, then maps
//! with `NVOS46 DMA_OFFSET_FIXED` at addresses it picks plus
//! `UVM_MAP_EXTERNAL_ALLOCATION`. We cannot use nvidia-uvm (about 155k lines
//! written against Linux, not part of the portable RM core), so:
//!
//! - `FERMI_VASPACE_A` is allocated with no flags: the RM owns and fills the
//!   page tables itself (the classic, pre-UVM model the RM still supports).
//! - An `NV01_MEMORY_VIRTUAL` object spans `[0, 1 TiB)` of that VA space and
//!   is the `hDma` for every `NV_ESC_RM_MAP_MEMORY_DMA` (NVOS46). Mappings are
//!   not fixed: the RM picks the address inside the object's range and returns
//!   it in `dmaOffset`. Keeping everything below 1 TiB (40 bits) also keeps all
//!   addresses usable by host semaphores (`SEM_ADDR_HI` is 8 bits).
//! - The channel group's context share points at this VA space, so compute
//!   and copy channels see the same addresses.
//!
//! The cost: no replayable faults and no on-demand paging, which a compute
//! runtime that allocates up front does not need. The same sequence works in
//! our kernel, where there is no nvidia-uvm at all.

pub mod pushbuf;
pub mod qmd;

use crate::backend::{CpuMapping, MapVia, RmBackend, RmBackendExt};
use crate::cubin::{self, Arg, Cubin, KernelInfo};
use crate::error::{Error, Result};
use crate::rm::classes::*;
use crate::rm::ctrl::*;
use crate::rm::flags::*;
use crate::rm::methods::*;
use crate::rm::nvos::*;
use crate::rm::{Abi, NvHandle, Pod, cstr, drf, v595};
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{Ordering, fence};
use pushbuf::{PushBuf, SUBC_COMPUTE, SUBC_COPY, gp_entry, hi, lo};
use qmd::{LaunchDesc, QMD_SIZE_BYTES, build_qmd, round_up};

/// Generic-address windows for shared and local memory (same values as tinygrad;
/// far above our 1 TiB VA range so they never alias a buffer).
pub const SHARED_MEM_WINDOW: u64 = 0x7294_0000_0000;
pub const LOCAL_MEM_WINDOW: u64 = 0x7293_0000_0000;
/// Top of the GPU VA range we map into (exclusive).
pub const VA_LIMIT: u64 = 1 << 40;
/// Default per-thread local memory the QMD declares (driver reserve, as tinygrad).
pub const DEFAULT_LOCAL_BYTES_PER_THREAD: u32 = 0x240;

const GPFIFO_ENTRIES: u32 = 1024;
const CHANNEL_REGION: u64 = 0x10000; // ring (8 KiB) + USERD per channel
const USERD_OFFSET: u64 = GPFIFO_ENTRIES as u64 * 8;
const PUSHBUF_ARENA: u64 = 1 << 20;
const LAUNCH_ARENA: u64 = 1 << 20;

/// Where an allocation lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemKind {
    /// Video memory (NV01_MEMORY_LOCAL_USER).
    Vidmem,
    /// System memory the GPU reaches over PCIe (NV01_MEMORY_SYSTEM), CPU cached and snooped.
    Sysmem,
}

/// A GPU allocation, mapped into the GPU VA space and optionally into the CPU.
#[derive(Debug)]
pub struct Buffer {
    pub mem: NvHandle,
    pub gpu_va: u64,
    pub size: u64,
    pub kind: MemKind,
    cpu: Option<CpuMapping>,
}

impl Buffer {
    /// CPU pointer, if the buffer is CPU-visible.
    pub fn cpu_ptr(&self) -> Option<*mut u8> {
        self.cpu.as_ref().map(|m| m.ptr)
    }

    /// Copies `data` to byte offset `off` through the CPU mapping.
    pub fn write(&self, off: usize, data: &[u8]) -> Result<()> {
        let p = self.cpu_ptr().ok_or(Error::Launch("buffer is not CPU-visible"))?;
        if off + data.len() > self.size as usize {
            return Err(Error::Launch("write past end of buffer"));
        }
        // SAFETY: in bounds of a live mapping we own.
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), p.add(off), data.len()) };
        Ok(())
    }

    /// Copies from byte offset `off` through the CPU mapping.
    pub fn read(&self, off: usize, out: &mut [u8]) -> Result<()> {
        let p = self.cpu_ptr().ok_or(Error::Launch("buffer is not CPU-visible"))?;
        if off + out.len() > self.size as usize {
            return Err(Error::Launch("read past end of buffer"));
        }
        // SAFETY: as above.
        unsafe { ptr::copy_nonoverlapping(p.add(off), out.as_mut_ptr(), out.len()) };
        Ok(())
    }

    fn write_u32(&self, off: usize, v: u32) {
        let p = self.cpu_ptr().expect("CPU-visible");
        // SAFETY: callers keep `off` in bounds and 4-aligned.
        unsafe { ptr::write_volatile(p.add(off) as *mut u32, v) }
    }

    fn write_u64(&self, off: usize, v: u64) {
        let p = self.cpu_ptr().expect("CPU-visible");
        // SAFETY: callers keep `off` in bounds and 8-aligned.
        unsafe { ptr::write_volatile(p.add(off) as *mut u64, v) }
    }

    fn read_u64(&self, off: usize) -> u64 {
        let p = self.cpu_ptr().expect("CPU-visible");
        // SAFETY: as above.
        unsafe { ptr::read_volatile(p.add(off) as *const u64) }
    }
}

/// What the RM reports about the GPU.
#[derive(Clone, Debug, Default)]
pub struct GpuInfo {
    pub name: String,
    pub driver_version: String,
    /// The RM ABI selected from the driver version.
    pub abi: Option<Abi>,
    pub pci_device_id: u16,
    pub minor: u32,
    pub fb_size: u64,
    /// 0x809 for SM 8.9.
    pub sm_version: u32,
    pub max_warps_per_sm: u32,
    pub num_gpcs: u32,
    pub num_tpc_per_gpc: u32,
    pub num_sm_per_tpc: u32,
    /// `NV2080_CTRL_GR_INFO_INDEX_SHADER_PIPE_COUNT` (shader pipes = TPCs present).
    pub shader_pipes: u32,
    pub compute_class: u32,
    pub copy_class: u32,
    pub gpfifo_class: u32,
    pub usermode_class: u32,
}

impl GpuInfo {
    /// SM count derived from the RM's numbers (TPCs present x SMs per TPC). Unverified on hardware.
    pub fn sm_count(&self) -> u32 {
        self.shader_pipes * self.num_sm_per_tpc
    }
}

/// Which channel a submission goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Compute,
    Copy,
}

struct Channel {
    handle: NvHandle,
    /// Byte offset of this channel's ring inside the shared channel buffer.
    base: u64,
    put: u32,
    /// GPFIFO entries queued since the last full drain.
    pending: u32,
    token: u32,
}

/// A kernel loaded into GPU memory.
pub struct Kernel {
    pub info: KernelInfo,
    pub code: Buffer,
    /// Default constant bank 0 image from the cubin (usually zeros).
    const0: Vec<u8>,
}

/// An open GPU with one compute and one copy channel.
pub struct Gpu<B: RmBackend> {
    pub rm: B,
    pub info: GpuInfo,
    pub device: NvHandle,
    pub subdevice: NvHandle,
    pub vaspace: NvHandle,
    pub virtmem: NvHandle,
    pub tsg: NvHandle,
    pub ctxshare: NvHandle,
    pub compute_obj: NvHandle,
    pub copy_obj: NvHandle,
    pub debugger: Option<NvHandle>,
    usermode: NvHandle,
    doorbell: Option<CpuMapping>,
    chan_mem: Buffer,
    channels: [Channel; 2],
    pushbuf: Buffer,
    pb_cursor: u64,
    launch_arena: Buffer,
    launch_cursor: u64,
    fence_buf: Buffer,
    fence_value: u64,
    staging: Buffer,
    local_mem: Buffer,
    local_bytes_per_thread: u32,
    /// Spin iterations before a fence wait gives up.
    pub wait_spins: u64,
}

/// Options for [`Gpu::open`].
#[derive(Clone, Copy, Debug)]
pub struct OpenOptions {
    /// Index into the RM's card list.
    pub index: usize,
    /// Size of the host staging buffer used for uploads/downloads.
    pub staging_bytes: u64,
    /// Per-thread local memory reserved for launches.
    pub local_bytes_per_thread: u32,
    /// Spin iterations before a fence wait gives up (also used for the init pushes in `open`).
    pub wait_spins: u64,
}

impl Default for OpenOptions {
    fn default() -> Self {
        OpenOptions {
            index: 0,
            staging_bytes: 64 << 20,
            local_bytes_per_thread: DEFAULT_LOCAL_BYTES_PER_THREAD,
            wait_spins: 4_000_000_000,
        }
    }
}

fn pick(classes: &[u32], prefs: &[u32], what: &'static str) -> Result<u32> {
    prefs.iter().copied().find(|c| classes.contains(c)).ok_or(Error::MissingClass(what))
}

impl<B: RmBackend> Gpu<B> {
    /// Full open sequence: card → device → subdevice → VA space → channels → objects.
    pub fn open(mut rm: B, opts: OpenOptions) -> Result<Self> {
        let mut info =
            GpuInfo { driver_version: String::from(rm.driver_version()), abi: Some(rm.abi()), ..Default::default() };

        let cards = rm.card_info()?;
        let card = *cards.get(opts.index).ok_or(Error::NoDevice)?;
        info.pci_device_id = card.device_id;
        info.minor = card.minor;
        info.fb_size = card.fb_size;
        rm.open_gpu(card.minor)?;

        let client = rm.client();
        let mut id = NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS::zeroed();
        id.gpuId = card.gpu_id;
        rm.control_with(client, NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2, &mut id)?;

        let mut dev_params = NV0080_ALLOC_PARAMETERS::zeroed();
        dev_params.deviceId = id.deviceInstance;
        dev_params.hClientShare = client;
        dev_params.vaMode = NV_DEVICE_ALLOCATION_VAMODE_OPTIONAL_MULTIPLE_VASPACES;
        let device = rm.alloc_with(client, NV01_DEVICE_0, &mut dev_params)?;
        let mut sub_params = NV2080_ALLOC_PARAMETERS { subDeviceId: 0 };
        let subdevice = rm.alloc_with(device, NV20_SUBDEVICE_0, &mut sub_params)?;

        // Class list → pick the classes this layer drives.
        let mut cl = NV0080_CTRL_GPU_GET_CLASSLIST_V2_PARAMS::zeroed();
        rm.control_with(device, NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2, &mut cl)?;
        let classes = &cl.classList[..(cl.numClasses as usize).min(cl.classList.len())];
        info.compute_class = pick(classes, &[ADA_COMPUTE_A, AMPERE_COMPUTE_B, AMPERE_COMPUTE_A], "compute")?;
        info.copy_class = pick(classes, &[AMPERE_DMA_COPY_B], "AMPERE_DMA_COPY_B")?;
        info.gpfifo_class = pick(classes, &[AMPERE_CHANNEL_GPFIFO_A], "AMPERE_CHANNEL_GPFIFO_A")?;
        info.usermode_class = pick(classes, &[HOPPER_USERMODE_A, TURING_USERMODE_A, VOLTA_USERMODE_A], "usermode")?;

        // Name and GR facts.
        let mut name = NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS::zeroed();
        name.gpuNameStringFlags = NV2080_CTRL_GPU_GET_NAME_STRING_FLAGS_TYPE_ASCII;
        rm.control_with(subdevice, NV2080_CTRL_CMD_GPU_GET_NAME_STRING, &mut name)?;
        info.name = String::from(cstr(&name.gpuNameString));
        let gr = gr_info(
            &mut rm,
            subdevice,
            &[
                NV2080_CTRL_GR_INFO_INDEX_SM_VERSION,
                NV2080_CTRL_GR_INFO_INDEX_MAX_WARPS_PER_SM,
                NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_GPCS,
                NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_TPC_PER_GPC,
                NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_SM_PER_TPC,
                NV2080_CTRL_GR_INFO_INDEX_SHADER_PIPE_COUNT,
            ],
        )?;
        (info.sm_version, info.max_warps_per_sm, info.num_gpcs, info.num_tpc_per_gpc, info.num_sm_per_tpc) =
            (gr[0], gr[1], gr[2], gr[3], gr[4]);
        info.shader_pipes = gr[5];

        // Doorbell page.
        let usermode = rm.alloc_noparams(subdevice, info.usermode_class)?;
        let doorbell = rm.map_memory(device, usermode, 0, NVC361_NV_USERMODE__SIZE as u64, 0, MapVia::Gpu)?;

        // RM-owned VA space (see module docs) and the virtual object we map through.
        let mut va = NV_VASPACE_ALLOCATION_PARAMETERS::zeroed();
        va.flags = NV_VASPACE_ALLOCATION_FLAGS_NONE;
        let vaspace = rm.alloc_with(device, FERMI_VASPACE_A, &mut va)?;
        let mut vm = NV_MEMORY_VIRTUAL_ALLOCATION_PARAMS { offset: 0, limit: VA_LIMIT - 1, hVASpace: vaspace };
        let virtmem = rm.alloc_with(device, NV01_MEMORY_VIRTUAL, &mut vm)?;

        // Channel group (TSG) on the graphics/compute runlist + context share in our VA space.
        // The structs differ between RM releases (see rm::v595); pick by the driver's ABI.
        let abi = rm.abi();
        let subctx = drf(NV_CTXSHARE_ALLOCATION_FLAGS_SUBCONTEXT, NV_CTXSHARE_ALLOCATION_FLAGS_SUBCONTEXT_ASYNC);
        let (tsg, ctxshare) = match abi {
            Abi::R620_70_06 => {
                let mut t = NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS::zeroed();
                t.engineType = NV2080_ENGINE_TYPE_GRAPHICS;
                let tsg = rm.alloc_with(device, KEPLER_CHANNEL_GROUP_A, &mut t)?;
                let mut cs = NV_CTXSHARE_ALLOCATION_PARAMETERS::zeroed();
                (cs.hVASpace, cs.flags) = (vaspace, subctx);
                (tsg, rm.alloc_with(tsg, FERMI_CONTEXT_SHARE_A, &mut cs)?)
            }
            Abi::R595_91_07 => {
                let mut t = v595::NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS::zeroed();
                t.engineType = NV2080_ENGINE_TYPE_GRAPHICS;
                let tsg = rm.alloc_with(device, KEPLER_CHANNEL_GROUP_A, &mut t)?;
                let mut cs = v595::NV_CTXSHARE_ALLOCATION_PARAMETERS::zeroed();
                (cs.hVASpace, cs.flags) = (vaspace, subctx);
                (tsg, rm.alloc_with(tsg, FERMI_CONTEXT_SHARE_A, &mut cs)?)
            }
        };

        let mut mm = Mem { rm: &mut rm, device, virtmem, client };
        // Rings + USERD for both channels (CPU-visible, contiguous vidmem, as tinygrad).
        let chan_mem = mm.alloc(MemKind::Vidmem, 2 * CHANNEL_REGION, true, true)?;
        let pushbuf = mm.alloc(MemKind::Vidmem, PUSHBUF_ARENA, true, false)?;
        let launch_arena = mm.alloc(MemKind::Vidmem, LAUNCH_ARENA, true, false)?;
        let fence_buf = mm.alloc(MemKind::Sysmem, 0x1000, true, false)?;
        let staging = mm.alloc(MemKind::Sysmem, opts.staging_bytes, true, false)?;
        let notifier = mm.alloc_unmapped_sysmem(0x1000)?;

        let mut channels = [
            Channel { handle: 0, base: 0, put: 0, pending: 0, token: 0 },
            Channel { handle: 0, base: CHANNEL_REGION, put: 0, pending: 0, token: 0 },
        ];
        for ch in channels.iter_mut() {
            macro_rules! fill {
                ($p:ident) => {{
                    $p.gpFifoOffset = chan_mem.gpu_va + ch.base;
                    $p.gpFifoEntries = GPFIFO_ENTRIES;
                    $p.hObjectError = notifier;
                    $p.hObjectBuffer = chan_mem.mem;
                    $p.hUserdMemory[0] = chan_mem.mem;
                    $p.userdOffset[0] = ch.base + USERD_OFFSET;
                    $p.hContextShare = ctxshare;
                    rm.alloc_with(tsg, info.gpfifo_class, &mut $p)?
                }};
            }
            ch.handle = match abi {
                Abi::R620_70_06 => {
                    let mut p = NV_CHANNEL_ALLOC_PARAMS::zeroed();
                    fill!(p)
                }
                Abi::R595_91_07 => {
                    let mut p = v595::NV_CHANNEL_ALLOC_PARAMS::zeroed();
                    fill!(p)
                }
            };
        }
        let compute_obj = rm.alloc_noparams(channels[0].handle, info.compute_class)?;
        let copy_obj = rm.alloc_noparams(channels[1].handle, info.copy_class)?;

        // Debugger object bound to the compute object (for SM error/MMU fault reports later); optional.
        let mut dbg =
            NV83DE_ALLOC_PARAMETERS { hDebuggerClient_Obsolete: 0, hAppClient: client, hClass3dObject: compute_obj };
        let debugger = rm.alloc_with(device, GT200_DEBUGGER, &mut dbg).ok();

        for ch in channels.iter_mut() {
            let mut t = NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN_PARAMS { workSubmitToken: u32::MAX };
            rm.control_with(ch.handle, NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN, &mut t)?;
            ch.token = t.workSubmitToken;
        }
        let mut sched = NVA06C_CTRL_GPFIFO_SCHEDULE_PARAMS { bEnable: 1, bSkipSubmit: 0, bSkipEnable: 0 };
        rm.control_with(tsg, NVA06C_CTRL_CMD_GPFIFO_SCHEDULE, &mut sched)?;

        // Local memory backing: per-TPC size x TPCs (tinygrad's formula).
        let slm = round_up(opts.local_bytes_per_thread as u64, 32);
        let lmem_per_tpc = round_up(
            round_up(slm * 32, 0x200) * info.max_warps_per_sm as u64 * core::cmp::max(1, info.num_sm_per_tpc) as u64,
            0x8000,
        );
        let lmem_total = core::cmp::max(lmem_per_tpc * info.num_tpc_per_gpc as u64 * info.num_gpcs as u64, 0x10000);
        let mut mm = Mem { rm: &mut rm, device, virtmem, client };
        let local_mem = mm.alloc(MemKind::Vidmem, round_up(lmem_total, 2 << 20), false, false)?;

        let mut gpu = Gpu {
            rm,
            info,
            device,
            subdevice,
            vaspace,
            virtmem,
            tsg,
            ctxshare,
            compute_obj,
            copy_obj,
            debugger,
            usermode,
            doorbell: Some(doorbell),
            chan_mem,
            channels,
            pushbuf,
            pb_cursor: 0,
            launch_arena,
            launch_cursor: 0,
            fence_buf,
            fence_value: 0,
            staging,
            local_mem,
            local_bytes_per_thread: slm as u32,
            wait_spins: opts.wait_spins,
        };
        gpu.fence_buf.write_u64(0, 0);

        // Bind objects to subchannels and set up compute state.
        let mut pb = PushBuf::new();
        pb.set_object(SUBC_COMPUTE, gpu.info.compute_class)
            .incr(SUBC_COMPUTE, NVC6C0_SET_SHADER_LOCAL_MEMORY_WINDOW_A, &[hi(LOCAL_MEM_WINDOW), lo(LOCAL_MEM_WINDOW)])
            .incr(
                SUBC_COMPUTE,
                NVC6C0_SET_SHADER_SHARED_MEMORY_WINDOW_A,
                &[hi(SHARED_MEM_WINDOW), lo(SHARED_MEM_WINDOW)],
            )
            .incr(SUBC_COMPUTE, NVC6C0_SET_SHADER_LOCAL_MEMORY_A, &[hi(gpu.local_mem.gpu_va), lo(gpu.local_mem.gpu_va)])
            .incr(
                SUBC_COMPUTE,
                NVC6C0_SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_A,
                &[hi(lmem_per_tpc), lo(lmem_per_tpc), 0xff],
            );
        let f = gpu.submit(Engine::Compute, &pb)?;
        gpu.wait(f)?;
        let mut pb = PushBuf::new();
        pb.set_object(SUBC_COPY, gpu.info.copy_class);
        let f = gpu.submit(Engine::Copy, &pb)?;
        gpu.wait(f)?;
        Ok(gpu)
    }

    fn mem(&mut self) -> Mem<'_, B> {
        let client = self.rm.client();
        Mem { rm: &mut self.rm, device: self.device, virtmem: self.virtmem, client }
    }

    /// Allocates GPU memory mapped into the GPU VA space (and the CPU if `cpu_visible`).
    pub fn alloc(&mut self, kind: MemKind, size: u64, cpu_visible: bool) -> Result<Buffer> {
        self.mem().alloc(kind, size, cpu_visible, false)
    }

    /// Frees a buffer (CPU unmap, GPU unmap, free).
    pub fn free(&mut self, b: Buffer) -> Result<()> {
        self.mem().free(b)
    }

    /// Appends a fence release to `pb`, copies it into the pushbuffer arena, queues
    /// a GPFIFO entry, bumps GPPut in USERD and rings the doorbell. Returns the fence value.
    pub fn submit(&mut self, engine: Engine, pb: &PushBuf) -> Result<u64> {
        let value = self.fence_value + 1;
        let mut words = pb.words.clone();
        let mut tail = PushBuf::new();
        tail.sem_release(self.fence_buf.gpu_va, value);
        words.extend_from_slice(&tail.words);
        let bytes = round_up(words.len() as u64 * 4, 256);
        if bytes > PUSHBUF_ARENA {
            return Err(Error::Exhausted("pushbuffer space"));
        }
        let ci = engine as usize;
        let ring_full = self.channels[ci].pending + 1 >= GPFIFO_ENTRIES;
        if self.pb_cursor + bytes > PUSHBUF_ARENA || ring_full {
            // Simple reclaim: drain all queued work, then reuse the arena and ring slots.
            self.wait(self.fence_value)?;
            self.pb_cursor = 0;
            for c in self.channels.iter_mut() {
                c.pending = 0;
            }
        }
        let off = self.pb_cursor;
        self.pb_cursor += bytes;
        let mut raw = Vec::with_capacity(words.len() * 4);
        for w in &words {
            raw.extend_from_slice(&w.to_le_bytes());
        }
        self.pushbuf.write(off as usize, &raw)?;

        let ch = &mut self.channels[ci];
        let slot = ch.put % GPFIFO_ENTRIES;
        let entry = gp_entry(self.pushbuf.gpu_va + off, words.len() as u32);
        self.chan_mem.write_u64((ch.base + slot as u64 * 8) as usize, entry);
        ch.put = (ch.put + 1) % GPFIFO_ENTRIES;
        ch.pending += 1;
        fence(Ordering::SeqCst); // pushbuffer + GP entry visible before GPPut (sfence for WC on x86)
        self.chan_mem.write_u32((ch.base + USERD_OFFSET) as usize + USERD_GP_PUT_OFFSET, ch.put);
        fence(Ordering::SeqCst);
        let token = ch.token;
        let db = self.doorbell.as_ref().expect("doorbell mapped");
        // SAFETY: NOTIFY_CHANNEL_PENDING is inside the 64 KiB usermode mapping.
        unsafe { ptr::write_volatile(db.ptr.add(NVC361_NOTIFY_CHANNEL_PENDING) as *mut u32, token) };
        self.fence_value = value;
        Ok(value)
    }

    /// Current value of the fence semaphore.
    pub fn fence_completed(&self) -> u64 {
        self.fence_buf.read_u64(0)
    }

    /// Spins until the fence reaches `value`.
    pub fn wait(&self, value: u64) -> Result<()> {
        let mut seen = 0;
        for _ in 0..self.wait_spins {
            seen = self.fence_completed();
            if seen >= value {
                fence(Ordering::SeqCst);
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Error::Timeout { what: "GPU fence", value, seen })
    }

    /// Copy engine copy between GPU addresses; waits for completion.
    pub fn copy(&mut self, dst: u64, src: u64, len: u64) -> Result<()> {
        let mut pb = PushBuf::new();
        pb.ce_copy(SUBC_COPY, dst, src, len);
        let f = self.submit(Engine::Copy, &pb)?;
        self.wait(f)
    }

    /// Uploads `data` into `dst` at `off` through the host staging buffer and the copy engine.
    pub fn upload(&mut self, dst: &Buffer, off: u64, data: &[u8]) -> Result<()> {
        if off + data.len() as u64 > dst.size {
            return Err(Error::Launch("upload past end of buffer"));
        }
        let chunk = self.staging.size as usize;
        for (i, piece) in data.chunks(chunk).enumerate() {
            self.staging.write(0, piece)?;
            fence(Ordering::SeqCst);
            let (s, d) = (self.staging.gpu_va, dst.gpu_va + off + (i * chunk) as u64);
            self.copy(d, s, piece.len() as u64)?;
        }
        Ok(())
    }

    /// Downloads `out.len()` bytes from `src` at `off` through the copy engine and staging buffer.
    pub fn download(&mut self, src: &Buffer, off: u64, out: &mut [u8]) -> Result<()> {
        if off + out.len() as u64 > src.size {
            return Err(Error::Launch("download past end of buffer"));
        }
        let chunk = self.staging.size as usize;
        for (i, piece) in out.chunks_mut(chunk).enumerate() {
            let (s, d) = (src.gpu_va + off + (i * chunk) as u64, self.staging.gpu_va);
            self.copy(d, s, piece.len() as u64)?;
            self.staging.read(0, piece)?;
        }
        Ok(())
    }

    /// Loads kernel `name` from a cubin into GPU memory.
    pub fn load_kernel(&mut self, cubin: &[u8], name: &str) -> Result<Kernel> {
        let c = Cubin::parse(cubin)?;
        let info = c.kernel(name)?;
        if c.sm != (((self.info.sm_version >> 8) * 10) + (self.info.sm_version & 0xff)) && self.info.sm_version != 0 {
            return Err(Error::Cubin("cubin SM version does not match the GPU"));
        }
        let text = c.text(&info);
        // Program prefetch reads past the end: pad with 4 KiB (as tinygrad).
        let code = self.alloc(MemKind::Vidmem, round_up(text.len() as u64, 0x1000) + 0x1000, false)?;
        self.upload(&code, 0, text)?;
        let const0 = c.kernel_const0(name).map(Vec::from).unwrap_or_default();
        Ok(Kernel { info, code, const0 })
    }

    /// Builds constant bank 0 for a launch: driver params + kernel params.
    pub fn build_cbuf0(&self, k: &Kernel, args: &[Arg]) -> Result<Vec<u8>> {
        cbuf0_image(&k.info, &k.const0, args)
    }

    /// Launches `k` on a `grid` of `block`-sized CTAs; returns a fence value to [`Gpu::wait`] on.
    pub fn launch_async(&mut self, k: &Kernel, grid: [u32; 3], block: [u32; 3], args: &[Arg]) -> Result<u64> {
        check_dims(&k.info, grid, block)?;
        let local = round_up((DEFAULT_LOCAL_BYTES_PER_THREAD + k.info.min_stack) as u64, 32) as u32;
        if local > self.local_bytes_per_thread {
            return Err(Error::Launch("kernel needs more local memory than reserved at open"));
        }
        let cbuf0 = self.build_cbuf0(k, args)?;
        let need = QMD_SIZE_BYTES as u64 + cbuf0.len() as u64;
        if self.launch_cursor + need > LAUNCH_ARENA {
            self.wait(self.fence_value)?;
            self.launch_cursor = 0;
        }
        let off = self.launch_cursor;
        self.launch_cursor += round_up(need, 256);
        let qmd_va = self.launch_arena.gpu_va + off;
        let cbuf_va = qmd_va + QMD_SIZE_BYTES as u64;
        let q = build_qmd(&LaunchDesc {
            program_addr: k.code.gpu_va,
            program_size: k.info.text_size as u32,
            cbuf0_addr: cbuf_va,
            cbuf0_size: cbuf0.len() as u32,
            grid,
            block,
            registers: k.info.registers,
            barriers: k.info.barriers,
            shared_bytes: k.info.shared_size,
            local_bytes_per_thread: local,
            sm_version: self.info.sm_version,
            release: None,
        });
        self.launch_arena.write(off as usize, &q.to_bytes())?;
        self.launch_arena.write((off + QMD_SIZE_BYTES as u64) as usize, &cbuf0)?;
        fence(Ordering::SeqCst);
        let mut pb = PushBuf::new();
        pb.invalidate_shader_caches(SUBC_COMPUTE).launch_qmd(SUBC_COMPUTE, qmd_va).compute_wfi(SUBC_COMPUTE);
        self.submit(Engine::Compute, &pb)
    }

    /// Launches and waits.
    pub fn launch(&mut self, k: &Kernel, grid: [u32; 3], block: [u32; 3], args: &[Arg]) -> Result<()> {
        let f = self.launch_async(k, grid, block, args)?;
        self.wait(f)
    }
}

impl<B: RmBackend> Drop for Gpu<B> {
    fn drop(&mut self) {
        // CPU mappings must be torn down explicitly; freeing the client (RmClient's
        // drop) releases every RM object below it.
        let device = self.device;
        if let Some(db) = self.doorbell.take() {
            let _ = self.rm.unmap_memory(device, self.usermode, db);
        }
        for b in [&mut self.chan_mem, &mut self.pushbuf, &mut self.launch_arena, &mut self.fence_buf, &mut self.staging]
        {
            if let Some(m) = b.cpu.take() {
                let _ = self.rm.unmap_memory(device, b.mem, m);
            }
        }
    }
}

impl Kernel {
    pub fn name(&self) -> &str {
        &self.info.name
    }
}

/// Validates launch dimensions against hardware and kernel limits.
pub fn check_dims(k: &KernelInfo, grid: [u32; 3], block: [u32; 3]) -> Result<()> {
    let threads = block[0] as u64 * block[1] as u64 * block[2] as u64;
    if threads == 0 || grid.contains(&0) {
        return Err(Error::Launch("zero-sized grid or block"));
    }
    if threads > 1024 || block[0] > 1024 || block[1] > 1024 || block[2] > 64 {
        return Err(Error::Launch("block exceeds hardware limits"));
    }
    if threads > k.threads_limit() as u64 {
        return Err(Error::Launch("block exceeds the kernel's thread limit"));
    }
    if let Some(r) = k.req_threads
        && r != block
    {
        return Err(Error::Launch("block does not match the kernel's .reqntid"));
    }
    if grid[0] > 0x7fff_ffff || grid[1] > 65535 || grid[2] > 65535 {
        return Err(Error::Launch("grid exceeds hardware limits"));
    }
    // Register file: 64K registers per SM, allocated per warp in 256-register units.
    let regs = core::cmp::max(1, k.registers) as u64;
    let max_threads = ((65536 / round_up(regs * 32, 256)) / 4) * 4 * 32;
    if threads > max_threads {
        return Err(Error::Launch("too many threads for the kernel's register count"));
    }
    Ok(())
}

/// Constant bank 0 image: the cubin's const0 contents, driver params at words 6..12
/// (shared window, local window, 0xfffdc0, as tinygrad on SM < 10), then kernel params.
pub fn cbuf0_image(k: &KernelInfo, const0: &[u8], args: &[Arg]) -> Result<Vec<u8>> {
    let size = round_up(core::cmp::max(core::cmp::max(k.const0_size, k.param_base + k.param_size), 12 * 4) as u64, 256)
        as usize;
    let mut cb = alloc::vec![0u8; size];
    cb[..const0.len().min(size)].copy_from_slice(&const0[..const0.len().min(size)]);
    let driver =
        [lo(SHARED_MEM_WINDOW), hi(SHARED_MEM_WINDOW), lo(LOCAL_MEM_WINDOW), hi(LOCAL_MEM_WINDOW), 0xfffdc0, 0];
    for (i, w) in driver.iter().enumerate() {
        cb[(6 + i) * 4..(7 + i) * 4].copy_from_slice(&w.to_le_bytes());
    }
    cubin::pack_params(k, args, &mut cb)?;
    Ok(cb)
}

/// `NV2080_CTRL_CMD_GR_GET_INFO` for a list of indices (the list travels as an embedded pointer).
pub fn gr_info<B: RmBackend + ?Sized>(rm: &mut B, subdevice: NvHandle, indices: &[u32]) -> Result<Vec<u32>> {
    let mut list: Vec<NV2080_CTRL_GR_INFO> =
        indices.iter().map(|&index| NV2080_CTRL_GR_INFO { index, data: 0 }).collect();
    let mut p = NV2080_CTRL_GR_GET_INFO_PARAMS::zeroed();
    p.grInfoListSize = list.len() as u32;
    p.grInfoList = list.as_mut_ptr() as u64;
    rm.control_with(subdevice, NV2080_CTRL_CMD_GR_GET_INFO, &mut p)?;
    Ok(list.iter().map(|e| e.data).collect())
}

/// Memory helper borrowing the backend.
struct Mem<'a, B: RmBackend> {
    rm: &'a mut B,
    device: NvHandle,
    virtmem: NvHandle,
    client: NvHandle,
}

impl<B: RmBackend> Mem<'_, B> {
    fn alloc(&mut self, kind: MemKind, size: u64, cpu_visible: bool, contiguous: bool) -> Result<Buffer> {
        let huge = kind == MemKind::Vidmem && size >= (8 << 20);
        let page = if huge { 2 << 20 } else { 0x1000 };
        let size = round_up(size.max(1), page);
        let mut p = NV_MEMORY_ALLOCATION_PARAMS::zeroed();
        p.owner = self.client;
        p.size = size;
        p.alignment = page;
        p.limit = size - 1;
        p.format = 6;
        let class = match kind {
            MemKind::Vidmem => {
                p.r#type = NVOS32_TYPE_IMAGE;
                p.flags = NVOS32_ALLOC_FLAGS_MAP_NOT_REQUIRED
                    | NVOS32_ALLOC_FLAGS_MEMORY_HANDLE_PROVIDED
                    | NVOS32_ALLOC_FLAGS_ALIGNMENT_FORCE
                    | NVOS32_ALLOC_FLAGS_IGNORE_BANK_PLACEMENT
                    | NVOS32_ALLOC_FLAGS_PERSISTENT_VIDMEM;
                p.attr = drf(
                    NVOS32_ATTR_PHYSICALITY,
                    if contiguous {
                        NVOS32_ATTR_PHYSICALITY_CONTIGUOUS
                    } else {
                        NVOS32_ATTR_PHYSICALITY_ALLOW_NONCONTIGUOUS
                    },
                ) | drf(NVOS32_ATTR_LOCATION, NVOS32_ATTR_LOCATION_VIDMEM)
                    | drf(
                        NVOS32_ATTR_PAGE_SIZE,
                        if huge { NVOS32_ATTR_PAGE_SIZE_HUGE } else { NVOS32_ATTR_PAGE_SIZE_DEFAULT },
                    );
                p.attr2 = drf(NVOS32_ATTR2_GPU_CACHEABLE, NVOS32_ATTR2_GPU_CACHEABLE_YES)
                    | drf(NVOS32_ATTR2_ZBC, NVOS32_ATTR2_ZBC_PREFER_NO_ZBC)
                    | if huge { drf(NVOS32_ATTR2_PAGE_SIZE_HUGE, NVOS32_ATTR2_PAGE_SIZE_HUGE_2MB) } else { 0 };
                NV01_MEMORY_LOCAL_USER
            }
            MemKind::Sysmem => {
                p.r#type = NVOS32_TYPE_NOTIFIER;
                p.flags = NVOS32_ALLOC_FLAGS_MAP_NOT_REQUIRED
                    | NVOS32_ALLOC_FLAGS_MEMORY_HANDLE_PROVIDED
                    | NVOS32_ALLOC_FLAGS_ALIGNMENT_FORCE
                    | NVOS32_ALLOC_FLAGS_IGNORE_BANK_PLACEMENT;
                p.attr = drf(NVOS32_ATTR_PHYSICALITY, NVOS32_ATTR_PHYSICALITY_ALLOW_NONCONTIGUOUS)
                    | drf(NVOS32_ATTR_LOCATION, NVOS32_ATTR_LOCATION_PCI)
                    | drf(NVOS32_ATTR_COHERENCY, NVOS32_ATTR_COHERENCY_CACHED);
                p.attr2 = drf(NVOS32_ATTR2_GPU_CACHEABLE, NVOS32_ATTR2_GPU_CACHEABLE_NO)
                    | drf(NVOS32_ATTR2_ZBC, NVOS32_ATTR2_ZBC_PREFER_NO_ZBC);
                NV01_MEMORY_SYSTEM
            }
        };
        let mem = self.rm.alloc_with(self.device, class, &mut p)?;
        let dma_flags = drf(NVOS46_FLAGS_ACCESS, NVOS46_FLAGS_ACCESS_READ_WRITE)
            | drf(NVOS46_FLAGS_PAGE_SIZE, NVOS46_FLAGS_PAGE_SIZE_DEFAULT)
            | if kind == MemKind::Sysmem { drf(NVOS46_FLAGS_CACHE_SNOOP, NVOS46_FLAGS_CACHE_SNOOP_ENABLE) } else { 0 };
        let gpu_va = self.rm.map_dma(self.device, self.virtmem, mem, 0, size, dma_flags, 0)?;
        if gpu_va >= VA_LIMIT {
            return Err(Error::Launch("RM returned a GPU VA outside the virtual object range"));
        }
        let cpu = if cpu_visible {
            let via = if kind == MemKind::Vidmem { MapVia::Gpu } else { MapVia::Control };
            Some(self.rm.map_memory(self.device, mem, 0, size, 0, via)?)
        } else {
            None
        };
        Ok(Buffer { mem, gpu_va, size, kind, cpu })
    }

    /// Sysmem with no mappings (error notifier).
    fn alloc_unmapped_sysmem(&mut self, size: u64) -> Result<NvHandle> {
        let mut p = NV_MEMORY_ALLOCATION_PARAMS::zeroed();
        p.owner = self.client;
        p.r#type = NVOS32_TYPE_NOTIFIER;
        p.flags = NVOS32_ALLOC_FLAGS_MAP_NOT_REQUIRED | NVOS32_ALLOC_FLAGS_ALIGNMENT_FORCE;
        p.attr = drf(NVOS32_ATTR_LOCATION, NVOS32_ATTR_LOCATION_PCI)
            | drf(NVOS32_ATTR_PHYSICALITY, NVOS32_ATTR_PHYSICALITY_ALLOW_NONCONTIGUOUS);
        p.attr2 = drf(NVOS32_ATTR2_GPU_CACHEABLE, NVOS32_ATTR2_GPU_CACHEABLE_NO);
        p.size = round_up(size, 0x1000);
        p.alignment = 0x1000;
        p.limit = p.size - 1;
        p.format = 6;
        self.rm.alloc_with(self.device, NV01_MEMORY_SYSTEM, &mut p)
    }

    fn free(&mut self, mut b: Buffer) -> Result<()> {
        if let Some(m) = b.cpu.take() {
            self.rm.unmap_memory(self.device, b.mem, m)?;
        }
        self.rm.unmap_dma(self.device, self.virtmem, b.mem, 0, b.gpu_va)?;
        self.rm.free(self.device, b.mem)
    }
}
