//! Boot log view: the newest lines of the machine's own log, big enough to
//! read (or photograph) off the screen when the log can't be saved anywhere.
//! Opens with F2 or Settings > Boot log, and opens by itself when a driver
//! reports that NVIDIA bring-up failed.

use crate::canvas::Rect;
use crate::font;
use crate::ui::{Style, Ui};
use alloc::string::String;
use alloc::vec::Vec;

use super::Act;

/// Where the log comes from (the kernel fills this in; host builds can leave
/// it out, and the view then says there is no log).
#[derive(Clone, Copy)]
pub struct LogSource {
    /// Call the given function once with the newest part of the log text,
    /// lines of the form "[ms] text\n".
    pub read: fn(&mut dyn FnMut(&[u8])),
    /// The drivers' status lines.
    pub status: fn() -> Vec<String>,
}

/// Keep at most this many lines in memory for scrolling back.
const KEEP: usize = 3000;
const LINE_H: i32 = 22;
const PAD: i32 = 18;

/// A log line from the NVIDIA driver ("nvidia: ..." or the resource manager's "NVRM: ...").
pub fn is_nvidia(line: &str) -> bool {
    let text = match line.find("] ") {
        Some(i) if line.starts_with('[') => &line[i + 2..],
        _ => line,
    };
    text.starts_with("nvidia:") || text.starts_with("NVRM:")
}

/// A driver status line saying NVIDIA bring-up failed.
pub fn nvidia_failed(status: &[String]) -> bool {
    status.iter().any(|s| {
        let l = s.to_ascii_lowercase();
        l.starts_with("nvidia") && (l.contains("fail") || l.contains("error") || l.contains("timed out"))
    })
}

pub struct LogView {
    pub nvidia_only: bool,
    lines: Vec<String>,
    status: Vec<String>,
    /// Rows scrolled back from the newest; 0 follows new lines.
    pub back: i32,
    max_back: i32,
    since: u32,
    has_source: bool,
}

impl LogView {
    pub fn new(nvidia_only: bool, src: Option<LogSource>) -> LogView {
        let mut v = LogView { nvidia_only, lines: Vec::new(), status: Vec::new(), back: 0, max_back: 0, since: 0, has_source: src.is_some() };
        v.refresh(src);
        v
    }

    /// Re-read the log. Returns true when what is shown changed.
    pub fn refresh(&mut self, src: Option<LogSource>) -> bool {
        let Some(src) = src else { return false };
        let only = self.nvidia_only;
        let mut lines: Vec<String> = Vec::new();
        (src.read)(&mut |bytes: &[u8]| {
            // The text may start mid-line when it is only the newest part.
            let start = if bytes.first() == Some(&b'[') { 0 } else { bytes.iter().position(|&b| b == b'\n').map_or(bytes.len(), |i| i + 1) };
            for raw in bytes[start..].split(|&b| b == b'\n') {
                if raw.is_empty() {
                    continue;
                }
                let line: String = raw.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else if b == b'\t' { ' ' } else { '?' }).collect();
                if !only || is_nvidia(&line) {
                    lines.push(line);
                }
            }
        });
        if lines.len() > KEEP {
            lines.drain(..lines.len() - KEEP);
        }
        let status: Vec<String> = (src.status)().into_iter().filter(|s| s.to_ascii_lowercase().starts_with("nvidia")).collect();
        let changed = lines.len() != self.lines.len() || lines.last() != self.lines.last() || status != self.status;
        if changed {
            // Keep the same lines on screen while scrolled back.
            if self.back > 0 && lines.len() > self.lines.len() {
                self.back += (lines.len() - self.lines.len()) as i32;
            }
            self.lines = lines;
            self.status = status;
        }
        changed
    }

    /// Advance time; re-reads the log twice a second.
    pub fn tick(&mut self, ms: u32, src: Option<LogSource>) -> bool {
        self.since += ms;
        if self.since < 500 {
            return false;
        }
        self.since = 0;
        self.refresh(src)
    }

    pub fn set_filter(&mut self, on: bool, src: Option<LogSource>) {
        self.nvidia_only = on;
        self.back = 0;
        self.lines.clear();
        self.refresh(src);
    }

    pub fn scroll(&mut self, rows: i32) {
        self.back = (self.back + rows).clamp(0, self.max_back);
    }

    /// Draw over the whole screen.
    pub fn draw(&mut self, ui: &mut Ui<Act>, r: Rect) {
        let th = ui.th;
        ui.cv.fill(r, th.bg);
        let x = r.x + 40;
        let w = r.w - 80;
        font::SERIF_26_SEMI.draw(ui.cv, x, r.y + 52, "Boot log", th.ink);
        let hint = "F2 or Esc closes   N shows only NVIDIA lines   Up, Down, Page Up, Page Down scroll   End jumps to newest";
        font::SANS_15.draw(ui.cv, x, r.y + 78, &font::SANS_15.ellipsize(hint, w - 380), th.ink2);
        let close_w = Ui::<Act>::pill_width(&font::SANS_17_SEMI, Some("close"), "Close");
        let cx = x + w - close_w;
        ui.pill(cx, r.y + 28, Some("close"), "Close", Style::Standard, Act::BootLog);
        let label = "NVIDIA only";
        let fw = Ui::<Act>::pill_width(&font::SANS_17_SEMI, None, label);
        ui.pill(cx - 38 - fw, r.y + 28, None, label, if self.nvidia_only { Style::Selected } else { Style::Soft }, Act::LogFilter);

        let mut y = r.y + 104;
        for s in self.status.iter().take(4) {
            let failed = nvidia_failed(core::slice::from_ref(s));
            let c = if failed { th.t_red } else { th.ink };
            font::SANS_17_SEMI.draw(ui.cv, x, y + 18, &font::SANS_17_SEMI.ellipsize(s, w), c);
            y += 26;
        }

        // The log, wrapped to the width, newest at the bottom.
        let box_r = Rect::new(x, y + 6, w, r.y + r.h - 24 - (y + 6));
        ui.cv.rrect(box_r, 16, th.inset);
        let f = &font::MONO_16;
        let adv = f.width("M").max(1);
        let cols = ((box_r.w - 2 * PAD) / adv).max(20) as usize;
        let rows = ((box_r.h - 2 * PAD) / LINE_H).max(1);
        if !self.has_source {
            font::SANS_17.draw(ui.cv, box_r.x + PAD, box_r.y + PAD + 18, "No boot log on this computer.", th.ink2);
            return;
        }
        if self.lines.is_empty() {
            let s = if self.nvidia_only { "No NVIDIA lines yet." } else { "The log is empty." };
            font::SANS_17.draw(ui.cv, box_r.x + PAD, box_r.y + PAD + 18, s, th.ink2);
            return;
        }
        // Visual rows from the newest backwards, only as many as needed.
        let want = (rows + self.back) as usize;
        let mut vis: Vec<(&str, bool, bool)> = Vec::with_capacity(want + 8); // (text, continuation, nvidia)
        let mut total_rows = 0usize;
        for line in self.lines.iter().rev() {
            let nv = is_nvidia(line);
            let n = line.len().div_ceil(cols).max(1);
            total_rows += n;
            if vis.len() < want {
                for k in (0..n).rev() {
                    let a = k * cols;
                    let b = ((k + 1) * cols).min(line.len());
                    vis.push((&line[a..b], k > 0, nv));
                }
            }
        }
        self.max_back = (total_rows as i32 - rows).max(0);
        self.back = self.back.min(self.max_back);
        let skip = self.back as usize;
        let shown: Vec<_> = vis.iter().skip(skip).take(rows as usize).collect();
        let mut ly = box_r.y + PAD + LINE_H * (rows - shown.len() as i32);
        let old = ui.cv.push_clip(box_r);
        for &&(text, cont, nv) in shown.iter().rev() {
            let c = if nv && !self.nvidia_only { th.t_green } else { th.ink };
            let tx = box_r.x + PAD + if cont { adv * 2 } else { 0 };
            f.draw(ui.cv, tx, ly + 16, text, c);
            ly += LINE_H;
        }
        if self.back > 0 {
            let s = alloc::format!("{} rows back from the newest", self.back);
            let sw = font::SANS_15_SEMI.width(&s) + 28;
            let p = Rect::new(box_r.x + box_r.w - sw - 14, box_r.y + 12, sw, 30);
            ui.cv.rrect(p, 15, th.pill);
            font::SANS_15_SEMI.draw(ui.cv, p.x + 14, p.y + 20, &s, th.ink);
        }
        ui.cv.set_clip(old);
    }
}
