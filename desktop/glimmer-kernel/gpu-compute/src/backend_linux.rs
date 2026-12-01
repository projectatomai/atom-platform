//! Linux userspace transport: `/dev/nvidiactl` and `/dev/nvidiaN` with the
//! NVIDIA driver's ioctls, and `mmap` for CPU mappings.
//!
//! This is how gpu-compute is proven on Gojira's Linux (real RTX 4090)
//! before our own kernel drives the card. Only the NVIDIA kernel module is
//! used: no libcuda, no nvidia-uvm.

use crate::backend::{Escape, RmClient, VersionPolicy};
use crate::error::{Error, Result};
use crate::rm::Pod;
use crate::rm::escape::{
    NV_ABSOLUTE_MAX_IOCTL_SIZE, NV_ESC_IOCTL_XFER_CMD, NV_IOC_SIZE_MAX, nv_ioctl_request, nv_ioctl_xfer_t,
};
use std::ffi::CString;

/// An open `/dev/nvidia*` file descriptor.
#[derive(Debug)]
pub struct LinuxFile {
    fd: i32,
}

/// Escape transport over the Linux NVIDIA driver.
#[derive(Debug, Default)]
pub struct LinuxEscape;

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(-1)
}

impl Escape for LinuxEscape {
    type File = LinuxFile;

    fn open(&mut self, minor: Option<u32>) -> Result<LinuxFile> {
        let path = match minor {
            None => String::from("/dev/nvidiactl"),
            Some(n) => format!("/dev/nvidia{n}"),
        };
        let c = CString::new(path).expect("no NUL in path");
        // SAFETY: valid C string; flags are plain constants.
        let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(Error::Os { op: "open /dev/nvidia*", errno: errno() });
        }
        Ok(LinuxFile { fd })
    }

    fn close(&mut self, file: LinuxFile) {
        // SAFETY: we own the fd.
        unsafe { libc::close(file.fd) };
    }

    fn fd_number(&self, file: &LinuxFile) -> i32 {
        file.fd
    }

    fn escape(&mut self, file: &LinuxFile, nr: u32, args: &mut [u8]) -> Result<()> {
        if args.len() > NV_ABSOLUTE_MAX_IOCTL_SIZE {
            return Err(Error::Os { op: "escape argument too large", errno: libc::EINVAL });
        }
        let ret = if args.len() > NV_IOC_SIZE_MAX {
            // Arguments the 14-bit ioctl size cannot describe go through NV_ESC_IOCTL_XFER_CMD.
            let mut x = nv_ioctl_xfer_t { cmd: nr, size: args.len() as u32, ptr: args.as_mut_ptr() as u64 };
            let req = nv_ioctl_request(NV_ESC_IOCTL_XFER_CMD, core::mem::size_of::<nv_ioctl_xfer_t>());
            // SAFETY: the driver reads/writes exactly the described buffers.
            unsafe { libc::ioctl(file.fd, req as _, x.as_bytes_mut().as_mut_ptr()) }
        } else {
            let req = nv_ioctl_request(nr, args.len());
            // SAFETY: as above.
            unsafe { libc::ioctl(file.fd, req as _, args.as_mut_ptr()) }
        };
        if ret < 0 {
            return Err(Error::Os { op: "NVIDIA ioctl", errno: errno() });
        }
        Ok(())
    }

    unsafe fn map(&mut self, file: &LinuxFile, len: usize) -> Result<*mut u8> {
        // The RM attached the mapping context to this fd; the VMA size must match it and the offset must be 0.
        // SAFETY: plain mmap of a driver-backed fd; the caller owns the result.
        let p = unsafe {
            libc::mmap(core::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.fd, 0)
        };
        if p == libc::MAP_FAILED {
            return Err(Error::Os { op: "mmap", errno: errno() });
        }
        Ok(p as *mut u8)
    }

    unsafe fn unmap(&mut self, ptr: *mut u8, len: usize) {
        // SAFETY: the caller passes a mapping from `map`.
        unsafe { libc::munmap(ptr as *mut libc::c_void, len) };
    }
}

/// Opens the RM through `/dev/nvidiactl` (version check + root client).
pub fn open_rm(policy: VersionPolicy) -> Result<RmClient<LinuxEscape>> {
    RmClient::open(LinuxEscape, policy)
}
