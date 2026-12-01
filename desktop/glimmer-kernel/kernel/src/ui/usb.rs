//! USB keyboard and mouse: translate the drivers' HID events
//! (`drivers::input::next`) into interface events.

use crate::drivers::input::{self, mods};
use alloc::vec::Vec;
use glimmer_ui::input::{Event, Key, Mods};

#[derive(Default)]
pub struct Usb {
    buttons: u8,
    pub seen: bool,
}

fn key_for(code: u8, ch: Option<char>) -> Option<Key> {
    Some(match code {
        0x28 | 0x58 => Key::Enter,
        0x29 => Key::Escape,
        0x2a => Key::Backspace,
        0x2b => Key::Tab,
        0x4f => Key::Right,
        0x50 => Key::Left,
        0x51 => Key::Down,
        0x52 => Key::Up,
        0x4a => Key::Home,
        0x4d => Key::End,
        0x4b => Key::PageUp,
        0x4e => Key::PageDown,
        0x4c => Key::Delete,
        0x3a..=0x45 => Key::F(code - 0x39),
        _ => match ch {
            Some(c) if !c.is_control() => Key::Char(c),
            _ => return None,
        },
    })
}

impl Usb {
    pub fn poll(&mut self, out: &mut Vec<Event>) {
        while let Some(e) = input::next() {
            self.seen = true;
            match e {
                input::Event::Key { code, ch, pressed: true, modifiers } => {
                    if let Some(key) = key_for(code, ch) {
                        let m = Mods {
                            shift: modifiers & mods::SHIFT != 0,
                            ctrl: modifiers & mods::CTRL != 0,
                            alt: modifiers & mods::ALT != 0,
                            meta: modifiers & mods::GUI != 0,
                        };
                        out.push(Event::Key { key, mods: m });
                    }
                }
                input::Event::Key { .. } => {}
                input::Event::Mouse { dx, dy, wheel, buttons } => {
                    if dx != 0 || dy != 0 {
                        out.push(Event::MouseMove { dx, dy });
                    }
                    for (i, bit) in [1u8, 2, 4].iter().enumerate() {
                        if (buttons ^ self.buttons) & bit != 0 {
                            out.push(Event::Button { button: i as u8, down: buttons & bit != 0 });
                        }
                    }
                    self.buttons = buttons;
                    if wheel != 0 {
                        // Away from the user scrolls toward the top.
                        out.push(Event::Scroll { dy: -wheel });
                    }
                }
            }
        }
    }
}
