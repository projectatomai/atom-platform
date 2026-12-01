//! The pages of the Glimmer app.

use super::{Act, Field, Page, Shell};
use crate::canvas::{Rect, mix};
use crate::font;
use crate::icons;
use crate::theme::Look;
use crate::ui::{PILL_H, Style, Ui};
use alloc::format;
use alloc::string::String;

pub const SUGGESTIONS: [&str; 3] = [
    "I can't get started on something",
    "I'm feeling overwhelmed",
    "Help me plan tomorrow",
];

/// Coach replies from Glimmer's built-in guidance (works with no connection).
pub fn coach_reply(text: &str) -> &'static str {
    let t = text.to_ascii_lowercase();
    let has = |w: &[&str]| w.iter().any(|k| t.contains(k));
    if has(&["start", "stuck", "procrastinat", "motivat"]) {
        "Starting is the hardest part, so let's make it tiny. What is the very first physical step, something you could do in two minutes? Do just that, then decide if you want to keep going."
    } else if has(&["overwhelm", "too much", "stress", "anxious", "panic"]) {
        "That sounds like a lot at once. Try writing everything down, all of it, without sorting. Then circle only one thing that would make tomorrow easier. The rest can wait on the page."
    } else if has(&["plan", "tomorrow", "schedule", "week"]) {
        "Let's keep it light. Pick three things for tomorrow: one that must happen, one that would feel good, and one small kindness for yourself. I can add them to your Plan if you tell me what they are."
    } else if has(&["tired", "sleep", "exhaust", "energy"]) {
        "Low energy is information, not failure. What is one thing you can drop or shrink today? A short walk, water, and an earlier night often do more than pushing through."
    } else if has(&["focus", "distract", "attention"]) {
        "Choose one thing and set a 25 minute window for only that. Put your phone in another room. When your mind wanders, note it and come back. That counts as practice."
    } else if has(&["thank", "good", "great", "happy"]) {
        "I'm glad. Want to log this as a moment so you can look back on it later?"
    } else {
        "Thank you for telling me. What would feel like a small step forward right now? We can work it out together, one piece at a time."
    }
}

fn column(view: Rect, max: i32) -> (i32, i32) {
    let w = (view.w - 120).min(max);
    (view.x + (view.w - w) / 2, w)
}

/// Draw `page` into `view` scrolled by `scroll`. Returns the content height.
pub fn draw(ui: &mut Ui<Act>, sh: &Shell, page: Page, view: Rect, scroll: i32) -> i32 {
    let top = view.y + 26 - scroll;
    let bottom = match page {
        Page::Today => today(ui, sh, view, top),
        Page::Community => community(ui, sh, view, top),
        Page::Coach => coach(ui, sh, view, top),
        Page::Plan => plan(ui, sh, view, top),
        Page::Insights => insights(ui, sh, view, top),
        Page::Habits => habits(ui, sh, view, top),
        Page::Settings => settings(ui, sh, view, top),
        p => catalog(ui, p, view, top),
    };
    bottom - top + 26 + 60
}

fn page_header(ui: &mut Ui<Act>, x: i32, y: i32, eyebrow: &str, title: &str) -> i32 {
    let th = *ui.th;
    font::SANS_17.draw(ui.cv, x, y + 20, eyebrow, th.ink2);
    font::SERIF_48.draw(ui.cv, x, y + 84, title, th.ink);
    y + 110
}

// ---------------------------------------------------------------- Today

/// Warm desert dunes at golden hour, drawn procedurally (integer math)
/// for the lesson card.
fn dunes(ui: &mut Ui<Act>, r: Rect) {
    use crate::canvas::isin;
    let cv = &mut *ui.cv;
    let old = cv.push_clip(r);
    cv.vgradient(Rect::new(r.x, r.y, r.w, r.h * 6 / 10), 0xd9b58e, 0xf0d2a6);
    cv.fill(Rect::new(r.x, r.y + r.h * 6 / 10, r.w, r.h), 0xf0d2a6);
    cv.glow(r.x + r.w * 68 / 100, r.y + r.h * 42 / 100, r.w / 4, r.h / 2, 0xfff4df, 170);
    // Far to near: base height (% of card), colour, wavelength (px), amplitude, phase.
    let layers: [(i32, u32, i32, i32, i32); 4] = [
        (50, 0xb89a86, 520, 16, 40),
        (60, 0xcf9e6e, 430, 26, 170),
        (72, 0xc98a50, 610, 40, 300),
        (86, 0xa9693a, 760, 52, 90),
    ];
    for &(base, col, wave, amp, phase) in layers.iter() {
        let by = r.y + r.h * base / 100;
        for x in 0..r.w {
            // Two octaves; an asymmetric crest (wind-shaped) via a squared term.
            let a = (x + phase) * 256 / wave;
            let s1 = isin(a);
            let s2 = isin(a * 2 + 64);
            let crest = (s1 + 256) * (s1 + 256) / 512 - 128; // -128..128, sharper top
            let ridge = by - (crest * amp + s2 * amp / 4) / 256;
            let slope = isin(a + 64); // derivative sign: lit or shaded face
            let top = ridge.max(r.y);
            for y in top..r.bottom() {
                let lit = if slope > 0 { (slope as u32) / 4 } else { 0 };
                let shade = if slope < 0 { ((-slope) as u32) / 5 } else { 0 };
                let depth = ((y - top) * 3 / 2).min(40) as u32;
                let c = mix(mix(mix(col, 0xffe7c2, lit), 0x6b4128, shade), 0x7a4a2a, depth);
                cv.blend(r.x + x, y, c, 255);
            }
        }
    }
    cv.set_clip(old);
    // Round the card's corners against the page background.
    let bg = ui.th.bg;
    let rad = 22;
    for py in r.y..r.bottom() {
        if py >= r.y + rad && py < r.bottom() - rad {
            continue;
        }
        for px in r.x..r.right() {
            if px >= r.x + rad && px < r.right() - rad {
                continue;
            }
            let cov = crate::canvas::Canvas::rr_cov(&r, rad, px, py);
            ui.cv.blend(px, py, bg, 255 - cov);
        }
    }
}

fn today(ui: &mut Ui<Act>, sh: &Shell, view: Rect, top: i32) -> i32 {
    let th = *ui.th;
    let st = sh.st.borrow();
    let (x, w) = column(view, 1120);
    let mut y = top;
    font::SANS_17_SEMI.draw(ui.cv, x, y + 20, &st.now().date(), th.ink2);
    y += 44;
    // Reader rank.
    ui.cv.circle(x + 32, y + 32, 32, th.t_green);
    icons::draw(ui.cv, "habits", 24, x + 20, y + 20, 0xffffff);
    font::SANS_20_SEMI.draw(ui.cv, x + 82, y + 26, "Fledgling", th.ink);
    let sub = format!("{} active days · 0 of 90 lessons", st.active_days);
    font::SANS_15.draw(ui.cv, x + 82, y + 52, &sub, th.ink2);
    let coins = format!("{} coins", st.coins);
    let cw = font::SANS_17.width(&coins);
    ui.cv.ring(x + w - cw - 24, y + 26, 11, 2, th.gold);
    ui.cv.ring(x + w - cw - 24, y + 26, 5, 2, th.gold);
    font::SANS_17.draw(ui.cv, x + w - cw, y + 32, &coins, th.ink);
    y += 86;
    let greet = match &st.glimmer_id {
        Some(n) => format!("{}, {}", st.now().greeting(), n),
        None => String::from(st.now().greeting()),
    };
    font::SERIF_48.draw(ui.cv, x, y + 44, &greet, th.ink);
    y += 72;
    let r = ui.pill(x, y, Some("energy"), "How’s your energy?", Style::Standard, Act::Energy);
    let r2 = ui.pill(r.right() + 14, y, Some("plus"), "Log a moment", Style::Prominent, Act::LogMoment);
    let logged = st.moments.len() + 3;
    font::SANS_17.draw(ui.cv, r2.right() + 18, y + 30, &format!("{} logged today", logged), th.ink2);
    if let Some(e) = st.energy_today {
        let label = ["", "Running on empty", "Low", "Steady", "Good", "Full of energy"][e as usize];
        font::SANS_17.draw(ui.cv, r2.right() + 160, y + 30, &format!("· Energy: {}", label), th.ink2);
    }
    y += PILL_H + 28;
    font::SERIF_28_ITALIC.draw(ui.cv, x, y + 26, "“Always work to try to make things smaller and simpler.”", th.ink);
    font::SANS_17.draw(ui.cv, x, y + 62, "Steve Wozniak", th.ink2);
    y += 92;

    // Two columns.
    let rw = 380;
    let lw = w - rw - 36;
    let rx = x + lw + 36;
    let mut ly = y;
    let art = Rect::new(x, ly, lw, 250);
    dunes(ui, art);
    ly += 250 + 30;
    font::SANS_15_SEMI.draw(ui.cv, x, ly, "Today’s lesson · 6 min", th.ink2);
    font::SERIF_36_SEMI.draw(ui.cv, x, ly + 52, "Your one-line philosophy", th.ink);
    font::SANS_20.draw(ui.cv, x, ly + 92, "A sentence you can remember can steer a day.", th.ink2);
    ui.pill(x, ly + 116, None, "Read today’s lesson", Style::Prominent, Act::Nav(Page::Lessons));
    ly += 116 + PILL_H + 30;
    // Seasonal note.
    let sr = Rect::new(x, ly, lw, 214);
    ui.card(sr, true);
    icons::draw(ui.cv, "seasonal", 18, x + 24, ly + 22, th.t_brown);
    font::SANS_15_SEMI.draw(ui.cv, x + 52, ly + 37, "Holiday season", th.t_brown);
    ui.check_circle(x + 24, ly + 62, false, Act::Nav(Page::Seasonal));
    font::SANS_20_SEMI.draw(ui.cv, x + 74, ly + 86, "Reach out in a way that feels manageable", th.ink);
    font::SANS_17.draw_wrapped(ui.cv, x + 74, ly + 128, lw - 110, 26, "If you want company, send someone a short text or ask if they have ten minutes to talk.", th.ink2);
    let link = Rect::new(x + 60, ly + 158, 230, 40);
    ui.pill_in(link, None, "See seasonal guide", Style::Quiet, Act::Nav(Page::Seasonal));
    ly += 214;

    // Today's plan.
    let n = st.tasks.len().min(6) as i32;
    let ph = 150 + n * 66 + PILL_H + 30;
    let pr = Rect::new(rx, y, rw, ph);
    ui.card(pr, false);
    font::SANS_15_SEMI.draw(ui.cv, rx + 26, y + 40, "Today’s plan", th.ink2);
    let done = st.completed();
    font::SANS_20_SEMI.draw(ui.cv, rx + 26, y + 82, &format!("{} of {} complete", done, st.tasks.len()), th.ink);
    ui.progress(Rect::new(rx + 26, y + 104, rw - 52, 10), done as i32, st.tasks.len() as i32);
    let mut ty = y + 136;
    for (i, t) in st.tasks.iter().take(6).enumerate() {
        ui.check_circle(rx + 26, ty, t.done, Act::ToggleTask(i));
        let s = font::SANS_20.ellipsize(&t.title, rw - 110);
        font::SANS_20.draw(ui.cv, rx + 76, ty + 24, &s, if t.done { th.ink2 } else { th.ink });
        ty += 66;
    }
    ui.pill(rx + 26, ty + 6, None, "Plan my day", Style::Standard, Act::Nav(Page::Plan));
    ly.max(y + ph)
}

// ---------------------------------------------------------------- Community

const TABS: [&str; 5] = ["For you", "Following", "Latest", "Library", "News"];

fn community(ui: &mut Ui<Act>, sh: &Shell, view: Rect, top: i32) -> i32 {
    let th = *ui.th;
    let st = sh.st.borrow();
    let (x, w) = column(view, 1120);
    let mut y = page_header(ui, x, top, "Glimmer: life, shared.", "Community");
    icons::draw(ui.cv, "up", 18, x, y + 6, th.t_blue);
    font::SANS_20.draw(ui.cv, x + 30, y + 22, "One upvote to the top. One downvote to the bottom.", th.ink);
    y += 52;
    let mut cx = x;
    for (i, t) in TABS.iter().enumerate() {
        let style = if sh.tab == i as u8 { Style::Selected } else { Style::Soft };
        cx = ui.pill(cx, y, None, t, style, Act::Tab(i as u8)).right() + 12;
    }
    y += PILL_H + 18;
    font::SANS_15.draw(ui.cv, x, y + 4, "Offline: showing posts saved on this device.", th.ink3);
    y += 26;
    let q = sh.search.to_ascii_lowercase();
    let mut order: alloc::vec::Vec<usize> = (0..st.posts.len()).filter(|&i| st.posts[i].feed & (1 << sh.tab) != 0).collect();
    if !q.is_empty() {
        order.retain(|&i| {
            let p = &st.posts[i];
            p.title.to_ascii_lowercase().contains(&q) || p.body.to_ascii_lowercase().contains(&q) || p.topic.to_ascii_lowercase().contains(&q)
        });
        font::SANS_17.draw(ui.cv, x, y + 10, &format!("{} result(s) for “{}”", order.len(), sh.search), th.ink2);
        y += 36;
    }
    // "One upvote to the top": sort by score in For you, Library and News.
    if sh.tab != 2 {
        order.sort_by_key(|&i| -(st.posts[i].up - st.posts[i].down));
    }
    for &i in &order {
        let p = &st.posts[i];
        let body_w = w - 52;
        let body_h = font::SERIF_21.wrapped_height(&p.body, body_w, 32);
        let title_h = font::SERIF_26_SEMI.wrapped_height(p.title, body_w, 36);
        let h = 96 + title_h + 14 + body_h + if p.source.is_some() { 66 } else { 10 } + 80;
        let r = Rect::new(x, y, w, h);
        if r.bottom() > view.y - 20 && r.y < view.bottom() + 20 {
            ui.card(r, true);
            let tint = [th.t_blue, th.t_brown, th.t_red, th.t_purple, th.t_green][p.tint as usize % 5];
            ui.avatar(x + 24, y + 24, 54, p.avatar, tint);
            let nw = font::SANS_17_SEMI.draw(ui.cv, x + 92, y + 46, p.name, th.ink);
            if p.verified {
                icons::draw(ui.cv, "verified", 18, x + 98 + nw, y + 31, th.t_blue);
            }
            font::SANS_15.draw(ui.cv, x + 92, y + 70, &format!("{} · {} · {}", p.handle, p.ago, p.topic), th.ink2);
            icons::draw(ui.cv, "more", 24, x + w - 50, y + 36, th.ink2);
            if let Some(m) = p.mood {
                let mw = font::SANS_15_SEMI.width(m) + 28;
                let mr = Rect::new(x + w - 66 - mw, y + 32, mw, 32);
                ui.cv.rrect(mr, 16, th.good_bg);
                font::SANS_15_SEMI.draw(ui.cv, mr.x + 14, mr.y + 22, m, th.good);
            }
            let mut yy = y + 96;
            font::SERIF_26_SEMI.draw_wrapped(ui.cv, x + 26, yy + 26, body_w, 36, p.title, th.ink);
            yy += title_h + 14;
            font::SERIF_21.draw_wrapped(ui.cv, x + 26, yy + 22, body_w, 32, &p.body, th.ink);
            yy += body_h + 12;
            if let Some(s) = p.source {
                ui.pill(x + 26, yy, Some("link"), s, Style::Standard, Act::Nothing);
                yy += 66;
            }
            let up = format!("{}", p.up);
            let down = format!("{}", p.down);
            let ur = ui.pill(x + 26, yy, Some("up"), &up, if p.vote == 1 { Style::Selected } else { Style::Soft }, Act::Vote(i, 1));
            let dr = ui.pill(ur.right() + 10, yy, Some("down"), &down, if p.vote == -1 { Style::Selected } else { Style::Soft }, Act::Vote(i, -1));
            icons::draw(ui.cv, "comment", 24, dr.right() + 24, yy + 11, th.ink2);
            font::SANS_17.draw(ui.cv, dr.right() + 58, yy + 30, &format!("{}", p.comments), th.ink2);
            icons::draw(ui.cv, "idea", 24, x + w - 60, yy + 11, th.gold);
        }
        y += h + 24;
    }
    if order.is_empty() {
        font::SANS_20.draw(ui.cv, x, y + 30, "Nothing here yet.", th.ink2);
        y += 60;
    }
    y
}

// ---------------------------------------------------------------- Coach

fn coach(ui: &mut Ui<Act>, sh: &Shell, view: Rect, top: i32) -> i32 {
    let th = *ui.th;
    let st = sh.st.borrow();
    let (x, w) = column(view, 900);
    let mut y = page_header(ui, x, top, "Think it through, one step at a time.", "Coach");
    font::SANS_15.draw(ui.cv, x, y + 2, "No connection needed: replies come from Glimmer’s built-in guidance on this device.", th.ink3);
    y += 30;
    let f = &font::SERIF_21;
    for m in &st.chat {
        let maxw = w * 7 / 10;
        let lines = f.wrap(&m.text, maxw - 44);
        let tw = lines.iter().map(|l| f.width(l)).max().unwrap_or(0);
        let bw = tw + 44;
        let bh = lines.len() as i32 * 32 + 30;
        let bx = if m.mine { x + w - bw } else { x + 56 };
        if !m.mine {
            ui.avatar(x, y, 44, '*', th.t_blue);
        }
        let (bg, fg) = if m.mine { (th.accent, th.on_accent) } else { (th.card, th.ink) };
        let r = Rect::new(bx, y, bw, bh);
        ui.cv.rrect(r, 22, bg);
        if !m.mine {
            ui.cv.rrect_stroke(r, 22, 1, th.line);
        }
        for (i, l) in lines.iter().enumerate() {
            f.draw(ui.cv, bx + 22, y + 38 + i as i32 * 32, l, fg);
        }
        y += bh + 18;
    }
    if st.chat.len() <= 1 {
        let mut cx = x + 56;
        for (i, s) in SUGGESTIONS.iter().enumerate() {
            cx = ui.pill(cx, y, None, s, Style::Soft, Act::Suggest(i as u8)).right() + 10;
        }
        y += PILL_H + 20;
    }
    y += 10;
    let fr = Rect::new(x, y, w - 72, 54);
    ui.text_field(fr, &sh.coach_in, "Message Coach", None, sh.field == Field::Coach, sh.caret_on, Act::Focus(Field::Coach));
    ui.icon_button(fr.right() + 12, y + 4, "send", Style::Prominent, Act::CoachSend);
    y + 54
}

// ---------------------------------------------------------------- Plan

fn plan(ui: &mut Ui<Act>, sh: &Shell, view: Rect, top: i32) -> i32 {
    let th = *ui.th;
    let st = sh.st.borrow();
    let (x, w) = column(view, 820);
    let mut y = page_header(ui, x, top, "Checklist and recurring tasks", "Plan");
    let done = st.completed();
    font::SANS_20_SEMI.draw(ui.cv, x, y + 10, &format!("{} of {} complete", done, st.tasks.len()), th.ink);
    ui.progress(Rect::new(x, y + 30, w, 10), done as i32, st.tasks.len() as i32);
    y += 70;
    let r = Rect::new(x, y, w, st.tasks.len() as i32 * 70 + 24);
    ui.card(r, false);
    let mut ty = y + 18;
    for (i, t) in st.tasks.iter().enumerate() {
        ui.check_circle(x + 24, ty, t.done, Act::ToggleTask(i));
        font::SANS_20.draw(ui.cv, x + 76, ty + 24, &t.title, if t.done { th.ink2 } else { th.ink });
        if t.done {
            let tw = font::SANS_20.width(&t.title);
            ui.cv.hline(x + 76, ty + 17, tw, th.ink2);
        }
        if i + 1 < st.tasks.len() {
            ui.cv.hline(x + 76, ty + 52, w - 100, th.line);
        }
        ty += 70;
    }
    y = r.bottom() + 24;
    let fr = Rect::new(x, y, w - 150, 54);
    ui.text_field(fr, &sh.plan_in, "Add a task", Some("plus"), sh.field == Field::Plan, sh.caret_on, Act::Focus(Field::Plan));
    ui.pill(fr.right() + 12, y + 4, None, "Add", Style::Prominent, Act::PlanAdd);
    y + 60
}

// ---------------------------------------------------------------- Insights

fn insights(ui: &mut Ui<Act>, sh: &Shell, view: Rect, top: i32) -> i32 {
    let th = *ui.th;
    let st = sh.st.borrow();
    let (x, w) = column(view, 1000);
    let mut y = page_header(ui, x, top, "Patterns from your check-ins", "Insights");
    let r = Rect::new(x, y, w, 380);
    ui.card(r, false);
    font::SANS_15_SEMI.draw(ui.cv, x + 28, y + 40, "Energy, last 7 days", th.ink2);
    let mut vals: alloc::vec::Vec<u8> = st.energy.clone();
    vals.push(st.energy_today.unwrap_or(0));
    let n = vals.len() as i32;
    let cw = (w - 120) / n;
    let base = y + 320;
    const DAYS: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];
    for (i, &v) in vals.iter().enumerate() {
        let bx = x + 60 + i as i32 * cw + cw / 4;
        let bh = v as i32 * 44;
        let last = i as i32 == n - 1;
        ui.cv.rrect(Rect::new(bx, base - 220, cw / 2, 220), 10, th.inset);
        if v > 0 {
            ui.cv.rrect(Rect::new(bx, base - bh, cw / 2, bh), 10, if last { th.t_green } else { mix(th.t_green, th.card, 90) });
        }
        let d = DAYS[(st.now().weekday as usize + 7 - (n as usize - 1 - i)) % 7];
        font::SANS_15_SEMI.draw_centered(ui.cv, bx, cw / 2, base + 34, if last { "Today" } else { d }, if last { th.ink } else { th.ink2 });
    }
    y += 404;
    let avg = st.energy.iter().map(|&v| v as u32).sum::<u32>() * 10 / st.energy.len().max(1) as u32;
    let r2 = Rect::new(x, y, w, 130);
    ui.card(r2, false);
    font::SANS_15_SEMI.draw(ui.cv, x + 28, y + 40, "What stands out", th.ink2);
    let note = format!("Your energy averaged {}.{} out of 5 this week. Days with a walk logged ran higher.", avg / 10, avg % 10);
    font::SANS_20.draw_wrapped(ui.cv, x + 28, y + 80, w - 56, 30, &note, th.ink);
    y + 130
}

// ---------------------------------------------------------------- Habits

fn habits(ui: &mut Ui<Act>, sh: &Shell, view: Rect, top: i32) -> i32 {
    let th = *ui.th;
    let st = sh.st.borrow();
    let (x, w) = column(view, 1000);
    let mut y = page_header(ui, x, top, "Daily habits and mood", "Habits");
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let gx = x + w - 7 * 64 - 20;
    for (d, name) in DAYS.iter().enumerate() {
        font::SANS_15_SEMI.draw_centered(ui.cv, gx + d as i32 * 64, 64, y + 14, name, th.ink2);
    }
    y += 30;
    for (i, (name, days)) in st.habits.iter().enumerate() {
        let r = Rect::new(x, y, w, 76);
        ui.card(r, false);
        font::SANS_20.draw(ui.cv, x + 26, y + 46, name, th.ink);
        for d in 0..7 {
            ui.check_circle(gx + d as i32 * 64 + 15, y + 21, days[d], Act::Habit(i, d));
        }
        y += 90;
    }
    y
}

// ---------------------------------------------------------------- Settings

fn settings(ui: &mut Ui<Act>, sh: &Shell, view: Rect, top: i32) -> i32 {
    let th = *ui.th;
    let st = sh.st.borrow();
    let (x, w) = column(view, 860);
    let mut y = page_header(ui, x, top, "Your device, your look, your time", "Settings");

    // Appearance.
    ui.eyebrow(x, y + 16, "Appearance");
    y += 32;
    let r = Rect::new(x, y, w, 100);
    ui.card(r, false);
    font::SANS_20.draw(ui.cv, x + 26, y + 58, "Look", th.ink);
    let gl = ui.pill(x + w - 330, y + 27, Some("moon"), "Glimmer", if th.look == Look::Glimmer { Style::Selected } else { Style::Soft }, Act::SetLook(Look::Glimmer));
    ui.pill(gl.right() + 10, y + 27, Some("sun"), "Light", if th.look == Look::Light { Style::Selected } else { Style::Soft }, Act::SetLook(Look::Light));
    y += 130;

    // Time zone.
    ui.eyebrow(x, y + 16, "Date and time");
    y += 32;
    let r = Rect::new(x, y, w, 150);
    ui.card(r, false);
    let now = st.now();
    font::SANS_20.draw(ui.cv, x + 26, y + 46, "Time zone", th.ink);
    let cur = format!("{} · {} {}", st.zone.id(), now.time(), now.ampm());
    let cw = font::SANS_17.width(&cur);
    font::SANS_17.draw(ui.cv, x + w - 26 - cw, y + 46, &cur, th.ink2);
    let mut zx = x + 26;
    for z in super::state::ZONES {
        let style = if st.zone == z { Style::Selected } else { Style::Soft };
        zx = ui.pill(zx, y + 78, None, z.label(), style, Act::SetZone(z)).right() + 10;
    }
    y += 180;

    // Identity: no passwords anywhere.
    ui.eyebrow(x, y + 16, "Sync (optional)");
    y += 32;
    let r = Rect::new(x, y, w, 300);
    ui.card(r, false);
    icons::draw(ui.cv, "key", 24, x + 26, y + 30, th.t_gold);
    font::SANS_20_SEMI.draw(ui.cv, x + 66, y + 50, "This device is its own key", th.ink);
    if st.machine.device_key.is_empty() {
        font::SANS_17.draw_wrapped(ui.cv, x + 66, y + 82, w - 100, 26, "Glimmer makes this device’s key pair when it is installed. The private half never leaves the machine.", th.ink2);
        font::SANS_15_SEMI.draw(ui.cv, x + 66, y + 140, "Device key  made at install", th.ink2);
    } else {
        font::SANS_17.draw_wrapped(ui.cv, x + 66, y + 82, w - 100, 26, "It made a key pair the first time it started. The private half never leaves this machine.", th.ink2);
        let fp = format!("Device key  {}", st.machine.device_key);
        font::SANS_15_SEMI.draw(ui.cv, x + 66, y + 140, &fp, th.ink2);
    }
    ui.divider(x + 26, y + 166, w - 52);
    icons::draw(ui.cv, "fingerprint", 24, x + 26, y + 190, th.t_blue);
    match &st.glimmer_id {
        Some(n) => {
            font::SANS_20_SEMI.draw(ui.cv, x + 66, y + 210, &format!("Glimmer ID: {}", n), th.ink);
            font::SANS_17.draw(ui.cv, x + 66, y + 240, "Syncing, approved with a passkey", th.ink2);
            ui.pill(x + w - 200, y + 196, None, "Stop syncing", Style::Standard, Act::SignOut);
        }
        None => {
            font::SANS_20_SEMI.draw(ui.cv, x + 66, y + 210, "Glimmer ID", th.ink);
            font::SANS_17.draw(ui.cv, x + 66, y + 240, "Optional. Add a passkey to sync with your phone and post.", th.ink2);
            ui.pill(x + w - 290, y + 196, Some("fingerprint"), "Sync with a passkey", Style::Prominent, Act::GlimmerId);
        }
    }
    y += 300 + 18;
    font::SANS_15.draw_wrapped(ui.cv, x, y + 16, w, 24, "No login and no passwords. Glimmer opens straight away; syncing, if you want it, is approved on your phone with your face or fingerprint.", th.ink3);
    y += 76;

    ui.eyebrow(x, y + 16, "This machine");
    y += 32;
    let r = Rect::new(x, y, w, 100);
    ui.card(r, false);
    icons::draw(ui.cv, "laptop", 24, x + 26, y + 38, th.t_purple);
    font::SANS_20.draw(ui.cv, x + 66, y + 58, &st.machine.kernel, th.ink);
    ui.pill(x + w - 280, y + 27, None, "About this machine", Style::Standard, Act::AboutMachine);
    let bw = Ui::<Act>::pill_width(&font::SANS_17_SEMI, None, "Boot log");
    ui.pill(x + w - 280 - 12 - bw, y + 27, None, "Boot log", Style::Soft, Act::BootLog);
    y + 100
}

// ---------------------------------------------------------------- The rest

fn catalog(ui: &mut Ui<Act>, page: Page, view: Rect, top: i32) -> i32 {
    let th = *ui.th;
    let (x, w) = column(view, 1000);
    let (sub, items): (&str, &[(&str, &str)]) = match page {
        Page::Lessons => ("Your 90-day reading plan", &[
            ("Your one-line philosophy", "A sentence you can remember can steer a day. 6 min"),
            ("Make it smaller", "When a task feels heavy, shrink the first step until it is easy. 5 min"),
            ("The two-minute start", "Begin for two minutes. Momentum does the rest. 4 min"),
            ("Rest is part of the work", "Breaks are how attention comes back. 7 min"),
            ("Notice, name, return", "A simple loop for a wandering mind. 5 min"),
        ]),
        Page::Toolkit => ("Break things down, size them, focus", &[
            ("One thing", "Pick a single task and give it your full attention for a set time."),
            ("Break it down", "Turn a big task into small, concrete steps."),
            ("Time check", "Guess how long something takes, then see how close you were."),
            ("Unload", "Empty your head onto the page, then choose what matters."),
            ("Read the room", "Notice how a conversation feels before you answer."),
            ("Reword", "Say the hard thing kindly and clearly."),
        ]),
        Page::Weekly => ("Look back on your week", &[
            ("What went well", "Three moments worth keeping from this week."),
            ("What was hard", "Name it without judgment. What would help next time?"),
            ("Next week", "One thing to keep, one to try, one to drop."),
        ]),
        Page::Challenges => ("Short guided challenges", &[
            ("Seven days of morning light", "Ten minutes outside before noon, every day for a week."),
            ("Phone-free dinners", "Five dinners this week with the phone in another room."),
            ("Daily tidy", "Ten minutes of tidying each evening for two weeks."),
        ]),
        Page::Cleaning => ("Tidy up and keep things working", &[
            ("Daily reset", "Dishes, counters, and one surface cleared. 15 minutes."),
            ("Weekly", "Sheets, floors, bathroom, and the fridge."),
            ("Seasonal", "Smoke alarms, filters, gutters, and the dryer vent."),
        ]),
        Page::Seasonal => ("Timely tips and checklists", &[
            ("Reach out in a way that feels manageable", "A short text or ten minutes of talk counts."),
            ("Keep one tradition small", "Choose the part you love and let the rest go."),
            ("Protect your sleep", "Late nights add up. Pick a steady bedtime."),
        ]),
        _ => ("", &[]),
    };
    let mut y = page_header(ui, x, top, sub, page.title());
    for (t, d) in items {
        let h = 110;
        let r = Rect::new(x, y, w, h);
        ui.card(r, false);
        if ui.hovered(r) {
            ui.cv.rrect_stroke(r, 22, 2, mix(th.line, th.ink, 80));
        }
        icons::draw(ui.cv, page.icon(), 24, x + 26, y + 26, page.tint(&th));
        font::SANS_20_SEMI.draw(ui.cv, x + 68, y + 46, t, th.ink);
        font::SANS_17.draw(ui.cv, x + 68, y + 80, &font::SANS_17.ellipsize(d, w - 140), th.ink2);
        icons::draw(ui.cv, "chevron", 24, x + w - 50, y + 43, th.ink3);
        y += h + 16;
    }
    y
}
