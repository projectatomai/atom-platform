//! Glimmer A/B boot chooser.
//!
//! This is the file the firmware starts (`\EFI\BOOT\BOOTX64.EFI`). It reads
//! the A/B state from a UEFI variable, picks a slot, records the attempt
//! *before* booting it (so a hang or crash counts against a trial), and
//! starts that slot's signed image with the firmware's own `LoadImage`, which
//! enforces Secure Boot. A slot that is missing, corrupt or not signed is
//! refused by the firmware and the chooser falls back to the other slot. If
//! nothing boots, it returns to the firmware, which moves on to the next boot
//! entry (on Gojira, the Linux-based Glimmer fallback).
//!
//! No passwords, prompts or menus: it is fully automatic.

#![no_std]
#![no_main]

#[allow(dead_code)]
mod state;

use core::ffi::c_void;
use state::{State, NONE};

type Handle = *mut c_void;
type Status = usize;
const SUCCESS: Status = 0;
const NOT_FOUND: Status = 0x8000_0000_0000_000e;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid(u32, u16, u16, [u8; 8]);

const LOADED_IMAGE_GUID: Guid = Guid(0x5b1b31a1, 0x9562, 0x11d2, [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const DEVICE_PATH_GUID: Guid = Guid(0x09576e91, 0x6d3f, 0x11d2, [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const VENDOR: Guid = Guid(state::VENDOR_GUID.0, state::VENDOR_GUID.1, state::VENDOR_GUID.2, state::VENDOR_GUID.3);

#[repr(C)]
struct Header {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

#[repr(C)]
pub struct SystemTable {
    hdr: Header,
    firmware_vendor: *const u16,
    firmware_revision: u32,
    console_in_handle: Handle,
    con_in: *mut c_void,
    console_out_handle: Handle,
    con_out: *mut TextOutput,
    stderr_handle: Handle,
    std_err: *mut c_void,
    runtime: *const Runtime,
    boot: *const Boot,
}

#[repr(C)]
struct TextOutput {
    reset: usize,
    output_string: extern "efiapi" fn(*mut TextOutput, *const u16) -> Status,
}

#[repr(C)]
struct Boot {
    hdr: Header,
    _tpl: [usize; 2],
    _pages: [usize; 3],
    allocate_pool: extern "efiapi" fn(u32, usize, *mut *mut u8) -> Status,
    free_pool: extern "efiapi" fn(*mut u8) -> Status,
    _events: [usize; 6],
    _install: [usize; 3],
    handle_protocol: extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status,
    _reserved: usize,
    _notify: usize,
    _locate: [usize; 3],
    load_image: extern "efiapi" fn(u8, Handle, *const u8, *const c_void, usize, *mut Handle) -> Status,
    start_image: extern "efiapi" fn(Handle, *mut usize, *mut *mut u16) -> Status,
    _exit: usize,
    unload_image: extern "efiapi" fn(Handle) -> Status,
    _exit_bs: usize,
    _mono: usize,
    stall: extern "efiapi" fn(usize) -> Status,
    set_watchdog_timer: extern "efiapi" fn(usize, u64, usize, *const u16) -> Status,
}

#[repr(C)]
struct Runtime {
    hdr: Header,
    _time: [usize; 4],
    _virt: [usize; 2],
    get_variable: extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut u8) -> Status,
    _next: usize,
    set_variable: extern "efiapi" fn(*const u16, *const Guid, u32, usize, *const u8) -> Status,
}

#[repr(C)]
struct LoadedImage {
    revision: u32,
    parent: Handle,
    system_table: *mut SystemTable,
    device: Handle,
    file_path: *const u8,
}

// ------------------------------------------------------------ output

fn serial_put(b: u8) {
    unsafe {
        let mut spins = 0;
        loop {
            let s: u8;
            core::arch::asm!("in al, dx", out("al") s, in("dx") 0x3fdu16, options(nostack));
            if s & 0x20 != 0 || spins > 100_000 {
                break;
            }
            spins += 1;
        }
        core::arch::asm!("out dx, al", in("dx") 0x3f8u16, in("al") b, options(nostack));
    }
}

struct Out(*mut SystemTable);

impl core::fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let mut buf = [0u16; 128];
        let mut n = 0;
        for c in s.chars() {
            if c == '\n' {
                serial_put(b'\r');
                buf[n] = '\r' as u16;
                n += 1;
            }
            if c.is_ascii() {
                serial_put(c as u8);
            }
            buf[n] = c as u16;
            n += 1;
            if n >= 120 {
                buf[n] = 0;
                unsafe { ((*(*self.0).con_out).output_string)((*self.0).con_out, buf.as_ptr()) };
                n = 0;
            }
        }
        buf[n] = 0;
        unsafe { ((*(*self.0).con_out).output_string)((*self.0).con_out, buf.as_ptr()) };
        Ok(())
    }
}

macro_rules! say {
    ($st:expr, $($t:tt)*) => {{
        use core::fmt::Write;
        let _ = writeln!(Out($st), $($t)*);
    }};
}

fn ucs2<const N: usize>(s: &str) -> [u16; N] {
    let mut b = [0u16; N];
    for (i, c) in s.chars().take(N - 1).enumerate() {
        b[i] = c as u16;
    }
    b
}

// ------------------------------------------------------------ variables

fn read_state(rt: &Runtime) -> State {
    let name = ucs2::<32>(state::STATE_VAR);
    let mut buf = [0u8; 64];
    let mut size = buf.len();
    let mut attr = 0u32;
    let s = (rt.get_variable)(name.as_ptr(), &VENDOR, &mut attr, &mut size, buf.as_mut_ptr());
    if s == SUCCESS { State::decode(&buf[..size]) } else { State::default() }
}

fn write_state(rt: &Runtime, s: &State) -> Status {
    let name = ucs2::<32>(state::STATE_VAR);
    let b = s.encode();
    (rt.set_variable)(name.as_ptr(), &VENDOR, state::NV_ATTR, b.len(), b.as_ptr())
}

fn write_slot(rt: &Runtime, slot: u8, trial: bool) {
    let name = ucs2::<32>(state::SLOT_VAR);
    let b = state::encode_slot(slot, trial);
    (rt.set_variable)(name.as_ptr(), &VENDOR, state::VOLATILE_ATTR, b.len(), b.as_ptr());
}

// ------------------------------------------------------------ device paths

/// Build "<device path of our own disk>/<file path>" in pool memory.
fn file_device_path(bs: &Boot, device: Handle, path: &str) -> Option<*mut u8> {
    let mut dp: *mut c_void = core::ptr::null_mut();
    if (bs.handle_protocol)(device, &DEVICE_PATH_GUID, &mut dp) != SUCCESS || dp.is_null() {
        return None;
    }
    // Length of the device path up to (not including) its end node.
    let mut len = 0usize;
    unsafe {
        let p = dp as *const u8;
        loop {
            let t = *p.add(len);
            let st = *p.add(len + 1);
            let l = u16::from_le_bytes([*p.add(len + 2), *p.add(len + 3)]) as usize;
            if t == 0x7f && st == 0xff || l < 4 {
                break;
            }
            len += l;
        }
    }
    let chars = path.chars().count() + 1;
    let file_node = 4 + chars * 2;
    let total = len + file_node + 4;
    let mut out: *mut u8 = core::ptr::null_mut();
    if (bs.allocate_pool)(2, total, &mut out) != SUCCESS {
        return None;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(dp as *const u8, out, len);
        let f = out.add(len);
        *f = 0x04; // media
        *f.add(1) = 0x04; // file path
        f.add(2).copy_from_nonoverlapping((file_node as u16).to_le_bytes().as_ptr(), 2);
        let mut i = 4;
        for c in path.chars() {
            f.add(i).copy_from_nonoverlapping((c as u16).to_le_bytes().as_ptr(), 2);
            i += 2;
        }
        *f.add(i) = 0;
        *f.add(i + 1) = 0;
        let e = out.add(len + file_node);
        *e = 0x7f;
        *e.add(1) = 0xff;
        *e.add(2) = 4;
        *e.add(3) = 0;
    }
    Some(out)
}

// ------------------------------------------------------------ main

#[unsafe(no_mangle)]
pub extern "efiapi" fn efi_main(image: Handle, st: *mut SystemTable) -> Status {
    let (bs, rt) = unsafe { (&*(*st).boot, &*(*st).runtime) };
    say!(st, "glimmer-ab: A/B boot chooser");

    let mut li: *mut c_void = core::ptr::null_mut();
    if (bs.handle_protocol)(image, &LOADED_IMAGE_GUID, &mut li) != SUCCESS {
        say!(st, "glimmer-ab: no loaded-image protocol");
        return NOT_FOUND;
    }
    let device = unsafe { (*(li as *const LoadedImage)).device };

    let mut s = read_state(rt);
    let before = s;
    let choice = s.choose();
    say!(
        st,
        "glimmer-ab: boot #{} good={} trial={} tries_left={} last_failed={}",
        s.boots,
        state::slot_name(before.good),
        state::slot_name(before.trial),
        before.tries,
        state::slot_name(s.last_failed)
    );
    if before.trial != NONE && s.trial == NONE {
        say!(st, "glimmer-ab: slot {} failed its trial; back on slot {}", state::slot_name(before.trial), state::slot_name(s.good));
    }

    for (i, &slot) in choice.order.iter().enumerate() {
        if slot == NONE {
            continue;
        }
        let trial = choice.trial && i == 0;
        // Record the attempt before booting: a hang counts as a failed try.
        let ws = write_state(rt, &s);
        if ws != SUCCESS {
            say!(st, "glimmer-ab: could not save state ({:#x})", ws);
        }
        write_slot(rt, slot, trial);

        let path = state::slot_path(slot);
        let Some(dp) = file_device_path(bs, device, path) else {
            say!(st, "glimmer-ab: no device path for {}", path);
            continue;
        };
        let mut child: Handle = core::ptr::null_mut();
        let ls = (bs.load_image)(0, image, dp, core::ptr::null(), 0, &mut child);
        (bs.free_pool)(dp);
        if ls != SUCCESS {
            // Missing, corrupt, or refused by Secure Boot.
            say!(st, "glimmer-ab: slot {} ({}) refused: status {:#x}", state::slot_name(slot), path, ls);
            s.load_failed(slot);
            continue;
        }
        say!(st, "glimmer-ab: starting slot {}{}", state::slot_name(slot), if trial { " (trial)" } else { "" });
        // Firmware watchdog: if the image hangs before taking over the
        // machine, the firmware resets and the chooser counts the try.
        (bs.set_watchdog_timer)(120, 0x1_0000, 0, core::ptr::null());
        let rs = (bs.start_image)(child, core::ptr::null_mut(), core::ptr::null_mut());
        (bs.set_watchdog_timer)(0, 0, 0, core::ptr::null());
        say!(st, "glimmer-ab: slot {} returned {:#x}", state::slot_name(slot), rs);
        (bs.unload_image)(child);
        s.load_failed(slot);
    }
    let _ = write_state(rt, &s);
    say!(st, "glimmer-ab: no slot booted; returning to firmware");
    (bs.stall)(2_000_000);
    NOT_FOUND
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        unsafe { core::arch::asm!("hlt") }
    }
}
