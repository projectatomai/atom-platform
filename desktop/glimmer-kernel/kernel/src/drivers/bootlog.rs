//! Save the kernel log as `\EFI\GLIMMER\log.txt` on the boot USB stick,
//! or, with no stick, on the internal ESP Glimmer booted from: once when the
//! drivers are up, then every few seconds while it grows, so a later hang
//! still leaves most of the log on disk. When the log says the machine is
//! about to restart (panic, fatal exception, boot deadline), it is saved
//! again right away, from this thread on another CPU.

use crate::kapi::{console, serial};
use crate::log;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const PATH: &str = "/EFI/GLIMMER/log.txt";
const EVERY_MS: u64 = 5_000;
/// How often the writer looks for a restart notice in the log.
const CHECK_MS: u64 = 250;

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
    let Some(v) = crate::drivers::storage::boot_stick().or_else(crate::drivers::storage::boot_esp) else {
        log!("bootlog: no boot USB stick and no ESP with \\EFI\\GLIMMER-OS\\glimmer.efi; log stays in memory");
        return String::from("Boot log: no boot disk found");
    };
    log!("bootlog: saving the log to {}:\\EFI\\GLIMMER\\log.txt every {} s", v, EVERY_MS / 1000);
    *VOLUME.lock() = Some(v.clone());
    save();
    // A thread of its own, so a driver that hangs the boot flow later
    // (with interrupts on) still gets its last lines onto the stick.
    crate::sched::spawn("bootlog", saver, 0);
    if option_env!("GLIMMER_TEST_PANIC").is_some() {
        crate::sched::spawn("panic-test", |_| {
            crate::sched::sleep_ms(12_000);
            panic!("GLIMMER_TEST_PANIC: test panic");
        }, 0);
    }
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

/// Does the end of the log say the machine is about to restart?
fn restart_noticed() -> Option<usize> {
    let _g = serial::LOG_LOCK.lock();
    console::with_all(|b| {
        let tail = &b[b.len().saturating_sub(300)..];
        tail.windows(10).any(|w| w == b"restarting").then_some(b.len())
    })
}

fn saver(_: usize) {
    let mut waited = 0;
    let mut saved_restart_at = 0;
    loop {
        crate::sched::sleep_ms(CHECK_MS);
        waited += CHECK_MS;
        if let Some(len) = restart_noticed() {
            if len != saved_restart_at {
                saved_restart_at = len;
                save();
                waited = 0;
                continue;
            }
        }
        if waited >= EVERY_MS {
            waited = 0;
            save();
        }
    }
}
