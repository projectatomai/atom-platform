//! Monotonic time from the TSC (rate measured by the loader), and the
//! periodic LAPIC tick.

use crate::arch;
use core::sync::atomic::{AtomicU64, Ordering};

static TSC_HZ: AtomicU64 = AtomicU64::new(0);
static TSC_BOOT: AtomicU64 = AtomicU64::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
pub const TICK_HZ: u64 = 100;

pub fn init(tsc_hz: u64) {
    // Fallback if the loader could not measure: assume 2 GHz.
    TSC_HZ.store(if tsc_hz > 1_000_000 { tsc_hz } else { 2_000_000_000 }, Ordering::Relaxed);
    TSC_BOOT.store(arch::rdtsc(), Ordering::Relaxed);
}

pub fn tsc_hz() -> u64 {
    TSC_HZ.load(Ordering::Relaxed)
}

/// Nanoseconds since the kernel started.
pub fn now_ns() -> u64 {
    if TSC_HZ.load(Ordering::Relaxed) == 0 {
        return 0;
    }
    let d = arch::rdtsc() - TSC_BOOT.load(Ordering::Relaxed);
    (d as u128 * 1_000_000_000 / tsc_hz() as u128) as u64
}

pub fn sleep_us(us: u64) {
    let end = arch::rdtsc() + us * tsc_hz() / 1_000_000;
    while arch::rdtsc() < end {
        core::hint::spin_loop();
    }
}

/// Timer ticks (TICK_HZ per second) since interrupts were enabled.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

pub(crate) fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

/// Calibrate the LAPIC timer against the TSC and start the periodic tick.
pub fn start_tick() -> u32 {
    let per_10ms = arch::apic::calibrate(tsc_hz() / 100);
    let count = (per_10ms as u64 * 100 / TICK_HZ) as u32;
    arch::apic::start_timer(count.max(1));
    crate::sched::set_timer_count(count.max(1));
    per_10ms
}
