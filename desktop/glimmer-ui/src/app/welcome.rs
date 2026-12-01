//! The welcome screen: clock, and passwordless ways in. This device's own
//! key continues straight to Glimmer; a Glimmer ID passkey adds sync.

use super::{Shared, sheets};
use crate::canvas::{Canvas, Rect, mix};
use crate::font;
use crate::icons;
use crate::input::Key;
use crate::theme::Theme;
use crate::ui::{self, PILL_H, Style, Ui};
use crate::wm::{App, Ctx, WinEvent, WindowSpec};
use alloc::boxed::Box;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq)]
enum WA {
    Continue,
    GlimmerId,
}

pub struct Welcome {
    st: Shared,
    mouse: (i32, i32),
    hits: Vec<(Rect, WA)>,
    hover: Option<WA>,
    ms: u32,
}

impl Welcome {
    pub fn new(st: Shared) -> Self {
        Welcome { st, mouse: (-1, -1), hits: Vec::new(), hover: None, ms: 0 }
    }
}

impl App for Welcome {
    fn draw(&mut self, cv: &mut Canvas, th: &Theme) {
        self.hits.clear();
        let (w, h) = (cv.w, cv.h);
        // Always the Glimmer look: black with a warm glow, like the boot screen.
        cv.clear(0x000000);
        cv.glow(w / 2, h * 2 / 5, w * 6 / 10, h * 5 / 10, 0xffaa3c, 46);
        cv.glow(w / 2, h * 2 / 5, w * 3 / 10, h * 3 / 10, 0xffc85c, 22);
        let st = self.st.borrow();
        let ink = 0xf4f1ea;
        let dim = 0xa39e94;
        // Mark.
        cv.circle(w / 2, h / 2 - 330, 30, 0xffffff);
        icons::draw(cv, "sparkle", 24, w / 2 - 12, h / 2 - 342, 0x000000);
        font::SANS_20_SEMI.draw_centered(cv, 0, w, h / 2 - 266, "Glimmer", ink);
        // Clock and date.
        let t = st.clock.time();
        font::DISPLAY_96.draw_centered(cv, 0, w, h / 2 - 130, &t, ink);
        font::SANS_20.draw_centered(cv, 0, w, h / 2 - 84, &st.clock.date(), dim);

        // The way in.
        let dark = crate::theme::DARK;
        let card = Rect::new(w / 2 - 300, h / 2 - 20, 600, 236);
        cv.rrect_alpha(card, 26, 0x1a1a1a, 230);
        cv.rrect_stroke(card, 26, 1, 0x34302a);
        let mut ui = Ui { cv, th: &dark, mouse: self.mouse, hits: &mut self.hits };
        ui.avatar(card.x + 30, card.y + 30, 56, '*', 0xffc85c);
        font::SANS_20_SEMI.draw(ui.cv, card.x + 104, card.y + 54, &st.machine.name, ink);
        let fp = if st.machine.device_key.is_empty() {
            alloc::string::String::from("Ready. This device’s key is made at install.")
        } else {
            alloc::format!("Device key {}", st.machine.device_key)
        };
        font::SANS_15.draw(ui.cv, card.x + 104, card.y + 80, &font::SANS_15.ellipsize(&fp, card.w - 130), dim);
        let r = Rect::new(card.x + 30, card.y + 114, card.w - 60, PILL_H + 4);
        ui.pill_in(r, Some("key"), "Continue on this device", Style::Prominent, WA::Continue);
        let r2 = Rect::new(card.x + 30, card.y + 114 + PILL_H + 16, card.w - 60, PILL_H + 4);
        ui.pill_in(r2, Some("fingerprint"), "Sign in with Glimmer ID", Style::Soft, WA::GlimmerId);
        let _ = th;
        font::SANS_15.draw_centered(ui.cv, 0, w, card.bottom() + 46, "No passwords. This device is its own key, and your passkey stays on your phone.", mix(dim, 0, 60));
        font::SANS_15.draw_centered(ui.cv, 0, w, h - 40, "Press Enter to continue", mix(dim, 0, 90));
    }

    fn event(&mut self, ev: &WinEvent, cx: &mut Ctx) -> bool {
        let act = match *ev {
            WinEvent::Move { x, y } => {
                self.mouse = (x, y);
                let h = ui::find(&self.hits, x, y);
                let changed = h != self.hover;
                self.hover = h;
                return changed;
            }
            WinEvent::Press { x, y, button: 0 } => ui::find(&self.hits, x, y),
            WinEvent::Key { key: Key::Enter, .. } | WinEvent::Key { key: Key::Char(' '), .. } => Some(WA::Continue),
            WinEvent::Tick { ms } => {
                // The Glimmer app underneath keeps the clock; redraw when the minute turns.
                let _ = ms;
                let m = self.st.borrow().clock.minute as u32;
                let changed = m != self.ms;
                self.ms = m;
                return changed;
            }
            _ => None,
        };
        match act {
            Some(WA::Continue) => {
                self.st.borrow_mut().unlocked = true;
                cx.requests.push(crate::wm::Request::RedrawAll);
                cx.close();
            }
            Some(WA::GlimmerId) => {
                cx.open(WindowSpec::sheet("Glimmer ID", 720, 560), Box::new(sheets::GlimmerId::new(self.st.clone())));
            }
            None => return false,
        }
        true
    }

    fn wants_ticks(&self) -> bool {
        true
    }
}
