//! Time, delays, CPU identity (`os_get_*time*`, `os_delay*`, `os_get_cpu_*`).

use crate::bindings::*;
use crate::host::host;
use crate::status::*;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn os_get_system_time(sec: *mut NvU32, usec: *mut NvU32) -> NV_STATUS {
    let h = host();
    let ns = match h.wall_ns() {
        0 => h.now_ns(),
        w => w,
    };
    unsafe {
        *sec = (ns / 1_000_000_000) as NvU32;
        *usec = ((ns / 1000) % 1_000_000) as NvU32;
    }
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_monotonic_time_ns() -> NvU64 {
    host().now_ns()
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_monotonic_time_ns_hr() -> NvU64 {
    host().now_ns()
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_monotonic_tick_resolution_ns() -> NvU64 {
    1
}

/// Sleep for `ms` milliseconds (may schedule).
#[unsafe(no_mangle)]
pub extern "C" fn os_delay(ms: NvU32) -> NV_STATUS {
    let h = host();
    if h.in_interrupt() {
        h.delay_us(ms as u64 * 1000);
    } else {
        h.sleep_us(ms as u64 * 1000);
    }
    NV_OK
}

/// Busy-wait `us` microseconds.
#[unsafe(no_mangle)]
pub extern "C" fn os_delay_us(us: NvU32) -> NV_STATUS {
    host().delay_us(us as u64);
    NV_OK
}

/// CPU clock in Hz, measured from the time-stamp counter over 10 ms (Linux
/// measures over 250 ms; this is only used for coarse timeouts).
#[unsafe(no_mangle)]
pub extern "C" fn os_get_cpu_frequency() -> NvU64 {
    let h = host();
    let t0 = unsafe { core::arch::x86_64::_rdtsc() };
    let n0 = h.now_ns();
    h.delay_us(10_000);
    let t1 = unsafe { core::arch::x86_64::_rdtsc() };
    let n1 = h.now_ns();
    let dn = (n1 - n0).max(1);
    ((t1 - t0) as u128 * 1_000_000_000 / dn as u128) as NvU64
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_cpu_count() -> NvU32 {
    host().cpu_count()
}

#[unsafe(no_mangle)]
pub extern "C" fn os_get_cpu_number() -> NvU32 {
    host().cpu_id()
}

#[unsafe(no_mangle)]
pub extern "C" fn os_schedule() -> NV_STATUS {
    host().relax();
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn os_is_isr() -> NvBool {
    host().in_interrupt() as NvBool
}
