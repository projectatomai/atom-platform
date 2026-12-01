//! Kernel heap, C strings and memory helpers (`os_alloc_mem`, `os_mem_*`,
//! `os_string_*`, `os_snprintf`).

use crate::bindings::*;
use crate::fmt::{self, BufSink};
use crate::status::*;
use crate::varargs::{vararg_trampoline, VaList};
use alloc::alloc::{alloc, dealloc, Layout};
use core::ffi::{c_char, c_void};

/// Every os_alloc_mem block starts with this header so os_free_mem knows the
/// size. 16 bytes keeps the payload 16-byte aligned.
const HDR: usize = 16;

pub unsafe fn heap_alloc(size: usize) -> *mut u8 {
    let Ok(layout) = Layout::from_size_align(size + HDR, 16) else {
        return core::ptr::null_mut();
    };
    unsafe {
        let p = alloc(layout);
        if p.is_null() {
            return p;
        }
        *(p as *mut usize) = size;
        p.add(HDR)
    }
}

pub unsafe fn heap_free(p: *mut u8) {
    if p.is_null() {
        return;
    }
    unsafe {
        let base = p.sub(HDR);
        let size = *(base as *const usize);
        dealloc(base, Layout::from_size_align_unchecked(size + HDR, 16));
    }
}

/// Allocate a zeroed C struct on the glue heap.
pub unsafe fn heap_new<T>() -> *mut T {
    unsafe {
        let p = heap_alloc(core::mem::size_of::<T>());
        if !p.is_null() {
            core::ptr::write_bytes(p, 0, core::mem::size_of::<T>());
        }
        p as *mut T
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_alloc_mem(address: *mut *mut c_void, size: NvU64) -> NV_STATUS {
    unsafe {
        let p = heap_alloc(size as usize);
        *address = p as *mut c_void;
        if p.is_null() { NV_ERR_NO_MEMORY } else { NV_OK }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_free_mem(address: *mut c_void) {
    unsafe { heap_free(address as *mut u8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_mem_copy(dst: *mut c_void, src: *const c_void, len: NvU32) -> *mut c_void {
    unsafe { core::ptr::copy(src as *const u8, dst as *mut u8, len as usize) };
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_mem_set(dst: *mut c_void, value: NvU8, len: NvU32) -> *mut c_void {
    unsafe { core::ptr::write_bytes(dst as *mut u8, value, len as usize) };
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_mem_cmp(a: *const NvU8, b: *const NvU8, len: NvU32) -> NvS32 {
    for i in 0..len as usize {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y {
            return x as NvS32 - y as NvS32;
        }
    }
    0
}

/// "User" pointers come from the process that made the RM call (CUDA's
/// escape parameters); the host copies from that process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_memcpy_from_user(dst: *mut c_void, src: *const c_void, len: NvU32) -> NV_STATUS {
    if src.is_null() && len != 0 {
        return NV_ERR_INVALID_ADDRESS;
    }
    if crate::host::host().copy_from_user(dst as *mut u8, src as u64, len as usize) { NV_OK } else { NV_ERR_INVALID_ADDRESS }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_memcpy_to_user(dst: *mut c_void, src: *const c_void, len: NvU32) -> NV_STATUS {
    if dst.is_null() && len != 0 {
        return NV_ERR_INVALID_ADDRESS;
    }
    if crate::host::host().copy_to_user(dst as u64, src as *const u8, len as usize) { NV_OK } else { NV_ERR_INVALID_ADDRESS }
}

pub unsafe fn c_strlen(s: *const c_char) -> usize {
    let mut n = 0;
    unsafe {
        while *s.add(n) != 0 {
            n += 1;
        }
    }
    n
}

pub unsafe fn c_str<'a>(s: *const c_char) -> &'a str {
    if s.is_null() {
        return "";
    }
    unsafe {
        let b = core::slice::from_raw_parts(s as *const u8, c_strlen(s));
        core::str::from_utf8(b).unwrap_or("<invalid utf-8>")
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_string_length(s: *const c_char) -> NvU32 {
    unsafe { c_strlen(s) as NvU32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_string_copy(dst: *mut c_char, src: *const c_char) -> *mut c_char {
    unsafe {
        let n = c_strlen(src);
        core::ptr::copy(src, dst, n + 1);
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_string_compare(a: *const c_char, b: *const c_char) -> NvS32 {
    let mut i = 0;
    unsafe {
        loop {
            let (x, y) = (*a.add(i) as u8, *b.add(i) as u8);
            if x != y {
                return x as NvS32 - y as NvS32;
            }
            if x == 0 {
                return 0;
            }
            i += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_strtoul(s: *const c_char, end: *mut *mut c_char, base: NvU32) -> NvU32 {
    unsafe {
        let mut p = s as *const u8;
        while *p == b' ' || *p == b'\t' {
            p = p.add(1);
        }
        let mut base = base;
        if (base == 0 || base == 16) && *p == b'0' && (*p.add(1) | 0x20) == b'x' {
            p = p.add(2);
            base = 16;
        } else if base == 0 && *p == b'0' {
            base = 8;
        } else if base == 0 {
            base = 10;
        }
        let mut v: u32 = 0;
        loop {
            let c = *p;
            let d = match c {
                b'0'..=b'9' => (c - b'0') as u32,
                b'a'..=b'z' => (c - b'a') as u32 + 10,
                b'A'..=b'Z' => (c - b'A') as u32 + 10,
                _ => break,
            };
            if d >= base {
                break;
            }
            v = v.wrapping_mul(base).wrapping_add(d);
            p = p.add(1);
        }
        if !end.is_null() {
            *end = p as *mut c_char;
        }
        v
    }
}

/// `NvS32 os_snprintf(char *buf, NvU32 size, const char *fmt, ...)`
unsafe extern "C" fn os_snprintf_impl(buf: *mut c_char, size: NvU32, f: *const c_char, va: *mut VaList) -> NvS32 {
    let mut sink = BufSink { buf: buf as *mut u8, cap: size as usize, len: 0 };
    unsafe { fmt::format(&mut sink, f, &mut *va) };
    sink.finish() as NvS32
}
vararg_trampoline!("os_snprintf", 3, "rcx", os_snprintf_impl);

// `memcpy`, which the display core calls by its C name, comes from the
// kernel's compiler-builtins (or libc when hosted), not from here.
