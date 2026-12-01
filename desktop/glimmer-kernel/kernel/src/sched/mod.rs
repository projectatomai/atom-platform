//! Kernel threads and a preemptive round-robin scheduler (10 ms slices).
//!
//! One CPU for now; all state sits behind locks so per-CPU run queues can
//! come in without changing the API.
//!
//! API: `spawn(name, f, arg)`, `yield_now()`, `sleep_ms(ms)`, `exit()`,
//! `current()`, and `WaitQueue` for blocking until a condition holds.

use crate::arch;
use crate::kapi::mem;
use crate::kapi::sync::SpinLock;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub type ThreadId = u64;

const STACK_PAGES: u64 = 16; // 64 KiB

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Ready,
    Running,
    Blocked,
    Sleeping(u64), // wake at this tick
    Dead,
}

pub struct Thread {
    pub id: ThreadId,
    pub name: &'static str,
    pub state: State,
    rsp: u64,
    stack: Option<(u64, u64)>, // phys, pages (None for the boot thread)
    kstack_top: u64,
    /// Set for threads that run user code.
    user: Option<Box<UserCtx>>,
}

/// What a user-mode thread carries besides its kernel stack.
pub struct UserCtx {
    pub pid: u32,
    /// Physical address of the process's PML4.
    pub cr3: u64,
    pub fs_base: u64,
    pub fpu: crate::arch::user::FpuState,
    /// Address the kernel clears and futex-wakes when the thread exits.
    pub clear_child_tid: u64,
    /// Saved user registers of the SYSCALL in progress (for clone).
    pub frame: u64,
}

struct Sched {
    threads: BTreeMap<ThreadId, Box<Thread>>,
    runq: VecDeque<ThreadId>,
    current: ThreadId,
    zombies: Vec<ThreadId>,
}

static SCHED: SpinLock<Option<Sched>> = SpinLock::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static NEED_RESCHED: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);

global_asm!(
    ".section .text",
    ".global sched_switch",
    // sched_switch(save_rsp: *mut u64 [rdi], new_rsp: u64 [rsi])
    "sched_switch:",
    "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
    "mov [rdi], rsp",
    "mov rsp, rsi",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
    "ret",
    // First run of a new thread: r12 = entry, r13 = arg.
    "sched_trampoline:",
    "sti",
    "mov rdi, r13",
    "call r12",
    "call {exit}",
    "ud2",
    exit = sym thread_exit_trampoline,
);

unsafe extern "C" {
    fn sched_switch(save: *mut u64, new: u64);
    static sched_trampoline: u8;
}

extern "C" fn thread_exit_trampoline() -> ! {
    exit()
}

/// Turn the boot flow into thread 0 (it becomes the idle thread when it
/// calls `idle()`) and enable preemption.
pub fn init() {
    let boot = Box::new(Thread { id: 0, name: "boot", state: State::Running, rsp: 0, stack: None, kstack_top: 0, user: None });
    let mut threads = BTreeMap::new();
    threads.insert(0, boot);
    *SCHED.lock() = Some(Sched { threads, runq: VecDeque::new(), current: 0, zombies: Vec::new() });
    STARTED.store(true, Ordering::Release);
}

pub fn current() -> ThreadId {
    SCHED.lock().as_ref().map(|s| s.current).unwrap_or(0)
}

/// Start a kernel thread running `f(arg)`. Returns its id.
pub fn spawn(name: &'static str, f: fn(usize), arg: usize) -> ThreadId {
    spawn_with(name, f, arg, None)
}

/// Start a thread that will run user code: `f(arg)` runs first on its
/// kernel stack and is expected to call `arch::user::enter`.
pub fn spawn_with(name: &'static str, f: fn(usize), arg: usize, user: Option<Box<UserCtx>>) -> ThreadId {
    let phys = mem::alloc_frames(STACK_PAGES, mem::PAGE).expect("no memory for a thread stack");
    let top = mem::phys_to_virt(phys) + STACK_PAGES * mem::PAGE;
    // Initial frame popped by sched_switch: r15 r14 r13 r12 rbx rbp, then ret.
    let frame: [u64; 8] = [0, 0, arg as u64, f as usize as u64, 0, 0, unsafe { &sched_trampoline as *const u8 as u64 }, 0];
    let rsp = top - 64;
    unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), rsp as *mut u64, 8) };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let t = Box::new(Thread { id, name, state: State::Ready, rsp, stack: Some((phys, STACK_PAGES)), kstack_top: top, user });
    let mut g = SCHED.lock();
    let s = g.as_mut().expect("scheduler not started");
    s.threads.insert(id, t);
    s.runq.push_back(id);
    id
}

/// Pick the next thread and switch to it. Interrupts must be off; they stay
/// off across the switch and the resumed thread restores its own state.
fn schedule() {
    let (save, new) = {
        let mut g = SCHED.lock();
        let s = g.as_mut().unwrap();
        // Free stacks of threads that died earlier (never our own).
        let cur = s.current;
        s.zombies.retain(|&z| {
            if z == cur {
                return true;
            }
            if let Some(t) = s.threads.remove(&z) {
                if let Some((p, n)) = t.stack {
                    mem::free_frames(p, n);
                }
            }
            false
        });
        let cur_state = s.threads[&cur].state;
        let next = loop {
            match s.runq.pop_front() {
                Some(id) if s.threads.get(&id).map(|t| t.state) == Some(State::Ready) => break Some(id),
                Some(_) => continue,
                None => break None,
            }
        };
        let next = match next {
            Some(n) => n,
            None if cur_state == State::Running => return, // keep running
            None => 0,                                      // nothing ready: idle (boot thread)
        };
        if next == cur {
            s.threads.get_mut(&cur).unwrap().state = State::Running;
            return;
        }
        if cur_state == State::Running {
            s.threads.get_mut(&cur).unwrap().state = State::Ready;
            if cur != 0 {
                s.runq.push_back(cur);
            }
        }
        if cur_state == State::Dead {
            s.zombies.push(cur);
        }
        // User state: save the outgoing thread's SSE registers, load the
        // incoming thread's, switch address space, kernel stack and FS.
        if let Some(u) = s.threads.get_mut(&cur).unwrap().user.as_mut() {
            u.fpu.save();
        }
        let nt = s.threads.get_mut(&next).unwrap();
        nt.state = State::Running;
        let new = nt.rsp;
        if let Some(u) = nt.user.as_ref() {
            u.fpu.restore();
            if arch::cr3() & !0xfff != u.cr3 {
                unsafe { arch::set_cr3(u.cr3) };
            }
            arch::user::switch_to(nt.kstack_top, u.fs_base);
        } else {
            arch::user::switch_to(nt.kstack_top, 0);
        }
        s.current = next;
        let save = &mut s.threads.get_mut(&cur).unwrap().rsp as *mut u64;
        (save, new)
    };
    unsafe { sched_switch(save, new) };
}

/// Give up the CPU to another ready thread.
pub fn yield_now() {
    let on = arch::interrupts_enabled();
    arch::interrupts_off();
    schedule();
    if on {
        arch::interrupts_on();
    }
}

/// End the calling thread.
pub fn exit() -> ! {
    arch::interrupts_off();
    {
        let mut g = SCHED.lock();
        let s = g.as_mut().unwrap();
        let cur = s.current;
        s.threads.get_mut(&cur).unwrap().state = State::Dead;
    }
    schedule();
    unreachable!("dead thread resumed")
}

fn set_current_state(st: State) {
    let mut g = SCHED.lock();
    let s = g.as_mut().unwrap();
    let cur = s.current;
    s.threads.get_mut(&cur).unwrap().state = st;
}

/// Sleep for at least `ms` milliseconds (timer-tick resolution, 10 ms).
pub fn sleep_ms(ms: u64) {
    let ticks = ms.div_ceil(1000 / crate::kapi::time::TICK_HZ).max(1);
    let on = arch::interrupts_enabled();
    arch::interrupts_off();
    set_current_state(State::Sleeping(crate::kapi::time::ticks() + ticks));
    schedule();
    if on {
        arch::interrupts_on();
    }
}

/// Make a blocked or sleeping thread runnable.
pub fn wake(id: ThreadId) {
    let mut g = SCHED.lock();
    let Some(s) = g.as_mut() else { return };
    if let Some(t) = s.threads.get_mut(&id) {
        if matches!(t.state, State::Blocked | State::Sleeping(_)) {
            t.state = State::Ready;
            s.runq.push_back(id);
            NEED_RESCHED.store(true, Ordering::Relaxed);
        }
    }
}

/// Timer tick (interrupt context): wake sleepers, end the time slice.
pub(crate) fn on_tick(now: u64) {
    if !STARTED.load(Ordering::Acquire) {
        return;
    }
    let mut g = SCHED.lock();
    let s = g.as_mut().unwrap();
    for t in s.threads.values_mut() {
        if let State::Sleeping(at) = t.state {
            if now >= at {
                t.state = State::Ready;
                s.runq.push_back(t.id);
            }
        }
    }
    NEED_RESCHED.store(true, Ordering::Relaxed);
}

/// Called at the end of interrupt handling, after EOI.
pub(crate) fn preempt() {
    if STARTED.load(Ordering::Acquire) && NEED_RESCHED.swap(false, Ordering::Relaxed) {
        schedule();
    }
}

/// The boot thread's last job: run whenever nothing else is ready.
pub fn idle(mut each_wakeup: impl FnMut()) -> ! {
    loop {
        each_wakeup();
        arch::wait();
    }
}

/// Threads blocked until some condition becomes true.
pub struct WaitQueue {
    waiters: SpinLock<VecDeque<ThreadId>>,
}

impl WaitQueue {
    pub const fn new() -> Self {
        WaitQueue { waiters: SpinLock::new(VecDeque::new()) }
    }

    /// Block while `blocked()` is true. Recheck happens with the queue
    /// locked, so a `wake_*` after the condition changes is never lost.
    pub fn wait_while(&self, mut blocked: impl FnMut() -> bool) {
        loop {
            let on = arch::interrupts_enabled();
            arch::interrupts_off();
            {
                let mut q = self.waiters.lock();
                if !blocked() {
                    drop(q);
                    if on {
                        arch::interrupts_on();
                    }
                    return;
                }
                let me = current();
                q.push_back(me);
                set_current_state(State::Blocked);
            }
            schedule();
            if on {
                arch::interrupts_on();
            }
        }
    }

    pub fn wake_one(&self) {
        let id = self.waiters.lock().pop_front();
        if let Some(id) = id {
            wake(id);
        }
    }

    pub fn wake_all(&self) {
        let ids: Vec<ThreadId> = self.waiters.lock().drain(..).collect();
        for id in ids {
            wake(id);
        }
    }
}

/// Run `f` on the current thread's user context, if it has one.
pub fn with_user<R>(f: impl FnOnce(&mut UserCtx) -> R) -> Option<R> {
    let mut g = SCHED.lock();
    let s = g.as_mut()?;
    let cur = s.current;
    s.threads.get_mut(&cur)?.user.as_deref_mut().map(f)
}

/// Mark another thread dead (for exit_group). Its stack is freed later.
pub fn kill(id: ThreadId) {
    let mut g = SCHED.lock();
    let Some(s) = g.as_mut() else { return };
    if id == s.current {
        return;
    }
    if let Some(t) = s.threads.get_mut(&id) {
        t.state = State::Dead;
        s.zombies.push(id);
    }
}

/// Ids of all live threads of a process.
pub fn threads_of(pid: u32) -> Vec<ThreadId> {
    SCHED
        .lock()
        .as_ref()
        .map(|s| {
            s.threads
                .values()
                .filter(|t| t.state != State::Dead && t.user.as_ref().map(|u| u.pid) == Some(pid))
                .map(|t| t.id)
                .collect()
        })
        .unwrap_or_default()
}

/// Snapshot of (id, name, state) for diagnostics.
pub fn threads() -> Vec<(ThreadId, &'static str, State)> {
    SCHED.lock().as_ref().map(|s| s.threads.values().map(|t| (t.id, t.name, t.state)).collect()).unwrap_or_default()
}
