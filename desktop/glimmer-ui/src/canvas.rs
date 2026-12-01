//! Pixel surfaces and drawing. Pixels are 0x00RRGGBB. All math is integer
//! so this runs unchanged in the kernel (soft-float UEFI target).

use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let x0 = self.x.min(o.x);
        let y0 = self.y.min(o.y);
        let x1 = self.right().max(o.right());
        let y1 = self.bottom().max(o.bottom());
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
    pub fn inset(&self, d: i32) -> Rect {
        Rect::new(self.x + d, self.y + d, self.w - 2 * d, self.h - 2 * d)
    }
    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) << 16 | (g as u32) << 8 | b as u32
}

pub const fn hex(v: u32) -> u32 {
    v & 0xff_ffff
}

/// Blend `src` over `dst` with alpha 0..=255.
#[inline]
pub fn mix(dst: u32, src: u32, a: u32) -> u32 {
    if a >= 255 {
        return src;
    }
    if a == 0 {
        return dst;
    }
    let inv = 255 - a;
    let rb = ((src & 0xff00ff) * a + (dst & 0xff00ff) * inv + 0x800080) >> 8 & 0xff00ff;
    let g = ((src & 0x00ff00) * a + (dst & 0x00ff00) * inv + 0x008000) >> 8 & 0x00ff00;
    rb | g
}

/// Sine on a 256-step circle, scaled to -256..=256 (no floating point).
pub fn isin(a: i32) -> i32 {
    // Quarter-wave table, 65 entries: round(256 * sin(i * pi / 128)).
    const Q: [i32; 65] = [
        0, 6, 13, 19, 25, 31, 38, 44, 50, 56, 62, 68, 74, 80, 86, 92, 98, 104, 109, 115, 121, 126, 132, 137, 142, 147,
        152, 157, 162, 167, 172, 177, 181, 185, 190, 194, 198, 202, 206, 209, 213, 216, 220, 223, 226, 229, 231, 234,
        237, 239, 241, 243, 245, 247, 248, 250, 251, 252, 253, 254, 255, 255, 256, 256, 256,
    ];
    let a = a.rem_euclid(256);
    match a {
        0..=64 => Q[a as usize],
        65..=128 => Q[(128 - a) as usize],
        129..=192 => -Q[(a - 128) as usize],
        _ => -Q[(256 - a) as usize],
    }
}

/// Integer square root.
pub fn isqrt(n: i64) -> i64 {
    if n <= 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
    clip: Rect,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        Canvas { w, h, px: vec![0; (w.max(0) * h.max(0)) as usize], clip: Rect::new(0, 0, w, h) }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    /// Narrow drawing to `r` (intersected with the current clip). Returns the
    /// previous clip so callers can restore it.
    pub fn push_clip(&mut self, r: Rect) -> Rect {
        let old = self.clip;
        self.clip = self.clip.intersect(&r);
        old
    }

    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r.intersect(&self.bounds());
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, c: u32, a: u32) {
        if self.clip.contains(x, y) {
            let i = (y * self.w + x) as usize;
            self.px[i] = mix(self.px[i], c, a);
        }
    }

    pub fn clear(&mut self, c: u32) {
        self.px.fill(c);
    }

    pub fn fill(&mut self, r: Rect, c: u32) {
        let r = r.intersect(&self.clip);
        for y in r.y..r.bottom() {
            let o = (y * self.w) as usize;
            self.px[o + r.x as usize..o + r.right() as usize].fill(c);
        }
    }

    pub fn fill_alpha(&mut self, r: Rect, c: u32, a: u32) {
        let r = r.intersect(&self.clip);
        for y in r.y..r.bottom() {
            let o = (y * self.w) as usize;
            for p in &mut self.px[o + r.x as usize..o + r.right() as usize] {
                *p = mix(*p, c, a);
            }
        }
    }

    /// Coverage (0..=255) of pixel (px,py) inside a rounded rect, 4x4 supersampled
    /// only where the pixel lies in a corner square.
    pub fn rr_cov(r: &Rect, rad: i32, px: i32, py: i32) -> u32 {
        if !r.contains(px, py) {
            return 0;
        }
        let left = px < r.x + rad;
        let right = px >= r.right() - rad;
        let top = py < r.y + rad;
        let bottom = py >= r.bottom() - rad;
        if rad <= 0 || !((left || right) && (top || bottom)) {
            return 255;
        }
        // Work in 1/8 px so sample centres are integers.
        let cx = if left { (r.x + rad) * 8 } else { (r.right() - rad) * 8 } as i64;
        let cy = if top { (r.y + rad) * 8 } else { (r.bottom() - rad) * 8 } as i64;
        let r8 = (rad * 8) as i64;
        let mut hits = 0u32;
        for sy in 0..4 {
            let p = (py * 8 + sy * 2 + 1) as i64;
            let dy = if top { (cy - p).max(0) } else { (p - cy).max(0) };
            for sx in 0..4 {
                let q = (px * 8 + sx * 2 + 1) as i64;
                let dx = if left { (cx - q).max(0) } else { (q - cx).max(0) };
                if dx * dx + dy * dy <= r8 * r8 {
                    hits += 1;
                }
            }
        }
        hits * 255 / 16
    }

    /// Anti-aliased filled rounded rectangle.
    pub fn rrect(&mut self, r: Rect, rad: i32, c: u32) {
        self.rrect_alpha(r, rad, c, 255)
    }

    pub fn rrect_alpha(&mut self, r: Rect, rad: i32, c: u32, alpha: u32) {
        let rad = rad.min(r.w / 2).min(r.h / 2).max(0);
        let cl = r.intersect(&self.clip);
        for y in cl.y..cl.bottom() {
            let corner_row = y < r.y + rad || y >= r.bottom() - rad;
            let o = (y * self.w) as usize;
            for x in cl.x..cl.right() {
                let cov = if corner_row { Self::rr_cov(&r, rad, x, y) } else { 255 };
                if cov == 0 {
                    continue;
                }
                let i = o + x as usize;
                self.px[i] = mix(self.px[i], c, cov * alpha / 255);
            }
        }
    }

    /// Rounded rectangle outline of width `t`.
    pub fn rrect_stroke(&mut self, r: Rect, rad: i32, t: i32, c: u32) {
        self.rrect_stroke_alpha(r, rad, t, c, 255)
    }

    pub fn rrect_stroke_alpha(&mut self, r: Rect, rad: i32, t: i32, c: u32, alpha: u32) {
        let rad = rad.min(r.w / 2).min(r.h / 2).max(0);
        let inner = r.inset(t);
        let irad = (rad - t).max(0);
        let cl = r.intersect(&self.clip);
        for y in cl.y..cl.bottom() {
            let o = (y * self.w) as usize;
            for x in cl.x..cl.right() {
                let outer = Self::rr_cov(&r, rad, x, y);
                if outer == 0 {
                    continue;
                }
                let inn = if inner.contains(x, y) { Self::rr_cov(&inner, irad, x, y) } else { 0 };
                let cov = outer.saturating_sub(inn);
                if cov == 0 {
                    continue;
                }
                let i = o + x as usize;
                self.px[i] = mix(self.px[i], c, cov * alpha / 255);
            }
        }
    }

    /// Filled anti-aliased circle centred at (cx, cy) with radius r.
    pub fn circle(&mut self, cx: i32, cy: i32, r: i32, c: u32) {
        self.rrect(Rect::new(cx - r, cy - r, 2 * r, 2 * r), r, c);
    }

    pub fn ring(&mut self, cx: i32, cy: i32, r: i32, t: i32, c: u32) {
        self.rrect_stroke(Rect::new(cx - r, cy - r, 2 * r, 2 * r), r, t, c);
    }

    /// Soft drop shadow under a rounded rect: a few expanding translucent layers.
    pub fn shadow(&mut self, r: Rect, rad: i32, spread: i32, strength: u32) {
        let steps = spread.max(1);
        for i in (1..=steps).rev() {
            let a = strength * (steps - i + 1) as u32 / (steps as u32 * steps as u32 / 2 + 1);
            self.rrect_alpha(r.offset(0, spread / 3).inset(-i), rad + i, 0, a.min(255));
        }
    }

    /// Paint an 8-bit alpha mask in colour `c` with its top-left at (x, y).
    pub fn mask(&mut self, x: i32, y: i32, w: i32, h: i32, a: &[u8], c: u32, alpha: u32) {
        let dst = Rect::new(x, y, w, h).intersect(&self.clip);
        for py in dst.y..dst.bottom() {
            let row = ((py - y) * w) as usize;
            let o = (py * self.w) as usize;
            for px in dst.x..dst.right() {
                let m = a[row + (px - x) as usize] as u32;
                if m == 0 {
                    continue;
                }
                let i = o + px as usize;
                self.px[i] = mix(self.px[i], c, m * alpha / 255);
            }
        }
    }

    /// Copy another canvas into this one at (x, y), honouring the clip.
    pub fn blit(&mut self, src: &Canvas, x: i32, y: i32) {
        let dst = Rect::new(x, y, src.w, src.h).intersect(&self.clip);
        for py in dst.y..dst.bottom() {
            let so = ((py - y) * src.w + (dst.x - x)) as usize;
            let o = (py * self.w + dst.x) as usize;
            self.px[o..o + dst.w as usize].copy_from_slice(&src.px[so..so + dst.w as usize]);
        }
    }

    /// Like `blit` but clipped to the rounded rectangle `shape` (in this
    /// canvas's coordinates), anti-aliased at the corners.
    pub fn blit_in(&mut self, src: &Canvas, x: i32, y: i32, shape: Rect, rad: i32) {
        let dst = Rect::new(x, y, src.w, src.h).intersect(&self.clip).intersect(&shape);
        for py in dst.y..dst.bottom() {
            let corner_row = py < shape.y + rad || py >= shape.bottom() - rad;
            let so = ((py - y) * src.w) as usize;
            let o = (py * self.w) as usize;
            if !corner_row {
                let s = so + (dst.x - x) as usize;
                self.px[o + dst.x as usize..o + dst.right() as usize].copy_from_slice(&src.px[s..s + dst.w as usize]);
                continue;
            }
            for px in dst.x..dst.right() {
                let cov = Self::rr_cov(&shape, rad, px, py);
                if cov == 0 {
                    continue;
                }
                let i = o + px as usize;
                self.px[i] = mix(self.px[i], src.px[so + (px - x) as usize], cov);
            }
        }
    }

    /// Horizontal line with alpha.
    pub fn hline(&mut self, x: i32, y: i32, w: i32, c: u32) {
        self.fill(Rect::new(x, y, w, 1), c);
    }

    /// Anti-aliased line of thickness ~t (used by charts and the cursor).
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, t: i32, c: u32) {
        let (dx, dy) = ((x1 - x0) as i64, (y1 - y0) as i64);
        let len = isqrt(dx * dx + dy * dy).max(1);
        let r = Rect::new(x0.min(x1) - t, y0.min(y1) - t, (x1 - x0).abs() + 2 * t + 1, (y1 - y0).abs() + 2 * t + 1)
            .intersect(&self.clip);
        let half = (t as i64) * 128; // half thickness in 1/256 px
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let (px, py) = ((x - x0) as i64, (y - y0) as i64);
                let tproj = (px * dx + py * dy) * 256 / (len * len).max(1);
                let tproj = tproj.clamp(0, 256);
                let (qx, qy) = (px * 256 - tproj * dx, py * 256 - tproj * dy);
                let d = isqrt(qx * qx + qy * qy); // in 1/256 px
                let cov = (half + 128 - d).clamp(0, 256) * 255 / 256;
                if cov > 0 {
                    self.blend(x, y, c, cov as u32);
                }
            }
        }
    }

    /// Vertical gradient between two colours.
    pub fn vgradient(&mut self, r: Rect, top: u32, bottom: u32) {
        let h = r.h.max(1);
        for y in 0..r.h {
            let a = (y * 255 / h) as u32;
            self.fill(Rect::new(r.x, r.y + y, r.w, 1), mix(top, bottom, a));
        }
    }

    /// A soft radial glow (used behind the lock screen clock).
    pub fn glow(&mut self, cx: i32, cy: i32, rx: i32, ry: i32, c: u32, max_a: u32) {
        let r = Rect::new(cx - rx, cy - ry, 2 * rx, 2 * ry).intersect(&self.clip);
        let (rx2, ry2) = ((rx as i64).max(1), (ry as i64).max(1));
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let dx = (x - cx) as i64 * 1024 / rx2;
                let dy = (y - cy) as i64 * 1024 / ry2;
                let d2 = dx * dx + dy * dy;
                if d2 >= 1024 * 1024 {
                    continue;
                }
                let t = 255 - (d2 * 255 / (1024 * 1024)) as u32;
                let a = t * t / 255 * max_a / 255;
                self.blend(x, y, c, a);
            }
        }
    }
}
