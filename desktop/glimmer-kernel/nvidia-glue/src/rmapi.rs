//! The RM API for clients outside the kernel's own driver: what Linux
//! exposes as /dev/nvidiactl and /dev/nvidiaN (nv.c `nvidia_open`,
//! `nvidia_ioctl`, `nvidia_mmap`, `nvidia_poll`, `nvidia_close`), as plain
//! Rust calls. The Linux ABI layer turns a process's open/ioctl/mmap/poll
//! on those paths into these.
//!
//! - [`RmFile::open`] is an open file (`nv_linux_file_private_t`).
//! - [`rm_ioctl`] runs one `NV_ESC_*` command on an argument buffer already
//!   copied into the kernel. Pointers inside it (`NV_ESC_IOCTL_XFER_CMD`,
//!   RM control parameters) are user addresses, read through
//!   `Host::copy_from_user`/`copy_to_user` in the calling process.
//! - [`rm_mmap_info`] says which physical memory an mmap of the file maps,
//!   after the process has asked the RM for a mapping
//!   (`NV_ESC_RM_MAP_MEMORY` with this file's fd).
//! - [`RmFile::poll`] and [`RmFile::set_waker`] are `nvidia_poll`.
//!
//! Errors are negative errno values, as Linux returns them.

use crate::bindings::*;
use crate::host::Cache;
use crate::kms::lock::Spin;
use crate::nv::gpu::{self, Gpu};
use crate::nv::memory::Alloc;
use crate::os::mem::{heap_free, heap_new};
use crate::status::*;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::{null_mut, NonNull};
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering::*};

pub const EPERM: i32 = 1;
pub const EIO: i32 = 5;
pub const ENXIO: i32 = 6;
pub const ENOMEM: i32 = 12;
pub const EACCES: i32 = 13;
pub const EFAULT: i32 = 14;
pub const EBUSY: i32 = 16;
pub const ENODEV: i32 = 19;
pub const EINVAL: i32 = 22;
pub const ERANGE: i32 = 34;

// ------------------------------------------------------------- open files

/// Called when an event arrives for a file (wake its pollers).
pub type Waker = fn(arg: usize);

/// Linux `nv_linux_file_private_t`. `nvfp` must stay first: the RM hands
/// back `*mut nv_file_private_t` and we cast it to this.
#[repr(C)]
struct FilePriv {
    nvfp: nv_file_private_t,
    nv: *mut nv_state_t,
    gpu: Option<NonNull<Gpu>>,
    refs: AtomicUsize,
    open_rc: i32,
    adapter_status: u32,
    /// `fileVaLock`: readers count up, a writer holds -1.
    va_lock: AtomicI32,
    mapping_list: *mut nv_alloc_mapping_list_node_t,
    events: Spin<VecDeque<nv_event_t>>,
    dataless_event_pending: AtomicBool,
    waker: Spin<Option<(Waker, usize)>>,
    attached_gpus: Spin<Vec<u32>>,
}

unsafe fn fp<'a>(nvfp: *mut nv_file_private_t) -> &'a mut FilePriv {
    unsafe { &mut *(nvfp as *mut FilePriv) }
}

/// One open of nvidiactl or nvidiaN. Clones share the open (like a dup'd
/// fd); the last drop closes it (`nvidia_close`).
pub struct RmFile(NonNull<FilePriv>);

unsafe impl Send for RmFile {}
unsafe impl Sync for RmFile {}

impl RmFile {
    /// Open the control device (`None`, /dev/nvidiactl) or GPU `minor`
    /// (/dev/nvidiaN). Opening a GPU starts it if it is not running yet,
    /// which boots the GSP and takes seconds.
    pub fn open(minor: Option<u32>) -> Result<RmFile, i32> {
        let (nv, gpu) = match minor {
            None => {
                let ctl = crate::driver::ctl_state();
                if ctl.is_null() {
                    return Err(-ENODEV);
                }
                // nvidia_ctl_open
                unsafe { (*ctl).flags |= (NV_FLAG_INITIALIZED | NV_FLAG_CONTROL) as i32 };
                (ctl, None)
            }
            Some(m) => {
                let g = gpu::gpus_mut().get_mut(m as usize).ok_or(-ENODEV)?;
                let gp = *g as *mut Gpu;
                let nv = unsafe { (*gp).nv };
                if gpu::open_device(unsafe { &mut *gp }).is_err() {
                    return Err(-EIO);
                }
                (nv, NonNull::new(gp))
            }
        };
        let p = unsafe { heap_new::<FilePriv>() };
        if p.is_null() {
            if let Some(g) = gpu {
                gpu::close_device(unsafe { g.as_ref() });
            }
            return Err(-ENOMEM);
        }
        unsafe {
            // heap_new zeroes; the Rust-owned fields need real values.
            core::ptr::write(&mut (*p).events, Spin::new(VecDeque::new()));
            core::ptr::write(&mut (*p).waker, Spin::new(None));
            core::ptr::write(&mut (*p).attached_gpus, Spin::new(Vec::new()));
            (*p).nv = nv;
            (*p).gpu = gpu;
            (*p).refs.store(1, Release);
        }
        Ok(RmFile(unsafe { NonNull::new_unchecked(p) }))
    }

    fn inner(&self) -> &FilePriv {
        unsafe { self.0.as_ref() }
    }

    fn nvfp(&self) -> *mut nv_file_private_t {
        self.0.as_ptr() as *mut nv_file_private_t
    }

    /// The control device (nvidiactl) rather than a GPU.
    pub fn is_control(&self) -> bool {
        self.inner().gpu.is_none()
    }

    /// Call `waker(arg)` whenever an event is posted to this file.
    pub fn set_waker(&self, waker: Option<(Waker, usize)>) {
        self.inner().waker.with(|w| *w = waker);
    }

    /// `nvidia_poll`: true when the file is readable (an event is queued).
    /// A dataless event counts once, as on Linux.
    pub fn poll(&self) -> bool {
        let f = self.inner();
        let data = f.events.with(|q| !q.is_empty());
        let dataless = f.dataless_event_pending.swap(false, AcqRel);
        data || dataless
    }

    fn into_raw(self) -> *mut FilePriv {
        let p = self.0.as_ptr();
        core::mem::forget(self);
        p
    }
}

impl Clone for RmFile {
    fn clone(&self) -> Self {
        self.inner().refs.fetch_add(1, AcqRel);
        RmFile(self.0)
    }
}

impl Drop for RmFile {
    fn drop(&mut self) {
        if self.inner().refs.fetch_sub(1, AcqRel) != 1 {
            return;
        }
        let p = self.0.as_ptr();
        unsafe {
            let f = &mut *p;
            // nvidia_close / nvidia_ctl_close
            rm_cleanup_file_private(null_mut(), f.nv, &mut f.nvfp);
            let attached = f.attached_gpus.with(core::mem::take);
            for id in attached.into_iter().filter(|&id| id != 0) {
                gpu::dev_put(id, false);
            }
            let mut n = f.mapping_list;
            while !n.is_null() {
                let next = (*n).pNext;
                crate::os::mem::os_free_mem(n as *mut c_void);
                n = next;
            }
            if let Some(g) = f.gpu {
                gpu::close_device(g.as_ref());
            }
            core::ptr::drop_in_place(&mut f.events);
            core::ptr::drop_in_place(&mut f.waker);
            core::ptr::drop_in_place(&mut f.attached_gpus);
            heap_free(p as *mut u8);
        }
    }
}

// ------------------------------------------------------------------ ioctl

/// Linux `nv_validate_ioctl_data`: the RM's table first, then the glue's.
fn validate(cmd: u32, size: usize) -> Result<(), i32> {
    let st = unsafe { rm_validate_ioctls(null_mut(), cmd, size as u32) };
    if st != NV_ERR_INVALID_COMMAND {
        return if st == NV_OK { Ok(()) } else { Err(-EINVAL) };
    }
    use core::mem::size_of;
    let (param, array) = match cmd {
        NV_ESC_CHECK_VERSION_STR => (size_of::<nv_ioctl_rm_api_version_t>(), false),
        NV_ESC_IOCTL_XFER_CMD => (size_of::<nv_ioctl_xfer_t>(), false),
        NV_ESC_ATTACH_GPUS_TO_FD => (size_of::<NvU32>(), true),
        NV_ESC_CARD_INFO => (size_of::<nv_ioctl_card_info_t>(), true),
        NV_ESC_QUERY_DEVICE_INTR => (size_of::<nv_ioctl_query_device_intr_t>(), false),
        NV_ESC_SYS_PARAMS => (size_of::<nv_ioctl_sys_params_t>(), false),
        NV_ESC_EXPORT_TO_DMABUF_FD => (size_of::<nv_ioctl_export_to_dma_buf_fd_t>(), false),
        NV_ESC_WAIT_OPEN_COMPLETE => (size_of::<nv_ioctl_wait_open_complete_t>(), false),
        NV_ESC_NUMA_INFO => (size_of::<nv_ioctl_numa_info_t>(), false),
        NV_ESC_SET_NUMA_STATUS => (size_of::<nv_ioctl_set_numa_status_t>(), false),
        _ => {
            crate::nvlog!("unknown RM ioctl {:#x}", cmd);
            return Err(-EINVAL);
        }
    };
    let ok = if array { size != 0 && size % param == 0 } else { size == param };
    if ok { Ok(()) } else { Err(-EINVAL) }
}

static MEMBLOCK_SIZE: AtomicUsize = AtomicUsize::new(0);

/// One ioctl (Linux `nvidia_ioctl`). `cmd` is the command number
/// (`_IOC_NR`, an `NV_ESC_*` value) and `args` the argument block
/// (`_IOC_SIZE` bytes) already in kernel memory; results are written back
/// into it, also on most errors, as Linux copies out.
pub fn rm_ioctl(file: &RmFile, cmd: u32, args: &mut [u8]) -> Result<(), i32> {
    validate(cmd, args.len())?;
    if cmd == NV_ESC_IOCTL_XFER_CMD {
        let x: nv_ioctl_xfer_t = unsafe { core::ptr::read_unaligned(args.as_ptr() as *const _) };
        let size = x.size as usize;
        if size > NV_ABSOLUTE_MAX_IOCTL_SIZE as usize {
            return Err(-EINVAL);
        }
        validate(x.cmd, size)?;
        let mut buf = vec![0u8; size];
        let h = crate::host::host();
        if !h.copy_from_user(buf.as_mut_ptr(), x.ptr as u64, size) {
            return Err(-EFAULT);
        }
        let r = dispatch(file, x.cmd, &mut buf);
        if !h.copy_to_user(x.ptr as u64, buf.as_ptr(), size) {
            return Err(-EFAULT);
        }
        return r;
    }
    dispatch(file, cmd, args)
}

fn dispatch(file: &RmFile, cmd: u32, args: &mut [u8]) -> Result<(), i32> {
    let f = file.inner();
    let a = args.as_mut_ptr() as *mut c_void;
    let size = args.len();
    if cmd == NV_ESC_WAIT_OPEN_COMPLETE {
        let p = a as *mut nv_ioctl_wait_open_complete_t;
        unsafe {
            core::ptr::write_unaligned(
                p,
                nv_ioctl_wait_open_complete_t { rc: f.open_rc, adapterStatus: f.adapter_status },
            )
        };
        return Ok(());
    }
    let nv = f.nv;
    let ctl_only = || if file.is_control() { Ok(()) } else { Err(-EINVAL) };
    let gpu_only = || if file.is_control() { Err(-EINVAL) } else { Ok(()) };
    match cmd {
        NV_ESC_QUERY_DEVICE_INTR => {
            gpu_only()?;
            let regs = unsafe { (*nv).regs };
            if regs.is_null() || unsafe { (*regs).map }.is_null() {
                return Err(-EINVAL);
            }
            let st = unsafe {
                core::ptr::read_volatile((*regs).map.add(NV_RM_DEVICE_INTR_ADDRESS as usize >> 2))
            };
            let p = a as *mut nv_ioctl_query_device_intr_t;
            unsafe { core::ptr::write_unaligned(p, nv_ioctl_query_device_intr_t { intrStatus: st, status: NV_OK }) };
            Ok(())
        }
        NV_ESC_CARD_INFO => {
            ctl_only()?;
            card_info(args)
        }
        NV_ESC_ATTACH_GPUS_TO_FD => {
            ctl_only()?;
            let ids: Vec<u32> = args.chunks_exact(4).map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]])).collect();
            let fresh = f.attached_gpus.with(|g| {
                if g.is_empty() {
                    *g = ids.clone();
                    true
                } else {
                    false
                }
            });
            if !fresh {
                return Err(-EINVAL);
            }
            for (i, &id) in ids.iter().enumerate() {
                if id != 0 && !unsafe { gpu::dev_get(id, false) } {
                    for &prev in ids[..i].iter().filter(|&&p| p != 0) {
                        unsafe { gpu::dev_put(prev, false) };
                    }
                    f.attached_gpus.with(|g| g.clear());
                    return Err(-EINVAL);
                }
            }
            Ok(())
        }
        NV_ESC_CHECK_VERSION_STR => {
            ctl_only()?;
            let st = unsafe { rm_perform_version_check(null_mut(), a, size as u32) };
            if st == NV_OK { Ok(()) } else { Err(-EINVAL) }
        }
        NV_ESC_SYS_PARAMS => {
            ctl_only()?;
            let want = unsafe { core::ptr::read_unaligned(a as *const nv_ioctl_sys_params_t) }.memblock_size as usize;
            match MEMBLOCK_SIZE.compare_exchange(0, want, AcqRel, Acquire) {
                Ok(_) => Ok(()),
                Err(have) if have == want => Ok(()),
                Err(_) => Err(-EBUSY),
            }
        }
        NV_ESC_NUMA_INFO => {
            gpu_only()?;
            let p = a as *mut nv_ioctl_numa_info_t;
            if unsafe { rm_get_gpu_numa_info(null_mut(), nv, p) } != NV_OK {
                return Err(-EBUSY);
            }
            unsafe {
                (*p).status = NV_IOCTL_NUMA_STATUS_DISABLED as i32;
                (*p).use_auto_online = 0;
                (*p).memblock_size = MEMBLOCK_SIZE.load(Acquire) as u64;
            }
            Ok(())
        }
        // No NUMA-onlined GPU memory and no dma-buf on Glimmer.
        NV_ESC_SET_NUMA_STATUS | NV_ESC_EXPORT_TO_DMABUF_FD => Err(-EINVAL),
        _ => {
            let st = unsafe { crate::bindings::rm_ioctl(null_mut(), nv, file.nvfp(), cmd, a, size as u32) };
            if st == NV_OK { Ok(()) } else { Err(-EINVAL) }
        }
    }
}

/// Linux `nvidia_read_card_info`.
fn card_info(args: &mut [u8]) -> Result<(), i32> {
    let n = args.len() / core::mem::size_of::<nv_ioctl_card_info_t>();
    args.fill(0);
    let gpus = gpu::gpus();
    if n < gpus.len() {
        return Err(-EINVAL);
    }
    let out = args.as_mut_ptr() as *mut nv_ioctl_card_info_t;
    let mut i = 0;
    for g in gpus.iter() {
        let nv = unsafe { &*g.nv };
        if nv.flags & NV_FLAG_EXCLUDE as i32 != 0 {
            continue;
        }
        let mut c: nv_ioctl_card_info_t = unsafe { core::mem::zeroed() };
        c.valid = 1;
        c.pci_info = nv.pci_info;
        c.gpu_id = nv.gpu_id;
        c.interrupt_line = nv.interrupt_line as u16;
        unsafe {
            c.reg_address = (*nv.regs).cpu_address;
            c.reg_size = (*nv.regs).size;
            c.fb_address = (*nv.fb).cpu_address;
            c.fb_size = (*nv.fb).size;
        }
        c.minor_number = g.minor;
        unsafe { core::ptr::write_unaligned(out.add(i), c) };
        i += 1;
    }
    Ok(())
}

// ------------------------------------------------------------------- mmap

/// What an mmap of an RM file maps: physical ranges, in order, laid out
/// back to back from the start of the mapping. Keep the plan as long as
/// the mapping lives: for system memory it holds a reference that keeps
/// the pages from being freed under the process.
pub struct MmapPlan {
    pub ranges: Vec<(u64, u64)>,
    pub cache: Cache,
    pub writable: bool,
    hold: *mut c_void,
}

unsafe impl Send for MmapPlan {}
unsafe impl Sync for MmapPlan {}

impl Drop for MmapPlan {
    fn drop(&mut self) {
        if !self.hold.is_null() {
            unsafe { crate::nv::memory::nv_dec_alloc_refcount(null_mut(), self.hold) };
        }
    }
}

fn cache_of(c: u32) -> Cache {
    match c {
        NV_MEMORY_CACHED => Cache::WriteBack,
        NV_MEMORY_WRITECOMBINED => Cache::WriteCombined,
        _ => Cache::Uncached,
    }
}

/// Linux `nvidia_mmap_helper`: `offset` must be 0 (the RM hands out offset
/// 0 for every mapping context) and `len` the mapping's size in bytes.
pub fn rm_mmap_info(file: &RmFile, offset: u64, len: u64) -> Result<MmapPlan, i32> {
    let f = file.inner();
    if f.nvfp.handles.is_null() == false || offset != 0 || len == 0 {
        return Err(-EINVAL);
    }
    let list = unsafe { nv_acquire_file_va(file.nvfp(), 0) };
    let r = (|| {
        let node = unsafe { *list };
        if node.is_null() {
            crate::nvlog!("mmap without an RM mapping context");
            return Err(-EINVAL);
        }
        let ctx = unsafe { &(*node).context };
        let writable = ctx.prot & NV_PROTECT_WRITEABLE != 0;
        if !file.is_control() {
            let area = &ctx.memArea;
            let ranges: Vec<(u64, u64)> = (0..area.numRanges as usize)
                .map(|i| unsafe { *area.pRanges.add(i) })
                .map(|r| (r.start, r.size))
                .collect();
            let total: u64 = ranges.iter().map(|r| r.1).sum();
            if total != len {
                return Err(-ENXIO);
            }
            return Ok(MmapPlan { ranges, cache: cache_of(ctx.caching), writable, hold: null_mut() });
        }
        let at = ctx.alloc;
        if at.is_null() {
            return Err(-EINVAL);
        }
        let a = unsafe { &*(at as *const Alloc) };
        let pages = len.div_ceil(4096) as usize;
        let first = ctx.page_index as usize;
        if first + pages > a.pages.len() {
            return Err(-ERANGE);
        }
        // Merge physically adjacent pages into ranges.
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        for &p in &a.pages[first..first + pages] {
            match ranges.last_mut() {
                Some(r) if r.0 + r.1 == p => r.1 += 4096,
                _ => ranges.push((p, 4096)),
            }
        }
        unsafe { crate::nv::memory::nv_inc_alloc_refcount(at) };
        Ok(MmapPlan { ranges, cache: a.cache, writable, hold: at })
    })();
    unsafe { nv_release_file_va(file.nvfp(), 0) };
    r
}

// ------------------------------------------------ the RM's file callbacks

static FD_RESOLVER: Spin<Option<fn(i32) -> Option<RmFile>>> = Spin::new(None);

/// How the RM finds the file behind an fd number a process passes in an
/// ioctl (for example the fd to map through). The Linux ABI layer installs
/// a resolver over the calling process's fd table.
pub fn set_fd_resolver(f: fn(fd: i32) -> Option<RmFile>) {
    FD_RESOLVER.with(|r| *r = Some(f));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_get_file_private(fd: NvS32, os_private: *mut *mut c_void) -> *mut nv_file_private_t {
    let Some(resolve) = FD_RESOLVER.with(|r| *r) else { return null_mut() };
    match resolve(fd) {
        Some(file) => {
            let p = file.into_raw();
            unsafe { *os_private = p as *mut c_void };
            p as *mut nv_file_private_t
        }
        None => null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_put_file_private(os_private: *mut c_void) {
    if let Some(p) = NonNull::new(os_private as *mut FilePriv) {
        drop(RmFile(p));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_get_state_ptr_from_nvfp(nvfp: *mut nv_file_private_t) -> *mut nv_state_t {
    if nvfp.is_null() { null_mut() } else { unsafe { fp(nvfp) }.nv }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_acquire_file_va(
    nvfp: *mut nv_file_private_t,
    write: NvBool,
) -> *mut *mut nv_alloc_mapping_list_node_t {
    let f = unsafe { fp(nvfp) };
    let h = crate::host::host();
    loop {
        let s = f.va_lock.load(Relaxed);
        let ok = if write != 0 {
            s == 0 && f.va_lock.compare_exchange(0, -1, Acquire, Relaxed).is_ok()
        } else {
            s >= 0 && f.va_lock.compare_exchange(s, s + 1, Acquire, Relaxed).is_ok()
        };
        if ok {
            return &mut f.mapping_list;
        }
        h.relax();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_release_file_va(nvfp: *mut nv_file_private_t, write: NvBool) {
    let f = unsafe { fp(nvfp) };
    if write != 0 {
        f.va_lock.store(0, Release);
    } else {
        f.va_lock.fetch_sub(1, Release);
    }
}

/// Linux `nv_post_event`: queue the event on its file and wake pollers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_post_event(
    event: *mut nv_event_t,
    handle: NvHandle,
    index: NvU32,
    info32: NvU32,
    info16: NvU16,
    data_valid: NvBool,
) {
    let e = unsafe { &*event };
    if e.nvfp.is_null() {
        return;
    }
    let f = unsafe { fp(e.nvfp) };
    if data_valid != 0 {
        let mut copy = *e;
        copy.hObject = handle;
        copy.index = index;
        copy.info32 = info32;
        copy.info16 = info16;
        copy.next = null_mut();
        f.events.with(|q| q.push_back(copy));
    } else {
        f.dataless_event_pending.store(true, Release);
    }
    if let Some((w, arg)) = f.waker.with(|w| *w) {
        w(arg);
    }
}

/// Linux `nv_get_event`: pop the oldest event; `*pending` says whether
/// more remain.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_get_event(nvfp: *mut nv_file_private_t, event: *mut nv_event_t, pending: *mut NvU32) -> NvS32 {
    let f = unsafe { fp(nvfp) };
    f.events.with(|q| match q.pop_front() {
        Some(e) => {
            unsafe {
                *event = e;
                *pending = !q.is_empty() as NvU32;
            }
            NV_OK as NvS32
        }
        None => NV_ERR_GENERIC as NvS32,
    })
}

/// Linux `nv_alloc_user_mapping`: the "user address" of system memory is
/// its physical address; the mmap that follows maps it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_alloc_user_mapping(
    _nv: *mut nv_state_t,
    alloc_priv: *mut c_void,
    page_index: NvU64,
    page_offset: NvU32,
    _size: NvU64,
    _protect: NvU32,
    user_address: *mut NvU64,
    _priv: *mut *mut c_void,
) -> NV_STATUS {
    let a = unsafe { &*(alloc_priv as *const Alloc) };
    let phys = if a.contig {
        a.pages[0] + page_index * 4096
    } else {
        match a.pages.get(page_index as usize) {
            Some(&p) => p,
            None => return NV_ERR_INVALID_ARGUMENT,
        }
    };
    unsafe { *user_address = phys + page_offset as u64 };
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_free_user_mapping(_nv: *mut nv_state_t, _alloc_priv: *mut c_void, _addr: NvU64, _priv: *mut c_void) {}
