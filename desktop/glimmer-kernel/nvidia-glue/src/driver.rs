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
