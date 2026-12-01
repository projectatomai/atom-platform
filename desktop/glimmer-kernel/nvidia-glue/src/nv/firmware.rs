//! GSP firmware (Linux: request_firmware("nvidia/<version>/gsp_*.bin")).
#![allow(non_upper_case_globals)]
//!
//! On Ada (AD102, the RTX 4090) and Ampere the RM boots the GPU's GSP
//! processor with `gsp_ga10x.bin`; the host serves it from the boot modules
//! the loader read off the ESP (`\glimmer\modules\nvidia\<version>\`).

use crate::bindings::*;
use crate::host::host;
use core::ffi::c_void;

/// Firmware file name for a chip family, as nv-firmware.h names them.
pub fn firmware_name(kind: nv_firmware_type_t, family: nv_firmware_chip_family_t) -> Option<&'static str> {
    // Families: 1 TU10X, 2 TU11X, 3 GA100, 4 GA10X, 5 AD10X, 6 GH100,
    // 8 GB10X, 9 GB20X, 10 GR10X, 11 GB10Y, 12 GB20Y.
    let turing = matches!(family, 1 | 2 | 3);
    let modern = matches!(family, 4 | 5 | 6 | 8 | 9 | 10 | 11 | 12);
    if !turing && !modern {
        return None;
    }
    Some(match (kind, turing) {
        (nv_firmware_type_t_NV_FIRMWARE_TYPE_GSP, false) => "nvidia/620.70.06/gsp_ga10x.bin",
        (nv_firmware_type_t_NV_FIRMWARE_TYPE_GSP, true) => "nvidia/620.70.06/gsp_tu10x.bin",
        (nv_firmware_type_t_NV_FIRMWARE_TYPE_GSP_LOG, false) => "nvidia/620.70.06/gsp_log_ga10x.bin",
        (nv_firmware_type_t_NV_FIRMWARE_TYPE_GSP_LOG, true) => "nvidia/620.70.06/gsp_log_tu10x.bin",
        (nv_firmware_type_t_NV_FIRMWARE_TYPE_UCODES, false) => "nvidia/620.70.06/ucodes_ga10x.bin",
        (nv_firmware_type_t_NV_FIRMWARE_TYPE_UCODES, true) => "nvidia/620.70.06/ucodes_tu10x.bin",
        _ => return None,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_get_firmware(
    _nv: *mut nv_state_t,
    kind: nv_firmware_type_t,
    family: nv_firmware_chip_family_t,
    buf: *mut *const c_void,
    size: *mut NvU32,
) -> *const c_void {
    let Some(name) = firmware_name(kind, family) else {
        crate::nvlog!("no firmware for type {} family {}", kind, family);
        return core::ptr::null();
    };
    match host().firmware(name) {
        Some(data) => {
            unsafe {
                *buf = data.as_ptr() as *const c_void;
                *size = data.len() as NvU32;
            }
            crate::nvlog!("firmware {} ({} KiB)", name, data.len() / 1024);
            data.as_ptr() as *const c_void
        }
        None => {
            crate::nvlog!("firmware {} not found (put it in \\glimmer\\modules\\ on the ESP)", name);
            core::ptr::null()
        }
    }
}

/// Boot modules live for the life of the kernel; nothing to release.
#[unsafe(no_mangle)]
pub extern "C" fn nv_put_firmware(_handle: *const c_void) {}
