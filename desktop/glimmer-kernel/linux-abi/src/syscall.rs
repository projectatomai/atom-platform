//! The Linux system-call dispatcher. The kernel's SYSCALL entry calls
//! [`Linux::syscall`] with rax and the six argument registers; the result
//! goes back in rax (negative errno on failure).

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::core_api::{Backing, NewThread, ProcessCore, prot};
use crate::errno::*;
use crate::fd::{EventFd, FdTable, TimerFd, pipe};
use crate::nvdev::{NvFile, NvRm, Uvm, UvmFile};
use crate::sysno as nr;
use crate::vfs::{self, File, MemFile, MmapSource, Node, Stat, SystemInfo};

/// Real files (the boot image's glibc, ld-linux, libcuda, cubins...).
pub trait Fs {
    fn open(&mut self, path: &str) -> Result<Box<dyn File>, Errno>;
    fn exists(&self, path: &str) -> bool;
}

const O_CREAT: u64 = 0o100;
const O_NONBLOCK: u64 = 0o4000;
const O_CLOEXEC: u64 = 0o2000000;
const AT_FDCWD: i64 = -100;
const AT_EMPTY_PATH: u64 = 0x1000;

const MAP_SHARED: u64 = 1;
const MAP_PRIVATE: u64 = 2;
const MAP_FIXED: u64 = 0x10;
const MAP_ANONYMOUS: u64 = 0x20;
const MAP_FIXED_NOREPLACE: u64 = 0x100000;

const CLONE_VM: u64 = 0x100;
const CLONE_THREAD: u64 = 0x10000;
const CLONE_SETTLS: u64 = 0x80000;
const CLONE_PARENT_SETTID: u64 = 0x100000;
const CLONE_CHILD_CLEARTID: u64 = 0x200000;

const FUTEX_WAIT: u64 = 0;
const FUTEX_WAKE: u64 = 1;
const FUTEX_WAIT_BITSET: u64 = 9;
const FUTEX_WAKE_BITSET: u64 = 10;
const FUTEX_CMD_MASK: u64 = !(128 | 256); // PRIVATE, CLOCK_REALTIME

const ARCH_SET_FS: u64 = 0x1002;

pub struct Linux<C: ProcessCore> {
    pub core: C,
    pub fds: FdTable,
    pub fs: Box<dyn Fs>,
    pub rm: Option<Rc<RefCell<dyn NvRm>>>,
    pub uvm: Option<Rc<RefCell<dyn Uvm>>>,
    pub sys: SystemInfo,
    pub exe_path: String,
    pub cwd: String,
    /// 64 slots of 32-byte `struct kernel_sigaction`.
    sigactions: Vec<[u8; 32]>,
    /// Per-thread signal masks, keyed by tid.
    sigmask: alloc::collections::BTreeMap<u32, u64>,
    nonblock: Vec<i32>,
    /// Device mappings (start → length, plan holder) kept until munmap.
    device_maps: alloc::collections::BTreeMap<u64, (u64, Option<Box<dyn core::any::Any>>)>,
    timerfds: Vec<i32>,
}

fn path_ok(p: &str) -> Result<(), Errno> {
    if p.len() > 4095 { Err(ENAMETOOLONG) } else { Ok(()) }
}

/// `struct stat` for x86-64 (144 bytes).
pub fn encode_stat(s: &Stat) -> [u8; 144] {
    let mut b = [0u8; 144];
    b[8..16].copy_from_slice(&s.ino.max(1).to_le_bytes()); // st_ino
    b[16..24].copy_from_slice(&1u64.to_le_bytes()); // st_nlink
    b[24..28].copy_from_slice(&s.mode.to_le_bytes()); // st_mode
    b[40..48].copy_from_slice(&s.rdev.to_le_bytes()); // st_rdev
    b[48..56].copy_from_slice(&s.size.to_le_bytes()); // st_size
    b[56..64].copy_from_slice(&4096u64.to_le_bytes()); // st_blksize
    b[64..72].copy_from_slice(&s.size.div_ceil(512).to_le_bytes()); // st_blocks
    b
}

impl<C: ProcessCore> Linux<C> {
    pub fn new(core: C, fs: Box<dyn Fs>, sys: SystemInfo, exe_path: &str) -> Self {
        Linux {
            core,
            fds: FdTable::new(),
            fs,
            rm: None,
            uvm: None,
            sys,
            exe_path: String::from(exe_path),
            cwd: String::from("/"),
            sigactions: alloc::vec![[0u8; 32]; 65],
            sigmask: alloc::collections::BTreeMap::new(),
            nonblock: Vec::new(),
            device_maps: alloc::collections::BTreeMap::new(),
            timerfds: Vec::new(),
        }
    }

    fn read_cstr(&self, addr: u64) -> Result<String, Errno> {
        if addr == 0 {
            return Err(EFAULT);
        }
        let mut out = Vec::new();
        let mut chunk = [0u8; 64];
        loop {
            self.core.read_user(addr + out.len() as u64, &mut chunk)?;
            if let Some(z) = chunk.iter().position(|&c| c == 0) {
                out.extend_from_slice(&chunk[..z]);
                break;
            }
            out.extend_from_slice(&chunk);
            if out.len() > 4096 {
                return Err(ENAMETOOLONG);
            }
        }
        String::from_utf8(out).map_err(|_| EINVAL)
    }

    fn resolve(&self, dirfd: i64, p: &str) -> Result<String, Errno> {
        path_ok(p)?;
        if p.starts_with('/') {
            return Ok(String::from(p));
        }
        if dirfd != AT_FDCWD {
            return Err(ENOTSUP);
        }
        let mut s = self.cwd.clone();
        if !s.ends_with('/') {
            s.push('/');
        }
        s.push_str(p);
        Ok(s)
    }

    fn open_path(&mut self, path: &str) -> Result<Box<dyn File>, Errno> {
        if path == "/proc/self/exe" || path == alloc::format!("/proc/{}/exe", self.core.pid()) {
            let p = self.exe_path.clone();
            return self.fs.open(&p);
        }
        match vfs::synthetic(path, &self.sys, self.core.pid()) {
            Some(Node::File(f)) => Ok(f),
            Some(Node::Dir(names)) => Ok(Box::new(MemFile::new(names.join("\n").into_bytes()))),
            Some(Node::CharDev(vfs::NVIDIA_MAJOR, minor)) => {
                let rm = self.rm.clone().ok_or(ENODEV)?;
                let minor = if minor == vfs::NVIDIACTL_MINOR { None } else { Some(minor) };
                Ok(Box::new(NvFile::open(rm, minor)?))
            }
            Some(Node::CharDev(vfs::NVIDIA_UVM_MAJOR, 0)) => {
                let uvm = self.uvm.clone().ok_or(ENODEV)?;
                Ok(Box::new(UvmFile::open(uvm)?))
            }
            Some(Node::CharDev(1, 3)) => Ok(Box::new(MemFile::new(Vec::new()))),
            Some(Node::CharDev(..)) => Err(ENODEV),
            None => self.fs.open(path),
        }
    }

    fn exists(&self, path: &str) -> bool {
        vfs::synthetic(path, &self.sys, self.core.pid()).is_some() || self.fs.exists(path)
    }

    fn sys_open(&mut self, dirfd: i64, path: u64, flags: u64) -> Result<i64, Errno> {
        let p = self.read_cstr(path)?;
        let p = self.resolve(dirfd, &p)?;
        if flags & O_CREAT != 0 && !self.exists(&p) {
            return Err(EACCES); // the boot image is read-only for now
        }
        let f = self.open_path(&p)?;
        let fd = self.fds.insert(f, flags & O_CLOEXEC != 0)?;
        if flags & O_NONBLOCK != 0 {
            self.nonblock.push(fd);
        }
        Ok(fd as i64)
    }

    /// Run `op` on a file, blocking (yielding) on EAGAIN unless O_NONBLOCK.
    fn io<T>(&mut self, fd: i32, mut op: impl FnMut(&mut dyn File) -> Result<T, Errno>) -> Result<T, Errno> {
        let h = self.fds.get(fd)?;
        let nonblock = self.nonblock.contains(&fd);
        loop {
            let r = op(&mut **h.borrow_mut());
            match r {
                Err(EAGAIN) if !nonblock => self.core.yield_now(),
                other => return other,
            }
        }
    }

    fn sys_mmap(&mut self, addr: u64, len: u64, pr: u64, flags: u64, fd: i64, off: u64) -> Result<i64, Errno> {
        if len == 0 || off % 4096 != 0 {
            return Err(EINVAL);
        }
        let len = len.div_ceil(4096) * 4096;
        let fixed = flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0;
        let pr = pr as u32;
        if flags & MAP_ANONYMOUS != 0 {
            return Ok(self.core.map(addr, len, pr, Backing::Anonymous, fixed)? as i64);
        }
        if flags & (MAP_SHARED | MAP_PRIVATE) == 0 {
            return Err(EINVAL);
        }
        let h = self.fds.get(fd as i32)?;
        let src = h.borrow_mut().mmap(off, len);
        match src {
            Ok(MmapSource::Device(m)) => {
                let total: u64 = m.ranges.iter().map(|r| r.1).sum();
                if total < len || m.ranges.is_empty() {
                    return Err(ENXIO);
                }
                let pr = if m.writable { pr } else { pr & !prot::WRITE };
                let at = if m.ranges.len() == 1 {
                    let (phys, _) = m.ranges[0];
                    self.core.map(addr, len, pr, Backing::Physical { phys, cache: m.cache }, fixed)?
                } else {
                    // Reserve the span, then lay each physical range over it.
                    let at = self.core.map(addr, len, 0, Backing::Anonymous, fixed)?;
                    let mut off = 0;
                    for &(phys, rlen) in &m.ranges {
                        if off >= len {
                            break;
                        }
                        let n = rlen.min(len - off);
                        self.core.map(at + off, n, pr, Backing::Physical { phys, cache: m.cache }, true)?;
                        off += n;
                    }
                    at
                };
                self.device_maps.insert(at, (len, m.hold));
                Ok(at as i64)
            }
            Ok(MmapSource::FileCopy) | Err(ENODEV) => {
                // Regular file: map anonymous writable, copy contents, then protect.
                let data: Vec<u8> = {
                    let f = h.borrow();
                    let c = f.contents().ok_or(ENODEV)?;
                    let s = (off as usize).min(c.len());
                    let e = (s + len as usize).min(c.len());
                    c[s..e].to_vec()
                };
                let at = self.core.map(addr, len, prot::READ | prot::WRITE, Backing::Anonymous, fixed)?;
                self.core.write_user(at, &data)?;
                self.core.protect(at, len, pr)?;
                Ok(at as i64)
            }
            Err(e) => Err(e),
        }
    }

    fn sys_clone(&mut self, flags: u64, stack: u64, ptid: u64, ctid: u64, tls: u64) -> Result<i64, Errno> {
        let need = CLONE_VM | CLONE_THREAD;
        if flags & need != need {
            return Err(ENOSYS); // fork/posix_spawn: not yet (libcuda only uses it for nvidia-modprobe)
        }
        let t = NewThread {
            entry_rsp: stack,
            tls: if flags & CLONE_SETTLS != 0 { tls } else { 0 },
            clear_child_tid: if flags & CLONE_CHILD_CLEARTID != 0 { ctid } else { 0 },
            parent_tid: if flags & CLONE_PARENT_SETTID != 0 { ptid } else { 0 },
        };
        let tid = self.core.spawn_thread(t)?;
        if t.parent_tid != 0 {
            self.core.write_user(t.parent_tid, &tid.to_le_bytes())?;
        }
        Ok(tid as i64)
    }

    fn sys_futex(&mut self, uaddr: u64, op: u64, val: u64, timeout: u64) -> Result<i64, Errno> {
        match op & FUTEX_CMD_MASK {
            FUTEX_WAIT | FUTEX_WAIT_BITSET => {
                let t = if timeout == 0 {
                    None
                } else {
                    let mut ts = [0u8; 16];
                    self.core.read_user(timeout, &mut ts)?;
                    let s = u64::from_le_bytes(ts[0..8].try_into().unwrap());
                    let ns = u64::from_le_bytes(ts[8..16].try_into().unwrap());
                    let mut total = s.saturating_mul(1_000_000_000).saturating_add(ns);
                    if op & FUTEX_CMD_MASK == FUTEX_WAIT_BITSET {
                        // Absolute deadline on CLOCK_MONOTONIC.
                        total = total.saturating_sub(self.core.monotonic_ns());
                    }
                    Some(total)
                };
                self.core.futex_wait(uaddr, val as u32, t)?;
                Ok(0)
            }
            FUTEX_WAKE | FUTEX_WAKE_BITSET => Ok(self.core.futex_wake(uaddr, val as u32) as i64),
            _ => Err(ENOSYS),
        }
    }

    fn write_timespec(&mut self, addr: u64, ns: u64) -> Result<(), Errno> {
        let mut b = [0u8; 16];
        b[0..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
        b[8..16].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
        self.core.write_user(addr, &b)
    }

    fn read_timespec(&self, addr: u64) -> Result<u64, Errno> {
        let mut b = [0u8; 16];
        self.core.read_user(addr, &mut b)?;
        let s = u64::from_le_bytes(b[0..8].try_into().unwrap());
        let ns = u64::from_le_bytes(b[8..16].try_into().unwrap());
        Ok(s.saturating_mul(1_000_000_000).saturating_add(ns))
    }

    fn sys_uname(&mut self, addr: u64) -> Result<i64, Errno> {
        let mut b = [0u8; 65 * 6];
        let fields: [&[u8]; 6] = [b"Linux", b"glimmer", b"6.8.0-glimmer", b"#1 SMP Glimmer", b"x86_64", b"(none)"];
        for (i, f) in fields.iter().enumerate() {
            b[i * 65..i * 65 + f.len()].copy_from_slice(f);
        }
        self.core.write_user(addr, &b)?;
        Ok(0)
    }

    /// Entry point from the SYSCALL handler.
    pub fn syscall(&mut self, n: u64, a: [u64; 6]) -> i64 {
        match self.dispatch(n, a) {
            Ok(v) => v,
            Err(e) => -e,
        }
    }

    fn dispatch(&mut self, n: u64, a: [u64; 6]) -> Result<i64, Errno> {
        let fd = a[0] as i32;
        match n {
            nr::READ => {
                let mut buf = alloc::vec![0u8; a[2].min(1 << 20) as usize];
                let k = self.io(fd, |f| f.read(&mut buf))?;
                self.core.write_user(a[1], &buf[..k])?;
                Ok(k as i64)
            }
            nr::PREAD64 => {
                let mut buf = alloc::vec![0u8; a[2].min(1 << 20) as usize];
                let k = self.io(fd, |f| f.pread(&mut buf, a[3]))?;
                self.core.write_user(a[1], &buf[..k])?;
                Ok(k as i64)
            }
            nr::WRITE => {
                let mut buf = alloc::vec![0u8; a[2].min(1 << 20) as usize];
                self.core.read_user(a[1], &mut buf)?;
                Ok(self.io(fd, |f| f.write(&buf))? as i64)
            }
            nr::WRITEV | nr::READV => {
                let mut total = 0i64;
                for i in 0..a[2].min(1024) {
                    let mut iov = [0u8; 16];
                    self.core.read_user(a[1] + i * 16, &mut iov)?;
                    let base = u64::from_le_bytes(iov[0..8].try_into().unwrap());
                    let len = u64::from_le_bytes(iov[8..16].try_into().unwrap());
                    let sub = if n == nr::WRITEV { nr::WRITE } else { nr::READ };
                    let k = self.dispatch(sub, [a[0], base, len, 0, 0, 0])?;
                    total += k;
                    if (k as u64) < len {
                        break;
                    }
                }
                Ok(total)
            }
            nr::OPEN => self.sys_open(AT_FDCWD, a[0], a[1]),
            nr::OPENAT => self.sys_open(a[0] as i64, a[1], a[2]),
            nr::CLOSE => {
                self.nonblock.retain(|&x| x != fd);
                self.timerfds.retain(|&x| x != fd);
                self.fds.close(fd).map(|_| 0)
            }
            nr::FSTAT => {
                let st = self.fds.get(fd)?.borrow().stat();
                self.core.write_user(a[1], &encode_stat(&st))?;
                Ok(0)
            }
            nr::STAT | nr::LSTAT | nr::NEWFSTATAT => {
                let (dirfd, path, out, flags) = if n == nr::NEWFSTATAT {
                    (a[0] as i64, a[1], a[2], a[3])
                } else {
                    (AT_FDCWD, a[0], a[1], 0)
                };
                let p = self.read_cstr(path)?;
                let st = if p.is_empty() && flags & AT_EMPTY_PATH != 0 {
                    self.fds.get(dirfd as i32)?.borrow().stat()
                } else {
                    let p = self.resolve(dirfd, &p)?;
                    self.open_path(&p)?.stat()
                };
                self.core.write_user(out, &encode_stat(&st))?;
                Ok(0)
            }
            nr::STATX => Err(ENOSYS), // glibc falls back to newfstatat
            nr::LSEEK => Ok(self.fds.get(fd)?.borrow_mut().seek(a[1] as i64, a[2] as u32)? as i64),
            nr::ACCESS | nr::FACCESSAT | nr::FACCESSAT2 => {
                let (dirfd, path) = if n == nr::ACCESS { (AT_FDCWD, a[0]) } else { (a[0] as i64, a[1]) };
                let p = self.read_cstr(path)?;
                let p = self.resolve(dirfd, &p)?;
                if self.exists(&p) { Ok(0) } else { Err(ENOENT) }
            }
            nr::READLINK | nr::READLINKAT => {
                let (path, buf, len) = if n == nr::READLINK { (a[0], a[1], a[2]) } else { (a[1], a[2], a[3]) };
                let p = self.read_cstr(path)?;
                if p == "/proc/self/exe" {
                    let e = self.exe_path.clone();
                    let k = e.len().min(len as usize);
                    self.core.write_user(buf, &e.as_bytes()[..k])?;
                    Ok(k as i64)
                } else {
                    Err(EINVAL)
                }
            }
            nr::GETCWD => {
                let mut c = self.cwd.clone().into_bytes();
                c.push(0);
                if c.len() as u64 > a[1] {
                    return Err(ERANGE);
                }
                self.core.write_user(a[0], &c)?;
                Ok(c.len() as i64)
            }
            nr::IOCTL => {
                let h = self.fds.get(fd)?;
                if h.borrow().nv_handle().is_some() {
                    let nv: Vec<(i32, u64)> = self
                        .fds
                        .iter()
                        .filter(|(i, _)| *i != fd)
                        .filter_map(|(i, f)| f.try_borrow().ok().and_then(|f| f.nv_handle()).map(|n| (i, n)))
                        .chain(h.borrow().nv_handle().map(|n| (fd, n)))
                        .collect();
                    h.borrow_mut().set_nv_fds(&nv);
                }
                let r = h.borrow_mut().ioctl(a[1] as u32, a[2], &mut self.core);
                r
            }
            nr::FCNTL => match a[1] {
                0 | 1030 => self.fds.dup_min(fd, a[2] as i32, a[1] == 1030).map(|x| x as i64), // F_DUPFD(_CLOEXEC)
                1 => Ok(self.fds.cloexec(fd)? as i64),                                      // F_GETFD
                2 => self.fds.set_cloexec(fd, a[2] & 1 != 0).map(|_| 0),                     // F_SETFD
                3 => {
                    self.fds.get(fd)?;
                    Ok(if self.nonblock.contains(&fd) { O_NONBLOCK as i64 | 2 } else { 2 }) // O_RDWR
                }
                4 => {
                    self.fds.get(fd)?;
                    self.nonblock.retain(|&x| x != fd);
                    if a[2] & O_NONBLOCK != 0 {
                        self.nonblock.push(fd);
                    }
                    Ok(0)
                }
                _ => Err(EINVAL),
            },
            nr::DUP => self.fds.dup_min(fd, 0, false).map(|x| x as i64),
            nr::DUP2 => self.fds.dup_to(fd, a[1] as i32, false).map(|x| x as i64),
            nr::DUP3 => self.fds.dup_to(fd, a[1] as i32, a[2] & O_CLOEXEC != 0).map(|x| x as i64),
            nr::PIPE | nr::PIPE2 => {
                let (r, w) = pipe();
                let cx = n == nr::PIPE2 && a[1] & O_CLOEXEC != 0;
                let rfd = self.fds.insert(Box::new(r), cx)?;
                let wfd = self.fds.insert(Box::new(w), cx)?;
                let mut b = [0u8; 8];
                b[0..4].copy_from_slice(&rfd.to_le_bytes());
                b[4..8].copy_from_slice(&wfd.to_le_bytes());
                self.core.write_user(a[0], &b)?;
                Ok(0)
            }
            nr::EVENTFD | nr::EVENTFD2 => {
                let flags = if n == nr::EVENTFD2 { a[1] as u32 } else { 0 };
                let fd = self.fds.insert(Box::new(EventFd::new(a[0] as u32, flags)), flags as u64 & O_CLOEXEC != 0)?;
                if flags as u64 & O_NONBLOCK != 0 {
                    self.nonblock.push(fd);
                }
                Ok(fd as i64)
            }
            nr::TIMERFD_CREATE => {
                let fd = self.fds.insert(Box::new(TimerFd::new()), a[1] & O_CLOEXEC != 0)?;
                self.timerfds.push(fd);
                if a[1] & O_NONBLOCK != 0 {
                    self.nonblock.push(fd);
                }
                Ok(fd as i64)
            }
            nr::TIMERFD_SETTIME => Err(ENOSYS), // wired once File gains downcast; libcuda's use is optional
            nr::MMAP => self.sys_mmap(a[0], a[1], a[2], a[3], a[4] as i64, a[5]),
            nr::MUNMAP => {
                self.core.unmap(a[0], a[1])?;
                // Release device plans whose mapping starts inside the range.
                let gone: Vec<u64> = self.device_maps.range(a[0]..a[0].saturating_add(a[1])).map(|(&k, _)| k).collect();
                for k in gone {
                    self.device_maps.remove(&k);
                }
                Ok(0)
            }
            nr::MPROTECT => self.core.protect(a[0], a[1], a[2] as u32).map(|_| 0),
            nr::MREMAP => Err(ENOMEM), // glibc realloc falls back to malloc+copy
            nr::MADVISE | nr::MLOCK | nr::MUNLOCK | nr::MSYNC | nr::MEMBARRIER => Ok(0),
            nr::BRK => Ok(self.core.brk(a[0]) as i64),
            nr::ARCH_PRCTL => match a[0] {
                ARCH_SET_FS => {
                    self.core.set_fs_base(a[1]);
                    Ok(0)
                }
                _ => Err(EINVAL),
            },
            nr::SET_TID_ADDRESS => {
                self.core.set_clear_child_tid(a[0]);
                Ok(self.core.tid() as i64)
            }
            nr::SET_ROBUST_LIST => Ok(0),
            nr::RSEQ => Err(ENOSYS),
            nr::CLONE => self.sys_clone(a[0], a[1], a[2], a[3], a[4]),
            nr::CLONE3 => Err(ENOSYS), // glibc falls back to clone
            nr::FORK | nr::VFORK | nr::EXECVE | nr::WAIT4 => Err(ENOSYS),
            nr::FUTEX => self.sys_futex(a[0], a[1], a[2], a[3]),
            nr::EXIT => {
                let tid = self.core.tid();
                self.sigmask.remove(&tid);
                self.core.exit_thread(a[0] as i32) // the core clears and wakes clear_child_tid
            }
            nr::EXIT_GROUP => self.core.exit_group(a[0] as i32),
            nr::GETPID => Ok(self.core.pid() as i64),
            nr::GETPPID => Ok(1),
            nr::GETTID => Ok(self.core.tid() as i64),
            nr::GETUID | nr::GETEUID | nr::GETGID | nr::GETEGID => Ok(0),
            nr::UNAME => self.sys_uname(a[0]),
            nr::CLOCK_GETTIME => {
                let ns = match a[0] {
                    0 => self.core.realtime_ns(),           // CLOCK_REALTIME
                    1 | 4 | 7 => self.core.monotonic_ns(),  // MONOTONIC, RAW, BOOTTIME
                    2 | 3 => self.core.monotonic_ns(),      // CPU time: approximated
                    _ => return Err(EINVAL),
                };
                self.write_timespec(a[1], ns)?;
                Ok(0)
            }
            nr::CLOCK_GETRES => {
                if a[1] != 0 {
                    self.write_timespec(a[1], 1)?;
                }
                Ok(0)
            }
            nr::GETTIMEOFDAY => {
                if a[0] != 0 {
                    let ns = self.core.realtime_ns();
                    let mut b = [0u8; 16];
                    b[0..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
                    b[8..16].copy_from_slice(&((ns % 1_000_000_000) / 1000).to_le_bytes());
                    self.core.write_user(a[0], &b)?;
                }
                Ok(0)
            }
            nr::TIME => {
                let s = self.core.realtime_ns() / 1_000_000_000;
                if a[0] != 0 {
                    self.core.write_user(a[0], &s.to_le_bytes())?;
                }
                Ok(s as i64)
            }
            nr::NANOSLEEP => {
                let ns = self.read_timespec(a[0])?;
                self.core.sleep_ns(ns);
                Ok(0)
            }
            nr::CLOCK_NANOSLEEP => {
                let mut ns = self.read_timespec(a[2])?;
                if a[1] & 1 != 0 {
                    // TIMER_ABSTIME
                    let now = if a[0] == 0 { self.core.realtime_ns() } else { self.core.monotonic_ns() };
                    ns = ns.saturating_sub(now);
                }
                self.core.sleep_ns(ns);
                Ok(0)
            }
            nr::SCHED_YIELD => {
                self.core.yield_now();
                Ok(0)
            }
            nr::SCHED_GET_PRIORITY_MAX | nr::SCHED_GET_PRIORITY_MIN => Ok(0),
            nr::SCHED_GETAFFINITY => {
                let cpus = self.core.cpu_count().clamp(1, 1024) as usize;
                let len = (a[1] as usize).min(128);
                let need = cpus.div_ceil(64) * 8;
                if len < need {
                    return Err(EINVAL);
                }
                let mut mask = alloc::vec![0u8; need];
                for c in 0..cpus {
                    mask[c / 8] |= 1 << (c % 8);
                }
                self.core.write_user(a[2], &mask)?;
                Ok(need as i64)
            }
            nr::SCHED_SETAFFINITY => Ok(0),
            nr::GETCPU => {
                if a[0] != 0 {
                    self.core.write_user(a[0], &0u32.to_le_bytes())?;
                }
                if a[1] != 0 {
                    self.core.write_user(a[1], &0u32.to_le_bytes())?;
                }
                Ok(0)
            }
            nr::RT_SIGACTION => {
                let sig = a[0] as usize;
                if sig == 0 || sig > 64 || sig == 9 || sig == 19 {
                    return Err(EINVAL);
                }
                if a[2] != 0 {
                    let old = self.sigactions[sig];
                    self.core.write_user(a[2], &old)?;
                }
                if a[1] != 0 {
                    let mut new = [0u8; 32];
                    self.core.read_user(a[1], &mut new)?;
                    self.sigactions[sig] = new;
                }
                Ok(0)
            }
            nr::RT_SIGPROCMASK => {
                let tid = self.core.tid();
                let cur = self.sigmask.get(&tid).copied().unwrap_or(0);
                if a[2] != 0 {
                    self.core.write_user(a[2], &cur.to_le_bytes())?;
                }
                if a[1] != 0 {
                    let mut b = [0u8; 8];
                    self.core.read_user(a[1], &mut b)?;
                    let set = u64::from_le_bytes(b);
                    let new = match a[0] {
                        0 => cur | set,
                        1 => cur & !set,
                        2 => set,
                        _ => return Err(EINVAL),
                    };
                    self.sigmask.insert(tid, new);
                }
                Ok(0)
            }
            nr::TGKILL => self.core.send_signal(a[1] as u32, a[2] as u32).map(|_| 0),
            nr::KILL => self.core.send_signal(self.core.pid(), a[1] as u32).map(|_| 0),
            nr::GETRANDOM => {
                // Entropy must come from the core's RNG (RDRAND/TPM). Until
                // then, a time-seeded xorshift so glibc's malloc and libcuda start.
                let mut x = self.core.monotonic_ns() | 1;
                let mut buf = alloc::vec![0u8; a[1].min(256) as usize];
                for b in buf.iter_mut() {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    *b = x as u8;
                }
                self.core.write_user(a[0], &buf)?;
                Ok(buf.len() as i64)
            }
            nr::PRLIMIT64 | nr::GETRLIMIT => {
                let out = if n == nr::GETRLIMIT { a[1] } else { a[3] };
                if out != 0 {
                    let (cur, max) = match a[if n == nr::GETRLIMIT { 0 } else { 1 }] {
                        3 => (8u64 << 20, u64::MAX), // RLIMIT_STACK
                        7 => (4096, 4096),           // RLIMIT_NOFILE
                        _ => (u64::MAX, u64::MAX),
                    };
                    let mut b = [0u8; 16];
                    b[0..8].copy_from_slice(&cur.to_le_bytes());
                    b[8..16].copy_from_slice(&max.to_le_bytes());
                    self.core.write_user(out, &b)?;
                }
                Ok(0)
            }
            nr::SETRLIMIT => Ok(0),
            nr::SYSINFO => {
                let mut b = [0u8; 112];
                b[0..8].copy_from_slice(&(self.core.monotonic_ns() / 1_000_000_000).to_le_bytes());
                b[32..40].copy_from_slice(&(self.sys.mem_total_kb * 1024).to_le_bytes()); // totalram
                b[40..48].copy_from_slice(&(self.sys.mem_total_kb * 512).to_le_bytes()); // freeram
                b[80..82].copy_from_slice(&1u16.to_le_bytes()); // procs
                b[104..108].copy_from_slice(&1u32.to_le_bytes()); // mem_unit
                self.core.write_user(a[0], &b)?;
                Ok(0)
            }
            nr::PRCTL => Ok(0),
            nr::POLL | nr::PPOLL => {
                // Non-blocking readiness scan; blocking waits loop in userspace.
                let mut ready = 0;
                for i in 0..a[1].min(1024) {
                    let at = a[0] + i * 8;
                    let mut p = [0u8; 8];
                    self.core.read_user(at, &mut p)?;
                    let pfd = i32::from_le_bytes(p[0..4].try_into().unwrap());
                    let events = u16::from_le_bytes(p[4..6].try_into().unwrap());
                    let rev: u16 = match self.fds.get(pfd) {
                        Ok(h) => {
                            let (r, w) = h.borrow().poll();
                            (if r { events & 1 } else { 0 }) | (if w { events & 4 } else { 0 })
                        }
                        Err(_) if pfd >= 0 => 0x20, // POLLNVAL
                        Err(_) => 0,
                    };
                    if rev != 0 {
                        ready += 1;
                    }
                    self.core.write_user(at + 6, &rev.to_le_bytes())?;
                }
                Ok(ready)
            }
            nr::SOCKET => Err(EAFNOSUPPORT), // MPS / IPC sockets are optional for libcuda
            nr::CONNECT | nr::BIND | nr::LISTEN | nr::SENDMSG | nr::RECVMSG | nr::SHUTDOWN
            | nr::SETSOCKOPT | nr::GETSOCKOPT => Err(EBADF),
            nr::MKDIR | nr::MKDIRAT | nr::UNLINK | nr::UNLINKAT | nr::RMDIR | nr::RENAME | nr::SYMLINK
            | nr::CHMOD | nr::FCHMOD | nr::CHOWN | nr::MKNOD | nr::MKNODAT | nr::FTRUNCATE => Err(EACCES),
            nr::FLOCK => Ok(0),
            _ => Err(ENOSYS),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_api::Cache;
    use crate::nvdev::tests::FakeRm;
    use std::collections::BTreeMap;

    /// A flat fake address space: one big zeroed buffer at 0x10000.
    struct FakeCore {
        mem: Vec<u8>,
        maps: Vec<(u64, u64, u32, Backing)>,
        next_map: u64,
        fs_base: u64,
        woken: Vec<(u64, u32)>,
        threads: Vec<NewThread>,
    }
    const BASE: u64 = 0x10000;
    impl FakeCore {
        fn new() -> Self {
            FakeCore { mem: vec![0; 1 << 20], maps: vec![], next_map: 0x7f00_0000_0000, fs_base: 0, woken: vec![], threads: vec![] }
        }
        fn put(&mut self, addr: u64, b: &[u8]) {
            let o = (addr - BASE) as usize;
            self.mem[o..o + b.len()].copy_from_slice(b);
        }
        fn get(&self, addr: u64, n: usize) -> &[u8] {
            let o = (addr - BASE) as usize;
            &self.mem[o..o + n]
        }
    }
    impl ProcessCore for FakeCore {
        fn pid(&self) -> u32 { 42 }
        fn tid(&self) -> u32 { 43 }
        fn monotonic_ns(&self) -> u64 { 5_000_000_123 }
        fn realtime_ns(&self) -> u64 { 1_764_626_400_000_000_000 }
        fn cpu_count(&self) -> u32 { 24 }
        fn read_user(&self, addr: u64, buf: &mut [u8]) -> Result<(), Errno> {
            if addr < BASE || addr + buf.len() as u64 > BASE + self.mem.len() as u64 {
                return Err(EFAULT);
            }
            buf.copy_from_slice(self.get(addr, buf.len()));
            Ok(())
        }
        fn write_user(&mut self, addr: u64, buf: &[u8]) -> Result<(), Errno> {
            if addr >= self.next_map - 0x1000_0000 {
                return Ok(()); // writes into fake mappings are dropped
            }
            if addr < BASE || addr + buf.len() as u64 > BASE + self.mem.len() as u64 {
                return Err(EFAULT);
            }
            self.put(addr, buf);
            Ok(())
        }
        fn map(&mut self, addr: u64, len: u64, prot: u32, b: Backing, fixed: bool) -> Result<u64, Errno> {
            let at = if fixed { addr } else { self.next_map };
            self.next_map += len;
            self.maps.push((at, len, prot, b));
            Ok(at)
        }
        fn unmap(&mut self, _: u64, _: u64) -> Result<(), Errno> { Ok(()) }
        fn protect(&mut self, _: u64, _: u64, _: u32) -> Result<(), Errno> { Ok(()) }
        fn brk(&mut self, e: u64) -> u64 { e.max(0x60_0000) }
        fn set_fs_base(&mut self, b: u64) { self.fs_base = b; }
        fn spawn_thread(&mut self, t: NewThread) -> Result<u32, Errno> { self.threads.push(t); Ok(100) }
        fn exit_thread(&mut self, _: i32) -> ! { panic!("exit") }
        fn exit_group(&mut self, _: i32) -> ! { panic!("exit_group") }
        fn yield_now(&mut self) {}
        fn sleep_ns(&mut self, _: u64) {}
        fn futex_wait(&mut self, _: u64, _: u32, _: Option<u64>) -> Result<(), Errno> { Err(EAGAIN) }
        fn futex_wake(&mut self, a: u64, n: u32) -> u32 { self.woken.push((a, n)); 1 }
        fn send_signal(&mut self, _: u32, _: u32) -> Result<(), Errno> { Ok(()) }
    }

    struct BootFs(BTreeMap<String, Vec<u8>>);
    impl Fs for BootFs {
        fn open(&mut self, p: &str) -> Result<Box<dyn File>, Errno> {
            self.0.get(p).map(|d| Box::new(MemFile::new(d.clone())) as Box<dyn File>).ok_or(ENOENT)
        }
        fn exists(&self, p: &str) -> bool { self.0.contains_key(p) }
    }

    fn linux() -> Linux<FakeCore> {
        let mut files = BTreeMap::new();
        files.insert(String::from("/usr/lib/libcuda.so.1"), b"\x7fELF-fake-contents".to_vec());
        let sys = SystemInfo { cpus: 24, mem_total_kb: 64 << 20, gpus: vec![String::from("0000:01:00.0")] };
        let mut l = Linux::new(FakeCore::new(), Box::new(BootFs(files)), sys, "/bin/app");
        let rm: Rc<RefCell<dyn NvRm>> = Rc::new(RefCell::new(FakeRm::default()));
        l.rm = Some(rm);
        l
    }

    fn cstr(l: &mut Linux<FakeCore>, at: u64, s: &str) -> u64 {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        l.core.put(at, &v);
        at
    }

    #[test]
    fn open_read_close_real_and_proc_files() {
        let mut l = linux();
        let p = cstr(&mut l, 0x10000, "/usr/lib/libcuda.so.1");
        let fd = l.syscall(nr::OPENAT, [AT_FDCWD as u64, p, O_CLOEXEC, 0, 0, 0]);
        assert_eq!(fd, 0);
        assert_eq!(l.syscall(nr::READ, [fd as u64, 0x11000, 4, 0, 0, 0]), 4);
        assert_eq!(l.core.get(0x11000, 4), b"\x7fELF");
        assert_eq!(l.syscall(nr::FCNTL, [fd as u64, 1, 0, 0, 0, 0]), 1);
        assert_eq!(l.syscall(nr::CLOSE, [fd as u64, 0, 0, 0, 0, 0]), 0);
        assert_eq!(l.syscall(nr::CLOSE, [fd as u64, 0, 0, 0, 0, 0]), -EBADF);
        let p = cstr(&mut l, 0x10000, "/proc/driver/nvidia/params");
        let fd = l.syscall(nr::OPEN, [p, 0, 0, 0, 0, 0]);
        let k = l.syscall(nr::READ, [fd as u64, 0x11000, 4096, 0, 0, 0]);
        assert!(String::from_utf8_lossy(l.core.get(0x11000, k as usize)).contains("ModifyDeviceFiles: 0"));
        let p = cstr(&mut l, 0x10000, "/nope");
        assert_eq!(l.syscall(nr::OPEN, [p, 0, 0, 0, 0, 0]), -ENOENT);
        assert_eq!(l.syscall(nr::ACCESS, [p, 0, 0, 0, 0, 0]), -ENOENT);
    }

    #[test]
    fn nvidiactl_ioctl_and_fstat() {
        let mut l = linux();
        let p = cstr(&mut l, 0x10000, "/dev/nvidiactl");
        let fd = l.syscall(nr::OPENAT, [AT_FDCWD as u64, p, 2 | O_CLOEXEC, 0, 0, 0]);
        assert!(fd >= 0);
        let cmd = crate::nvdev::ioc(3, crate::nvdev::NV_IOCTL_MAGIC, crate::nvdev::NV_ESC_RM_ALLOC, 32);
        assert_eq!(l.syscall(nr::IOCTL, [fd as u64, cmd as u64, 0x12000, 0, 0, 0]), 0);
        assert_eq!(l.core.get(0x12004, 4), &0xcafe_0001u32.to_le_bytes());
        assert_eq!(l.syscall(nr::FSTAT, [fd as u64, 0x13000, 0, 0, 0, 0]), 0);
        let st = l.core.get(0x13000, 144);
        let mode = u32::from_le_bytes(st[24..28].try_into().unwrap());
        let rdev = u64::from_le_bytes(st[40..48].try_into().unwrap());
        assert_eq!(mode & 0o170000, vfs::mode::S_IFCHR);
        assert_eq!(rdev, (195 << 8) | 255);
        // No UVM bound yet → ENODEV, which libcuda reports as "no device".
        let p = cstr(&mut l, 0x10000, "/dev/nvidia-uvm");
        assert_eq!(l.syscall(nr::OPEN, [p, 2, 0, 0, 0, 0]), -ENODEV);
    }

    #[test]
    fn mmap_device_is_write_combined_physical() {
        let mut l = linux();
        let p = cstr(&mut l, 0x10000, "/dev/nvidia0");
        let fd = l.syscall(nr::OPEN, [p, 2, 0, 0, 0, 0]);
        let at = l.syscall(nr::MMAP, [0, 0x2000, 3, MAP_SHARED, fd as u64, 0]) as u64;
        assert!(at > 0);
        let n = l.core.maps.len();
        assert_eq!(l.core.maps[n - 3].3, Backing::Anonymous); // reservation
        assert_eq!(l.core.maps[n - 2], (at, 0x1000, 3, Backing::Physical { phys: 0xf000_0000, cache: Cache::WriteCombined }));
        assert_eq!(l.core.maps[n - 1], (at + 0x1000, 0x1000, 3, Backing::Physical { phys: 0xe000_0000, cache: Cache::WriteCombined }));
        assert_eq!(l.device_maps.len(), 1);
        assert_eq!(l.syscall(nr::MUNMAP, [at, 0x2000, 0, 0, 0, 0]), 0);
        assert!(l.device_maps.is_empty());
        let anon = l.syscall(nr::MMAP, [0, 100, 3, MAP_PRIVATE | MAP_ANONYMOUS, u64::MAX, 0]);
        assert!(anon > 0);
        assert_eq!(l.core.maps.last().unwrap().1, 4096);
    }

    #[test]
    fn threads_tls_futex_and_time() {
        let mut l = linux();
        assert_eq!(l.syscall(nr::ARCH_PRCTL, [ARCH_SET_FS, 0x7000_1000, 0, 0, 0, 0]), 0);
        assert_eq!(l.core.fs_base, 0x7000_1000);
        let flags = 0x3d0f00; // glibc pthread_create's clone flags
        let tid = l.syscall(nr::CLONE, [flags, 0x7100_0000, 0x14000, 0x14008, 0x7200_0000, 0]);
        assert_eq!(tid, 100);
        let t = l.core.threads[0];
        assert_eq!((t.entry_rsp, t.tls, t.clear_child_tid, t.parent_tid), (0x7100_0000, 0x7200_0000, 0x14008, 0x14000));
        assert_eq!(l.core.get(0x14000, 4), &100u32.to_le_bytes());
        assert_eq!(l.syscall(nr::FUTEX, [0x14008, FUTEX_WAKE | 128, 1, 0, 0, 0]), 1);
        assert_eq!(l.core.woken, vec![(0x14008, 1)]);
        assert_eq!(l.syscall(nr::FORK, [0; 6]), -ENOSYS);
        assert_eq!(l.syscall(nr::CLOCK_GETTIME, [1, 0x15000, 0, 0, 0, 0]), 0);
        assert_eq!(l.core.get(0x15000, 16), &[5, 0, 0, 0, 0, 0, 0, 0, 123, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(l.syscall(nr::SET_TID_ADDRESS, [0x14010, 0, 0, 0, 0, 0]), 43);
    }

    #[test]
    fn eventfd_pipe_poll_and_affinity() {
        let mut l = linux();
        let efd = l.syscall(nr::EVENTFD2, [0, O_NONBLOCK | O_CLOEXEC, 0, 0, 0, 0]);
        assert_eq!(l.syscall(nr::READ, [efd as u64, 0x16000, 8, 0, 0, 0]), -EAGAIN);
        l.core.put(0x16000, &5u64.to_le_bytes());
        assert_eq!(l.syscall(nr::WRITE, [efd as u64, 0x16000, 8, 0, 0, 0]), 8);
        // poll: {fd, POLLIN}
        let mut pfd = efd.to_le_bytes()[..4].to_vec();
        pfd.extend(1u16.to_le_bytes());
        pfd.extend(0u16.to_le_bytes());
        l.core.put(0x17000, &pfd);
        assert_eq!(l.syscall(nr::POLL, [0x17000, 1, 0, 0, 0, 0]), 1);
        assert_eq!(l.core.get(0x17006, 2), &1u16.to_le_bytes());
        assert_eq!(l.syscall(nr::PIPE2, [0x18000, O_CLOEXEC, 0, 0, 0, 0]), 0);
        assert_eq!(l.syscall(nr::SCHED_GETAFFINITY, [0, 128, 0x19000, 0, 0, 0]), 8);
        assert_eq!(l.core.get(0x19000, 4), &[0xff, 0xff, 0xff, 0]);
        assert_eq!(l.syscall(nr::SOCKET, [1, 1, 0, 0, 0, 0]), -EAFNOSUPPORT);
        assert_eq!(l.syscall(9999, [0; 6]), -ENOSYS);
    }

    #[test]
    fn uname_readlink_exe() {
        let mut l = linux();
        assert_eq!(l.syscall(nr::UNAME, [0x1a000, 0, 0, 0, 0, 0]), 0);
        assert_eq!(&l.core.get(0x1a000, 5), b"Linux");
        assert_eq!(&l.core.get(0x1a000 + 65 * 4, 6), b"x86_64");
        let p = cstr(&mut l, 0x10000, "/proc/self/exe");
        assert_eq!(l.syscall(nr::READLINK, [p, 0x1b000, 256, 0, 0, 0]), 8);
        assert_eq!(l.core.get(0x1b000, 8), b"/bin/app");
    }
}
