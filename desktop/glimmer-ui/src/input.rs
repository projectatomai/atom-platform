//! Input events and decoders for raw device bytes. The decoders are pure:
//! drivers (PS/2 today, USB HID later) read the hardware and feed bytes in.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
    F(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// A key press (repeats arrive as more presses).
    Key { key: Key, mods: Mods },
    /// Relative pointer motion in pixels.
    MouseMove { dx: i32, dy: i32 },
    /// Absolute pointer position (tablets, VMs, touch).
    MouseTo { x: i32, y: i32 },
    /// Button 0 = left, 1 = right, 2 = middle.
    Button { button: u8, down: bool },
    /// Wheel: positive scrolls content up (toward the end).
    Scroll { dy: i32 },
    /// Time passed, in milliseconds (drives the caret and clock).
    Tick { ms: u32 },
}

/// PS/2 keyboard, scan code set 1 (what the i8042 controller delivers by default).
#[derive(Default)]
pub struct Ps2Keyboard {
    ext: bool,
    shift_l: bool,
    shift_r: bool,
    ctrl: bool,
    alt: bool,
    meta: bool,
    caps: bool,
}

const SET1: &[u8; 0x3a] = b"\0\x1b1234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
const SET1_SHIFT: &[u8; 0x3a] = b"\0\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";

impl Ps2Keyboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, b: u8) -> Option<Event> {
        if b == 0xe0 {
            self.ext = true;
            return None;
        }
        let ext = core::mem::replace(&mut self.ext, false);
        let up = b & 0x80 != 0;
        let code = b & 0x7f;
        match (ext, code) {
            (false, 0x2a) => self.shift_l = !up,
            (false, 0x36) => self.shift_r = !up,
            (_, 0x1d) => self.ctrl = !up,
            (_, 0x38) => self.alt = !up,
            (true, 0x5b) | (true, 0x5c) => self.meta = !up,
            (false, 0x3a) if !up => self.caps = !self.caps,
            _ => {}
        }
        if up {
            return None;
        }
        let mods = Mods { shift: self.shift_l || self.shift_r, ctrl: self.ctrl, alt: self.alt, meta: self.meta };
        let key = if ext {
            match code {
                0x48 => Key::Up,
                0x50 => Key::Down,
                0x4b => Key::Left,
                0x4d => Key::Right,
                0x47 => Key::Home,
                0x4f => Key::End,
                0x49 => Key::PageUp,
                0x51 => Key::PageDown,
                0x53 => Key::Delete,
                0x1c => Key::Enter,
                _ => return None,
            }
        } else {
            match code {
                0x01 => Key::Escape,
                0x0e => Key::Backspace,
                0x0f => Key::Tab,
                0x1c => Key::Enter,
                0x3b..=0x44 => Key::F(code - 0x3a),
                0x57 => Key::F(11),
                0x58 => Key::F(12),
                c if (c as usize) < SET1.len() => {
                    let mut ch = if mods.shift { SET1_SHIFT[c as usize] } else { SET1[c as usize] };
                    if ch == 0 {
                        return None;
                    }
                    if self.caps && ch.is_ascii_alphabetic() {
                        ch ^= 0x20;
                    }
                    Key::Char(ch as char)
                }
                _ => return None,
            }
        };
        Some(Event::Key { key, mods })
    }
}

/// PS/2 mouse, standard 3-byte packets (4 with a wheel once enabled).
#[derive(Default)]
pub struct Ps2Mouse {
    buf: [u8; 4],
    n: usize,
    pub wheel: bool,
    buttons: u8,
}

impl Ps2Mouse {
    pub fn new(wheel: bool) -> Self {
        Ps2Mouse { wheel, ..Default::default() }
    }

    /// Feed one byte; returns up to four events once a packet is complete.
    pub fn feed(&mut self, b: u8, out: &mut [Option<Event>; 5]) -> usize {
        if self.n == 0 && b & 0x08 == 0 {
            return 0; // resynchronise on the always-set bit
        }
        self.buf[self.n] = b;
        self.n += 1;
        let need = if self.wheel { 4 } else { 3 };
        if self.n < need {
            return 0;
        }
        self.n = 0;
        let s = self.buf[0];
        let mut dx = self.buf[1] as i32;
        let mut dy = self.buf[2] as i32;
        if s & 0x10 != 0 {
            dx -= 256;
        }
        if s & 0x20 != 0 {
            dy -= 256;
        }
        let mut k = 0;
        if dx != 0 || dy != 0 {
            out[k] = Some(Event::MouseMove { dx, dy: -dy });
            k += 1;
        }
        let btn = s & 0x07;
        for i in 0..3u8 {
            let bit = [1u8, 2, 4][i as usize];
            if (btn ^ self.buttons) & bit != 0 {
                out[k] = Some(Event::Button { button: i, down: btn & bit != 0 });
                k += 1;
            }
        }
        self.buttons = btn;
        if self.wheel {
            let z = (self.buf[3] & 0x0f) as i8;
            let z = if z & 0x08 != 0 { z | -16 } else { z };
            if z != 0 {
                out[k] = Some(Event::Scroll { dy: z as i32 });
                k += 1;
            }
        }
        k
    }
}
