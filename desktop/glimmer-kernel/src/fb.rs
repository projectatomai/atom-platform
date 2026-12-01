//! Framebuffer drawing: a back buffer in RAM, anti-aliased text from the
//! embedded Inter atlases, and one copy to the screen per frame.

use alloc::vec;
use alloc::vec::Vec;

pub struct Font {
    data: &'static [u8],
    pub line: i32,
    pub ascent: i32,
    glyphs: [u32; 95], // offset of each glyph record
}

static BODY: &[u8] = include_bytes!("../fonts/body.bin");
static BOLD: &[u8] = include_bytes!("../fonts/bold.bin");
static TITLE: &[u8] = include_bytes!("../fonts/title.bin");

fn u16_at(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}

impl Font {
    fn parse(data: &'static [u8]) -> Font {
        let mut f = Font { data, line: u16_at(data, 0) as i32, ascent: u16_at(data, 2) as i32, glyphs: [0; 95] };
        let mut o = 4;
        for g in 0..95 {
            f.glyphs[g] = o as u32;
            let w = u16_at(data, o + 2) as usize;
            let h = u16_at(data, o + 4) as usize;
            o += 10 + w * h;
        }
        f
    }
    pub fn body() -> Font {
        Font::parse(BODY)
    }
    pub fn bold() -> Font {
        Font::parse(BOLD)
    }
    pub fn title() -> Font {
        Font::parse(TITLE)
    }
    fn glyph(&self, c: char) -> (i32, usize, usize, i32, i32, &[u8]) {
        let i = if (' '..='~').contains(&c) { c as usize - 32 } else { '?' as usize - 32 };
        let o = self.glyphs[i] as usize;
        let d = self.data;
        let adv = u16_at(d, o) as i32;
        let w = u16_at(d, o + 2) as usize;
        let h = u16_at(d, o + 4) as usize;
        let xo = u16_at(d, o + 6) as i16 as i32;
        let yo = u16_at(d, o + 8) as i16 as i32;
        (adv, w, h, xo, yo, &d[o + 10..o + 10 + w * h])
    }
    pub fn width(&self, s: &str) -> i32 {
        s.chars().map(|c| self.glyph(c).0).sum()
    }
}

pub struct Fb {
    base: *mut u32,
    pub w: usize,
    pub h: usize,
    stride: usize,
    bgr: bool, // GOP "BGR" layout matches 0x00RRGGBB in memory
    pub back: Vec<u32>,
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) << 16 | (g as u32) << 8 | b as u32
}

fn mix(dst: u32, src: u32, a: u32) -> u32 {
    let ch = |s: u32| {
        let d = dst >> s & 0xff;
        let c = src >> s & 0xff;
        ((c * a + d * (255 - a) + 127) / 255) << s
    };
    ch(16) | ch(8) | ch(0)
}

impl Fb {
    pub fn new(base: u64, w: usize, h: usize, stride: usize, bgr: bool) -> Fb {
        Fb { base: base as *mut u32, w, h, stride, bgr, back: vec![0; w * h] }
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        let (x0, y0) = (x.max(0) as usize, y.max(0) as usize);
        let x1 = ((x + w).max(0) as usize).min(self.w);
        let y1 = ((y + h).max(0) as usize).min(self.h);
        for yy in y0..y1 {
            self.back[yy * self.w + x0..yy * self.w + x1.max(x0)].fill(c);
        }
    }

    /// Rounded rectangle with a 1px border.
    pub fn panel(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: u32, border: u32) {
        for yy in 0..h {
            for xx in 0..w {
                let dx = if xx < r { r - xx } else if xx >= w - r { xx - (w - r - 1) } else { 0 };
                let dy = if yy < r { r - yy } else if yy >= h - r { yy - (h - r - 1) } else { 0 };
                let d2 = dx * dx + dy * dy;
                if d2 > r * r {
                    continue;
                }
                let edge = xx == 0 || yy == 0 || xx == w - 1 || yy == h - 1 || d2 > (r - 1) * (r - 1);
                let px = x + xx;
                let py = y + yy;
                if px >= 0 && py >= 0 && (px as usize) < self.w && (py as usize) < self.h {
                    let i = py as usize * self.w + px as usize;
                    self.back[i] = if edge { border } else { c };
                }
            }
        }
    }

    /// Draw `s` with its baseline at y. Returns the advance width.
    pub fn text(&mut self, f: &Font, x: i32, y: i32, s: &str, c: u32) -> i32 {
        let mut pen = x;
        for ch in s.chars() {
            let (adv, w, h, xo, yo, a) = f.glyph(ch);
            for gy in 0..h {
                let py = y + yo + gy as i32;
                if py < 0 || py as usize >= self.h {
                    continue;
                }
                for gx in 0..w {
                    let px = pen + xo + gx as i32;
                    if px < 0 || px as usize >= self.w {
                        continue;
                    }
                    let al = a[gy * w + gx] as u32;
                    if al == 0 {
                        continue;
                    }
                    let i = py as usize * self.w + px as usize;
                    self.back[i] = mix(self.back[i], c, al);
                }
            }
            pen += adv;
        }
        pen - x
    }

    pub fn present(&self) {
        for y in 0..self.h {
            let src = &self.back[y * self.w..(y + 1) * self.w];
            let dst = unsafe { core::slice::from_raw_parts_mut(self.base.add(y * self.stride), self.w) };
            if self.bgr {
                dst.copy_from_slice(src);
            } else {
                for (d, s) in dst.iter_mut().zip(src) {
                    *d = (s & 0xff) << 16 | (s & 0xff00) | (s >> 16 & 0xff);
                }
            }
        }
    }
}
