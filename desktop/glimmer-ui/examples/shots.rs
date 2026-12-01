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
    };
    let clock = Clock { hour: 17, minute: 4, second: 0, weekday: 2, month: 12, day: 1 };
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
    shot(&mut d, "welcome");
    d.handle(Event::Key { key: Key::Enter, mods });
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
    let _ = std::fs::write(format!("{}/done", out), "");
    std::mem::drop(typ);
    let _ = (&mut d, click);
}
