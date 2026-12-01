//! Glimmer's interface on our kernel.
//!
//! The interface itself (compositor, windows, text, the Glimmer app and
//! the boot log view) is the `glimmer-ui` crate in `desktop/glimmer-ui`.
//! This module connects it to the machine: the framebuffer, the real-time
//! clock, and input. `draw` paints the first frame; then a kernel thread
//! runs the interface at up to 100 frames a second, copying only what changed.
//!
//! Input: USB keyboards and mice from the drivers (usb.rs), plus the i8042
//! PS/2 controller where a machine or VM has one (ps2.rs).

pub mod fb;
mod ps2;
mod rtc;
mod usb;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use fb::Fb;
use glimmer_ui::input::Event;
use glimmer_ui::wm::Desktop;

pub struct Facts {
    pub cpu: String,
    pub memory_mib: u64,
    pub display: String,
    pub firmware: String,
    pub secure_boot: String,
    pub gpu: Vec<String>,
    pub devices: Vec<String>,
}

struct Running {
    desk: Desktop,
    fb: Fb,
    input: ps2::Ps2,
    usb: usb::Usb,
}

/// Start Glimmer: paint the first frame into `fb.back` (the caller presents
/// it) and start the interface thread.
pub fn draw(fb: &mut Fb, f: &Facts) {
    let machine = glimmer_ui::Machine {
        name: String::from("This computer"),
        cpu: f.cpu.clone(),
        memory_mib: f.memory_mib,
        display: f.display.clone(),
        firmware: f.firmware.clone(),
        secure_boot: f.secure_boot.clone(),
        gpu: f.gpu.clone(),
        devices: f.devices.clone(),
        // No device key exists yet: it is made at install time (TPM-sealed where present).
        device_key: String::new(),
        kernel: alloc::format!("Glimmer kernel {}, no Linux underneath", env!("CARGO_PKG_VERSION")),
        log: Some(glimmer_ui::LogSource { read: read_log, status: driver_status }),
    };
    let clock = rtc::read();
    let local = glimmer_ui::Zone::NewYork.local(clock);
    crate::log!("ui: clock {} {} {} (America/New_York)", local.date(), local.time(), local.ampm());
    let mut desk = glimmer_ui::boot(fb.w as i32, fb.h as i32, machine, clock);
    let t0 = crate::kapi::time::now_ns();
    desk.render();
    fb.back.copy_from_slice(&desk.screen.px);
    crate::log!("ui: first frame in {} ms", (crate::kapi::time::now_ns() - t0) / 1_000_000);
    let input = ps2::Ps2::init();
    crate::log!("ui: input {}", input.describe());
    let run = Box::new(Running { desk, fb: fb.twin(), input, usb: usb::Usb::default() });
    crate::sched::spawn("glimmer-ui", run_loop, Box::into_raw(run) as usize);
}

/// Bytes of the newest log text the boot log view reads (twice a second while open).
const LOG_TAIL: usize = 256 << 10;

/// The newest part of the boot log, for Settings > Boot log and F2. Copied
/// out under the log lock into a buffer allocated beforehand, so nothing
/// allocates or logs while the lock is held.
fn read_log(f: &mut dyn FnMut(&[u8])) {
    let mut buf = alloc::vec![0u8; LOG_TAIL];
    let n = {
        let _g = crate::kapi::serial::LOG_LOCK.lock();
        crate::kapi::console::with_all(|all| {
            let tail = &all[all.len().saturating_sub(LOG_TAIL)..];
            buf[..tail.len()].copy_from_slice(tail);
            tail.len()
        })
    };
    f(&buf[..n]);
}

fn driver_status() -> Vec<String> {
    crate::drivers::STATUS.lock().clone()
}

fn run_loop(arg: usize) {
    let run = unsafe { &mut *(arg as *mut Running) };
    let mut last = crate::kapi::time::now_ns();
    let mut events: Vec<Event> = Vec::new();
    loop {
        run.usb.poll(&mut events);
        run.input.poll(&mut events);
        let now = crate::kapi::time::now_ns();
        let ms = ((now - last) / 1_000_000) as u32;
        if ms > 0 {
            last += ms as u64 * 1_000_000;
            events.push(Event::Tick { ms });
        }
        // Input is never logged: what people type stays private.
        for e in events.drain(..) {
            run.desk.handle(e);
        }
        if let Some(r) = run.desk.render() {
            run.fb.present_from(&run.desk.screen.px, r);
        }
        crate::sched::sleep_ms(10);
    }
}
