//! NVOS parameter blocks and allocation parameter structs (`nvos.h`,
//! `class/cl*.h`, `alloc/alloc_channel.h`, release 620.70.06).
//!
//! `NvP64` fields are `u64` holding a pointer in the caller's address space.

use super::{NvHandle, pod};
use core::mem::size_of;

/// `NV_ESC_RM_FREE`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS00_PARAMETERS {
    pub hRoot: NvHandle,
    pub hObjectParent: NvHandle,
    pub hObjectOld: NvHandle,
    pub status: u32,
}

/// `NV_ESC_RM_ALLOC_MEMORY` (Nv01AllocMemory).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS02_PARAMETERS {
    pub hRoot: NvHandle,
    pub hObjectParent: NvHandle,
    pub hObjectNew: NvHandle,
    pub hClass: u32,
    pub flags: u32,
    pub pMemory: u64,
    pub limit: u64,
    pub status: u32,
}

/// `NV_ESC_RM_ALLOC` (Nv04Alloc).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS21_PARAMETERS {
    pub hRoot: NvHandle,
    pub hObjectParent: NvHandle,
    pub hObjectNew: NvHandle,
    pub hClass: u32,
    pub pAllocParms: u64,
    pub paramsSize: u32,
    pub status: u32,
}

/// `NV_ESC_RM_ALLOC` with access rights (Nv04AllocWithAccess); selected by size.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS64_PARAMETERS {
    pub hRoot: NvHandle,
    pub hObjectParent: NvHandle,
    pub hObjectNew: NvHandle,
    pub hClass: u32,
    pub pAllocParms: u64,
    pub pRightsRequested: u64,
    pub paramsSize: u32,
    pub flags: u32,
    pub status: u32,
}

/// `NV_ESC_RM_MAP_MEMORY` (CPU mapping).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS33_PARAMETERS {
    pub hClient: NvHandle,
    pub hDevice: NvHandle,
    pub hMemory: NvHandle,
    pub offset: u64,
    pub length: u64,
    pub pLinearAddress: u64,
    pub status: u32,
    pub flags: u32,
}

/// `NV_ESC_RM_UNMAP_MEMORY`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS34_PARAMETERS {
    pub hClient: NvHandle,
    pub hDevice: NvHandle,
    pub hMemory: NvHandle,
    pub pLinearAddress: u64,
    pub status: u32,
    pub flags: u32,
}

/// `NV_ESC_RM_MAP_MEMORY_DMA` (GPU virtual mapping).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS46_PARAMETERS {
    pub hClient: NvHandle,
    pub hDevice: NvHandle,
    pub hDma: NvHandle,
    pub hMemory: NvHandle,
    pub offset: u64,
    pub length: u64,
    pub flags: u32,
    pub flags2: u32,
    pub kindOverride: u32,
    pub dmaOffset: u64,
    pub status: u32,
}

/// `NV_ESC_RM_UNMAP_MEMORY_DMA`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS47_PARAMETERS {
    pub hClient: NvHandle,
    pub hDevice: NvHandle,
    pub hDma: NvHandle,
    pub hMemory: NvHandle,
    pub flags: u32,
    pub dmaOffset: u64,
    pub size: u64,
    pub status: u32,
}

/// `NV_ESC_RM_CONTROL`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS54_PARAMETERS {
    pub hClient: NvHandle,
    pub hObject: NvHandle,
    pub cmd: u32,
    pub flags: u32,
    pub params: u64,
    pub paramsSize: u32,
    pub status: u32,
}

/// `NV_ESC_RM_DUP_OBJECT`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVOS55_PARAMETERS {
    pub hClient: NvHandle,
    pub hParent: NvHandle,
    pub hObject: NvHandle,
    pub hClientSrc: NvHandle,
    pub hObjectSrc: NvHandle,
    pub flags: u32,
    pub status: u32,
}

/// Alloc params for NV01_MEMORY_LOCAL_USER / NV01_MEMORY_SYSTEM / NV50_MEMORY_VIRTUAL (NVOS32 heap alloc).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV_MEMORY_ALLOCATION_PARAMS {
    pub owner: u32,
    pub r#type: u32,
    pub flags: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: i32,
    pub attr: u32,
    pub attr2: u32,
    pub format: u32,
    pub comprCovg: u32,
    pub zcullCovg: u32,
    pub rangeLo: u64,
    pub rangeHi: u64,
    pub size: u64,
    pub alignment: u64,
    pub offset: u64,
    pub limit: u64,
    pub address: u64,
    pub ctagOffset: u32,
    pub hVASpace: NvHandle,
    pub internalflags: u32,
    pub tag: u32,
    pub numaNode: i32,
}

/// Alloc params for FERMI_VASPACE_A.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV_VASPACE_ALLOCATION_PARAMETERS {
    pub index: u32,
    pub flags: u32,
    pub vaSize: u64,
    pub vaStartInternal: u64,
    pub vaLimitInternal: u64,
    pub bigPageSize: u32,
    pub vaBase: u64,
    pub pasid: u32,
}

/// Alloc params for KEPLER_CHANNEL_GROUP_A.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS {
    pub hObjectError: NvHandle,
    pub hObjectEccError: NvHandle,
    pub hVASpace: NvHandle,
    pub engineType: u32,
    pub bIsCallingContextVgpuPlugin: u8,
    pub reserved: u32,
    pub reserved2: NvHandle,
    pub internalFlags: u32,
}

/// Alloc params for FERMI_CONTEXT_SHARE_A.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV_CTXSHARE_ALLOCATION_PARAMETERS {
    pub hVASpace: NvHandle,
    pub flags: u32,
    pub subctxId: u32,
    pub reserved: NvHandle,
}

/// `NV_PROC_NAME_MAX_LENGTH` (nvlimits.h).
pub const NV_PROC_NAME_MAX_LENGTH: usize = 100;
/// `NV_MAX_SUBDEVICES` (nvlimits.h).
pub const NV_MAX_SUBDEVICES: usize = 8;

/// Alloc params for NV01_ROOT / NV01_ROOT_CLIENT (cl0000.h). Optional: a
/// client can also be allocated with no params.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV0000_ALLOC_PARAMETERS {
    pub hClient: NvHandle,
    pub processID: u32,
    pub processName: [u8; NV_PROC_NAME_MAX_LENGTH],
    pub pOsPidInfo: u64,
}

/// Alloc params for NV01_DEVICE_0 (cl0080.h).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV0080_ALLOC_PARAMETERS {
    pub deviceId: u32,
    pub hClientShare: NvHandle,
    pub hTargetClient: NvHandle,
    pub hTargetDevice: NvHandle,
    pub flags: u32,
    pub vaSpaceSize: u64,
    pub vaStartInternal: u64,
    pub vaLimitInternal: u64,
    pub vaMode: u32,
}

/// Alloc params for NV20_SUBDEVICE_0 (cl2080.h).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV2080_ALLOC_PARAMETERS {
    pub subDeviceId: u32,
}

/// Alloc params for NV01_MEMORY_VIRTUAL (cl0070.h).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV_MEMORY_VIRTUAL_ALLOCATION_PARAMS {
    pub offset: u64,
    pub limit: u64,
    pub hVASpace: NvHandle,
}

/// Alloc params for GT200_DEBUGGER (cl83de.h).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV83DE_ALLOC_PARAMETERS {
    pub hDebuggerClient_Obsolete: NvHandle,
    pub hAppClient: NvHandle,
    pub hClass3dObject: NvHandle,
}

/// alloc_channel.h
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV_MEMORY_DESC_PARAMS {
    pub base: u64,
    pub size: u64,
    pub addressSpace: u32,
    pub cacheAttrib: u32,
}

pub const CC_CHAN_ALLOC_IV_SIZE_DWORD: usize = 3;
pub const CC_CHAN_ALLOC_NONCE_SIZE_DWORD: usize = 8;

/// Alloc params for *_CHANNEL_GPFIFO_A (alloc_channel.h, `NV_CHANNELGPFIFO_ALLOCATION_PARAMETERS`).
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
    pub hHandleVASpace: NvHandle,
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

/// USERD layout of AMPERE_CHANNEL_GPFIFO_A (`AmpereAControlGPFifo`, clc56f.h).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AmpereAControlGPFifo {
    pub Ignored00: [u32; 0x10],
    pub Put: u32,
    pub Get: u32,
    pub Reference: u32,
    pub PutHi: u32,
    pub Ignored01: [u32; 0x2],
    pub TopLevelGet: u32,
    pub TopLevelGetHi: u32,
    pub GetHi: u32,
    pub Ignored02: [u32; 0x7],
    pub Ignored03: u32,
    pub Ignored04: [u32; 0x1],
    pub GPGet: u32,
    pub GPPut: u32,
    pub Ignored05: [u32; 0x5c],
}

pod!(
    NVOS00_PARAMETERS,
    NVOS02_PARAMETERS,
    NVOS21_PARAMETERS,
    NVOS64_PARAMETERS,
    NVOS33_PARAMETERS,
    NVOS34_PARAMETERS,
    NVOS46_PARAMETERS,
    NVOS47_PARAMETERS,
    NVOS54_PARAMETERS,
    NVOS55_PARAMETERS,
    NV_MEMORY_ALLOCATION_PARAMS,
    NV_VASPACE_ALLOCATION_PARAMETERS,
    NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS,
    NV_CTXSHARE_ALLOCATION_PARAMETERS,
    NV0000_ALLOC_PARAMETERS,
    NV0080_ALLOC_PARAMETERS,
    NV2080_ALLOC_PARAMETERS,
    NV_MEMORY_VIRTUAL_ALLOCATION_PARAMS,
    NV83DE_ALLOC_PARAMETERS,
    NV_MEMORY_DESC_PARAMS,
    NV_CHANNEL_ALLOC_PARAMS,
    AmpereAControlGPFifo,
);

/// Byte offset of `GPPut` inside USERD.
pub const USERD_GP_PUT_OFFSET: usize = core::mem::offset_of!(AmpereAControlGPFifo, GPPut);
/// Byte offset of `GPGet` inside USERD.
pub const USERD_GP_GET_OFFSET: usize = core::mem::offset_of!(AmpereAControlGPFifo, GPGet);

// Sizes as compiled by gcc from the 620.70.06 headers on x86_64 (tests/data/rm-abi.txt).
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<NVOS00_PARAMETERS>() == 16);
    assert!(size_of::<NVOS02_PARAMETERS>() == 48);
    assert!(size_of::<NVOS21_PARAMETERS>() == 32);
    assert!(size_of::<NVOS64_PARAMETERS>() == 48);
    assert!(size_of::<NVOS33_PARAMETERS>() == 48);
    assert!(size_of::<NVOS34_PARAMETERS>() == 32);
    assert!(size_of::<NVOS46_PARAMETERS>() == 64);
    assert!(size_of::<NVOS47_PARAMETERS>() == 48);
    assert!(size_of::<NVOS54_PARAMETERS>() == 32);
    assert!(size_of::<NVOS55_PARAMETERS>() == 28);
    assert!(size_of::<NV_MEMORY_ALLOCATION_PARAMS>() == 128);
    assert!(size_of::<NV_VASPACE_ALLOCATION_PARAMETERS>() == 56);
    assert!(size_of::<NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS>() == 32);
    assert!(size_of::<NV_CTXSHARE_ALLOCATION_PARAMETERS>() == 16);
    assert!(size_of::<NV0000_ALLOC_PARAMETERS>() == 120);
    assert!(size_of::<NV0080_ALLOC_PARAMETERS>() == 56);
    assert!(size_of::<NV2080_ALLOC_PARAMETERS>() == 4);
    assert!(size_of::<NV_MEMORY_VIRTUAL_ALLOCATION_PARAMS>() == 24);
    assert!(size_of::<NV83DE_ALLOC_PARAMETERS>() == 12);
    assert!(size_of::<NV_MEMORY_DESC_PARAMS>() == 24);
    assert!(size_of::<NV_CHANNEL_ALLOC_PARAMS>() == 376);
    assert!(size_of::<AmpereAControlGPFifo>() == 512);
    assert!(USERD_GP_PUT_OFFSET == 0x8c);
    assert!(USERD_GP_GET_OFFSET == 0x88);
};
