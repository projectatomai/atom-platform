//! IPv4: header checksum, routing to the gateway, input dispatch.
//! Fragments are dropped (no reassembly yet); we never fragment (DF set).

use super::{arp, eth, icmp, tcp, udp, Iface, Ip, Stack, BROADCAST_MAC, ZERO_IP};
use alloc::vec::Vec;

pub const PROTO_ICMP: u8 = 1;
pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;
pub const HDR: usize = 20;
pub const MTU: usize = 1500;

/// Ones'-complement sum of `data`, added to `acc` (not yet folded or inverted).
pub fn sum(data: &[u8], mut acc: u32) -> u32 {
    let mut chunks = data.chunks_exact(2);
    for c in &mut chunks {
        acc += u16::from_be_bytes([c[0], c[1]]) as u32;
    }
    if let [b] = chunks.remainder() {
        acc += (*b as u32) << 8;
    }
    acc
}

pub fn fold(mut acc: u32) -> u16 {
    while acc >> 16 != 0 {
        acc = (acc & 0xffff) + (acc >> 16);
    }
    !(acc as u16)
}

pub fn checksum(data: &[u8]) -> u16 {
    fold(sum(data, 0))
}

/// Checksum over the TCP/UDP pseudo-header plus `seg`.
pub fn pseudo_checksum(src: Ip, dst: Ip, proto: u8, seg: &[u8]) -> u16 {
    let mut acc = sum(&src, 0);
    acc = sum(&dst, acc);
    acc += proto as u32;
    acc += seg.len() as u32;
    fold(sum(seg, acc))
}

/// Send `payload` as one IPv4 packet to `dst`.
pub fn send(iface: &mut Iface, dst: Ip, proto: u8, payload: &[u8], now: u64) {
    let src = iface.ip();
    send_from(iface, src, dst, proto, payload, now)
}

pub fn send_from(iface: &mut Iface, src: Ip, dst: Ip, proto: u8, payload: &[u8], now: u64) {
    if payload.len() + HDR > MTU {
        return; // callers keep segments within the MTU
    }
    let mut p = Vec::with_capacity(HDR + payload.len());
    p.resize(HDR, 0);
    p[0] = 0x45;
    super::put16(&mut p, 2, (HDR + payload.len()) as u16);
    super::put16(&mut p, 4, iface.ip_id);
    iface.ip_id = iface.ip_id.wrapping_add(1);
    super::put16(&mut p, 6, 0x4000); // DF
    p[8] = 64;
    p[9] = proto;
    p[12..16].copy_from_slice(&src);
    p[16..20].copy_from_slice(&dst);
    let c = checksum(&p[..HDR]);
    super::put16(&mut p, 10, c);
    p.extend_from_slice(payload);

    if iface.is_broadcast(dst) || iface.cfg.is_none() {
        eth::send(iface, BROADCAST_MAC, eth::TYPE_IPV4, &p);
        return;
    }
    let next_hop = match iface.cfg {
        Some(c) if !iface.is_local(dst) && c.gateway != ZERO_IP => c.gateway,
        _ => dst,
    };
    arp::send_ip(iface, next_hop, p, now);
}

pub fn input(s: &mut Stack, p: &[u8], now: u64) {
    if p.len() < HDR || p[0] >> 4 != 4 {
        s.iface.stats.rx_bad += 1;
        return;
    }
    let ihl = (p[0] & 0xf) as usize * 4;
    let total = super::be16(p, 2) as usize;
    if ihl < HDR || total < ihl || total > p.len() || checksum(&p[..ihl]) != 0 {
        s.iface.stats.rx_bad += 1;
        return;
    }
    let frag = super::be16(p, 6);
    if frag & 0x2000 != 0 || frag & 0x1fff != 0 {
        // More-fragments set or non-zero offset: no reassembly yet.
        s.iface.stats.rx_fragments += 1;
        return;
    }
    let src = super::ip_at(p, 12);
    let dst = super::ip_at(p, 16);
    let proto = p[9];
    let me = s.iface.ip();
    let accept = dst == me
        || s.iface.is_broadcast(dst)
        // Before DHCP completes, accept UDP addressed to the offered address.
        || (s.iface.cfg.is_none() && proto == PROTO_UDP);
    if !accept {
        return;
    }
    let payload = &p[ihl..total];
    match proto {
        PROTO_ICMP => icmp::input(s, src, dst, payload, now),
        PROTO_UDP => udp::input(s, src, dst, payload, now),
        PROTO_TCP => {
            if dst == me {
                let Stack { iface, tcp, .. } = s;
                tcp::input(tcp, iface, src, dst, payload, now)
            }
        }
        _ => {}
    }
}
