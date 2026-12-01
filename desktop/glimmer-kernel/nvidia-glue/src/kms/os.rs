//! NVKMS's OS interface (nvidia-modeset-os-interface.h): memory, strings,
//! time, logging, user copies, module parameters, semaphores, ref pointers,
//! and the Linux-only features (backlight class, extcon, Tegra syncpoints)
//! that Glimmer, like a Linux kernel built without them, does not have.
//!
//! Each function follows kernel-open/nvidia-modeset/nvidia-modeset-linux.c.

use super::bindings::*;
use super::lock::Sema;
use crate::fmt::{self, BufSink};
use crate::host::host;
use crate::os::mem::{c_str, c_strlen, heap_alloc, heap_free};
use crate::varargs::{vararg_trampoline, VaList};
use core::ffi::{c_char, c_int, c_void};
use core::sync::atomic::{AtomicI32, Ordering::*};

const EINVAL: c_int = 22;
const EFAULT: c_int = 14;

// ------------------------------------------------------------- printf

unsafe extern "C" fn nvkms_snprintf_impl(buf: *mut c_char, size: usize, f: *const c_char, va: *mut VaList) -> c_int {
    let mut sink = BufSink { buf: buf as *mut u8, cap: size, len: 0 };
    unsafe { fmt::format(&mut sink, f, &mut *va) };
    sink.finish() as c_int
}
vararg_trampoline!("nvkms_snprintf", 3, "rcx", nvkms_snprintf_impl);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_vsnprintf(buf: *mut c_char, size: usize, f: *const c_char, va: *mut __va_list_tag) -> c_int {
    unsafe { nvkms_snprintf_impl(buf, size, f, va as *mut VaList) }
}

// ------------------------------------------------------------- memory

/// Linux uses kmalloc up to a page and vmalloc above; the glue heap serves
/// both. `fail_malloc` testing is off by default, so no counting.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_alloc(size: usize, zero: NvBool) -> *mut c_void {
    unsafe {
        let p = heap_alloc(size);
        if zero != 0 && !p.is_null() {
            core::ptr::write_bytes(p, 0, size);
        }
        p as *mut c_void
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_free(ptr: *mut c_void, _size: usize) {
    unsafe { heap_free(ptr as *mut u8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_memset(ptr: *mut c_void, c: NvU8, size: usize) -> *mut c_void {
    unsafe { core::ptr::write_bytes(ptr as *mut u8, c, size) };
    ptr
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    unsafe { core::ptr::copy_nonoverlapping(src as *const u8, dest as *mut u8, n) };
    dest
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_memmove(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    unsafe { core::ptr::copy(src as *const u8, dest as *mut u8, n) };
    dest
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_memcmp(s1: *const c_void, s2: *const c_void, n: usize) -> c_int {
    let (a, b) = (s1 as *const u8, s2 as *const u8);
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y {
            return x as c_int - y as c_int;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_strlen(s: *const c_char) -> usize {
    unsafe { c_strlen(s) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_strcmp(s1: *const c_char, s2: *const c_char) -> c_int {
    let mut i = 0;
    unsafe {
        loop {
            let (x, y) = (*s1.add(i) as u8, *s2.add(i) as u8);
            if x != y {
                return x as c_int - y as c_int;
            }
            if x == 0 {
                return 0;
            }
            i += 1;
        }
    }
}

// ------------------------------------------------------------- time

/// Under a millisecond: busy-wait. Otherwise sleep with millisecond
/// precision, clamped to 0xFFF ms, as Linux does.
#[unsafe(no_mangle)]
pub extern "C" fn nvkms_usleep(usec: NvU64) {
    if usec < 1000 {
        host().delay_us(usec);
    } else {
        let msec = ((usec + 500) / 1000) & 0xFFF;
        host().sleep_us(msec * 1000);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_get_usec() -> NvU64 {
    host().now_ns() / 1000
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_yield() {
    host().relax();
}

// ------------------------------------------------------------- user copies

/// `uaddr` is a pointer in the calling client: a process for user clients,
/// the kernel for kapi (whose "user" pointers are kernel pointers).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_copyin(kptr: *mut c_void, uaddr: NvU64, n: usize) -> c_int {
    if uaddr != uaddr as usize as u64 {
        return -EINVAL;
    }
    if host().copy_from_user(kptr as *mut u8, uaddr, n) { 0 } else { -EFAULT }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_copyout(uaddr: NvU64, kptr: *const c_void, n: usize) -> c_int {
    if uaddr != uaddr as usize as u64 {
        return -EINVAL;
    }
    if host().copy_to_user(uaddr, kptr as *const u8, n) { 0 } else { -EFAULT }
}

// ------------------------------------------------------------- log

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_log(level: c_int, gpu_prefix: *const c_char, msg: *const c_char) {
    let level_prefix = match level as u32 {
        NVKMS_LOG_LEVEL_WARN => "WARNING: ",
        NVKMS_LOG_LEVEL_ERROR => "ERROR: ",
        _ => "",
    };
    let (gpu, msg) = unsafe { (c_str(gpu_prefix), c_str(msg)) };
    let mut s = alloc::string::String::with_capacity(32 + gpu.len() + msg.len());
    s.push_str("nvidia-modeset: ");
    s.push_str(level_prefix);
    s.push_str(gpu);
    s.push_str(msg);
    host().log(s.trim_end_matches('\n'));
}

// ------------------------------------------------------------- module parameters
// Linux's defaults for nvidia-modeset's module parameters.

const FAIL_ALLOC_CORE_CHANNEL_METHOD: i32 = -1;
const MAX_OUTPUT_COLOR_DEPTH: u32 = 10;

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_test_fail_alloc_core_channel(method: NvKmsFailAllocCoreChannelMethod) -> NvBool {
    (method as i32 == FAIL_ALLOC_CORE_CHANNEL_METHOD) as NvBool
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_force_frl_rate() -> NvKmsFrlRateForce {
    NvKmsFrlRateForce_NVKMS_FRL_RATE_FORCE_NONE
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_conceal_vrr_caps() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_enhanced_pcon_support() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_output_rounding_fix() -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_disable_hdmi_frl() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_disable_vrr_memclk_switch() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_hdmi_deepcolor() -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_max_output_color_bpc() -> NvU32 {
    match MAX_OUTPUT_COLOR_DEPTH {
        6 => 6,
        8 => 8,
        12 => 12,
        _ => 10,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_opportunistic_display_sync() -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_debug_force_color_space() -> NvKmsDebugForceColorSpace {
    NvKmsDebugForceColorSpace_NVKMS_DEBUG_FORCE_COLOR_SPACE_NONE
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_enable_overlay_layers() -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_opportunistic_flip_sync() -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_debug_logging() -> NvBool {
    0
}

// ------------------------------------------------------------- absent kernel features

/// Tegra host1x syncpoints: x86 kernels have none.
#[unsafe(no_mangle)]
pub extern "C" fn nvkms_kernel_supports_syncpts() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_syncpt_op(_op: NvKmsSyncPtOp, _params: *mut NvKmsSyncPtOpParams) -> NvBool {
    0
}

/// Android's extcon-disp-state driver: absent, so these are no-ops.
#[unsafe(no_mangle)]
pub extern "C" fn nvkms_extcon_report_hdmi(_state: NvBool) {}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_extcon_report_hdmi_audio(_state: NvBool) {}

/// No backlight class device: NULL, as Linux without
/// CONFIG_BACKLIGHT_CLASS_DEVICE. NVKMS treats that as "no OS backlight".
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_register_backlight(
    _gpu_id: NvU32,
    _display_id: NvU32,
    _drv_priv: *mut c_void,
    _current_brightness: NvU32,
) -> *mut nvkms_backlight_device {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_unregister_backlight(_bd: *mut nvkms_backlight_device) {}

// ------------------------------------------------------------- semaphores

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_sema_alloc() -> *mut nvkms_sema_handle_t {
    unsafe {
        let p = nvkms_alloc(core::mem::size_of::<Sema>(), 1) as *mut Sema;
        if !p.is_null() {
            p.write(Sema::new(1));
        }
        p as *mut nvkms_sema_handle_t
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_sema_free(sema: *mut nvkms_sema_handle_t) {
    unsafe { nvkms_free(sema as *mut c_void, core::mem::size_of::<Sema>()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_sema_down(sema: *mut nvkms_sema_handle_t) {
    unsafe { (*(sema as *const Sema)).down() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_sema_up(sema: *mut nvkms_sema_handle_t) {
    unsafe { (*(sema as *const Sema)).up() }
}

// ------------------------------------------------------------- ref pointers

/// A refcounted box around a pointer: timers hold a reference so the object
/// can be destroyed (ptr cleared) while a timer is still pending. `ptr` is
/// guarded by nvkms_lock.
#[repr(C)]
struct RefPtr {
    refcnt: AtomicI32,
    ptr: *mut c_void,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_alloc_ref_ptr(ptr: *mut c_void) -> *mut nvkms_ref_ptr {
    unsafe {
        let r = nvkms_alloc(core::mem::size_of::<RefPtr>(), 0) as *mut RefPtr;
        if !r.is_null() {
            // The owner counts as a reference.
            r.write(RefPtr { refcnt: AtomicI32::new(1), ptr });
        }
        r as *mut nvkms_ref_ptr
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_free_ref_ptr(ref_ptr: *mut nvkms_ref_ptr) {
    if ref_ptr.is_null() {
        return;
    }
    unsafe {
        (*(ref_ptr as *mut RefPtr)).ptr = core::ptr::null_mut();
        nvkms_dec_ref(ref_ptr);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_inc_ref(ref_ptr: *mut nvkms_ref_ptr) {
    unsafe { (*(ref_ptr as *const RefPtr)).refcnt.fetch_add(1, Relaxed) };
}

/// Drops a reference and returns the pointer as it was (NULL once the
/// owner freed the ref_ptr).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_dec_ref(ref_ptr: *mut nvkms_ref_ptr) -> *mut c_void {
    unsafe {
        let r = ref_ptr as *mut RefPtr;
        let ptr = (*r).ptr;
        if (*r).refcnt.fetch_sub(1, AcqRel) == 1 {
            nvkms_free(r as *mut c_void, core::mem::size_of::<RefPtr>());
        }
        ptr
    }
}
