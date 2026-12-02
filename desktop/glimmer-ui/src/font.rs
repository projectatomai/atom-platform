//! Text: embedded alpha atlases (Inter, Source Serif 4), measuring, drawing
//! and word wrapping. See tools/gen-assets.py for the file format.

use crate::canvas::Canvas;
use alloc::string::String;
use alloc::vec::Vec;

pub struct Font(&'static [u8]);

macro_rules! face {
    ($name:ident, $file:literal) => {
        pub static $name: Font = Font(include_bytes!(concat!("../assets/", $file)));
    };
}
face!(SANS_15, "sans-15.gf");
face!(SANS_15_SEMI, "sans-15-semi.gf");
face!(SANS_17, "sans-17.gf");
face!(SANS_17_SEMI, "sans-17-semi.gf");
face!(SANS_20, "sans-20.gf");
face!(SANS_20_SEMI, "sans-20-semi.gf");
face!(SANS_26_SEMI, "sans-26-semi.gf");
face!(SERIF_21, "serif-21.gf");
face!(SERIF_21_ITALIC, "serif-21-italic.gf");
face!(SERIF_26_SEMI, "serif-26-semi.gf");
face!(SERIF_28_ITALIC, "serif-30-italic.gf");
face!(SERIF_36_SEMI, "serif-36-semi.gf");
face!(SERIF_48, "serif-48-medium.gf");
face!(MONO_16, "mono-16.gf");
face!(DISPLAY_96, "display-96.gf");

pub struct Glyph<'a> {
    pub adv64: i32,
    pub w: i32,
    pub h: i32,
    pub xo: i32,
    pub yo: i32,
    pub alpha: &'a [u8],
}

fn u16_at(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}
fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

impl Font {
    pub fn line(&self) -> i32 {
        u16_at(self.0, 4) as i32
    }
    pub fn ascent(&self) -> i32 {
        u16_at(self.0, 6) as i32
    }
    fn count(&self) -> usize {
        u16_at(self.0, 8) as usize
    }

    fn find(&self, c: u32) -> Option<usize> {
        let (mut lo, mut hi) = (0usize, self.count());
        while lo < hi {
            let mid = (lo + hi) / 2;
            let cp = u32_at(self.0, 10 + mid * 8);
            if cp == c {
                return Some(u32_at(self.0, 10 + mid * 8 + 4) as usize);
            }
            if cp < c { lo = mid + 1 } else { hi = mid }
        }
        None
    }

    pub fn glyph(&self, ch: char) -> Glyph<'static> {
        let ch = match ch {
            '\u{2014}' => '\u{2013}',
            '\u{00a0}' => ' ',
            c => c,
        };
        let o = self.find(ch as u32).or_else(|| self.find('?' as u32)).unwrap_or(10 + self.count() * 8);
        let d: &'static [u8] = self.0;
        let adv64 = u32_at(d, o) as i32;
        let w = u16_at(d, o + 4) as i32;
        let h = u16_at(d, o + 6) as i32;
        let xo = u16_at(d, o + 8) as i16 as i32;
        let yo = u16_at(d, o + 10) as i16 as i32;
        Glyph { adv64, w, h, xo, yo, alpha: &d[o + 12..o + 12 + (w * h) as usize] }
    }

    pub fn width(&self, s: &str) -> i32 {
        (s.chars().map(|c| self.glyph(c).adv64).sum::<i32>() + 32) >> 6
    }

    /// Draw `s` with its baseline at y. Returns the advance width.
    pub fn draw(&self, cv: &mut Canvas, x: i32, y: i32, s: &str, c: u32) -> i32 {
        self.draw_alpha(cv, x, y, s, c, 255)
    }

    pub fn draw_alpha(&self, cv: &mut Canvas, x: i32, y: i32, s: &str, c: u32, alpha: u32) -> i32 {
        let mut pen = x << 6;
        for ch in s.chars() {
            let g = self.glyph(ch);
            if g.w > 0 {
                cv.mask(((pen + 32) >> 6) + g.xo, y + g.yo, g.w, g.h, g.alpha, c, alpha);
            }
            pen += g.adv64;
        }
        ((pen + 32) >> 6) - x
    }

    /// Draw text so its line box's top is at `top` (handy for layout).
    pub fn draw_top(&self, cv: &mut Canvas, x: i32, top: i32, s: &str, c: u32) -> i32 {
        self.draw(cv, x, top + self.ascent(), s, c)
    }

    /// Draw text centred in a box of width `w`.
    pub fn draw_centered(&self, cv: &mut Canvas, x: i32, w: i32, y: i32, s: &str, c: u32) {
        let tw = self.width(s);
        self.draw(cv, x + (w - tw) / 2, y, s, c);
    }

    /// Break `s` into lines no wider than `max` pixels. A paragraph never ends
    /// on one lonely word: the word before it moves down to keep it company.
    pub fn wrap(&self, s: &str, max: i32) -> Vec<String> {
        let mut lines = Vec::new();
        for para in s.split('\n') {
            let start = lines.len();
            let mut cur = String::new();
            for word in para.split(' ') {
                let trial = if cur.is_empty() { String::from(word) } else { alloc::format!("{} {}", cur, word) };
                if self.width(&trial) <= max || cur.is_empty() {
                    cur = trial;
                } else {
                    lines.push(core::mem::take(&mut cur));
                    cur = String::from(word);
                }
            }
            lines.push(cur);
            self.keep_last_words_together(&mut lines, start, max);
        }
        lines
    }

    /// If a paragraph's last line (lines[start..]) is a single word, pull the
    /// previous line's last word down when both still fit and the previous
    /// line keeps at least two words.
    fn keep_last_words_together(&self, lines: &mut Vec<String>, start: usize, max: i32) {
        let n = lines.len();
        if n < start + 2 || lines[n - 1].contains(' ') || lines[n - 1].is_empty() {
            return;
        }
        let prev = &lines[n - 2];
        let Some(cut) = prev.rfind(' ') else { return };
        if !prev[..cut].contains(' ') {
            return;
        }
        let joined = alloc::format!("{} {}", &prev[cut + 1..], lines[n - 1]);
        if self.width(&joined) > max {
            return;
        }
        let kept = String::from(&prev[..cut]);
        lines[n - 2] = kept;
        lines[n - 1] = joined;
    }

    /// Draw wrapped text starting with the first baseline at y; returns the
    /// height used (lines x line_h).
    pub fn draw_wrapped(&self, cv: &mut Canvas, x: i32, y: i32, max: i32, line_h: i32, s: &str, c: u32) -> i32 {
        let lines = self.wrap(s, max);
        for (i, l) in lines.iter().enumerate() {
            self.draw(cv, x, y + i as i32 * line_h, l, c);
        }
        lines.len() as i32 * line_h
    }

    /// Height wrapped text would take.
    pub fn wrapped_height(&self, s: &str, max: i32, line_h: i32) -> i32 {
        self.wrap(s, max).len() as i32 * line_h
    }

    /// Truncate with an ellipsis to fit `max` pixels.
    pub fn ellipsize(&self, s: &str, max: i32) -> String {
        if self.width(s) <= max {
            return String::from(s);
        }
        let mut out = String::new();
        for ch in s.chars() {
            out.push(ch);
            if self.width(&out) + self.width("…") > max {
                out.pop();
                break;
            }
        }
        out.push('…');
        out
    }
}
