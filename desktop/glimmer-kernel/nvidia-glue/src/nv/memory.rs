//! System memory for the GPU (Linux: nv-vm.c, nv-dma.c, parts of nv.c):
//! `nv_alloc_pages`, kernel mappings, physical page lists, DMA mapping.
//!
//! Choices, all for simplicity on a machine with plenty of RAM and no IOMMU:
//! - Every allocation is physically contiguous (Linux only promises that when
//!   asked). Kernel mappings of any range are then a single mapping.
//! - DMA addresses are physical addresses (no IOMMU programmed).
//! - Uncached and write-combined allocations get their own kernel mapping
//!   with that cache type, and their cache lines are flushed once after
//!   zeroing, so the GPU's non-snooped reads see what the CPU wrote.

use super::gpu::{gpu_of, DmaDev};
use crate::bindings::*;
use crate::host::{host, Cache, PhysBlock};
use crate::os::pci::cache_of;
use crate::status::*;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering::*};

/// What the RM's `pAllocPrivate` points at (Linux: `nv_alloc_t`).
pub struct Alloc {
    /// Physical address of each 4 KiB page.
    pub pages: Vec<u64>,
    /// Backing memory we allocated (None for registered/aliased pages).
    pub block: Option<PhysBlock>,
    /// Kernel virtual address of page 0, with the allocation's cache type.
    pub kva: *mut u8,
    /// `kva` is our own mapping (unmap on free) rather than the direct map.
    pub kva_mapped: bool,
    pub cache: Cache,
    pub contig: bool,
    pub usage: AtomicU64,
}

impl Alloc {
    pub fn bytes(&self) -> u64 {
        self.pages.len() as u64 * 4096
    }
}

fn clflush_range(p: *const u8, len: usize) {
    let mut a = (p as usize) & !63;
    let end = p as usize + len;
    while a < end {
        unsafe { core::arch::x86_64::_mm_clflush(a as *const u8) };
        a += 64;
    }
    unsafe { core::arch::x86_64::_mm_mfence() };
}

unsafe fn alloc_of<'a>(p: *mut c_void) -> &'a mut Alloc {
    unsafe { &mut *(p as *mut Alloc) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_alloc_pages(
    nv: *mut nv_state_t,
    page_count: NvU32,
    _page_size: NvU64,
    contiguous: NvBool,
    cache_type: NvU32,
    _zeroed: NvBool,
    _unencrypted: NvBool,
    _node_id: NvS32,
    pte_array: *mut NvU64,
    priv_data: *mut *mut c_void,
) -> NV_STATUS {
    let h = host();
    let n = page_count as usize;
    if n == 0 {
        return NV_ERR_INVALID_ARGUMENT;
    }
    let below_4g = gpu_of(nv).is_some_and(|g| g.dma_bits.load(Relaxed) <= 32);
    // Host memory comes zeroed.
    let Some(block) = h.alloc_contig(n, below_4g) else {
        crate::nvlog!("nv_alloc_pages: out of memory ({} pages)", n);
        return NV_ERR_NO_MEMORY;
    };
    let cache = cache_of(cache_type);
    let (kva, kva_mapped) = if cache == Cache::WriteBack {
        (block.virt, false)
    } else {
        clflush_range(block.virt, n * 4096);
        let m = h.map_phys(block.phys, (n * 4096) as u64, cache);
        if m.is_null() { (block.virt, false) } else { (m, true) }
    };
    let pages: Vec<u64> = (0..n as u64).map(|i| block.phys + i * 4096).collect();
    unsafe {
        let count = if contiguous != 0 { 1 } else { n };
        for i in 0..count {
            *pte_array.add(i) = pages[i];
        }
        let a = Box::new(Alloc {
            pages,
            block: Some(block),
            kva,
            kva_mapped,
            cache,
            contig: contiguous != 0,
            usage: AtomicU64::new(1),
        });
        *priv_data = Box::into_raw(a) as *mut c_void;
    }
    NV_OK
}

unsafe fn release(p: *mut c_void) {
    unsafe {
        let a = Box::from_raw(p as *mut Alloc);
        let h = host();
        if a.kva_mapped {
            h.unmap_phys(a.kva, a.bytes());
        }
        if let Some(b) = a.block {
            h.free_contig(b, a.pages.len());
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_free_pages(
    _nv: *mut nv_state_t,
    _page_count: NvU32,
    _contiguous: NvBool,
    _cache_type: NvU32,
    priv_data: *mut c_void,
) -> NV_STATUS {
    if priv_data.is_null() {
        return NV_ERR_INVALID_ARGUMENT;
    }
    // Freed only when the last user (for example a process mapping) is gone.
    if unsafe { alloc_of(priv_data) }.usage.fetch_sub(1, AcqRel) == 1 {
        unsafe { release(priv_data) };
    }
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_inc_alloc_refcount(p: *mut c_void) {
    unsafe { alloc_of(p) }.usage.fetch_add(1, AcqRel);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_dec_alloc_refcount(_nv: *mut nv_state_t, p: *mut c_void) {
    if unsafe { alloc_of(p) }.usage.fetch_sub(1, AcqRel) == 1 {
        unsafe { release(p) };
    }
}

/// Kernel virtual address for `size` bytes at page `page_index` +
/// `page_offset`. Allocations are contiguous, so this is pointer arithmetic;
/// registered physical pages get a fresh mapping (freed by
/// nv_free_kernel_mapping, flagged through `*private`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_alloc_kernel_mapping(
    _nv: *mut nv_state_t,
    p: *mut c_void,
    page_index: NvU64,
    page_offset: NvU32,
    size: NvU64,
    private: *mut *mut c_void,
) -> *mut c_void {
    let a = unsafe { alloc_of(p) };
    unsafe { *private = core::ptr::null_mut() };
    let off = page_index as usize * 4096 + page_offset as usize;
    if !a.kva.is_null() {
        return unsafe { a.kva.add(off) } as *mut c_void;
    }
    // Registered pages without a kernel address: map the run of pages if it
    // is physically contiguous.
    let first = page_index as usize;
    let count = ((page_offset as u64 + size + 4095) / 4096) as usize;
    if first + count > a.pages.len() {
        return core::ptr::null_mut();
    }
    let base = a.pages[first];
    if (0..count).any(|i| a.pages[first + i] != base + i as u64 * 4096) {
        crate::nvlog!("nv_alloc_kernel_mapping: discontiguous registered pages not supported yet");
        return core::ptr::null_mut();
    }
    let m = host().map_phys(base, count as u64 * 4096, a.cache);
    if m.is_null() {
        return core::ptr::null_mut();
    }
    unsafe {
        *private = (count as usize) as *mut c_void;
        m.add(page_offset as usize) as *mut c_void
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_free_kernel_mapping(
    _nv: *mut nv_state_t,
    _p: *mut c_void,
    address: *mut c_void,
    private: *mut c_void,
) {
    if !private.is_null() {
        let count = private as usize as u64;
        host().unmap_phys(((address as usize) & !0xfff) as *mut u8, count * 4096);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_get_num_phys_pages(p: *mut c_void, num: *mut NvU32) -> NV_STATUS {
    if num.is_null() {
        return NV_ERR_INVALID_ARGUMENT;
    }
    unsafe { *num = alloc_of(p).pages.len() as NvU32 };
    NV_OK
}

/// Linux fills `struct page *`s; the RM treats them as opaque handles, so we
/// hand out physical addresses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_get_phys_pages(p: *mut c_void, out: *mut c_void, num: *mut NvU32) -> NV_STATUS {
    if num.is_null() || out.is_null() {
        return NV_ERR_INVALID_ARGUMENT;
    }
    unsafe {
        let a = alloc_of(p);
        let n = (*num as usize).min(a.pages.len());
        let out = out as *mut u64;
        for i in 0..n {
            *out.add(i) = a.pages[i];
        }
        *num = n as NvU32;
    }
    NV_OK
}

/// Wrap existing physical pages (for example a carve-out) in an Alloc.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_register_phys_pages(
    _nv: *mut nv_state_t,
    phys: *mut NvU64,
    page_count: NvU64,
    cache_type: NvU32,
    priv_data: *mut *mut c_void,
) -> NV_STATUS {
    unsafe {
        let pages: Vec<u64> = (0..page_count as usize).map(|i| *phys.add(i)).collect();
        let a = Box::new(Alloc {
            pages,
            block: None,
            kva: core::ptr::null_mut(),
            kva_mapped: false,
            cache: cache_of(cache_type),
            contig: false,
            usage: AtomicU64::new(1),
        });
        *priv_data = Box::into_raw(a) as *mut c_void;
    }
    NV_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_unregister_phys_pages(_nv: *mut nv_state_t, p: *mut c_void) {
    if !p.is_null() {
        unsafe { drop(Box::from_raw(p as *mut Alloc)) };
    }
}

// ----------------------------------------------------------------- DMA
// No IOMMU: a DMA address is the physical address.

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_dma_map_alloc(
    _dev: *mut nv_dma_device_t,
    page_count: NvU64,
    va_array: *mut NvU64,
    contig: NvBool,
    _read_only: NvBool,
    priv_: *mut *mut c_void,
) -> NV_STATUS {
    unsafe {
        let at = *priv_;
        if !at.is_null() {
            let a = alloc_of(at);
            let n = if contig != 0 { 1 } else { (page_count as usize).min(a.pages.len()) };
            for i in 0..n {
                *va_array.add(i) = a.pages[i];
            }
        }
    }
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_dma_unmap_alloc(_dev: *mut nv_dma_device_t, _n: NvU64, _va: *mut NvU64, _priv: *mut *mut c_void) -> NV_STATUS {
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_dma_map_mmio(_dev: *mut nv_dma_device_t, _n: NvU64, _va: *mut NvU64) -> NV_STATUS {
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_dma_unmap_mmio(_dev: *mut nv_dma_device_t, _n: NvU64, _va: NvU64) {}

#[unsafe(no_mangle)]
pub extern "C" fn nv_dma_map_peer(
    _dev: *mut nv_dma_device_t,
    _peer: *mut nv_dma_device_t,
    _bar: NvU8,
    _n: NvU64,
    _va: *mut NvU64,
) -> NV_STATUS {
    NV_OK
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_dma_unmap_peer(_dev: *mut nv_dma_device_t, _n: NvU64, _va: NvU64) {}

#[unsafe(no_mangle)]
pub extern "C" fn nv_dma_cache_invalidate(_dev: *mut nv_dma_device_t, _priv: *mut c_void) {}

#[unsafe(no_mangle)]
pub extern "C" fn nv_dma_is_map_resource_usable(_dev: *mut nv_dma_device_t) -> NvBool {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_grdma_pci_topology_supported(_nv: *mut nv_state_t, _dev: *mut nv_dma_device_t) -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_flush_coherent_cpu_cache_range(_nv: *mut nv_state_t, va: NvU64, size: NvU64) {
    clflush_range(va as *const u8, size as usize);
}

pub fn dma_dev_gpu(dev: *mut nv_dma_device_t) -> Option<&'static mut super::gpu::Gpu> {
    if dev.is_null() {
        return None;
    }
    let g = unsafe { (*(dev as *mut DmaDev)).gpu };
    if g.is_null() { None } else { Some(unsafe { &mut *g }) }
}
