//! NVIDIA Resource Manager (RM) API ABI, matching open-gpu-kernel-modules
//! release [`RM_VERSION`] exactly.
//!
//! Struct and field names are kept identical to the C headers (hence the
//! non-Rust casing) so they can be checked mechanically against the real
//! headers: `tools/abi-probe` compiles a probe with gcc against the release's
//! headers and `tests/abi.rs` compares every size, offset and constant listed
//! there with these definitions. Sizes are also asserted at compile time.
//!
//! Sources (all under `src/common/sdk/nvidia/inc/` unless noted):
//! - escapes: `src/nvidia/arch/nvalloc/unix/include/nv_escape.h`, `nv-ioctl-numbers.h`, `nv-ioctl.h`,
//!   `nv-unix-nvos-params-wrappers.h`
//! - parameter blocks: `nvos.h`
//! - classes: `class/cl*.h`, `alloc/alloc_channel.h`
//! - controls: `ctrl/ctrl0000/*`, `ctrl/ctrl0080/*`, `ctrl/ctrl2080/*`, `ctrl/ctrla06c.h`, `ctrl/ctrlc36f.h`
//! - status codes: `nvstatuscodes.h` (generated into [`status`])

#![allow(non_camel_case_types, non_snake_case, clippy::upper_case_acronyms)]

pub mod classes;
pub mod ctrl;
pub mod escape;
pub mod flags;
pub mod methods;
pub mod nvos;
pub mod status;
pub mod v595;

/// The open-gpu-kernel-modules release the main definitions were taken from.
pub const RM_VERSION: &str = "620.70.06";

/// Which RM ABI the running driver speaks. Chosen at run time from the
/// version string the driver reports (`NV_ESC_CHECK_VERSION_STR`); only the
/// few structs listed in [`v595`] differ between the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Abi {
    /// open-gpu-kernel-modules 620.70.06 (the sibling modules).
    R620_70_06,
    /// open-gpu-kernel-modules 595.91.07 (Ubuntu's signed driver on Gojira); see [`v595`].
    R595_91_07,
}

impl Abi {
    /// Every ABI this crate implements, newest first.
    pub const ALL: [Abi; 2] = [Abi::R620_70_06, Abi::R595_91_07];

    /// The exact driver release string.
    pub const fn version(self) -> &'static str {
        match self {
            Abi::R620_70_06 => RM_VERSION,
            Abi::R595_91_07 => v595::RM_VERSION_595,
        }
    }

    /// The ABI for an exact release string.
    pub fn from_version(v: &str) -> Option<Abi> {
        Abi::ALL.into_iter().find(|a| a.version() == v)
    }

    /// The ABI with the same major version as `v` (for relaxed checks).
    pub fn same_major(v: &str) -> Option<Abi> {
        fn major(s: &str) -> &str {
            s.split('.').next().unwrap_or("")
        }
        let m = major(v);
        Abi::ALL.into_iter().find(|a| !m.is_empty() && major(a.version()) == m)
    }
}

/// Human-readable list of supported releases (for errors).
pub const SUPPORTED_VERSIONS: &str = "620.70.06 or 595.91.07";

/// An RM object handle (`NvHandle`).
pub type NvHandle = u32;

/// Plain-old-data marker for `#[repr(C)]` RM parameter blocks.
///
/// # Safety
/// Implementors must be `#[repr(C)]`, contain only integer fields or arrays
/// of them (no padding-sensitive invariants, no references), and be valid
/// for any bit pattern, including all zeroes.
pub unsafe trait Pod: Copy + 'static {
    /// An all-zero value (every RM parameter block starts out zeroed).
    fn zeroed() -> Self {
        // SAFETY: Pod types are valid for the all-zero bit pattern.
        unsafe { core::mem::zeroed() }
    }
    /// The raw bytes the kernel sees.
    fn as_bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: Pod types are plain integer data; any byte view is valid,
        // and writes through it keep the value valid (any bit pattern is).
        unsafe { core::slice::from_raw_parts_mut(self as *mut Self as *mut u8, core::mem::size_of::<Self>()) }
    }
    /// The raw bytes, read only.
    fn as_bytes(&self) -> &[u8] {
        // SAFETY: as above.
        unsafe { core::slice::from_raw_parts(self as *const Self as *const u8, core::mem::size_of::<Self>()) }
    }
}

macro_rules! pod {
    ($($t:ty),* $(,)?) => { $(unsafe impl $crate::rm::Pod for $t {})* };
}
pub(crate) use pod;

unsafe impl Pod for u32 {}
unsafe impl Pod for u64 {}

/// Builds a DRF field value: `value` placed at bits `hi:lo`.
pub const fn drf(field: (u32, u32), value: u32) -> u32 {
    let (hi, lo) = field;
    let width = hi - lo + 1;
    let mask = if width >= 32 { u32::MAX } else { (1u32 << width) - 1 };
    (value & mask) << lo
}

/// Copies a string into a fixed C char array, NUL terminated (truncating).
pub fn set_cstr(dst: &mut [u8], s: &str) {
    let n = core::cmp::min(s.len(), dst.len().saturating_sub(1));
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
    for b in &mut dst[n..] {
        *b = 0;
    }
}

/// Reads a NUL-terminated C char array as UTF-8 (lossy on invalid bytes: returns the valid prefix).
pub fn cstr(src: &[u8]) -> &str {
    let end = src.iter().position(|&b| b == 0).unwrap_or(src.len());
    match core::str::from_utf8(&src[..end]) {
        Ok(s) => s,
        Err(e) => core::str::from_utf8(&src[..e.valid_up_to()]).unwrap_or(""),
    }
}
