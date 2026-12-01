//! Interrupt-safe spin lock. Holding it disables interrupts on this CPU.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

pub struct SpinLock<T> {
    locked: AtomicBool,
    value: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for SpinLock<T> {}
unsafe impl<T: Send> Send for SpinLock<T> {}

pub struct Guard<'a, T> {
    lock: &'a SpinLock<T>,
    irq: bool,
}

impl<T> SpinLock<T> {
    pub const fn new(v: T) -> Self {
        SpinLock { locked: AtomicBool::new(false), value: UnsafeCell::new(v) }
    }
    pub fn lock(&self) -> Guard<'_, T> {
        let irq = crate::arch::interrupts_enabled();
        crate::arch::interrupts_off();
        while self.locked.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
        Guard { lock: self, irq }
    }
    /// For fatal paths only (panic, fatal exception): release a lock that
    /// may be held by the code that just failed.
    pub unsafe fn force_unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }
}

impl<T> Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.value.get() }
    }
}
impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.value.get() }
    }
}
impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
        if self.irq {
            crate::arch::interrupts_on();
        }
    }
}

/// Sleeping lock for long critical sections (may block, interrupts stay on).
/// Not for interrupt handlers.
pub struct Mutex<T> {
    locked: AtomicBool,
    waiters: crate::sched::WaitQueue,
    value: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Mutex<T> {}
unsafe impl<T: Send> Send for Mutex<T> {}

pub struct MutexGuard<'a, T> {
    lock: &'a Mutex<T>,
}

impl<T> Mutex<T> {
    pub const fn new(v: T) -> Self {
        Mutex { locked: AtomicBool::new(false), waiters: crate::sched::WaitQueue::new(), value: UnsafeCell::new(v) }
    }
    pub fn lock(&self) -> MutexGuard<'_, T> {
        self.waiters.wait_while(|| self.locked.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err());
        MutexGuard { lock: self }
    }
    /// Release without a guard (the holder is about to block or exit).
    pub unsafe fn force_unlock(&self) {
        self.locked.store(false, Ordering::Release);
        self.waiters.wake_one();
    }
    /// Re-acquire after `force_unlock`, without creating a new guard.
    pub fn relock(&self) {
        core::mem::forget(self.lock());
    }
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.value.get() }
    }
}
impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.value.get() }
    }
}
impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
        self.lock.waiters.wake_one();
    }
}
