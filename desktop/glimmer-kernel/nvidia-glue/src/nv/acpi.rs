//! ACPI methods (_DSM, _DOD, _DDC, _ROM, mux) and I2C adapters.
//!
//! These serve laptops (backlight, hybrid graphics mux, power source) and
//! boards whose VBIOS lives in ACPI. A desktop RTX 4090 needs none of them:
//! its VBIOS is on the card and display I2C/DDC runs through the GSP. So
//! every method reports "not supported", which the RM handles by falling
//! back to the card itself, exactly as on a Linux desktop without them.

use crate::bindings::*;
use crate::status::*;
use core::ffi::{c_char, c_int, c_void};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_acpi_methods_init(handles_present: *mut NvU32) {
    if !handles_present.is_null() {
        unsafe { *handles_present = 0 };
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_acpi_methods_uninit() {}
#[unsafe(no_mangle)]
pub extern "C" fn nv_acpi_d3cold_dsm_for_upstream_port(_nv: *mut nv_state_t, _a: *mut NvU8, _b: NvU32, _c: NvU32, _d: *mut NvU32) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_acpi_dsm_method(
    _nv: *mut nv_state_t, _a: *mut NvU8, _b: NvU32, _c: NvBool, _d: NvU32, _e: *mut c_void, _f: NvU16, _g: *mut NvU32, _h: *mut c_void, _i: *mut NvU16,
) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_acpi_ddc_method(_nv: *mut nv_state_t, _a: *mut c_void, _b: *mut NvU32, _c: NvBool) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_acpi_dod_method(_nv: *mut nv_state_t, _a: *mut NvU32, _b: *mut NvU32) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_acpi_rom_method(_nv: *mut nv_state_t, _a: *mut NvU32, _b: *mut NvU32) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_acpi_get_powersource(_ac: *mut NvU32) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_acpi_mux_method(_nv: *mut nv_state_t, _a: *mut NvU32, _b: NvU32, _c: *const c_char) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_i2c_add_adapter(_nv: *mut nv_state_t, _port: NvU32) -> *mut c_void {
    core::ptr::null_mut()
}
#[unsafe(no_mangle)]
pub extern "C" fn nv_i2c_del_adapter(_nv: *mut nv_state_t, _a: *mut c_void) {}
#[unsafe(no_mangle)]
pub extern "C" fn nv_i2c_unregister_clients(_nv: *mut nv_state_t) {}

#[unsafe(no_mangle)]
pub extern "C" fn nv_acquire_fabric_mgmt_cap(_fd: c_int, _dup: *mut c_int) -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}
