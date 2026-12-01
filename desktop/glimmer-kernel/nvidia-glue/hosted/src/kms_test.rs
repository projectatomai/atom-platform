//! Loads the display core (nv-modeset-kernel.o) on the glue: Linux's
//! nvkms_init sequence, `nvKmsModuleLoad` under nvkms_lock, then the kapi
//! table the compositor will use. Also checks NVKMS timer semantics.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

type TimerProc = Option<unsafe extern "C" fn(*mut c_void, u32)>;
unsafe extern "C" {
    fn nvkms_alloc_timer(p: TimerProc, data: *mut c_void, data_u32: u32, usec: u64) -> *mut c_void;
    fn nvkms_alloc_timer_with_ref_ptr(p: TimerProc, r: *mut c_void, data_u32: u32, usec: u64) -> u8;
    fn nvkms_free_timer(t: *mut c_void);
    fn nvkms_alloc_ref_ptr(ptr: *mut c_void) -> *mut c_void;
    fn nvkms_free_ref_ptr(r: *mut c_void);
}

static FIRED: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" fn on_timer(_data: *mut c_void, data_u32: u32) {
    FIRED.fetch_add(data_u32, Relaxed);
}

/// A plain timer fires once from poll; a ref_ptr timer whose object was
/// freed before it fired does not.
fn timers() -> bool {
    unsafe {
        let t = nvkms_alloc_timer(Some(on_timer), std::ptr::null_mut(), 1, 0);
        let r = nvkms_alloc_ref_ptr(1 as *mut c_void);
        let live = nvkms_alloc_ref_ptr(2 as *mut c_void);
        nvkms_alloc_timer_with_ref_ptr(Some(on_timer), r, 10, 0);
        nvkms_alloc_timer_with_ref_ptr(Some(on_timer), live, 100, 1000);
        nvkms_free_ref_ptr(r);
        std::thread::sleep(std::time::Duration::from_millis(2));
        nvidia_glue::driver::poll();
        nvkms_free_timer(t);
        nvkms_free_ref_ptr(live);
    }
    let fired = FIRED.load(Relaxed);
    println!("nvkms timers: fired {fired} (expect 101)");
    fired == 101
}

pub fn run() {
    let t = std::time::Instant::now();
    let loaded = nvidia_glue::kms::load();
    println!("kms::load (nvKmsModuleLoad) -> {loaded} in {:?}", t.elapsed());
    let table = nvidia_glue::kms::kapi_functions();
    println!("kms::kapi_functions -> {}", if table.is_some() { "table" } else { "none" });
    if let Some(t) = table {
        // No GPU is registered in the hosted test.
        let n = t.enumerateGpus.map(|f| unsafe { f(None) });
        println!("kapi enumerateGpus -> {n:?}");
    }
    let timers_ok = timers();
    let missing = nvidia_glue::log::unimplemented_called();
    let kms: Vec<_> = missing.iter().filter(|n| n.starts_with("nvkms_")).collect();
    println!("placeholders called: {} {:?} (nvkms_*: {})", missing.len(), missing, kms.len());
    if !loaded || !timers_ok || !kms.is_empty() {
        std::process::exit(1);
    }
}
