//! Device drivers. Each driver lives in its own subdirectory and is started
//! from `init`, the single hook the boot sequence calls after PCI discovery.
//! Drivers use `crate::kapi` and `crate::pci` only (the storage, USB,
//! network and update drivers through `hal`).

pub mod hal;
pub mod nvidia;
pub mod update;
pub mod watchdog;

use crate::pci::Device;
use alloc::string::String;
use alloc::vec::Vec;
use boot_abi::BootInfo;

/// Status lines from the drivers, for the interface.
pub static STATUS: crate::kapi::sync::SpinLock<Vec<String>> = crate::kapi::sync::SpinLock::new(Vec::new());

fn status(lines: impl IntoIterator<Item = String>) {
    STATUS.lock().extend(lines);
}

/// Start every driver. Called once, with interrupts enabled.
pub fn init(info: &BootInfo, devices: &[Device]) {
    let _ = info;
    status([update::init(info)]);
    // Armed last: from here on the polling loop must keep it fed.
    status([watchdog::init(devices, 40)]);
}

/// One polling pass over all drivers. Called from the kernel's idle loop
/// (at least at the 100 Hz timer tick) until drivers move to interrupts.
pub fn poll() {
    watchdog::pet();
    update::poll();
}

/// Called from the idle loop at least once per timer tick (100 Hz), with
/// interrupts enabled. Polled drivers and the watchdog pet live here until
/// they move to interrupts. Keep it short; never block.
pub fn poll() {}
