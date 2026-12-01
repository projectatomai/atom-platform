//! Starting NVIDIA's resource manager (`nv-kernel.o`) through nvidia-glue.
//!
//! Boot hook: `drivers::nvidia::probe` is what the boot sequence calls for
//! every PCI function today, before the scheduler exists. Each call records
//! the device for the host's config-space access; the first one queues
//! `start` as deferred work, which the `worker` thread runs as soon as the
//! scheduler is up (still during boot). RM init may sleep, so it belongs on
//! a sleepable thread anyway.

use super::host::{self, HOST};
use crate::kapi::{time, work};
use crate::pci::Device;
use core::sync::atomic::{AtomicBool, Ordering::SeqCst};

static QUEUED: AtomicBool = AtomicBool::new(false);

pub(super) fn saw_device(dev: &Device) {
    host::add_device(dev);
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
    let missing = nvidia_glue::log::unimplemented_called();
    if !missing.is_empty() {
        crate::log!("nvidia: placeholders called during RM init: {:?}", missing);
    }
}
