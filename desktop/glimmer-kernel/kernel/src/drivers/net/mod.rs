//! Networking: NIC drivers behind the `Nic` trait, and a small IPv4 stack
//! (Ethernet, ARP, IPv4, ICMP, UDP, DHCP, DNS, TCP).
//!
//! One interface for now (the first supported NIC). Everything is polled from
//! `drivers::poll`; the stack lives behind one spin lock, and the public API
//! (`tcp`, `udp`, `dns`, `icmp` functions) is non-blocking. `block_on` turns any of
//! it into a blocking call for code that runs outside the poll loop.

#![allow(dead_code)]

pub mod arp;
pub mod dhcp;
pub mod dns;
pub mod eth;
pub mod icmp;
pub mod intel;
pub mod ipv4;
mod selftest;
pub mod tcp;
pub mod udp;

use super::hal::{self, PciDevice};
use crate::log;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

// ---------------------------------------------------------------- NIC trait

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Link {
    pub up: bool,
    pub mbps: u32,
    pub full_duplex: bool,
}

/// What the stack needs from an Ethernet controller. Polled today; an interrupt
/// handler later calls `handle_irq` and then drains `recv` the same way.
pub trait Nic: Send {
    fn name(&self) -> &str;
    fn mac(&self) -> Mac;
    fn link(&self) -> Link;
    /// Queue one Ethernet frame (without FCS). False if the TX ring is full.
    fn send(&mut self, frame: &[u8]) -> bool;
    /// Copy the next received frame into `out`; None when the ring is empty.
    fn recv(&mut self, out: &mut [u8]) -> Option<usize>;
    /// Return completed TX descriptors to the free pool.
    fn reclaim_tx(&mut self) {}
    /// Acknowledge interrupt causes; returns the cause bits.
    fn handle_irq(&mut self) -> u32 {
        0
    }
}

/// Probe functions for every NIC driver, tried in order.
const DRIVERS: &[fn(&PciDevice) -> Option<Box<dyn Nic>>] = &[intel::probe];

// ---------------------------------------------------------------- basic types

pub type Mac = [u8; 6];
pub type Ip = [u8; 4];
pub const BROADCAST_MAC: Mac = [0xff; 6];
pub const BROADCAST_IP: Ip = [255; 4];
pub const ZERO_IP: Ip = [0; 4];

pub struct IpFmt(pub Ip);
impl core::fmt::Display for IpFmt {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{}.{}.{}.{}", self.0[0], self.0[1], self.0[2], self.0[3])
    }
}
pub struct MacFmt(pub Mac);
impl core::fmt::Display for MacFmt {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let m = self.0;
        write!(f, "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
    }
}

pub fn be16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}
pub fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
pub fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_be_bytes());
}
pub fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_be_bytes());
}
pub fn ip_at(b: &[u8], o: usize) -> Ip {
    [b[o], b[o + 1], b[o + 2], b[o + 3]]
}

pub fn now_ms() -> u64 {
    hal::now_ms()
}

// ---------------------------------------------------------------- interface

#[derive(Clone, Copy, Default, Debug)]
pub struct IpConfig {
    pub ip: Ip,
    pub mask: Ip,
    pub gateway: Ip,
    pub dns: Ip,
    pub lease_s: u32,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Stats {
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub tx_full: u64,
    pub rx_bad: u64,
    pub rx_fragments: u64,
}

/// The link layer and addressing: what every protocol needs to send.
pub struct Iface {
    pub nic: Box<dyn Nic>,
    pub mac: Mac,
    pub cfg: Option<IpConfig>,
    pub arp: arp::Arp,
    pub ip_id: u16,
    pub stats: Stats,
}

impl Iface {
    pub fn ip(&self) -> Ip {
        self.cfg.map(|c| c.ip).unwrap_or(ZERO_IP)
    }
    pub fn is_local(&self, dst: Ip) -> bool {
        match self.cfg {
            Some(c) => (0..4).all(|i| dst[i] & c.mask[i] == c.ip[i] & c.mask[i]),
            None => true,
        }
    }
    pub fn is_broadcast(&self, dst: Ip) -> bool {
        dst == BROADCAST_IP || self.cfg.is_some_and(|c| (0..4).all(|i| dst[i] | c.mask[i] == 0xff) && self.is_local(dst))
    }
    pub fn send_frame(&mut self, frame: &[u8]) -> bool {
        if self.nic.send(frame) {
            self.stats.tx_frames += 1;
            true
        } else {
            self.stats.tx_full += 1;
            false
        }
    }
}

pub struct Stack {
    pub iface: Iface,
    pub dhcp: dhcp::Dhcp,
    pub icmp: icmp::Icmp,
    pub udp: udp::Udp,
    pub dns: dns::Dns,
    pub tcp: tcp::Tcp,
    last_link: Link,
}

pub static STACK: hal::Spin<Option<Stack>> = hal::Spin::new(None);

/// Run `f` on the stack, if there is one.
pub fn with<T>(f: impl FnOnce(&mut Stack) -> T) -> Option<T> {
    STACK.lock().as_mut().map(f)
}

impl Stack {
    /// Receive and process up to `budget` frames, run timers, flush ACKs.
    fn poll(&mut self, budget: usize) {
        let now = now_ms();
        let link = self.iface.nic.link();
        if link != self.last_link {
            if link.up {
                log!("net: link up {} Mb/s {} duplex", link.mbps, if link.full_duplex { "full" } else { "half" });
            } else {
                log!("net: link down");
            }
            self.last_link = link;
        }
        let mut buf = [0u8; 2048];
        for _ in 0..budget {
            let Some(n) = self.iface.nic.recv(&mut buf) else { break };
            self.iface.stats.rx_frames += 1;
            eth::input(self, &buf[..n], now);
        }
        self.iface.nic.reclaim_tx();
        arp::tick(&mut self.iface, now);
        dhcp::tick(self, now);
        self.dns.tick(&mut self.iface, now);
        self.tcp.tick(&mut self.iface, now);
        self.tcp.flush(&mut self.iface, now);
    }
}

// ---------------------------------------------------------------- driver hooks

/// Probe NICs, bring the first one up and run DHCP (up to a few seconds).
/// Returns status lines for the screen.
pub fn init(devs: &[PciDevice]) -> Vec<String> {
    let mut nic = None;
    for d in devs.iter().filter(|d| d.class == 0x02) {
        if let Some(n) = DRIVERS.iter().find_map(|p| p(d)) {
            if nic.is_none() {
                nic = Some(n);
            } else {
                log!("net: {} found; only one interface is used for now", n.name());
            }
        } else {
            log!("net: no driver for network controller {:04x}:{:04x}", d.vendor, d.device);
        }
    }
    let Some(nic) = nic else {
        log!("net: no supported network controller");
        return alloc::vec![String::from("Network: no supported controller")];
    };
    let mac = nic.mac();
    *STACK.lock() = Some(Stack {
        iface: Iface { nic, mac, cfg: None, arp: arp::Arp::new(), ip_id: 1, stats: Stats::default() },
        dhcp: dhcp::Dhcp::new(mac),
        icmp: icmp::Icmp::default(),
        udp: udp::Udp::default(),
        dns: dns::Dns::default(),
        tcp: tcp::Tcp::new(),
        last_link: Link { up: false, mbps: 0, full_duplex: false },
    });
    let t0 = now_ms();
    if !block_on(5000, || with(|s| s.iface.nic.link().up).unwrap_or(false).then_some(())).is_some() {
        log!("net: no link after 5 s (cable?); DHCP keeps trying in the background");
    } else if block_on(6000, || config()).is_none() {
        log!("net: no DHCP lease yet; still trying in the background");
    }
    log!("net: init took {} ms", now_ms() - t0);
    status_lines()
}

/// One polling pass: the stack, then the built-in boot self-test.
pub fn poll() {
    poll_stack();
    selftest::poll();
}

/// One pass over the stack only (safe to call from blocking helpers).
pub fn poll_stack() {
    with(|s| s.poll(64));
}

/// Poll the stack until `f` returns Some, or `timeout_ms` passes.
/// Must not be called with the stack locked.
pub fn block_on<T>(timeout_ms: u64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let end = now_ms() + timeout_ms;
    loop {
        poll_stack();
        if let Some(v) = f() {
            return Some(v);
        }
        if now_ms() >= end {
            return None;
        }
        core::hint::spin_loop();
    }
}

/// The current IPv4 configuration (None until DHCP has a lease).
pub fn config() -> Option<IpConfig> {
    with(|s| s.iface.cfg).flatten()
}

pub fn stats() -> Option<Stats> {
    with(|s| s.iface.stats)
}

/// Lines for the screen: controller, MAC, link, addresses.
pub fn status_lines() -> Vec<String> {
    with(|s| {
        let mut v = Vec::new();
        v.push(format!("Network: {}  MAC {}", s.iface.nic.name(), MacFmt(s.iface.mac)));
        let l = s.iface.nic.link();
        v.push(if l.up {
            format!("Link: up, {} Mb/s {} duplex", l.mbps, if l.full_duplex { "full" } else { "half" })
        } else {
            String::from("Link: down")
        });
        v.push(match s.iface.cfg {
            Some(c) => format!(
                "IPv4 {} mask {}  gateway {}  DNS {}  (DHCP lease {} s)",
                IpFmt(c.ip), IpFmt(c.mask), IpFmt(c.gateway), IpFmt(c.dns), c.lease_s
            ),
            None => String::from("IPv4: waiting for DHCP"),
        });
        v
    })
    .unwrap_or_default()
}
