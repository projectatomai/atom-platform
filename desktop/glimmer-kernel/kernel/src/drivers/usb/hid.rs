//! HID boot protocol keyboards and mice: report parsing into input events.

use super::keymap;
use super::xhci::Xhci;
use crate::drivers::input::{self, mods, Event};
use crate::log;
use core::sync::atomic::{AtomicU16, Ordering};

/// Lock keys, shared by every keyboard (Num Lock starts on, like a PC).
static LOCKS: AtomicU16 = AtomicU16::new(mods::NUM_LOCK);

/// Switch a HID interface to the boot protocol, reporting only on change.
pub fn setup(hc: &mut Xhci, slot: u8, iface: u8, keyboard: bool) {
    // SET_PROTOCOL(boot), SET_IDLE(0). Some mice stall SET_IDLE; that is fine.
    let _ = hc.control(slot, 0x21, 0x0b, 0, iface as u16, 0, &[]);
    let _ = hc.control(slot, 0x21, 0x0a, 0, iface as u16, 0, &[]);
    if keyboard {
        set_leds(hc, slot, iface);
    }
}

/// SET_REPORT(output): Num, Caps and Scroll Lock lights.
pub fn set_leds(hc: &mut Xhci, slot: u8, iface: u8) {
    let l = LOCKS.load(Ordering::Relaxed);
    let v = ((l & mods::NUM_LOCK != 0) as u8)
        | ((l & mods::CAPS_LOCK != 0) as u8) << 1
        | ((l & mods::SCROLL_LOCK != 0) as u8) << 2;
    let _ = hc.control(slot, 0x21, 0x09, 0x0200, iface as u16, 1, &[v]);
}

fn emit(path: &str, code: u8, pressed: bool, modifiers: u16) {
    let ch = keymap::char_for(
        code,
        modifiers & mods::SHIFT != 0,
        modifiers & mods::CAPS_LOCK != 0,
        modifiers & mods::NUM_LOCK != 0,
    );
    let state = if pressed { "down" } else { "up" };
    match ch {
        Some(c) if !c.is_control() => {
            log!("input: key {} {:#04x} '{}' mods {:#05x} (port {})", state, code, c, modifiers, path)
        }
        _ => log!("input: key {} {:#04x} {} mods {:#05x} (port {})", state, code, keymap::name(code), modifiers, path),
    }
    input::push(Event::Key { code, ch, pressed, modifiers });
}

/// One boot keyboard report: [modifiers, reserved, key1..key6]. `prev` is the
/// last report from this keyboard. Returns true if a lock key changed (the
/// caller then updates the lights).
pub fn keyboard(prev: &mut [u8; 8], data: &[u8], path: &str) -> bool {
    if data.len() < 3 || data[2] == 1 {
        return false; // too short, or ErrorRollOver: keep the old state
    }
    let mut now = [0u8; 8];
    let n = data.len().min(8);
    now[..n].copy_from_slice(&data[..n]);
    let mut locks_changed = false;

    // Modifier keys, as key events of their own (usages 0xe0..0xe7).
    let (old_m, new_m) = (prev[0], now[0]);
    for b in 0..8 {
        if (old_m ^ new_m) & 1 << b != 0 {
            let locks = LOCKS.load(Ordering::Relaxed);
            emit(path, 0xe0 + b, new_m & 1 << b != 0, new_m as u16 | locks);
        }
    }
    let m = new_m as u16;
    for &k in prev[2..8].iter().filter(|&&k| k > 3) {
        if !now[2..8].contains(&k) {
            emit(path, k, false, m | LOCKS.load(Ordering::Relaxed));
        }
    }
    for &k in now[2..8].iter().filter(|&&k| k > 3) {
        if prev[2..8].contains(&k) {
            continue;
        }
        let toggle = match k {
            0x39 => mods::CAPS_LOCK,
            0x53 => mods::NUM_LOCK,
            0x47 => mods::SCROLL_LOCK,
            _ => 0,
        };
        if toggle != 0 {
            LOCKS.fetch_xor(toggle, Ordering::Relaxed);
            locks_changed = true;
        }
        emit(path, k, true, m | LOCKS.load(Ordering::Relaxed));
    }
    *prev = now;
    locks_changed
}

/// One boot mouse report: [buttons, dx, dy, (wheel)].
pub fn mouse(data: &[u8], path: &str) {
    if data.len() < 3 {
        return;
    }
    let buttons = data[0] & 7;
    let dx = data[1] as i8 as i32;
    let dy = data[2] as i8 as i32;
    let wheel = data.get(3).map_or(0, |&w| w as i8 as i32);
    log!("input: mouse dx {} dy {} wheel {} buttons {:03b} (port {})", dx, dy, wheel, buttons, path);
    input::push(Event::Mouse { dx, dy, wheel, buttons });
}
