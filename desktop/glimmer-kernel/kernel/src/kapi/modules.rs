//! Files the loader read from `\glimmer\modules` on the boot partition.

use crate::kapi::mem::phys_to_virt;
use boot_abi::BootInfo;
use core::sync::atomic::{AtomicPtr, Ordering};

static INFO: AtomicPtr<BootInfo> = AtomicPtr::new(core::ptr::null_mut());

pub fn init(info: &'static BootInfo) {
    INFO.store(info as *const _ as *mut _, Ordering::Release);
}

fn name_of(n: &[u8; 64]) -> &str {
    let end = n.iter().position(|&b| b == 0).unwrap_or(64);
    core::str::from_utf8(&n[..end]).unwrap_or("")
}

/// Contents of a module by relative path, e.g. "nvidia/620.70.06/gsp_ga10x.bin".
pub fn get(name: &str) -> Option<&'static [u8]> {
    let info = unsafe { INFO.load(Ordering::Acquire).as_ref()? };
    for m in info.modules() {
        if name_of(&m.name) == name {
            return Some(unsafe { core::slice::from_raw_parts(phys_to_virt(m.base) as *const u8, m.len as usize) });
        }
    }
    None
}

/// Every module as (name, length).
pub fn list(mut f: impl FnMut(&str, u64)) {
    if let Some(info) = unsafe { INFO.load(Ordering::Acquire).as_ref() } {
        for m in info.modules() {
            f(name_of(&m.name), m.len);
        }
    }
}
