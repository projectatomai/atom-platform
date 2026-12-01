//! PCI configuration space, port I/O and kernel mappings of physical memory
//! (`os_pci_*`, `os_io_*`, `os_map_kernel_space`).

use super::mem::heap_new;
use crate::bindings::*;
use crate::host::{host, Cache, PciAddr};
use crate::status::*;
use core::ffi::c_void;

/// os_pci_init_handle hands out one of these per device, kept for the life
/// of the kernel (the cores keep the handle; Linux never frees it either).
#[repr(C)]
pub struct PciHandle {
    pub addr: PciAddr,
}

pub unsafe fn pci_handle(addr: PciAddr) -> *mut c_void {
    unsafe {
        let p = heap_new::<PciHandle>();
        if !p.is_null() {
            (*p).addr = addr;
        }
        p as *mut c_void
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_pci_init_handle(
    domain: NvU32,
    bus: NvU8,
    slot: NvU8,
    function: NvU8,
    vendor: *mut NvU16,
    device: *mut NvU16,
) -> *mut c_void {
    let addr = PciAddr { segment: domain as u16, bus, device: slot, function };
    let h = host();
    if !h.pci_present(addr) {
        return core::ptr::null_mut();
    }
    let id = h.pci_read(addr, 0, 4);
    unsafe {
        if !vendor.is_null() {
            *vendor = id as u16;
        }
        if !device.is_null() {
            *device = (id >> 16) as u16;
        }
        pci_handle(addr)
    }
}

unsafe fn addr_of(handle: *mut c_void) -> Option<PciAddr> {
    if handle.is_null() { None } else { Some(unsafe { (*(handle as *const PciHandle)).addr }) }
}

macro_rules! pci_read {
    ($name:ident, $ty:ty, $w:literal) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(handle: *mut c_void, offset: NvU32, out: *mut $ty) -> NV_STATUS {
            let Some(a) = (unsafe { addr_of(handle) }) else {
                return NV_ERR_INVALID_ARGUMENT;
            };
            if offset >= 4096 {
                unsafe { *out = !0 };
                return NV_ERR_NOT_SUPPORTED;
            }
            unsafe { *out = host().pci_read(a, offset as u16, $w) as $ty };
            NV_OK
        }
    };
}
macro_rules! pci_write {
    ($name:ident, $ty:ty, $w:literal) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(handle: *mut c_void, offset: NvU32, value: $ty) -> NV_STATUS {
            let Some(a) = (unsafe { addr_of(handle) }) else {
                return NV_ERR_INVALID_ARGUMENT;
            };
            if offset >= 4096 {
                return NV_ERR_NOT_SUPPORTED;
            }
            host().pci_write(a, offset as u16, $w, value as u32);
            NV_OK
        }
    };
}
pci_read!(os_pci_read_byte, NvU8, 1);
pci_read!(os_pci_read_word, NvU16, 2);
pci_read!(os_pci_read_dword, NvU32, 4);
pci_write!(os_pci_write_byte, NvU8, 1);
pci_write!(os_pci_write_word, NvU16, 2);
pci_write!(os_pci_write_dword, NvU32, 4);

#[unsafe(no_mangle)]
pub extern "C" fn os_pci_remove_supported() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn os_pci_remove(_handle: *mut c_void) {}

#[unsafe(no_mangle)]
pub extern "C" fn os_io_read_byte(port: NvU32) -> NvU8 {
    host().port_read(port as u16, 1) as NvU8
}
#[unsafe(no_mangle)]
pub extern "C" fn os_io_read_word(port: NvU32) -> NvU16 {
    host().port_read(port as u16, 2) as NvU16
}
#[unsafe(no_mangle)]
pub extern "C" fn os_io_read_dword(port: NvU32) -> NvU32 {
    host().port_read(port as u16, 4)
}
#[unsafe(no_mangle)]
pub extern "C" fn os_io_write_byte(port: NvU32, v: NvU8) {
    host().port_write(port as u16, 1, v as u32)
}
#[unsafe(no_mangle)]
pub extern "C" fn os_io_write_word(port: NvU32, v: NvU16) {
    host().port_write(port as u16, 2, v as u32)
}
#[unsafe(no_mangle)]
pub extern "C" fn os_io_write_dword(port: NvU32, v: NvU32) {
    host().port_write(port as u16, 4, v)
}

/// The cores' NV_MEMORY_* cache types to ours.
pub fn cache_of(mode: NvU32) -> Cache {
    match mode {
        NV_MEMORY_CACHED => Cache::WriteBack,
        NV_MEMORY_WRITECOMBINED => Cache::WriteCombined,
        _ => Cache::Uncached,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn os_map_kernel_space(start: NvU64, size: NvU64, mode: NvU32) -> *mut c_void {
    if size == 0 {
        return core::ptr::null_mut();
    }
    host().map_phys(start, size, cache_of(mode)) as *mut c_void
}

#[unsafe(no_mangle)]
pub extern "C" fn os_unmap_kernel_space(addr: *mut c_void, size: NvU64) {
    if !addr.is_null() {
        host().unmap_phys(addr as *mut u8, size)
    }
}

/// Confidential-computing variant: no protected ranges on our platform.
#[unsafe(no_mangle)]
pub extern "C" fn os_map_device_paddr_range_protected(start: NvU64, size: NvU64) -> *mut c_void {
    os_map_kernel_space(start, size, NV_MEMORY_UNCACHED)
}

#[unsafe(no_mangle)]
pub extern "C" fn os_flush_cpu_cache_all() -> NV_STATUS {
    host().flush_caches();
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn os_flush_user_cache() -> NV_STATUS {
    NV_ERR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "C" fn os_flush_cpu_write_combine_buffer() {
    unsafe { core::arch::x86_64::_mm_sfence() };
}

/// GeForce cards have no PCIe function-level reset we drive.
#[unsafe(no_mangle)]
pub extern "C" fn os_is_bif_reset_supported(_h: *mut c_void) -> NvBool {
    0
}
