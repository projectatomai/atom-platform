//! nvidia-glue: NVIDIA's open GPU driver core on the Glimmer kernel.
//!
//! NVIDIA's open-gpu-kernel-modules ship two OS-agnostic cores, the resource
//! manager (`nv-kernel.o`) and the display core (`nv-modeset-kernel.o`). On
//! Linux a 50,000-line C layer connects them to the Linux kernel. This crate
//! is that layer for Glimmer, in Rust: every `os_*`, `nv_*` and `nvkms_*`
//! function the cores call, implemented on the [`Host`] trait.
//!
//! See README.md for the porting status and the boot sequence.
#![no_std]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;

pub mod bindings;
pub mod host;
pub mod log;
pub mod status;

mod fmt;
mod varargs;
mod thunks;

pub mod os;
pub mod nv;
pub mod kms;

pub mod driver;
pub mod rmapi;
pub mod uvm;

mod unimplemented;

pub use host::{install, BootFramebuffer, Cache, Host, PciAddr, PhysBlock};

/// The NVIDIA open-gpu-kernel-modules release these bindings and the cores
/// come from. Firmware files and user-space libraries must match it.
pub const VERSION: &str = "620.70.06";
