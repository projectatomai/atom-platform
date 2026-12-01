//! Ethernet II framing.

use super::{arp, ipv4, Iface, Mac, Stack};
use alloc::vec::Vec;

pub const HDR: usize = 14;
pub const TYPE_IPV4: u16 = 0x0800;
pub const TYPE_ARP: u16 = 0x0806;

/// Build and send one frame.
pub fn send(iface: &mut Iface, dst: Mac, ethertype: u16, payload: &[u8]) -> bool {
    let mut f = Vec::with_capacity(HDR + payload.len());
    f.extend_from_slice(&dst);
    f.extend_from_slice(&iface.mac);
    f.extend_from_slice(&ethertype.to_be_bytes());
    f.extend_from_slice(payload);
    iface.send_frame(&f)
}

/// Handle one received frame.
pub fn input(s: &mut Stack, f: &[u8], now: u64) {
    if f.len() < HDR {
        s.iface.stats.rx_bad += 1;
        return;
    }
    let dst = &f[0..6];
    // Ours, broadcast, or multicast (the NIC already filtered unicast).
    if dst != s.iface.mac && dst[0] & 1 == 0 {
        return;
    }
    let payload = &f[HDR..];
    match super::be16(f, 12) {
        TYPE_ARP => arp::input(&mut s.iface, payload, now),
        TYPE_IPV4 => ipv4::input(s, payload, now),
        _ => {}
    }
}
