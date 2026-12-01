//! Kernel heap: a first-fit free-list allocator over one contiguous block
//! of frames taken at start-up. Guarded by a spin lock.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;

struct Free {
    size: usize,
    next: *mut Free,
}

pub struct Heap {
    head: core::cell::UnsafeCell<*mut Free>,
    total: core::cell::UnsafeCell<usize>,
}
unsafe impl Sync for Heap {}

#[global_allocator]
pub static HEAP: Heap = Heap { head: core::cell::UnsafeCell::new(null_mut()), total: core::cell::UnsafeCell::new(0) };

const MIN: usize = 16;

impl Heap {
    pub unsafe fn init(&self, base: *mut u8, size: usize) {
        unsafe {
            let f = base as *mut Free;
            (*f).size = size;
            (*f).next = null_mut();
            *self.head.get() = f;
            *self.total.get() = size;
        }
    }
    pub fn total(&self) -> usize {
        unsafe { *self.total.get() }
    }
}

fn round(l: &Layout) -> (usize, usize) {
    let size = (l.size().max(MIN) + 15) & !15;
    (size, l.align().max(16))
}

impl Heap {
    unsafe fn alloc_inner(&self, l: Layout) -> *mut u8 {
        let (size, align) = round(&l);
        unsafe {
            let mut prev: *mut *mut Free = self.head.get();
            let mut cur = *prev;
            while !cur.is_null() {
                let start = cur as usize;
                let aligned = (start + align - 1) & !(align - 1);
                let pad = aligned - start;
                // Padding in front must itself be a usable free block (or zero).
                if (pad == 0 || pad >= MIN) && (*cur).size >= pad + size {
                    let rest = (*cur).size - pad - size;
                    let next = (*cur).next;
                    let mut link = next;
                    if rest >= MIN {
                        let r = (aligned + size) as *mut Free;
                        (*r).size = rest;
                        (*r).next = next;
                        link = r;
                    }
                    if pad > 0 {
                        (*cur).size = pad;
                        (*cur).next = link;
                    } else {
                        *prev = link;
                    }
                    // A sliver smaller than MIN left at the end is not tracked.
                    return aligned as *mut u8;
                }
                prev = &mut (*cur).next;
                cur = *prev;
            }
            null_mut()
        }
    }

    unsafe fn dealloc_inner(&self, p: *mut u8, l: Layout) {
        let (size, _) = round(&l);
        unsafe {
            // Insert sorted by address and merge with neighbours.
            let f = p as *mut Free;
            (*f).size = size;
            let mut prev: *mut Free = null_mut();
            let mut cur = *self.head.get();
            while !cur.is_null() && (cur as usize) < (f as usize) {
                prev = cur;
                cur = (*cur).next;
            }
            (*f).next = cur;
            if !cur.is_null() && f as usize + (*f).size == cur as usize {
                (*f).size += (*cur).size;
                (*f).next = (*cur).next;
            }
            if prev.is_null() {
                *self.head.get() = f;
            } else {
                (*prev).next = f;
                if prev as usize + (*prev).size == f as usize {
                    (*prev).size += (*f).size;
                    (*prev).next = (*f).next;
                }
            }
        }
    }
}

static LOCK: crate::kapi::sync::SpinLock<()> = crate::kapi::sync::SpinLock::new(());

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _g = LOCK.lock();
        unsafe { self.alloc_inner(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let _g = LOCK.lock();
        unsafe { self.dealloc_inner(p, l) }
    }
}
