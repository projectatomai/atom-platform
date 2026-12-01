//! `nvkms_*`: the OS services the display core (NVKMS, `nv-modeset-kernel.o`)
//! calls, and the module's entry points (Linux: nvidia-modeset-linux.c).
//!
//! # Bring-up
//!
//! 1. `driver::init()` starts the RM.
//! 2. The probe code registers each GPU with [`register_gpu`] once the RM
//!    knows it (before or after step 3; after, kapi's probe callback runs).
//! 3. [`load`] runs `nvKmsModuleLoad` (Linux `nvkms_init`).
//! 4. A display client (the Glimmer compositor) gets the kapi function
//!    table with [`kapi_functions`] and drives modesetting through it:
//!    `enumerateGpus`, `allocateDevice`, `grabOwnership`, `getDisplays`,
//!    `getDynamicDisplayInfo` (modes), `allocateMemory`/`createSurface`,
//!    `applyModeSetConfig` (flips).
//!
//! # GPU list (for the probe code in `driver.rs` / `nv/`)
//!
//! ```ignore
//! nvidia_glue::kms::register_gpu(nvidia_glue::kms::Gpu {
//!     gpu_id, pci, os_device: nv as *mut _, is_soc_display: false,
//!     open: my_dev_get,   // Linux nvidia_dev_get: nv_open_device + external client count
//!     close: my_dev_put,  // Linux nvidia_dev_put
//! });
//! nvidia_glue::kms::unregister_gpu(gpu_id); // on removal, after clients closed
//! ```
//!
//! That is the whole contract: `nvkms_enumerate_gpus` reports the list,
//! `nvkms_open_gpu`/`nvkms_close_gpu` call `open`/`close`, and RM API calls
//! (`nvkms_call_rm`) go to nv-kernel.o's `rm_kernel_rmapi_op`.
//!
//! Timer callbacks and kapi event callbacks run from `driver::poll()`; timer
//! callbacks hold `nvkms_lock`, as on Linux.

pub mod bindings;

mod client;
pub(crate) mod lock;
pub mod os;
mod rm;
mod timer;

pub use rm::{gpus, register_gpu, unregister_gpu, Gpu, MAX_GPUS};

use bindings::*;
use lock::{Spin, NVKMS_LOCK, NVKMS_PM_LOCK};
use core::sync::atomic::{AtomicBool, Ordering::*};

static LOADED: AtomicBool = AtomicBool::new(false);

/// `NV_VERSION_STRING`: kapi refuses a table request with any other version.
const VERSION_C: &[u8] = b"620.70.06\0";
const _: () = assert!(VERSION_C.len() == crate::VERSION.len() + 1);

pub(crate) fn loaded() -> bool {
    LOADED.load(Acquire)
}

/// Load the display core (Linux `nvkms_init`): `nvKmsModuleLoad` under
/// `nvkms_lock`. Requires the RM to be started (`driver::init`). Returns
/// true once loaded (also if it already was).
pub fn load() -> bool {
    if loaded() {
        return true;
    }
    if crate::driver::ctl_state().is_null() {
        crate::nvlog!("kms: load before the resource manager started");
        return false;
    }
    NVKMS_LOCK.down();
    let ok = unsafe { nvKmsModuleLoad() } != 0;
    // Linux reads the config file here only if `config_file=` was given;
    // it is not by default.
    NVKMS_LOCK.up();
    if ok {
        LOADED.store(true, Release);
        crate::nvlog!("kms: display core loaded");
    } else {
        crate::nvlog!("kms: nvKmsModuleLoad failed");
    }
    ok
}

/// Unload the display core (Linux `nvkms_exit`). All clients must be closed.
pub fn unload() {
    if !LOADED.swap(false, AcqRel) {
        return;
    }
    NVKMS_LOCK.down();
    unsafe { nvKmsModuleUnload() };
    NVKMS_LOCK.up();
    timer::drain();
}

/// Suspend notification from the RM's power management (Linux
/// `nvkms_suspend`, via `nvidia_modeset_suspend`). gpu_id 0 means the whole
/// system and blocks NVKMS clients until [`resume`]`(0)`.
pub fn suspend(gpu_id: u32) {
    if !loaded() {
        return;
    }
    unsafe { nvKmsKapiSuspendResume(1) };
    if gpu_id == 0 {
        NVKMS_PM_LOCK.write();
    }
    NVKMS_LOCK.down();
    unsafe { nvKmsSuspend(gpu_id) };
    NVKMS_LOCK.up();
}

/// Linux `nvkms_resume`.
pub fn resume(gpu_id: u32) {
    if !loaded() {
        return;
    }
    NVKMS_LOCK.down();
    unsafe { nvKmsResume(gpu_id) };
    NVKMS_LOCK.up();
    if gpu_id == 0 {
        NVKMS_PM_LOCK.write_unlock();
    }
    unsafe { nvKmsKapiSuspendResume(0) };
}

static KAPI: Spin<Option<&'static NvKmsKapiFunctionsTable>> = Spin::new(None);

/// The kapi function table (Linux `nvKmsKapiGetFunctionsTable`, what
/// nvidia-drm uses): the kernel-client interface to allocate a device per
/// GPU, query displays and modes, create surfaces and flip. None until
/// [`load`] has succeeded.
///
/// The table's entries are NVIDIA's C functions; calling them is unsafe and
/// follows nvkms-kapi.h. Call them from a thread that may sleep, not while
/// running inside an NVKMS callback.
pub fn kapi_functions() -> Option<&'static NvKmsKapiFunctionsTable> {
    if !loaded() {
        return None;
    }
    if let Some(t) = KAPI.with(|k| *k) {
        return Some(t);
    }
    let mut t: NvKmsKapiFunctionsTable = unsafe { core::mem::zeroed() };
    t.versionString = VERSION_C.as_ptr() as *const core::ffi::c_char;
    if unsafe { nvKmsKapiGetFunctionsTableInternal(&mut t) } == 0 {
        crate::nvlog!("kms: kapi refused version {}", crate::VERSION);
        return None;
    }
    let leaked: &'static NvKmsKapiFunctionsTable = alloc::boxed::Box::leak(alloc::boxed::Box::new(t));
    Some(KAPI.with(|k| *k.get_or_insert(leaked)))
}
