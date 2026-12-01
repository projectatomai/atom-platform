//! Logging for the glue and for the NVIDIA cores' own messages.
use crate::host::host;
use alloc::collections::BTreeSet;
use alloc::string::String;
use core::fmt::Write;

/// Log one line through the host, prefixed "nvidia: ".
pub fn line(args: core::fmt::Arguments) {
    let mut s = String::with_capacity(128);
    let _ = s.write_str("nvidia: ");
    let _ = s.write_fmt(args);
    host().log(s.trim_end_matches('\n'));
}

#[macro_export]
macro_rules! nvlog {
    ($($t:tt)*) => { $crate::log::line(format_args!($($t)*)) };
}

static mut SEEN: BTreeSet<&'static str> = BTreeSet::new();

/// Called by every placeholder in unimplemented.rs. Logs each name once.
pub fn unimplemented(name: &'static str) {
    let h = crate::host::host();
    let s = h.irq_save();
    #[allow(static_mut_refs)]
    let first = unsafe { SEEN.insert(name) };
    h.irq_restore(s);
    if first {
        line(format_args!("unimplemented: {name}"));
    }
}

/// Names of placeholders the cores have called so far.
pub fn unimplemented_called() -> alloc::vec::Vec<&'static str> {
    #[allow(static_mut_refs)]
    unsafe { SEEN.iter().copied().collect() }
}
