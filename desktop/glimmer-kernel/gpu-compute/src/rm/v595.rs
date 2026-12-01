//! The parts of the RM ABI that differ in open-gpu-kernel-modules 595.91.07
//! (the driver Ubuntu ships on Gojira). Everything not listed here is
//! byte-identical to the 620.70.06 definitions in the sibling modules; that
//! claim is checked by `tests/abi.rs` against `tests/data/rm-abi-595.91.07.txt`,
//! which gcc printed from the 595.91.07 headers.
//!
//! Differences (595 vs 620):
//! - `NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS`: no `reserved`, `reserved2`, `internalFlags` (20 vs 32 bytes).
//! - `NV_CTXSHARE_ALLOCATION_PARAMETERS`: no trailing `reserved` (12 vs 16 bytes).
//! - `NV_CHANNEL_ALLOC_PARAMS`: no `hHandleVASpace` (368 vs 376 bytes; later fields move up).
//! - `NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_*` bit fields start one bit lower.

use super::NvHandle;
use super::nvos::{
    CC_CHAN_ALLOC_IV_SIZE_DWORD, CC_CHAN_ALLOC_NONCE_SIZE_DWORD, NV_MAX_SUBDEVICES, NV_MEMORY_DESC_PARAMS,
};
use super::pod;
use core::mem::size_of;

pub const RM_VERSION_595: &str = "595.91.07";

/// Alloc params for KEPLER_CHANNEL_GROUP_A (595.91.07).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS {
    pub hObjectError: NvHandle,
    pub hObjectEccError: NvHandle,
    pub hVASpace: NvHandle,
    pub engineType: u32,
    pub bIsCallingContextVgpuPlugin: u8,
}

/// Alloc params for FERMI_CONTEXT_SHARE_A (595.91.07).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV_CTXSHARE_ALLOCATION_PARAMETERS {
    pub hVASpace: NvHandle,
    pub flags: u32,
    pub subctxId: u32,
}

/// Alloc params for *_CHANNEL_GPFIFO_A (595.91.07).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV_CHANNEL_ALLOC_PARAMS {
    pub hObjectError: NvHandle,
    pub hObjectBuffer: NvHandle,
    pub gpFifoOffset: u64,
    pub gpFifoEntries: u32,
    pub flags: u32,
    pub hContextShare: NvHandle,
    pub hVASpace: NvHandle,
    pub hUserdMemory: [NvHandle; NV_MAX_SUBDEVICES],
    pub userdOffset: [u64; NV_MAX_SUBDEVICES],
    pub engineType: u32,
    pub cid: u32,
    pub subDeviceId: u32,
    pub hObjectEccError: NvHandle,
    pub instanceMem: NV_MEMORY_DESC_PARAMS,
    pub userdMem: NV_MEMORY_DESC_PARAMS,
    pub ramfcMem: NV_MEMORY_DESC_PARAMS,
    pub mthdbufMem: NV_MEMORY_DESC_PARAMS,
    pub hPhysChannelGroup: NvHandle,
    pub internalFlags: u32,
    pub errorNotifierMem: NV_MEMORY_DESC_PARAMS,
    pub eccErrorNotifierMem: NV_MEMORY_DESC_PARAMS,
    pub ProcessID: u32,
    pub SubProcessID: u32,
    pub encryptIv: [u32; CC_CHAN_ALLOC_IV_SIZE_DWORD],
    pub decryptIv: [u32; CC_CHAN_ALLOC_IV_SIZE_DWORD],
    pub hmacNonce: [u32; CC_CHAN_ALLOC_NONCE_SIZE_DWORD],
    pub tpcConfigID: u32,
}

pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_APERTURE: (u32, u32) = (1, 0);
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_WRITE_BACK: (u32, u32) = (2, 2);
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_INVALIDATE: (u32, u32) = (3, 3);
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_FLUSH_MODE: (u32, u32) = (4, 4);

pod!(NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS, NV_CTXSHARE_ALLOCATION_PARAMETERS, NV_CHANNEL_ALLOC_PARAMS);

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS>() == 20);
    assert!(size_of::<NV_CTXSHARE_ALLOCATION_PARAMETERS>() == 12);
    assert!(size_of::<NV_CHANNEL_ALLOC_PARAMS>() == 368);
};
