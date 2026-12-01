//! The compositor and window manager.
//!
//! Every window owns an off-screen surface its app draws into only when it
//! changes. The compositor keeps a back buffer of the whole screen, tracks
//! the damaged region (window changes, moves, the pointer), recomposes just
//! that region (desktop, shadows, window chrome, surfaces, scrims, pointer)
//! and reports it so the display driver copies only what changed.

use crate::canvas::{Canvas, Rect};
use crate::font;
use crate::icons;
use crate::input::{Event, Key, Mods};
use crate::theme::Theme;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

pub const TITLE_H: i32 = 46;
pub const WIN_RADIUS: i32 = 16;
const SHADOW: i32 = 28;

/// What an app inside a window sees. Coordinates are local to its surface.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WinEvent {
    Key { key: Key, mods: Mods },
    Move { x: i32, y: i32 },
    Leave,
    Press { x: i32, y: i32, button: u8 },
    Release { x: i32, y: i32, button: u8 },
    Scroll { x: i32, y: i32, dy: i32 },
    Tick { ms: u32 },
    Focus(bool),
}

pub enum Request {
    /// Open a new window.
    Open(WindowSpec, Box<dyn App>),
    /// Close the window that made the request.
    Close,
    /// Switch the whole desktop's look.
    Theme(Theme),
    /// Mark another window (by id) for redraw, e.g. after shared data changed.
    RedrawAll,
}

#[derive(Default)]
pub struct Ctx {
    pub requests: Vec<Request>,
    pub screen: Rect,
}

impl Ctx {
    pub fn open(&mut self, spec: WindowSpec, app: Box<dyn App>) {
        self.requests.push(Request::Open(spec, app));
    }
    pub fn close(&mut self) {
        self.requests.push(Request::Close);
    }
}

pub trait App {
    /// Draw the whole surface.
    fn draw(&mut self, cv: &mut Canvas, th: &Theme);
    /// Handle an event; return true when the surface needs redrawing.
    fn event(&mut self, ev: &WinEvent, cx: &mut Ctx) -> bool;
    /// Receive Tick events (caret blink, clocks, animation).
    fn wants_ticks(&self) -> bool {
        false
    }
}

#[derive(Clone)]
pub struct WindowSpec {
    pub title: String,
    /// Content size (the title bar is added for framed windows).
    pub w: i32,
    pub h: i32,
    /// None centres the window.
    pub at: Option<(i32, i32)>,
    pub framed: bool,
    /// Modal windows dim everything below them and take all input.
    pub modal: bool,
}

impl WindowSpec {
    pub fn sheet(title: &str, w: i32, h: i32) -> WindowSpec {
        WindowSpec { title: String::from(title), w, h, at: None, framed: true, modal: true }
    }
    pub fn window(title: &str, w: i32, h: i32) -> WindowSpec {
        WindowSpec { title: String::from(title), w, h, at: None, framed: true, modal: false }
    }
    pub fn fullscreen(w: i32, h: i32) -> WindowSpec {
        WindowSpec { title: String::new(), w, h, at: Some((0, 0)), framed: false, modal: false }
    }
}

struct Window {
    id: u32,
    frame: Rect,
    title: String,
    framed: bool,
    modal: bool,
    surf: Canvas,
    app: Box<dyn App>,
    dirty: bool,
    hover_close: bool,
}

impl Window {
    fn content(&self) -> Rect {
        if self.framed {
            Rect::new(self.frame.x, self.frame.y + TITLE_H, self.frame.w, self.frame.h - TITLE_H)
        } else {
            self.frame
        }
    }
    fn outer(&self) -> Rect {
        if self.framed { self.frame.inset(-SHADOW).union(&self.frame.inset(-SHADOW).offset(0, SHADOW / 3)) } else { self.frame }
    }
    fn close_box(&self) -> Rect {
        Rect::new(self.frame.x + 14, self.frame.y + (TITLE_H - 28) / 2, 28, 28)
    }
}

struct Drag {
    id: u32,
    dx: i32,
    dy: i32,
}

pub struct Desktop {
    pub screen: Canvas,
    pub theme: Theme,
    wins: Vec<Window>,
    next_id: u32,
    pub cursor: (i32, i32),
    cursor_shown: bool,
    buttons: u8,
    drag: Option<Drag>,
    /// Window that got the last press (receives the release).
    grab: Option<u32>,
    hover: Option<u32>,
    damage: Rect,
}

fn cursor_rect(x: i32, y: i32) -> Rect {
    Rect::new(x - 1, y - 1, 16, 24)
}

// 1 = outline, 2 = fill.
const ARROW: [&[u8]; 21] = [
    b"1", b"11", b"121", b"1221", b"12221", b"122221", b"1222221", b"12222221", b"122222221",
    b"1222222221", b"12222222221", b"122222222221", b"1222222111111", b"1222122221", b"122112221",
    b"12101222211", b"1100122221", b"1000012221", b"0000012221", b"00000012221", b"0000000111",
];

impl Desktop {
    pub fn new(w: i32, h: i32, theme: Theme) -> Desktop {
        Desktop {
            screen: Canvas::new(w, h),
            theme,
            wins: Vec::new(),
            next_id: 1,
            cursor: (w / 2, h / 2),
            cursor_shown: false,
            buttons: 0,
            drag: None,
            grab: None,
            hover: None,
            damage: Rect::new(0, 0, w, h),
        }
    }

    pub fn size(&self) -> (i32, i32) {
        (self.screen.w, self.screen.h)
    }

    pub fn window_count(&self) -> usize {
        self.wins.len()
    }

    pub fn show_cursor(&mut self, on: bool) {
        self.cursor_shown = on;
        self.damage_rect(cursor_rect(self.cursor.0, self.cursor.1));
    }

    fn damage_rect(&mut self, r: Rect) {
        self.damage = self.damage.union(&r.intersect(&self.screen.bounds()));
    }

    pub fn damage_all(&mut self) {
        self.damage = self.screen.bounds();
    }

    pub fn open(&mut self, spec: WindowSpec, app: Box<dyn App>) -> u32 {
        let (sw, sh) = self.size();
        let h = spec.h + if spec.framed { TITLE_H } else { 0 };
        let (x, y) = spec.at.unwrap_or(((sw - spec.w) / 2, ((sh - h) / 2 - 20).max(0)));
        let id = self.next_id;
        self.next_id += 1;
        let prev_focus = self.focused();
        let win = Window {
            id,
            frame: Rect::new(x, y, spec.w, h),
            title: spec.title,
            framed: spec.framed,
            modal: spec.modal,
            surf: Canvas::new(spec.w, spec.h),
            app,
            dirty: true,
            hover_close: false,
        };
        if win.modal { self.damage_all() } else { self.damage_rect(win.outer()) }
        self.wins.push(win);
        if let Some(p) = prev_focus {
            self.send(p, WinEvent::Focus(false));
        }
        self.send(id, WinEvent::Focus(true));
        id
    }

    pub fn close(&mut self, id: u32) {
        if let Some(i) = self.index(id) {
            let w = self.wins.remove(i);
            if w.modal { self.damage_all() } else { self.damage_rect(w.outer()) }
            if self.grab == Some(id) { self.grab = None; }
            if self.hover == Some(id) { self.hover = None; }
            if let Some(f) = self.focused() {
                self.send(f, WinEvent::Focus(true));
            }
        }
    }

    fn index(&self, id: u32) -> Option<usize> {
        self.wins.iter().position(|w| w.id == id)
    }

    pub fn focused(&self) -> Option<u32> {
        self.wins.last().map(|w| w.id)
    }

    fn raise(&mut self, id: u32) {
        if let Some(i) = self.index(id) {
            if i + 1 != self.wins.len() {
                let old = self.focused();
                let w = self.wins.remove(i);
                self.damage_rect(w.outer());
                self.wins.push(w);
                if let Some(o) = old { self.send(o, WinEvent::Focus(false)); }
                self.send(id, WinEvent::Focus(true));
            }
        }
    }

    /// Top-most window under (x, y), respecting modality.
    fn hit(&self, x: i32, y: i32) -> Option<u32> {
        for w in self.wins.iter().rev() {
            if w.frame.contains(x, y) {
                return Some(w.id);
            }
            if w.modal {
                return None; // nothing below a modal takes input
            }
        }
        None
    }

    fn send(&mut self, id: u32, ev: WinEvent) {
        let Some(i) = self.index(id) else { return };
        let mut cx = Ctx { requests: Vec::new(), screen: self.screen.bounds() };
        let redraw = self.wins[i].app.event(&ev, &mut cx);
        if redraw {
            self.wins[i].dirty = true;
        }
        for r in cx.requests {
            match r {
                Request::Open(spec, app) => {
                    self.open(spec, app);
                }
                Request::Close => self.close(id),
                Request::Theme(t) => {
                    self.theme = t;
                    for w in &mut self.wins { w.dirty = true; }
                    self.damage_all();
                }
                Request::RedrawAll => {
                    for w in &mut self.wins { w.dirty = true; }
                }
            }
        }
    }

    fn local(&self, id: u32, x: i32, y: i32) -> (i32, i32) {
        let c = self.index(id).map(|i| self.wins[i].content()).unwrap_or_default();
        (x - c.x, y - c.y)
    }

    fn move_cursor(&mut self, x: i32, y: i32) {
        let (sw, sh) = self.size();
        let (x, y) = (x.clamp(0, sw - 1), y.clamp(0, sh - 1));
        let old = self.cursor;
        self.cursor = (x, y);
        self.cursor_shown = true;
        self.damage_rect(cursor_rect(old.0, old.1));
        self.damage_rect(cursor_rect(x, y));

        if let Some(d) = &self.drag {
            let id = d.id;
            let (dx, dy) = (d.dx, d.dy);
            if let Some(i) = self.index(id) {
                let before = self.wins[i].outer();
                let ny = (y - dy).clamp(0, sh - TITLE_H);
                self.wins[i].frame.x = x - dx;
                self.wins[i].frame.y = ny;
                let after = self.wins[i].outer();
                self.damage_rect(before);
                self.damage_rect(after);
            }
            return;
        }
        let target = self.grab.or_else(|| self.hit(x, y));
        if self.hover != target {
            if let Some(h) = self.hover {
                self.send(h, WinEvent::Leave);
                if let Some(i) = self.index(h) {
                    if self.wins[i].hover_close {
                        self.wins[i].hover_close = false;
                        let r = self.wins[i].close_box();
                        self.damage_rect(r);
                    }
                }
            }
            self.hover = target;
        }
        if let Some(t) = target {
            let i = self.index(t).unwrap();
            if self.wins[i].framed {
                let hc = self.wins[i].close_box().contains(x, y);
                if hc != self.wins[i].hover_close {
                    self.wins[i].hover_close = hc;
                    let r = self.wins[i].close_box();
                    self.damage_rect(r);
                }
            }
            let (lx, ly) = self.local(t, x, y);
            self.send(t, WinEvent::Move { x: lx, y: ly });
        }
    }

    /// Feed one input event.
    pub fn handle(&mut self, ev: Event) {
        match ev {
            Event::MouseMove { dx, dy } => self.move_cursor(self.cursor.0 + dx, self.cursor.1 + dy),
            Event::MouseTo { x, y } => self.move_cursor(x, y),
            Event::Button { button, down } => {
                let (x, y) = self.cursor;
                if down {
                    self.buttons |= 1 << button;
                    let Some(id) = self.hit(x, y) else { return };
                    self.raise(id);
                    let i = self.index(id).unwrap();
                    let w = &self.wins[i];
                    if w.framed && y < w.frame.y + TITLE_H {
                        if w.close_box().contains(x, y) {
                            self.close(id);
                        } else if button == 0 {
                            self.drag = Some(Drag { id, dx: x - w.frame.x, dy: y - w.frame.y });
                        }
                        return;
                    }
                    self.grab = Some(id);
                    let (lx, ly) = self.local(id, x, y);
                    self.send(id, WinEvent::Press { x: lx, y: ly, button });
                } else {
                    self.buttons &= !(1 << button);
                    self.drag = None;
                    if let Some(id) = self.grab.take() {
                        let (lx, ly) = self.local(id, x, y);
                        self.send(id, WinEvent::Release { x: lx, y: ly, button });
                    }
                }
            }
            Event::Scroll { dy } => {
                let (x, y) = self.cursor;
                if let Some(id) = self.hit(x, y) {
                    let (lx, ly) = self.local(id, x, y);
                    self.send(id, WinEvent::Scroll { x: lx, y: ly, dy });
                }
            }
            Event::Key { key, mods } => {
                if let Some(id) = self.focused() {
                    // Escape closes a sheet.
                    let i = self.index(id).unwrap();
                    if key == Key::Escape && self.wins[i].modal {
                        self.close(id);
                        return;
                    }
                    self.send(id, WinEvent::Key { key, mods });
                }
            }
            Event::Tick { ms } => {
                let ids: Vec<u32> = self.wins.iter().filter(|w| w.app.wants_ticks()).map(|w| w.id).collect();
                for id in ids {
                    self.send(id, WinEvent::Tick { ms });
                }
            }
        }
    }

    /// Redraw what changed. Returns the screen region to copy to the display.
    pub fn render(&mut self) -> Option<Rect> {
        let th = self.theme;
        for i in 0..self.wins.len() {
            if self.wins[i].dirty {
                let w = &mut self.wins[i];
                w.surf.set_clip(w.surf.bounds());
                w.app.draw(&mut w.surf, &th);
                w.dirty = false;
                let r = w.outer();
                self.damage_rect(r);
            }
        }
        let d = self.damage;
        if d.is_empty() {
            return None;
        }
        self.damage = Rect::default();
        self.compose(d);
        Some(d)
    }

    fn compose(&mut self, d: Rect) {
        let th = self.theme;
        let cv = &mut self.screen;
        cv.set_clip(d);
        cv.fill(d, th.desk);
        for w in &self.wins {
            if w.modal {
                cv.fill_alpha(d, th.scrim, if th.look == crate::theme::Look::Light { 70 } else { 120 });
            }
            if !w.outer().intersect(&d).is_empty() {
                if w.framed {
                    cv.shadow(w.frame, WIN_RADIUS, SHADOW, if th.look == crate::theme::Look::Light { 9 } else { 22 });
                    let c = w.content();
                    cv.rrect(w.frame, WIN_RADIUS, th.card);
                    cv.blit_in(&w.surf, c.x, c.y, w.frame, WIN_RADIUS);
                    cv.hline(w.frame.x, c.y - 1, w.frame.w, th.line);
                    cv.rrect_stroke(w.frame, WIN_RADIUS, 1, th.line);
                    let f = &font::SANS_17_SEMI;
                    let t = f.ellipsize(&w.title, w.frame.w - 140);
                    f.draw_centered(cv, w.frame.x, w.frame.w, w.frame.y + (TITLE_H + f.ascent() - 6) / 2, &t, th.ink);
                    let cb = w.close_box();
                    cv.circle(cb.x + 14, cb.y + 14, 14, if w.hover_close { th.pill_hover } else { th.pill });
                    icons::draw(cv, "close", 18, cb.x + 5, cb.y + 5, th.ink2);
                } else {
                    cv.blit(&w.surf, w.frame.x, w.frame.y);
                }
            }
        }
        if self.cursor_shown {
            draw_cursor(cv, self.cursor.0, self.cursor.1);
        }
        cv.set_clip(cv.bounds());
    }
}

fn draw_cursor(cv: &mut Canvas, x: i32, y: i32) {
    for (row, line) in ARROW.iter().enumerate() {
        for (col, &c) in line.iter().enumerate() {
            let color = match c {
                b'1' => 0xffffff,
                b'2' => 0x111111,
                _ => continue,
            };
            cv.blend(x + col as i32, y + row as i32, color, 255);
        }
    }
}
