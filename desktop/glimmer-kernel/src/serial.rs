//! COM1 log. Every boot step is written here; QEMU and the lab capture it.

use crate::arch::{inb, outb};
use core::fmt;

const PORT: u16 = 0x3f8;

pub fn init() {
    unsafe {
        outb(PORT + 1, 0x00);
        outb(PORT + 3, 0x80);
        outb(PORT, 0x01); // 115200
        outb(PORT + 1, 0x00);
        outb(PORT + 3, 0x03);
        outb(PORT + 2, 0xc7);
        outb(PORT + 4, 0x0b);
    }
}

fn put(b: u8) {
    unsafe {
        let mut spins = 0;
        while inb(PORT + 5) & 0x20 == 0 && spins < 100_000 {
            spins += 1;
        }
        outb(PORT, b);
    }
}

pub struct Serial;

impl fmt::Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                put(b'\r');
            }
            put(b);
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => {{
        use core::fmt::Write;
        let _ = writeln!($crate::serial::Serial, $($t)*);
        $crate::console::record(format_args!($($t)*));
    }};
}
