//! CMOS real-time clock (read once at start; the interface keeps time after).

use crate::arch::{inb, outb};
use glimmer_ui::Clock;

fn reg(r: u8) -> u8 {
    unsafe {
        outb(0x70, r);
        inb(0x71)
    }
}

fn updating() -> bool {
    reg(0x0a) & 0x80 != 0
}

pub fn read() -> Clock {
    let snap = || {
        let mut spins = 0;
        while updating() && spins < 100_000 {
            spins += 1;
        }
        [reg(0x00), reg(0x02), reg(0x04), reg(0x07), reg(0x08), reg(0x09), reg(0x32)]
    };
    // Read twice until stable, as the clock may tick mid-read.
    let mut a = snap();
    for _ in 0..4 {
        let b = snap();
        if a == b {
            break;
        }
        a = b;
    }
    let status_b = reg(0x0b);
    let bcd = status_b & 0x04 == 0;
    let conv = |v: u8| if bcd { (v & 0x0f) + (v >> 4) * 10 } else { v };
    let pm = a[2] & 0x80 != 0;
    let mut hour = conv(a[2] & 0x7f);
    if status_b & 0x02 == 0 {
        // 12-hour mode.
        hour %= 12;
        if pm {
            hour += 12;
        }
    }
    let (sec, min, day, month) = (conv(a[0]), conv(a[1]), conv(a[3]), conv(a[4]));
    let century = match conv(a[6]) {
        19..=21 => conv(a[6]) as i32,
        _ => 20,
    };
    let year = century * 100 + conv(a[5]) as i32;
    Clock { hour, minute: min, second: sec, weekday: weekday(year, month as i32, day as i32), month, day }
}

/// Day of week, 0 = Sunday (Sakamoto's method).
fn weekday(y: i32, m: i32, d: i32) -> u8 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 3 { y - 1 } else { y };
    ((y + y / 4 - y / 100 + y / 400 + T[((m - 1).clamp(0, 11)) as usize] + d) % 7) as u8
}
