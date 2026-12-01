//! Icons: Lucide line icons (ISC license) pre-rasterized at 24 and 18 px.

use crate::canvas::Canvas;

static DATA: &[u8] = include_bytes!("../assets/icons.gi");

/// Draw the named icon (24 or 18 px) with its top-left at (x, y).
pub fn draw(cv: &mut Canvas, name: &str, size: i32, x: i32, y: i32, c: u32) {
    draw_alpha(cv, name, size, x, y, c, 255)
}

pub fn draw_alpha(cv: &mut Canvas, name: &str, size: i32, x: i32, y: i32, c: u32, alpha: u32) {
    let n = u16::from_le_bytes([DATA[4], DATA[5]]) as usize;
    let mut o = 6;
    for _ in 0..n {
        let len = DATA[o] as usize;
        let key = &DATA[o + 1..o + 1 + len];
        let sz = u16::from_le_bytes([DATA[o + 1 + len], DATA[o + 2 + len]]) as i32;
        let body = o + 3 + len;
        if sz == size && key.len() > name.len() && &key[..name.len()] == name.as_bytes() && key[name.len()] == b'-' {
            cv.mask(x, y, sz, sz, &DATA[body..body + (sz * sz) as usize], c, alpha);
            return;
        }
        o = body + (sz * sz) as usize;
    }
}
