//! # gpu-compute
//!
//! Glimmer's native NVIDIA compute path: CUDA-style kernel launches on the
//! NVIDIA Resource Manager (RM) API alone, in the style of tinygrad's
//! `ops_nv.py` (no libcuda, and unlike tinygrad no nvidia-uvm either).
//!
//! - [`rm`]: the RM ABI of open-gpu-kernel-modules 620.70.06, plus the 595.91.07 variant
//!   selected at run time ([`rm::Abi`]) (escapes, NVOS
//!   parameter blocks, classes, controls, status codes), checked against the
//!   real headers.
//! - [`backend`]: the [`backend::Escape`] transport trait, the object-level
//!   [`backend::RmBackend`] trait and [`backend::RmClient`], the shared escape
//!   encoding that runs over any transport.
//! - `backend_linux` (`linux` feature): the transport over `/dev/nvidia*`.
//! - [`gpu`]: device open, memory, channels, pushbuffers, fences, QMD and launches.
//! - [`cubin`]: sm_89 cubin parsing.
//!
//! `no_std` + `alloc`. Nothing here has run on a GPU yet; see README.md.

#![cfg_attr(not(any(test, feature = "std")), no_std)]

extern crate alloc;

pub mod backend;
#[cfg(feature = "linux")]
pub mod backend_linux;
pub mod cubin;
pub mod error;
pub mod gpu;
pub mod rm;

pub use error::{Error, Result};
