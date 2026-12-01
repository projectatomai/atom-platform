//! UDP: datagram sockets bound to a local port. DHCP (port 68) and DNS
//! queries are dispatched to their modules before the socket table.

use super::{dhcp, ipv4, Iface, Ip, Stack};
use alloc::collections::VecDeque;
use alloc::vec::Vec;

const QUEUE_MAX: usize = 64;

pub struct Datagram {
    pub from: Ip,
    pub port: u16,
    pub data: Vec<u8>,
}

struct Sock {
    port: u16,
    rx: VecDeque<Datagram>,
}

#[derive(Default)]
pub struct Udp {
    socks: Vec<Sock>,
    next_ephemeral: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UdpSocket(pub u16);

impl Udp {
    pub fn ephemeral(&mut self) -> u16 {
        loop {
            self.next_ephemeral = self.next_ephemeral.wrapping_add(1);
            let p = 49152 + self.next_ephemeral % 16384;
            if !self.socks.iter().any(|s| s.port == p) {
                return p;
            }
        }
    }
}

/// Build and send one datagram.
pub fn send_raw(iface: &mut Iface, src: Ip, sport: u16, dst: Ip, dport: u16, data: &[u8], now: u64) {
    let mut p = alloc::vec![0u8; 8 + data.len()];
    super::put16(&mut p, 0, sport);
    super::put16(&mut p, 2, dport);
    super::put16(&mut p, 4, (8 + data.len()) as u16);
    p[8..].copy_from_slice(data);
    let mut c = ipv4::pseudo_checksum(src, dst, ipv4::PROTO_UDP, &p);
    if c == 0 {
        c = 0xffff;
    }
    super::put16(&mut p, 6, c);
    ipv4::send_from(iface, src, dst, ipv4::PROTO_UDP, &p, now);
}

pub fn input(s: &mut Stack, src: Ip, dst: Ip, p: &[u8], now: u64) {
    if p.len() < 8 {
        return;
    }
    let len = super::be16(p, 4) as usize;
    if len < 8 || len > p.len() {
        return;
    }
    let p = &p[..len];
    if super::be16(p, 6) != 0 && ipv4::pseudo_checksum(src, dst, ipv4::PROTO_UDP, p) != 0 {
        s.iface.stats.rx_bad += 1;
        return;
    }
    let sport = super::be16(p, 0);
    let dport = super::be16(p, 2);
    let data = &p[8..];
    if dport == dhcp::CLIENT_PORT {
        dhcp::input(s, data, now);
        return;
    }
    if s.dns.owns(dport) {
        s.dns.input(dport, src, sport, data);
        return;
    }
    if let Some(sock) = s.udp.socks.iter_mut().find(|k| k.port == dport) {
        if sock.rx.len() < QUEUE_MAX {
            sock.rx.push_back(Datagram { from: src, port: sport, data: data.to_vec() });
        }
    }
}

// ---------------------------------------------------------------- public API

/// Bind a socket to `port` (0 picks an ephemeral port).
pub fn bind(port: u16) -> Option<UdpSocket> {
    super::with(|s| {
        let port = if port == 0 { s.udp.ephemeral() } else { port };
        if s.udp.socks.iter().any(|k| k.port == port) || port == dhcp::CLIENT_PORT {
            return None;
        }
        s.udp.socks.push(Sock { port, rx: VecDeque::new() });
        Some(UdpSocket(port))
    })
    .flatten()
}

pub fn send_to(sock: UdpSocket, dst: Ip, port: u16, data: &[u8]) -> bool {
    if data.len() > ipv4::MTU - ipv4::HDR - 8 {
        return false;
    }
    super::with(|s| {
        let src = s.iface.ip();
        send_raw(&mut s.iface, src, sock.0, dst, port, data, super::now_ms());
    })
    .is_some()
}

pub fn recv_from(sock: UdpSocket) -> Option<Datagram> {
    super::with(|s| s.udp.socks.iter_mut().find(|k| k.port == sock.0).and_then(|k| k.rx.pop_front())).flatten()
}

pub fn close(sock: UdpSocket) {
    super::with(|s| s.udp.socks.retain(|k| k.port != sock.0));
}
