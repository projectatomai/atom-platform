//! The few UEFI boot-time calls the loader stage needs. Nothing here runs
//! after `exit_boot_services`.

use core::ffi::c_void;

pub type Handle = *mut c_void;
pub type Status = usize;
pub const SUCCESS: Status = 0;

#[repr(C)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

pub const GOP_GUID: Guid = Guid(0x9042a9de, 0x23dc, 0x4a38, [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a]);
pub const ACPI2_GUID: Guid = Guid(0x8868e871, 0xe4f1, 0x11d3, [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81]);

impl Guid {
    pub fn eq(&self, o: &Guid) -> bool {
        self.0 == o.0 && self.1 == o.1 && self.2 == o.2 && self.3 == o.3
    }
}

#[repr(C)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *const u16,
    pub firmware_revision: u32,
    pub console_in_handle: Handle,
    pub con_in: *mut c_void,
    pub console_out_handle: Handle,
    pub con_out: *mut TextOutput,
    pub stderr_handle: Handle,
    pub std_err: *mut TextOutput,
    pub runtime_services: *mut c_void,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: usize,
    pub configuration_table: *const ConfigurationTable,
}

#[repr(C)]
pub struct ConfigurationTable {
    pub guid: Guid,
    pub table: *const c_void,
}

#[repr(C)]
pub struct TextOutput {
    pub reset: usize,
    pub output_string: extern "efiapi" fn(*mut TextOutput, *const u16) -> Status,
}

#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    _raise_tpl: usize,
    _restore_tpl: usize,
    pub allocate_pages: extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status,
    _free_pages: usize,
    pub get_memory_map: extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status,
    pub allocate_pool: extern "efiapi" fn(u32, usize, *mut *mut u8) -> Status,
    _free_pool: usize,
    _events: [usize; 6],
    _protocols: [usize; 3],
    pub handle_protocol: extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status,
    _protocols2: [usize; 5],
    _load_image: usize,
    _start_image: usize,
    _exit: usize,
    _unload_image: usize,
    pub exit_boot_services: extern "efiapi" fn(Handle, usize) -> Status,
    _monotonic: usize,
    pub stall: extern "efiapi" fn(usize) -> Status,
    pub set_watchdog_timer: extern "efiapi" fn(usize, u64, usize, *const u16) -> Status,
    _connect: [usize; 2],
    _open_protocol: [usize; 3],
    _protocols_per_handle: usize,
    _locate_handle_buffer: usize,
    pub locate_protocol: extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Status,
}

#[repr(C)]
pub struct Gop {
    pub query_mode: extern "efiapi" fn(*mut Gop, u32, *mut usize, *mut *const GopModeInfo) -> Status,
    pub set_mode: extern "efiapi" fn(*mut Gop, u32) -> Status,
    _blt: usize,
    pub mode: *const GopMode,
}

#[repr(C)]
pub struct GopMode {
    pub max_mode: u32,
    pub mode: u32,
    pub info: *const GopModeInfo,
    pub size_of_info: usize,
    pub frame_buffer_base: u64,
    pub frame_buffer_size: usize,
}

#[repr(C)]
pub struct GopModeInfo {
    pub version: u32,
    pub hres: u32,
    pub vres: u32,
    pub pixel_format: u32,
    pub pixel_mask: [u32; 4],
    pub pixels_per_scan_line: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryDescriptor {
    pub ty: u32,
    pub pad: u32,
    pub phys: u64,
    pub virt: u64,
    pub pages: u64,
    pub attr: u64,
}

pub const LOADER_DATA: u32 = 2;


pub fn print(st: *mut SystemTable, s: &str) {
    let mut buf = [0u16; 256];
    let mut n = 0;
    for c in s.chars() {
        if c == '\n' {
            buf[n] = '\r' as u16;
            n += 1;
        }
        buf[n] = c as u16;
        n += 1;
        if n >= 250 {
            break;
        }
    }
    buf[n] = 0;
    unsafe {
        let out = (*st).con_out;
        ((*out).output_string)(out, buf.as_ptr());
    }
}

pub const GLOBAL_VARIABLE: Guid = Guid(0x8be4df61, 0x93ca, 0x11d2, [0xaa, 0x0d, 0x00, 0xe0, 0x98, 0x03, 0x2b, 0x8c]);

#[repr(C)]
pub struct RuntimeServices {
    pub hdr: TableHeader,
    _time: [usize; 4],
    pub set_virtual_address_map: extern "efiapi" fn(usize, usize, u32, *mut u8) -> Status,
    _convert_pointer: usize,
    pub get_variable: extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut u8) -> Status,
}

/// Reads a one-byte global UEFI variable such as "SecureBoot".
pub fn global_u8(st: *mut SystemTable, name: &str) -> Option<u8> {
    let mut n = [0u16; 32];
    for (i, c) in name.chars().take(31).enumerate() {
        n[i] = c as u16;
    }
    let mut v = [0u8; 8];
    let mut size = v.len();
    let mut attr = 0u32;
    unsafe {
        let rt = (*st).runtime_services as *const RuntimeServices;
        let s = ((*rt).get_variable)(n.as_ptr(), &GLOBAL_VARIABLE, &mut attr, &mut size, v.as_mut_ptr());
        if s == SUCCESS && size >= 1 { Some(v[0]) } else { None }
    }
}

pub const LOADED_IMAGE_GUID: Guid = Guid(0x5b1b31a1, 0x9562, 0x11d2, [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
pub const SIMPLE_FS_GUID: Guid = Guid(0x964e5b22, 0x6459, 0x11d2, [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);

#[repr(C)]
pub struct LoadedImage {
    pub revision: u32,
    pub parent: Handle,
    pub system_table: *mut SystemTable,
    pub device: Handle,
}

#[repr(C)]
pub struct SimpleFs {
    pub revision: u64,
    pub open_volume: extern "efiapi" fn(*mut SimpleFs, *mut *mut File) -> Status,
}

#[repr(C)]
pub struct File {
    pub revision: u64,
    pub open: extern "efiapi" fn(*mut File, *mut *mut File, *const u16, u64, u64) -> Status,
    pub close: extern "efiapi" fn(*mut File) -> Status,
    _delete: usize,
    pub read: extern "efiapi" fn(*mut File, *mut usize, *mut u8) -> Status,
}

/// Offsets inside EFI_FILE_INFO.
pub const FILE_INFO_SIZE: usize = 8;
pub const FILE_INFO_ATTR: usize = 72;
pub const FILE_INFO_NAME: usize = 80;
pub const FILE_DIRECTORY: u64 = 0x10;

pub const MEMORY_RUNTIME: u64 = 1 << 63;
