//! DHCP client (RFC 2131): DISCOVER, OFFER, REQUEST, ACK; renews at T1,
//! rebinds at T2, starts over when the lease expires or on NAK.

use super::{udp, Ip, IpConfig, IpFmt, Mac, Stack, BROADCAST_IP, ZERO_IP};
use crate::log;
use alloc::vec::Vec;

pub const CLIENT_PORT: u16 = 68;
pub const SERVER_PORT: u16 = 67;
const MAGIC: [u8; 4] = [99, 130, 83, 99];

const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Init,
    Selecting,
    Requesting { ip: Ip, server: Ip },
    Bound,
    Renewing,
    Rebinding,
}

pub struct Dhcp {
    mac: Mac,
    state: State,
    xid: u32,
    next_send: u64,
    backoff_ms: u64,
    tries: u32,
    server: Ip,
    bound_at: u64,
    t1: u64,
    t2: u64,
    lease_end: u64,
}

impl Dhcp {
    pub fn new(mac: Mac) -> Self {
        let xid = (crate::arch::rdtsc() as u32) ^ u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]);
        Dhcp {
            mac,
            state: State::Init,
            xid,
            next_send: 0,
            backoff_ms: 2000,
            tries: 0,
            server: ZERO_IP,
            bound_at: 0,
            t1: 0,
            t2: 0,
            lease_end: 0,
        }
    }
}

fn build(d: &Dhcp, kind: u8, ciaddr: Ip, req: Option<(Ip, Ip)>, broadcast: bool) -> Vec<u8> {
    let mut p = alloc::vec![0u8; 240];
    p[0] = 1; // BOOTREQUEST
    p[1] = 1; // Ethernet
    p[2] = 6;
    super::put32(&mut p, 4, d.xid);
    if broadcast {
        super::put16(&mut p, 10, 0x8000);
    }
    p[12..16].copy_from_slice(&ciaddr);
    p[28..34].copy_from_slice(&d.mac);
    p[236..240].copy_from_slice(&MAGIC);
    p.extend_from_slice(&[53, 1, kind]);
    p.extend_from_slice(&[61, 7, 1]);
    p.extend_from_slice(&d.mac);
    if let Some((ip, server)) = req {
        p.extend_from_slice(&[50, 4]);
        p.extend_from_slice(&ip);
        p.extend_from_slice(&[54, 4]);
        p.extend_from_slice(&server);
    }
    p.extend_from_slice(&[12, 7]);
    p.extend_from_slice(b"glimmer");
    // Parameter request: mask, router, DNS, domain name, lease, T1, T2.
    p.extend_from_slice(&[55, 7, 1, 3, 6, 15, 51, 58, 59]);
    p.push(255);
    while p.len() < 300 {
        p.push(0);
    }
    p
}

fn transmit(s: &mut Stack, now: u64) {
    let d = &s.dhcp;
    let (pkt, src, dst) = match d.state {
        State::Init | State::Selecting => (build(d, DISCOVER, ZERO_IP, None, true), ZERO_IP, BROADCAST_IP),
        State::Requesting { ip, server } => (build(d, REQUEST, ZERO_IP, Some((ip, server)), true), ZERO_IP, BROADCAST_IP),
        State::Renewing => {
            let me = s.iface.ip();
            (build(d, REQUEST, me, None, false), me, d.server)
        }
        State::Rebinding => {
            let me = s.iface.ip();
            (build(d, REQUEST, me, None, false), me, BROADCAST_IP)
        }
        State::Bound => return,
    };
    udp::send_raw(&mut s.iface, src, CLIENT_PORT, dst, SERVER_PORT, &pkt, now);
}

fn restart(s: &mut Stack, now: u64) {
    s.dhcp.state = State::Init;
    s.dhcp.xid = s.dhcp.xid.wrapping_add(0x9e37_79b9);
    s.dhcp.next_send = now;
    s.dhcp.backoff_ms = 2000;
    s.dhcp.tries = 0;
}

pub fn tick(s: &mut Stack, now: u64) {
    match s.dhcp.state {
        State::Bound => {
            if now >= s.dhcp.t1 {
                log!("net: dhcp: renewing lease with {}", IpFmt(s.dhcp.server));
                s.dhcp.state = State::Renewing;
                s.dhcp.next_send = now;
                s.dhcp.backoff_ms = 4000;
            }
            return;
        }
        State::Renewing | State::Rebinding => {
            if now >= s.dhcp.lease_end {
                log!("net: dhcp: lease expired");
                s.iface.cfg = None;
                restart(s, now);
                return;
            }
            if s.dhcp.state == State::Renewing && now >= s.dhcp.t2 {
                s.dhcp.state = State::Rebinding;
                s.dhcp.next_send = now;
            }
        }
        _ => {}
    }
    if !s.iface.nic.link().up || now < s.dhcp.next_send {
        return;
    }
    if let State::Requesting { .. } = s.dhcp.state {
        if s.dhcp.tries >= 4 {
            restart(s, now);
        }
    }
    if s.dhcp.state == State::Init {
        s.dhcp.state = State::Selecting;
        log!("net: dhcp: DISCOVER (xid {:#010x})", s.dhcp.xid);
    }
    transmit(s, now);
    s.dhcp.tries += 1;
    // Exponential backoff with jitter, capped at 32 s (RFC 2131 4.1).
    let jitter = crate::arch::rdtsc() % 500;
    s.dhcp.next_send = now + s.dhcp.backoff_ms + jitter;
    s.dhcp.backoff_ms = (s.dhcp.backoff_ms * 2).min(32_000);
}

struct Opts {
    kind: u8,
    mask: Ip,
    router: Ip,
    dns: Ip,
    server: Ip,
    lease: u32,
    t1: u32,
    t2: u32,
}

fn parse_opts(mut o: &[u8]) -> Opts {
    let mut r = Opts { kind: 0, mask: [255, 255, 255, 0], router: ZERO_IP, dns: ZERO_IP, server: ZERO_IP, lease: 0, t1: 0, t2: 0 };
    while let [code, rest @ ..] = o {
        match *code {
            0 => {
                o = rest;
                continue;
            }
            255 => break,
            _ => {}
        }
        let [len, rest @ ..] = rest else { break };
        let len = *len as usize;
        if rest.len() < len {
            break;
        }
        let v = &rest[..len];
        match (*code, len) {
            (53, 1) => r.kind = v[0],
            (1, 4) => r.mask = super::ip_at(v, 0),
            (3, l) if l >= 4 => r.router = super::ip_at(v, 0),
            (6, l) if l >= 4 => r.dns = super::ip_at(v, 0),
            (54, 4) => r.server = super::ip_at(v, 0),
            (51, 4) => r.lease = super::be32(v, 0),
            (58, 4) => r.t1 = super::be32(v, 0),
            (59, 4) => r.t2 = super::be32(v, 0),
            _ => {}
        }
        o = &rest[len..];
    }
    r
}

pub fn input(s: &mut Stack, p: &[u8], now: u64) {
    if p.len() < 240 || p[0] != 2 || super::be32(p, 4) != s.dhcp.xid || p[28..34] != s.dhcp.mac || p[236..240] != MAGIC {
        return;
    }
    let yiaddr = super::ip_at(p, 16);
    let o = parse_opts(&p[240..]);
    match (s.dhcp.state, o.kind) {
        (State::Selecting, OFFER) => {
            let server = if o.server != ZERO_IP { o.server } else { super::ip_at(p, 20) };
            log!("net: dhcp: OFFER {} from {}", IpFmt(yiaddr), IpFmt(server));
            s.dhcp.state = State::Requesting { ip: yiaddr, server };
            s.dhcp.tries = 0;
            s.dhcp.backoff_ms = 2000;
            s.dhcp.next_send = now;
            tick(s, now);
        }
        (State::Requesting { .. } | State::Renewing | State::Rebinding, ACK) => {
            let lease = if o.lease == 0 { 3600 } else { o.lease };
            let t1 = if o.t1 != 0 { o.t1 } else { lease / 2 };
            let t2 = if o.t2 != 0 { o.t2 } else { lease / 8 * 7 };
            let ms = |secs: u32| now + secs as u64 * 1000;
            let renewed = s.iface.cfg.is_some();
            s.dhcp.server = if o.server != ZERO_IP { o.server } else { s.dhcp.server };
            s.dhcp.state = State::Bound;
            s.dhcp.bound_at = now;
            s.dhcp.t1 = ms(t1);
            s.dhcp.t2 = ms(t2);
            s.dhcp.lease_end = ms(lease);
            let cfg = IpConfig { ip: yiaddr, mask: o.mask, gateway: o.router, dns: o.dns, lease_s: lease };
            s.iface.cfg = Some(cfg);
            log!(
                "net: dhcp: {} {} mask {} gateway {} dns {} lease {} s",
                if renewed { "renewed" } else { "bound" },
                IpFmt(cfg.ip),
                IpFmt(cfg.mask),
                IpFmt(cfg.gateway),
                IpFmt(cfg.dns),
                lease
            );
        }
        (State::Requesting { .. } | State::Renewing | State::Rebinding, NAK) => {
            log!("net: dhcp: NAK; starting over");
            s.iface.cfg = None;
            restart(s, now);
        }
        _ => {}
    }
}
