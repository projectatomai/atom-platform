//! The firmware framebuffer: a back buffer in RAM and copies to the screen.
//! Only changed regions are copied once the interface is running.

use alloc::vec;
use alloc::vec::Vec;
use glimmer_ui::canvas::Rect;

pub struct Fb {
    base: *mut u32,
    pub w: usize,
    pub h: usize,
    stride: usize,
    bgr: bool, // GOP "BGR" layout matches 0x00RRGGBB in memory
    pub back: Vec<u32>,
}

// The framebuffer mapping is global and write-combining; one thread owns each Fb.
unsafe impl Send for Fb {}

impl Fb {
    pub fn new(base: u64, w: usize, h: usize, stride: usize, bgr: bool) -> Fb {
        Fb { base: base as *mut u32, w, h, stride, bgr, back: vec![0; w * h] }
    }

    /// A second handle on the same screen (no back buffer of its own).
    pub fn twin(&self) -> Fb {
        Fb { base: self.base, w: self.w, h: self.h, stride: self.stride, bgr: self.bgr, back: Vec::new() }
    }

    pub fn present(&self) {
        self.present_from(&self.back, Rect::new(0, 0, self.w as i32, self.h as i32));
    }

    /// Copy rectangle `r` of a full-screen pixel buffer to the display.
    pub fn present_from(&self, px: &[u32], r: Rect) {
        let r = r.intersect(&Rect::new(0, 0, self.w as i32, self.h as i32));
        for y in r.y as usize..r.bottom() as usize {
            let src = &px[y * self.w + r.x as usize..y * self.w + r.right() as usize];
            let dst = unsafe { core::slice::from_raw_parts_mut(self.base.add(y * self.stride + r.x as usize), r.w as usize) };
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
