//! Render Glimmer on the host with scripted input and save screenshots.
//!   cargo run --release --features std --example shots -- OUT_DIR [W H]

use glimmer_ui::input::{Event, Key, Mods};
use glimmer_ui::{boot, Clock, Machine};
use std::io::Write;

fn save(d: &glimmer_ui::wm::Desktop, path: &str) {
    let cv = &d.screen;
    let mut f = std::fs::File::create(path).unwrap();
    write!(f, "P6\n{} {}\n255\n", cv.w, cv.h).unwrap();
    let mut buf = Vec::with_capacity((cv.w * cv.h * 3) as usize);
    for p in &cv.px {
        buf.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    f.write_all(&buf).unwrap();
}

fn sample_log(f: &mut dyn FnMut(&[u8])) {
    let mut s = String::new();
    for i in 0..120u32 {
        let t = 40 + i * 9;
        match i % 6 {
            0 => s += &format!("[{:>7}] nvidia: 10de:2684 NVIDIA GeForce RTX 4090 BAR0 0xfb000000 (step {})\n", t, i),
            1 => s += &format!("[{:>7}] NVRM: RmInitAdapter: GSP firmware load, attempt {}; this line is long on purpose so it wraps onto a second row of the view to show how wrapped lines read\n", t, i),
            2 => s += &format!("[{:>7}] usb: xhci 0c:00.3 port {} connected\n", t, i % 8),
            3 => s += &format!("[{:>7}] storage: nvme0 namespace 1, 1907729 MiB\n", t),
            4 => s += &format!("[{:>7}] sched: {} threads\n", t, i / 6 + 3),
            _ => s += &format!("[{:>7}] ui: frame {}\n", t, i),
        }
    }
    f(s.as_bytes());
}

fn sample_status() -> Vec<String> {
    vec!["NVIDIA: 1 GPU(s), resource manager failed: GSP did not answer (timed out)".into(), "USB: 2 controllers".into()]
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).cloned().unwrap_or_else(|| "shots".into());
    let w: i32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1920);
    let h: i32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1200);
    std::fs::create_dir_all(&out).unwrap();
    let machine = Machine {
        name: "Gojira".into(),
        cpu: "AMD Ryzen 9 7950X 16-Core Processor".into(),
        memory_mib: 65536,
        display: format!("{} x {}", w, h),
        firmware: "American Megatrends".into(),
        secure_boot: "on".into(),
        gpu: vec!["NVIDIA GeForce RTX 4090 (AD102)".into(), "Driver: identified, not yet initialized".into()],
        devices: vec![
            "00:00.0  1022:14d8  AMD host bridge".into(),
            "01:00.0  10de:2684  NVIDIA display".into(),
            "02:00.0  144d:a80c  Samsung NVMe storage".into(),
            "0c:00.3  1022:15b6  AMD USB".into(),
        ],
        device_key: "3F9A 21C7 8B04 D55E".into(),
        kernel: "Glimmer kernel 0.1, no Linux underneath".into(),
        log: Some(glimmer_ui::LogSource { read: sample_log, status: sample_status }),
    };
    let clock = Clock::from_utc(2026, 12, 1, 22, 21, 0);
    let mut d = boot(w, h, machine, clock);
    let mods = Mods::default();
    let mut n = 0;
    let mut shot = |d: &mut glimmer_ui::wm::Desktop, name: &str| {
        d.render();
        n += 1;
        save(d, &format!("{}/{:02}-{}.ppm", out, n, name));
    };
    let click = |d: &mut glimmer_ui::wm::Desktop, x: i32, y: i32| {
        d.handle(Event::MouseTo { x, y });
        d.render();
        d.handle(Event::Button { button: 0, down: true });
        d.handle(Event::Button { button: 0, down: false });
        d.render();
    };
    let typ = |d: &mut glimmer_ui::wm::Desktop, s: &str| {
        for c in s.chars() {
            d.handle(Event::Key { key: Key::Char(c), mods });
        }
    };
    d.handle(Event::MouseTo { x: 1500, y: 900 });
    shot(&mut d, "today");
    d.handle(Event::Key { key: Key::Char('2'), mods });
    d.handle(Event::MouseTo { x: 1000, y: 420 });
    shot(&mut d, "community");
    d.handle(Event::Key { key: Key::Char('3'), mods });
    typ(&mut d, "I can't get started on my essay");
    d.handle(Event::Key { key: Key::Enter, mods });
    shot(&mut d, "coach");
    d.handle(Event::Key { key: Key::Escape, mods });
    d.handle(Event::Key { key: Key::Char('5'), mods });
    shot(&mut d, "plan");
    d.handle(Event::Key { key: Key::Char('7'), mods });
    shot(&mut d, "insights");
    d.handle(Event::Key { key: Key::Char('9'), mods });
    shot(&mut d, "habits");
    // Log a moment sheet (toolbar +), typed text and a mood.
    click(&mut d, 440, 41);
    typ(&mut d, "Finished the first draft");
    shot(&mut d, "log-moment");
    d.handle(Event::Key { key: Key::Enter, mods });
    // Energy sheet.
    click(&mut d, 372, 41);
    shot(&mut d, "energy");
    d.handle(Event::Key { key: Key::Char('4'), mods });
    // Settings via the sidebar foot, then About this machine (a movable window).
    click(&mut d, 150, h - 55);
    shot(&mut d, "settings");
    d.handle(Event::Key { key: Key::End, mods });
    // Boot log: F2, then only NVIDIA lines.
    d.handle(Event::Key { key: Key::F(2), mods });
    shot(&mut d, "boot-log");
    d.handle(Event::Key { key: Key::Char('n'), mods });
    shot(&mut d, "boot-log-nvidia");
    d.handle(Event::Key { key: Key::F(2), mods });
    let _ = std::fs::write(format!("{}/done", out), "");
    let _ = (&mut d, click);
}
