//! Device drivers. Each driver lives in its own subdirectory and is started
//! from `init`, the single hook the boot sequence calls after PCI discovery.
//! Drivers use `crate::kapi` and `crate::pci` only.

pub mod nvidia;

use crate::pci::Device;
use boot_abi::BootInfo;

/// Start every driver. Called once, with interrupts enabled.
pub fn init(_info: &BootInfo, _devices: &[Device]) {
    // Drivers thread: storage, USB, network register here.
}

/// Called from the idle loop at least once per timer tick (100 Hz), with
/// interrupts enabled. Polled drivers and the watchdog pet live here until
/// they move to interrupts. Keep it short; never block.
pub fn poll() {}
