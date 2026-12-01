//! A process address space: the lower half of its own PML4 (the upper half
//! is shared with the kernel), 4 KiB pages, and a set of reserved ranges.

use crate::kapi::mem::{self, phys_to_virt, PAGE};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

const P: u64 = 1;
const W: u64 = 2;
const U: u64 = 4;
const PWT: u64 = 1 << 3;
const PCD: u64 = 1 << 4;
/// Software bit: the frame belongs to this mapping and is freed on unmap.
const OWNED: u64 = 1 << 9;
const NX: u64 = 1 << 63;
const ADDR: u64 = 0x000f_ffff_ffff_f000;

pub const USER_END: u64 = 0x0000_7fff_ffff_f000;
pub const MMAP_BASE: u64 = 0x0000_7e00_0000_0000;

pub const PROT_READ: u32 = 1;
pub const PROT_WRITE: u32 = 2;
pub const PROT_EXEC: u32 = 4;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cache {
    WriteBack,
    WriteCombining,
    Uncached,
}

pub struct AddressSpace {
    pub pml4: u64,
    /// Reserved ranges: start -> end (page aligned, non-overlapping).
    ranges: BTreeMap<u64, u64>,
    pub brk_start: u64,
    pub brk_end: u64,
    /// Frames unmapped but not yet freed: other CPUs may still hold TLB
    /// entries for them until the caller's shootdown.
    freed: Vec<u64>,
}

fn up(x: u64) -> u64 {
    (x + PAGE - 1) & !(PAGE - 1)
}
fn down(x: u64) -> u64 {
    x & !(PAGE - 1)
}

fn flags(prot: u32, cache: Cache) -> u64 {
    let mut f = P | U;
    if prot & PROT_WRITE != 0 {
        f |= W;
    }
    if prot & PROT_EXEC == 0 && crate::arch::user::nx_enabled() {
        f |= NX;
    }
    f | match cache {
        Cache::WriteBack => 0,
        Cache::WriteCombining => PWT,
        Cache::Uncached => PWT | PCD,
    }
}

impl AddressSpace {
    pub fn new() -> Option<AddressSpace> {
        let pml4 = mem::alloc_frames(1, PAGE)?;
        unsafe {
            let dst = phys_to_virt(pml4) as *mut u64;
            let src = phys_to_virt(mem::kernel_pml4()) as *const u64;
            core::ptr::write_bytes(dst, 0, 256);
            core::ptr::copy_nonoverlapping(src.add(256), dst.add(256), 256);
        }
        Some(AddressSpace { pml4, ranges: BTreeMap::new(), brk_start: 0, brk_end: 0, freed: Vec::new() })
    }

    /// Page-table entry for `va`, creating tables if asked.
    fn pte(&mut self, va: u64, create: bool) -> Option<*mut u64> {
        let mut t = self.pml4;
        for shift in [39u64, 30, 21] {
            let e = (phys_to_virt(t) + (va >> shift & 511) * 8) as *mut u64;
            unsafe {
                if *e & P == 0 {
                    if !create {
                        return None;
                    }
                    let n = mem::alloc_frames(1, PAGE)?;
                    core::ptr::write_bytes(phys_to_virt(n) as *mut u8, 0, PAGE as usize);
                    *e = n | P | W | U;
                }
                t = *e & ADDR;
            }
        }
        Some((phys_to_virt(t) + (va >> 12 & 511) * 8) as *mut u64)
    }

    /// Physical address behind a user virtual address, if mapped.
    pub fn translate(&mut self, va: u64) -> Option<u64> {
        if va >= USER_END {
            return None;
        }
        let e = unsafe { *self.pte(va, false)? };
        if e & P == 0 { None } else { Some((e & ADDR) | (va & 0xfff)) }
    }

    fn reserved(&self, start: u64, end: u64) -> bool {
        self.ranges.range(..end).next_back().is_some_and(|(_, e)| *e > start)
    }

    fn reserve(&mut self, start: u64, end: u64) {
        self.release(start, end);
        self.ranges.insert(start, end);
    }

    fn release(&mut self, start: u64, end: u64) {
        let hits: alloc::vec::Vec<(u64, u64)> =
            self.ranges.range(..end).filter(|(_, e)| **e > start).map(|(s, e)| (*s, *e)).collect();
        for (s, e) in hits {
            self.ranges.remove(&s);
            if s < start {
                self.ranges.insert(s, start);
            }
            if e > end {
                self.ranges.insert(end, e);
            }
        }
    }

    /// Lowest free gap of `len` bytes at or above `from`.
    fn find_gap(&self, from: u64, len: u64) -> Option<u64> {
        let mut at = from;
        for (&s, &e) in self.ranges.range(..) {
            if e <= at {
                continue;
            }
            if s >= at + len {
                break;
            }
            at = e;
        }
        if at + len <= USER_END { Some(at) } else { None }
    }

    /// Map `len` bytes. Anonymous memory when `phys` is None (zeroed, owned
    /// frames); otherwise those physical pages. `fixed` replaces whatever is
    /// there; otherwise `addr` is a hint. Returns the address used.
    pub fn map(&mut self, addr: u64, len: u64, prot: u32, phys: Option<(u64, Cache)>, fixed: bool) -> Option<u64> {
        let len = up(len.max(1));
        let start = if fixed {
            if addr % PAGE != 0 || addr + len > USER_END {
                return None;
            }
            self.unmap(addr, len);
            addr
        } else if addr != 0 && addr % PAGE == 0 && addr + len <= USER_END && !self.reserved(addr, addr + len) {
            addr
        } else {
            self.find_gap(MMAP_BASE, len)?
        };
        let (cache, base) = match phys {
            Some((p, c)) => (c, Some(p)),
            None => (Cache::WriteBack, None),
        };
        let f = flags(prot, cache);
        let mut off = 0;
        while off < len {
            let frame = match base {
                Some(p) => p + off,
                None => {
                    let fr = mem::alloc_frames(1, PAGE)?;
                    unsafe { core::ptr::write_bytes(phys_to_virt(fr) as *mut u8, 0, PAGE as usize) };
                    fr | OWNED
                }
            };
            let e = self.pte(start + off, true)?;
            unsafe { *e = (frame & (ADDR | OWNED)) | f };
            off += PAGE;
        }
        self.reserve(start, start + len);
        Some(start)
    }

    pub fn unmap(&mut self, addr: u64, len: u64) {
        let (start, end) = (down(addr), up(addr + len));
        let mut va = start;
        while va < end {
            if let Some(e) = self.pte(va, false) {
                unsafe {
                    if *e & P != 0 {
                        if *e & OWNED != 0 {
                            self.freed.push(*e & ADDR);
                        }
                        *e = 0;
                        core::arch::asm!("invlpg [{}]", in(reg) va);
                    }
                }
            }
            va += PAGE;
        }
        self.release(start, end);
    }

    /// Frames unmapped since the last call; free them after the TLB
    /// shootdown.
    pub fn take_freed(&mut self) -> Vec<u64> {
        core::mem::take(&mut self.freed)
    }

    /// Change protection of mapped pages in the range.
    pub fn protect(&mut self, addr: u64, len: u64, prot: u32) {
        let (start, end) = (down(addr), up(addr + len));
        let mut va = start;
        while va < end {
            if let Some(e) = self.pte(va, false) {
                unsafe {
                    if *e & P != 0 {
                        let keep = *e & (ADDR | OWNED | PWT | PCD);
                        *e = keep | (flags(prot, Cache::WriteBack) & !(PWT | PCD));
                        core::arch::asm!("invlpg [{}]", in(reg) va);
                    }
                }
            }
            va += PAGE;
        }
    }

    /// Copy between kernel buffers and user memory through the direct map.
    pub fn read(&mut self, addr: u64, buf: &mut [u8]) -> bool {
        let mut done = 0;
        while done < buf.len() {
            let va = addr + done as u64;
            let Some(p) = self.translate(va) else { return false };
            let n = ((PAGE - (va & 0xfff)) as usize).min(buf.len() - done);
            unsafe { core::ptr::copy_nonoverlapping(phys_to_virt(p) as *const u8, buf[done..].as_mut_ptr(), n) };
            done += n;
        }
        true
    }
    pub fn write(&mut self, addr: u64, buf: &[u8]) -> bool {
        let mut done = 0;
        while done < buf.len() {
            let va = addr + done as u64;
            let Some(p) = self.translate(va) else { return false };
            let n = ((PAGE - (va & 0xfff)) as usize).min(buf.len() - done);
            unsafe { core::ptr::copy_nonoverlapping(buf[done..].as_ptr(), phys_to_virt(p) as *mut u8, n) };
            done += n;
        }
        true
    }

    /// Grow or shrink the heap; returns the current break.
    pub fn brk(&mut self, new_end: u64) -> u64 {
        if new_end < self.brk_start {
            return self.brk_end;
        }
        let (old_top, new_top) = (up(self.brk_end), up(new_end));
        if new_top > old_top {
            if self.reserved(old_top, new_top) || self.map(old_top, new_top - old_top, PROT_READ | PROT_WRITE, None, true).is_none() {
                return self.brk_end;
            }
        } else if new_top < old_top {
            self.unmap(new_top, old_top - new_top);
        }
        self.brk_end = new_end;
        new_end
    }

    /// Free every user page and table. The caller must not be running on it.
    pub fn destroy(&mut self) {
        fn walk(t: u64, level: u32) {
            for i in 0..512u64 {
                let e = unsafe { *((phys_to_virt(t) + i * 8) as *const u64) };
                if e & P == 0 {
                    continue;
                }
                if level == 1 {
                    if e & OWNED != 0 {
                        mem::free_frames(e & ADDR, 1);
                    }
                } else {
                    walk(e & ADDR, level - 1);
                    mem::free_frames(e & ADDR, 1);
                }
            }
        }
        for i in 0..256u64 {
            let e = unsafe { *((phys_to_virt(self.pml4) + i * 8) as *const u64) };
            if e & P != 0 {
                walk(e & ADDR, 3);
                mem::free_frames(e & ADDR, 1);
            }
        }
        mem::free_frames(self.pml4, 1);
        for f in self.freed.drain(..) {
            mem::free_frames(f, 1);
        }
        self.pml4 = 0;
        self.ranges.clear();
    }
}
