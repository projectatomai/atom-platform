//! Wall clock for the interface: the kernel's UTC time (proc::unix_now_ns,
//! set from the CMOS clock by proc::init_clock). The interface keeps time
//! after and shows it in the chosen zone.

use glimmer_ui::Clock;

pub fn read() -> Clock {
    Clock { unix: (crate::proc::unix_now_ns() / 1_000_000_000) as i64 }
}
