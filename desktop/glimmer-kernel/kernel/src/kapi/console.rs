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

#[allow(static_mut_refs)]
pub fn record(args: fmt::Arguments) {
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
