//! Starting NVIDIA's resource manager (`nv-kernel.o`) through nvidia-glue.
//!
//! Boot hook: `drivers::nvidia::init(info, devices)`, called from
//! `drivers::init` with the loader's hand-off and every PCI function. It
//! records them for the host and queues `start` as deferred work on the
//! `worker` thread (RM init may sleep, so it belongs on a sleepable thread).

use super::host::{self, HOST};
use crate::kapi::{time, work};
use crate::pci::Device;
use core::sync::atomic::{AtomicBool, Ordering::SeqCst};

static QUEUED: AtomicBool = AtomicBool::new(false);

pub(super) fn saw_device(dev: &Device) {
    host::add_device(dev);
}

/// Start the RM once (from `drivers::nvidia::init`, after boot info is set).
pub(super) fn start_later() {
    if !QUEUED.swap(true, SeqCst) {
        work::queue(start, 0);
    }
}

fn start(_: usize) {
    nvidia_glue::install(&HOST);
    let t0 = time::now_ns();
    match nvidia_glue::driver::init() {
        Ok(()) => crate::log!("nvidia: RM core initialized in {} ms", (time::now_ns() - t0) / 1_000_000),
        Err(e) => {
            crate::log!("nvidia: resource manager failed to start: {:?}", e);
            status(alloc::format!("NVIDIA: resource manager failed: {:?}", e));
            return;
        }
    }
    // Probe and start every NVIDIA GPU (GSP firmware boot: slow, sleeps).
    let gpus = host::nvidia_gpus();
    let t1 = time::now_ns();
    let started = nvidia_glue::driver::start_all(gpus.iter().copied());
    crate::log!(
        "nvidia: {} of {} NVIDIA GPU(s) started ({} ms)",
        started,
        gpus.len(),
        (time::now_ns() - t1) / 1_000_000
    );
    if started < gpus.len() {
        status(alloc::format!("NVIDIA: GPU start failed ({} of {})", started, gpus.len()));
    } else if started > 0 {
        status(alloc::format!("NVIDIA: {} GPU(s) started", started));
    }
    let missing = nvidia_glue::log::unimplemented_called();
    if !missing.is_empty() {
        crate::log!("nvidia: placeholders called during RM init: {:?}", missing);
    }
}

/// A line for the boot screen and log view (`drivers::STATUS`); lines that
/// start with "NVIDIA" and say "fail" open the on-screen log.
fn status(line: alloc::string::String) {
    super::super::STATUS.lock().push(line);
}
