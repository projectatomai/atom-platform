//! What the kernel's process core must provide to the Linux personality.
//!
//! The process core (address spaces, threads, scheduling, syscall entry) is
//! owned by the kernel. This trait is the whole contract; the personality
//! never touches page tables or CPU state directly.

use crate::errno::Errno;

/// How a mapping is cached. Device memory from the GPU (BAR1 apertures,
/// USERD doorbells) needs `WriteCombined` or `Uncached`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cache {
    WriteBack,
    WriteCombined,
    Uncached,
}

/// Page protection bits, Linux `PROT_*` values.
pub mod prot {
    pub const READ: u32 = 1;
    pub const WRITE: u32 = 2;
    pub const EXEC: u32 = 4;
}

/// What backs a mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backing {
    /// Zero-filled anonymous memory.
    Anonymous,
    /// Physical pages (device MMIO or pinned RAM) starting at `phys`.
    Physical { phys: u64, cache: Cache },
}

/// Thread creation request, decoded from `clone`/`clone3`.
#[derive(Clone, Copy, Debug, Default)]
pub struct NewThread {
    pub entry_rsp: u64,
    pub tls: u64,
    /// Address the kernel clears and futex-wakes when the thread exits.
    pub clear_child_tid: u64,
    /// Address the kernel writes the new tid to (CLONE_PARENT_SETTID).
    pub parent_tid: u64,
}

/// Reentrancy contract: the kernel keeps one `Linux<C>` per process behind
/// a sleeping mutex and releases it while a thread blocks in `futex_wait`,
/// `sleep_ns` or `yield_now`, so another thread may run a syscall meanwhile.
/// The personality therefore keeps no per-thread state in `Linux` (that
/// lives in the core or in maps keyed by `tid()`), holds no `RefCell`
/// borrow across those calls, and after one returns touches only locals and
/// `self.core` (re-reading shared fields such as the fd table is fine,
/// caching them across the call is not).
pub trait ProcessCore {
    // Identity and time.
    fn pid(&self) -> u32;
    fn tid(&self) -> u32;
    /// Monotonic nanoseconds since boot.
    fn monotonic_ns(&self) -> u64;
    /// Wall-clock nanoseconds since the Unix epoch.
    fn realtime_ns(&self) -> u64;
    fn cpu_count(&self) -> u32;

    // User memory access. Must fault-check and return `EFAULT`.
    fn read_user(&self, addr: u64, buf: &mut [u8]) -> Result<(), Errno>;
    fn write_user(&mut self, addr: u64, buf: &[u8]) -> Result<(), Errno>;

    // Address space.
    /// Map `len` bytes at `addr` (exact if `fixed`, otherwise a hint).
    /// Returns the address used.
    fn map(&mut self, addr: u64, len: u64, prot: u32, backing: Backing, fixed: bool)
        -> Result<u64, Errno>;
    fn unmap(&mut self, addr: u64, len: u64) -> Result<(), Errno>;
    fn protect(&mut self, addr: u64, len: u64, prot: u32) -> Result<(), Errno>;
    /// Program break for `brk`.
    fn brk(&mut self, new_end: u64) -> u64;

    // Threads.
    fn set_fs_base(&mut self, base: u64);
    /// `set_tid_address`: the calling thread's clear-tid address, cleared
    /// and futex-woken by the core when the thread exits. Per thread.
    fn set_clear_child_tid(&mut self, _addr: u64) {}
    fn spawn_thread(&mut self, t: NewThread) -> Result<u32, Errno>;
    fn exit_thread(&mut self, code: i32) -> !;
    fn exit_group(&mut self, code: i32) -> !;
    fn yield_now(&mut self);
    fn sleep_ns(&mut self, ns: u64);

    // Futex on a user address (FUTEX_WAIT / FUTEX_WAKE, private or shared).
    fn futex_wait(&mut self, addr: u64, expected: u32, timeout_ns: Option<u64>) -> Result<(), Errno>;
    fn futex_wake(&mut self, addr: u64, count: u32) -> u32;

    // Signals: the personality keeps the handler table; the core delivers.
    fn send_signal(&mut self, tid: u32, sig: u32) -> Result<(), Errno>;
}
