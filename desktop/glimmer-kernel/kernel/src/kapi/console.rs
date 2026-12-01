//! Keeps the last log lines in memory so the interface can show the boot log.

use core::fmt::{self, Write};

pub const LINES: usize = 64;
pub const COLS: usize = 120;

static mut BUF: [[u8; COLS]; LINES] = [[0; COLS]; LINES];
static mut LEN: [usize; LINES] = [0; LINES];
static mut COUNT: usize = 0;

struct Line<'a> {
    buf: &'a mut [u8; COLS],
    n: usize,
}
impl Write for Line<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if self.n < COLS && (0x20..0x7f).contains(&b) {
                self.buf[self.n] = b;
                self.n += 1;
            }
        }
        Ok(())
    }
}

/// The whole boot log as text ("[ms] line\n"), kept so it can be saved to
/// disk (the boot USB stick) or shown in full. 4 MiB; once full, the oldest
/// half after the first 1 MiB is dropped (the start of boot is kept).
const FULL: usize = 4 << 20;
const KEEP: usize = 1 << 20;
static mut ALL: [u8; FULL] = [0; FULL];
static mut ALL_LEN: usize = 0;
static mut DROPPED: u64 = 0;

struct All;
impl Write for All {
    #[allow(static_mut_refs)]
    fn write_str(&mut self, s: &str) -> fmt::Result {
        unsafe {
            if ALL_LEN + s.len() > FULL {
                let cut = (FULL - KEEP) / 2;
                ALL.copy_within(KEEP + cut..ALL_LEN, KEEP);
                ALL_LEN -= cut;
                DROPPED += cut as u64;
            }
            let n = s.len().min(FULL - ALL_LEN);
            ALL[ALL_LEN..ALL_LEN + n].copy_from_slice(&s.as_bytes()[..n]);
            ALL_LEN += n;
        }
        Ok(())
    }
}

/// Run `f` on the whole log so far. Call under the log lock (`log!` holds
/// it while appending), e.g. `let _g = serial::LOG_LOCK.lock();`.
#[allow(static_mut_refs)]
pub fn with_all<R>(f: impl FnOnce(&[u8]) -> R) -> R {
    unsafe { f(&ALL[..ALL_LEN]) }
}

/// Bytes dropped from the middle of the log because it filled up.
pub fn dropped() -> u64 {
    unsafe { DROPPED }
}

#[allow(static_mut_refs)]
pub fn record(args: fmt::Arguments) {
    let _ = writeln!(All, "[{:>7}] {}", crate::kapi::time::now_ns() / 1_000_000, args);
    unsafe {
        let i = COUNT % LINES;
        let mut l = Line { buf: &mut BUF[i], n: 0 };
        let _ = l.write_fmt(args);
        LEN[i] = l.n;
        COUNT += 1;
    }
}

/// The last `n` lines, oldest first.
#[allow(static_mut_refs)]
pub fn last(n: usize, mut f: impl FnMut(&str)) {
    unsafe {
        let n = n.min(COUNT).min(LINES);
        for k in COUNT - n..COUNT {
            let i = k % LINES;
            f(core::str::from_utf8_unchecked(&BUF[i][..LEN[i]]));
        }
    }
}
