//! A C printf formatter for the cores' printf-style calls.
//!
//! Supports the conversions NVIDIA uses: d i u x X o c s p %, flags `-0+ #`,
//! width and precision (including `*`), and length modifiers hh h l ll q j z t.
//! There is no floating point (the cores are built without it).

use crate::varargs::VaList;
use core::ffi::c_char;

/// Where formatted bytes go.
pub trait Sink {
    fn put(&mut self, b: u8);
}

/// Writes into a C buffer of `cap` bytes, always NUL-terminating when
/// `cap > 0`, and counts the bytes that would have been written (C99).
pub struct BufSink {
    pub buf: *mut u8,
    pub cap: usize,
    pub len: usize,
}

impl Sink for BufSink {
    fn put(&mut self, b: u8) {
        if self.cap > 0 && self.len + 1 < self.cap {
            unsafe { *self.buf.add(self.len) = b };
        }
        self.len += 1;
    }
}

impl BufSink {
    pub fn finish(&mut self) -> usize {
        if self.cap > 0 {
            let end = self.len.min(self.cap - 1);
            unsafe { *self.buf.add(end) = 0 };
        }
        self.len
    }
}

/// Collects into a String (for log lines).
pub struct StringSink(pub alloc::vec::Vec<u8>);

impl Sink for StringSink {
    fn put(&mut self, b: u8) {
        self.0.push(b);
    }
}

impl StringSink {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0).unwrap_or("<invalid utf-8>")
    }
}

/// Format `fmt` with arguments from `va` into `out`.
pub unsafe fn format(out: &mut dyn Sink, fmt: *const c_char, va: &mut VaList) {
    if fmt.is_null() {
        return;
    }
    let mut p = fmt as *const u8;
    unsafe {
        loop {
            let c = *p;
            if c == 0 {
                break;
            }
            p = p.add(1);
            if c != b'%' {
                out.put(c);
                continue;
            }
            // flags
            let (mut left, mut zero, mut plus, mut space, mut alt) = (false, false, false, false, false);
            loop {
                match *p {
                    b'-' => left = true,
                    b'0' => zero = true,
                    b'+' => plus = true,
                    b' ' => space = true,
                    b'#' => alt = true,
                    _ => break,
                }
                p = p.add(1);
            }
            // width
            let mut width: usize = 0;
            if *p == b'*' {
                let w = va.next_u64() as i32;
                if w < 0 {
                    left = true;
                    width = (-(w as i64)) as usize;
                } else {
                    width = w as usize;
                }
                p = p.add(1);
            } else {
                while (*p).is_ascii_digit() {
                    width = width * 10 + (*p - b'0') as usize;
                    p = p.add(1);
                }
            }
            // precision
            let mut prec: Option<usize> = None;
            if *p == b'.' {
                p = p.add(1);
                if *p == b'*' {
                    let v = va.next_u64() as i32;
                    prec = if v < 0 { None } else { Some(v as usize) };
                    p = p.add(1);
                } else {
                    let mut v = 0usize;
                    while (*p).is_ascii_digit() {
                        v = v * 10 + (*p - b'0') as usize;
                        p = p.add(1);
                    }
                    prec = Some(v);
                }
            }
            // length: bits of the argument
            let mut bits = 32u32;
            loop {
                match *p {
                    b'h' => {
                        bits = if bits == 16 { 8 } else { 16 };
                    }
                    b'l' | b'q' | b'j' | b'z' | b't' | b'L' => bits = 64,
                    _ => break,
                }
                p = p.add(1);
            }
            let conv = *p;
            if conv == 0 {
                break;
            }
            p = p.add(1);
            match conv {
                b'%' => out.put(b'%'),
                b'c' => {
                    let ch = va.next_u64() as u8;
                    pad(out, width.saturating_sub(1), left, false, |o| o.put(ch));
                }
                b's' => {
                    let s = va.next_u64() as *const u8;
                    let s = if s.is_null() { b"(null)\0".as_ptr() } else { s };
                    let mut n = 0usize;
                    while *s.add(n) != 0 && prec.map_or(true, |m| n < m) {
                        n += 1;
                    }
                    pad(out, width.saturating_sub(n), left, false, |o| {
                        for i in 0..n {
                            o.put(*s.add(i));
                        }
                    });
                }
                b'd' | b'i' | b'u' | b'x' | b'X' | b'o' | b'p' => {
                    let raw = va.next_u64();
                    let (neg, mag, base, upper, prefix): (bool, u64, u64, bool, &[u8]) = match conv {
                        b'd' | b'i' => {
                            let v: i64 = match bits {
                                8 => raw as i8 as i64,
                                16 => raw as i16 as i64,
                                32 => raw as i32 as i64,
                                _ => raw as i64,
                            };
                            (v < 0, v.unsigned_abs(), 10, false, b"")
                        }
                        b'p' => (false, raw, 16, false, b"0x"),
                        _ => {
                            let v = match bits {
                                8 => raw as u8 as u64,
                                16 => raw as u16 as u64,
                                32 => raw as u32 as u64,
                                _ => raw,
                            };
                            match conv {
                                b'x' => (false, v, 16, false, if alt && v != 0 { b"0x" as &[u8] } else { b"" }),
                                b'X' => (false, v, 16, true, if alt && v != 0 { b"0X" as &[u8] } else { b"" }),
                                b'o' => (false, v, 8, false, if alt { b"0" as &[u8] } else { b"" }),
                                _ => (false, v, 10, false, b""),
                            }
                        }
                    };
                    let mut digits = [0u8; 24];
                    let mut nd = 0;
                    let mut m = mag;
                    if !(m == 0 && prec == Some(0)) {
                        loop {
                            let d = (m % base) as u8;
                            digits[nd] = if d < 10 { b'0' + d } else if upper { b'A' + d - 10 } else { b'a' + d - 10 };
                            nd += 1;
                            m /= base;
                            if m == 0 {
                                break;
                            }
                        }
                    }
                    let sign: &[u8] = if neg { b"-" } else if plus && matches!(conv, b'd' | b'i') { b"+" } else if space && matches!(conv, b'd' | b'i') { b" " } else { b"" };
                    let zeros = prec.map_or(0, |pr| pr.saturating_sub(nd));
                    let body = sign.len() + prefix.len() + zeros + nd;
                    let fill = width.saturating_sub(body);
                    let zero_fill = zero && !left && prec.is_none();
                    if !left && !zero_fill {
                        for _ in 0..fill {
                            out.put(b' ');
                        }
                    }
                    for &b in sign.iter().chain(prefix) {
                        out.put(b);
                    }
                    if zero_fill {
                        for _ in 0..fill {
                            out.put(b'0');
                        }
                    }
                    for _ in 0..zeros {
                        out.put(b'0');
                    }
                    for i in (0..nd).rev() {
                        out.put(digits[i]);
                    }
                    if left {
                        for _ in 0..fill {
                            out.put(b' ');
                        }
                    }
                }
                other => {
                    // Unknown conversion: print it literally.
                    out.put(b'%');
                    out.put(other);
                }
            }
        }
    }
}

fn pad(out: &mut dyn Sink, n: usize, left: bool, _zero: bool, body: impl FnOnce(&mut dyn Sink)) {
    if !left {
        for _ in 0..n {
            out.put(b' ');
        }
    }
    body(out);
    if left {
        for _ in 0..n {
            out.put(b' ');
        }
    }
}
