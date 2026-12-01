//! Immediate-mode widgets in Glimmer's style: pill buttons, chips, cards,
//! check circles, text fields. Drawing a control also records its hit area
//! with an action, so a later click maps straight back to that action.

use crate::canvas::{Canvas, Rect, mix};
use crate::font::{self, Font};
use crate::icons;
use crate::theme::Theme;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Dark filled pill (light look) / white pill (Glimmer look).
    Prominent,
    /// Outlined pill.
    Standard,
    /// Soft filled pill (chips, votes).
    Soft,
    /// Selected chip: soft fill, outline and a check mark.
    Selected,
    /// Text only.
    Quiet,
}

pub const PILL_H: i32 = 46;

pub struct Ui<'a, A: Copy> {
    pub cv: &'a mut Canvas,
    pub th: &'a Theme,
    pub mouse: (i32, i32),
    pub hits: &'a mut Vec<(Rect, A)>,
}

impl<'a, A: Copy> Ui<'a, A> {
    pub fn hit(&mut self, r: Rect, a: A) {
        self.hits.push((r, a));
    }

    pub fn hovered(&self, r: Rect) -> bool {
        r.contains(self.mouse.0, self.mouse.1)
    }

    /// Width a pill would take.
    pub fn pill_width(f: &Font, icon: Option<&str>, label: &str) -> i32 {
        let mut w = f.width(label) + 40;
        if icon.is_some() {
            w += if label.is_empty() { 18 - 40 + 28 } else { 26 };
        }
        w
    }

    /// A pill button. Returns its rectangle.
    pub fn pill(&mut self, x: i32, y: i32, icon: Option<&str>, label: &str, style: Style, a: A) -> Rect {
        let f = &font::SANS_17_SEMI;
        let w = Self::pill_width(f, icon, label) + if style == Style::Selected { 26 } else { 0 };
        let r = Rect::new(x, y, w, PILL_H);
        self.pill_in(r, icon, label, style, a);
        r
    }

    pub fn pill_in(&mut self, r: Rect, icon: Option<&str>, label: &str, style: Style, a: A) {
        let th = self.th;
        let hov = self.hovered(r);
        let f = &font::SANS_17_SEMI;
        let rad = r.h / 2;
        let (fg, _) = match style {
            Style::Prominent => {
                let c = if hov { mix(th.accent, th.bg, 40) } else { th.accent };
                self.cv.rrect(r, rad, c);
                (th.on_accent, c)
            }
            Style::Standard => {
                self.cv.rrect(r, rad, if hov { th.pill } else { th.card });
                self.cv.rrect_stroke(r, rad, 1, mix(th.line, th.ink, 60));
                (th.ink, th.card)
            }
            Style::Soft => {
                self.cv.rrect(r, rad, if hov { th.pill_hover } else { th.pill });
                (th.ink, th.pill)
            }
            Style::Selected => {
                self.cv.rrect(r, rad, th.pill);
                self.cv.rrect_stroke(r, rad, 2, mix(th.line, th.ink, 90));
                (th.ink, th.pill)
            }
            Style::Quiet => {
                if hov {
                    self.cv.rrect(r, rad, th.pill);
                }
                (th.link, th.bg)
            }
        };
        let mut content = f.width(label);
        if icon.is_some() {
            content += if label.is_empty() { 18 } else { 26 };
        }
        if style == Style::Selected {
            content += 26;
        }
        let mut x = r.x + (r.w - content) / 2;
        let base = r.y + (r.h + f.ascent() - 5) / 2;
        if style == Style::Selected {
            icons::draw(self.cv, "check", 18, x, r.y + (r.h - 18) / 2, fg);
            x += 26;
        }
        if let Some(i) = icon {
            icons::draw(self.cv, i, 18, x, r.y + (r.h - 18) / 2, fg);
            x += 26;
        }
        f.draw(self.cv, x, base, label, fg);
        self.hit(r, a);
    }

    /// Round icon-only button.
    pub fn icon_button(&mut self, x: i32, y: i32, icon: &str, style: Style, a: A) -> Rect {
        let r = Rect::new(x, y, PILL_H + 10, PILL_H);
        self.pill_in(r, Some(icon), "", style, a);
        r
    }

    /// A card with a hairline border (warm gold for community posts).
    pub fn card(&mut self, r: Rect, warm: bool) {
        let th = self.th;
        self.cv.rrect(r, 22, th.card);
        self.cv.rrect_stroke(r, 22, if warm { 2 } else { 1 }, if warm { th.warm_line } else { th.line });
    }

    /// Small grey label above a section.
    pub fn eyebrow(&mut self, x: i32, y: i32, s: &str) {
        font::SANS_15_SEMI.draw(self.cv, x, y, s, self.th.ink2);
    }

    /// Completion circle. Returns its rect.
    pub fn check_circle(&mut self, x: i32, y: i32, done: bool, a: A) -> Rect {
        let th = self.th;
        let r = Rect::new(x, y, 34, 34);
        if done {
            self.cv.circle(x + 17, y + 17, 17, th.good);
            icons::draw(self.cv, "check", 18, x + 8, y + 8, th.card);
        } else {
            let hov = self.hovered(r);
            self.cv.ring(x + 17, y + 17, 17, 2, if hov { th.ink2 } else { th.ink3 });
        }
        self.hit(r, a);
        r
    }

    /// Rounded progress bar, `num/den` filled.
    pub fn progress(&mut self, r: Rect, num: i32, den: i32) {
        let th = self.th;
        self.cv.rrect(r, r.h / 2, th.inset);
        if den > 0 && num > 0 {
            let w = (r.w * num / den).max(r.h);
            self.cv.rrect(Rect::new(r.x, r.y, w, r.h), r.h / 2, th.good);
        }
    }

    /// Avatar circle with an initial (or the Glimmer sparkle when `letter` is '*').
    pub fn avatar(&mut self, x: i32, y: i32, size: i32, letter: char, tint: u32) {
        let th = self.th;
        let r = size / 2;
        self.cv.circle(x + r, y + r, r, mix(th.card, tint, 40));
        if letter == '*' {
            icons::draw(self.cv, "sparkle", 24, x + r - 12, y + r - 12, tint);
        } else {
            let f = &font::SANS_20_SEMI;
            let mut b = [0u8; 4];
            let s = letter.encode_utf8(&mut b);
            f.draw_centered(self.cv, x, size, y + r + 7, s, tint);
        }
    }

    /// Single-line text field with a caret. No password fields exist in Glimmer.
    pub fn text_field(&mut self, r: Rect, text: &str, placeholder: &str, icon: Option<&str>, focused: bool, caret: bool, a: A) {
        let th = self.th;
        self.cv.rrect(r, r.h / 2, if focused { th.card } else { th.pill });
        self.cv.rrect_stroke(r, r.h / 2, if focused { 2 } else { 1 }, if focused { mix(th.line, th.ink, 120) } else { th.line });
        let f = &font::SANS_17;
        let mut x = r.x + 20;
        if let Some(i) = icon {
            icons::draw(self.cv, i, 18, x, r.y + (r.h - 18) / 2, th.ink2);
            x += 30;
        }
        let base = r.y + (r.h + f.ascent() - 5) / 2;
        let avail = r.right() - 20 - x;
        if text.is_empty() {
            // Leave room for the caret so it never covers the first letter.
            f.draw(self.cv, x + 6, base, placeholder, th.ink3);
            if focused && caret {
                self.cv.fill(Rect::new(x, r.y + 12, 2, r.h - 24), th.ink);
            }
        } else {
            // Show the tail when the text is longer than the field.
            let mut start = 0;
            let chars: Vec<(usize, char)> = text.char_indices().collect();
            while f.width(&text[chars.get(start).map(|c| c.0).unwrap_or(text.len())..]) > avail - 4 && start < chars.len() {
                start += 1;
            }
            let shown = &text[chars.get(start).map(|c| c.0).unwrap_or(text.len())..];
            let w = f.draw(self.cv, x, base, shown, th.ink);
            if focused && caret {
                self.cv.fill(Rect::new(x + w + 1, r.y + 12, 2, r.h - 24), th.ink);
            }
        }
        self.hit(r, a);
    }

    pub fn divider(&mut self, x: i32, y: i32, w: i32) {
        self.cv.hline(x, y, w, self.th.line);
    }
}

/// Find the action under a point, top-most (last drawn) first.
pub fn find<A: Copy>(hits: &[(Rect, A)], x: i32, y: i32) -> Option<A> {
    hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, a)| *a)
}
