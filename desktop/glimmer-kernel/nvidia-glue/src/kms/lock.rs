//! The locks NVKMS's Linux glue uses: `nvkms_lock` (a semaphore every call
//! into the core holds), `nvkms_pm_lock` (a reader-writer semaphore that
//! keeps clients out during suspend), and a small spinlock for glue lists.
//!
//! Blocking waits spin with `Host::relax`, like the RM's locks in
//! `os/sync.rs`.

use crate::host::host;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicI32, Ordering::*};

/// Counting semaphore (Linux `struct semaphore`).
pub struct Sema {
    count: AtomicI32,
}

impl Sema {
    pub const fn new(initial: i32) -> Self {
        Sema { count: AtomicI32::new(initial) }
    }
    pub fn try_down(&self) -> bool {
        let mut c = self.count.load(Relaxed);
        while c > 0 {
            match self.count.compare_exchange_weak(c, c - 1, Acquire, Relaxed) {
                Ok(_) => return true,
                Err(v) => c = v,
            }
        }
        false
    }
    pub fn down(&self) {
        let h = host();
        while !self.try_down() {
            h.relax();
        }
    }
    pub fn up(&self) {
        self.count.fetch_add(1, Release);
    }
    /// True while a binary semaphore is taken.
    pub fn held(&self) -> bool {
        self.count.load(Relaxed) <= 0
    }
}

/// Reader-writer semaphore (Linux `struct rw_semaphore`): readers count up
/// from 0, a writer holds -1.
pub struct RwSem {
    state: AtomicI32,
}

impl RwSem {
    pub const fn new() -> Self {
        RwSem { state: AtomicI32::new(0) }
    }
    pub fn try_read(&self) -> bool {
        let s = self.state.load(Relaxed);
        s >= 0 && self.state.compare_exchange(s, s + 1, Acquire, Relaxed).is_ok()
    }
    pub fn read(&self) {
        while !self.try_read() {
            host().relax();
        }
    }
    pub fn read_unlock(&self) {
        self.state.fetch_sub(1, Release);
    }
    pub fn write(&self) {
        while self.state.compare_exchange(0, -1, Acquire, Relaxed).is_err() {
            host().relax();
        }
    }
    pub fn write_unlock(&self) {
        self.state.store(0, Release);
    }
}

/// `nvkms_lock`: held around every call into core NVKMS, including timer
/// callbacks.
pub static NVKMS_LOCK: Sema = Sema::new(1);
/// `nvkms_pm_lock`: readers are clients, the writer is suspend.
pub static NVKMS_PM_LOCK: RwSem = RwSem::new();

/// Interrupt-safe spinlock around a value (glue bookkeeping only; never
/// held while calling into NVIDIA's code).
pub struct Spin<T> {
    locked: AtomicBool,
    value: UnsafeCell<T>,
}

unsafe impl<T> Sync for Spin<T> {}

impl<T> Spin<T> {
    pub const fn new(value: T) -> Self {
        Spin { locked: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let h = host();
        let s = h.irq_save();
        while self.locked.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
            core::hint::spin_loop();
        }
        let r = f(unsafe { &mut *self.value.get() });
        self.locked.store(false, Release);
        h.irq_restore(s);
        r
    }
}
