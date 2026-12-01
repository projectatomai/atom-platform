//! i8042 PS/2 keyboard and mouse, polled. A stopgap until USB HID input
//! arrives from the drivers; the byte decoders live in glimmer-ui.

use crate::arch::{inb, outb};
use glimmer_ui::input::{Event, Ps2Keyboard, Ps2Mouse};
use alloc::vec::Vec;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;

pub struct Ps2 {
    present: bool,
    mouse_ok: bool,
    kbd: Ps2Keyboard,
    mouse: Ps2Mouse,
}

fn wait_write() -> bool {
    for _ in 0..100_000 {
        if unsafe { inb(STATUS) } & 0x02 == 0 {
            return true;
        }
    }
    false
}

fn wait_read() -> bool {
    for _ in 0..100_000 {
        if unsafe { inb(STATUS) } & 0x01 != 0 {
            return true;
        }
    }
    false
}

fn cmd(c: u8) {
    if wait_write() {
        unsafe { outb(STATUS, c) }
    }
}

fn write(v: u8) {
    if wait_write() {
        unsafe { outb(DATA, v) }
    }
}

fn read() -> Option<u8> {
    if wait_read() { Some(unsafe { inb(DATA) }) } else { None }
}

fn flush() {
    for _ in 0..64 {
        if unsafe { inb(STATUS) } & 0x01 == 0 {
            break;
        }
        unsafe { inb(DATA) };
    }
}

/// Send a byte to the mouse and wait for its acknowledgement (0xFA).
fn mouse_send(v: u8) -> bool {
    cmd(0xd4);
    write(v);
    read() == Some(0xfa)
}

impl Ps2 {
    pub fn init() -> Ps2 {
        let mut p = Ps2 { present: false, mouse_ok: false, kbd: Ps2Keyboard::new(), mouse: Ps2Mouse::new(false) };
        // A missing controller reads as 0xFF.
        if unsafe { inb(STATUS) } == 0xff {
            return p;
        }
        p.present = true;
        flush();
        cmd(0xa8); // enable the auxiliary (mouse) port
        cmd(0x20); // read the configuration byte
        let cfg = read().unwrap_or(0x45);
        // Keep translation (scan code set 1), enable both clocks, no IRQs: we poll.
        let cfg = (cfg | 0x40) & !(0x20 | 0x10 | 0x03);
        cmd(0x60);
        write(cfg);
        flush();
        if mouse_send(0xf6) && mouse_send(0xf4) {
            p.mouse_ok = true;
            // Ask for the wheel: sample rates 200, 100, 80, then read the ID.
            let mut ok = true;
            for r in [200u8, 100, 80] {
                ok &= mouse_send(0xf3) && mouse_send(r);
            }
            if ok && mouse_send(0xf2) {
                if read() == Some(3) {
                    p.mouse = Ps2Mouse::new(true);
                }
            }
        }
        flush();
        p
    }

    pub fn describe(&self) -> &'static str {
        match (self.present, self.mouse_ok, self.mouse.wheel) {
            (false, _, _) => "no PS/2 controller",
            (true, false, _) => "PS/2 keyboard",
            (true, true, false) => "PS/2 keyboard and mouse",
            (true, true, true) => "PS/2 keyboard and wheel mouse",
        }
    }

    pub fn poll(&mut self, out: &mut Vec<Event>) {
        if !self.present {
            return;
        }
        for _ in 0..256 {
            let st = unsafe { inb(STATUS) };
            if st & 0x01 == 0 {
                break;
            }
            let b = unsafe { inb(DATA) };
            if st & 0x20 != 0 {
                let mut evs = [None; 5];
                let n = self.mouse.feed(b, &mut evs);
                out.extend(evs[..n].iter().flatten());
            } else if let Some(e) = self.kbd.feed(b) {
                out.push(e);
            }
        }
    }
}
