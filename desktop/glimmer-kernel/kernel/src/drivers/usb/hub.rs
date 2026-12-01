//! USB 2 and USB 3 hubs: hub descriptor, port power, port reset, port
//! status changes (from the hub's interrupt endpoint), route strings and
//! transaction-translator info for low/full-speed devices behind
//! high-speed hubs.

use super::xhci::Xhci;
use super::{enumerate, remove_tree, Loc};
use crate::drivers::hal;
use crate::log;
use alloc::format;
use alloc::string::String;

// Port features (USB 2.0 11.24.2, USB 3.2 10.16.2).
const PORT_RESET: u16 = 4;
const PORT_POWER: u16 = 8;
const C_PORT_CONNECTION: u16 = 16;
const C_PORT_RESET: u16 = 20;

/// Change bits and the feature that clears each one.
const USB2_CHANGES: [(u16, u16); 5] = [(0, 16), (1, 17), (2, 18), (3, 19), (4, 20)];
const USB3_CHANGES: [(u16, u16); 6] = [(0, 16), (3, 19), (4, 20), (5, 29), (6, 25), (7, 26)];

fn port_status(hc: &mut Xhci, hub: u8, port: u8) -> Option<(u16, u16)> {
    let v = hc.control(hub, 0xa3, 0, 0, port as u16, 4, &[]).ok()?;
    if v.len() < 4 {
        return None;
    }
    Some((u16::from_le_bytes([v[0], v[1]]), u16::from_le_bytes([v[2], v[3]])))
}

fn set_feature(hc: &mut Xhci, hub: u8, port: u8, f: u16) -> Result<(), u8> {
    hc.control(hub, 0x23, 3, f, port as u16, 0, &[]).map(|_| ())
}

fn clear_feature(hc: &mut Xhci, hub: u8, port: u8, f: u16) {
    let _ = hc.control(hub, 0x23, 1, f, port as u16, 0, &[]);
}

fn ack(hc: &mut Xhci, hub: u8, port: u8, change: u16, usb3: bool) {
    let list: &[(u16, u16)] = if usb3 { &USB3_CHANGES } else { &USB2_CHANGES };
    for &(bit, f) in list {
        if change & 1 << bit != 0 {
            clear_feature(hc, hub, port, f);
        }
    }
}

/// After SET_CONFIGURATION: read the hub descriptor, tell the controller
/// this slot is a hub, and power every port.
pub fn setup(hc: &mut Xhci, slot: u8) -> Result<(), String> {
    let (speed, tier, path) = {
        let d = hc.dev(slot).unwrap();
        (d.speed, d.tier, d.path.clone())
    };
    let usb3 = speed >= 4;
    let ty: u16 = if usb3 { 0x2a } else { 0x29 };
    let d = hc
        .control(slot, 0xa0, 6, ty << 8, 0, if usb3 { 12 } else { 71 }, &[])
        .map_err(|c| format!("hub descriptor failed (code {})", c))?;
    if d.len() < 7 {
        return Err(String::from("short hub descriptor"));
    }
    let ports = d[2];
    let chars = u16::from_le_bytes([d[3], d[4]]);
    let pwr_ms = d[5] as u64 * 2;
    let ttt = if speed == 3 { ((chars >> 5) & 3) as u8 } else { 0 };
    if usb3 {
        hc.control(slot, 0x20, 12, tier as u16 - 1, 0, 0, &[]).map_err(|c| format!("SET_HUB_DEPTH failed (code {})", c))?;
    }
    {
        let dev = hc.dev(slot).unwrap();
        dev.hub = Some((ports, ttt, false));
        dev.hub_usb3 = usb3;
    }
    hc.update_slot(slot).map_err(|c| format!("hub slot context update failed (code {})", c))?;
    for p in 1..=ports {
        let _ = set_feature(hc, slot, p, PORT_POWER);
    }
    hal::sleep_us((pwr_ms.max(20) + 100) * 1000); // power good + connect debounce
    log!(
        "usb: port {}: {} hub, {} ports, tier {}{}",
        path,
        if usb3 { "USB 3" } else { "USB 2" },
        ports,
        tier,
        if speed == 3 { format!(", TT think time {}", ttt) } else { String::new() }
    );
    Ok(())
}

/// Enumerate whatever is already plugged into the hub.
pub fn scan(hc: &mut Xhci, slot: u8) {
    let ports = hc.dev(slot).and_then(|d| d.hub).map_or(0, |h| h.0);
    for p in 1..=ports {
        port_changed(hc, slot, p, true);
    }
}

/// A report from the hub's status change endpoint: bit 0 the hub, bit N port N.
pub fn changed(hc: &mut Xhci, slot: u8, bitmap: &[u8]) {
    let ports = hc.dev(slot).and_then(|d| d.hub).map_or(0, |h| h.0);
    if bitmap.first().is_some_and(|b| b & 1 != 0) {
        // Hub status: clear C_HUB_LOCAL_POWER and C_HUB_OVER_CURRENT.
        let _ = hc.control(slot, 0x20, 1, 0, 0, 0, &[]);
        let _ = hc.control(slot, 0x20, 1, 1, 0, 0, &[]);
    }
    for p in 1..=ports {
        let (byte, bit) = (p as usize / 8, p % 8);
        if bitmap.get(byte).is_some_and(|b| b & 1 << bit != 0) {
            if hc.dev(slot).is_none() {
                return; // the hub itself went away meanwhile
            }
            port_changed(hc, slot, p, false);
        }
    }
}

fn port_changed(hc: &mut Xhci, hub: u8, port: u8, initial: bool) {
    let usb3 = hc.dev(hub).is_some_and(|d| d.hub_usb3);
    let Some((st, ch)) = port_status(hc, hub, port) else { return };
    ack(hc, hub, port, ch, usb3);
    let connected = st & 1 != 0;
    let child = hc.devs.iter().find(|d| d.parent == hub && d.parent_port == port).map(|d| d.slot);
    if let Some(c) = child {
        if connected && ch & 1 == 0 {
            return;
        }
        remove_tree(hc, c);
    }
    if connected && (initial || ch & 1 != 0) {
        attach(hc, hub, port, usb3, initial);
    }
}

fn attach(hc: &mut Xhci, hub: u8, port: u8, usb3: bool, initial: bool) {
    let (h_root, h_route, h_tier, h_speed, h_tt, h_path) = {
        let d = hc.dev(hub).unwrap();
        (d.root_port, d.route, d.tier, d.speed, (d.tt_slot, d.tt_port), d.path.clone())
    };
    let path = format!("{}.{}", h_path, port);
    if h_tier >= 6 {
        log!("usb: port {}: too many hubs in a row, ignored", path);
        return;
    }
    if !initial {
        log!("usb: port {}: device connected", path);
        hal::sleep_us(100_000); // connect debounce
    }
    if set_feature(hc, hub, port, PORT_RESET).is_err() {
        log!("usb: port {}: port reset request failed", path);
        return;
    }
    let mut st = 0;
    let end = hal::now_ms() + 500;
    while hal::now_ms() < end {
        hal::sleep_us(10_000);
        if let Some((s, c)) = port_status(hc, hub, port) {
            st = s;
            if c & 1 << 4 != 0 || (s & 1 << 4 == 0 && s & 2 != 0) {
                ack(hc, hub, port, c, usb3);
                break;
            }
        }
    }
    clear_feature(hc, hub, port, C_PORT_RESET);
    clear_feature(hc, hub, port, C_PORT_CONNECTION);
    if st & 1 == 0 || st & 2 == 0 {
        log!("usb: port {}: did not enable after reset (status {:#06x})", path, st);
        return;
    }
    hal::sleep_us(10_000); // reset recovery
    let speed = if usb3 {
        4
    } else if st & 1 << 9 != 0 {
        2
    } else if st & 1 << 10 != 0 {
        3
    } else {
        1
    };
    // Low/full-speed behind a high-speed hub goes through that hub's TT.
    let tt = if speed <= 2 {
        if h_speed == 3 { (hub, port) } else { h_tt }
    } else {
        (0, 0)
    };
    let route = h_route | (port.min(15) as u32) << (4 * (h_tier as u32 - 1));
    enumerate(hc, Loc { root_port: h_root, route, tier: h_tier + 1, parent: hub, parent_port: port, speed, tt, path });
}
