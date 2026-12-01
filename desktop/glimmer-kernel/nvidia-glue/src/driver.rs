//! Bringing up the driver: RM init, finding NVIDIA GPUs, starting them.
//!
//! Mirrors what the Linux glue does in nv.c and nv-pci.c, minus Linux.

use crate::bindings::*;
use crate::os::mem::heap_new;
use core::sync::atomic::{AtomicPtr, Ordering::*};

pub use crate::os::work::{next_timer_in_ns, poll};

/// The control device ("nvidiactl"): RM state that is not tied to a GPU.
static CTL: AtomicPtr<nv_state_t> = AtomicPtr::new(core::ptr::null_mut());

pub fn ctl_state() -> *mut nv_state_t {
    CTL.load(Acquire)
}

#[derive(Debug)]
pub enum InitError {
    RmInit,
    NoMemory,
    EventLocks,
}

/// Start the resource manager (Linux: nv_module_init). Call once, after
/// `install`.
pub fn init() -> Result<(), InitError> {
    crate::os::misc::init_parms();
    unsafe {
        if rm_init_rm(core::ptr::null_mut()) == 0 {
            return Err(InitError::RmInit);
        }
        let ctl = heap_new::<nv_state_t>();
        if ctl.is_null() {
            return Err(InitError::NoMemory);
        }
        if rm_init_event_locks(core::ptr::null_mut(), ctl) == 0 {
            return Err(InitError::EventLocks);
        }
        CTL.store(ctl, Release);
    }
    crate::nvlog!("resource manager started ({})", crate::VERSION);
    Ok(())
}

pub use crate::nv::gpu::{gpus, Gpu, ProbeError};
use crate::host::PciAddr;

/// Probe one PCI function the kernel found (call for every display
/// controller with vendor 0x10de). Returns the GPU's minor number.
pub fn probe(addr: PciAddr) -> Result<u32, ProbeError> {
    crate::nv::gpu::probe(addr).map(|g| g.minor)
}

/// Start a probed GPU: interrupts, GSP firmware boot, chip init
/// (rm_init_adapter). Slow (seconds); call from a thread that may sleep.
pub fn start(minor: u32) -> Result<(), ProbeError> {
    let g = crate::nv::gpu::gpus_mut().get_mut(minor as usize).ok_or(ProbeError::NotNvidia)?;
    let g: &'static mut Gpu = unsafe { &mut *(*g as *mut Gpu) };
    crate::nv::gpu::start(g)
}

/// Probe and start every NVIDIA GPU in `devices` (PCI functions). Returns
/// how many started.
pub fn start_all(devices: impl IntoIterator<Item = PciAddr>) -> usize {
    let mut started = 0;
    for a in devices {
        match probe(a) {
            Ok(minor) => match start(minor) {
                Ok(()) => started += 1,
                Err(e) => crate::nvlog!("GPU {minor}: start failed: {e:?}"),
            },
            Err(ProbeError::NotNvidia) => {}
            Err(e) => crate::nvlog!("{:02x}:{:02x}.{}: probe failed: {e:?}", a.bus, a.device, a.function),
        }
    }
    started
}
