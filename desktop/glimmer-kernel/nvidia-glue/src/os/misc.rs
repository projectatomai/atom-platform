//! Process identity, privileges, debugging, version, registry defaults and
//! the platform facts the cores ask about.
//!
//! Glimmer has no users or passwords: the kernel itself is the only caller of
//! the GPU driver for now, so every privilege check passes. When user
//! programs reach the GPU (CUDA), the check moves to the per-process handle
//! in `rmapi`, not to a user identity.

use super::mem::c_str;
use crate::bindings::*;
use crate::host::host;
use crate::status::*;
use core::ffi::{c_char, c_int, c_void};

// ------------------------------------------------------- global variables
// The cores read these as plain C globals (os-interface.h, nv.h).

#[unsafe(no_mangle)]
pub static mut os_page_size: NvU64 = 4096;
#[unsafe(no_mangle)]
pub static mut os_page_mask: NvU64 = !0xfff;
#[unsafe(no_mangle)]
pub static mut os_page_shift: NvU8 = 12;
#[unsafe(no_mangle)]
pub static mut os_max_page_size: NvU64 = 2 * 1024 * 1024;
#[unsafe(no_mangle)]
pub static mut os_cc_enabled: NvBool = 0;
#[unsafe(no_mangle)]
pub static mut os_cc_sev_snp_enabled: NvBool = 0;
#[unsafe(no_mangle)]
pub static mut os_cc_sme_enabled: NvBool = 0;
#[unsafe(no_mangle)]
pub static mut os_cc_snp_vtom_enabled: NvBool = 0;
#[unsafe(no_mangle)]
pub static mut os_cc_tdx_enabled: NvBool = 0;
#[unsafe(no_mangle)]
pub static mut os_tdisp_enabled: NvBool = 0;
#[unsafe(no_mangle)]
pub static mut os_dma_buf_enabled: NvBool = 0;
#[unsafe(no_mangle)]
pub static mut os_imex_channel_is_supported: NvBool = 0;
#[unsafe(no_mangle)]
pub static mut nvidia_caps_root: *mut nv_cap_t = core::ptr::null_mut();

// ------------------------------------------------------ process identity

#[unsafe(no_mangle)]
pub extern "C" fn os_get_current_process() -> NvU32 {
    // The kernel is process 1 until there are user processes.
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_get_current_process_name(buf: *mut c_char, len: NvU32) {
    let name = b"glimmer\0";
    let n = (len as usize).min(name.len());
    if n == 0 {
        return;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(name.as_ptr() as *const c_char, buf, n);
        *buf.add(n - 1) = 0;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_get_current_thread(tid: *mut NvU64) -> NV_STATUS {
    unsafe { *tid = if host().in_interrupt() { 0 } else { 1 + host().cpu_id() as u64 } };
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_current_process_flags() -> NvU32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn os_is_administrator() -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn os_check_access(_right: RsAccessRight) -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_get_euid(uid: *mut NvU32) -> NV_STATUS {
    unsafe { *uid = 0 };
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_pid_info() -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn os_put_pid_info(_p: *mut c_void) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_find_ns_pid(_p: *mut c_void, ns_pid: *mut NvU32) -> NV_STATUS {
    unsafe { *ns_pid = os_get_current_process() };
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn os_is_init_ns() -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_max_user_va() -> NvU64 {
    0x0000_7fff_ffff_f000
}

// -------------------------------------------------------------- debugging

#[unsafe(no_mangle)]
pub extern "C" fn os_dbg_init() {}

#[unsafe(no_mangle)]
pub extern "C" fn os_dbg_set_level(level: NvU32) {
    crate::nv::print::set_level(level);
}

#[unsafe(no_mangle)]
pub extern "C" fn os_dbg_breakpoint() {}

#[unsafe(no_mangle)]
pub extern "C" fn os_dump_stack() {
    crate::nvlog!("os_dump_stack (no unwinder yet)");
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_bug_check(code: NvU32, msg: *const c_char) {
    crate::nvlog!("BUG {:#x}: {}", code, unsafe { c_str(msg) });
}

#[unsafe(no_mangle)]
pub extern "C" fn os_add_record_for_crashLog(_p: *mut c_void, _size: NvU32) {}

#[unsafe(no_mangle)]
pub extern "C" fn os_delete_record_for_crashLog(_p: *mut c_void) {}

#[unsafe(no_mangle)]
pub extern "C" fn os_disable_console_access() {}

#[unsafe(no_mangle)]
pub extern "C" fn os_enable_console_access() {}

// ---------------------------------------------------------------- version

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_get_version_info(v: *mut os_version_info) -> NV_STATUS {
    unsafe {
        (*v).os_major_version = 0;
        (*v).os_minor_version = 1;
        (*v).os_build_number = 0;
        (*v).os_build_version_str = c"glimmer".as_ptr();
        (*v).os_build_date_plus_str = c"glimmer kernel".as_ptr();
    }
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_get_is_openrm(is_openrm: *mut NvBool) -> NV_STATUS {
    unsafe { *is_openrm = 1 };
    NV_OK
}

// --------------------------------------------------------------- platform

#[unsafe(no_mangle)]
pub extern "C" fn os_is_efi_enabled() -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_get_acpi_rsdp_from_uefi(addr: *mut NvU32) -> NV_STATUS {
    if addr.is_null() {
        return NV_ERR_INVALID_STATE;
    }
    let rsdp = host().acpi_rsdp();
    unsafe { *addr = rsdp as NvU32 };
    if rsdp == 0 || rsdp > u32::MAX as u64 { NV_ERR_OPERATING_SYSTEM } else { NV_OK }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_get_smbios_header(addr: *mut NvU64) -> NV_STATUS {
    match host().smbios() {
        Some((a, _)) => {
            unsafe { *addr = a };
            NV_OK
        }
        None => NV_ERR_NOT_SUPPORTED,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_get_random_bytes(buf: *mut NvU8, len: NvU16) -> NV_STATUS {
    host().random(unsafe { core::slice::from_raw_parts_mut(buf, len as usize) });
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn os_is_vgx_hyper() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn os_is_grid_supported() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_grid_csp_support() -> NvU32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn os_is_nvswitch_present() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn os_device_vm_present() -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "C" fn os_supports_kernel_suspend_notifiers() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_reclaimable_memory_usage() -> NvU64 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn os_imex_channel_count() -> NvS32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn os_imex_channel_get(_descriptor: NvU64) -> NvS32 {
    -1
}

#[unsafe(no_mangle)]
pub extern "C" fn os_nv_cap_validate_and_dup_fd(_cap: *const nv_cap_t, _fd: c_int) -> c_int {
    -1
}

#[unsafe(no_mangle)]
pub extern "C" fn os_nv_cap_close_fd(_fd: c_int) {}

#[unsafe(no_mangle)]
pub extern "C" fn os_nv_cap_create_dir_entry(_parent: *mut nv_cap_t, _name: *const c_char, _mode: c_int) -> *mut nv_cap_t {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn os_nv_cap_create_file_entry(_parent: *mut nv_cap_t, _name: *const c_char, _mode: c_int) -> *mut nv_cap_t {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn os_nv_cap_destroy_entry(_cap: *mut nv_cap_t) {}

// --------------------------------------------------------------- registry

/// The module parameters Linux passes to the RM at load (nv-reg.h defaults,
/// dumped from 620.70.06). The RM reads them back through nv_parms and
/// os_registry_init.
macro_rules! parms {
    ($( $name:literal = $val:literal ),* $(,)?) => {
        static mut PARM_VALUES: [NvU32; [$($val as u32),*].len()] = [$($val),*];
        const PARM_NAMES: [&core::ffi::CStr; [$($val as u32),*].len()] = [$($name),*];
    };
}
parms! {
    c"ResmanDebugLevel" = 0xffffffff, c"RmLogonRC" = 0x1, c"ModifyDeviceFiles" = 0x1,
    c"DeviceFileUID" = 0x0, c"DeviceFileGID" = 0x0, c"DeviceFileMode" = 0x1b6,
    c"InitializeSystemMemoryAllocations" = 0x1, c"EnableMSI" = 0x1, c"EnablePCIeGen3" = 0x0,
    c"MemoryPoolSize" = 0x0, c"KMallocHeapMaxSize" = 0x0, c"VMallocHeapMaxSize" = 0x0,
    c"IgnoreMMIOCheck" = 0x0, c"EnableStreamMemOPs" = 0x0, c"EnableNUMA" = 0x0,
    c"NvLinkDisable" = 0x0, c"RmProfilingAdminOnly" = 0x1, c"PreserveVideoMemoryAllocations" = 0x2,
    c"UseKernelSuspendNotifiers" = 0x1, c"EnableS0ixPowerManagement" = 0x0,
    c"S0ixPowerManagementVideoMemoryThreshold" = 0x100, c"DynamicPowerManagement" = 0x3,
    c"DynamicPowerManagementVideoMemoryThreshold" = 0xc8, c"TegraGpuPgMask" = 0xffffffff,
    c"RegisterPCIDriver" = 0x1, c"EnablePCIeErrorRecovery" = 0x1,
    c"EnablePCIERelaxedOrderingMode" = 0x0, c"EnableResizableBar" = 0x0,
    c"EnableGpuFirmware" = 0x12, c"EnableGpuFirmwareLogs" = 0x2, c"RmNvlinkBandwidthLinkCount" = 0x0,
    c"EnableDbgBreakpoint" = 0x0, c"OpenRmEnableUnsupportedGpus" = 0x1, c"DmaRemapPeerMmio" = 0x1,
    c"ImexChannelCount" = 0x800, c"CreateImexChannel0" = 0x0, c"EnableSystemMemoryPools" = 0x211,
    c"OsEnableCxlSupport" = 0x1, c"EnableDebuggerInterface" = 0x0, c"GpuInitOnProbe" = 0x2,
}

/// `nv_parm_t nv_parms[]`, NULL-terminated. Built on first use.
#[unsafe(no_mangle)]
pub static mut nv_parms: [nv_parm_t; PARM_NAMES.len() + 1] =
    [nv_parm_t { name: core::ptr::null_mut(), data: core::ptr::null_mut() }; PARM_NAMES.len() + 1];

pub fn init_parms() {
    #[allow(static_mut_refs)]
    unsafe {
        for (i, n) in PARM_NAMES.iter().enumerate() {
            nv_parms[i] = nv_parm_t { name: n.as_ptr() as *mut c_char, data: &mut PARM_VALUES[i] };
        }
    }
}

/// Override one parameter before the RM starts (for example
/// `set_parm("EnableResizableBar", 1)`).
pub fn set_parm(name: &str, value: u32) -> bool {
    #[allow(static_mut_refs)]
    unsafe {
        for (i, n) in PARM_NAMES.iter().enumerate() {
            if n.to_bytes() == name.as_bytes() {
                PARM_VALUES[i] = value;
                return true;
            }
        }
    }
    false
}

/// Same as Linux: hand every module parameter to the RM's registry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_registry_init() -> NV_STATUS {
    init_parms();
    #[allow(static_mut_refs)]
    unsafe {
        for i in 0..PARM_NAMES.len() {
            rm_write_registry_dword(core::ptr::null_mut(), core::ptr::null_mut(), PARM_NAMES[i].as_ptr(), PARM_VALUES[i]);
        }
    }
    NV_OK
}

/// Called by the RM around vGPU migration; there is no UVM driver yet.
#[unsafe(no_mangle)]
pub extern "C" fn nv_uvm_suspend() -> NV_STATUS {
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_uvm_resume() -> NV_STATUS {
    NV_OK
}
