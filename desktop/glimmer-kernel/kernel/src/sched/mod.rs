//! Kernel threads and a preemptive round-robin scheduler (10 ms slices)
//! across every CPU.
//!
//! One shared run queue; each CPU keeps its running thread and its own
//! idle thread in its per-CPU block (`arch::user::PerCpu`). A thread is
//! marked `on_cpu` from the moment a CPU picks it until that CPU has saved
//! its registers on the way out, so no two CPUs ever run the same stack.
//!
//! API: `spawn(name, f, arg)`, `spawn_on(cpu, ...)`, `yield_now()`,
//! `sleep_ms(ms)`, `exit()`, `current()`, and `WaitQueue` for blocking
//! until a condition holds. `tlb_shootdown(cr3)` flushes an address space
//! on the other CPUs after page-table changes.

use crate::arch;
use crate::kapi::mem;
use crate::kapi::sync::SpinLock;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};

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
    /// CPU currently running (or switching away from) this thread.
    on_cpu: Option<u32>,
    /// Only this CPU may run the thread.
    pin: Option<u32>,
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
    zombies: Vec<ThreadId>,
}

static SCHED: SpinLock<Option<Sched>> = SpinLock::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Vectors for the reschedule and TLB-flush IPIs.
static RESCHED_VEC: AtomicU8 = AtomicU8::new(0);
static FLUSH_VEC: AtomicU8 = AtomicU8::new(0);
static TIMER_COUNT: AtomicU32 = AtomicU32::new(0);

fn cpu() -> &'static mut arch::user::PerCpu {
    arch::user::this_cpu()
}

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
    "call {finish}",
    "sti",
    "mov rdi, r13",
    "call r12",
    "call {exit}",
    "ud2",
    exit = sym thread_exit_trampoline,
    finish = sym finish_switch,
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
    let boot = Box::new(Thread { id: 0, name: "boot", state: State::Running, rsp: 0, stack: None, kstack_top: 0, user: None, on_cpu: Some(0), pin: Some(0) });
    let mut threads = BTreeMap::new();
    threads.insert(0, boot);
    *SCHED.lock() = Some(Sched { threads, runq: VecDeque::new(), zombies: Vec::new() });
    let c = cpu();
    c.apic_id = arch::apic::id();
    c.current = 0;
    c.idle = 0;
    RESCHED_VEC.store(crate::kapi::irq::alloc_vector(on_resched_ipi, 0).unwrap_or(0), Ordering::Relaxed);
    FLUSH_VEC.store(crate::kapi::irq::alloc_vector(on_flush_ipi, 0).unwrap_or(0), Ordering::Relaxed);
    STARTED.store(true, Ordering::Release);
}

/// The LAPIC timer count the boot CPU calibrated, for the other CPUs.
pub fn set_timer_count(count: u32) {
    TIMER_COUNT.store(count, Ordering::Relaxed);
}

/// Application processor `index` joins the scheduler: the calling flow
/// becomes its idle thread, its timer starts, and it runs threads from the
/// shared queue from now on.
pub fn ap_start(index: u32) -> ! {
    arch::interrupts_off();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    {
        let mut g = SCHED.lock();
        let s = g.as_mut().expect("scheduler not started");
        s.threads.insert(id, Box::new(Thread { id, name: "idle", state: State::Running, rsp: 0, stack: None, kstack_top: 0, user: None, on_cpu: Some(index), pin: Some(index) }));
        let c = cpu();
        c.idle = id;
        c.current = id;
    }
    arch::apic::start_timer(TIMER_COUNT.load(Ordering::Relaxed).max(1));
    loop {
        arch::wait(); // sti; hlt — interrupts end in preempt()
        arch::interrupts_off();
    }
}

pub fn current() -> ThreadId {
    if !STARTED.load(Ordering::Acquire) {
        return 0;
    }
    arch::user::current_thread()
}

/// Number of CPUs taking part in scheduling.
pub fn cpu_count() -> usize {
    arch::user::cpu_count().max(1)
}

fn on_resched_ipi(_: usize) {
    cpu().need_resched.store(true, Ordering::Relaxed);
}

/// Ask CPU `index` to reschedule soon.
fn kick(index: u32) {
    let v = RESCHED_VEC.load(Ordering::Relaxed);
    if v == 0 || index == cpu().index {
        return;
    }
    if let Some(c) = arch::user::cpu(index as usize) {
        if c.idle != 0 || index == 0 {
            arch::apic::send_ipi(c.apic_id, v, 0);
        }
    }
}

/// Wake an idle CPU (if any) to pick up newly runnable work.
fn kick_idle() {
    let me = cpu().index;
    for i in 0..arch::user::cpu_count() {
        if i as u32 == me {
            continue;
        }
        if let Some(c) = arch::user::cpu(i) {
            let cur = unsafe { core::ptr::read_volatile(&c.current) };
            if cur == c.idle && (i == 0 || c.idle != 0) {
                kick(i as u32);
                return;
            }
        }
    }
}

/// Start a kernel thread running `f(arg)`. Returns its id.
pub fn spawn(name: &'static str, f: fn(usize), arg: usize) -> ThreadId {
    spawn_with(name, f, arg, None)
}

/// Start a thread that will run user code: `f(arg)` runs first on its
/// kernel stack and is expected to call `arch::user::enter`.
pub fn spawn_with(name: &'static str, f: fn(usize), arg: usize, user: Option<Box<UserCtx>>) -> ThreadId {
    spawn_inner(name, f, arg, user, None)
}

/// Start a kernel thread that only ever runs on CPU `cpu`.
pub fn spawn_on(cpu: u32, name: &'static str, f: fn(usize), arg: usize) -> ThreadId {
    spawn_inner(name, f, arg, None, Some(cpu))
}

fn spawn_inner(name: &'static str, f: fn(usize), arg: usize, user: Option<Box<UserCtx>>, pin: Option<u32>) -> ThreadId {
    let phys = mem::alloc_frames(STACK_PAGES, mem::PAGE).expect("no memory for a thread stack");
    let top = mem::phys_to_virt(phys) + STACK_PAGES * mem::PAGE;
    // Initial frame popped by sched_switch: r15 r14 r13 r12 rbx rbp, then ret.
    let frame: [u64; 8] = [0, 0, arg as u64, f as usize as u64, 0, 0, unsafe { &sched_trampoline as *const u8 as u64 }, 0];
    let rsp = top - 64;
    unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), rsp as *mut u64, 8) };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let t = Box::new(Thread { id, name, state: State::Ready, rsp, stack: Some((phys, STACK_PAGES)), kstack_top: top, user, on_cpu: None, pin });
    {
        let mut g = SCHED.lock();
        let s = g.as_mut().expect("scheduler not started");
        s.threads.insert(id, t);
        s.runq.push_back(id);
    }
    match pin {
        Some(c) => kick(c),
        None => kick_idle(),
    }
    id
}

/// Pick the next thread and switch to it. Interrupts must be off; they stay
/// off across the switch and the resumed thread restores its own state.
fn schedule() {
    let (save, new) = {
        let mut g = SCHED.lock();
        let s = g.as_mut().unwrap();
        let c = cpu();
        let me = c.index;
        let cur = c.current;
        c.need_resched.store(false, Ordering::Relaxed);
        // Free stacks of threads that died earlier and are off every CPU.
        s.zombies.retain(|&z| {
            match s.threads.get(&z) {
                Some(t) if t.on_cpu.is_some() => return true,
                Some(_) => {}
                None => return false,
            }
            if let Some(t) = s.threads.remove(&z) {
                if let Some((p, n)) = t.stack {
                    mem::free_frames(p, n);
                }
            }
            false
        });
        let cur_state = s.threads[&cur].state;
        let mut next = None;
        for _ in 0..s.runq.len() {
            let Some(id) = s.runq.pop_front() else { break };
            let Some(t) = s.threads.get(&id) else { continue };
            if t.state != State::Ready {
                continue; // stale entry
            }
            if id == cur {
                next = Some(id);
                break;
            }
            if t.on_cpu.is_some() || t.pin.is_some_and(|p| p != me) {
                s.runq.push_back(id); // still switching out elsewhere, or not ours
                continue;
            }
            next = Some(id);
            break;
        }
        let next = match next {
            Some(n) => n,
            None if cur_state == State::Running => return, // keep running
            None => c.idle,                                 // nothing ready
        };
        if next == cur {
            s.threads.get_mut(&cur).unwrap().state = State::Running;
            return;
        }
        if cur_state == State::Running {
            s.threads.get_mut(&cur).unwrap().state = State::Ready;
            if cur != c.idle {
                s.runq.push_back(cur);
            }
        }
        if cur_state == State::Dead && !s.zombies.contains(&cur) {
            s.zombies.push(cur);
        }
        // User state: save the outgoing thread's SSE registers, load the
        // incoming thread's, switch address space, kernel stack and FS.
        if let Some(u) = s.threads.get_mut(&cur).unwrap().user.as_mut() {
            u.fpu.save();
        }
        let nt = s.threads.get_mut(&next).unwrap();
        nt.state = State::Running;
        nt.on_cpu = Some(me);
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
        c.prev = cur;
        c.current = next;
        let save = &mut s.threads.get_mut(&cur).unwrap().rsp as *mut u64;
        (save, new)
    };
    unsafe { sched_switch(save, new) };
    finish_switch();
}

/// Runs on the incoming thread right after a switch: the outgoing thread's
/// registers are saved now, so other CPUs may pick it up.
extern "C" fn finish_switch() {
    let mut g = SCHED.lock();
    let s = g.as_mut().unwrap();
    let prev = cpu().prev;
    if let Some(t) = s.threads.get_mut(&prev) {
        t.on_cpu = None;
    }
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
        let cur = cpu().current;
        s.threads.get_mut(&cur).unwrap().state = State::Dead;
    }
    schedule();
    unreachable!("dead thread resumed")
}

fn set_current_state(st: State) {
    let mut g = SCHED.lock();
    let s = g.as_mut().unwrap();
    let cur = cpu().current;
    let t = s.threads.get_mut(&cur).unwrap();
    if t.state != State::Dead {
        t.state = st; // a killed thread stays dead
    }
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
    let pin = {
        let mut g = SCHED.lock();
        let Some(s) = g.as_mut() else { return };
        let Some(t) = s.threads.get_mut(&id) else { return };
        if !matches!(t.state, State::Blocked | State::Sleeping(_)) {
            return;
        }
        t.state = State::Ready;
        let pin = t.pin;
        s.runq.push_back(id);
        cpu().need_resched.store(true, Ordering::Relaxed);
        pin
    };
    match pin {
        Some(c) => kick(c),
        None => kick_idle(),
    }
}

/// Timer tick (interrupt context): wake sleepers, end the time slice.
pub(crate) fn on_tick(now: u64) {
    if !STARTED.load(Ordering::Acquire) {
        return;
    }
    let c = cpu();
    if c.index == 0 || crate::kapi::time::backup_ticking() {
        // The boot CPU keeps time for everyone (another CPU, if it stalled).
        let mut woke = false;
        let mut g = SCHED.lock();
        let s = g.as_mut().unwrap();
        for t in s.threads.values_mut() {
            if let State::Sleeping(at) = t.state {
                if now >= at {
                    t.state = State::Ready;
                    s.runq.push_back(t.id);
                    woke = true;
                }
            }
        }
        drop(g);
        if woke {
            kick_idle();
        }
    }
    c.need_resched.store(true, Ordering::Relaxed);
}

/// Called at the end of interrupt handling, after EOI.
pub(crate) fn preempt() {
    if STARTED.load(Ordering::Acquire) && cpu().need_resched.swap(false, Ordering::Relaxed) {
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
    let cur = cpu().current;
    s.threads.get_mut(&cur)?.user.as_deref_mut().map(f)
}

/// Mark another thread dead (for exit_group). Its stack is freed later.
/// If it is running on another CPU right now, that CPU is asked to switch
/// away; `wait_off_cpu` waits for that.
pub fn kill(id: ThreadId) {
    let running_on = {
        let mut g = SCHED.lock();
        let Some(s) = g.as_mut() else { return };
        if id == cpu().current {
            return;
        }
        let Some(t) = s.threads.get_mut(&id) else { return };
        t.state = State::Dead;
        let on = t.on_cpu;
        if !s.zombies.contains(&id) {
            s.zombies.push(id);
        }
        on
    };
    if let Some(c) = running_on {
        kick(c);
    }
}

/// Wait until none of `ids` is running on any CPU (after `kill`).
pub fn wait_off_cpu(ids: &[ThreadId]) {
    loop {
        let busy = {
            let g = SCHED.lock();
            let Some(s) = g.as_ref() else { return };
            ids.iter().any(|i| s.threads.get(i).is_some_and(|t| t.on_cpu.is_some()))
        };
        if !busy {
            return;
        }
        yield_now();
        core::hint::spin_loop();
    }
}

/// Mark the calling thread dead and return how many live threads its
/// process has left (one atomic step, so exactly one exiting thread sees 0).
/// The caller must then call `exit()`.
pub fn mark_exiting(pid: u32) -> usize {
    let mut g = SCHED.lock();
    let s = g.as_mut().unwrap();
    let cur = cpu().current;
    s.threads.get_mut(&cur).unwrap().state = State::Dead;
    s.threads.values().filter(|t| t.state != State::Dead && t.user.as_ref().map(|u| u.pid) == Some(pid)).count()
}

// ------------------------------------------------------------ TLB shootdown

static FLUSH_CR3: AtomicU64 = AtomicU64::new(0);
static FLUSH_ACKS: AtomicU32 = AtomicU32::new(0);
static FLUSH_BUSY: AtomicBool = AtomicBool::new(false);

fn on_flush_ipi(_: usize) {
    let want = FLUSH_CR3.load(Ordering::Acquire);
    if want == 0 {
        arch::flush_tlb_all();
    } else if arch::cr3() & !0xfff == want {
        unsafe { arch::set_cr3(arch::cr3()) };
    }
    FLUSH_ACKS.fetch_add(1, Ordering::AcqRel);
}

/// After changing the page tables rooted at `cr3` (already flushed on this
/// CPU), make every other CPU drop stale entries for it. `cr3 == 0` means
/// kernel mappings: every CPU flushes everything. Call with no
/// spin lock held; returns once all have flushed.
pub fn tlb_shootdown(cr3: u64) {
    let v = FLUSH_VEC.load(Ordering::Relaxed);
    let n = arch::user::cpu_count();
    if v == 0 || n <= 1 {
        return;
    }
    while FLUSH_BUSY.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
    FLUSH_CR3.store(cr3 & !0xfff, Ordering::Release);
    FLUSH_ACKS.store(0, Ordering::Release);
    let on = arch::interrupts_enabled();
    arch::interrupts_off(); // stay on this CPU while sending
    let me = cpu().index as usize;
    let mut sent = 0;
    for i in 0..n {
        if i == me {
            continue;
        }
        if let Some(c) = arch::user::cpu(i) {
            if i == 0 || c.idle != 0 {
                arch::apic::send_ipi(c.apic_id, v, 0);
                sent += 1;
            }
        }
    }
    if on {
        arch::interrupts_on();
    }
    while FLUSH_ACKS.load(Ordering::Acquire) < sent {
        core::hint::spin_loop();
    }
    FLUSH_BUSY.store(false, Ordering::Release);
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
