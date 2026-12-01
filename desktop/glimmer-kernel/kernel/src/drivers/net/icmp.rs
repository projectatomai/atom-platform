//! ICMP: answer echo requests, send pings and collect their replies.

use super::{ipv4, Ip, Stack};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug)]
pub struct Reply {
    pub from: Ip,
    pub seq: u16,
    pub rtt_ms: u64,
    pub ttl: u8,
}

#[derive(Default)]
pub struct Icmp {
    next_seq: u16,
    sent: Vec<(u16, u64)>,
    replies: Vec<Reply>,
    pub echo_answered: u64,
}

const ID: u16 = 0x6c6d; // "gl"

pub fn input(s: &mut Stack, src: Ip, _dst: Ip, p: &[u8], now: u64) {
    if p.len() < 8 || ipv4::checksum(p) != 0 {
        return;
    }
    match p[0] {
        8 => {
            // Echo request: same id, sequence and data back.
            let mut r = p.to_vec();
            r[0] = 0;
            r[2] = 0;
            r[3] = 0;
            let c = ipv4::checksum(&r);
            super::put16(&mut r, 2, c);
            ipv4::send(&mut s.iface, src, ipv4::PROTO_ICMP, &r, now);
            s.icmp.echo_answered += 1;
        }
        0 if super::be16(p, 4) == ID => {
            let seq = super::be16(p, 6);
            if let Some(i) = s.icmp.sent.iter().position(|e| e.0 == seq) {
                let (_, t) = s.icmp.sent.swap_remove(i);
                if s.icmp.replies.len() < 64 {
                    s.icmp.replies.push(Reply { from: src, seq, rtt_ms: now - t, ttl: 0 });
                }
            }
        }
        _ => {}
    }
}

/// Send one echo request with `len` bytes of data; returns its sequence number.
pub fn ping(dst: Ip, len: usize) -> Option<u16> {
    super::with(|s| {
        let now = super::now_ms();
        let seq = s.icmp.next_seq;
        s.icmp.next_seq = seq.wrapping_add(1);
        let mut p = alloc::vec![0u8; 8 + len];
        p[0] = 8;
        super::put16(&mut p, 4, ID);
        super::put16(&mut p, 6, seq);
        for (i, b) in p[8..].iter_mut().enumerate() {
            *b = i as u8;
        }
        let c = ipv4::checksum(&p);
        super::put16(&mut p, 2, c);
        s.icmp.sent.retain(|e| now - e.1 < 30_000);
        s.icmp.sent.push((seq, now));
        ipv4::send(&mut s.iface, dst, ipv4::PROTO_ICMP, &p, now);
        seq
    })
}

/// Take the echo replies received so far.
pub fn replies() -> Vec<Reply> {
    super::with(|s| core::mem::take(&mut s.icmp.replies)).unwrap_or_default()
}
