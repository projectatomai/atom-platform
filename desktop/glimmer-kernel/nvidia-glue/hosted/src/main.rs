//! nvidia-glue as a Linux program: the same glue and the same NVIDIA cores
//! the Glimmer kernel links, run on a host Host so the OS layer can be
//! tested without booting. No GPU is touched (PCI reads say "no device").

mod privileged;

use nvidia_glue::{Cache, Host, PciAddr, PhysBlock};
use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

struct Hosted {
    start: Instant,
}

static WAKE: AtomicBool = AtomicBool::new(false);

impl Host for Hosted {
    fn log(&self, line: &str) {
        eprintln!("{line}");
    }
    fn alloc_contig(&self, pages: usize, _below_4g: bool) -> Option<PhysBlock> {
        let l = Layout::from_size_align(pages * 4096, 4096).ok()?;
        let p = unsafe { alloc_zeroed(l) };
        (!p.is_null()).then(|| PhysBlock { virt: p, phys: p as u64 })
    }
    fn free_contig(&self, block: PhysBlock, pages: usize) {
        unsafe { dealloc(block.virt, Layout::from_size_align_unchecked(pages * 4096, 4096)) }
    }
    fn virt_to_phys(&self, virt: *const u8) -> u64 {
        virt as u64
    }
    fn map_phys(&self, phys: u64, size: u64, cache: Cache) -> *mut u8 {
        eprintln!("hosted: map_phys({phys:#x}, {size:#x}, {cache:?}) refused");
        std::ptr::null_mut()
    }
    fn unmap_phys(&self, _virt: *mut u8, _size: u64) {}
    fn pci_present(&self, _a: PciAddr) -> bool {
        false
    }
    fn pci_read(&self, _a: PciAddr, _off: u16, _w: u8) -> u32 {
        !0
    }
    fn pci_write(&self, _a: PciAddr, _off: u16, _w: u8, _v: u32) {}
    fn port_read(&self, _p: u16, _w: u8) -> u32 {
        !0
    }
    fn port_write(&self, _p: u16, _w: u8, _v: u32) {}
    fn now_ns(&self) -> u64 {
        self.start.elapsed().as_nanos() as u64
    }
    fn wall_ns(&self) -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64
    }
    fn delay_us(&self, us: u64) {
        let end = Instant::now() + std::time::Duration::from_micros(us);
        while Instant::now() < end {
            std::hint::spin_loop();
        }
    }
    fn relax(&self) {
        std::thread::yield_now();
    }
    fn sleep_us(&self, us: u64) {
        std::thread::sleep(std::time::Duration::from_micros(us));
    }
    fn irq_save(&self) -> usize {
        0
    }
    fn irq_restore(&self, _saved: usize) {}
    fn random(&self, buf: &mut [u8]) {
        let mut x = self.now_ns() | 1;
        for b in buf {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
    }
    fn flush_caches(&self) {}
    fn wake_poll(&self, _in_ns: u64) {
        WAKE.store(true, Ordering::Relaxed);
    }
    fn request_irq(&self, _d: PciAddr, _h: nvidia_glue::host::IrqHandler, _a: *mut c_void) -> Option<u32> {
        None
    }
    fn free_irq(&self, _irq: u32) {}
    fn firmware(&self, name: &str) -> Option<&'static [u8]> {
        let dir = std::env::var("NV_FIRMWARE_DIR").ok()?;
        let data = std::fs::read(format!("{dir}/{name}")).ok()?;
        Some(Box::leak(data.into_boxed_slice()))
    }
}

fn main() {
    privileged::install();
    let host: &'static Hosted = Box::leak(Box::new(Hosted { start: Instant::now() }));
    nvidia_glue::install(host);
    if std::env::var("NV_DEBUG").is_ok() {
        nvidia_glue::nv::print::set_level(0);
    }
    let t = Instant::now();
    let r = nvidia_glue::driver::init();
    println!("driver::init -> {r:?} in {:?}", t.elapsed());
    { #[path = "kms_test.rs"] mod kms_test; kms_test::run(); }
    { #[path = "rmapi_test.rs"] mod rmapi_test; rmapi_test::run(); rmapi_test::run_uvm(); }
    let ran = nvidia_glue::driver::poll();
    println!("poll ran {ran} deferred items");
    let missing = nvidia_glue::log::unimplemented_called();
    println!("placeholders called: {} {:?}", missing.len(), missing);
    std::process::exit(if r.is_ok() { 0 } else { 1 });
}
