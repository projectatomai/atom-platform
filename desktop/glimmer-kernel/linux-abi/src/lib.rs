//! Linux x86-64 personality for the Glimmer kernel.
//!
//! Goal: run unmodified Linux programs built against glibc, in particular
//! NVIDIA's closed CUDA driver library (`libcuda.so`, pinned to 620.70.06),
//! on our own kernel. The process core (address spaces, threads, syscall
//! entry) belongs to the kernel and is reached through [`ProcessCore`]. The
//! NVIDIA resource manager is reached through [`nvdev::NvRm`], which binds to
//! the `nvidia-glue` crate's `rm_ioctl` / `rm_mmap_info`.
//!
//! Nothing in this crate has run on real hardware yet.

#![cfg_attr(not(any(test, feature = "std")), no_std)]

extern crate alloc;

pub mod core_api;
pub mod elf;
pub mod errno;
pub mod fd;
pub mod nvdev;
#[cfg(feature = "nvidia")]
pub mod nvglue;
pub mod sysno;
pub mod uvm;
#[cfg(feature = "nvidia")]
pub mod uvm_rm;
pub mod syscall;
pub mod vfs;

pub use core_api::ProcessCore;
