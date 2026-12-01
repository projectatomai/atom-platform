//! Sheets and secondary windows: Log a moment, energy check-in, optional
//! Glimmer ID sync (passkey), About this machine.

use super::{Shared, state::Machine};
use crate::canvas::{Canvas, Rect};
use crate::font;
use crate::icons;
use crate::input::Key;
use crate::theme::Theme;
use crate::ui::{self, PILL_H, Style, Ui};
use crate::wm::{App, Ctx, Request, WinEvent};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Pointer bookkeeping shared by the small windows.
struct Ptr<A: Copy> {
    mouse: (i32, i32),
    hits: Vec<(Rect, A)>,
    hover: Option<A>,
}

impl<A: Copy + PartialEq> Ptr<A> {
    fn new() -> Self {
        Ptr { mouse: (-1, -1), hits: Vec::new(), hover: None }
    }
    /// Returns (needs redraw, clicked action).
    fn event(&mut self, ev: &WinEvent) -> (bool, Option<A>) {
        match *ev {
            WinEvent::Move { x, y } => {
                self.mouse = (x, y);
                let h = ui::find(&self.hits, x, y);
                let changed = h != self.hover;
                self.hover = h;
                (changed, None)
            }
            WinEvent::Leave => {
                self.mouse = (-1, -1);
                (self.hover.take().is_some(), None)
            }
            WinEvent::Press { x, y, button: 0 } => (true, ui::find(&self.hits, x, y)),
            _ => (false, None),
        }
    }
}

// ---------------------------------------------------------------- Log a moment

#[derive(Clone, Copy, PartialEq)]
enum LA {
    Field,
    Mood(usize),
    Save,
    Cancel,
}

const MOODS: [&str; 5] = ["Calm", "Proud", "Grateful", "Tired", "Frustrated"];

pub struct LogMoment {
    st: Shared,
    p: Ptr<LA>,
    text: String,
    mood: Option<usize>,
    caret: bool,
    ms: u32,
}

impl LogMoment {
    pub fn new(st: Shared) -> Self {
        LogMoment { st, p: Ptr::new(), text: String::new(), mood: None, caret: true, ms: 0 }
    }
    fn save(&mut self, cx: &mut Ctx) {
        let mut s = String::from(self.text.trim());
        if s.is_empty() && self.mood.is_none() {
            return;
        }
        if let Some(m) = self.mood {
            s = if s.is_empty() { String::from(MOODS[m]) } else { format!("{} ({})", s, MOODS[m]) };
        }
        let mut st = self.st.borrow_mut();
        st.moments.push(s);
        st.coins += 2;
        cx.requests.push(Request::RedrawAll);
        cx.close();
    }
}

impl App for LogMoment {
    fn draw(&mut self, cv: &mut Canvas, th: &Theme) {
        self.p.hits.clear();
        cv.clear(th.card);
        let mut ui = Ui { cv, th, mouse: self.p.mouse, hits: &mut self.p.hits };
        let w = ui.cv.w;
        font::SERIF_26_SEMI.draw(ui.cv, 36, 64, "What just happened?", th.ink);
        font::SANS_17.draw(ui.cv, 36, 100, "A line is enough. Moments add up into your week.", th.ink2);
        ui.text_field(Rect::new(36, 128, w - 72, 56), &self.text, "I finished the first draft", None, true, self.caret, LA::Field);
        font::SANS_15_SEMI.draw(ui.cv, 36, 232, "How did it feel?", th.ink2);
        let mut x = 36;
        for (i, m) in MOODS.iter().enumerate() {
            let s = if self.mood == Some(i) { Style::Selected } else { Style::Soft };
            x = ui.pill(x, 250, None, m, s, LA::Mood(i)).right() + 10;
        }
        let save = Ui::<LA>::pill_width(&font::SANS_17_SEMI, Some("check"), "Save moment");
        ui.pill(w - 36 - save, 440 - 36 - PILL_H, Some("check"), "Save moment", Style::Prominent, LA::Save);
        ui.pill(w - 36 - save - 12 - 120, 440 - 36 - PILL_H, None, "Cancel", Style::Standard, LA::Cancel);
    }

    fn event(&mut self, ev: &WinEvent, cx: &mut Ctx) -> bool {
        let (redraw, act) = self.p.event(ev);
        if let Some(a) = act {
            match a {
                LA::Mood(i) => self.mood = if self.mood == Some(i) { None } else { Some(i) },
                LA::Save => self.save(cx),
                LA::Cancel => cx.close(),
                LA::Field => {}
            }
            return true;
        }
        match *ev {
            WinEvent::Key { key, .. } => {
                match key {
                    Key::Char(c) => self.text.push(c),
                    Key::Backspace => {
                        self.text.pop();
                    }
                    Key::Enter => self.save(cx),
                    _ => return false,
                }
                self.caret = true;
                self.ms = 0;
                true
            }
            WinEvent::Tick { ms } => {
                self.ms += ms;
                if self.ms >= 530 {
                    self.ms %= 530;
                    self.caret = !self.caret;
                    return true;
                }
                false
            }
            _ => redraw,
        }
    }

    fn wants_ticks(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------- Energy

pub struct Energy {
    st: Shared,
    p: Ptr<u8>,
}

const LEVELS: [&str; 5] = ["Running on empty", "Low", "Steady", "Good", "Full of energy"];

impl Energy {
    pub fn new(st: Shared) -> Self {
        Energy { st, p: Ptr::new() }
    }
}

impl App for Energy {
    fn draw(&mut self, cv: &mut Canvas, th: &Theme) {
        self.p.hits.clear();
        cv.clear(th.card);
        let cur = self.st.borrow().energy_today;
        let mut ui = Ui { cv, th, mouse: self.p.mouse, hits: &mut self.p.hits };
        let w = ui.cv.w;
        font::SERIF_26_SEMI.draw(ui.cv, 36, 64, "How’s your energy right now?", th.ink);
        font::SANS_17.draw(ui.cv, 36, 100, "No right answer. It helps Glimmer suggest the right size of step.", th.ink2);
        let bw = (w - 72 - 4 * 12) / 5;
        for i in 0..5u8 {
            let r = Rect::new(36 + i as i32 * (bw + 12), 140, bw, 190);
            let sel = cur == Some(i + 1);
            let hov = ui.hovered(r);
            ui.cv.rrect(r, 20, if sel { th.accent } else if hov { th.pill_hover } else { th.pill });
            let fg = if sel { th.on_accent } else { th.ink };
            // A battery-like level meter.
            for k in 0..5 {
                let filled = k <= i as i32;
                let br = Rect::new(r.x + bw / 2 - 20, r.y + 94 - k * 14, 40, 10);
                ui.cv.rrect(br, 4, if filled { if sel { th.on_accent } else { th.t_green } } else { crate::canvas::mix(th.pill, fg, 40) });
            }
            for (j, line) in font::SANS_15_SEMI.wrap(LEVELS[i as usize], bw - 16).iter().enumerate() {
                font::SANS_15_SEMI.draw_centered(ui.cv, r.x, bw, r.y + 140 + j as i32 * 22, line, fg);
            }
            ui.hit(r, i + 1);
        }
        font::SANS_15.draw(ui.cv, 36, 380, "Press 1 to 5, or click one.", th.ink3);
    }

    fn event(&mut self, ev: &WinEvent, cx: &mut Ctx) -> bool {
        let (redraw, act) = self.p.event(ev);
        let pick = match (act, ev) {
            (Some(v), _) => Some(v),
            (None, WinEvent::Key { key: Key::Char(c), .. }) if ('1'..='5').contains(c) => Some(*c as u8 - b'0'),
            _ => None,
        };
        if let Some(v) = pick {
            self.st.borrow_mut().energy_today = Some(v);
            cx.requests.push(Request::RedrawAll);
            cx.close();
            return true;
        }
        redraw
    }
}

// ---------------------------------------------------------------- Glimmer ID

#[derive(Clone, Copy, PartialEq)]
enum GA {
    Cancel,
}

/// Passkey sign-in. The phone that holds the Glimmer ID passkey approves
/// this device; nothing is typed here, and there is no password.
pub struct GlimmerId {
    st: Shared,
    p: Ptr<GA>,
    ms: u32,
    dots: u8,
}

impl GlimmerId {
    pub fn new(st: Shared) -> Self {
        GlimmerId { st, p: Ptr::new(), ms: 0, dots: 0 }
    }
    fn code(&self) -> String {
        // A short pairing code derived from the device's public key fingerprint.
        let key = &self.st.borrow().machine.device_key;
        let mut h: u32 = 2166136261;
        for b in key.bytes() {
            h = (h ^ b as u32).wrapping_mul(16777619);
        }
        format!("{:03} {:03}", h % 1000, (h / 1000) % 1000)
    }
}

impl App for GlimmerId {
    fn draw(&mut self, cv: &mut Canvas, th: &Theme) {
        self.p.hits.clear();
        cv.clear(th.card);
        let code = self.code();
        let mut ui = Ui { cv, th, mouse: self.p.mouse, hits: &mut self.p.hits };
        let w = ui.cv.w;
        let cx = w / 2;
        ui.cv.circle(cx, 92, 50, crate::canvas::mix(th.card, th.t_blue, 40));
        ui.cv.ring(cx, 92, 50, 2, th.t_blue);
        // Draw the fingerprint glyph larger by stamping the 24px icon at 2x.
        let mut tmp = Canvas::new(24, 24);
        tmp.clear(0);
        icons::draw(&mut tmp, "fingerprint", 24, 0, 0, 0xffffff);
        for y in 0..48 {
            for x in 0..48 {
                let a = tmp.px[((y / 2) * 24 + x / 2) as usize] & 0xff;
                if a > 0 {
                    ui.cv.blend(cx - 24 + x, 68 + y, th.t_blue, a);
                }
            }
        }
        font::SERIF_26_SEMI.draw_centered(ui.cv, 0, w, 190, "Sync with your passkey", th.ink);
        font::SANS_17.draw_centered(ui.cv, 0, w, 226, "On your phone, open Glimmer and choose Approve a device.", th.ink2);
        font::SANS_17.draw_centered(ui.cv, 0, w, 252, "Check that it shows this code, then approve with your face or fingerprint.", th.ink2);
        // The code, in large digits on soft tiles.
        let f = &font::SANS_26_SEMI;
        let digits: Vec<char> = code.chars().collect();
        let tile = 56;
        let total = 6 * tile + 5 * 10 + 30;
        let mut x = cx - total / 2;
        for c in digits {
            if c == ' ' {
                x += 30;
                continue;
            }
            ui.cv.rrect(Rect::new(x, 288, tile, 70), 14, th.pill);
            let mut b = [0u8; 4];
            f.draw_centered(ui.cv, x, tile, 334, c.encode_utf8(&mut b), th.ink);
            x += tile + 10;
        }
        let dots = ".".repeat(self.dots as usize % 4);
        let wait = format!("Waiting for your phone{}", dots);
        font::SANS_17_SEMI.draw_centered(ui.cv, 0, w, 404, &wait, th.ink);
        font::SANS_15.draw_centered(ui.cv, 0, w, 436, "Approval finishes as soon as this machine is online. No password, ever.", th.ink3);
        let bw = 140;
        ui.pill(cx - bw / 2, 560 - 36 - PILL_H, None, "Cancel", Style::Standard, GA::Cancel);
    }

    fn event(&mut self, ev: &WinEvent, cx: &mut Ctx) -> bool {
        let (redraw, act) = self.p.event(ev);
        if act == Some(GA::Cancel) {
            cx.close();
            return true;
        }
        if let WinEvent::Tick { ms } = *ev {
            self.ms += ms;
            if self.ms >= 500 {
                self.ms %= 500;
                self.dots = self.dots.wrapping_add(1);
                return true;
            }
        }
        redraw
    }

    fn wants_ticks(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------- About this machine

pub struct About {
    m: Machine,
}

impl About {
    pub fn new(m: Machine) -> Self {
        About { m }
    }
}

impl App for About {
    fn draw(&mut self, cv: &mut Canvas, th: &Theme) {
        cv.clear(th.card);
        let m = &self.m;
        let (b, s) = (&font::SANS_17_SEMI, &font::SANS_17);
        let mut y = 50;
        b.draw(cv, 32, y, &m.kernel, th.ink);
        y += 40;
        let mem = format!("{} MiB", m.memory_mib);
        let rows: [(&str, &str); 6] = [
            ("Processor", &m.cpu),
            ("Memory", &mem),
            ("Display", &m.display),
            ("Firmware", &m.firmware),
            ("Secure Boot", &m.secure_boot),
            ("Device key", &m.device_key),
        ];
        for (k, v) in rows {
            s.draw(cv, 32, y, k, th.ink2);
            s.draw(cv, 200, y, &s.ellipsize(v, cv.w - 232), th.ink);
            y += 30;
        }
        y += 14;
        b.draw(cv, 32, y, "Graphics", th.ink2);
        y += 32;
        for g in &m.gpu {
            s.draw(cv, 32, y, g, th.ink);
            y += 30;
        }
        y += 14;
        b.draw(cv, 32, y, &format!("Devices ({})", m.devices.len()), th.ink2);
        y += 32;
        for d in m.devices.iter() {
            if y > cv.h - 16 {
                break;
            }
            font::SANS_15.draw(cv, 32, y, d, th.ink);
            y += 30;
        }
    }

    fn event(&mut self, _ev: &WinEvent, _cx: &mut Ctx) -> bool {
        false
    }
}
