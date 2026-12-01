//! /dev/nvidiactl, /dev/nvidiaN and /dev/nvidia-uvm for NVIDIA's closed
//! userspace (libcuda). These files only decode the Linux ioctl framing and
//! copy parameter blocks; the work is done by the RM core behind [`NvRm`]
//! (bound to `nvidia-glue`'s `rm_ioctl` / `rm_mmap_info`) and by our UVM
//! implementation behind [`Uvm`].
//!
//! Note for the RM binding: several RM parameter blocks carry user pointers
//! (NVOS54 `params`, NVOS21/64 `pAllocParms`, NVOS02 memory). The RM core
//! follows them itself through `os_memcpy_from_user` / `os_memcpy_to_user`,
//! so those glue functions must reach the calling process's memory.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::core_api::Cache;
use crate::errno::*;
use crate::vfs::{DeviceMapping, File, MmapSource, Stat, UserMem, mode};

/// `NV_IOCTL_MAGIC`
pub const NV_IOCTL_MAGIC: u32 = b'F' as u32;
pub const NV_IOCTL_BASE: u32 = 200;
pub const NV_ESC_CARD_INFO: u32 = NV_IOCTL_BASE;
pub const NV_ESC_REGISTER_FD: u32 = NV_IOCTL_BASE + 1;
pub const NV_ESC_ALLOC_OS_EVENT: u32 = NV_IOCTL_BASE + 6;
pub const NV_ESC_FREE_OS_EVENT: u32 = NV_IOCTL_BASE + 7;
pub const NV_ESC_STATUS_CODE: u32 = NV_IOCTL_BASE + 9;
pub const NV_ESC_CHECK_VERSION_STR: u32 = NV_IOCTL_BASE + 10;
pub const NV_ESC_IOCTL_XFER_CMD: u32 = NV_IOCTL_BASE + 11;
pub const NV_ESC_ATTACH_GPUS_TO_FD: u32 = NV_IOCTL_BASE + 12;
pub const NV_ESC_QUERY_DEVICE_INTR: u32 = NV_IOCTL_BASE + 13;
pub const NV_ESC_SYS_PARAMS: u32 = NV_IOCTL_BASE + 14;
pub const NV_ESC_EXPORT_TO_DMABUF_FD: u32 = NV_IOCTL_BASE + 17;
pub const NV_ESC_WAIT_OPEN_COMPLETE: u32 = NV_IOCTL_BASE + 18;
pub const NV_ESC_INIT_GPUS: u32 = NV_IOCTL_BASE + 19;
pub const NV_ESC_RM_ALLOC_MEMORY: u32 = 0x27;
pub const NV_ESC_RM_ALLOC_OBJECT: u32 = 0x28;
pub const NV_ESC_RM_FREE: u32 = 0x29;
pub const NV_ESC_RM_CONTROL: u32 = 0x2A;
pub const NV_ESC_RM_ALLOC: u32 = 0x2B;
pub const NV_ESC_RM_DUP_OBJECT: u32 = 0x34;
pub const NV_ESC_RM_SHARE: u32 = 0x35;
pub const NV_ESC_RM_VID_HEAP_CONTROL: u32 = 0x4A;
pub const NV_ESC_RM_MAP_MEMORY: u32 = 0x4E;
pub const NV_ESC_RM_UNMAP_MEMORY: u32 = 0x4F;
pub const NV_ESC_RM_GET_EVENT_DATA: u32 = 0x52;
pub const NV_ESC_RM_MAP_MEMORY_DMA: u32 = 0x57;
pub const NV_ESC_RM_UNMAP_MEMORY_DMA: u32 = 0x58;
pub const NV_ESC_RM_EXPORT_OBJECT_TO_FD: u32 = 0x5C;
pub const NV_ESC_RM_IMPORT_OBJECT_FROM_FD: u32 = 0x5D;
pub const NV_ESC_RM_UPDATE_DEVICE_MAPPING_INFO: u32 = 0x5E;

/// Largest parameter block `nvidia_ioctl` accepts (`NV_ABSOLUTE_MAX_IOCTL_SIZE`).
pub const NV_ABSOLUTE_MAX_IOCTL_SIZE: usize = 16384;

/// Linux `_IOC` fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IocCmd {
    pub nr: u32,
    pub ty: u32,
    pub size: u32,
    pub dir: u32,
}

pub const IOC_WRITE: u32 = 1;
pub const IOC_READ: u32 = 2;

pub const fn ioc_decode(cmd: u32) -> IocCmd {
    IocCmd { nr: cmd & 0xff, ty: (cmd >> 8) & 0xff, size: (cmd >> 16) & 0x3fff, dir: cmd >> 30 }
}

pub const fn ioc(dir: u32, ty: u32, nr: u32, size: u32) -> u32 {
    (dir << 30) | (size << 16) | (ty << 8) | nr
}

/// One physically contiguous piece of an RM mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysRange {
    pub phys: u64,
    pub len: u64,
    pub cache: Cache,
}

/// The ported RM core, one `RmFile` per open of nvidiactl / nvidiaN.
/// Status values are Linux errno (positive), as `nvidia_ioctl` returns.
pub trait NvRm {
    /// `minor == None` opens nvidiactl.
    fn open(&mut self, minor: Option<u32>) -> Result<u64, i32>;
    fn close(&mut self, file: u64);
    /// Run escape `nr` with the parameter block `args` (copied in and out by
    /// us). `fds` maps the process's open NVIDIA fds to their RM files, for
    /// escapes that name another fd (RM_MAP_MEMORY, ALLOC_OS_EVENT).
    fn ioctl(&mut self, file: u64, nr: u32, args: &mut [u8], fds: &[(i32, u64)]) -> Result<(), i32>;
    /// Physical pages behind an mmap after NV_ESC_RM_MAP_MEMORY.
    fn mmap_info(&mut self, file: u64, offset: u64, len: u64) -> Result<DeviceMapping, i32>;
}

/// Our UVM implementation (replaces Linux nvidia-uvm). UVM ioctls use plain
/// command numbers (UVM_INITIALIZE = 0x30000001, others 1..=85) and carry
/// their own `rmStatus` field; the parameter block size comes from the table
/// the implementation owns, so it gets the raw user pointer.
pub trait Uvm {
    fn open(&mut self) -> Result<u64, i32>;
    fn close(&mut self, file: u64);
    fn ioctl(&mut self, file: u64, cmd: u32, arg: u64, mem: &mut dyn UserMem) -> Result<i64, i32>;
    fn mmap_info(&mut self, file: u64, offset: u64, len: u64) -> Result<Vec<PhysRange>, i32>;
}

pub struct NvFile {
    rm: Rc<RefCell<dyn NvRm>>,
    handle: u64,
    rdev: u64,
    /// The process's NVIDIA fds, refreshed by the syscall layer before each ioctl.
    pub fds: Vec<(i32, u64)>,
}

impl NvFile {
    pub fn open(rm: Rc<RefCell<dyn NvRm>>, minor: Option<u32>) -> Result<Self, Errno> {
        let handle = rm.borrow_mut().open(minor).map_err(|e| e as Errno)?;
        let rdev = ((crate::vfs::NVIDIA_MAJOR as u64) << 8) | minor.unwrap_or(crate::vfs::NVIDIACTL_MINOR) as u64;
        Ok(NvFile { rm, handle, rdev, fds: Vec::new() })
    }
}

impl Drop for NvFile {
    fn drop(&mut self) {
        self.rm.borrow_mut().close(self.handle);
    }
}

impl File for NvFile {
    fn stat(&self) -> Stat {
        Stat { mode: mode::S_IFCHR | 0o666, rdev: self.rdev, ..Stat::default() }
    }

    fn ioctl(&mut self, cmd: u32, arg: u64, mem: &mut dyn UserMem) -> Result<i64, Errno> {
        let c = ioc_decode(cmd);
        if c.ty != NV_IOCTL_MAGIC {
            return Err(EINVAL);
        }
        let (nr, size, ptr) = if c.nr == NV_ESC_IOCTL_XFER_CMD {
            let mut x = [0u8; 16];
            mem.read_user(arg, &mut x)?;
            let nr = u32::from_le_bytes(x[0..4].try_into().unwrap());
            let size = u32::from_le_bytes(x[4..8].try_into().unwrap());
            let ptr = u64::from_le_bytes(x[8..16].try_into().unwrap());
            (nr, size as usize, ptr)
        } else {
            (c.nr, c.size as usize, arg)
        };
        if size > NV_ABSOLUTE_MAX_IOCTL_SIZE {
            return Err(EINVAL);
        }
        let mut buf = alloc::vec![0u8; size];
        mem.read_user(ptr, &mut buf)?;
        self.rm.borrow_mut().ioctl(self.handle, nr, &mut buf, &self.fds).map_err(|e| e as Errno)?;
        mem.write_user(ptr, &buf)?;
        Ok(0)
    }

    fn mmap(&mut self, offset: u64, len: u64) -> Result<MmapSource, Errno> {
        let m = self.rm.borrow_mut().mmap_info(self.handle, offset, len).map_err(|e| e as Errno)?;
        Ok(MmapSource::Device(m))
    }

    fn nv_handle(&self) -> Option<u64> {
        Some(self.handle)
    }

    fn set_nv_fds(&mut self, fds: &[(i32, u64)]) {
        self.fds.clear();
        self.fds.extend_from_slice(fds);
    }
}

pub struct UvmFile {
    uvm: Rc<RefCell<dyn Uvm>>,
    handle: u64,
}

impl UvmFile {
    pub fn open(uvm: Rc<RefCell<dyn Uvm>>) -> Result<Self, Errno> {
        let handle = uvm.borrow_mut().open().map_err(|e| e as Errno)?;
        Ok(UvmFile { uvm, handle })
    }
}

impl Drop for UvmFile {
    fn drop(&mut self) {
        self.uvm.borrow_mut().close(self.handle);
    }
}

impl File for UvmFile {
    fn stat(&self) -> Stat {
        Stat { mode: mode::S_IFCHR | 0o666, rdev: (crate::vfs::NVIDIA_UVM_MAJOR as u64) << 8, ..Stat::default() }
    }
    fn ioctl(&mut self, cmd: u32, arg: u64, mem: &mut dyn UserMem) -> Result<i64, Errno> {
        self.uvm.borrow_mut().ioctl(self.handle, cmd, arg, mem).map_err(|e| e as Errno)
    }
    fn mmap(&mut self, offset: u64, len: u64) -> Result<MmapSource, Errno> {
        let r = self.uvm.borrow_mut().mmap_info(self.handle, offset, len).map_err(|e| e as Errno)?;
        let cache = r.first().map(|x| x.cache).ok_or(ENODEV)?;
        Ok(MmapSource::Device(DeviceMapping { ranges: r.iter().map(|x| (x.phys, x.len)).collect(), cache, writable: true, hold: None }))
    }
}

/// Boxed helper for the syscall layer.
pub fn open_nv(rm: &Rc<RefCell<dyn NvRm>>, minor: Option<u32>) -> Result<Box<dyn File>, Errno> {
    Ok(Box::new(NvFile::open(rm.clone(), minor)?))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A user address space backed by a map of address → bytes.
    #[derive(Default)]
    pub struct FakeMem(pub HashMap<u64, Vec<u8>>);
    impl UserMem for FakeMem {
        fn read_user(&self, addr: u64, buf: &mut [u8]) -> Result<(), Errno> {
            for (base, v) in &self.0 {
                if addr >= *base && addr + buf.len() as u64 <= base + v.len() as u64 {
                    let o = (addr - base) as usize;
                    buf.copy_from_slice(&v[o..o + buf.len()]);
                    return Ok(());
                }
            }
            Err(EFAULT)
        }
        fn write_user(&mut self, addr: u64, buf: &[u8]) -> Result<(), Errno> {
            for (base, v) in self.0.iter_mut() {
                if addr >= *base && addr + buf.len() as u64 <= base + v.len() as u64 {
                    let o = (addr - base) as usize;
                    v[o..o + buf.len()].copy_from_slice(buf);
                    return Ok(());
                }
            }
            Err(EFAULT)
        }
    }

    /// Records calls; answers NV_ESC_RM_ALLOC by writing status 0 and a
    /// handle into an NVOS21-shaped block.
    #[derive(Default)]
    pub struct FakeRm {
        pub calls: Vec<(u64, u32, usize)>,
        pub opens: Vec<Option<u32>>,
        pub closed: Vec<u64>,
    }
    impl NvRm for FakeRm {
        fn open(&mut self, minor: Option<u32>) -> Result<u64, i32> {
            self.opens.push(minor);
            Ok(self.opens.len() as u64)
        }
        fn close(&mut self, f: u64) {
            self.closed.push(f);
        }
        fn ioctl(&mut self, f: u64, nr: u32, args: &mut [u8], _fds: &[(i32, u64)]) -> Result<(), i32> {
            self.calls.push((f, nr, args.len()));
            if nr == NV_ESC_RM_ALLOC {
                args[4..8].copy_from_slice(&0xcafe_0001u32.to_le_bytes()); // hObjectNew
            }
            Ok(())
        }
        fn mmap_info(&mut self, _f: u64, off: u64, len: u64) -> Result<DeviceMapping, i32> {
            // Two discontiguous halves, like scattered sysmem pages.
            let half = len / 2;
            Ok(DeviceMapping {
                ranges: alloc::vec![(0xf000_0000 + off, half), (0xe000_0000, len - half)],
                cache: Cache::WriteCombined,
                writable: true,
                hold: Some(Box::new(42u32)),
            })
        }
    }

    #[test]
    fn decodes_linux_ioctl_numbers() {
        // _IOWR('F', NV_ESC_RM_ALLOC, NVOS21_PARAMETERS) as libcuda builds it.
        let cmd = ioc(IOC_READ | IOC_WRITE, NV_IOCTL_MAGIC, NV_ESC_RM_ALLOC, 32);
        assert_eq!(cmd, 0xc020_462b);
        let c = ioc_decode(cmd);
        assert_eq!((c.nr, c.ty, c.size, c.dir), (0x2b, b'F' as u32, 32, 3));
    }

    #[test]
    fn direct_ioctl_copies_in_and_out() {
        let rm = Rc::new(RefCell::new(FakeRm::default()));
        let dynrm: Rc<RefCell<dyn NvRm>> = rm.clone();
        let mut f = NvFile::open(dynrm, None).unwrap();
        let mut mem = FakeMem::default();
        mem.0.insert(0x1000, alloc::vec![0u8; 32]);
        let cmd = ioc(3, NV_IOCTL_MAGIC, NV_ESC_RM_ALLOC, 32);
        f.ioctl(cmd, 0x1000, &mut mem).unwrap();
        assert_eq!(&mem.0[&0x1000][4..8], &0xcafe_0001u32.to_le_bytes());
        assert_eq!(rm.borrow().calls, alloc::vec![(1, NV_ESC_RM_ALLOC, 32)]);
        assert_eq!(f.stat().rdev, (195 << 8) | 255);
        drop(f);
        assert_eq!(rm.borrow().closed, alloc::vec![1]);
    }

    #[test]
    fn xfer_ioctl_follows_pointer() {
        let rm = Rc::new(RefCell::new(FakeRm::default()));
        let mut f = NvFile::open(rm.clone(), Some(0)).unwrap();
        let mut mem = FakeMem::default();
        let mut x = Vec::new();
        x.extend(NV_ESC_RM_ALLOC.to_le_bytes());
        x.extend(48u32.to_le_bytes());
        x.extend(0x9000u64.to_le_bytes());
        mem.0.insert(0x2000, x);
        mem.0.insert(0x9000, alloc::vec![0u8; 48]);
        let cmd = ioc(3, NV_IOCTL_MAGIC, NV_ESC_IOCTL_XFER_CMD, 16);
        f.ioctl(cmd, 0x2000, &mut mem).unwrap();
        assert_eq!(rm.borrow().calls, alloc::vec![(1, NV_ESC_RM_ALLOC, 48)]);
        assert_eq!(&mem.0[&0x9000][4..8], &0xcafe_0001u32.to_le_bytes());
        assert_eq!(rm.borrow().opens, alloc::vec![Some(0)]);
    }

    #[test]
    fn rejects_foreign_magic_and_oversize() {
        let rm = Rc::new(RefCell::new(FakeRm::default()));
        let mut f = NvFile::open(rm.clone(), None).unwrap();
        let mut mem = FakeMem::default();
        mem.0.insert(0x1000, alloc::vec![0u8; 64]);
        assert_eq!(f.ioctl(ioc(3, b'T' as u32, 1, 8), 0x1000, &mut mem).unwrap_err(), EINVAL);
        let mut x = Vec::new();
        x.extend(NV_ESC_RM_CONTROL.to_le_bytes());
        x.extend(((NV_ABSOLUTE_MAX_IOCTL_SIZE + 1) as u32).to_le_bytes());
        x.extend(0x1000u64.to_le_bytes());
        mem.0.insert(0x3000, x);
        assert_eq!(f.ioctl(ioc(3, NV_IOCTL_MAGIC, NV_ESC_IOCTL_XFER_CMD, 16), 0x3000, &mut mem).unwrap_err(), EINVAL);
        assert!(rm.borrow().calls.is_empty());
    }

    #[test]
    fn mmap_returns_write_combined_aperture() {
        let rm = Rc::new(RefCell::new(FakeRm::default()));
        let mut f = NvFile::open(rm, Some(0)).unwrap();
        match f.mmap(0x2000, 0x2000).unwrap() {
            MmapSource::Device(m) => {
                assert_eq!(m.ranges, alloc::vec![(0xf000_2000, 0x1000), (0xe000_0000, 0x1000)]);
                assert_eq!(m.cache, Cache::WriteCombined);
            }
            _ => panic!("expected a device mapping"),
        }
        assert_eq!(f.nv_handle(), Some(1));
    }
}
