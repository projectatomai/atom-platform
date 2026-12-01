//! The first Glimmer screen drawn by our own kernel.

pub mod fb;

use fb::{Fb, Font, rgb};
use alloc::string::String;
use alloc::vec::Vec;

pub struct Facts {
    pub cpu: String,
    pub memory_mib: u64,
    pub display: String,
    pub firmware: String,
    pub secure_boot: String,
    pub gpu: Vec<String>,
    pub devices: Vec<String>,
}

const BG: u32 = rgb(0, 0, 0);
const INK: u32 = rgb(244, 241, 234);
const DIM: u32 = rgb(150, 146, 138);
const GOLD: u32 = rgb(255, 200, 92);
const PANEL: u32 = rgb(16, 15, 14);
const EDGE: u32 = rgb(44, 41, 37);

pub fn draw(fb: &mut Fb, f: &Facts) {
    let (w, h) = (fb.w as i32, fb.h as i32);
    fb.fill(0, 0, w, h, BG);

    // A soft warm glow behind the title (integer math: this target has no FPU use).
    let cx = w / 2;
    let cy = 0;
    let rad = (w.max(h) * 6 / 10) as i64;
    for y in 0..(h * 7 / 10) {
        for x in 0..w {
            let dx = (x - cx) as i64;
            let dy = ((y - cy) * 2) as i64;
            let d2 = dx * dx + dy * dy;
            if d2 < rad * rad {
                let t = 255 - (d2 * 255 / (rad * rad)) as u32; // 255 at centre
                let a = t * t / 255 * 46 / 255; // gentle falloff, max ~18%
                let i = y as usize * fb.w + x as usize;
                let c = fb.back[i];
                let r = ((c >> 16 & 0xff) + (255 * a) / 255).min(255);
                let g = ((c >> 8 & 0xff) + (170 * a) / 255).min(255);
                let b = ((c & 0xff) + (60 * a) / 255).min(255);
                fb.back[i] = r << 16 | g << 8 | b;
            }
        }
    }

    let title = Font::title();
    let body = Font::body();
    let bold = Font::bold();

    let m = (w / 16).max(24);
    let mut y = m + title.ascent;
    fb.text(&title, m, y, "Glimmer", INK);
    y += 44;
    fb.text(&body, m, y, "Running on our own kernel. No Linux underneath.", DIM);
    y += 40;

    // Two columns of panels.
    let gap = 24;
    let colw = (w - 2 * m - gap) / 2;
    let line = body.line + 6;
    let top = y;

    let card = |fb: &mut Fb, x: i32, y: i32, head: &str, rows: &[(&str, &str)], extra: &[String]| -> i32 {
        let n = rows.len() + extra.len();
        let ph = 28 + bold.line + 12 + n as i32 * line + 16;
        fb.panel(x, y, colw, ph, 14, PANEL, EDGE);
        let mut yy = y + 24 + bold.ascent;
        fb.text(&bold, x + 24, yy, head, GOLD);
        yy += 12 + line;
        for (k, v) in rows {
            fb.text(&body, x + 24, yy, k, DIM);
            fb.text(&body, x + 24 + 150, yy, v, INK);
            yy += line;
        }
        for e in extra {
            fb.text(&body, x + 24, yy, e, INK);
            yy += line;
        }
        ph
    };

    let mem = alloc::format!("{} MiB", f.memory_mib);
    let rows = [
        ("Processor", f.cpu.as_str()),
        ("Memory", mem.as_str()),
        ("Display", f.display.as_str()),
        ("Firmware", f.firmware.as_str()),
        ("Secure Boot", f.secure_boot.as_str()),
    ];
    let h1 = card(fb, m, top, "This machine", &rows, &[]);
    card(fb, m, top + h1 + gap, "Graphics", &[], &f.gpu);

    let maxdev = ((h - top - m) / line - 3).max(1) as usize;
    let mut devs: Vec<String> = f.devices.iter().take(maxdev).cloned().collect();
    if f.devices.len() > maxdev {
        devs.push(alloc::format!("and {} more", f.devices.len() - maxdev));
    }
    let head = alloc::format!("Devices found ({})", f.devices.len());
    card(fb, m + colw + gap, top, &head, &[], &devs);
}
