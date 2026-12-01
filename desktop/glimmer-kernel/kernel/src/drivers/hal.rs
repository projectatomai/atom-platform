//! Driver hardware-abstraction layer: the few calls the storage, USB,
//! network and update drivers make, mapped onto `crate::kapi`. Drivers
//! written against this file stay unchanged when kapi evolves.

pub use crate::kapi::mem::Cache;
pub use crate::pci::Device as PciDevice;
use crate::kapi::{mem, time};

/// A physically contiguous, zeroed DMA buffer.
#[derive(Clone, Copy)]
pub struct Dma {
    pub virt: *mut u8,
    pub phys: u64,
    pub len: usize,
}
unsafe impl Send for Dma {}
unsafe impl Sync for Dma {}

impl Dma {
    pub fn as_ptr<T>(&self) -> *mut T {
        self.virt as *mut T
    }
    pub fn slice(&self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.virt, self.len) }
    }
}

/// Zeroed, physically contiguous memory aligned to `align` (at least 4096).
pub fn dma_alloc(len: usize, align: usize) -> Dma {
    let d = mem::dma_alloc(len as u64, align.max(4096) as u64).expect("dma_alloc: out of memory");
    Dma { virt: d.virt as *mut u8, phys: d.phys, len: d.len as usize }
}

pub fn dma_free(d: Dma) {
    mem::dma_free(mem::Dma { virt: d.virt as u64, phys: d.phys, len: d.len as u64 });
}

/// Map a device's registers uncached; returns the virtual address.
pub fn map_mmio(phys: u64, len: u64) -> *mut u8 {
    mem::map_mmio(phys, len.max(4096), Cache::Uncached) as *mut u8
}

/// Physical address of a direct-mapped kernel pointer (heap or DMA memory).
pub fn virt_to_phys(p: *const u8) -> u64 {
    mem::virt_to_phys(p as u64)
}

pub fn phys_to_virt(p: u64) -> *mut u8 {
    mem::phys_to_virt(p) as *mut u8
}

// ------------------------------------------------------------ MMIO helpers

#[inline]
pub fn r32(base: *mut u8, off: usize) -> u32 {
    unsafe { core::ptr::read_volatile(base.add(off) as *const u32) }
}
#[inline]
pub fn w32(base: *mut u8, off: usize, v: u32) {
    unsafe { core::ptr::write_volatile(base.add(off) as *mut u32, v) }
}
#[inline]
pub fn r64(base: *mut u8, off: usize) -> u64 {
    r32(base, off) as u64 | (r32(base, off + 4) as u64) << 32
}
#[inline]
pub fn w64(base: *mut u8, off: usize, v: u64) {
    w32(base, off, v as u32);
    w32(base, off + 4, (v >> 32) as u32);
}
#[inline]
pub fn r8(base: *mut u8, off: usize) -> u8 {
    unsafe { core::ptr::read_volatile(base.add(off)) }
}
#[inline]
pub fn r16(base: *mut u8, off: usize) -> u16 {
    unsafe { core::ptr::read_volatile(base.add(off) as *const u16) }
}
#[inline]
pub fn w16(base: *mut u8, off: usize, v: u16) {
    unsafe { core::ptr::write_volatile(base.add(off) as *mut u16, v) }
}

/// Full memory barrier, ordering DMA descriptor writes against doorbells.
#[inline]
pub fn fence() {
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}

// ------------------------------------------------------------ time

/// Kept for compatibility; the loader measures the TSC now.
pub fn time_init() {}

pub fn tsc_per_us() -> u64 {
    (time::tsc_hz() / 1_000_000).max(1)
}

pub fn now_ns() -> u64 {
    time::now_ns()
}

pub fn now_ms() -> u64 {
    time::now_ns() / 1_000_000
}

pub fn sleep_us(us: u64) {
    time::sleep_us(us)
}

/// Spin until `f` is true or `timeout_ms` passes. Returns whether it became true.
pub fn wait_until(timeout_ms: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = now_ns() + timeout_ms * 1_000_000;
    loop {
        if f() {
            return true;
        }
        if now_ns() > end {
            return false;
        }
        core::hint::spin_loop();
    }
}

// ------------------------------------------------------------ locking

pub use crate::kapi::sync::SpinLock as Spin;

// ------------------------------------------------------------ PCI

/// Find a PCI capability by ID; returns its config-space offset.
pub fn pci_cap(d: &PciDevice, id: u8) -> Option<u16> {
    d.capability(id)
}

pub fn bar_size(d: &PciDevice, i: u16) -> u64 {
    d.bar_size(i)
}

// ------------------------------------------------------------ port I/O

pub fn inw(port: u16) -> u16 {
    let v: u16;
    unsafe { core::arch::asm!("in ax, dx", out("ax") v, in("dx") port, options(nostack, preserves_flags)) }
    v
}
pub fn outw(port: u16, v: u16) {
    unsafe { core::arch::asm!("out dx, ax", in("dx") port, in("ax") v, options(nostack, preserves_flags)) }
}
