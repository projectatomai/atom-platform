//! Physical memory: frames, DMA buffers, MMIO mappings.
//!
//! All physical memory is reachable at `PHYS_OFFSET + phys` (the direct
//! map). Kernel code never uses physical addresses as pointers.

use alloc::collections::BTreeMap;
use crate::arch;
use crate::kapi::sync::SpinLock;
use boot_abi::{BootInfo, MemKind, PHYS_OFFSET};

pub const PAGE: u64 = 4096;

pub fn phys_to_virt(p: u64) -> u64 {
    p + PHYS_OFFSET
}
pub fn virt_to_phys(v: u64) -> u64 {
    debug_assert!(v >= PHYS_OFFSET && v < boot_abi::KERNEL_BASE);
    v - PHYS_OFFSET
}

#[derive(Clone, Copy)]
struct Range {
    base: u64,
    pages: u64,
}

const MAX_RANGES: usize = 512;

struct Frames {
    free: [Range; MAX_RANGES],
    n: usize,
    low: [Range; 16], // below 1 MiB, kept for CPU start-up trampolines
    nlow: usize,
    total: u64,
}

static FRAMES: SpinLock<Frames> =
    SpinLock::new(Frames { free: [Range { base: 0, pages: 0 }; MAX_RANGES], n: 0, low: [Range { base: 0, pages: 0 }; 16], nlow: 0, total: 0 });

impl Frames {
    fn add(&mut self, base: u64, pages: u64) {
        if pages == 0 {
            return;
        }
        if base < 0x10_0000 {
            let low_end = (base + pages * PAGE).min(0x10_0000);
            let lp = (low_end - base) / PAGE;
            if base != 0 && self.nlow < 16 {
                self.low[self.nlow] = Range { base, pages: lp };
                self.nlow += 1;
            }
            self.add(low_end, pages - lp);
            return;
        }
        // Merge with a neighbour if possible.
        for r in self.free[..self.n].iter_mut() {
            if r.base + r.pages * PAGE == base {
                r.pages += pages;
                return;
            }
            if base + pages * PAGE == r.base {
                r.base = base;
                r.pages += pages;
                return;
            }
        }
        if self.n < MAX_RANGES {
            self.free[self.n] = Range { base, pages };
            self.n += 1;
        }
    }

    fn take(list: &mut [Range], n: &mut usize, pages: u64, align: u64) -> Option<u64> {
        for i in 0..*n {
            let r = list[i];
            let start = (r.base + align - 1) & !(align - 1);
            let pad = (start - r.base) / PAGE;
            if r.pages < pad + pages {
                continue;
            }
            let tail = r.pages - pad - pages;
            // Replace r with up to two leftover pieces.
            if pad > 0 {
                list[i] = Range { base: r.base, pages: pad };
                if tail > 0 && *n < list.len() {
                    list[*n] = Range { base: start + pages * PAGE, pages: tail };
                    *n += 1;
                }
            } else if tail > 0 {
                list[i] = Range { base: start + pages * PAGE, pages: tail };
            } else {
                list[i] = list[*n - 1];
                *n -= 1;
            }
            return Some(start);
        }
        None
    }
}

/// Hand all free and boot-reclaimable RAM to the frame allocator.
pub fn init(info: &BootInfo) -> u64 {
    let mut f = FRAMES.lock();
    for r in info.memory() {
        if matches!(r.kind, MemKind::Usable | MemKind::BootReclaimable) {
            f.add(r.base, r.pages);
            f.total += r.pages;
        }
    }
    f.total
}

/// Free RAM pages left.
pub fn free_pages() -> u64 {
    let f = FRAMES.lock();
    f.free[..f.n].iter().map(|r| r.pages).sum()
}

/// `pages` physically contiguous frames aligned to `align` bytes (power of
/// two, at least 4096). Returns the physical address. Contents undefined.
pub fn alloc_frames(pages: u64, align: u64) -> Option<u64> {
    let mut f = FRAMES.lock();
    let Frames { free, n, .. } = &mut *f;
    Frames::take(free, n, pages, align.max(PAGE))
}

/// Like `alloc_frames`, but the whole block lies below `limit` (for
/// devices that can only address part of memory, e.g. 32-bit DMA).
pub fn alloc_frames_below(pages: u64, align: u64, limit: u64) -> Option<u64> {
    let align = align.max(PAGE);
    let mut f = FRAMES.lock();
    for i in 0..f.n {
        let r = f.free[i];
        let r_end = r.base + r.pages * PAGE;
        let start = (r.base + align - 1) & !(align - 1);
        let end = start + pages * PAGE;
        if end > limit || end > r_end {
            continue;
        }
        // Remove the range, then give back what lies either side.
        let last = f.n - 1;
        f.free[i] = f.free[last];
        f.n -= 1;
        f.add(r.base, (start - r.base) / PAGE);
        f.add(end, (r_end - end) / PAGE);
        return Some(start);
    }
    None
}

pub fn free_frames(phys: u64, pages: u64) {
    FRAMES.lock().add(phys, pages);
}

/// One page below 1 MiB (for the SMP start-up trampoline).
pub fn alloc_low_page() -> Option<u64> {
    let mut f = FRAMES.lock();
    let Frames { low, nlow, .. } = &mut *f;
    Frames::take(low, nlow, 1, PAGE)
}

/// A zeroed, physically contiguous, cache-coherent buffer for devices.
#[derive(Clone, Copy, Debug)]
pub struct Dma {
    pub virt: u64,
    pub phys: u64,
    pub len: u64,
}

impl Dma {
    pub fn as_ptr<T>(&self) -> *mut T {
        self.virt as *mut T
    }
}

pub fn dma_alloc(bytes: u64, align: u64) -> Option<Dma> {
    let pages = bytes.div_ceil(PAGE);
    let phys = alloc_frames(pages, align)?;
    let virt = phys_to_virt(phys);
    unsafe { core::ptr::write_bytes(virt as *mut u8, 0, (pages * PAGE) as usize) };
    Some(Dma { virt, phys, len: pages * PAGE })
}

pub fn dma_free(d: Dma) {
    free_frames(d.phys, d.len / PAGE);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cache {
    WriteBack,
    WriteCombining,
    Uncached,
}

const P: u64 = 1;
const W: u64 = 2;
const PWT: u64 = 1 << 3;
const PCD: u64 = 1 << 4;
const PS: u64 = 1 << 7;
const ADDR: u64 = 0x000f_ffff_ffff_f000;

/// map_mmio users per 2 MiB page (phys >> 21 -> count).
static MAP_LOCK: SpinLock<BTreeMap<u64, u32>> = SpinLock::new(BTreeMap::new());

fn next_table(t: u64, i: u64) -> u64 {
    let e = (phys_to_virt(t) + i * 8) as *mut u64;
    unsafe {
        if *e & P != 0 {
            return *e & ADDR;
        }
        let n = alloc_frames(1, PAGE).expect("out of memory for page tables");
        core::ptr::write_bytes(phys_to_virt(n) as *mut u8, 0, PAGE as usize);
        *e = n | P | W;
        n
    }
}

/// Map device memory and return its kernel virtual address. Safe to call
/// again for an overlapping range (the later cache type wins).
pub fn map_mmio(phys: u64, len: u64, cache: Cache) -> u64 {
    let flags = match cache {
        Cache::WriteBack => 0,
        Cache::WriteCombining => PWT,
        Cache::Uncached => PWT | PCD,
    };
    let mut refs = MAP_LOCK.lock();
    let pml4 = arch::cr3() & ADDR;
    let mut a = phys & !0x1f_ffff;
    let end = (phys + len + 0x1f_ffff) & !0x1f_ffff;
    while a < end {
        *refs.entry(a >> 21).or_insert(0) += 1;
        let v = phys_to_virt(a);
        let pdpt = next_table(pml4, v >> 39 & 511);
        let pd = next_table(pdpt, v >> 30 & 511);
        unsafe {
            *((phys_to_virt(pd) + (v >> 21 & 511) * 8) as *mut u64) = a | P | W | PS | flags;
            core::arch::asm!("invlpg [{}]", in(reg) v);
        }
        a += 0x20_0000;
    }
    phys_to_virt(phys)
}

/// Undo one `map_mmio(phys, len, _)`. A 2 MiB page whose last user is gone
/// goes back to what the loader left: uncached below 4 GiB, unmapped above.
/// Other CPUs are flushed before this returns. Call with no spin lock held.
pub fn unmap_mmio(virt: u64, len: u64) {
    let phys = virt - PHYS_OFFSET;
    let mut changed = false;
    {
        let mut refs = MAP_LOCK.lock();
        let pml4 = arch::cr3() & ADDR;
        let mut a = phys & !0x1f_ffff;
        let end = (phys + len.max(1) + 0x1f_ffff) & !0x1f_ffff;
        while a < end {
            let k = a >> 21;
            let last = match refs.get_mut(&k) {
                Some(c) if *c > 1 => {
                    *c -= 1;
                    false
                }
                Some(_) => {
                    refs.remove(&k);
                    true
                }
                None => false, // never mapped through map_mmio: leave it
            };
            if last {
                let v = phys_to_virt(a);
                let pdpt = next_table(pml4, v >> 39 & 511);
                let pd = next_table(pdpt, v >> 30 & 511);
                let new = if a < 0x1_0000_0000 { a | P | W | PS | PWT | PCD } else { 0 };
                unsafe {
                    *((phys_to_virt(pd) + (v >> 21 & 511) * 8) as *mut u64) = new;
                    core::arch::asm!("invlpg [{}]", in(reg) v);
                }
                changed = true;
            }
            a += 0x20_0000;
        }
    }
    if changed {
        crate::sched::tlb_shootdown(0);
    }
}

static KERNEL_PML4: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Drop the loader's identity map so the lower half is free for processes,
/// and give every upper-half slot a table so all address spaces share the
/// kernel half forever (they copy these 256 entries once).
pub fn drop_identity_map() {
    let root = arch::cr3() & ADDR;
    let pml4 = phys_to_virt(root) as *mut u64;
    unsafe {
        for i in 0..256 {
            *pml4.add(i) = 0;
        }
        for i in 256..512 {
            if *pml4.add(i) & P == 0 {
                let t = alloc_frames(1, PAGE).expect("no memory for kernel page tables");
                core::ptr::write_bytes(phys_to_virt(t) as *mut u8, 0, PAGE as usize);
                *pml4.add(i) = t | P | W;
            }
        }
        arch::set_cr3(arch::cr3());
    }
    KERNEL_PML4.store(root, core::sync::atomic::Ordering::Relaxed);
}

/// Physical address of the kernel's own PML4 (no user half).
pub fn kernel_pml4() -> u64 {
    KERNEL_PML4.load(core::sync::atomic::Ordering::Relaxed)
}
