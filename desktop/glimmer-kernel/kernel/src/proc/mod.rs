//! User processes: address spaces, user threads, the SYSCALL dispatcher and
//! the Linux personality (`linux-abi`) on top of them.
//!
//! A process is an `AddressSpace` plus a personality instance. Its threads
//! are scheduler threads with a `UserCtx`. Files come from the boot
//! partition's `\glimmer\modules\root\...` (read-only for now).

pub mod aspace;

use crate::arch::{self, user::SyscallFrame};
use crate::log;
use crate::kapi::mem;
use crate::kapi::sync::{Mutex, SpinLock};
use crate::sched::{self, UserCtx, WaitQueue};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use aspace::{AddressSpace, Cache, PROT_READ, PROT_WRITE};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use linux_abi::core_api::{self, Backing, NewThread, ProcessCore};
use linux_abi::errno::{self, Errno};
use linux_abi::syscall::{Fs, Linux};
use linux_abi::vfs::{self, File, MemFile, Stat, SystemInfo};

/// The personality is single-threaded internally (Rc/RefCell); the process
/// mutex serializes it.
struct Personality(Linux<Core>);
unsafe impl Send for Personality {}

pub struct Process {
    pub pid: u32,
    pub name: String,
    aspace: SpinLock<AddressSpace>,
    linux: Mutex<Option<Personality>>,
}

static PROCS: SpinLock<BTreeMap<u32, Arc<Process>>> = SpinLock::new(BTreeMap::new());
/// Log every system call (enabled when the boot partition has root/etc/trace).
pub static TRACE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static NEXT_PID: AtomicU32 = AtomicU32::new(1);
static BOOT_EPOCH_NS: AtomicU64 = AtomicU64::new(0);

fn process(pid: u32) -> Option<Arc<Process>> {
    PROCS.lock().get(&pid).cloned()
}

// ------------------------------------------------------------ futexes

const BUCKETS: usize = 64;
static FUTEX: [WaitQueue; BUCKETS] = [const { WaitQueue::new() }; BUCKETS];
static FUTEX_GEN: [AtomicU64; BUCKETS] = [const { AtomicU64::new(0) }; BUCKETS];

fn bucket(pid: u32, addr: u64) -> usize {
    ((addr >> 2) as usize ^ (pid as usize).wrapping_mul(0x9e37)) % BUCKETS
}

// ------------------------------------------------------------ the core

/// `ProcessCore` for one process; the calling thread is `sched::current()`.
pub struct Core {
    pid: u32,
}

impl Core {
    fn proc(&self) -> Arc<Process> {
        process(self.pid).expect("process gone")
    }
    /// Run `f` with the personality lock released (for blocking calls).
    fn unlocked<R>(&self, f: impl FnOnce() -> R) -> R {
        let p = self.proc();
        unsafe { p.linux.force_unlock() };
        let r = f();
        p.linux.relock();
        r
    }
}

impl Core {
    /// After page-table changes: flush other CPUs running this process,
    /// then free the frames that were unmapped.
    fn flush_tlb(&self) {
        let p = self.proc();
        let (cr3, freed) = {
            let mut a = p.aspace.lock();
            (a.pml4, a.take_freed())
        };
        if sched::threads_of(self.pid).len() > 1 {
            sched::tlb_shootdown(cr3);
        }
        for f in freed {
            mem::free_frames(f, 1);
        }
    }
}

impl ProcessCore for Core {
    fn pid(&self) -> u32 {
        self.pid
    }
    fn tid(&self) -> u32 {
        sched::current() as u32
    }
    fn monotonic_ns(&self) -> u64 {
        crate::kapi::time::now_ns()
    }
    fn realtime_ns(&self) -> u64 {
        BOOT_EPOCH_NS.load(Ordering::Relaxed) + crate::kapi::time::now_ns()
    }
    fn cpu_count(&self) -> u32 {
        sched::cpu_count() as u32
    }
    fn read_user(&self, addr: u64, buf: &mut [u8]) -> Result<(), Errno> {
        if self.proc().aspace.lock().read(addr, buf) { Ok(()) } else { Err(errno::EFAULT) }
    }
    fn write_user(&mut self, addr: u64, buf: &[u8]) -> Result<(), Errno> {
        if self.proc().aspace.lock().write(addr, buf) { Ok(()) } else { Err(errno::EFAULT) }
    }
    fn map(&mut self, addr: u64, len: u64, prot: u32, backing: Backing, fixed: bool) -> Result<u64, Errno> {
        let phys = match backing {
            Backing::Anonymous => None,
            Backing::Physical { phys, cache } => Some((
                phys,
                match cache {
                    core_api::Cache::WriteBack => Cache::WriteBack,
                    core_api::Cache::WriteCombined => Cache::WriteCombining,
                    core_api::Cache::Uncached => Cache::Uncached,
                },
            )),
        };
        let r = self.proc().aspace.lock().map(addr, len, prot, phys, fixed);
        self.flush_tlb();
        r.ok_or(errno::ENOMEM)
    }
    fn unmap(&mut self, addr: u64, len: u64) -> Result<(), Errno> {
        if addr % mem::PAGE != 0 {
            return Err(errno::EINVAL);
        }
        self.proc().aspace.lock().unmap(addr, len);
        self.flush_tlb();
        Ok(())
    }
    fn protect(&mut self, addr: u64, len: u64, prot: u32) -> Result<(), Errno> {
        self.proc().aspace.lock().protect(addr, len, prot);
        self.flush_tlb();
        Ok(())
    }
    fn brk(&mut self, new_end: u64) -> u64 {
        let r = self.proc().aspace.lock().brk(new_end);
        self.flush_tlb();
        r
    }
    fn set_fs_base(&mut self, base: u64) {
        sched::with_user(|u| u.fs_base = base);
        unsafe { arch::wrmsr(arch::user::FS_BASE, base) };
    }
    fn spawn_thread(&mut self, t: NewThread) -> Result<u32, Errno> {
        // The child resumes from the same SYSCALL as the caller, with rax = 0
        // and the new stack, so copy the caller's saved registers.
        let frame = sched::with_user(|u| u.frame).ok_or(errno::EINVAL)?;
        let mut regs: SyscallFrame = unsafe { core::ptr::read(frame as *const SyscallFrame) };
        regs.rax = 0;
        regs.rsp = t.entry_rsp;
        let cr3 = self.proc().aspace.lock().pml4;
        let ctx = Box::new(UserCtx {
            pid: self.pid,
            cr3,
            fs_base: t.tls,
            fpu: arch::user::FpuState::new(),
            clear_child_tid: t.clear_child_tid,
            frame: 0,
        });
        let arg = Box::into_raw(Box::new(regs)) as usize;
        let tid = sched::spawn_with("user", resume_child, arg, Some(ctx)) as u32;
        if t.parent_tid != 0 {
            let _ = self.write_user(t.parent_tid, &tid.to_le_bytes());
        }
        Ok(tid)
    }
    fn exit_thread(&mut self, code: i32) -> ! {
        let p = self.proc();
        if let Some(addr) = sched::with_user(|u| u.clear_child_tid).filter(|&a| a != 0) {
            let _ = self.write_user(addr, &0u32.to_le_bytes());
            self.futex_wake(addr, 1);
        }
        unsafe { p.linux.force_unlock() };
        if sched::mark_exiting(self.pid) == 0 {
            finish(&p, code);
        }
        drop(p);
        sched::exit()
    }
    fn exit_group(&mut self, code: i32) -> ! {
        let p = self.proc();
        unsafe { p.linux.force_unlock() };
        let me = sched::current();
        let others: Vec<sched::ThreadId> = sched::threads_of(self.pid).into_iter().filter(|&t| t != me).collect();
        for &t in &others {
            sched::kill(t);
        }
        // They may be running on other CPUs: wait until all have switched
        // away before their address space goes.
        sched::wait_off_cpu(&others);
        finish(&p, code);
        drop(p);
        sched::exit()
    }
    fn set_clear_child_tid(&mut self, addr: u64) {
        sched::with_user(|u| u.clear_child_tid = addr);
    }
    fn yield_now(&mut self) {
        self.unlocked(sched::yield_now)
    }
    fn sleep_ns(&mut self, ns: u64) {
        self.unlocked(|| sched::sleep_ms(ns.div_ceil(1_000_000)))
    }
    fn futex_wait(&mut self, addr: u64, expected: u32, timeout_ns: Option<u64>) -> Result<(), Errno> {
        let b = bucket(self.pid, addr);
        let generation = FUTEX_GEN[b].load(Ordering::Acquire);
        let mut cur = [0u8; 4];
        self.read_user(addr, &mut cur)?;
        if u32::from_le_bytes(cur) != expected {
            return Err(errno::EAGAIN);
        }
        let deadline = timeout_ns.map(|t| crate::kapi::time::now_ns() + t);
        let timer = timeout_ns.map(|t| crate::kapi::work::after(t, |b| FUTEX[b].wake_all(), b));
        let p = self.proc();
        let timed_out = self.unlocked(|| {
            FUTEX[b].wait_while(|| {
                FUTEX_GEN[b].load(Ordering::Acquire) == generation
                    && deadline.is_none_or(|d| crate::kapi::time::now_ns() < d)
                    && {
                        let mut v = [0u8; 4];
                        p.aspace.lock().read(addr, &mut v) && u32::from_le_bytes(v) == expected
                    }
            });
            deadline.is_some_and(|d| crate::kapi::time::now_ns() >= d)
        });
        if let Some(t) = timer {
            crate::kapi::work::cancel(t);
        }
        if timed_out { Err(errno::ETIMEDOUT) } else { Ok(()) }
    }
    fn futex_wake(&mut self, addr: u64, count: u32) -> u32 {
        // Wakes everyone in the bucket; futex callers re-check their word.
        let b = bucket(self.pid, addr);
        FUTEX_GEN[b].fetch_add(1, Ordering::AcqRel);
        FUTEX[b].wake_all();
        count.min(1)
    }
    fn send_signal(&mut self, tid: u32, sig: u32) -> Result<(), Errno> {
        log!("proc {}: signal {} to thread {} (not delivered yet)", self.pid, sig, tid);
        if sig == 6 || sig == 9 || sig == 11 {
            self.exit_group(128 + sig as i32);
        }
        Ok(())
    }
}

/// Last thread gone: free the address space and forget the process.
fn finish(p: &Process, code: i32) {
    log!("proc {} ({}): exited with code {}", p.pid, p.name, code);
    unsafe { arch::set_cr3(mem::kernel_pml4()) };
    sched::with_user(|u| u.cr3 = mem::kernel_pml4());
    p.aspace.lock().destroy();
    PROCS.lock().remove(&p.pid);
    EXITS.lock().push((p.pid, code));
    EXITED.wake_all();
}

static EXITS: SpinLock<Vec<(u32, i32)>> = SpinLock::new(Vec::new());
static EXITED: WaitQueue = WaitQueue::new();

/// /dev/nvidia-uvm: one UVM instance for the whole system (it owns the
/// per-GPU channels). Every process gets a `SharedUvm` handle; calls go
/// through one sleeping lock, since processes run on different CPUs.
#[cfg(nvidia_core)]
mod uvm {
    use crate::kapi::sync::Mutex;
    use alloc::vec::Vec;
    use linux_abi::nvdev::{PhysRange, Uvm};
    use linux_abi::vfs::UserMem;

    struct Inner(Option<linux_abi::uvm::UvmLite<linux_abi::uvm_rm::RmGpuOps>>);
    unsafe impl Send for Inner {}
    static UVM: Mutex<Inner> = Mutex::new(Inner(None));

    fn with<R>(f: impl FnOnce(&mut dyn Uvm) -> R) -> R {
        let mut g = UVM.lock();
        let u = g.0.get_or_insert_with(linux_abi::uvm_rm::new_uvm);
        f(u)
    }

    pub struct SharedUvm;

    impl Uvm for SharedUvm {
        fn open(&mut self) -> Result<u64, i32> {
            with(|u| u.open())
        }
        fn close(&mut self, file: u64) {
            with(|u| u.close(file))
        }
        fn ioctl(&mut self, file: u64, cmd: u32, arg: u64, mem: &mut dyn UserMem) -> Result<i64, i32> {
            with(|u| u.ioctl(file, cmd, arg, mem))
        }
        fn mmap_info(&mut self, file: u64, offset: u64, len: u64) -> Result<Vec<PhysRange>, i32> {
            with(|u| u.mmap_info(file, offset, len))
        }
    }
}

/// Read memory of the process the calling thread belongs to (drivers
/// following user pointers). False if unmapped or not a user thread.
pub fn read_current(addr: u64, buf: &mut [u8]) -> bool {
    let Some(pid) = sched::with_user(|u| u.pid) else { return false };
    let Some(p) = PROCS.lock().get(&pid).cloned() else { return false };
    p.aspace.lock().read(addr, buf)
}

/// Write memory of the calling thread's process.
pub fn write_current(addr: u64, buf: &[u8]) -> bool {
    let Some(pid) = sched::with_user(|u| u.pid) else { return false };
    let Some(p) = PROCS.lock().get(&pid).cloned() else { return false };
    p.aspace.lock().write(addr, buf)
}

/// Block until process `pid` has exited; returns its exit code.
pub fn wait(pid: u32) -> i32 {
    EXITED.wait_while(|| !EXITS.lock().iter().any(|e| e.0 == pid));
    EXITS.lock().iter().find(|e| e.0 == pid).map(|e| e.1).unwrap_or(-1)
}

// ------------------------------------------------------------ entry points

/// SYSCALL lands here (interrupts on, on the thread's kernel stack).
pub extern "C" fn syscall(f: &mut SyscallFrame) {
    let Some(pid) = sched::with_user(|u| {
        u.frame = f as *mut SyscallFrame as u64;
        u.pid
    }) else {
        f.rax = (-(errno::ENOSYS as i64)) as u64;
        return;
    };
    let Some(p) = process(pid) else { sched::exit() };
    let r = {
        let mut g = p.linux.lock();
        let l = &mut g.as_mut().expect("process without personality").0;
        l.syscall(f.rax, [f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9])
    };
    if TRACE.load(Ordering::Relaxed) {
        log!("pid {} tid {}: syscall {}({:#x}, {:#x}, {:#x}, {:#x}) = {:#x}", pid, sched::current(), f.rax, f.rdi, f.rsi, f.rdx, f.r10, r);
    }
    f.rax = r as u64;
    // SYSRET to a non-canonical address faults in ring 0 on Intel: refuse.
    if f.rcx >= aspace::USER_END {
        log!("proc {}: bad return address {:#x}, killing", pid, f.rcx);
        Core { pid }.exit_group(139);
    }
}

/// An exception in user mode: report it and end the process (no signals yet).
pub fn user_fault(f: &arch::Frame, name: &str) -> ! {
    let pid = sched::with_user(|u| u.pid).unwrap_or(0);
    log!("proc {}: {} at rip {:#x} addr {:#x} error {:#x}; killed", pid, name, f.rip, arch::cr2(), f.error);
    arch::interrupts_on();
    Core { pid }.exit_group(128 + 11)
}

fn resume_child(arg: usize) {
    let regs = unsafe { Box::from_raw(arg as *mut SyscallFrame) };
    unsafe { arch::user::enter_with(&regs) }
}

fn start_main(arg: usize) {
    let (rip, rsp) = *unsafe { Box::from_raw(arg as *mut (u64, u64)) };
    unsafe { arch::user::enter(rip, rsp) }
}

// ------------------------------------------------------------ files

/// stdin/stdout/stderr: output goes to the kernel log, input is empty.
struct Console {
    pid: u32,
    line: Vec<u8>,
}

impl File for Console {
    fn read(&mut self, _buf: &mut [u8]) -> Result<usize, Errno> {
        Ok(0)
    }
    fn write(&mut self, buf: &[u8]) -> Result<usize, Errno> {
        for &b in buf {
            if b == b'\n' {
                log!("[pid {}] {}", self.pid, core::str::from_utf8(&self.line).unwrap_or("<binary>"));
                self.line.clear();
            } else if self.line.len() < 512 {
                self.line.push(b);
            }
        }
        Ok(buf.len())
    }
    fn stat(&self) -> Stat {
        Stat { mode: vfs::mode::S_IFCHR | 0o620, rdev: 136 << 8, ..Stat::default() }
    }
    fn poll(&self) -> (bool, bool) {
        (false, true)
    }
}

/// Read-only files from `\glimmer\modules\root\...` on the boot partition.
struct BootFs;

impl Fs for BootFs {
    fn open(&mut self, path: &str) -> Result<Box<dyn File>, Errno> {
        let data = crate::kapi::modules::get(&alloc::format!("root{}", path)).ok_or(errno::ENOENT)?;
        // The module's address is unique per file: use it as the inode.
        Ok(Box::new(MemFile::with_ino(Vec::from(data), data.as_ptr() as u64 >> 12)))
    }
    fn exists(&self, path: &str) -> bool {
        crate::kapi::modules::get(&alloc::format!("root{}", path)).is_some()
    }
}

// ------------------------------------------------------------ exec

const EXE_BIAS: u64 = 0x5555_5555_4000;
const INTERP_BIAS: u64 = 0x7fff_f700_0000;
const STACK_TOP: u64 = 0x7fff_ffff_e000;
const STACK_SIZE: u64 = 2 << 20;

fn load_image(a: &mut AddressSpace, file: &[u8], img: &linux_abi::elf::Image, bias: u64) -> Option<u64> {
    let mut end = 0;
    for s in &img.segments {
        let va = bias + s.vaddr;
        a.map(va, s.mem_len, PROT_READ | PROT_WRITE, None, true)?;
        let bytes = file.get(s.offset as usize..(s.offset + s.file_len) as usize)?;
        if !a.write(va, bytes) {
            return None;
        }
        a.protect(va, s.mem_len, s.prot);
        end = end.max(va + s.mem_len);
    }
    Some(end)
}

fn random16() -> [u8; 16] {
    let mut r = [0u8; 16];
    let a = arch::rdtsc().wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let b = a.rotate_left(29) ^ arch::rdtsc();
    r[..8].copy_from_slice(&a.to_le_bytes());
    r[8..].copy_from_slice(&b.to_le_bytes());
    r
}

/// Start the program at `path` (in the boot file tree) with `argv`.
pub fn spawn(path: &str, argv: &[&str], sys: SystemInfo) -> Result<u32, &'static str> {
    TRACE.store(crate::kapi::modules::get("root/etc/trace").is_some(), Ordering::Relaxed);
    let mut fs = BootFs;
    let exe = crate::kapi::modules::get(&alloc::format!("root{}", path)).ok_or("program not found")?;
    let img = linux_abi::elf::parse(exe).map_err(|_| "not an x86-64 ELF program")?;
    let mut a = AddressSpace::new().ok_or("out of memory")?;
    let exe_bias = if img.is_pie { EXE_BIAS } else { 0 };
    let end = load_image(&mut a, exe, &img, exe_bias).ok_or("could not load program")?;
    let mut entry = img.entry + exe_bias;
    let mut interp_bias = 0;
    if let Some(ip) = &img.interp {
        let f = fs.open(ip).map_err(|_| "program interpreter not found")?;
        let data = Vec::from(f.contents().ok_or("interpreter unreadable")?);
        let ii = linux_abi::elf::parse(&data).map_err(|_| "bad interpreter")?;
        interp_bias = INTERP_BIAS;
        load_image(&mut a, &data, &ii, interp_bias).ok_or("could not load interpreter")?;
        entry = ii.entry + interp_bias;
    }
    a.brk_start = (end + 0xfff) & !0xfff;
    a.brk_end = a.brk_start;
    a.map(STACK_TOP - STACK_SIZE, STACK_SIZE, PROT_READ | PROT_WRITE, None, true).ok_or("no stack")?;
    let hwcap = arch::cpuid(1, 0)[3] as u64;
    let aux = linux_abi::elf::auxv(&img, linux_abi::elf::Loaded { exe_bias, interp_bias }, hwcap);
    let st = linux_abi::elf::initial_stack(STACK_TOP, argv, &["PATH=/bin", "HOME=/"], &aux, random16())
        .map_err(|_| "could not build stack")?;
    if !a.write(st.rsp, &st.bytes) {
        return Err("stack write failed");
    }

    let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
    let mut l = Linux::new(Core { pid }, Box::new(BootFs), sys, path);
    // /dev/nvidia* go to the ported RM core when it is linked in.
    #[cfg(nvidia_core)]
    {
        l.rm = Some(alloc::rc::Rc::new(core::cell::RefCell::new(linux_abi::nvglue::GlueRm::new())));
        l.uvm = Some(alloc::rc::Rc::new(core::cell::RefCell::new(uvm::SharedUvm)));
    }
    for _ in 0..3 {
        l.fds.insert(Box::new(Console { pid, line: Vec::new() }), false).map_err(|_| "fd table")?;
    }
    let cr3 = a.pml4;
    let p = Arc::new(Process {
        pid,
        name: String::from(path),
        aspace: SpinLock::new(a),
        linux: Mutex::new(Some(Personality(l))),
    });
    PROCS.lock().insert(pid, p);
    let ctx = Box::new(UserCtx { pid, cr3, fs_base: 0, fpu: arch::user::FpuState::new(), clear_child_tid: 0, frame: 0 });
    let arg = Box::into_raw(Box::new((entry, st.rsp))) as usize;
    sched::spawn_with("user", start_main, arg, Some(ctx));
    log!("proc {}: started {} (entry {:#x}, {})", pid, path, entry, if img.interp.is_some() { "dynamic" } else { "static" });
    Ok(pid)
}

/// Wall clock from the CMOS real-time clock (assumed UTC), read once.
/// Wall-clock time: nanoseconds since 1970-01-01 UTC (CMOS at boot plus
/// the monotonic clock). 0 until `init_clock` runs.
pub fn unix_now_ns() -> u64 {
    match BOOT_EPOCH_NS.load(Ordering::Relaxed) {
        0 => 0,
        b => b + crate::kapi::time::now_ns(),
    }
}

pub fn init_clock() {
    fn cmos(r: u8) -> u8 {
        unsafe {
            arch::outb(0x70, r);
            arch::inb(0x71)
        }
    }
    {
        while cmos(0x0a) & 0x80 != 0 {}
    }
    let bcd = cmos(0x0b) & 4 == 0;
    let v = |r: u8| {
        let x = cmos(r);
        if bcd { (x & 0xf) + (x >> 4) * 10 } else { x }
    };
    let (s, m, h, d, mo, y) = (v(0), v(2), v(4) & 0x7f, v(7), v(8), v(9));
    let year = 2000 + y as i64;
    // Days from civil (Howard Hinnant).
    let (yy, mm) = if mo <= 2 { (year - 1, mo as i64 + 9) } else { (year, mo as i64 - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = days * 86400 + h as i64 * 3600 + m as i64 * 60 + s as i64;
    BOOT_EPOCH_NS.store((secs as u64) * 1_000_000_000 - crate::kapi::time::now_ns(), Ordering::Relaxed);
    log!("clock: {}-{:02}-{:02} {:02}:{:02}:{:02} UTC", year, mo, d, h, m, s);
}
