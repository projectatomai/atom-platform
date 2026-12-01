//! Deferred work and one-shot timers. Callbacks run on the `worker` kernel
//! thread, so they may block (sleep, wait on queues, take long). Queueing
//! is safe from interrupt handlers.

use crate::kapi::sync::SpinLock;
use crate::sched::{self, WaitQueue};
use alloc::collections::{BTreeMap, VecDeque};
use core::sync::atomic::{AtomicU64, Ordering};

pub type Work = fn(usize);

static QUEUE: SpinLock<VecDeque<(Work, usize)>> = SpinLock::new(VecDeque::new());
static READY: WaitQueue = WaitQueue::new();

/// Run `f(arg)` soon on the worker thread.
pub fn queue(f: Work, arg: usize) {
    QUEUE.lock().push_back((f, arg));
    READY.wake_one();
}

fn worker(_: usize) {
    loop {
        READY.wait_while(|| QUEUE.lock().is_empty());
        while let Some((f, a)) = {
            let next = QUEUE.lock().pop_front();
            next
        } {
            f(a);
        }
    }
}

// ------------------------------------------------------------- timers

pub type TimerId = u64;
static NEXT_TIMER: AtomicU64 = AtomicU64::new(1);
/// (deadline_ns, id) -> (callback, arg)
static TIMERS: SpinLock<BTreeMap<(u64, TimerId), (Work, usize)>> = SpinLock::new(BTreeMap::new());

/// Call `f(arg)` on the worker thread after `ns` nanoseconds (10 ms
/// resolution). Returns an id for `cancel`.
pub fn after(ns: u64, f: Work, arg: usize) -> TimerId {
    let id = NEXT_TIMER.fetch_add(1, Ordering::Relaxed);
    TIMERS.lock().insert((crate::kapi::time::now_ns() + ns, id), (f, arg));
    id
}

/// Cancel a timer. Returns true if it had not fired yet.
pub fn cancel(id: TimerId) -> bool {
    let mut t = TIMERS.lock();
    let key = t.keys().find(|k| k.1 == id).copied();
    key.map(|k| t.remove(&k).is_some()).unwrap_or(false)
}

/// Timer tick (interrupt context): move expired timers to the work queue.
pub(crate) fn on_tick() {
    let now = crate::kapi::time::now_ns();
    loop {
        let due = {
            let mut t = TIMERS.lock();
            match t.first_key_value() {
                Some((&(at, _), _)) if at <= now => t.pop_first(),
                _ => None,
            }
        };
        match due {
            Some((_, (f, a))) => queue(f, a),
            None => break,
        }
    }
}

pub fn init() {
    sched::spawn("worker", worker, 0);
}
