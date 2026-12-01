//! UEFI runtime services, moved to the direct map by the loader: firmware
//! variables (A/B boot state) and machine reset. One caller at a time.

use crate::kapi::sync::SpinLock;
use core::ffi::c_void;

#[repr(C)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

pub const GLOBAL_VARIABLE: Guid = Guid(0x8be4df61, 0x93ca, 0x11d2, [0xaa, 0x0d, 0x00, 0xe0, 0x98, 0x03, 0x2b, 0x8c]);

pub const NON_VOLATILE: u32 = 1;
pub const BOOTSERVICE_ACCESS: u32 = 2;
pub const RUNTIME_ACCESS: u32 = 4;

#[repr(C)]
struct Rt {
    hdr: [u64; 3],
    _time: [usize; 4],
    _virt: [usize; 2],
    get_variable: extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut u8) -> usize,
    _next_name: usize,
    set_variable: extern "efiapi" fn(*const u16, *const Guid, u32, usize, *const u8) -> usize,
    _next_count: usize,
    reset_system: extern "efiapi" fn(u32, usize, usize, *const c_void) -> !,
}

static RT: SpinLock<u64> = SpinLock::new(0);

pub fn init(runtime_services: u64) {
    *RT.lock() = runtime_services;
}

pub fn available() -> bool {
    *RT.lock() != 0
}

fn name16(name: &str, out: &mut [u16; 64]) {
    let mut i = 0;
    for c in name.chars().take(63) {
        out[i] = c as u16;
        i += 1;
    }
    out[i] = 0;
}

/// Read a variable into `buf`. Returns (bytes, attributes).
pub fn get_variable(name: &str, guid: &Guid, buf: &mut [u8]) -> Option<(usize, u32)> {
    let rt = RT.lock();
    if *rt == 0 {
        return None;
    }
    let mut n = [0u16; 64];
    name16(name, &mut n);
    let mut size = buf.len();
    let mut attr = 0;
    let r = unsafe { ((*(*rt as *const Rt)).get_variable)(n.as_ptr(), guid, &mut attr, &mut size, buf.as_mut_ptr()) };
    if r == 0 { Some((size, attr)) } else { None }
}

/// Write (or with empty data, delete) a variable. Returns the EFI status.
pub fn set_variable(name: &str, guid: &Guid, attrs: u32, data: &[u8]) -> usize {
    let rt = RT.lock();
    if *rt == 0 {
        return usize::MAX;
    }
    let mut n = [0u16; 64];
    name16(name, &mut n);
    unsafe { ((*(*rt as *const Rt)).set_variable)(n.as_ptr(), guid, attrs, data.len(), data.as_ptr()) }
}

/// 0 = cold reset, 1 = warm reset, 2 = power off.
pub fn reset(kind: u32) -> ! {
    let rt = *RT.lock();
    if rt != 0 {
        unsafe { ((*(rt as *const Rt)).reset_system)(kind, 0, 0, core::ptr::null()) }
    }
    crate::arch::halt_forever()
}
