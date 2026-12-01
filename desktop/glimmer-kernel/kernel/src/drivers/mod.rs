//! Device drivers. Each driver lives in its own subdirectory and is started
//! from `init`, the single hook the boot sequence calls after PCI discovery.
//! Drivers use `crate::kapi` and `crate::pci` only (the storage, USB,
//! network and update drivers through `hal`).

pub mod bootlog;
pub mod hal;
pub mod input;
pub mod net;
pub mod nvidia;
pub mod smp;
pub mod storage;
pub mod update;
pub mod usb;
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
pub fn init(info: &'static BootInfo, devices: &[Device]) {
    status([smp::init(info.rsdp)]);
    smp::self_test();
    // USB and storage first: the boot log reaches the boot stick before
    // the riskier drivers (NVIDIA) start.
    status(usb::init(devices));
    status(storage::init(devices));
    status(usb::msc::mount_pending());
    status([bootlog::init()]);
    status([nvidia::init(info, devices)]);
    bootlog::save();
    status([update::init(info)]);
    status(net::init(devices));
    // Armed last: from here on the polling loop must keep it fed.
    status([watchdog::init(devices, 40)]);
}

/// One polling pass over all drivers. Called from the kernel's idle loop
/// (at least at the 100 Hz timer tick) until drivers move to interrupts.
pub fn poll() {
    watchdog::pet();
    update::poll();
    usb::poll();
    usb::msc::poll_mount();
    net::poll();
}
