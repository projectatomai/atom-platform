//! NVKMS clients: the per-open state, kernel (kapi) opens and ioctls, and
//! event delivery (`nvkms_open_from_kapi`, `nvkms_ioctl_from_kapi`,
//! `nvkms_event_queue_changed`, ...).
//!
//! Glimmer has no /dev/nvidia-modeset character device: every client is a
//! kernel client through the kapi function table ([`super::kapi_functions`]).
//! The fd-based hooks therefore report "not an NVKMS file".

use super::bindings::*;
use super::lock::{NVKMS_LOCK, NVKMS_PM_LOCK};
use super::os::{nvkms_alloc, nvkms_free};
use crate::os::work::{cancel_timer, start_timer};
use core::ffi::{c_int, c_void};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};

/// `struct nvkms_per_open`.
#[repr(C)]
struct PerOpen {
    /// nvKmsOpen's handle; NULL once closed.
    data: *mut c_void,
    kind: NvKmsClientType,
    /// Kernel clients: the kapi device whose event queue changed.
    device: *mut NvKmsKapiDevice,
    /// User clients: events available (no user clients on Glimmer yet).
    available: AtomicBool,
    /// Kernel clients: an event callback is queued (Linux: the kthread
    /// item is on the queue) and its `os::work` timer id.
    queued: AtomicBool,
    queued_id: AtomicU64,
    /// Event callbacks currently running.
    running: AtomicU32,
}

const RETRY_NS: u64 = 1_000_000;

/// Linux `nvkms_kapi_event_kthread_q_callback`, on the poll thread. kapi's
/// handler makes ioctls that take nvkms_lock; if it is held (only possible
/// when poll runs inside an NVKMS call), retry instead of deadlocking.
unsafe fn kapi_event(arg: *mut c_void) {
    let p = arg as *mut PerOpen;
    unsafe {
        if NVKMS_LOCK.held() {
            (*p).queued_id.store(start_timer(RETRY_NS, 0, kapi_event, arg), Relaxed);
            return;
        }
        (*p).running.fetch_add(1, Acquire);
        (*p).queued.store(false, Release);
        nvKmsKapiHandleEventQueueChange((*p).device);
        (*p).running.fetch_sub(1, Release);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_event_queue_changed(open: *mut nvkms_per_open_handle_t, events_available: NvBool) {
    let p = open as *mut PerOpen;
    // nvKmsModuleLoad's internal client is opened with no per-open.
    if p.is_null() {
        return;
    }
    unsafe {
        let kind = (*p).kind;
        if kind == NvKmsClientType_NVKMS_CLIENT_USER_SPACE {
            (*p).available.store(events_available != 0, Release);
        } else if kind == NvKmsClientType_NVKMS_CLIENT_KERNEL_SPACE
            && events_available != 0
            && !(*p).queued.swap(true, AcqRel)
        {
            (*p).queued_id.store(start_timer(0, 0, kapi_event, p as *mut c_void), Relaxed);
        }
    }
}

/// Linux `nvkms_open_common` for a kernel client.
unsafe fn open_common(kind: NvKmsClientType, device: *mut NvKmsKapiDevice) -> *mut PerOpen {
    unsafe {
        let p = nvkms_alloc(core::mem::size_of::<PerOpen>(), 1) as *mut PerOpen;
        if p.is_null() {
            return p;
        }
        (*p).kind = kind;
        (*p).device = device;
        NVKMS_LOCK.down();
        // Kernel clients: pid 0 (Linux passes current->tgid; nothing in
        // NVKMS checks it for kernel clients).
        (*p).data = nvKmsOpen(0, kind, p as *mut nvkms_per_open_handle_t);
        NVKMS_LOCK.up();
        if (*p).data.is_null() {
            nvkms_free(p as *mut c_void, core::mem::size_of::<PerOpen>());
            return core::ptr::null_mut();
        }
        p
    }
}

/// Linux `nvkms_close_pm_locked`.
unsafe fn close_pm_locked(p: *mut PerOpen) {
    unsafe {
        NVKMS_LOCK.down();
        nvKmsClose((*p).data);
        (*p).data = core::ptr::null_mut();
        NVKMS_LOCK.up();
        if (*p).kind == NvKmsClientType_NVKMS_CLIENT_KERNEL_SPACE {
            // Linux flushes the kthread queue here; no more events can be
            // queued after nvKmsClose, so drop a pending one and wait out a
            // running one.
            if (*p).queued.load(Acquire) {
                cancel_timer((*p).queued_id.load(Relaxed));
            }
            while (*p).running.load(Acquire) != 0 {
                crate::host::host().relax();
            }
        }
        nvkms_free(p as *mut c_void, core::mem::size_of::<PerOpen>());
    }
}

/// Linux `nvkms_ioctl_common` (non-interruptible): 0 on success.
unsafe fn ioctl_common(p: *mut PerOpen, cmd: NvU32, address: NvU64, size: usize) -> bool {
    unsafe {
        NVKMS_LOCK.down();
        let ok = !(*p).data.is_null() && nvKmsIoctl((*p).data, cmd, address, size) != 0;
        NVKMS_LOCK.up();
        ok
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_open_from_kapi(device: *mut NvKmsKapiDevice) -> *mut nvkms_per_open {
    NVKMS_PM_LOCK.read();
    let p = unsafe { open_common(NvKmsClientType_NVKMS_CLIENT_KERNEL_SPACE, device) };
    NVKMS_PM_LOCK.read_unlock();
    p as *mut nvkms_per_open
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_close_from_kapi(popen: *mut nvkms_per_open) {
    NVKMS_PM_LOCK.read();
    unsafe { close_pm_locked(popen as *mut PerOpen) };
    NVKMS_PM_LOCK.read_unlock();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_ioctl_from_kapi(
    popen: *mut nvkms_per_open,
    cmd: NvU32,
    params_address: *mut c_void,
    params_size: usize,
) -> NvBool {
    NVKMS_PM_LOCK.read();
    let ok = unsafe { ioctl_common(popen as *mut PerOpen, cmd, params_address as u64, params_size) };
    NVKMS_PM_LOCK.read_unlock();
    ok as NvBool
}

/// Like `nvkms_ioctl_from_kapi`, but fails instead of waiting while a
/// suspend holds the PM lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_ioctl_from_kapi_try_pmlock(
    popen: *mut nvkms_per_open,
    cmd: NvU32,
    params_address: *mut c_void,
    params_size: usize,
) -> NvBool {
    if !NVKMS_PM_LOCK.try_read() {
        return 0;
    }
    let ok = unsafe { ioctl_common(popen as *mut PerOpen, cmd, params_address as u64, params_size) };
    NVKMS_PM_LOCK.read_unlock();
    ok as NvBool
}

/// No NVKMS character device, so no fd is one of its opens.
#[unsafe(no_mangle)]
pub extern "C" fn nvkms_get_per_open_data(_fd: c_int) -> *mut c_void {
    core::ptr::null_mut()
}

/// No NVIDIA character devices (major 195) exist on Glimmer.
#[unsafe(no_mangle)]
pub extern "C" fn nvkms_fd_is_nvidia_chardev(_fd: c_int) -> NvBool {
    0
}
