//! NVKMS's OS interface (nvidia-modeset-os-interface.h).

use crate::fmt::{self, BufSink};
use crate::varargs::{vararg_trampoline, VaList};
use core::ffi::{c_char, c_int};

unsafe extern "C" fn nvkms_snprintf_impl(buf: *mut c_char, size: usize, f: *const c_char, va: *mut VaList) -> c_int {
    let mut sink = BufSink { buf: buf as *mut u8, cap: size, len: 0 };
    unsafe { fmt::format(&mut sink, f, &mut *va) };
    sink.finish() as c_int
}
vararg_trampoline!("nvkms_snprintf", 3, "rcx", nvkms_snprintf_impl);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_vsnprintf(buf: *mut c_char, size: usize, f: *const c_char, va: *mut super::bindings::__va_list_tag) -> c_int {
    unsafe { nvkms_snprintf_impl(buf, size, f, va as *mut VaList) }
}
