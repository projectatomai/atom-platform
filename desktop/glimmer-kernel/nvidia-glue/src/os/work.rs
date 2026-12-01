//! Deferred work and timers.
//!
//! On Linux the cores' work items run on kernel threads and their timers on
//! hrtimers that hand off to those threads. Here both live in the glue: work
//! items and due timers are run by [`poll`], which the kernel calls from a
//! thread that may sleep (its main loop until it has threads). Nothing ever
//! runs inside a lock wait, so a callback cannot deadlock on a lock held by
//! the code it interrupted.

use super::mem::{heap_free, heap_new};
use crate::bindings::*;
use crate::host::host;
use crate::status::*;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};

enum Item {
    /// rm_execute_work_item(data)
    Rm(*mut c_void),
    /// Arbitrary glue callback.
    Call(unsafe fn(*mut c_void), *mut c_void),
}

struct Timer {
    id: u64,
    due_ns: u64,
    period_ns: u64,
    func: unsafe fn(*mut c_void),
    arg: *mut c_void,
}

struct State {
    queue: VecDeque<Item>,
    timers: Vec<Timer>,
}

static mut STATE: State = State { queue: VecDeque::new(), timers: Vec::new() };
static LOCK: AtomicBool = AtomicBool::new(false);
static NEXT_TIMER: AtomicU64 = AtomicU64::new(1);
static FLUSH_ONGOING: AtomicBool = AtomicBool::new(false);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let h = host();
    let s = h.irq_save();
    while LOCK.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
        core::hint::spin_loop();
    }
    #[allow(static_mut_refs)]
    let r = f(unsafe { &mut STATE });
    LOCK.store(false, Release);
    h.irq_restore(s);
    r
}

/// Queue `func(arg)` to run from the next `poll`.
pub fn defer(func: unsafe fn(*mut c_void), arg: *mut c_void) {
    with(|s| s.queue.push_back(Item::Call(func, arg)));
    host().wake_poll(0);
}

/// Run `func(arg)` from `poll` once `ns` from now, then every `period_ns`
/// if that is non-zero. Returns an id for `cancel_timer`.
pub fn start_timer(ns: u64, period_ns: u64, func: unsafe fn(*mut c_void), arg: *mut c_void) -> u64 {
    let id = NEXT_TIMER.fetch_add(1, Relaxed);
    let due_ns = host().now_ns() + ns;
    with(|s| s.timers.push(Timer { id, due_ns, period_ns, func, arg }));
    host().wake_poll(ns);
    id
}

pub fn cancel_timer(id: u64) {
    with(|s| s.timers.retain(|t| t.id != id));
}

/// Run all queued work and every timer that is due. Returns how many
/// callbacks ran.
pub fn poll() -> usize {
    let mut ran = 0;
    // Work items, including any queued by the items themselves.
    while let Some(item) = with(|s| s.queue.pop_front()) {
        unsafe {
            match item {
                Item::Rm(data) => rm_execute_work_item(core::ptr::null_mut(), data),
                Item::Call(f, a) => f(a),
            }
        }
        ran += 1;
    }
    // Due timers.
    let now = host().now_ns();
    let due: Vec<(unsafe fn(*mut c_void), *mut c_void)> = with(|s| {
        let mut v = Vec::new();
        s.timers.retain_mut(|t| {
            if t.due_ns > now {
                return true;
            }
            v.push((t.func, t.arg));
            if t.period_ns != 0 {
                t.due_ns = now + t.period_ns;
                true
            } else {
                false
            }
        });
        v
    });
    for (f, a) in due {
        unsafe { f(a) };
        ran += 1;
    }
    if let Some(ns) = next_timer_in_ns() {
        host().wake_poll(ns);
    }
    ran
}

/// Nanoseconds until the next timer is due (None if no timers).
pub fn next_timer_in_ns() -> Option<u64> {
    let now = host().now_ns();
    with(|s| s.timers.iter().map(|t| t.due_ns.saturating_sub(now)).min())
}

// ------------------------------------------------------------ os_ exports

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_queue_work_item(_queue: *mut os_work_queue, data: *mut c_void) -> NV_STATUS {
    with(|s| s.queue.push_back(Item::Rm(data)));
    host().wake_poll(0);
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_flush_work_queue(_queue: *mut os_work_queue, is_unload: NvBool) -> NV_STATUS {
    if host().in_interrupt() {
        return NV_ERR_ILLEGAL_ACTION;
    }
    FLUSH_ONGOING.store(is_unload != 0, Relaxed);
    // Run the queue here: the caller may be the thread that would run poll.
    while let Some(item) = with(|s| s.queue.pop_front()) {
        unsafe {
            match item {
                Item::Rm(data) => rm_execute_work_item(core::ptr::null_mut(), data),
                Item::Call(f, a) => f(a),
            }
        }
    }
    FLUSH_ONGOING.store(false, Relaxed);
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_is_queue_flush_ongoing(_queue: *mut os_work_queue) -> NvBool {
    FLUSH_ONGOING.load(Relaxed) as NvBool
}

// ------------------------------------------------------------ nano timers

/// `nv_nano_timer_t` is opaque to the cores.
#[repr(C)]
pub struct NanoTimer {
    nv: *mut nv_state_t,
    event: *mut c_void,
    id: u64,
}

unsafe fn nano_fire(arg: *mut c_void) {
    unsafe {
        let t = &mut *(arg as *mut NanoTimer);
        t.id = 0;
        rm_run_nano_timer_callback(core::ptr::null_mut(), t.nv, t.event);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_create_nano_timer(nv: *mut nv_state_t, event: *mut c_void, out: *mut *mut nv_nano_timer_t) {
    unsafe {
        let t = heap_new::<NanoTimer>();
        if !t.is_null() {
            (*t).nv = nv;
            (*t).event = event;
        }
        *out = t as *mut nv_nano_timer_t;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_start_nano_timer(_nv: *mut nv_state_t, t: *mut nv_nano_timer_t, ns: NvU64) {
    let t = unsafe { &mut *(t as *mut NanoTimer) };
    if t.id != 0 {
        cancel_timer(t.id);
    }
    t.id = start_timer(ns, 0, nano_fire, t as *mut NanoTimer as *mut c_void);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_cancel_nano_timer(_nv: *mut nv_state_t, t: *mut nv_nano_timer_t) {
    let t = unsafe { &mut *(t as *mut NanoTimer) };
    if t.id != 0 {
        cancel_timer(t.id);
        t.id = 0;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_destroy_nano_timer(nv: *mut nv_state_t, t: *mut nv_nano_timer_t) {
    unsafe {
        nv_cancel_nano_timer(nv, t);
        heap_free(t as *mut u8);
    }
}

// --------------------------------------------- RC (robust channel) timer

/// The RC watchdog: once a second, rm_run_rc_callback. One per GPU; the id
/// is kept in a small table keyed by nv_state_t.
static mut RC_TIMERS: Vec<(usize, u64)> = Vec::new();

unsafe fn rc_fire(arg: *mut c_void) {
    unsafe { rm_run_rc_callback(core::ptr::null_mut(), arg as *mut nv_state_t) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_start_rc_timer(nv: *mut nv_state_t) -> NvS32 {
    unsafe {
        if (*nv).rc_timer_enabled != 0 {
            return -1;
        }
        let id = start_timer(1_000_000_000, 1_000_000_000, rc_fire, nv as *mut c_void);
        with(|_| {
            #[allow(static_mut_refs)]
            RC_TIMERS.push((nv as usize, id));
        });
        (*nv).rc_timer_enabled = 1;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_stop_rc_timer(nv: *mut nv_state_t) -> NvS32 {
    unsafe {
        if (*nv).rc_timer_enabled == 0 {
            return -1;
        }
        (*nv).rc_timer_enabled = 0;
        let id = with(|_| {
            #[allow(static_mut_refs)]
            let pos = RC_TIMERS.iter().position(|e| e.0 == nv as usize);
            #[allow(static_mut_refs)]
            pos.map(|p| RC_TIMERS.swap_remove(p).1)
        });
        if let Some(id) = id {
            cancel_timer(id);
        }
    }
    0
}
