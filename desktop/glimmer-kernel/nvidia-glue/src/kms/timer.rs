//! NVKMS timers (`nvkms_alloc_timer`, `nvkms_alloc_timer_with_ref_ptr`,
//! `nvkms_free_timer`).
//!
//! On Linux a timer_list fires in softirq context and hands the timer to
//! the nvidia-modeset kthread, which runs the callback holding the PM read
//! lock and `nvkms_lock`. Here the glue's own timers (`os::work`) already
//! run on the sleepable poll thread, so the callback takes the same two
//! locks directly. If either is held when the timer comes due (the poll
//! thread must never block on a lock, or it would stall the RM's work
//! queue that the lock holder may be waiting for), the callback is retried
//! a millisecond later.
//!
//! Ownership is Linux's: a plain timer is freed by `nvkms_free_timer` once
//! it has completed, or by its own callback when it was cancelled first.
//! A ref_ptr timer is freed by its callback and holds a reference on the
//! ref_ptr until then; if the ref_ptr's object is gone, it is cancelled.

use super::bindings::*;
use super::lock::{Spin, NVKMS_LOCK, NVKMS_PM_LOCK};
use super::os::{nvkms_alloc, nvkms_dec_ref, nvkms_free, nvkms_inc_ref};
use crate::os::work::{cancel_timer, start_timer};
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering::*};

#[repr(C)]
struct Timer {
    cancel: bool,
    complete: bool,
    is_ref_ptr: bool,
    proc_: nvkms_timer_proc_t,
    data_ptr: *mut c_void,
    data_u32: NvU32,
    /// The `os::work` timer currently armed for this one.
    work_id: AtomicU64,
}

/// Pending timers (Linux `nvkms_timers.list`), so `unload` can drain them.
static PENDING: Spin<Vec<usize>> = Spin::new(Vec::new());

const RETRY_NS: u64 = 1_000_000;

unsafe fn fire(arg: *mut c_void) {
    let t = arg as *mut Timer;
    // Never block the poll thread on nvkms_lock: retry later instead.
    if !NVKMS_PM_LOCK.try_read() {
        unsafe { (*t).work_id.store(start_timer(RETRY_NS, 0, fire, arg), Relaxed) };
        return;
    }
    if !NVKMS_LOCK.try_down() {
        NVKMS_PM_LOCK.read_unlock();
        unsafe { (*t).work_id.store(start_timer(RETRY_NS, 0, fire, arg), Relaxed) };
        return;
    }
    PENDING.with(|p| p.retain(|&x| x != t as usize));

    unsafe {
        let data_ptr = if (*t).is_ref_ptr {
            // The object this timer refers to was destroyed: treat as cancelled.
            let p = nvkms_dec_ref((*t).data_ptr as *mut nvkms_ref_ptr);
            if p.is_null() {
                (*t).cancel = true;
            }
            p
        } else {
            (*t).data_ptr
        };

        if !(*t).cancel {
            if let Some(f) = (*t).proc_ {
                f(data_ptr, (*t).data_u32);
            }
            (*t).complete = true;
        }

        if (*t).is_ref_ptr || (*t).cancel {
            nvkms_free(t as *mut c_void, core::mem::size_of::<Timer>());
        }
    }

    NVKMS_LOCK.up();
    NVKMS_PM_LOCK.read_unlock();
}

unsafe fn init(t: *mut Timer, proc_: nvkms_timer_proc_t, data_ptr: *mut c_void, data_u32: NvU32, is_ref_ptr: bool, usec: NvU64) {
    unsafe {
        t.write(Timer {
            cancel: false,
            complete: false,
            is_ref_ptr,
            proc_,
            data_ptr,
            data_u32,
            work_id: AtomicU64::new(0),
        });
        PENDING.with(|p| p.push(t as usize));
        // usec == 0 queues the callback right away, as Linux does.
        let id = start_timer(usec.saturating_mul(1000), 0, fire, t as *mut c_void);
        (*t).work_id.store(id, Relaxed);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_alloc_timer(
    proc_: nvkms_timer_proc_t,
    data_ptr: *mut c_void,
    data_u32: NvU32,
    usec: NvU64,
) -> *mut nvkms_timer_handle_t {
    unsafe {
        let t = nvkms_alloc(core::mem::size_of::<Timer>(), 0) as *mut Timer;
        if !t.is_null() {
            init(t, proc_, data_ptr, data_u32, false, usec);
        }
        t as *mut nvkms_timer_handle_t
    }
}

/// Called from interrupt bottom halves on Linux; here it only allocates
/// from the glue heap and arms a glue timer, both safe there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_alloc_timer_with_ref_ptr(
    proc_: nvkms_timer_proc_t,
    ref_ptr: *mut nvkms_ref_ptr,
    data_u32: NvU32,
    usec: NvU64,
) -> NvBool {
    unsafe {
        let t = nvkms_alloc(core::mem::size_of::<Timer>(), 0) as *mut Timer;
        if t.is_null() {
            return 0;
        }
        // Keep the ref_ptr alive until the timer fires.
        nvkms_inc_ref(ref_ptr);
        init(t, proc_, ref_ptr as *mut c_void, data_u32, true, usec);
        1
    }
}

/// Called with nvkms_lock held, like the callback, so `complete` and
/// `cancel` need no other synchronisation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_free_timer(handle: *mut nvkms_timer_handle_t) {
    let t = handle as *mut Timer;
    if t.is_null() {
        return;
    }
    unsafe {
        if (*t).complete {
            nvkms_free(t as *mut c_void, core::mem::size_of::<Timer>());
            return;
        }
        (*t).cancel = true;
    }
}

/// Module unload (Linux nvkms_exit): disarm every pending timer and free it,
/// dropping ref_ptr references. Call without nvkms_lock, with no poll
/// running concurrently.
pub(super) fn drain() {
    while let Some(t) = PENDING.with(|p| p.pop()) {
        let t = t as *mut Timer;
        unsafe {
            cancel_timer((*t).work_id.load(Relaxed));
            if (*t).is_ref_ptr {
                nvkms_dec_ref((*t).data_ptr as *mut nvkms_ref_ptr);
            }
            nvkms_free(t as *mut c_void, core::mem::size_of::<Timer>());
        }
    }
}
