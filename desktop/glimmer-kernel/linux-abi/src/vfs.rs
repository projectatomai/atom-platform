//! File objects behind file descriptors, and the synthetic files under
//! /proc, /sys and /dev that glibc and libcuda read.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::errno::*;

/// `struct stat` mode bits.
pub mod mode {
    pub const S_IFCHR: u32 = 0o020000;
    pub const S_IFDIR: u32 = 0o040000;
    pub const S_IFREG: u32 = 0o100000;
    pub const S_IFIFO: u32 = 0o010000;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    pub mode: u32,
    pub size: u64,
    /// Device number for character devices (major << 8 | minor, Linux old_encode).
    pub rdev: u64,
    pub ino: u64,
}

/// Physical memory a device hands out for an mmap (GPU apertures, USERD,
/// pinned system memory): ranges laid back to back from the mapping start.
pub struct DeviceMapping {
    pub ranges: alloc::vec::Vec<(u64, u64)>,
    pub cache: crate::core_api::Cache,
    pub writable: bool,
    /// Kept alive as long as the mapping exists (RM's sysmem refcount).
    pub hold: Option<Box<dyn core::any::Any>>,
}

impl core::fmt::Debug for DeviceMapping {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DeviceMapping").field("ranges", &self.ranges).field("cache", &self.cache).finish()
    }
}

/// A mapping request handed back by a file's `mmap`.
#[derive(Debug)]
pub enum MmapSource {
    /// Copy-on-write private pages filled from the file (regular files).
    FileCopy,
    Device(DeviceMapping),
}

/// Access to the calling process's memory.
pub trait UserMem {
    fn read_user(&self, addr: u64, buf: &mut [u8]) -> Result<(), Errno>;
    fn write_user(&mut self, addr: u64, buf: &[u8]) -> Result<(), Errno>;
}

impl<T: crate::core_api::ProcessCore + ?Sized> UserMem for T {
    fn read_user(&self, addr: u64, buf: &mut [u8]) -> Result<(), Errno> {
        crate::core_api::ProcessCore::read_user(self, addr, buf)
    }
    fn write_user(&mut self, addr: u64, buf: &[u8]) -> Result<(), Errno> {
        crate::core_api::ProcessCore::write_user(self, addr, buf)
    }
}

pub trait File {
    fn read(&mut self, _buf: &mut [u8]) -> Result<usize, Errno> {
        Err(EINVAL)
    }
    fn write(&mut self, _buf: &[u8]) -> Result<usize, Errno> {
        Err(EINVAL)
    }
    fn pread(&mut self, _buf: &mut [u8], _off: u64) -> Result<usize, Errno> {
        Err(ESPIPE)
    }
    fn seek(&mut self, _off: i64, _whence: u32) -> Result<u64, Errno> {
        Err(ESPIPE)
    }
    fn stat(&self) -> Stat;
    /// `ioctl(fd, cmd, arg)`. `arg` is a user address; drivers copy their
    /// parameters through `mem` (NVIDIA's XFER ioctl needs a second copy).
    fn ioctl(&mut self, _cmd: u32, _arg: u64, _mem: &mut dyn UserMem) -> Result<i64, Errno> {
        Err(ENOTTY)
    }
    fn mmap(&mut self, _offset: u64, _len: u64) -> Result<MmapSource, Errno> {
        Err(ENODEV)
    }
    /// The RM file handle behind an NVIDIA device fd (for the RM's fd lookups).
    fn nv_handle(&self) -> Option<u64> {
        None
    }
    /// Called before `ioctl` on NVIDIA files with the process's NVIDIA fds.
    fn set_nv_fds(&mut self, _fds: &[(i32, u64)]) {}
    /// Readiness for poll: (readable, writable).
    fn poll(&self) -> (bool, bool) {
        (true, true)
    }
    /// Whole contents, for regular files (used for file-backed mmap).
    fn contents(&self) -> Option<&[u8]> {
        None
    }
}

/// A read-only file with fixed contents (synthetic /proc and /sys files,
/// or files from the boot image).
pub struct MemFile {
    data: Vec<u8>,
    pos: u64,
    ino: u64,
}

impl MemFile {
    pub fn new(data: Vec<u8>) -> Self {
        MemFile { data, pos: 0, ino: 0 }
    }
    /// A file with a stable inode number. ld.so compares (st_dev, st_ino)
    /// to spot libraries it already loaded, so every distinct file needs
    /// its own.
    pub fn with_ino(data: Vec<u8>, ino: u64) -> Self {
        MemFile { data, pos: 0, ino }
    }
}

impl File for MemFile {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Errno> {
        let n = self.pread(buf, self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
    fn pread(&mut self, buf: &mut [u8], off: u64) -> Result<usize, Errno> {
        let off = off.min(self.data.len() as u64) as usize;
        let n = buf.len().min(self.data.len() - off);
        buf[..n].copy_from_slice(&self.data[off..off + n]);
        Ok(n)
    }
    fn seek(&mut self, off: i64, whence: u32) -> Result<u64, Errno> {
        let base = match whence {
            0 => 0i64,
            1 => self.pos as i64,
            2 => self.data.len() as i64,
            _ => return Err(EINVAL),
        };
        let p = base.checked_add(off).filter(|p| *p >= 0).ok_or(EINVAL)?;
        self.pos = p as u64;
        Ok(self.pos)
    }
    fn stat(&self) -> Stat {
        Stat { mode: mode::S_IFREG | 0o444, size: self.data.len() as u64, ino: self.ino, ..Stat::default() }
    }
    fn contents(&self) -> Option<&[u8]> {
        Some(&self.data)
    }
}

/// Facts about the machine the synthetic files describe.
#[derive(Clone, Debug, Default)]
pub struct SystemInfo {
    pub cpus: u32,
    pub mem_total_kb: u64,
    /// PCI address of each NVIDIA GPU, e.g. "0000:01:00.0".
    pub gpus: Vec<String>,
}

/// Where a path resolves.
pub enum Node {
    File(Box<dyn File>),
    /// Directory listing (names only).
    Dir(Vec<String>),
    /// A character device the caller must open (major, minor).
    CharDev(u32, u32),
}

pub const NVIDIA_MAJOR: u32 = 195;
pub const NVIDIACTL_MINOR: u32 = 255;
/// nvidia-uvm gets a dynamic major on Linux; we fix one.
pub const NVIDIA_UVM_MAJOR: u32 = 511;

/// The synthetic part of the namespace: /dev/nvidia*, /proc/driver/nvidia,
/// /proc/cpuinfo, /proc/self/..., and the /sys files libcuda reads.
/// Returns `None` for paths that belong to the real filesystem.
pub fn synthetic(path: &str, sys: &SystemInfo, pid: u32) -> Option<Node> {
    use alloc::format;
    let file = |s: String| Some(Node::File(Box::new(MemFile::new(s.into_bytes()))));
    match path {
        "/dev/nvidiactl" => return Some(Node::CharDev(NVIDIA_MAJOR, NVIDIACTL_MINOR)),
        "/dev/nvidia-uvm" => return Some(Node::CharDev(NVIDIA_UVM_MAJOR, 0)),
        "/dev/nvidia-uvm-tools" => return Some(Node::CharDev(NVIDIA_UVM_MAJOR, 1)),
        "/dev/null" => return Some(Node::CharDev(1, 3)),
        "/dev/zero" => return Some(Node::CharDev(1, 5)),
        "/proc/driver/nvidia/params" => {
            // The keys libcuda checks; values match a default Linux install.
            return file(String::from(
                "ResmanDebugLevel: 4294967295\nModifyDeviceFiles: 0\nDeviceFileUID: 0\n\
                 DeviceFileGID: 0\nDeviceFileMode: 438\nEnableMSI: 1\n\
                 RegistryDwords: \"\"\nEnableStreamMemOPs: 0\n",
            ));
        }
        "/proc/devices" => {
            return file(format!(
                "Character devices:\n  1 mem\n{NVIDIA_MAJOR} nvidia\n{NVIDIA_UVM_MAJOR} nvidia-uvm\n"
            ));
        }
        "/proc/modules" => {
            return file(String::from(
                "nvidia_uvm 0 0 - Live 0x0\nnvidia 0 1 nvidia_uvm, Live 0x0\n",
            ));
        }
        "/sys/module/nvidia/initstate" | "/sys/module/nvidia_uvm/initstate" => {
            return file(String::from("live\n"));
        }
        "/proc/sys/vm/mmap_min_addr" => return file(String::from("65536\n")),
        "/proc/sys/kernel/yama/ptrace_scope" => return file(String::from("1\n")),
        "/proc/cpuinfo" => {
            let mut s = String::new();
            for i in 0..sys.cpus.max(1) {
                s += &format!("processor\t: {i}\nvendor_id\t: GenuineIntel\nflags\t\t: fpu sse sse2 avx avx2\n\n");
            }
            return file(s);
        }
        "/proc/meminfo" => {
            return file(format!("MemTotal:       {} kB\nMemFree:        {} kB\n", sys.mem_total_kb, sys.mem_total_kb / 2));
        }
        "/proc/self/cgroup" => return file(String::from("0::/\n")),
        "/proc/self/comm" => return file(String::from("glimmer\n")),
        "/proc/driver/nvidia/gpus" => return Some(Node::Dir(sys.gpus.clone())),
        "/sys/bus/pci/devices" => return Some(Node::Dir(sys.gpus.clone())),
        _ => {}
    }
    if let Some(rest) = path.strip_prefix("/dev/nvidia") {
        if let Ok(minor) = rest.parse::<u32>() {
            if (minor as usize) < sys.gpus.len() {
                return Some(Node::CharDev(NVIDIA_MAJOR, minor));
            }
            return None;
        }
    }
    if let Some(rest) = path.strip_prefix("/proc/driver/nvidia/gpus/") {
        let (bus, leaf) = rest.split_once('/').unwrap_or((rest, ""));
        if sys.gpus.iter().any(|g| g == bus) {
            return match leaf {
                "numa_status" => file(String::from("disabled\n")),
                "information" => file(format!("Model: \t\t NVIDIA GeForce RTX 4090\nBus Location: \t {bus}\n")),
                _ => None,
            };
        }
    }
    if let Some(rest) = path.strip_prefix("/sys/bus/pci/devices/") {
        let (bus, leaf) = rest.split_once('/').unwrap_or((rest, ""));
        if sys.gpus.iter().any(|g| g == bus) && leaf == "numa_node" {
            return file(String::from("-1\n"));
        }
    }
    let _ = pid;
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sys() -> SystemInfo {
        SystemInfo { cpus: 4, mem_total_kb: 1 << 20, gpus: alloc::vec![String::from("0000:01:00.0")] }
    }

    fn read_all(n: Node) -> String {
        match n {
            Node::File(mut f) => {
                let mut b = alloc::vec![0u8; 4096];
                let k = f.read(&mut b).unwrap();
                String::from_utf8(b[..k].to_vec()).unwrap()
            }
            _ => panic!("not a file"),
        }
    }

    #[test]
    fn device_nodes() {
        let s = sys();
        assert!(matches!(synthetic("/dev/nvidiactl", &s, 1), Some(Node::CharDev(195, 255))));
        assert!(matches!(synthetic("/dev/nvidia0", &s, 1), Some(Node::CharDev(195, 0))));
        assert!(synthetic("/dev/nvidia1", &s, 1).is_none());
        assert!(matches!(synthetic("/dev/nvidia-uvm", &s, 1), Some(Node::CharDev(NVIDIA_UVM_MAJOR, 0))));
    }

    #[test]
    fn proc_files() {
        let s = sys();
        assert!(read_all(synthetic("/proc/devices", &s, 1).unwrap()).contains("195 nvidia"));
        assert_eq!(read_all(synthetic("/proc/cpuinfo", &s, 1).unwrap()).matches("processor").count(), 4);
        assert_eq!(read_all(synthetic("/sys/bus/pci/devices/0000:01:00.0/numa_node", &s, 1).unwrap()), "-1\n");
        assert!(synthetic("/etc/passwd", &s, 1).is_none());
    }

    #[test]
    fn memfile_seek_and_read() {
        let mut f = MemFile::new(b"hello world".to_vec());
        assert_eq!(f.seek(6, 0).unwrap(), 6);
        let mut b = [0u8; 16];
        assert_eq!(f.read(&mut b).unwrap(), 5);
        assert_eq!(&b[..5], b"world");
        assert_eq!(f.read(&mut b).unwrap(), 0);
        assert_eq!(f.seek(-1, 0).unwrap_err(), EINVAL);
    }
}
