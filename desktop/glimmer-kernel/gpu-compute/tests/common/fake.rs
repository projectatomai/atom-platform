//! A fake RM behind the [`Escape`] transport plus a small software GPU.
//!
//! The fake RM implements just the escapes and classes the gpu layer uses and
//! enforces the driver rules we rely on (strict version check, REGISTER_FD on
//! GPU nodes only, NV_ESC_RM_ALLOC_MEMORY on GPU nodes only, one mmap context
//! per file, BAR memory mapped through a registered GPU node and system memory
//! through the control node, mmap length equal to the mapping, parameter block
//! sizes per class, parent/child classes, NVOS46 into the virtual object range).
//!
//! The software GPU runs on a thread. It wakes up only when a work-submit token
//! is written to the doorbell (USERMODE + 0x90), then fetches GPFIFO entries
//! between its GP_GET and USERD.GPPut, decodes the pushbuffers, executes host
//! semaphores and copy-engine copies, and for compute launches decodes the QMD
//! and constant bank 0 and runs a CPU reference implementation of the kernel
//! whose SASS is found at the program address. All decoding uses the bit
//! positions from `tests/data/rm-abi.txt` (gcc-printed from the NVIDIA
//! headers), not the crate's constants.
//!
//! This proves that the crate's encodings are self-consistent with the NVIDIA
//! definitions and with each other. It does not prove the hardware accepts them.

use super::{Golden, get_bits};
use gpu_compute::backend::Escape;
use gpu_compute::error::{Error, Result};
use gpu_compute::rm::classes::*;
use gpu_compute::rm::ctrl::*;
use gpu_compute::rm::escape::*;
use gpu_compute::rm::nvos::*;
use gpu_compute::rm::{NvHandle, Pod, RM_VERSION, cstr, set_cstr};
use std::collections::{BTreeMap, HashMap};
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

const NV_OK: u32 = 0;
const NV_ERR_INVALID_ARGUMENT: u32 = 0x1f;
const NV_ERR_INVALID_CLASS: u32 = 0x1a;
const NV_ERR_INVALID_OBJECT_HANDLE: u32 = 0x33;
const NV_ERR_INVALID_OBJECT_PARENT: u32 = 0x37;
const NV_ERR_NOT_SUPPORTED: u32 = 0x56;
const EINVAL: i32 = 22;

pub const FAKE_TOKEN_BASE: u32 = 0x5a00;

fn rd<T: Pod>(b: &[u8]) -> T {
    assert!(b.len() >= size_of::<T>(), "parameter block too small for {}", std::any::type_name::<T>());
    // SAFETY: Pod, length checked.
    unsafe { std::ptr::read_unaligned(b.as_ptr() as *const T) }
}
fn wr<T: Pod>(b: &mut [u8], v: &T) {
    b[..size_of::<T>()].copy_from_slice(v.as_bytes());
}

/// Host memory standing in for an RM memory object.
pub struct Backing {
    data: Vec<u8>,
}
impl Backing {
    fn new(len: usize) -> Backing {
        Backing { data: vec![0u8; len] } // calloc: untouched pages cost nothing
    }
    fn ptr(&self) -> *mut u8 {
        self.data.as_ptr() as *mut u8
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemKind {
    Vid,
    Sys,
}

pub enum Kind {
    Client,
    Device,
    Subdevice,
    Usermode,
    VaSpace,
    Virtual { limit: u64 },
    Tsg { scheduled: bool },
    CtxShare,
    Memory { kind: MemKind, size: u64 },
    Channel { index: usize },
    Engine,
    Debugger,
}

pub struct Object {
    pub parent: NvHandle,
    pub class: u32,
    pub kind: Kind,
    backing: Option<Backing>,
}

struct File {
    gpu: Option<u32>,
    registered: bool,
    map: Option<(NvHandle, u64, u64)>,
    mapped: bool,
}

pub struct ChannelState {
    pub handle: NvHandle,
    pub ring_va: u64,
    pub entries: u32,
    pub userd: NvHandle,
    pub userd_off: u64,
    pub token: u32,
    pub gp_get: u32,
    pub subc: [u32; 8],
    pub regs: HashMap<(u32, u32), u32>,
}

#[derive(Clone, Debug)]
pub struct LaunchRecord {
    pub kernel: String,
    pub grid: [u32; 3],
    pub block: [u32; 3],
    pub qmd: Vec<u8>,
    pub cbuf0: Vec<u8>,
}

/// A kernel the software GPU can run, identified by its SASS bytes.
pub struct SoftKernel {
    pub name: String,
    pub text: Vec<u8>,
    pub run: fn(&GpuMem, &LaunchRecord, &[u8]),
}

pub struct State {
    pub log: Vec<String>,
    pub errors: Vec<String>,
    pub objects: BTreeMap<NvHandle, Object>,
    files: HashMap<i32, File>,
    next_fd: i32,
    next_handle: u32,
    pub client: NvHandle,
    /// (va, len, memory handle)
    pub va_maps: Vec<(u64, u64, NvHandle)>,
    next_va: u64,
    pub channels: Vec<ChannelState>,
    pub doorbells: Vec<u32>,
    pub launches: Vec<LaunchRecord>,
    pub copies: usize,
    pub sem_releases: usize,
    /// Grids handed to the compute engine but not yet run. Like the real GPU,
    /// they finish asynchronously: here, only at a compute WAIT_FOR_IDLE, so a
    /// fence released before that observes unfinished output.
    pub pending_grids: Vec<(usize, u32, u64)>,
    pub kernels: Vec<SoftKernel>,
    pub version: String,
    /// Golden table of the release this fake RM pretends to be.
    pub abi_table: Golden,
    pub open_files: usize,
    pub gr: HashMap<u32, u32>,
}

/// The [`Escape`] side handed to `RmClient`; clone it to inspect state.
#[derive(Clone)]
pub struct FakeRm {
    pub state: Arc<Mutex<State>>,
}

pub struct FakeFile(i32);

impl FakeRm {
    pub fn new(version: &str) -> FakeRm {
        let gr = HashMap::from([
            (NV2080_CTRL_GR_INFO_INDEX_SM_VERSION, NV2080_CTRL_GR_INFO_SM_VERSION_8_9),
            (NV2080_CTRL_GR_INFO_INDEX_MAX_WARPS_PER_SM, 48),
            (NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_GPCS, 12),
            (NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_TPC_PER_GPC, 6),
            (NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_SM_PER_TPC, 2),
            (NV2080_CTRL_GR_INFO_INDEX_SHADER_PIPE_COUNT, 64),
        ]);
        FakeRm {
            state: Arc::new(Mutex::new(State {
                log: Vec::new(),
                errors: Vec::new(),
                objects: BTreeMap::new(),
                files: HashMap::new(),
                next_fd: 100,
                next_handle: 0xc1d0_0000,
                client: 0,
                va_maps: Vec::new(),
                next_va: 0x2_0000_0000,
                channels: Vec::new(),
                doorbells: Vec::new(),
                launches: Vec::new(),
                copies: 0,
                sem_releases: 0,
                pending_grids: Vec::new(),
                kernels: Vec::new(),
                version: version.into(),
                abi_table: Golden::for_version(version),
                open_files: 0,
                gr,
            })),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Starts the software GPU thread.
    pub fn start_gpu(&self) -> SoftGpu {
        let stop = Arc::new(AtomicBool::new(false));
        let (st, s2) = (self.state.clone(), stop.clone());
        let th = std::thread::spawn(move || gpu_thread(st, s2));
        SoftGpu { stop, thread: Some(th) }
    }
}

pub struct SoftGpu {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for SoftGpu {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn status_err(op: &'static str) -> Error {
    Error::Os { op, errno: EINVAL }
}

impl Escape for FakeRm {
    type File = FakeFile;

    fn open(&mut self, minor: Option<u32>) -> Result<FakeFile> {
        let mut s = self.lock();
        if minor.is_some_and(|m| m != 0) {
            return Err(Error::Os { op: "open", errno: 2 });
        }
        let fd = s.next_fd;
        s.next_fd += 1;
        s.files.insert(fd, File { gpu: minor, registered: false, map: None, mapped: false });
        s.open_files += 1;
        s.log.push(format!("open {:?} -> {fd}", minor));
        Ok(FakeFile(fd))
    }

    fn close(&mut self, file: FakeFile) {
        let mut s = self.lock();
        if s.files.remove(&file.0).is_none() {
            s.errors.push(format!("close of unknown fd {}", file.0));
        }
        s.open_files -= 1;
    }

    fn fd_number(&self, file: &FakeFile) -> i32 {
        file.0
    }

    fn escape(&mut self, file: &FakeFile, nr: u32, args: &mut [u8]) -> Result<()> {
        let mut s = self.lock();
        let fd = file.0;
        let is_gpu = s.files.get(&fd).ok_or(status_err("bad fd"))?.gpu.is_some();
        match nr {
            NV_ESC_CHECK_VERSION_STR => {
                if args.len() != size_of::<nv_ioctl_rm_api_version_t>() || is_gpu {
                    return Err(status_err("version size/node"));
                }
                let mut p: nv_ioctl_rm_api_version_t = rd(args);
                let ver = s.version.clone();
                match p.cmd {
                    NV_RM_API_VERSION_CMD_QUERY => {
                        set_cstr(&mut p.versionString, &ver);
                        p.reply = NV_RM_API_VERSION_REPLY_RECOGNIZED;
                    }
                    NV_RM_API_VERSION_CMD_STRICT => {
                        if cstr(&p.versionString) != ver {
                            return Err(status_err("version mismatch"));
                        }
                        p.reply = NV_RM_API_VERSION_REPLY_RECOGNIZED;
                    }
                    NV_RM_API_VERSION_CMD_RELAXED => {
                        let major = |v: &str| v.split('.').next().unwrap_or("").to_string();
                        if major(cstr(&p.versionString)) != major(&ver) {
                            return Err(status_err("version mismatch"));
                        }
                        p.reply = NV_RM_API_VERSION_REPLY_RECOGNIZED;
                    }
                    _ => return Err(status_err("version cmd")),
                }
                s.log.push(format!("version cmd {:#x}", p.cmd));
                wr(args, &p);
            }
            NV_ESC_CARD_INFO => {
                let n = args.len() / size_of::<nv_ioctl_card_info_t>();
                if n == 0 || !args.len().is_multiple_of(size_of::<nv_ioctl_card_info_t>()) || is_gpu {
                    return Err(status_err("card info size"));
                }
                args.fill(0);
                let mut c: nv_ioctl_card_info_t = Pod::zeroed();
                c.valid = 1;
                c.gpu_id = 0x100;
                c.minor_number = 0;
                c.pci_info.domain = 0;
                c.pci_info.bus = 1;
                c.pci_info.vendor_id = 0x10de;
                c.pci_info.device_id = 0x2684;
                c.fb_size = 24 << 30;
                wr(args, &c);
                s.log.push("card_info".into());
            }
            NV_ESC_REGISTER_FD => {
                let p: nv_ioctl_register_fd_t = rd(args);
                let ctl_ok = s.files.get(&p.ctl_fd).is_some_and(|f| f.gpu.is_none());
                if !is_gpu || !ctl_ok {
                    return Err(status_err("register fd"));
                }
                s.files.get_mut(&fd).unwrap().registered = true;
                s.log.push(format!("register_fd {fd} ctl {}", p.ctl_fd));
            }
            NV_ESC_RM_ALLOC => {
                if is_gpu || args.len() != size_of::<NVOS21_PARAMETERS>() {
                    return Err(status_err("alloc node/size"));
                }
                let mut p: NVOS21_PARAMETERS = rd(args);
                p.status = s.rm_alloc(&mut p);
                wr(args, &p);
            }
            NV_ESC_RM_ALLOC_MEMORY => {
                if !is_gpu {
                    return Err(status_err("NV_ESC_RM_ALLOC_MEMORY on control node"));
                }
                let mut p: nv_ioctl_nvos02_parameters_with_fd = rd(args);
                p.params.status = NV_ERR_NOT_SUPPORTED;
                wr(args, &p);
            }
            NV_ESC_RM_FREE => {
                let mut p: NVOS00_PARAMETERS = rd(args);
                p.status = s.rm_free(p.hRoot, p.hObjectOld);
                wr(args, &p);
            }
            NV_ESC_RM_CONTROL => {
                if is_gpu || args.len() != size_of::<NVOS54_PARAMETERS>() {
                    return Err(status_err("control node/size"));
                }
                let mut p: NVOS54_PARAMETERS = rd(args);
                p.status = s.rm_control(&p);
                wr(args, &p);
            }
            NV_ESC_RM_MAP_MEMORY => {
                if is_gpu || args.len() != size_of::<nv_ioctl_nvos33_parameters_with_fd>() {
                    return Err(status_err("map memory node/size"));
                }
                let mut p: nv_ioctl_nvos33_parameters_with_fd = rd(args);
                p.params.status = s.rm_map_memory(&mut p);
                wr(args, &p);
            }
            NV_ESC_RM_UNMAP_MEMORY => {
                let mut p: NVOS34_PARAMETERS = rd(args);
                p.status = if s.objects.contains_key(&p.hMemory) { NV_OK } else { NV_ERR_INVALID_OBJECT_HANDLE };
                s.log.push(format!("unmap_memory {:#x}", p.hMemory));
                wr(args, &p);
            }
            NV_ESC_RM_MAP_MEMORY_DMA => {
                let mut p: NVOS46_PARAMETERS = rd(args);
                p.status = s.rm_map_dma(&mut p);
                wr(args, &p);
            }
            NV_ESC_RM_UNMAP_MEMORY_DMA => {
                let mut p: NVOS47_PARAMETERS = rd(args);
                let before = s.va_maps.len();
                let (va, mem) = (p.dmaOffset, p.hMemory);
                s.va_maps.retain(|m| !(m.0 == va && m.2 == mem));
                p.status = if s.va_maps.len() + 1 == before { NV_OK } else { NV_ERR_INVALID_ARGUMENT };
                s.log.push(format!("unmap_dma {:#x} @ {:#x}", mem, va));
                wr(args, &p);
            }
            _ => return Err(status_err("unsupported escape")),
        }
        Ok(())
    }

    unsafe fn map(&mut self, file: &FakeFile, len: usize) -> Result<*mut u8> {
        let mut s = self.lock();
        let f = s.files.get(&file.0).ok_or(status_err("mmap bad fd"))?;
        let (mem, off, mlen) = f.map.ok_or(status_err("mmap without mapping context"))?;
        if f.mapped || mlen as usize != len {
            return Err(status_err("mmap length differs from mapping"));
        }
        s.files.get_mut(&file.0).unwrap().mapped = true;
        let b = s.objects[&mem].backing.as_ref().unwrap();
        Ok(unsafe { b.ptr().add(off as usize) })
    }

    unsafe fn unmap(&mut self, _ptr: *mut u8, _len: usize) {}
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

impl State {
    fn abi_size(&self, name: &str) -> usize {
        self.abi_table.sizes[name] as usize
    }
    fn abi_off(&self, name: &str) -> usize {
        self.abi_table.offsets[name] as usize
    }

    fn class_of(&self, h: NvHandle) -> Option<u32> {
        self.objects.get(&h).map(|o| o.class)
    }

    fn rm_alloc(&mut self, p: &mut NVOS21_PARAMETERS) -> u32 {
        let class = p.hClass;
        if class == NV01_ROOT_CLIENT {
            if p.hRoot != 0 || p.hObjectParent != 0 || p.paramsSize != 0 {
                return NV_ERR_INVALID_ARGUMENT;
            }
            let h = 0xc1e0_0001;
            self.client = h;
            self.objects.insert(h, Object { parent: 0, class, kind: Kind::Client, backing: None });
            p.hObjectNew = h;
            self.log.push("alloc root client".into());
            return NV_OK;
        }
        if p.hRoot != self.client || self.client == 0 {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        let parent_class = match self.class_of(p.hObjectParent) {
            Some(c) => c,
            None => return NV_ERR_INVALID_OBJECT_PARENT,
        };
        let params: &[u8] = if p.paramsSize == 0 {
            &[]
        } else {
            // SAFETY: the client passes a pointer to its own live parameter block.
            unsafe { std::slice::from_raw_parts(p.pAllocParms as *const u8, p.paramsSize as usize) }
        };
        let need = |n: usize| params.len() == n;
        let (expect_parent, ok_size): (&[u32], bool) = match class {
            NV01_DEVICE_0 => (&[NV01_ROOT_CLIENT], need(size_of::<NV0080_ALLOC_PARAMETERS>())),
            NV20_SUBDEVICE_0 => (&[NV01_DEVICE_0], need(size_of::<NV2080_ALLOC_PARAMETERS>())),
            TURING_USERMODE_A => (&[NV20_SUBDEVICE_0], need(0)),
            FERMI_VASPACE_A => (&[NV01_DEVICE_0], need(size_of::<NV_VASPACE_ALLOCATION_PARAMETERS>())),
            NV01_MEMORY_VIRTUAL => (&[NV01_DEVICE_0], need(size_of::<NV_MEMORY_VIRTUAL_ALLOCATION_PARAMS>())),
            // Version-specific structs: sizes come from the driver release's golden table.
            KEPLER_CHANNEL_GROUP_A => (&[NV01_DEVICE_0], need(self.abi_size("NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS"))),
            FERMI_CONTEXT_SHARE_A => {
                (&[KEPLER_CHANNEL_GROUP_A], need(self.abi_size("NV_CTXSHARE_ALLOCATION_PARAMETERS")))
            }
            NV01_MEMORY_LOCAL_USER | NV01_MEMORY_SYSTEM => {
                (&[NV01_DEVICE_0], need(size_of::<NV_MEMORY_ALLOCATION_PARAMS>()))
            }
            AMPERE_CHANNEL_GPFIFO_A => (&[KEPLER_CHANNEL_GROUP_A], need(self.abi_size("NV_CHANNEL_ALLOC_PARAMS"))),
            ADA_COMPUTE_A | AMPERE_DMA_COPY_B => (&[AMPERE_CHANNEL_GPFIFO_A], need(0)),
            GT200_DEBUGGER => (&[NV01_DEVICE_0], need(size_of::<NV83DE_ALLOC_PARAMETERS>())),
            _ => return NV_ERR_INVALID_CLASS,
        };
        if !expect_parent.contains(&parent_class) {
            return NV_ERR_INVALID_OBJECT_PARENT;
        }
        if !ok_size {
            self.errors.push(format!("class {class:#x}: bad paramsSize {}", params.len()));
            return NV_ERR_INVALID_ARGUMENT;
        }
        let mut backing = None;
        let kind = match class {
            NV01_DEVICE_0 => {
                // The RM requires a GPU node of this client's process to be open and registered.
                if !self.files.values().any(|f| f.gpu.is_some() && f.registered) {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                let d: NV0080_ALLOC_PARAMETERS = rd(params);
                if d.hClientShare != self.client {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                Kind::Device
            }
            NV20_SUBDEVICE_0 => Kind::Subdevice,
            TURING_USERMODE_A => {
                backing = Some(Backing::new(0x10000));
                Kind::Usermode
            }
            FERMI_VASPACE_A => {
                let v: NV_VASPACE_ALLOCATION_PARAMETERS = rd(params);
                if v.flags != 0 {
                    self.errors.push(format!("vaspace flags {:#x} (expected RM-owned, no UVM)", v.flags));
                }
                Kind::VaSpace
            }
            NV01_MEMORY_VIRTUAL => {
                let v: NV_MEMORY_VIRTUAL_ALLOCATION_PARAMS = rd(params);
                if self.class_of(v.hVASpace) != Some(FERMI_VASPACE_A) || v.offset != 0 {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                Kind::Virtual { limit: v.limit }
            }
            KEPLER_CHANNEL_GROUP_A => {
                if u32_at(params, self.abi_off("NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS.engineType"))
                    != NV2080_ENGINE_TYPE_GRAPHICS
                {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                Kind::Tsg { scheduled: false }
            }
            FERMI_CONTEXT_SHARE_A => {
                // hVASpace is the first member in every release.
                if self.class_of(u32_at(params, 0)) != Some(FERMI_VASPACE_A) {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                Kind::CtxShare
            }
            NV01_MEMORY_LOCAL_USER | NV01_MEMORY_SYSTEM => {
                let m: NV_MEMORY_ALLOCATION_PARAMS = rd(params);
                let loc = (m.attr >> 25) & 3; // NVOS32_ATTR_LOCATION 26:25
                let kind = if class == NV01_MEMORY_LOCAL_USER { MemKind::Vid } else { MemKind::Sys };
                if (kind == MemKind::Vid) != (loc == 0) || m.size == 0 || m.owner != self.client {
                    self.errors.push(format!("memory alloc class {class:#x} attr {:#x}", m.attr));
                    return NV_ERR_INVALID_ARGUMENT;
                }
                backing = Some(Backing::new(m.size as usize));
                Kind::Memory { kind, size: m.size }
            }
            AMPERE_CHANNEL_GPFIFO_A => {
                // Decoded with the release's golden offsets, not the crate's structs.
                struct Ch {
                    h_object_error: u32,
                    h_object_buffer: u32,
                    gp_fifo_offset: u64,
                    gp_fifo_entries: u32,
                    h_context_share: u32,
                    h_userd: u32,
                    userd_offset: u64,
                }
                let o = |f: &str| self.abi_off(&format!("NV_CHANNEL_ALLOC_PARAMS.{f}"));
                let c = Ch {
                    h_object_error: u32_at(params, 0),
                    h_object_buffer: u32_at(params, 4),
                    gp_fifo_offset: u64_at(params, o("gpFifoOffset")),
                    gp_fifo_entries: u32_at(params, o("gpFifoEntries")),
                    h_context_share: u32_at(params, o("hContextShare")),
                    h_userd: u32_at(params, o("hUserdMemory")),
                    userd_offset: u64_at(params, o("userdOffset")),
                };
                if self.class_of(c.h_context_share) != Some(FERMI_CONTEXT_SHARE_A)
                    || self.class_of(c.h_object_error) != Some(NV01_MEMORY_SYSTEM)
                    || !c.gp_fifo_entries.is_power_of_two()
                {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                // The ring must be GPU-mapped memory of hObjectBuffer; USERD must fit in hUserdMemory.
                let ring_ok = self.va_maps.iter().any(|m| {
                    m.2 == c.h_object_buffer
                        && c.gp_fifo_offset >= m.0
                        && c.gp_fifo_offset + 8 * c.gp_fifo_entries as u64 <= m.0 + m.1
                });
                let userd_ok = matches!(self.objects.get(&c.h_userd), Some(Object { kind: Kind::Memory { size, .. }, .. }) if c.userd_offset + 0x200 <= *size);
                if !ring_ok || !userd_ok {
                    self.errors.push("GPFIFO ring/USERD not inside the given memory".into());
                    return NV_ERR_INVALID_ARGUMENT;
                }
                let index = self.channels.len();
                self.channels.push(ChannelState {
                    handle: 0,
                    ring_va: c.gp_fifo_offset,
                    entries: c.gp_fifo_entries,
                    userd: c.h_userd,
                    userd_off: c.userd_offset,
                    token: FAKE_TOKEN_BASE + index as u32,
                    gp_get: 0,
                    subc: [0; 8],
                    regs: HashMap::new(),
                });
                Kind::Channel { index }
            }
            ADA_COMPUTE_A | AMPERE_DMA_COPY_B => Kind::Engine,
            GT200_DEBUGGER => Kind::Debugger,
            _ => unreachable!(),
        };
        let h = self.next_handle;
        self.next_handle += 1;
        if let Kind::Channel { index } = kind {
            self.channels[index].handle = h;
        }
        self.objects.insert(h, Object { parent: p.hObjectParent, class, kind, backing });
        p.hObjectNew = h;
        self.log.push(format!("alloc {class:#x} under {:#x} -> {h:#x}", p.hObjectParent));
        NV_OK
    }

    fn rm_free(&mut self, root: NvHandle, h: NvHandle) -> u32 {
        if root != self.client || !self.objects.contains_key(&h) {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        if h == self.client {
            self.objects.clear();
            self.va_maps.clear();
            self.log.push("free client".into());
            return NV_OK;
        }
        if self.va_maps.iter().any(|m| m.2 == h) {
            self.errors.push(format!("free of {h:#x} while still GPU-mapped"));
        }
        self.objects.remove(&h);
        self.log.push(format!("free {h:#x}"));
        NV_OK
    }

    fn rm_control(&mut self, p: &NVOS54_PARAMETERS) -> u32 {
        if p.hClient != self.client {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        let class = match self.class_of(p.hObject) {
            Some(c) => c,
            None => return NV_ERR_INVALID_OBJECT_HANDLE,
        };
        // SAFETY: the client passes its own live parameter block.
        let params = unsafe { std::slice::from_raw_parts_mut(p.params as *mut u8, p.paramsSize as usize) };
        let want = |n: usize, c: u32| params.len() == n && class == c;
        self.log.push(format!("control {:#x} on {:#x}", p.cmd, p.hObject));
        match p.cmd {
            NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2 => {
                if !want(size_of::<NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS>(), NV01_ROOT_CLIENT) {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                let mut q: NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS = rd(params);
                if q.gpuId != 0x100 {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                q.deviceInstance = 0;
                wr(params, &q);
            }
            NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2 => {
                if !want(size_of::<NV0080_CTRL_GPU_GET_CLASSLIST_V2_PARAMS>(), NV01_DEVICE_0) {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                let mut q: NV0080_CTRL_GPU_GET_CLASSLIST_V2_PARAMS = Pod::zeroed();
                let list = [
                    NV01_MEMORY_SYSTEM,
                    NV01_MEMORY_LOCAL_USER,
                    NV01_MEMORY_VIRTUAL,
                    FERMI_VASPACE_A,
                    KEPLER_CHANNEL_GROUP_A,
                    AMPERE_CHANNEL_GPFIFO_A,
                    TURING_USERMODE_A,
                    AMPERE_COMPUTE_A,
                    AMPERE_COMPUTE_B,
                    ADA_COMPUTE_A,
                    AMPERE_DMA_COPY_B,
                    GT200_DEBUGGER,
                ];
                q.classList[..list.len()].copy_from_slice(&list);
                q.numClasses = list.len() as u32;
                wr(params, &q);
            }
            NV2080_CTRL_CMD_GPU_GET_NAME_STRING => {
                if !want(size_of::<NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS>(), NV20_SUBDEVICE_0) {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                let mut q: NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS = rd(params);
                set_cstr(&mut q.gpuNameString, "Fake RTX 4090 (software)");
                wr(params, &q);
            }
            NV2080_CTRL_CMD_GR_GET_INFO => {
                if !want(size_of::<NV2080_CTRL_GR_GET_INFO_PARAMS>(), NV20_SUBDEVICE_0) {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                let q: NV2080_CTRL_GR_GET_INFO_PARAMS = rd(params);
                // Embedded user pointer: the list lives in the caller's memory.
                let list = unsafe {
                    std::slice::from_raw_parts_mut(q.grInfoList as *mut NV2080_CTRL_GR_INFO, q.grInfoListSize as usize)
                };
                for e in list {
                    e.data = *self.gr.get(&e.index).unwrap_or(&0);
                }
            }
            NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN => {
                if !want(4, AMPERE_CHANNEL_GPFIFO_A) {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                let idx = match &self.objects[&p.hObject].kind {
                    Kind::Channel { index } => *index,
                    _ => unreachable!(),
                };
                params.copy_from_slice(&self.channels[idx].token.to_le_bytes());
            }
            NVA06C_CTRL_CMD_GPFIFO_SCHEDULE => {
                if !want(size_of::<NVA06C_CTRL_GPFIFO_SCHEDULE_PARAMS>(), KEPLER_CHANNEL_GROUP_A) {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                let q: NVA06C_CTRL_GPFIFO_SCHEDULE_PARAMS = rd(params);
                if let Kind::Tsg { scheduled } = &mut self.objects.get_mut(&p.hObject).unwrap().kind {
                    *scheduled = q.bEnable != 0;
                }
            }
            _ => return NV_ERR_NOT_SUPPORTED,
        }
        NV_OK
    }

    fn rm_map_memory(&mut self, p: &mut nv_ioctl_nvos33_parameters_with_fd) -> u32 {
        let q = &mut p.params;
        if q.hClient != self.client || self.class_of(q.hDevice) != Some(NV01_DEVICE_0) {
            return NV_ERR_INVALID_OBJECT_HANDLE;
        }
        let (size, bar) = match self.objects.get(&q.hMemory) {
            Some(Object { kind: Kind::Memory { kind, size }, .. }) => (*size, *kind == MemKind::Vid),
            Some(Object { kind: Kind::Usermode, .. }) => (0x10000, true),
            _ => return NV_ERR_INVALID_OBJECT_HANDLE,
        };
        if q.length == 0 || q.offset + q.length > size {
            return NV_ERR_INVALID_ARGUMENT;
        }
        let Some(f) = self.files.get_mut(&p.fd) else { return NV_ERR_INVALID_ARGUMENT };
        // nv-mmap.c: BAR (vidmem, usermode) mappings need a registered GPU node, system memory the control node.
        let node_ok = if bar { f.gpu.is_some() && f.registered } else { f.gpu.is_none() };
        if f.map.is_some() || !node_ok {
            self.errors.push(format!("map_memory of {:#x} through wrong/used fd {}", q.hMemory, p.fd));
            return NV_ERR_INVALID_ARGUMENT;
        }
        f.map = Some((q.hMemory, q.offset, q.length));
        q.pLinearAddress = 0x7f00_0000_0000 + q.hMemory as u64 * 0x1000;
        self.log.push(format!("map_memory {:#x} via fd {}", q.hMemory, p.fd));
        NV_OK
    }

    fn rm_map_dma(&mut self, p: &mut NVOS46_PARAMETERS) -> u32 {
        let limit = match self.objects.get(&p.hDma) {
            Some(Object { kind: Kind::Virtual { limit }, .. }) => *limit,
            _ => return NV_ERR_INVALID_OBJECT_HANDLE,
        };
        let size = match self.objects.get(&p.hMemory) {
            Some(Object { kind: Kind::Memory { size, .. }, .. }) => *size,
            _ => return NV_ERR_INVALID_OBJECT_HANDLE,
        };
        if p.flags & (1 << 15) != 0 {
            self.errors.push("NVOS46 DMA_OFFSET_FIXED used (we expect the RM to pick)".into());
            return NV_ERR_INVALID_ARGUMENT;
        }
        if p.offset != 0 || p.length != size {
            return NV_ERR_INVALID_ARGUMENT;
        }
        let align = if size >= (2 << 20) { 2 << 20 } else { 0x10000 };
        let va = self.next_va.div_ceil(align) * align;
        if va + size - 1 > limit {
            return NV_ERR_INVALID_ARGUMENT;
        }
        self.next_va = va + size;
        self.va_maps.push((va, size, p.hMemory));
        p.dmaOffset = va;
        self.log.push(format!("map_dma {:#x} -> {va:#x}", p.hMemory));
        NV_OK
    }
}

/// GPU-side view of memory: translates GPU VAs to host bytes.
pub struct GpuMem<'a> {
    st: &'a State,
}

impl GpuMem<'_> {
    /// Host pointer for `len` bytes at `va`; the range must lie in one mapping.
    pub fn ptr(&self, va: u64, len: u64) -> std::result::Result<*mut u8, String> {
        for &(base, size, h) in &self.st.va_maps {
            if va >= base && va + len <= base + size {
                let b = self.st.objects[&h].backing.as_ref().unwrap();
                return Ok(unsafe { b.ptr().add((va - base) as usize) });
            }
        }
        Err(format!("GPU page fault: {len:#x} bytes at VA {va:#x}"))
    }
    pub fn read(&self, va: u64, out: &mut [u8]) -> std::result::Result<(), String> {
        let p = self.ptr(va, out.len() as u64)?;
        unsafe { std::ptr::copy_nonoverlapping(p, out.as_mut_ptr(), out.len()) };
        Ok(())
    }
    pub fn bytes(&self, va: u64, len: usize) -> std::result::Result<Vec<u8>, String> {
        let mut v = vec![0; len];
        self.read(va, &mut v)?;
        Ok(v)
    }
    pub fn f32s(&self, va: u64, n: usize) -> Vec<f32> {
        self.bytes(va, n * 4)
            .unwrap_or_else(|e| panic!("{e}"))
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect()
    }
    pub fn put_f32s(&self, va: u64, v: &[f32]) {
        let b: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        self.write(va, &b).unwrap_or_else(|e| panic!("{e}"));
    }
    pub fn write(&self, va: u64, data: &[u8]) -> std::result::Result<(), String> {
        let p = self.ptr(va, data.len() as u64)?;
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len()) };
        Ok(())
    }
}

fn memory_ptr(st: &State, h: NvHandle, off: u64) -> *mut u8 {
    unsafe { st.objects[&h].backing.as_ref().unwrap().ptr().add(off as usize) }
}

fn gpu_thread(st: Arc<Mutex<State>>, stop: Arc<AtomicBool>) {
    let g = Golden::load();
    while !stop.load(Ordering::SeqCst) {
        let mut s = st.lock().unwrap();
        // Find the usermode object (doorbell page).
        let db = s.objects.iter().find(|(_, o)| matches!(o.kind, Kind::Usermode)).map(|(h, _)| *h);
        let token = db.map(|h| {
            let p = memory_ptr(&s, h, g.consts["NVC361_NOTIFY_CHANNEL_PENDING"]) as *const AtomicU32;
            unsafe { (*p).swap(0, Ordering::SeqCst) }
        });
        match token {
            Some(t) if t != 0 => {
                s.doorbells.push(t);
                if let Err(e) = service(&mut s, &g, t) {
                    s.errors.push(e);
                }
            }
            _ => {
                drop(s);
                std::thread::sleep(Duration::from_micros(20));
            }
        }
    }
}

fn service(s: &mut State, g: &Golden, token: u32) -> std::result::Result<(), String> {
    let ci =
        s.channels.iter().position(|c| c.token == token).ok_or(format!("doorbell with unknown token {token:#x}"))?;
    let h = s.channels[ci].handle;
    let tsg = s.objects.get(&h).ok_or("doorbell for freed channel")?.parent;
    if !matches!(s.objects[&tsg].kind, Kind::Tsg { scheduled: true }) {
        return Err("work submitted before the TSG was scheduled".into());
    }
    let put_off = g.offsets["AmpereAControlGPFifo.GPPut"];
    let get_off = g.offsets["AmpereAControlGPFifo.GPGet"];
    let (userd, uoff) = (s.channels[ci].userd, s.channels[ci].userd_off);
    let put = unsafe { std::ptr::read_volatile(memory_ptr(s, userd, uoff + put_off) as *const u32) };
    let entries = s.channels[ci].entries;
    if put >= entries {
        return Err(format!("GPPut {put} out of range"));
    }
    while s.channels[ci].gp_get != put {
        let get = s.channels[ci].gp_get;
        let ring = s.channels[ci].ring_va;
        let mem = GpuMem { st: s };
        let e = mem.bytes(ring + get as u64 * 8, 8)?;
        let (e0, e1) =
            (u32::from_le_bytes(e[0..4].try_into().unwrap()), u32::from_le_bytes(e[4..8].try_into().unwrap()));
        let f = |name: &str, w: u32| get_bits(&w.to_le_bytes(), g.field(name));
        let addr = (f("NVC56F_GP_ENTRY0_GET", e0) << 2) | (f("NVC56F_GP_ENTRY1_GET_HI", e1) << 32);
        let len = f("NVC56F_GP_ENTRY1_LENGTH", e1) as usize;
        if f("NVC56F_GP_ENTRY1_LEVEL", e1) != g.consts["NVC56F_GP_ENTRY1_LEVEL_MAIN"] || len == 0 {
            return Err("bad GP entry".into());
        }
        let raw = mem.bytes(addr, len * 4)?;
        let words: Vec<u32> = raw.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
        run_pushbuf(s, g, ci, &words)?;
        s.channels[ci].gp_get = (get + 1) % entries;
        unsafe { std::ptr::write_volatile(memory_ptr(s, userd, uoff + get_off) as *mut u32, s.channels[ci].gp_get) };
    }
    Ok(())
}

fn run_pushbuf(s: &mut State, g: &Golden, ci: usize, words: &[u32]) -> std::result::Result<(), String> {
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        let b = w.to_le_bytes();
        let op = get_bits(&b, g.field("NVC56F_DMA_INCR_OPCODE"));
        let subc = get_bits(&b, g.field("NVC56F_DMA_INCR_SUBCHANNEL")) as u32;
        let mthd = (get_bits(&b, g.field("NVC56F_DMA_INCR_ADDRESS")) as u32) << 2;
        let count = get_bits(&b, g.field("NVC56F_DMA_INCR_COUNT")) as usize;
        i += 1;
        if op == g.consts["NVC56F_DMA_IMMD_OPCODE_VALUE"] {
            let data = get_bits(&b, g.field("NVC56F_DMA_IMMD_DATA")) as u32;
            method(s, g, ci, subc, mthd, data)?;
            continue;
        }
        if i + count > words.len() {
            return Err("method data runs past the GP entry".into());
        }
        for k in 0..count {
            let m = if op == g.consts["NVC56F_DMA_INCR_OPCODE_VALUE"] {
                mthd + 4 * k as u32
            } else if op == g.consts["NVC56F_DMA_NONINCR_OPCODE_VALUE"] {
                mthd
            } else if op == g.consts["NVC56F_DMA_ONEINCR_OPCODE_VALUE"] {
                mthd + if k == 0 { 0 } else { 4 }
            } else {
                return Err(format!("unknown pushbuffer opcode {op}"));
            };
            method(s, g, ci, subc, m, words[i + k])?;
        }
        i += count;
    }
    Ok(())
}

fn method(s: &mut State, g: &Golden, ci: usize, subc: u32, m: u32, data: u32) -> std::result::Result<(), String> {
    let c = |n: &str| g.consts[n] as u32;
    if m == c("NVC56F_SET_OBJECT") {
        let ch = s.channels[ci].handle;
        if !s.objects.values().any(|o| o.parent == ch && o.class == data) {
            return Err(format!("SET_OBJECT {data:#x} not allocated on this channel"));
        }
        s.channels[ci].subc[subc as usize] = data;
        return Ok(());
    }
    s.channels[ci].regs.insert((subc, m), data);
    let reg = |s: &State, sc: u32, n: &str| *s.channels[ci].regs.get(&(sc, c(n))).unwrap_or(&0);
    if m < 0x100 {
        // Host (channel) methods, any subchannel.
        if m == c("NVC56F_SEM_EXECUTE") {
            let b = data.to_le_bytes();
            let addr = (reg(s, subc, "NVC56F_SEM_ADDR_LO") as u64)
                | ((reg(s, subc, "NVC56F_SEM_ADDR_HI") as u64 & 0xff) << 32);
            let payload =
                (reg(s, subc, "NVC56F_SEM_PAYLOAD_LO") as u64) | ((reg(s, subc, "NVC56F_SEM_PAYLOAD_HI") as u64) << 32);
            let size64 = get_bits(&b, g.field("NVC56F_SEM_EXECUTE_PAYLOAD_SIZE"))
                == g.consts["NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_64BIT"];
            let op = get_bits(&b, g.field("NVC56F_SEM_EXECUTE_OPERATION"));
            if addr & 3 != 0 {
                return Err("semaphore address not aligned".into());
            }
            let mem = GpuMem { st: s };
            if op == g.consts["NVC56F_SEM_EXECUTE_OPERATION_RELEASE"] {
                if size64 {
                    mem.write(addr, &payload.to_le_bytes())?;
                } else {
                    mem.write(addr, &(payload as u32).to_le_bytes())?;
                }
                s.sem_releases += 1;
            } else {
                return Err(format!("semaphore operation {op} not emulated"));
            }
        }
        return Ok(());
    }
    let class = s.channels[ci].subc[subc as usize];
    match class {
        0 => Err(format!("method {m:#x} on unbound subchannel {subc}")),
        AMPERE_DMA_COPY_B if m == c("NVC7B5_LAUNCH_DMA") => {
            let b = data.to_le_bytes();
            let fl = |n: &str| get_bits(&b, g.field(n));
            if fl("NVC7B5_LAUNCH_DMA_DATA_TRANSFER_TYPE")
                != g.consts["NVC7B5_LAUNCH_DMA_DATA_TRANSFER_TYPE_NON_PIPELINED"]
                || fl("NVC7B5_LAUNCH_DMA_SRC_MEMORY_LAYOUT") != 1
                || fl("NVC7B5_LAUNCH_DMA_DST_MEMORY_LAYOUT") != 1
                || fl("NVC7B5_LAUNCH_DMA_MULTI_LINE_ENABLE") != 0
            {
                return Err(format!("unsupported LAUNCH_DMA {data:#x}"));
            }
            let src =
                ((reg(s, subc, "NVC7B5_OFFSET_IN_UPPER") as u64) << 32) | reg(s, subc, "NVC7B5_OFFSET_IN_LOWER") as u64;
            let dst = ((reg(s, subc, "NVC7B5_OFFSET_OUT_UPPER") as u64) << 32)
                | reg(s, subc, "NVC7B5_OFFSET_OUT_LOWER") as u64;
            let len = reg(s, subc, "NVC7B5_LINE_LENGTH_IN") as usize;
            let mem = GpuMem { st: s };
            let tmp = mem.bytes(src, len)?;
            mem.write(dst, &tmp)?;
            s.copies += 1;
            Ok(())
        }
        ADA_COMPUTE_A if m == c("NVC6C0_SEND_SIGNALING_PCAS2_B") => {
            if data != c("NVC6C0_SEND_SIGNALING_PCAS2_B_PCAS_ACTION_PREFETCH_SCHEDULE") {
                return Err(format!("PCAS action {data:#x}"));
            }
            let qmd_va = (reg(s, subc, "NVC6C0_SEND_PCAS_A") as u64) << 8;
            s.pending_grids.push((ci, subc, qmd_va));
            Ok(())
        }
        ADA_COMPUTE_A if m == c("NVC6C0_WAIT_FOR_IDLE") => {
            let mine: Vec<_> = s.pending_grids.iter().copied().filter(|p| p.0 == ci).collect();
            s.pending_grids.retain(|p| p.0 != ci);
            for (pci, psubc, qmd_va) in mine {
                launch(s, g, pci, psubc, qmd_va)?;
            }
            Ok(())
        }
        AMPERE_DMA_COPY_B | ADA_COMPUTE_A => Ok(()), // state methods: recorded above
        other => Err(format!("class {other:#x} not emulated")),
    }
}

fn launch(s: &mut State, g: &Golden, ci: usize, subc: u32, qmd_va: u64) -> std::result::Result<(), String> {
    let c = |n: &str| g.consts[n] as u32;
    let reg = |n: &str| *s.channels[ci].regs.get(&(subc, c(n))).unwrap_or(&0) as u64;
    // Compute state from the init pushbuffer must be in place.
    let lmem = (reg("NVC6C0_SET_SHADER_LOCAL_MEMORY_A") << 32) | reg("NVC6C0_SET_SHADER_LOCAL_MEMORY_B");
    let lwin = (reg("NVC6C0_SET_SHADER_LOCAL_MEMORY_WINDOW_A") << 32) | reg("NVC6C0_SET_SHADER_LOCAL_MEMORY_WINDOW_B");
    let swin =
        (reg("NVC6C0_SET_SHADER_SHARED_MEMORY_WINDOW_A") << 32) | reg("NVC6C0_SET_SHADER_SHARED_MEMORY_WINDOW_B");
    let lmem_tpc = (reg("NVC6C0_SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_A") << 32)
        | reg("NVC6C0_SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_B");
    let mem = GpuMem { st: s };
    if lwin == 0 || swin == 0 || lmem_tpc == 0 || mem.ptr(lmem, lmem_tpc).is_err() {
        return Err("launch without local/shared memory setup".into());
    }
    if reg("NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI") == 0 {
        return Err("launch without shader cache invalidate".into());
    }
    let qmd = mem.bytes(qmd_va, 0x100)?;
    let q = |n: &str| get_bits(&qmd, g.qmd(n));
    if q("QMD_MAJOR_VERSION") != 3 || q("QMD_VERSION") != 0 || q("SASS_VERSION") != 0x89 {
        return Err("QMD version / SASS version".into());
    }
    if q("CONSTANT_BUFFER_VALID_0") != 1 {
        return Err("cbuf0 not valid".into());
    }
    let prog = q("PROGRAM_ADDRESS_LOWER") | (q("PROGRAM_ADDRESS_UPPER") << 32);
    let prefetch = (q("PROGRAM_PREFETCH_ADDR_LOWER_SHIFTED") | (q("PROGRAM_PREFETCH_ADDR_UPPER_SHIFTED") << 32)) << 8;
    if prefetch != prog {
        return Err("program prefetch address differs from program address".into());
    }
    let cb_va = q("CONSTANT_BUFFER_ADDR_LOWER_0") | (q("CONSTANT_BUFFER_ADDR_UPPER_0") << 32);
    let cb_size = q("CONSTANT_BUFFER_SIZE_SHIFTED4_0") as usize; // crate stores bytes, as tinygrad
    let grid = [q("CTA_RASTER_WIDTH") as u32, q("CTA_RASTER_HEIGHT") as u32, q("CTA_RASTER_DEPTH") as u32];
    let block =
        [q("CTA_THREAD_DIMENSION0") as u32, q("CTA_THREAD_DIMENSION1") as u32, q("CTA_THREAD_DIMENSION2") as u32];
    let cbuf0 = mem.bytes(cb_va, cb_size)?;
    let w = |i: usize| u32::from_le_bytes(cbuf0[i * 4..i * 4 + 4].try_into().unwrap()) as u64;
    if w(6) | (w(7) << 32) != swin || w(8) | (w(9) << 32) != lwin {
        return Err("cbuf0 driver words do not match the shared/local windows".into());
    }
    let ki = s
        .kernels
        .iter()
        .position(|k| GpuMem { st: s }.bytes(prog, k.text.len()).is_ok_and(|b| b == k.text))
        .ok_or("no known SASS at the QMD program address")?;
    let rec = LaunchRecord { kernel: s.kernels[ki].name.clone(), grid, block, qmd, cbuf0 };
    let run = s.kernels[ki].run;
    let params = rec.cbuf0[0x160..].to_vec();
    run(&GpuMem { st: s }, &rec, &params);
    s.launches.push(rec);
    Ok(())
}

// --- CPU reference kernels (thread-by-thread over the decoded grid) ---------------------

fn p_u64(p: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(p[off..off + 8].try_into().unwrap())
}
fn p_u32(p: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(p[off..off + 4].try_into().unwrap())
}

/// vecadd(a, b, c, n): params at 0, 8, 16, 24 (natural alignment, PTX ABI).
pub fn soft_vecadd(m: &GpuMem, r: &LaunchRecord, p: &[u8]) {
    let (a, b, c, n) = (p_u64(p, 0), p_u64(p, 8), p_u64(p, 16), p_u32(p, 24) as usize);
    let threads = (r.grid[0] * r.block[0]) as usize;
    let cnt = n.min(threads);
    let (av, bv) = (m.f32s(a, cnt), m.f32s(b, cnt));
    let cv: Vec<f32> = av.iter().zip(&bv).map(|(x, y)| x + y).collect();
    m.put_f32s(c, &cv);
}

/// sgemm_tiled(A, B, C, M, N, K, alpha, beta), row-major, 16x16 blocks.
pub fn soft_sgemm(m: &GpuMem, r: &LaunchRecord, p: &[u8]) {
    let (a, b, c) = (p_u64(p, 0), p_u64(p, 8), p_u64(p, 16));
    let (mm, nn, kk) = (p_u32(p, 24) as usize, p_u32(p, 28) as usize, p_u32(p, 32) as usize);
    let (alpha, beta) = (f32::from_bits(p_u32(p, 36)), f32::from_bits(p_u32(p, 40)));
    assert_eq!(r.block, [16, 16, 1], "sgemm needs 16x16 blocks");
    let (av, bv) = (m.f32s(a, mm * kk), m.f32s(b, kk * nn));
    let mut cv = m.f32s(c, mm * nn);
    for by in 0..r.grid[1] as usize {
        for bx in 0..r.grid[0] as usize {
            for ty in 0..16 {
                for tx in 0..16 {
                    let (row, col) = (by * 16 + ty, bx * 16 + tx);
                    if row < mm && col < nn {
                        let mut acc = 0f32;
                        for k in 0..kk {
                            acc = av[row * kk + k].mul_add(bv[k * nn + col], acc);
                        }
                        cv[row * nn + col] = acc.mul_add(alpha, cv[row * nn + col] * beta);
                    }
                }
            }
        }
    }
    m.put_f32s(c, &cv);
}

pub fn default_version() -> &'static str {
    RM_VERSION
}
