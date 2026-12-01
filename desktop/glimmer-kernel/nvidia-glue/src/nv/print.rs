//! The cores' log output: nv_printf, out_string, nv_dev_vprintf, nv_log_error.

use crate::bindings::*;
use crate::fmt::{self, StringSink};
use crate::status::*;
use crate::varargs::{vararg_trampoline, VaList};
use alloc::vec::Vec;
use core::ffi::{c_char, c_int};
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Lowest NV_DBG_* level printed. Linux's default prints warnings (3) and
/// errors (4).
static LEVEL: AtomicU32 = AtomicU32::new(NV_DBG_WARNINGS);

pub fn set_level(level: u32) {
    LEVEL.store(level, Relaxed);
}

fn emit(s: &StringSink) {
    for line in s.as_str().split('\n').filter(|l| !l.is_empty()) {
        crate::host::host().log(line);
    }
}

unsafe extern "C" fn nv_printf_impl(level: NvU32, f: *const c_char, va: *mut VaList) -> c_int {
    if level < LEVEL.load(Relaxed) {
        return 0;
    }
    let mut s = StringSink(Vec::with_capacity(128));
    unsafe { fmt::format(&mut s, f, &mut *va) };
    emit(&s);
    s.0.len() as c_int
}
vararg_trampoline!("nv_printf", 2, "rdx", nv_printf_impl);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn out_string(s: *const c_char) {
    let s = unsafe { crate::os::mem::c_str(s) };
    for line in s.split('\n').filter(|l| !l.is_empty()) {
        crate::host::host().log(line);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_dev_vprintf(_nv: *mut nv_state_t, _level: NV_LOG_LEVEL, f: *const c_char, va: *mut __va_list_tag) -> c_int {
    let mut s = StringSink(Vec::with_capacity(128));
    s.0.extend_from_slice(b"NVRM: ");
    unsafe { fmt::format(&mut s, f, &mut *(va as *mut VaList)) };
    emit(&s);
    s.0.len() as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_log_error(_nv: *mut nv_state_t, num: NvU32, f: *const c_char, va: *mut __va_list_tag) -> NV_STATUS {
    let mut s = StringSink(Vec::with_capacity(128));
    s.0.extend_from_slice(alloc::format!("NVRM: Xid {num}: ").as_bytes());
    unsafe { fmt::format(&mut s, f, &mut *(va as *mut VaList)) };
    emit(&s);
    NV_OK
}
