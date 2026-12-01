//! The Glimmer app: the same places as the Mac and iPhone app (sidebar,
//! Today, Community, Coach, Plan and the rest), drawn natively.

pub mod bootlog;
mod pages;
mod sheets;
pub mod state;

use crate::canvas::{Canvas, Rect};
use crate::font;
use crate::icons;
use crate::input::{Key, Mods};
use crate::theme::{self, Look, Theme};
use crate::ui::{self, Style, Ui};
use crate::wm::{App, Ctx, Desktop, Request, WinEvent, WindowSpec};
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

pub use state::{Clock, Machine, State};

pub type Shared = Rc<RefCell<State>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Today,
    Community,
    Coach,
    Lessons,
    Plan,
    Toolkit,
    Insights,
    Weekly,
    Habits,
    Challenges,
    Cleaning,
    Seasonal,
    Settings,
}

pub const GLIMMER_PAGES: [Page; 6] = [Page::Today, Page::Community, Page::Coach, Page::Lessons, Page::Plan, Page::Toolkit];
pub const SPACE_PAGES: [Page; 7] =
    [Page::Insights, Page::Weekly, Page::Habits, Page::Challenges, Page::Cleaning, Page::Seasonal, Page::Settings];

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Page::Today => "Today",
            Page::Community => "Community",
            Page::Coach => "Coach",
            Page::Lessons => "Lessons",
            Page::Plan => "Plan",
            Page::Toolkit => "Toolkit",
            Page::Insights => "Insights",
            Page::Weekly => "Weekly",
            Page::Habits => "Habits",
            Page::Challenges => "Challenges",
            Page::Cleaning => "Cleaning & maintenance",
            Page::Seasonal => "Seasonal",
            Page::Settings => "Settings",
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Page::Today => "today",
            Page::Community => "community",
            Page::Coach => "coach",
            Page::Lessons => "lessons",
            Page::Plan => "plan",
            Page::Toolkit => "toolkit",
            Page::Insights => "insights",
            Page::Weekly => "weekly",
            Page::Habits => "habits",
            Page::Challenges => "challenges",
            Page::Cleaning => "cleaning",
            Page::Seasonal => "seasonal",
            Page::Settings => "settings",
        }
    }
    pub fn tint(self, th: &Theme) -> u32 {
        match self {
            Page::Today | Page::Plan | Page::Cleaning => th.t_blue,
            Page::Community => th.t_brown,
            Page::Coach | Page::Seasonal => th.t_red,
            Page::Lessons | Page::Toolkit | Page::Settings => th.t_purple,
            Page::Insights | Page::Habits => th.t_green,
            Page::Weekly | Page::Challenges => th.t_gold,
        }
    }
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    None,
    Search,
    Coach,
    Plan,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Nav(Page),
    ToggleSidebar,
    Energy,
    LogMoment,
    Focus(Field),
    Tab(u8),
    Vote(usize, i8),
    ToggleTask(usize),
    CoachSend,
    PlanAdd,
    SetLook(Look),
    SetZone(state::Zone),
    GlimmerId,
    SignOut,
    AboutMachine,
    Habit(usize, usize),
    Suggest(u8),
    BootLog,
    LogFilter,
    Nothing,
}

pub struct Shell {
    st: Shared,
    page: Page,
    scroll: [i32; 13],
    max_scroll: i32,
    mouse: (i32, i32),
    hits: Vec<(Rect, Act)>,
    pub field: Field,
    pub search: String,
    pub coach_in: String,
    pub plan_in: String,
    caret_on: bool,
    caret_ms: u32,
    clock_ms: u32,
    pub tab: u8,
    sidebar: bool,
    look: Look,
    hover_act: Option<Act>,
    log: Option<bootlog::LogView>,
    log_auto_done: bool,
    status_ms: u32,
}

pub const SIDEBAR_W: i32 = 320;
pub const TOOLBAR_H: i32 = 84;

impl Shell {
    pub fn new(st: Shared) -> Shell {
        Shell {
            st,
            page: Page::Today,
            scroll: [0; 13],
            max_scroll: 0,
            mouse: (-1, -1),
            hits: Vec::new(),
            field: Field::None,
            search: String::new(),
            coach_in: String::new(),
            plan_in: String::new(),
            caret_on: true,
            caret_ms: 0,
            clock_ms: 0,
            tab: 0,
            sidebar: true,
            look: Look::Glimmer,
            hover_act: None,
            log: None,
            log_auto_done: false,
            status_ms: 0,
        }
    }

    fn content_rect(&self, cv: &Canvas) -> Rect {
        let x = if self.sidebar { SIDEBAR_W } else { 0 };
        Rect::new(x, 0, cv.w - x, cv.h)
    }

    fn draw_sidebar(&self, ui: &mut Ui<Act>) {
        let th = *ui.th;
        let h = ui.cv.h;
        ui.cv.fill(Rect::new(0, 0, SIDEBAR_W, h), th.sidebar);
        ui.cv.fill(Rect::new(SIDEBAR_W - 1, 0, 1, h), th.sidebar_line);
        // Glimmer mark.
        ui.cv.circle(40, 41, 18, th.accent);
        icons::draw(ui.cv, "sparkle", 18, 31, 32, th.on_accent);
        font::SANS_20_SEMI.draw(ui.cv, 70, 48, "Glimmer", th.ink);
        ui.icon_button(SIDEBAR_W - 76, 18, "sidebar", Style::Standard, Act::ToggleSidebar);

        let mut y = 108;
        let section = |ui: &mut Ui<Act>, y: &mut i32, title: &str, pages: &[Page], page: Page| {
            font::SANS_15_SEMI.draw(ui.cv, 22, *y + 16, title, th.ink2);
            *y += 28;
            ui.cv.hline(0, *y, SIDEBAR_W - 1, th.sidebar_line);
            *y += 8;
            for &p in pages {
                let r = Rect::new(0, *y, SIDEBAR_W - 1, 50);
                let sel = p == page;
                if sel {
                    ui.cv.fill(r, th.sidebar_sel);
                } else if ui.hovered(r) {
                    ui.cv.fill_alpha(r, th.sidebar_sel, 140);
                }
                icons::draw(ui.cv, p.icon(), 24, 36, *y + 13, p.tint(&th));
                let f = if sel { &font::SANS_20_SEMI } else { &font::SANS_20 };
                f.draw(ui.cv, 76, *y + 32, p.title(), th.ink);
                ui.hit(r, Act::Nav(p));
                *y += 50;
            }
            *y += 14;
        };
        section(ui, &mut y, "Glimmer", &GLIMMER_PAGES, self.page);
        section(ui, &mut y, "Your space", &SPACE_PAGES, self.page);

        // Who is here: device key and Glimmer ID, at the foot of the sidebar.
        let st = self.st.borrow();
        let r = Rect::new(14, h - 92, SIDEBAR_W - 28, 74);
        if ui.hovered(r) {
            ui.cv.rrect(r, 16, th.sidebar_sel);
        }
        let (name, sub) = match &st.glimmer_id {
            Some(n) => (n.clone(), String::from("Syncing with Glimmer ID")),
            None => (String::from("This device"), String::from("Ready, no sign-in needed")),
        };
        if st.glimmer_id.is_some() {
            ui.avatar(28, h - 77, 44, name.chars().next().unwrap_or('G'), th.t_blue);
        } else {
            ui.cv.circle(50, h - 55, 22, crate::canvas::mix(th.sidebar, th.t_gold, 50));
            icons::draw(ui.cv, "key", 24, 38, h - 67, th.t_gold);
        }
        font::SANS_17_SEMI.draw(ui.cv, 84, h - 58, &name, th.ink);
        font::SANS_15.draw(ui.cv, 84, h - 34, &sub, th.ink2);
        ui.hit(r, Act::Nav(Page::Settings));
    }

    fn draw_toolbar(&self, ui: &mut Ui<Act>, c: Rect) {
        let th = *ui.th;
        ui.cv.fill(Rect::new(c.x, 0, c.w, TOOLBAR_H), th.bg);
        let mut x = c.x + 24;
        if !self.sidebar {
            x = ui.icon_button(x, 18, "sidebar", Style::Standard, Act::ToggleSidebar).right() + 12;
        }
        x = ui.icon_button(x, 18, "energy", Style::Standard, Act::Energy).right() + 12;
        x = ui.icon_button(x, 18, "plus", Style::Prominent, Act::LogMoment).right() + 12;
        if self.page == Page::Community {
            x = ui.icon_button(x, 18, "compose", Style::Prominent, Act::LogMoment).right() + 12;
        }
        let sw = (c.right() - x - 24 - 64).min(520);
        let (caret, f) = (self.caret_on, self.field == Field::Search);
        ui.text_field(Rect::new(x + 8, 18, sw, 46), &self.search, "Search Glimmer", Some("search"), f, caret, Act::Focus(Field::Search));
        // Clock at the right of the toolbar.
        let st = self.st.borrow();
        let t = alloc::format!("{} {}", st.now().time(), st.now().ampm());
        let fw = font::SANS_17_SEMI.width(&t);
        font::SANS_17_SEMI.draw(ui.cv, c.right() - 28 - fw, 48, &t, th.ink2);
        ui.cv.hline(c.x, TOOLBAR_H - 1, c.w, if self.scroll[self.page.index()] > 0 { th.line } else { th.bg });
    }

    fn act(&mut self, a: Act, cx: &mut Ctx) {
        if !matches!(a, Act::Focus(_)) && !matches!(a, Act::CoachSend | Act::PlanAdd) {
            self.field = Field::None;
        }
        match a {
            Act::Nav(p) => self.set_page(p),
            Act::ToggleSidebar => self.sidebar = !self.sidebar,
            Act::Energy => cx.open(WindowSpec::sheet("How’s your energy?", 640, 430), Box::new(sheets::Energy::new(self.st.clone()))),
            Act::LogMoment => cx.open(WindowSpec::sheet("Log a moment", 680, 440), Box::new(sheets::LogMoment::new(self.st.clone()))),
            Act::Focus(f) => self.field = f,
            Act::Tab(t) => {
                self.tab = t;
                self.scroll[self.page.index()] = 0;
            }
            Act::Vote(i, v) => {
                let mut st = self.st.borrow_mut();
                let p = &mut st.posts[i];
                // Undo the previous vote, then apply the new one (tap again to clear).
                match p.vote {
                    1 => p.up -= 1,
                    -1 => p.down -= 1,
                    _ => {}
                }
                p.vote = if p.vote == v { 0 } else { v };
                match p.vote {
                    1 => p.up += 1,
                    -1 => p.down += 1,
                    _ => {}
                }
            }
            Act::ToggleTask(i) => {
                let mut st = self.st.borrow_mut();
                let t = &mut st.tasks[i];
                t.done = !t.done;
                if t.done { st.coins += 5 } else { st.coins -= 5 }
            }
            Act::CoachSend => self.send_coach(),
            Act::PlanAdd => self.add_task(),
            Act::SetLook(l) => {
                self.look = l;
                cx.requests.push(Request::Theme(if l == Look::Light { theme::LIGHT } else { theme::DARK }));
            }
            Act::SetZone(z) => {
                self.st.borrow_mut().zone = z;
                cx.requests.push(Request::RedrawAll);
            }
            Act::GlimmerId => cx.open(WindowSpec::sheet("Glimmer ID", 720, 560), Box::new(sheets::GlimmerId::new(self.st.clone()))),
            Act::SignOut => self.st.borrow_mut().glimmer_id = None,
            Act::AboutMachine => {
                let m = self.st.borrow().machine.clone();
                let h = 300 + (m.devices.len().min(12) as i32 + m.gpu.len() as i32) * 30;
                cx.open(WindowSpec::window("About this machine", 760, h.min(cx.screen.h - 160)), Box::new(sheets::About::new(m)));
            }
            Act::Habit(i, d) => {
                let mut st = self.st.borrow_mut();
                st.habits[i].1[d] = !st.habits[i].1[d];
            }
            Act::Suggest(n) => {
                self.coach_in = String::from(pages::SUGGESTIONS[n as usize]);
                self.send_coach();
            }
            Act::BootLog => self.toggle_log(false),
            Act::LogFilter => {
                let src = self.log_source();
                if let Some(v) = self.log.as_mut() {
                    let on = !v.nvidia_only;
                    v.set_filter(on, src);
                }
            }
            Act::Nothing => {}
        }
    }

    fn log_source(&self) -> Option<bootlog::LogSource> {
        self.st.borrow().machine.log
    }

    fn toggle_log(&mut self, nvidia_only: bool) {
        self.log = match self.log {
            Some(_) => None,
            None => Some(bootlog::LogView::new(nvidia_only, self.log_source())),
        };
        self.mouse = (-1, -1);
    }

    /// Keys while the boot log is open.
    fn log_key(&mut self, key: Key) -> bool {
        let src = self.log_source();
        let Some(v) = self.log.as_mut() else { return false };
        match key {
            Key::F(2) | Key::Escape => self.log = None,
            Key::Char('n') | Key::Char('N') => {
                let on = !v.nvidia_only;
                v.set_filter(on, src);
            }
            Key::Up => v.scroll(1),
            Key::Down => v.scroll(-1),
            Key::PageUp => v.scroll(20),
            Key::PageDown => v.scroll(-20),
            Key::Home => v.scroll(i32::MAX / 2),
            Key::End => v.back = 0,
            _ => return false,
        }
        true
    }

    fn set_page(&mut self, p: Page) {
        self.page = p;
        self.field = if p == Page::Coach { Field::Coach } else { Field::None };
    }

    fn send_coach(&mut self) {
        let text = core::mem::take(&mut self.coach_in);
        let text = String::from(text.trim());
        if text.is_empty() {
            return;
        }
        let reply = pages::coach_reply(&text);
        let mut st = self.st.borrow_mut();
        st.chat.push(state::Message { mine: true, text });
        st.chat.push(state::Message { mine: false, text: String::from(reply) });
        self.field = Field::Coach;
        self.scroll[Page::Coach.index()] = i32::MAX / 2; // stick to the newest message
    }

    fn add_task(&mut self) {
        let t = core::mem::take(&mut self.plan_in);
        if !t.trim().is_empty() {
            self.st.borrow_mut().tasks.push(state::Task { title: String::from(t.trim()), done: false });
        }
        self.field = Field::Plan;
    }

    fn type_key(&mut self, key: Key, _mods: Mods, cx: &mut Ctx) -> bool {
        let buf = match self.field {
            Field::Search => &mut self.search,
            Field::Coach => &mut self.coach_in,
            Field::Plan => &mut self.plan_in,
            Field::None => {
                // Without a text field focused, keys move around the app.
                let all: Vec<Page> = GLIMMER_PAGES.iter().chain(SPACE_PAGES.iter()).copied().collect();
                let i = all.iter().position(|&p| p == self.page).unwrap_or(0);
                match key {
                    Key::Down if _mods.ctrl || _mods.alt => self.set_page(all[(i + 1) % all.len()]),
                    Key::Up if _mods.ctrl || _mods.alt => self.set_page(all[(i + all.len() - 1) % all.len()]),
                    Key::Down => self.scroll_by(80),
                    Key::Up => self.scroll_by(-80),
                    Key::PageDown | Key::Char(' ') => self.scroll_by(600),
                    Key::PageUp => self.scroll_by(-600),
                    Key::Home => self.scroll[self.page.index()] = 0,
                    Key::Char('/') => self.field = Field::Search,
                    Key::Char(c) if ('1'..='9').contains(&c) => self.set_page(all[(c as usize - '1' as usize).min(all.len() - 1)]),
                    Key::Tab => self.set_page(all[(i + 1) % all.len()]),
                    _ => return false,
                }
                return true;
            }
        };
        match key {
            Key::Char(c) => buf.push(c),
            Key::Backspace => {
                buf.pop();
            }
            Key::Escape => self.field = Field::None,
            Key::Enter => match self.field {
                Field::Coach => self.act(Act::CoachSend, cx),
                Field::Plan => self.act(Act::PlanAdd, cx),
                Field::Search => {
                    // Search opens Community filtered by the words typed.
                    self.page = Page::Community;
                    self.field = Field::None;
                }
                Field::None => {}
            },
            _ => return false,
        }
        self.caret_on = true;
        self.caret_ms = 0;
        true
    }

    fn scroll_by(&mut self, d: i32) {
        let s = &mut self.scroll[self.page.index()];
        *s = (*s + d).clamp(0, self.max_scroll.max(0));
    }
}

impl App for Shell {
    fn draw(&mut self, cv: &mut Canvas, th: &Theme) {
        self.hits.clear();
        cv.clear(th.bg);
        let c = self.content_rect(cv);
        let page = self.page;
        // Page content, scrolled, under the toolbar.
        let view = Rect::new(c.x, TOOLBAR_H, c.w, c.h - TOOLBAR_H);
        {
            let mut hits = core::mem::take(&mut self.hits);
            let scroll = self.scroll[page.index()];
            let old = cv.push_clip(view);
            let mut ui = Ui { cv, th, mouse: self.mouse, hits: &mut hits };
            let total = pages::draw(&mut ui, self, page, view, scroll);
            cv.set_clip(old);
            self.max_scroll = (total - view.h).max(0);
            if scroll > self.max_scroll {
                self.scroll[page.index()] = self.max_scroll;
                if page == Page::Coach || scroll > self.max_scroll + 10 {
                    // Redraw at the clamped position (also used to stick chat to the bottom).
                    hits.clear();
                    cv.fill(view, th.bg);
                    let old = cv.push_clip(view);
                    let mut ui = Ui { cv, th, mouse: self.mouse, hits: &mut hits };
                    pages::draw(&mut ui, self, page, view, self.max_scroll);
                    cv.set_clip(old);
                }
            }
            // Hits outside the visible page area must not fire.
            hits.retain(|(r, _)| !r.intersect(&view).is_empty());
            self.hits = hits;
        }
        let mut hits = core::mem::take(&mut self.hits);
        {
            let mut ui = Ui { cv, th, mouse: self.mouse, hits: &mut hits };
            self.draw_toolbar(&mut ui, c);
            if self.sidebar {
                self.draw_sidebar(&mut ui);
            }
        }
        self.hits = hits;
        if let Some(v) = self.log.as_mut() {
            // The boot log covers everything; nothing underneath takes clicks.
            self.hits.clear();
            let mut hits = core::mem::take(&mut self.hits);
            let full = Rect::new(0, 0, cv.w, cv.h);
            let mut ui = Ui { cv, th, mouse: self.mouse, hits: &mut hits };
            v.draw(&mut ui, full);
            self.hits = hits;
        }
        self.hover_act = ui::find(&self.hits, self.mouse.0, self.mouse.1);
    }

    fn event(&mut self, ev: &WinEvent, cx: &mut Ctx) -> bool {
        match *ev {
            WinEvent::Move { x, y } => {
                self.mouse = (x, y);
                ui::find(&self.hits, x, y) != self.hover_act
            }
            WinEvent::Leave => {
                self.mouse = (-1, -1);
                self.hover_act.take().is_some()
            }
            WinEvent::Press { x, y, button: 0 } => {
                match ui::find(&self.hits, x, y) {
                    Some(a) => self.act(a, cx),
                    None => self.field = Field::None,
                }
                true
            }
            WinEvent::Scroll { dy, .. } => {
                match self.log.as_mut() {
                    Some(v) => v.scroll(-dy * 3),
                    None => self.scroll_by(dy * 60),
                }
                true
            }
            WinEvent::Key { key, .. } if self.log.is_some() => self.log_key(key),
            WinEvent::Key { key: Key::F(2), .. } => {
                self.toggle_log(false);
                true
            }
            WinEvent::Key { key, mods } => self.type_key(key, mods, cx),
            WinEvent::Tick { ms } => {
                let mut redraw = false;
                self.caret_ms += ms;
                if self.caret_ms >= 530 {
                    self.caret_ms %= 530;
                    if self.field != Field::None {
                        self.caret_on = !self.caret_on;
                        redraw = true;
                    }
                }
                self.clock_ms += ms;
                if self.st.borrow_mut().clock.advance_ms(&mut self.clock_ms) {
                    redraw = true;
                }
                let src = self.log_source();
                if let Some(v) = self.log.as_mut() {
                    redraw |= v.tick(ms, src);
                }
                // Open the boot log by itself once if NVIDIA bring-up fails.
                self.status_ms += ms;
                if !self.log_auto_done && self.status_ms >= 1000 {
                    self.status_ms = 0;
                    if let Some(src) = src {
                        if bootlog::nvidia_failed(&(src.status)()) {
                            self.log_auto_done = true;
                            self.log = Some(bootlog::LogView::new(true, Some(src)));
                            redraw = true;
                        }
                    }
                }
                redraw
            }
            WinEvent::Focus(_) => true,
            _ => false,
        }
    }

    fn wants_ticks(&self) -> bool {
        true
    }
}

/// Start Glimmer on a `w` x `h` screen: straight into the Glimmer app. There
/// is no login; the device's own key works silently, and a Glimmer ID passkey
/// is optional, only for syncing.
pub fn boot(w: i32, h: i32, machine: Machine, clock: Clock) -> Desktop {
    let st: Shared = Rc::new(RefCell::new(State::new(clock, machine)));
    let mut d = Desktop::new(w, h, theme::DARK);
    d.open(WindowSpec::fullscreen(w, h), Box::new(Shell::new(st)));
    d
}
