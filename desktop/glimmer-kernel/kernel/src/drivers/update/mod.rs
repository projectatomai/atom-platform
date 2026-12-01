//! A/B updates, kernel side.
//!
//! The boot chooser (`ab-boot/`, the firmware's BOOTX64.EFI) picks slot A or
//! B and leaves a volatile `GlimmerSlot` variable saying which slot this is
//! and whether it is on trial. This module:
//! - reads that, and the persistent `GlimmerBoot` state, through UEFI
//!   runtime services;
//! - blesses a trial slot once the kernel has run healthy for
//!   `HEALTHY_MS` (drivers up, idle loop running, watchdog fed);
//! - stages a freshly written image as the next trial (`stage_other`).
//!
//! A trial that hangs never gets blessed: the hardware watchdog resets the
//! machine, the chooser spends the trial's last try, then boots the good
//! slot again.

#[allow(dead_code)]
#[path = "../../../../ab-boot/src/state.rs"]
mod state;

use super::hal;
use crate::log;
use alloc::format;
use alloc::string::String;
use boot_abi::BootInfo;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
pub use state::State;

/// How long a trial kernel must run healthy before it is blessed.
pub const HEALTHY_MS: u64 = 15_000;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);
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
struct Runtime {
    hdr: Header,
    _time: [usize; 4],
    _virt: [usize; 2],
    get_variable: extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut u8) -> usize,
    _next: usize,
    set_variable: extern "efiapi" fn(*const u16, *const Guid, u32, usize, *const u8) -> usize,
    _mono: usize,
    reset_system: extern "efiapi" fn(u32, usize, usize, *const u8) -> !,
}

static RT: AtomicU64 = AtomicU64::new(0);
static SLOT: AtomicU8 = AtomicU8::new(state::NONE);
static TRIAL: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
static RT_LOCK: hal::Spin<()> = hal::Spin::new(());

/// Virtual address of the UEFI runtime services table, if the loader
/// passed one (it must have called SetVirtualAddressMap into the direct map).
fn runtime_ptr(_info: &BootInfo) -> u64 {
    // TODO(loader): BootInfo.runtime_services once the loader provides it.
    0
}

fn rt() -> Option<&'static Runtime> {
    let p = RT.load(Ordering::Relaxed);
    if p == 0 { None } else { Some(unsafe { &*(p as *const Runtime) }) }
}

fn ucs2(s: &str) -> [u16; 32] {
    let mut b = [0u16; 32];
    for (i, c) in s.chars().take(31).enumerate() {
        b[i] = c as u16;
    }
    b
}

fn get(name: &str, buf: &mut [u8]) -> Option<usize> {
    let rt = rt()?;
    let n = ucs2(name);
    let mut size = buf.len();
    let mut attr = 0u32;
    let _g = RT_LOCK.lock();
    let s = (rt.get_variable)(n.as_ptr(), &VENDOR, &mut attr, &mut size, buf.as_mut_ptr());
    if s == 0 { Some(size) } else { None }
}

fn set_state(s: &State) -> bool {
    let Some(rt) = rt() else { return false };
    let n = ucs2(state::STATE_VAR);
    let b = s.encode();
    let _g = RT_LOCK.lock();
    (rt.set_variable)(n.as_ptr(), &VENDOR, state::NV_ATTR, b.len(), b.as_ptr()) == 0
}

/// Read the persistent A/B state (default if unreadable).
pub fn read_state() -> State {
    let mut b = [0u8; 64];
    match get(state::STATE_VAR, &mut b) {
        Some(n) => State::decode(&b[..n]),
        None => State::default(),
    }
}

pub fn init(info: &BootInfo) -> String {
    RT.store(runtime_ptr(info), Ordering::Relaxed);
    if rt().is_none() {
        log!("update: no UEFI runtime services from the loader; A/B state read-only off");
        DONE.store(true, Ordering::Relaxed);
        return String::from("Updates: A/B chooser state unavailable (loader passes no runtime services yet)");
    }
    let mut b = [0u8; 4];
    match get(state::SLOT_VAR, &mut b) {
        Some(n) if n >= 2 && b[0] <= 1 => {
            SLOT.store(b[0], Ordering::Relaxed);
            TRIAL.store(b[1] != 0, Ordering::Relaxed);
        }
        _ => {
            log!("update: not started by the A/B chooser (no GlimmerSlot)");
            DONE.store(true, Ordering::Relaxed);
            return String::from("Updates: started directly, not through the A/B chooser");
        }
    }
    let s = read_state();
    let slot = SLOT.load(Ordering::Relaxed);
    let trial = TRIAL.load(Ordering::Relaxed);
    log!(
        "update: running slot {}{}; good={} trial={} tries_left={} last_failed={} boots={}",
        state::slot_name(slot),
        if trial { " (trial)" } else { "" },
        state::slot_name(s.good),
        state::slot_name(s.trial),
        s.tries,
        state::slot_name(s.last_failed),
        s.boots
    );
    if !trial {
        DONE.store(true, Ordering::Relaxed);
    }
    format!("Updates: slot {}{}", state::slot_name(slot), if trial { ", on trial" } else { "" })
}

/// Called from the drivers' polling loop.
pub fn poll() {
    if DONE.load(Ordering::Relaxed) {
        return;
    }
    if option_env!("GLIMMER_TEST_HANG").is_some() {
        // Test build: behave like a kernel that locks up after boot.
        log!("update: TEST: simulating a hang (no more watchdog pets)");
        crate::arch::interrupts_off();
        loop {
            core::hint::spin_loop();
        }
    }
    if hal::now_ms() < HEALTHY_MS {
        return;
    }
    DONE.store(true, Ordering::Relaxed);
    let slot = SLOT.load(Ordering::Relaxed);
    let mut s = read_state();
    s.bless(slot);
    if set_state(&s) {
        log!("update: slot {} ran healthy for {} s; blessed as the good slot", state::slot_name(slot), HEALTHY_MS / 1000);
    } else {
        log!("update: could not save the blessing for slot {}", state::slot_name(slot));
    }
}

/// The slot that is not running now: where a new image is written.
pub fn other_slot() -> u8 {
    match SLOT.load(Ordering::Relaxed) {
        0 => 1,
        1 => 0,
        _ => 1,
    }
}

/// After writing a new image to `other_slot()`'s file on the ESP, put it on
/// trial for the next boots.
pub fn stage_other() -> bool {
    let mut s = read_state();
    s.stage(other_slot());
    let ok = set_state(&s);
    log!("update: slot {} staged for trial: {}", state::slot_name(other_slot()), ok);
    ok
}

/// ESP path of a slot's image (for the storage driver to write).
pub fn slot_path(slot: u8) -> &'static str {
    state::slot_path(slot)
}

/// Reboot through the firmware (cold reset).
pub fn reboot() -> ! {
    if let Some(rt) = rt() {
        (rt.reset_system)(0, 0, 0, core::ptr::null());
    }
    // Fallback: keyboard-controller reset, then triple fault.
    unsafe { core::arch::asm!("out dx, al", in("dx") 0x64u16, in("al") 0xfeu8) };
    crate::arch::halt_forever()
}
