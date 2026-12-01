//! Locks for the cores: spinlocks, mutexes, semaphores, reader-writer locks
//! and wait queues (`os_*_spinlock`, `os_*_mutex`, ...).
//!
//! Blocking primitives spin with `Host::relax` between attempts. Until the
//! kernel has a scheduler that is all "sleeping" can mean; when it gets one,
//! `relax` yields and nothing here changes.

use super::mem::{heap_free, heap_new};
use crate::bindings::*;
use crate::host::host;
use crate::status::*;
use core::ffi::c_void;
use core::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering::*};

// ---------------------------------------------------------------- spinlock

#[repr(C)]
struct Spinlock {
    locked: AtomicU32,
    saved: AtomicUsize,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_alloc_spinlock(out: *mut *mut c_void) -> NV_STATUS {
    unsafe {
        let p = heap_new::<Spinlock>();
        *out = p as *mut c_void;
        if p.is_null() { NV_ERR_NO_MEMORY } else { NV_OK }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_free_spinlock(p: *mut c_void) {
    unsafe { heap_free(p as *mut u8) }
}

/// Returns the previous interrupt-enable state (non-zero if interrupts were
/// on), which the core hands back to os_release_spinlock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_acquire_spinlock(p: *mut c_void) -> NvU64 {
    let l = unsafe { &*(p as *const Spinlock) };
    let h = host();
    let saved = h.irq_save();
    while l.locked.compare_exchange_weak(0, 1, Acquire, Relaxed).is_err() {
        core::hint::spin_loop();
    }
    l.saved.store(saved, Relaxed);
    saved as NvU64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_release_spinlock(p: *mut c_void, _old_irql: NvU64) {
    let l = unsafe { &*(p as *const Spinlock) };
    let saved = l.saved.load(Relaxed);
    l.locked.store(0, Release);
    host().irq_restore(saved);
}

// ------------------------------------------------- semaphore (and mutex)

/// Counting semaphore. A mutex is a semaphore that starts at 1, as on Linux.
#[repr(C)]
struct Semaphore {
    count: AtomicI32,
}

impl Semaphore {
    fn try_down(&self) -> bool {
        let mut c = self.count.load(Relaxed);
        while c > 0 {
            match self.count.compare_exchange_weak(c, c - 1, Acquire, Relaxed) {
                Ok(_) => return true,
                Err(v) => c = v,
            }
        }
        false
    }
    fn down(&self) {
        let h = host();
        while !self.try_down() {
            h.relax();
        }
    }
    fn up(&self) {
        self.count.fetch_add(1, Release);
    }
}

unsafe fn new_sem(initial: i32) -> *mut Semaphore {
    unsafe {
        let p = heap_new::<Semaphore>();
        if !p.is_null() {
            (*p).count.store(initial, Relaxed);
        }
        p
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_alloc_mutex(out: *mut *mut c_void) -> NV_STATUS {
    unsafe {
        let p = new_sem(1);
        *out = p as *mut c_void;
        if p.is_null() { NV_ERR_NO_MEMORY } else { NV_OK }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_free_mutex(p: *mut c_void) {
    unsafe { heap_free(p as *mut u8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_acquire_mutex(p: *mut c_void) -> NV_STATUS {
    if host().in_interrupt() {
        return NV_ERR_INVALID_STATE;
    }
    unsafe { (*(p as *const Semaphore)).down() };
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_cond_acquire_mutex(p: *mut c_void) -> NV_STATUS {
    if unsafe { (*(p as *const Semaphore)).try_down() } { NV_OK } else { NV_ERR_TIMEOUT_RETRY }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_release_mutex(p: *mut c_void) {
    unsafe { (*(p as *const Semaphore)).up() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_alloc_semaphore(initial: NvU32) -> *mut c_void {
    unsafe { new_sem(initial as i32) as *mut c_void }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_free_semaphore(p: *mut c_void) {
    unsafe { heap_free(p as *mut u8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_acquire_semaphore(p: *mut c_void) -> NV_STATUS {
    if host().in_interrupt() {
        return NV_ERR_INVALID_STATE;
    }
    unsafe { (*(p as *const Semaphore)).down() };
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_cond_acquire_semaphore(p: *mut c_void) -> NV_STATUS {
    if unsafe { (*(p as *const Semaphore)).try_down() } { NV_OK } else { NV_ERR_TIMEOUT_RETRY }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_release_semaphore(p: *mut c_void) -> NV_STATUS {
    unsafe { (*(p as *const Semaphore)).up() };
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn os_semaphore_may_sleep() -> NvBool {
    (!host().in_interrupt()) as NvBool
}

// ----------------------------------------------------------------- rwlock

/// Readers count up from 0; a writer holds -1.
#[repr(C)]
struct RwLock {
    state: AtomicI32,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_alloc_rwlock() -> *mut c_void {
    unsafe { heap_new::<RwLock>() as *mut c_void }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_free_rwlock(p: *mut c_void) {
    unsafe { heap_free(p as *mut u8) }
}

fn rw_try_read(l: &RwLock) -> bool {
    let s = l.state.load(Relaxed);
    s >= 0 && l.state.compare_exchange(s, s + 1, Acquire, Relaxed).is_ok()
}

fn rw_try_write(l: &RwLock) -> bool {
    l.state.compare_exchange(0, -1, Acquire, Relaxed).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_acquire_rwlock_read(p: *mut c_void) -> NV_STATUS {
    let l = unsafe { &*(p as *const RwLock) };
    while !rw_try_read(l) {
        host().relax();
    }
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_acquire_rwlock_write(p: *mut c_void) -> NV_STATUS {
    let l = unsafe { &*(p as *const RwLock) };
    while !rw_try_write(l) {
        host().relax();
    }
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_cond_acquire_rwlock_read(p: *mut c_void) -> NV_STATUS {
    if rw_try_read(unsafe { &*(p as *const RwLock) }) { NV_OK } else { NV_ERR_TIMEOUT_RETRY }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_cond_acquire_rwlock_write(p: *mut c_void) -> NV_STATUS {
    if rw_try_write(unsafe { &*(p as *const RwLock) }) { NV_OK } else { NV_ERR_TIMEOUT_RETRY }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_release_rwlock_read(p: *mut c_void) {
    unsafe { (*(p as *const RwLock)).state.fetch_sub(1, Release) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_release_rwlock_write(p: *mut c_void) {
    unsafe { (*(p as *const RwLock)).state.store(0, Release) };
}

// ------------------------------------------------------------- wait queue

/// Linux backs os_wait_queue with a `struct completion`: each wake lets one
/// wait through, and a wake before the wait is remembered.
#[repr(C)]
pub struct WaitQueue {
    done: AtomicU32,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_alloc_wait_queue(out: *mut *mut os_wait_queue) -> NV_STATUS {
    unsafe {
        let p = heap_new::<WaitQueue>();
        *out = p as *mut os_wait_queue;
        if p.is_null() { NV_ERR_NO_MEMORY } else { NV_OK }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_free_wait_queue(q: *mut os_wait_queue) {
    unsafe { heap_free(q as *mut u8) }
}

unsafe fn wait(q: *mut os_wait_queue) {
    let w = unsafe { &*(q as *const WaitQueue) };
    loop {
        let d = w.done.load(Acquire);
        if d > 0 && w.done.compare_exchange_weak(d, d - 1, AcqRel, Relaxed).is_ok() {
            return;
        }
        host().relax();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_wait_uninterruptible(q: *mut os_wait_queue) {
    unsafe { wait(q) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_wait_interruptible(q: *mut os_wait_queue) {
    unsafe { wait(q) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_wake_up(q: *mut os_wait_queue) {
    unsafe { (*(q as *const WaitQueue)).done.fetch_add(1, Release) };
}
