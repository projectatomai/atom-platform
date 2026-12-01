//! RM control commands and their parameter structs (release 620.70.06).

use super::pod;
use core::mem::size_of;

// ---- NV01_ROOT (0000) -------------------------------------------------------

/// ctrl0000system.h
pub const NV0000_CTRL_CMD_SYSTEM_GET_BUILD_VERSION_V2: u32 = 0x13e;
pub const NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_MAX_STRING_SIZE: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_PARAMS {
    pub driverVersionBuffer: [u8; NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_MAX_STRING_SIZE],
    pub versionBuffer: [u8; NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_MAX_STRING_SIZE],
    pub driverBranch: [u8; NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_MAX_STRING_SIZE],
    pub titleBuffer: [u8; NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_MAX_STRING_SIZE],
    pub changelistNumber: u32,
    pub officialChangelistNumber: u32,
}

/// ctrl0000gpu.h
pub const NV0000_CTRL_CMD_GPU_GET_ATTACHED_IDS: u32 = 0x201;
pub const NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2: u32 = 0x205;
pub const NV0000_CTRL_GPU_MAX_ATTACHED_GPUS: usize = 32;
pub const NV0000_CTRL_GPU_INVALID_ID: u32 = 0xffff_ffff;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV0000_CTRL_GPU_GET_ATTACHED_IDS_PARAMS {
    pub gpuIds: [u32; NV0000_CTRL_GPU_MAX_ATTACHED_GPUS],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS {
    pub gpuId: u32,
    pub gpuFlags: u32,
    pub deviceInstance: u32,
    pub subDeviceInstance: u32,
    pub sliStatus: u32,
    pub boardId: u32,
    pub gpuInstance: u32,
    pub numaId: i32,
}

// ---- NV01_DEVICE_0 (0080) ---------------------------------------------------

/// ctrl0080gpu.h
pub const NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2: u32 = 0x800292;
pub const NV0080_CTRL_GPU_CLASSLIST_MAX_SIZE: usize = 200;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV0080_CTRL_GPU_GET_CLASSLIST_V2_PARAMS {
    pub numClasses: u32,
    pub classList: [u32; NV0080_CTRL_GPU_CLASSLIST_MAX_SIZE],
}

// ---- NV20_SUBDEVICE_0 (2080) ------------------------------------------------

/// ctrl2080gpu.h
pub const NV2080_CTRL_CMD_GPU_GET_NAME_STRING: u32 = 0x20800110;
pub const NV2080_GPU_MAX_NAME_STRING_LENGTH: usize = 0x40;
pub const NV2080_CTRL_GPU_GET_NAME_STRING_FLAGS_TYPE_ASCII: u32 = 0;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS {
    pub gpuNameStringFlags: u32,
    pub gpuNameString: [u8; NV2080_GPU_MAX_NAME_STRING_LENGTH],
}

pub const NV2080_CTRL_CMD_GPU_GET_GID_INFO: u32 = 0x2080014a;
pub const NV2080_GPU_MAX_GID_LENGTH: usize = 0x100;
pub const NV2080_GPU_CMD_GPU_GET_GID_FLAGS_FORMAT: (u32, u32) = (1, 0);
pub const NV2080_GPU_CMD_GPU_GET_GID_FLAGS_FORMAT_BINARY: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV2080_CTRL_GPU_GET_GID_INFO_PARAMS {
    pub index: u32,
    pub flags: u32,
    pub length: u32,
    pub data: [u8; NV2080_GPU_MAX_GID_LENGTH],
}

/// ctrl2080gr.h / ctrl0080gr.h
pub const NV2080_CTRL_CMD_GR_GET_INFO: u32 = 0x20801201;
pub const NV2080_CTRL_GR_INFO_INDEX_THREAD_STACK_SCALING_FACTOR: u32 = 0x08;
/// Number of shader pipes (TPCs) on the subdevice.
pub const NV2080_CTRL_GR_INFO_INDEX_SHADER_PIPE_COUNT: u32 = 0x07;
pub const NV2080_CTRL_GR_INFO_INDEX_SHADER_PIPE_SUB_COUNT: u32 = 0x09;
pub const NV2080_CTRL_GR_INFO_INDEX_SM_VERSION: u32 = 0x0c;
pub const NV2080_CTRL_GR_INFO_INDEX_MAX_WARPS_PER_SM: u32 = 0x0d;
pub const NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_GPCS: u32 = 0x14;
pub const NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_TPC_PER_GPC: u32 = 0x17;
pub const NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_SM_PER_TPC: u32 = 0x20;
pub const NV2080_CTRL_GR_INFO_SM_VERSION_8_9: u32 = 0x809;

/// `NVXXXX_CTRL_XXX_INFO`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV2080_CTRL_GR_INFO {
    pub index: u32,
    pub data: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV2080_CTRL_GR_ROUTE_INFO {
    pub flags: u32,
    pub route: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV2080_CTRL_GR_GET_INFO_PARAMS {
    pub grInfoListSize: u32,
    /// Pointer to an array of [`NV2080_CTRL_GR_INFO`] (embedded pointer: the RM copies it in and out).
    pub grInfoList: u64,
    pub grRouteInfo: NV2080_CTRL_GR_ROUTE_INFO,
}

/// ctrl2080fb.h
pub const NV2080_CTRL_CMD_FB_FLUSH_GPU_CACHE: u32 = 0x2080130e;
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_MAX_ADDRESSES: usize = 500;
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_WRITE_BACK: (u32, u32) = (3, 3);
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_INVALIDATE: (u32, u32) = (4, 4);
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_FLUSH_MODE: (u32, u32) = (5, 5);
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_WRITE_BACK_YES: u32 = 1;
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_INVALIDATE_YES: u32 = 1;
pub const NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_FLUSH_MODE_FULL_CACHE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NV2080_CTRL_FB_FLUSH_GPU_CACHE_PARAMS {
    pub addressArray: [u64; NV2080_CTRL_FB_FLUSH_GPU_CACHE_MAX_ADDRESSES],
    pub addressArraySize: u32,
    pub addressAlign: u32,
    pub memBlockSizeBytes: u64,
    pub flags: u32,
}

// ---- channels ---------------------------------------------------------------

/// ctrlc36f.h: work-submit token to write to the usermode doorbell.
pub const NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN: u32 = 0xc36f0108;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN_PARAMS {
    pub workSubmitToken: u32,
}

/// ctrla06c.h: enable scheduling of a channel group (TSG).
pub const NVA06C_CTRL_CMD_GPFIFO_SCHEDULE: u32 = 0xa06c0101;

/// `NVA06C_CTRL_GPFIFO_SCHEDULE_PARAMS` (= `NVA06F_CTRL_GPFIFO_SCHEDULE_PARAMS`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NVA06C_CTRL_GPFIFO_SCHEDULE_PARAMS {
    pub bEnable: u8,
    pub bSkipSubmit: u8,
    pub bSkipEnable: u8,
}

/// Engine types (cl2080_notification.h).
pub const NV2080_ENGINE_TYPE_GRAPHICS: u32 = 0x1;
pub const NV2080_ENGINE_TYPE_COPY0: u32 = 0x9;

pod!(
    NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_PARAMS,
    NV0000_CTRL_GPU_GET_ATTACHED_IDS_PARAMS,
    NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS,
    NV0080_CTRL_GPU_GET_CLASSLIST_V2_PARAMS,
    NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS,
    NV2080_CTRL_GPU_GET_GID_INFO_PARAMS,
    NV2080_CTRL_GR_INFO,
    NV2080_CTRL_GR_ROUTE_INFO,
    NV2080_CTRL_GR_GET_INFO_PARAMS,
    NV2080_CTRL_FB_FLUSH_GPU_CACHE_PARAMS,
    NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN_PARAMS,
    NVA06C_CTRL_GPFIFO_SCHEDULE_PARAMS,
);

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_PARAMS>() == 1032);
    assert!(size_of::<NV0000_CTRL_GPU_GET_ATTACHED_IDS_PARAMS>() == 128);
    assert!(size_of::<NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS>() == 32);
    assert!(size_of::<NV0080_CTRL_GPU_GET_CLASSLIST_V2_PARAMS>() == 804);
    assert!(size_of::<NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS>() == 68);
    assert!(size_of::<NV2080_CTRL_GPU_GET_GID_INFO_PARAMS>() == 268);
    assert!(size_of::<NV2080_CTRL_GR_INFO>() == 8);
    assert!(size_of::<NV2080_CTRL_GR_ROUTE_INFO>() == 16);
    assert!(size_of::<NV2080_CTRL_GR_GET_INFO_PARAMS>() == 32);
    assert!(size_of::<NV2080_CTRL_FB_FLUSH_GPU_CACHE_PARAMS>() == 4024);
    assert!(size_of::<NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN_PARAMS>() == 4);
    assert!(size_of::<NVA06C_CTRL_GPFIFO_SCHEDULE_PARAMS>() == 3);
};
