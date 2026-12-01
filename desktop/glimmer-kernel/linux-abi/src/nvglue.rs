//! Binds the NVIDIA device files to the ported RM core (`nvidia-glue`).
//!
//! The RM sometimes needs the file behind another fd number the process
//! passed in (NV_ESC_RM_MAP_MEMORY's mapping fd, ALLOC_OS_EVENT). The syscall
//! layer hands us the process's NVIDIA fds with every ioctl; we publish them
//! to `set_fd_resolver` for the duration of the call.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use nvidia_glue::rmapi::{self, RmFile};

use crate::core_api::Cache;
use crate::nvdev::NvRm;
use crate::vfs::DeviceMapping;

/// The fd → RmFile view for the ioctl in flight. One RM call runs at a time
/// per process (the process mutex); the flag also serializes processes.
struct Current {
    busy: AtomicBool,
    fds: UnsafeCell<Vec<(i32, RmFile)>>,
}
unsafe impl Sync for Current {}

static CURRENT: Current = Current { busy: AtomicBool::new(false), fds: UnsafeCell::new(Vec::new()) };

fn resolve(fd: i32) -> Option<RmFile> {
    // Only called from inside rm_ioctl, while `busy` is held by us.
    let fds = unsafe { &*CURRENT.fds.get() };
    fds.iter().find(|(n, _)| *n == fd).map(|(_, f)| f.clone())
}

/// All RM files opened through the Linux personality, system-wide.
pub struct GlueRm {
    files: BTreeMap<u64, RmFile>,
    next: u64,
}

impl GlueRm {
    pub fn new() -> Self {
        rmapi::set_fd_resolver(resolve);
        GlueRm { files: BTreeMap::new(), next: 1 }
    }
}

impl Default for GlueRm {
    fn default() -> Self {
        Self::new()
    }
}

fn cache(c: nvidia_glue::Cache) -> Cache {
    match c {
        nvidia_glue::Cache::WriteBack => Cache::WriteBack,
        nvidia_glue::Cache::WriteCombined => Cache::WriteCombined,
        nvidia_glue::Cache::Uncached => Cache::Uncached,
    }
}

impl NvRm for GlueRm {
    fn open(&mut self, minor: Option<u32>) -> Result<u64, i32> {
        let f = RmFile::open(minor).map_err(|e| -e)?;
        let id = self.next;
        self.next += 1;
        self.files.insert(id, f);
        Ok(id)
    }

    fn close(&mut self, file: u64) {
        self.files.remove(&file);
    }

    fn ioctl(&mut self, file: u64, nr: u32, args: &mut [u8], fds: &[(i32, u64)]) -> Result<(), i32> {
        let f = self.files.get(&file).ok_or(crate::errno::EBADF as i32)?.clone();
        while CURRENT.busy.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
        unsafe {
            let v = &mut *CURRENT.fds.get();
            v.clear();
            v.extend(fds.iter().filter_map(|&(n, h)| self.files.get(&h).map(|f| (n, f.clone()))));
        }
        let r = rmapi::rm_ioctl(&f, nr, args).map_err(|e| -e);
        unsafe { (*CURRENT.fds.get()).clear() };
        CURRENT.busy.store(false, Ordering::Release);
        r
    }

    fn mmap_info(&mut self, file: u64, offset: u64, len: u64) -> Result<DeviceMapping, i32> {
        let f = self.files.get(&file).ok_or(crate::errno::EBADF as i32)?;
        let plan = rmapi::rm_mmap_info(f, offset, len).map_err(|e| -e)?;
        Ok(DeviceMapping {
            ranges: plan.ranges.clone(),
            cache: cache(plan.cache),
            writable: plan.writable,
            hold: Some(Box::new(plan)),
        })
    }
}
