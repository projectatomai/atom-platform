//! Save the kernel log to the boot USB stick as `\EFI\GLIMMER\log.txt`:
//! once when the drivers are up, then every few seconds while it grows, so
//! a later hang still leaves most of the log on the stick.

use crate::kapi::{console, serial};
use crate::log;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const PATH: &str = "/EFI/GLIMMER/log.txt";
const EVERY_MS: u64 = 5_000;

static VOLUME: crate::drivers::hal::Spin<Option<String>> = crate::drivers::hal::Spin::new(None);
static LAST_LEN: AtomicUsize = AtomicUsize::new(0);
static WRITES: AtomicU64 = AtomicU64::new(0);
static BUSY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn snapshot() -> Vec<u8> {
    let _g = serial::LOG_LOCK.lock();
    console::with_all(|b| b.to_vec())
}

/// Pick the boot stick and write the log the first time. Returns a status line.
pub fn init() -> String {
    let Some(v) = crate::drivers::storage::boot_stick() else {
        log!("bootlog: no boot USB stick with \\EFI\\BOOT\\BOOTX64.EFI; log stays in memory");
        return String::from("Boot log: no USB boot stick");
    };
    log!("bootlog: saving the log to {}:\\EFI\\GLIMMER\\log.txt every {} s", v, EVERY_MS / 1000);
    *VOLUME.lock() = Some(v.clone());
    save();
    // A thread of its own, so a driver that hangs the boot flow later
    // (with interrupts on) still gets its last lines onto the stick.
    crate::sched::spawn("bootlog", saver, 0);
    format!("Boot log: {}:\\EFI\\GLIMMER\\log.txt", v)
}

/// Write the whole log now if it changed since the last write.
pub fn save() -> bool {
    let Some(v) = VOLUME.lock().clone() else { return false };
    if BUSY.swap(true, Ordering::Acquire) {
        return false;
    }
    let data = snapshot();
    let ok = if data.len() == LAST_LEN.load(Ordering::Relaxed) {
        true
    } else {
        match crate::drivers::storage::write_file(&format!("{}:{}", v, PATH), &data) {
            Ok(()) => {
                LAST_LEN.store(data.len(), Ordering::Relaxed);
                let n = WRITES.fetch_add(1, Ordering::Relaxed) + 1;
                if n == 1 {
                    log!("bootlog: wrote {} bytes to {}:{}", data.len(), v, PATH);
                }
                true
            }
            Err(e) => {
                log!("bootlog: write to {}:{} failed: {}", v, PATH, e);
                false
            }
        }
    };
    BUSY.store(false, Ordering::Release);
    ok
}

fn saver(_: usize) {
    loop {
        crate::sched::sleep_ms(EVERY_MS);
        save();
    }
}
