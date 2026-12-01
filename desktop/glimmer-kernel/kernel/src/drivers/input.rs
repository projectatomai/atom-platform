//! Input event queue: USB keyboards and mice push, the interface pops.
//!
//! `next()` is the whole consumer API. Events are kept in arrival order; if
//! nobody reads, the oldest are dropped after `CAP` events.

use super::hal::Spin;
use alloc::collections::VecDeque;

/// Modifier and lock bits in `Event::Key::modifiers`. The low byte is the
/// USB HID modifier byte as the keyboard sent it.
#[allow(dead_code)] // for consumers
pub mod mods {
    pub const LCTRL: u16 = 1 << 0;
    pub const LSHIFT: u16 = 1 << 1;
    pub const LALT: u16 = 1 << 2;
    pub const LGUI: u16 = 1 << 3;
    pub const RCTRL: u16 = 1 << 4;
    pub const RSHIFT: u16 = 1 << 5;
    pub const RALT: u16 = 1 << 6;
    pub const RGUI: u16 = 1 << 7;
    pub const CAPS_LOCK: u16 = 1 << 8;
    pub const NUM_LOCK: u16 = 1 << 9;
    pub const SCROLL_LOCK: u16 = 1 << 10;
    pub const CTRL: u16 = LCTRL | RCTRL;
    pub const SHIFT: u16 = LSHIFT | RSHIFT;
    pub const ALT: u16 = LALT | RALT;
    pub const GUI: u16 = LGUI | RGUI;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// `code` is the USB HID usage (keyboard page 0x07; 0xe0..0xe7 are the
    /// modifier keys). `ch` is the US-layout character with Shift, Caps Lock
    /// and Num Lock applied, if the key produces one (given on release too).
    Key { code: u8, ch: Option<char>, pressed: bool, modifiers: u16 },
    /// Relative motion (+x right, +y down), wheel (+ away from the user),
    /// buttons: bit 0 left, 1 right, 2 middle.
    Mouse { dx: i32, dy: i32, wheel: i32, buttons: u8 },
}

const CAP: usize = 256;
static QUEUE: Spin<VecDeque<Event>> = Spin::new(VecDeque::new());

pub fn push(e: Event) {
    let mut q = QUEUE.lock();
    if q.len() >= CAP {
        q.pop_front();
    }
    q.push_back(e);
}

/// The oldest pending input event, if any.
#[allow(dead_code)] // consumed by the Glimmer interface
pub fn next() -> Option<Event> {
    QUEUE.lock().pop_front()
}
