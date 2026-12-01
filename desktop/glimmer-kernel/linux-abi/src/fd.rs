//! Per-process file-descriptor table plus the anonymous file kinds glibc
//! and libcuda create themselves: eventfd, pipes and timerfd.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::errno::*;
use crate::vfs::{File, Stat, mode};

pub type Handle = Rc<RefCell<Box<dyn File>>>;

#[derive(Clone)]
struct Slot {
    file: Handle,
    cloexec: bool,
}

pub const MAX_FDS: usize = 4096;

#[derive(Default)]
pub struct FdTable {
    slots: Vec<Option<Slot>>,
}

impl FdTable {
    pub fn new() -> Self {
        FdTable { slots: Vec::new() }
    }

    fn lowest_free(&self, from: usize) -> Result<usize, Errno> {
        (from..MAX_FDS).find(|&i| self.slots.get(i).is_none_or(|s| s.is_none())).ok_or(EMFILE)
    }

    fn put(&mut self, fd: usize, slot: Slot) {
        if self.slots.len() <= fd {
            self.slots.resize(fd + 1, None);
        }
        self.slots[fd] = Some(slot);
    }

    pub fn insert(&mut self, file: Box<dyn File>, cloexec: bool) -> Result<i32, Errno> {
        let fd = self.lowest_free(0)?;
        self.put(fd, Slot { file: Rc::new(RefCell::new(file)), cloexec });
        Ok(fd as i32)
    }

    pub fn get(&self, fd: i32) -> Result<Handle, Errno> {
        if fd < 0 {
            return Err(EBADF);
        }
        self.slots.get(fd as usize).and_then(|s| s.as_ref()).map(|s| s.file.clone()).ok_or(EBADF)
    }

    pub fn close(&mut self, fd: i32) -> Result<(), Errno> {
        let s = self.slots.get_mut(fd.max(-1) as usize).ok_or(EBADF)?;
        s.take().map(|_| ()).ok_or(EBADF)
    }

    /// `dup` / `fcntl(F_DUPFD[_CLOEXEC], min)`.
    pub fn dup_min(&mut self, fd: i32, min: i32, cloexec: bool) -> Result<i32, Errno> {
        let file = self.get(fd)?;
        let new = self.lowest_free(min.max(0) as usize)?;
        self.put(new, Slot { file, cloexec });
        Ok(new as i32)
    }

    /// `dup2` / `dup3`.
    pub fn dup_to(&mut self, fd: i32, to: i32, cloexec: bool) -> Result<i32, Errno> {
        let file = self.get(fd)?;
        if to < 0 || to as usize >= MAX_FDS {
            return Err(EBADF);
        }
        self.put(to as usize, Slot { file, cloexec });
        Ok(to)
    }

    pub fn set_cloexec(&mut self, fd: i32, on: bool) -> Result<(), Errno> {
        let s = self.slots.get_mut(fd.max(-1) as usize).and_then(|s| s.as_mut()).ok_or(EBADF)?;
        s.cloexec = on;
        Ok(())
    }

    pub fn cloexec(&self, fd: i32) -> Result<bool, Errno> {
        self.slots.get(fd.max(-1) as usize).and_then(|s| s.as_ref()).map(|s| s.cloexec).ok_or(EBADF)
    }

    /// Drop every close-on-exec descriptor (execve).
    pub fn exec(&mut self) {
        for s in &mut self.slots {
            if s.as_ref().is_some_and(|s| s.cloexec) {
                *s = None;
            }
        }
    }

    /// Every open descriptor with its file.
    pub fn iter(&self) -> impl Iterator<Item = (i32, &Handle)> {
        self.slots.iter().enumerate().filter_map(|(i, s)| s.as_ref().map(|s| (i as i32, &s.file)))
    }

    pub fn open_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }
}

/// eventfd: a 64-bit counter. libcuda uses it to wake its worker threads.
pub struct EventFd {
    count: u64,
    semaphore: bool,
}

pub const EFD_SEMAPHORE: u32 = 1;

impl EventFd {
    pub fn new(init: u32, flags: u32) -> Self {
        EventFd { count: init as u64, semaphore: flags & EFD_SEMAPHORE != 0 }
    }
}

impl File for EventFd {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Errno> {
        if buf.len() < 8 {
            return Err(EINVAL);
        }
        if self.count == 0 {
            return Err(EAGAIN); // the syscall layer blocks unless O_NONBLOCK
        }
        let v = if self.semaphore { 1 } else { self.count };
        self.count -= v;
        buf[..8].copy_from_slice(&v.to_le_bytes());
        Ok(8)
    }
    fn write(&mut self, buf: &[u8]) -> Result<usize, Errno> {
        let v = u64::from_le_bytes(buf.get(..8).ok_or(EINVAL)?.try_into().unwrap());
        if v == u64::MAX {
            return Err(EINVAL);
        }
        if self.count.checked_add(v).is_none_or(|c| c == u64::MAX) {
            return Err(EAGAIN);
        }
        self.count += v;
        Ok(8)
    }
    fn stat(&self) -> Stat {
        Stat { mode: 0o600, ..Stat::default() }
    }
    fn poll(&self) -> (bool, bool) {
        (self.count > 0, self.count < u64::MAX - 1)
    }
}

/// One direction of a pipe; both ends share the buffer.
pub struct PipeEnd {
    buf: Rc<RefCell<VecDeque<u8>>>,
    write_end: bool,
}

pub const PIPE_CAPACITY: usize = 65536;

pub fn pipe() -> (PipeEnd, PipeEnd) {
    let buf = Rc::new(RefCell::new(VecDeque::new()));
    (PipeEnd { buf: buf.clone(), write_end: false }, PipeEnd { buf, write_end: true })
}

impl File for PipeEnd {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, Errno> {
        if self.write_end {
            return Err(EBADF);
        }
        let mut b = self.buf.borrow_mut();
        if b.is_empty() {
            // Writer gone → EOF; otherwise would block.
            return if Rc::strong_count(&self.buf) == 1 { Ok(0) } else { Err(EAGAIN) };
        }
        let n = out.len().min(b.len());
        for (i, c) in b.drain(..n).enumerate() {
            out[i] = c;
        }
        Ok(n)
    }
    fn write(&mut self, data: &[u8]) -> Result<usize, Errno> {
        if !self.write_end {
            return Err(EBADF);
        }
        if Rc::strong_count(&self.buf) == 1 {
            return Err(EPIPE);
        }
        let mut b = self.buf.borrow_mut();
        let n = data.len().min(PIPE_CAPACITY - b.len());
        if n == 0 {
            return Err(EAGAIN);
        }
        b.extend(&data[..n]);
        Ok(n)
    }
    fn stat(&self) -> Stat {
        Stat { mode: mode::S_IFIFO | 0o600, ..Stat::default() }
    }
    fn poll(&self) -> (bool, bool) {
        let b = self.buf.borrow();
        (!self.write_end && !b.is_empty(), self.write_end && b.len() < PIPE_CAPACITY)
    }
}

/// timerfd on CLOCK_MONOTONIC. Expiry counting is driven by `now_ns`,
/// which the syscall layer passes from the process core before each use.
pub struct TimerFd {
    next_ns: Option<u64>,
    interval_ns: u64,
    now_ns: u64,
}

impl TimerFd {
    pub fn new() -> Self {
        TimerFd { next_ns: None, interval_ns: 0, now_ns: 0 }
    }
    pub fn set(&mut self, now_ns: u64, first_ns: u64, interval_ns: u64, absolute: bool) {
        self.now_ns = now_ns;
        self.interval_ns = interval_ns;
        self.next_ns = if first_ns == 0 { None } else if absolute { Some(first_ns) } else { Some(now_ns + first_ns) };
    }
    pub fn tick(&mut self, now_ns: u64) {
        self.now_ns = now_ns;
    }
    fn expirations(&mut self) -> u64 {
        let Some(next) = self.next_ns else { return 0 };
        if self.now_ns < next {
            return 0;
        }
        if self.interval_ns == 0 {
            self.next_ns = None;
            return 1;
        }
        let n = 1 + (self.now_ns - next) / self.interval_ns;
        self.next_ns = Some(next + n * self.interval_ns);
        n
    }
}

impl Default for TimerFd {
    fn default() -> Self {
        Self::new()
    }
}

impl File for TimerFd {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Errno> {
        if buf.len() < 8 {
            return Err(EINVAL);
        }
        match self.expirations() {
            0 => Err(EAGAIN),
            n => {
                buf[..8].copy_from_slice(&n.to_le_bytes());
                Ok(8)
            }
        }
    }
    fn stat(&self) -> Stat {
        Stat { mode: 0o600, ..Stat::default() }
    }
    fn poll(&self) -> (bool, bool) {
        (self.next_ns.is_some_and(|n| self.now_ns >= n), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::MemFile;

    fn mem() -> Box<dyn File> {
        Box::new(MemFile::new(b"x".to_vec()))
    }

    #[test]
    fn lowest_fd_dup_and_cloexec() {
        let mut t = FdTable::new();
        assert_eq!(t.insert(mem(), false).unwrap(), 0);
        assert_eq!(t.insert(mem(), true).unwrap(), 1);
        assert_eq!(t.insert(mem(), false).unwrap(), 2);
        t.close(1).unwrap();
        assert_eq!(t.insert(mem(), false).unwrap(), 1);
        assert_eq!(t.dup_min(0, 10, true).unwrap(), 10);
        assert_eq!(t.dup_to(0, 7, false).unwrap(), 7);
        assert!(Rc::ptr_eq(&t.get(0).unwrap(), &t.get(7).unwrap()));
        assert_eq!(t.close(5).unwrap_err(), EBADF);
        assert_eq!(t.get(-1).err(), Some(EBADF));
        t.exec();
        assert!(t.get(10).is_err(), "fd 10 should be closed on exec");
        assert!(t.get(7).is_ok());
    }

    #[test]
    fn eventfd_counter_and_semaphore() {
        let mut e = EventFd::new(0, 0);
        let mut b = [0u8; 8];
        assert_eq!(e.read(&mut b).unwrap_err(), EAGAIN);
        e.write(&3u64.to_le_bytes()).unwrap();
        e.write(&4u64.to_le_bytes()).unwrap();
        e.read(&mut b).unwrap();
        assert_eq!(u64::from_le_bytes(b), 7);
        let mut s = EventFd::new(2, EFD_SEMAPHORE);
        s.read(&mut b).unwrap();
        assert_eq!(u64::from_le_bytes(b), 1);
        assert!(s.poll().0);
        s.read(&mut b).unwrap();
        assert!(!s.poll().0);
        assert_eq!(e.write(&u64::MAX.to_le_bytes()).unwrap_err(), EINVAL);
    }

    #[test]
    fn pipe_roundtrip_eof_and_epipe() {
        let (mut r, mut w) = pipe();
        assert_eq!(r.read(&mut [0; 4]).unwrap_err(), EAGAIN);
        assert_eq!(w.write(b"abc").unwrap(), 3);
        let mut b = [0u8; 8];
        assert_eq!(r.read(&mut b).unwrap(), 3);
        assert_eq!(&b[..3], b"abc");
        drop(w);
        assert_eq!(r.read(&mut b).unwrap(), 0);
        let (r2, mut w2) = pipe();
        drop(r2);
        assert_eq!(w2.write(b"x").unwrap_err(), EPIPE);
    }

    #[test]
    fn timerfd_periodic() {
        let mut t = TimerFd::new();
        t.set(1_000, 500, 100, false); // first at 1500, then every 100
        let mut b = [0u8; 8];
        t.tick(1_400);
        assert_eq!(t.read(&mut b).unwrap_err(), EAGAIN);
        t.tick(1_750);
        t.read(&mut b).unwrap();
        assert_eq!(u64::from_le_bytes(b), 3); // 1500, 1600, 1700
        t.tick(1_799);
        assert_eq!(t.read(&mut b).unwrap_err(), EAGAIN);
        t.tick(1_800);
        t.read(&mut b).unwrap();
        assert_eq!(u64::from_le_bytes(b), 1);
    }
}
