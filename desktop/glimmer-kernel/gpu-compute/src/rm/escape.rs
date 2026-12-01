//! Escape numbers and the escape-level parameter blocks (what the Linux
//! `/dev/nvidiactl` and `/dev/nvidiaN` ioctls carry, and what the in-kernel
//! glue's `rm_ioctl(file, nr, bytes)` receives).
//!
//! Sources: `nv_escape.h`, `nv-ioctl-numbers.h`, `nv-ioctl.h`,
//! `nv-unix-nvos-params-wrappers.h` (release 620.70.06).

use super::nvos::{NVOS02_PARAMETERS, NVOS33_PARAMETERS};
use super::pod;
use core::mem::size_of;

pub const NV_IOCTL_MAGIC: u32 = b'F' as u32;
pub const NV_IOCTL_BASE: u32 = 200;

// nv-ioctl-numbers.h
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

// nv_escape.h
pub const NV_ESC_RM_ALLOC_MEMORY: u32 = 0x27;
pub const NV_ESC_RM_ALLOC_OBJECT: u32 = 0x28;
pub const NV_ESC_RM_FREE: u32 = 0x29;
pub const NV_ESC_RM_CONTROL: u32 = 0x2A;
pub const NV_ESC_RM_ALLOC: u32 = 0x2B;
pub const NV_ESC_RM_DUP_OBJECT: u32 = 0x34;
pub const NV_ESC_RM_SHARE: u32 = 0x35;
pub const NV_ESC_RM_I2C_ACCESS: u32 = 0x39;
pub const NV_ESC_RM_IDLE_CHANNELS: u32 = 0x41;
pub const NV_ESC_RM_VID_HEAP_CONTROL: u32 = 0x4A;
pub const NV_ESC_RM_ACCESS_REGISTRY: u32 = 0x4D;
pub const NV_ESC_RM_MAP_MEMORY: u32 = 0x4E;
pub const NV_ESC_RM_UNMAP_MEMORY: u32 = 0x4F;
pub const NV_ESC_RM_GET_EVENT_DATA: u32 = 0x52;
pub const NV_ESC_RM_ALLOC_CONTEXT_DMA2: u32 = 0x54;
pub const NV_ESC_RM_ADD_VBLANK_CALLBACK: u32 = 0x56;
pub const NV_ESC_RM_MAP_MEMORY_DMA: u32 = 0x57;
pub const NV_ESC_RM_UNMAP_MEMORY_DMA: u32 = 0x58;
pub const NV_ESC_RM_BIND_CONTEXT_DMA: u32 = 0x59;
pub const NV_ESC_RM_EXPORT_OBJECT_TO_FD: u32 = 0x5C;
pub const NV_ESC_RM_IMPORT_OBJECT_FROM_FD: u32 = 0x5D;
pub const NV_ESC_RM_UPDATE_DEVICE_MAPPING_INFO: u32 = 0x5E;
pub const NV_ESC_RM_LOCKLESS_DIAGNOSTIC: u32 = 0x5F;

/// Largest argument the Linux driver accepts (`NV_ABSOLUTE_MAX_IOCTL_SIZE`, nv.h).
pub const NV_ABSOLUTE_MAX_IOCTL_SIZE: usize = 16384;
/// Largest size the ioctl request word can encode (14-bit `_IOC_SIZE`);
/// larger arguments go through [`NV_ESC_IOCTL_XFER_CMD`].
pub const NV_IOC_SIZE_MAX: usize = (1 << 14) - 1;

/// Linux ioctl request word for an escape: `_IOWR('F', nr, size)`.
pub const fn nv_ioctl_request(nr: u32, size: usize) -> u64 {
    const IOC_READ_WRITE: u64 = 3;
    (IOC_READ_WRITE << 30) | (((size as u64) & 0x3fff) << 16) | ((NV_IOCTL_MAGIC as u64) << 8) | (nr as u64 & 0xff)
}

// nv-ioctl.h -----------------------------------------------------------------

pub const NV_RM_API_VERSION_STRING_LENGTH: usize = 64;
pub const NV_RM_API_VERSION_CMD_STRICT: u32 = 0;
pub const NV_RM_API_VERSION_CMD_RELAXED: u32 = b'1' as u32;
pub const NV_RM_API_VERSION_CMD_QUERY: u32 = b'2' as u32;
pub const NV_RM_API_VERSION_REPLY_UNRECOGNIZED: u32 = 0;
pub const NV_RM_API_VERSION_REPLY_RECOGNIZED: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct nv_ioctl_xfer_t {
    pub cmd: u32,
    pub size: u32,
    pub ptr: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct nv_pci_info_t {
    pub domain: u32,
    pub bus: u8,
    pub slot: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct nv_ioctl_card_info_t {
    pub valid: u8,
    pub pci_info: nv_pci_info_t,
    pub gpu_id: u32,
    pub interrupt_line: u16,
    pub reg_address: u64,
    pub reg_size: u64,
    pub fb_address: u64,
    pub fb_size: u64,
    pub minor_number: u32,
    pub dev_name: [u8; 10],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct nv_ioctl_rm_api_version_t {
    pub cmd: u32,
    pub reply: u32,
    pub versionString: [u8; NV_RM_API_VERSION_STRING_LENGTH],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct nv_ioctl_register_fd_t {
    pub ctl_fd: i32,
}

/// `NV_ESC_RM_ALLOC_MEMORY` argument (issued on the device node).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct nv_ioctl_nvos02_parameters_with_fd {
    pub params: NVOS02_PARAMETERS,
    pub fd: i32,
}

/// `NV_ESC_RM_MAP_MEMORY` argument (issued on the control node; `fd` names
/// the device-node file that receives the mmap context).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct nv_ioctl_nvos33_parameters_with_fd {
    pub params: NVOS33_PARAMETERS,
    pub fd: i32,
}

pod!(
    nv_ioctl_xfer_t,
    nv_pci_info_t,
    nv_ioctl_card_info_t,
    nv_ioctl_rm_api_version_t,
    nv_ioctl_register_fd_t,
    nv_ioctl_nvos02_parameters_with_fd,
    nv_ioctl_nvos33_parameters_with_fd,
);

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<nv_ioctl_xfer_t>() == 16);
    assert!(size_of::<nv_pci_info_t>() == 12);
    assert!(size_of::<nv_ioctl_card_info_t>() == 72);
    assert!(size_of::<nv_ioctl_rm_api_version_t>() == 72);
    assert!(size_of::<nv_ioctl_register_fd_t>() == 4);
    assert!(size_of::<nv_ioctl_nvos02_parameters_with_fd>() == 56);
    assert!(size_of::<nv_ioctl_nvos33_parameters_with_fd>() == 56);
};
