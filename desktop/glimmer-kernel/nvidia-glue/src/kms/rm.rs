//! NVKMS's connection to the resource manager.
//!
//! On Linux nvidia-modeset.ko gets a table of RM entry points from
//! nvidia.ko (`nvidia_get_rm_ops`, kernel-open/nvidia/nv-modeset-interface.c):
//! enumerate GPUs, open/close a GPU (`nvidia_dev_get`/`nvidia_dev_put`) and
//! run an RM API call (`rm_kernel_rmapi_op`, in nv-kernel.o). Here both sides
//! are in one crate: the RM API call goes straight to nv-kernel.o, and the
//! GPU list is filled by the probe code through [`register_gpu`].

use super::bindings::*;
use super::lock::Spin;
use crate::host::PciAddr;
use core::ffi::c_void;

/// `NV_MAX_GPUS` (kernel-open/common/inc/nv-gpu-info.h): the size of the
/// array NVKMS passes to `nvkms_enumerate_gpus`.
pub const MAX_GPUS: usize = 32;

/// One GPU the RM has probed, as the display core sees it.
#[derive(Clone, Copy, Debug)]
pub struct Gpu {
    /// The RM's gpu_id (`nv_state_t::gpu_id`).
    pub gpu_id: u32,
    pub pci: PciAddr,
    /// Opaque OS device handle, passed through to kapi clients
    /// (`nv_gpu_info_t::os_device_ptr`; Linux passes its `struct device`).
    pub os_device: *mut c_void,
    /// Tegra SOC display; false for PCI GPUs.
    pub is_soc_display: bool,
    /// Linux `nvidia_dev_get(gpu_id, sp, reset_aware)`: take a reference on
    /// the GPU, initializing it (`nv_open_device`) on the first one; unless
    /// `reset_aware`, count it as an external kernel client
    /// (`rm_set_external_kernel_client_count(.., TRUE)`). True on success.
    pub open: unsafe fn(gpu_id: u32, reset_aware: bool) -> bool,
    /// Linux `nvidia_dev_put`: the reverse of `open`.
    pub close: unsafe fn(gpu_id: u32, reset_aware: bool),
}

unsafe impl Send for Gpu {}

static GPUS: Spin<[Option<Gpu>; MAX_GPUS]> = Spin::new([None; MAX_GPUS]);

fn find(gpu_id: u32) -> Option<Gpu> {
    GPUS.with(|g| g.iter().flatten().find(|x| x.gpu_id == gpu_id).copied())
}

fn info(g: &Gpu) -> nv_gpu_info_t {
    nv_gpu_info_t {
        gpu_id: g.gpu_id,
        pci_info: nv_gpu_info_t__bindgen_ty_1 {
            domain: g.pci.segment as u32,
            bus: g.pci.bus,
            slot: g.pci.device,
            function: g.pci.function,
        },
        needs_numa_setup: 0,
        is_soc_disp: g.is_soc_display as NvBool,
        os_device_ptr: g.os_device,
    }
}

/// Add a probed GPU (Linux: the device joins `nv_linux_devices`, then
/// `nvidia_modeset_probe`). Call after the RM knows the GPU (after
/// `rm_init_private_state`), before or after [`super::load`]. Returns false
/// if the list is full or the gpu_id is already registered.
pub fn register_gpu(gpu: Gpu) -> bool {
    let added = GPUS.with(|g| {
        if g.iter().flatten().any(|x| x.gpu_id == gpu.gpu_id) {
            return false;
        }
        match g.iter_mut().find(|x| x.is_none()) {
            Some(slot) => {
                *slot = Some(gpu);
                true
            }
            None => false,
        }
    });
    if added && super::loaded() {
        let i = info(&gpu);
        unsafe { nvKmsKapiProbe(&i) };
    }
    added
}

/// Remove a GPU (Linux: `nvidia_modeset_remove`, then the device leaves the
/// list). All NVKMS clients of the GPU must be closed first, as on Linux.
pub fn unregister_gpu(gpu_id: u32) {
    if super::loaded() {
        unsafe { nvKmsKapiRemove(gpu_id) };
    }
    GPUS.with(|g| {
        for slot in g.iter_mut() {
            if slot.is_some_and(|x| x.gpu_id == gpu_id) {
                *slot = None;
            }
        }
    });
}

/// The registered GPUs, in registration order.
pub fn gpus() -> alloc::vec::Vec<Gpu> {
    GPUS.with(|g| g.iter().flatten().copied().collect())
}

// ------------------------------------------------------------- nvkms_ exports

/// `gpu_info` has room for NV_MAX_GPUS entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_enumerate_gpus(gpu_info: *mut nv_gpu_info_t) -> NvU32 {
    let list = gpus();
    for (i, g) in list.iter().enumerate() {
        unsafe { gpu_info.add(i).write(info(g)) };
    }
    list.len() as NvU32
}

/// The RM side allocates a per-call stack (`nvidia_stack_t`) on Linux for
/// its own stack switching; the glue runs the RM on the caller's stack and
/// passes NULL, as everywhere else.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvkms_call_rm(ops: *mut c_void) {
    unsafe { crate::bindings::rm_kernel_rmapi_op(core::ptr::null_mut(), ops) }
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_open_gpu(gpu_id: NvU32, reset_aware: NvBool) -> NvBool {
    match find(gpu_id) {
        Some(g) => unsafe { (g.open)(gpu_id, reset_aware != 0) as NvBool },
        None => 0, // -ENODEV
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nvkms_close_gpu(gpu_id: NvU32, reset_aware: NvBool) {
    if let Some(g) = find(gpu_id) {
        unsafe { (g.close)(gpu_id, reset_aware != 0) }
    }
}

/// nvidia_get_rm_ops sets `allow_write_combining` to true.
#[unsafe(no_mangle)]
pub extern "C" fn nvkms_allow_write_combining() -> NvBool {
    1
}
