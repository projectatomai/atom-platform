//! The RM's interface for a unified-memory layer (`rm_gpu_ops_*`, what
//! Linux's nvidia-uvm reaches through nv_uvm_interface.c).
//!
//! On Linux each `nvUvmInterface*` wrapper only allocates an alternate
//! stack and calls the matching `rm_gpu_ops_*`. Glimmer needs no alternate
//! stack, so callers use [`bindings`] directly and pass a null
//! `nvidia_stack_t`. For example, to get a GPU's page-table root:
//!
//! ```ignore
//! use nvidia_glue::uvm::{self, bindings::*};
//! let minor = uvm::open_gpu_by_uuid(&uuid)?;              // nvidia_dev_get_uuid
//! rm_gpu_ops_create_session(null_mut(), &mut session);
//! rm_gpu_ops_device_create(null_mut(), session, &info, uuid.as_ptr() as _, &mut device, false);
//! rm_gpu_ops_dup_address_space(null_mut(), device, h_client, h_va_space, &mut va, &mut va_info);
//! ```
//!
//! The functions here cover the parts of nv_uvm_interface.c that are OS
//! glue rather than calls into the RM: finding and opening a GPU by UUID.

pub mod bindings;

use crate::nv::gpu;

/// Linux `nvidia_dev_get_uuid`: find the GPU with this 16-byte UUID,
/// open it (starting it if needed) and count the caller as an external
/// kernel client. Returns the GPU's minor number. Pair with
/// [`close_gpu_by_uuid`].
pub fn open_gpu_by_uuid(uuid: &[u8; 16]) -> Option<u32> {
    for g in gpu::gpus() {
        let nv = g.nv;
        let id = unsafe { (*nv).gpu_id };
        // The UUID is cached at probe (rm_get_gpu_uuid_raw); opening a GPU
        // whose cache is empty fills it, as on Linux.
        if unsafe { (*nv).nv_uuid_cache.valid } == 0 {
            if unsafe { gpu::dev_get(id, true) } {
                unsafe { gpu::dev_put(id, true) };
            }
        }
        let c = unsafe { &(*nv).nv_uuid_cache };
        if c.valid != 0 && c.uuid == *uuid {
            return if unsafe { gpu::dev_get(id, false) } { Some(g.minor) } else { None };
        }
    }
    None
}

/// Linux `nvidia_dev_put_uuid`.
pub fn close_gpu_by_uuid(uuid: &[u8; 16]) {
    for g in gpu::gpus() {
        let nv = g.nv;
        let c = unsafe { &(*nv).nv_uuid_cache };
        if c.valid != 0 && c.uuid == *uuid {
            unsafe { gpu::dev_put((*nv).gpu_id, false) };
            return;
        }
    }
}

/// The 16-byte UUIDs of every probed GPU whose UUID is known, with minors.
pub fn gpu_uuids() -> alloc::vec::Vec<(u32, [u8; 16])> {
    gpu::gpus()
        .iter()
        .filter_map(|g| {
            let c = unsafe { &(*g.nv).nv_uuid_cache };
            (c.valid != 0).then_some((g.minor, c.uuid))
        })
        .collect()
}
