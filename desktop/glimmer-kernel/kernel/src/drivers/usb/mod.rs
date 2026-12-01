//! USB: xHCI host controllers, device enumeration, HID boot keyboards and
//! mice.
//!
//! `init` brings up every xHCI controller and enumerates what is plugged in;
//! `poll` (idle loop today, an MSI-X handler later) drains each event ring
//! and services interrupt endpoints and port changes.

pub mod hid;
pub mod hub;
pub mod keymap;
pub mod msc;
pub mod xhci;

use crate::drivers::hal::{self, PciDevice};
use crate::log;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use xhci::{Device, IntEp, Ring, XferEvt, Xhci};

/// What an interrupt IN endpoint carries.
#[derive(Clone, Copy, PartialEq)]
pub enum Role {
    Keyboard,
    Mouse,
    Hub,
}

/// The controllers. A try-lock rather than `hal::Spin`: enumeration can take
/// a while and must not run with interrupts off; a second caller (a future
/// interrupt handler) just skips its pass.
struct Controllers {
    busy: AtomicBool,
    list: UnsafeCell<Vec<Xhci>>,
}
unsafe impl Sync for Controllers {}
static CTRLS: Controllers = Controllers { busy: AtomicBool::new(false), list: UnsafeCell::new(Vec::new()) };

fn with_controllers<R>(f: impl FnOnce(&mut Vec<Xhci>) -> R) -> Option<R> {
    if CTRLS.busy.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        return None;
    }
    let r = f(unsafe { &mut *CTRLS.list.get() });
    CTRLS.busy.store(false, Ordering::Release);
    Some(r)
}

/// Like `with_controllers`, but waits for the lock (block I/O from the
/// storage layer). Never call it while already inside the USB lock.
pub fn with_controllers_wait<R>(f: impl FnOnce(&mut Vec<Xhci>) -> R) -> R {
    let mut f = Some(f);
    loop {
        if let Some(r) = with_controllers(|l| (f.take().unwrap())(l)) {
            return r;
        }
        core::hint::spin_loop();
    }
}

pub fn speed_name(s: u8) -> &'static str {
    match s {
        1 => "full-speed",
        2 => "low-speed",
        3 => "high-speed",
        4 => "SuperSpeed",
        5 => "SuperSpeed+",
        _ => "unknown-speed",
    }
}

fn role_name(d: &Device) -> String {
    let mut v: Vec<&str> = d
        .eps
        .iter()
        .map(|e| match e.role {
            Role::Keyboard => "keyboard",
            Role::Mouse => "mouse",
            Role::Hub => "hub",
        })
        .collect();
    v.dedup();
    if !d.bulk.is_empty() {
        v.push("storage");
    }
    if v.is_empty() { String::from("no driver") } else { v.join(" + ") }
}

/// Start every USB host controller. Returns status lines for the interface.
pub fn init(devices: &[PciDevice]) -> Vec<String> {
    let mut lines = Vec::new();
    for d in devices.iter().filter(|d| d.class == 0x0c && d.subclass == 0x03) {
        let at = format!("{:02x}:{:02x}.{}", d.bus, d.dev, d.func);
        match d.prog_if {
            0x30 => {}
            0x20 => {
                log!("usb: {} EHCI controller, not driven (ports routed to xHCI where possible)", at);
                continue;
            }
            0x00 | 0x10 => {
                log!("usb: {} UHCI/OHCI controller, not driven", at);
                continue;
            }
            _ => continue,
        }
        let mut hc = match Xhci::new(*d) {
            Ok(mut hc) => {
                hc.index = with_controllers_wait(|l| l.len());
                hc
            }
            Err(e) => {
                log!("usb: {} xHCI: {}", at, e);
                lines.push(format!("USB controller {}: {}", at, e));
                continue;
            }
        };
        for p in 1..=hc.max_ports {
            if hc.portsc(p) & xhci::PS_CCS != 0 {
                attach_root(&mut hc, p);
            }
        }
        lines.push(format!(
            "USB: xHCI {:x}.{:02x} ({:04x}:{:04x}), {} ports, {} device(s)",
            hc.version >> 8,
            hc.version & 0xff,
            d.vendor,
            d.device,
            hc.max_ports,
            hc.devs.len()
        ));
        for dev in &hc.devs {
            lines.push(format!("  port {}: {} {} ({})", dev.path, role_name(dev), dev.name, speed_name(dev.speed)));
        }
        with_controllers(|l| l.push(hc));
    }
    if lines.is_empty() {
        lines.push(String::from("USB: no xHCI controller"));
    }
    lines
}

/// One service pass over every controller.
pub fn poll() {
    with_controllers(|l| {
        for hc in l.iter_mut() {
            service(hc);
        }
    });
}

fn service(hc: &mut Xhci) {
    if !hc.running() {
        if !hc.halted_logged {
            hc.halted_logged = true;
            log!("usb: controller stopped (USBSTS {:#x})", hc.usbsts());
        }
        return;
    }
    hc.handle_events();
    let mut budget = 64;
    while let Some(e) = hc.xfers.pop_front() {
        on_transfer(hc, e);
        budget -= 1;
        if budget == 0 {
            break;
        }
    }
    let ports = core::mem::take(&mut hc.port_changes);
    for p in ports {
        root_port_changed(hc, p);
    }
}

// ------------------------------------------------------------ enumeration

/// Where a device sits in the tree.
pub struct Loc {
    pub root_port: u8,
    pub route: u32,
    pub tier: u8,
    pub parent: u8,
    pub parent_port: u8,
    pub speed: u8,
    pub tt: (u8, u8),
    pub path: String,
}

fn attach_root(hc: &mut Xhci, p: u8) {
    let Some(speed) = hc.reset_port(p) else {
        log!("usb: port {}: connected but did not enable (PORTSC {:#x})", p, hc.portsc(p));
        return;
    };
    let path = format!("{}", p);
    enumerate(hc, Loc { root_port: p, route: 0, tier: 1, parent: 0, parent_port: p, speed, tt: (0, 0), path });
}

fn root_port_changed(hc: &mut Xhci, p: u8) {
    if p == 0 || p > hc.max_ports {
        return;
    }
    let v = hc.ack_port(p);
    let present = hc.devs.iter().any(|d| d.parent == 0 && d.root_port == p);
    let connected = v & xhci::PS_CCS != 0;
    if present && (!connected || v & xhci::PS_CSC != 0) {
        let slot = hc.devs.iter().find(|d| d.parent == 0 && d.root_port == p).map(|d| d.slot).unwrap();
        remove_tree(hc, slot);
    }
    let present = hc.devs.iter().any(|d| d.parent == 0 && d.root_port == p);
    if connected && !present && v & xhci::PS_CSC != 0 {
        log!("usb: port {}: device connected", p);
        hal::sleep_us(50_000); // debounce
        attach_root(hc, p);
    }
}

/// Unplug: the device and everything behind it.
pub fn remove_tree(hc: &mut Xhci, slot: u8) {
    let kids: Vec<u8> = hc.devs.iter().filter(|d| d.parent == slot).map(|d| d.slot).collect();
    for k in kids {
        remove_tree(hc, k);
    }
    if let Some(d) = hc.dev(slot) {
        log!("usb: port {}: {:04x}:{:04x} {} unplugged (slot {})", d.path, d.vid, d.pid, d.name, slot);
    }
    remove_slot(hc, slot);
}

fn remove_slot(hc: &mut Xhci, slot: u8) {
    msc::detach(hc.index, slot);
    hc.disable_slot(slot);
    hc.xfers.retain(|e| e.slot != slot);
    if let Some(i) = hc.dev_index(slot) {
        let d = hc.devs.remove(i);
        hal::dma_free(d.out_ctx);
        hal::dma_free(d.in_ctx);
        hal::dma_free(d.ep0.dma);
        for e in d.eps {
            hal::dma_free(e.ring.dma);
            hal::dma_free(e.buf);
        }
        for e in d.bulk {
            hal::dma_free(e.ring.dma);
        }
    }
}

/// Give a newly reset device a slot and an address, read its descriptors,
/// configure it and start its drivers. Returns the slot.
pub fn enumerate(hc: &mut Xhci, loc: Loc) -> Option<u8> {
    let slot = match hc.enable_slot(loc.root_port) {
        Ok(s) => s,
        Err(c) => {
            log!("usb: port {}: Enable Slot failed (code {})", loc.path, c);
            return None;
        }
    };
    let mps0 = match loc.speed {
        2 => 8,
        1 | 3 => 64,
        _ => 512,
    };
    let dev = Device {
        slot,
        root_port: loc.root_port,
        route: loc.route,
        tier: loc.tier,
        parent: loc.parent,
        parent_port: loc.parent_port,
        speed: loc.speed,
        tt_slot: loc.tt.0,
        tt_port: loc.tt.1,
        path: loc.path,
        out_ctx: hc.page(),
        in_ctx: hc.page(),
        ep0: Ring::new(hc.page()),
        mps0,
        vid: 0,
        pid: 0,
        class: (0, 0, 0),
        name: String::new(),
        eps: Vec::new(),
        bulk: Vec::new(),
        max_dci: 1,
        hub: None,
        hub_usb3: false,
    };
    hc.devs.push(dev);
    match setup_device(hc, slot) {
        Ok(()) => Some(slot),
        Err(e) => {
            let path = hc.dev(slot).map(|d| d.path.clone()).unwrap_or_default();
            log!("usb: port {}: enumeration failed: {}", path, e);
            remove_slot(hc, slot);
            None
        }
    }
}

fn get_desc(hc: &mut Xhci, slot: u8, ty: u8, idx: u8, lang: u16, len: u16) -> Result<Vec<u8>, String> {
    hc.control(slot, 0x80, 6, (ty as u16) << 8 | idx as u16, lang, len, &[])
        .map_err(|c| format!("GET_DESCRIPTOR {} failed (code {})", ty, c))
}

fn get_string(hc: &mut Xhci, slot: u8, idx: u8) -> String {
    if idx == 0 {
        return String::new();
    }
    let Ok(s) = get_desc(hc, slot, 3, idx, 0x0409, 255) else { return String::new() };
    let n = (s.first().copied().unwrap_or(0) as usize).min(s.len());
    let units = (2..n).step_by(2).filter(|&i| i + 1 < n).map(|i| u16::from_le_bytes([s[i], s[i + 1]]));
    char::decode_utf16(units).map(|c| c.unwrap_or('?')).filter(|c| !c.is_control()).collect::<String>().trim().into()
}

struct EpSpec {
    addr: u8,
    mps: u16,
    mult: u8,
    interval: u8,
    burst: u8,
    iface: u8,
    role: Role,
}

/// Walk a configuration descriptor: the first interrupt IN endpoint of each
/// interface we drive.
fn parse_config(cfg: &[u8]) -> Vec<EpSpec> {
    let mut out: Vec<EpSpec> = Vec::new();
    let mut cur: Option<(u8, Role)> = None;
    let mut i = 0;
    while i + 2 <= cfg.len() {
        let len = cfg[i] as usize;
        if len < 2 || i + len > cfg.len() {
            break;
        }
        let d = &cfg[i..i + len];
        match d[1] {
            4 if len >= 9 => {
                cur = match (d[3], d[5], d[6], d[7]) {
                    (0, 3, 1, 1) => Some((d[2], Role::Keyboard)),
                    (0, 3, 1, 2) => Some((d[2], Role::Mouse)),
                    (0, 9, _, _) => Some((d[2], Role::Hub)),
                    _ => None,
                };
            }
            5 if len >= 7 => {
                if let Some((iface, role)) = cur {
                    if d[3] & 3 == 3 && d[2] & 0x80 != 0 && !out.iter().any(|e| e.iface == iface) {
                        let raw = u16::from_le_bytes([d[4], d[5]]);
                        out.push(EpSpec {
                            addr: d[2],
                            mps: raw & 0x7ff,
                            mult: ((raw >> 11) & 3) as u8,
                            interval: d[6],
                            burst: 0,
                            iface,
                            role,
                        });
                    }
                }
            }
            0x30 if len >= 6 => {
                if let Some(e) = out.last_mut() {
                    e.burst = d[2];
                }
            }
            _ => {}
        }
        i += len;
    }
    out
}

/// xHCI interval: 2^n x 125 us.
fn xhci_interval(speed: u8, b_interval: u8) -> u8 {
    match speed {
        1 | 2 => {
            let frames = b_interval.max(1) as u32 * 8;
            (31 - frames.leading_zeros()).clamp(3, 10) as u8
        }
        _ => b_interval.clamp(1, 16) - 1,
    }
}

fn setup_device(hc: &mut Xhci, slot: u8) -> Result<(), String> {
    hc.address_device(slot).map_err(|c| format!("Address Device failed (code {})", c))?;
    hal::sleep_us(2000); // SET_ADDRESS recovery
    let speed = hc.dev(slot).unwrap().speed;

    let d8 = get_desc(hc, slot, 1, 0, 0, 8)?;
    if d8.len() < 8 {
        return Err(format!("short device descriptor ({} bytes)", d8.len()));
    }
    let mps = if speed >= 4 { 1u16 << d8[7].min(9) } else { d8[7] as u16 };
    if mps >= 8 && mps != hc.dev(slot).unwrap().mps0 {
        hc.set_mps0(slot, mps).map_err(|c| format!("Evaluate Context failed (code {})", c))?;
    }
    let dd = get_desc(hc, slot, 1, 0, 0, 18)?;
    if dd.len() < 18 {
        return Err(format!("short device descriptor ({} bytes)", dd.len()));
    }
    let vid = u16::from_le_bytes([dd[8], dd[9]]);
    let pid = u16::from_le_bytes([dd[10], dd[11]]);
    let mut name = get_string(hc, slot, dd[15]);
    if name.is_empty() {
        name = get_string(hc, slot, dd[14]);
    }
    {
        let d = hc.dev(slot).unwrap();
        d.vid = vid;
        d.pid = pid;
        d.class = (dd[4], dd[5], dd[6]);
        d.name = name;
    }

    let c9 = get_desc(hc, slot, 2, 0, 0, 9)?;
    if c9.len() < 9 {
        return Err(String::from("short configuration descriptor"));
    }
    let total = u16::from_le_bytes([c9[2], c9[3]]).clamp(9, 4096);
    let cfg = get_desc(hc, slot, 2, 0, 0, total)?;
    let cfg_value = c9[5];
    let specs = parse_config(&cfg);

    let mut eps = Vec::new();
    for s in &specs {
        let dci = (s.addr & 0xf) * 2 + 1;
        let ring = Ring::new(hc.page());
        let buf = hc.page();
        eps.push(IntEp {
            dci,
            ring,
            buf,
            len: s.mps.clamp(1, 1024),
            mps: s.mps,
            interval: xhci_interval(speed, s.interval),
            burst: s.burst,
            mult: if speed == 3 { s.mult } else { 0 },
            iface: s.iface,
            role: s.role,
            errors: 0,
            prev: [0; 8],
        });
    }
    let msc_spec = if specs.is_empty() { msc::parse(&cfg) } else { None };
    let mut bulk = Vec::new();
    if let Some((_, (ain, mps_in, b_in), (aout, mps_out, b_out))) = msc_spec {
        bulk.push(xhci::BulkEp { dci: (ain & 0xf) * 2 + 1, ring: Ring::new(hc.page()), mps: mps_in, burst: b_in, dir_in: true });
        bulk.push(xhci::BulkEp { dci: (aout & 0xf) * 2, ring: Ring::new(hc.page()), mps: mps_out, burst: b_out, dir_in: false });
    }
    {
        let d = hc.dev(slot).unwrap();
        d.max_dci = eps.iter().map(|e| e.dci).chain(bulk.iter().map(|e| e.dci)).max().unwrap_or(1);
        d.eps = eps;
        d.bulk = bulk;
    }
    if !specs.is_empty() || msc_spec.is_some() {
        hc.configure_endpoints(slot).map_err(|c| format!("Configure Endpoint failed (code {})", c))?;
    }
    hc.control(slot, 0x00, 9, cfg_value as u16, 0, 0, &[]).map_err(|c| format!("SET_CONFIGURATION failed (code {})", c))?;

    let d = hc.dev(slot).unwrap();
    log!(
        "usb: port {} slot {}: {:04x}:{:04x} class {:02x}/{:02x}/{:02x} {} \"{}\" -> {}",
        d.path, slot, d.vid, d.pid, d.class.0, d.class.1, d.class.2, speed_name(d.speed), d.name, role_name(d)
    );
    if let Some((iface, (ain, ..), (aout, ..))) = msc_spec {
        let idx = hc.index;
        if let Err(e) = msc::attach(hc, idx, slot, iface, ain, aout) {
            log!("usb-storage: port {}: {}", hc.dev(slot).map(|d| d.path.clone()).unwrap_or_default(), e);
        }
    }
    let is_hub = specs.iter().any(|s| s.role == Role::Hub);
    for s in &specs {
        match s.role {
            Role::Hub => hub::setup(hc, slot)?,
            r => hid::setup(hc, slot, s.iface, r == Role::Keyboard),
        }
    }
    for k in 0..specs.len() {
        hc.queue_int(slot, k);
    }
    if is_hub {
        hub::scan(hc, slot);
    }
    Ok(())
}

// ------------------------------------------------------------ transfers

fn on_transfer(hc: &mut Xhci, e: XferEvt) {
    if e.dci == 1 {
        return; // late EP0 event from a timed-out control transfer
    }
    let Some(d) = hc.dev(e.slot) else { return };
    let Some(k) = d.eps.iter().position(|x| x.dci == e.dci) else { return };
    match e.code {
        xhci::CC_SUCCESS | xhci::CC_SHORT => {
            let ep = &mut d.eps[k];
            ep.errors = 0;
            let n = (ep.len as usize).saturating_sub(e.residual as usize);
            let data = &ep.buf.slice()[..n];
            let leds = match ep.role {
                Role::Keyboard => hid::keyboard(&mut ep.prev, data, &d.path),
                Role::Mouse => {
                    hid::mouse(data, &d.path);
                    false
                }
                Role::Hub => {
                    let bitmap = data.to_vec();
                    hc.queue_int(e.slot, k);
                    hub::changed(hc, e.slot, &bitmap);
                    return;
                }
            };
            hc.queue_int(e.slot, k);
            if leds {
                update_leds(hc);
            }
        }
        26 | 27 => {} // stopped: we did that ourselves
        c => {
            let ep = &mut d.eps[k];
            ep.errors += 1;
            let n = ep.errors;
            if n <= 3 || n % 100 == 0 {
                log!("usb: port {} ep {}: transfer error code {} (#{})", d.path, e.dci, c, n);
            }
            if n > 1000 {
                return; // leave it stopped; a replug brings it back
            }
            hc.recover_ep(e.slot, e.dci);
            hc.queue_int(e.slot, k);
        }
    }
}

/// Lock keys are shared: show them on every keyboard.
fn update_leds(hc: &mut Xhci) {
    let kbds: Vec<(u8, u8)> = hc
        .devs
        .iter()
        .flat_map(|d| d.eps.iter().filter(|e| e.role == Role::Keyboard).map(move |e| (d.slot, e.iface)))
        .collect();
    for (slot, iface) in kbds {
        hid::set_leds(hc, slot, iface);
    }
}
