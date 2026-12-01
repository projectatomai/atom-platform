//! ARP: cache, requests (with retries), replies, and a queue of IP packets
//! waiting for an address to resolve.

use super::{eth, Iface, Ip, IpFmt, Mac, BROADCAST_MAC, ZERO_IP};
use crate::log;
use alloc::vec::Vec;

const CACHE_MAX: usize = 64;
const ENTRY_TTL_MS: u64 = 5 * 60 * 1000;
const RETRY_MS: u64 = 1000;
const TRIES: u32 = 3;
const QUEUE_MAX: usize = 32;

struct Entry {
    ip: Ip,
    mac: Mac,
    t: u64,
}

struct Pending {
    ip: Ip,
    last: u64,
    tries: u32,
}

pub struct Arp {
    cache: Vec<Entry>,
    pending: Vec<Pending>,
    /// IP packets (without Ethernet header) waiting for their next hop.
    queue: Vec<(Ip, Vec<u8>)>,
}

impl Arp {
    pub fn new() -> Self {
        Arp { cache: Vec::new(), pending: Vec::new(), queue: Vec::new() }
    }

    pub fn lookup(&self, ip: Ip) -> Option<Mac> {
        self.cache.iter().find(|e| e.ip == ip).map(|e| e.mac)
    }

    fn update(&mut self, ip: Ip, mac: Mac, now: u64, create: bool) -> bool {
        if let Some(e) = self.cache.iter_mut().find(|e| e.ip == ip) {
            e.mac = mac;
            e.t = now;
            return true;
        }
        if !create {
            return false;
        }
        if self.cache.len() >= CACHE_MAX {
            // Evict the oldest entry.
            let (i, _) = self.cache.iter().enumerate().min_by_key(|(_, e)| e.t).unwrap();
            self.cache.swap_remove(i);
        }
        self.cache.push(Entry { ip, mac, t: now });
        true
    }

    pub fn entries(&self) -> usize {
        self.cache.len()
    }
}

fn packet(iface: &Iface, op: u16, tha: Mac, tpa: Ip) -> [u8; 28] {
    let mut p = [0u8; 28];
    super::put16(&mut p, 0, 1); // Ethernet
    super::put16(&mut p, 2, eth::TYPE_IPV4);
    p[4] = 6;
    p[5] = 4;
    super::put16(&mut p, 6, op);
    p[8..14].copy_from_slice(&iface.mac);
    p[14..18].copy_from_slice(&iface.ip());
    p[18..24].copy_from_slice(&tha);
    p[24..28].copy_from_slice(&tpa);
    p
}

pub fn request(iface: &mut Iface, ip: Ip) {
    let p = packet(iface, 1, [0; 6], ip);
    eth::send(iface, BROADCAST_MAC, eth::TYPE_ARP, &p);
}

/// Send an IP packet to `next_hop`, resolving its MAC first if needed.
pub fn send_ip(iface: &mut Iface, next_hop: Ip, ip_packet: Vec<u8>, now: u64) {
    if let Some(mac) = iface.arp.lookup(next_hop) {
        eth::send(iface, mac, eth::TYPE_IPV4, &ip_packet);
        return;
    }
    if iface.arp.queue.len() >= QUEUE_MAX {
        iface.arp.queue.remove(0);
    }
    iface.arp.queue.push((next_hop, ip_packet));
    if !iface.arp.pending.iter().any(|p| p.ip == next_hop) {
        iface.arp.pending.push(Pending { ip: next_hop, last: now, tries: 1 });
        request(iface, next_hop);
    }
}

pub fn input(iface: &mut Iface, p: &[u8], now: u64) {
    if p.len() < 28 || super::be16(p, 0) != 1 || super::be16(p, 2) != eth::TYPE_IPV4 || p[4] != 6 || p[5] != 4 {
        return;
    }
    let op = super::be16(p, 6);
    let sha: Mac = p[8..14].try_into().unwrap();
    let spa = super::ip_at(p, 14);
    let tpa = super::ip_at(p, 24);
    let me = iface.ip();
    let for_me = me != ZERO_IP && tpa == me;
    // RFC 826: refresh an existing entry; add one if the packet is for us.
    let waiting = iface.arp.pending.iter().any(|q| q.ip == spa);
    if spa != ZERO_IP && iface.arp.update(spa, sha, now, for_me || waiting) {
        resolved(iface, spa, sha);
    }
    if op == 1 && for_me {
        let r = packet(iface, 2, sha, spa);
        eth::send(iface, sha, eth::TYPE_ARP, &r);
    }
}

fn resolved(iface: &mut Iface, ip: Ip, mac: Mac) {
    iface.arp.pending.retain(|q| q.ip != ip);
    let mut i = 0;
    while i < iface.arp.queue.len() {
        if iface.arp.queue[i].0 == ip {
            let (_, pkt) = iface.arp.queue.remove(i);
            eth::send(iface, mac, eth::TYPE_IPV4, &pkt);
        } else {
            i += 1;
        }
    }
}

pub fn tick(iface: &mut Iface, now: u64) {
    iface.arp.cache.retain(|e| now.saturating_sub(e.t) < ENTRY_TTL_MS);
    let mut retry = Vec::new();
    let mut failed = Vec::new();
    for p in iface.arp.pending.iter_mut() {
        if now.saturating_sub(p.last) >= RETRY_MS {
            if p.tries >= TRIES {
                failed.push(p.ip);
            } else {
                p.tries += 1;
                p.last = now;
                retry.push(p.ip);
            }
        }
    }
    for ip in retry {
        request(iface, ip);
    }
    for ip in failed {
        log!("net: arp: no answer from {}", IpFmt(ip));
        iface.arp.pending.retain(|q| q.ip != ip);
        iface.arp.queue.retain(|q| q.0 != ip);
    }
}
