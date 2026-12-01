//! TCP (RFC 9293), client and server.
//!
//! - Three-way handshake both ways, MSS option, FIN/RST handling, TIME-WAIT.
//! - Sliding window: sends up to min(peer window, congestion window); advertises
//!   the free space of a 64 KiB receive buffer (no window scaling) and sends a
//!   window update when the application drains it.
//! - Retransmission with an RFC 6298 RTO (Karn's rule, exponential backoff),
//!   go-back-N from the oldest unacknowledged byte; fast retransmit after three
//!   duplicate ACKs; Reno-style slow start / congestion avoidance; zero-window probes.
//! - Out-of-order segments inside the window are queued and merged once the gap
//!   is filled; each one is answered at once with a duplicate ACK so the peer can
//!   fast-retransmit (no SACK yet).
//!
//! The API is socket-like and non-blocking: `connect`, `listen`, `accept`, `send`,
//! `recv`, `close`, `abort`, `state`.

use super::{ipv4, Iface, Ip, IpFmt};
use crate::log;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

pub const BUF_CAP: usize = 64 * 1024;
const MAX_WND: usize = 65535;
const OUR_MSS: u16 = (ipv4::MTU - ipv4::HDR - 20) as u16;
const DEFAULT_MSS: u16 = 536;
const RTO_INIT: u64 = 1000;
const RTO_MIN: u64 = 300; // above the common 200 ms delayed-ACK timer
const RTO_MAX: u64 = 60_000;
const SYN_TRIES: u32 = 6;
const DATA_TRIES: u32 = 12;
const TIME_WAIT_MS: u64 = 2000; // 2*MSL, shortened: we have no reuse pressure
const PERSIST_MS: u64 = 500;

/// Test hook: when non-zero, drop every Nth TCP segment in each direction
/// (used by the boot self-test to exercise retransmission).
pub static TEST_LOSS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LOSS_RX: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LOSS_TX: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

fn lose(counter: &core::sync::atomic::AtomicU32) -> bool {
    use core::sync::atomic::Ordering::Relaxed;
    let n = TEST_LOSS.load(Relaxed);
    n != 0 && counter.fetch_add(1, Relaxed) % n == n - 1
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Closed,
    SynSent,
    SynRcvd,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    Refused,
    Reset,
    TimedOut,
    NoSuchSocket,
    Closed,
    NoNetwork,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TcpSocket(pub u32);
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TcpListener(pub u16);

fn lt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}
fn le(a: u32, b: u32) -> bool {
    !lt(b, a)
}

struct Tcb {
    id: u32,
    state: State,
    error: Option<Error>,
    lport: u16,
    rip: Ip,
    rport: u16,
    listener: Option<u16>,
    app_closed: bool,
    // send side
    iss: u32,
    snd_una: u32,
    snd_nxt: u32,
    snd_wnd: u32,
    snd_wl1: u32,
    snd_wl2: u32,
    mss: u32,
    cwnd: u32,
    ssthresh: u32,
    dupacks: u32,
    tx: VecDeque<u8>, // tx[0] is the byte at sequence snd_una (once established)
    fin_queued: bool,
    fin_sent: bool,
    fin_acked: bool,
    // receive side
    rcv_nxt: u32,
    rx: VecDeque<u8>,
    ooo: Vec<(u32, Vec<u8>, bool)>, // out-of-order segments: (seq, data, FIN)
    adv_wnd: u32,
    ack_due: bool,
    peer_fin: bool,
    // timers
    srtt: u64,
    rttvar: u64,
    rto: u64,
    rtx_at: Option<u64>,
    retries: u32,
    rtt_probe: Option<(u32, u64)>,
    persist_at: Option<u64>,
    tw_end: u64,
    // stats
    bytes_in: u64,
    bytes_out: u64,
    retransmits: u32,
}

impl Tcb {
    fn new(id: u32, lport: u16, rip: Ip, rport: u16, iss: u32) -> Tcb {
        Tcb {
            id,
            state: State::Closed,
            error: None,
            lport,
            rip,
            rport,
            listener: None,
            app_closed: false,
            iss,
            snd_una: iss,
            snd_nxt: iss.wrapping_add(1),
            snd_wnd: 0,
            snd_wl1: 0,
            snd_wl2: 0,
            mss: DEFAULT_MSS as u32,
            cwnd: 10 * DEFAULT_MSS as u32,
            ssthresh: u32::MAX,
            dupacks: 0,
            tx: VecDeque::new(),
            fin_queued: false,
            fin_sent: false,
            fin_acked: false,
            rcv_nxt: 0,
            rx: VecDeque::new(),
            ooo: Vec::new(),
            adv_wnd: 0,
            ack_due: false,
            peer_fin: false,
            srtt: 0,
            rttvar: 0,
            rto: RTO_INIT,
            rtx_at: None,
            retries: 0,
            rtt_probe: None,
            persist_at: None,
            tw_end: 0,
            bytes_in: 0,
            bytes_out: 0,
            retransmits: 0,
        }
    }

    fn rcv_wnd(&self) -> u32 {
        (BUF_CAP - self.rx.len()).min(MAX_WND) as u32
    }

    fn set_mss(&mut self, peer: Option<u16>) {
        self.mss = peer.unwrap_or(DEFAULT_MSS).min(OUR_MSS).max(64) as u32;
        self.cwnd = 10 * self.mss;
    }

    fn rtt_sample(&mut self, r: u64) {
        if self.srtt == 0 {
            self.srtt = r.max(1);
            self.rttvar = r / 2;
        } else {
            let d = self.srtt.abs_diff(r);
            self.rttvar = (3 * self.rttvar + d) / 4;
            self.srtt = (7 * self.srtt + r) / 8;
        }
        self.rto = (self.srtt + (4 * self.rttvar).max(10)).clamp(RTO_MIN, RTO_MAX);
    }

    fn enter_time_wait(&mut self, now: u64) {
        self.state = State::TimeWait;
        self.tw_end = now + TIME_WAIT_MS;
        self.rtx_at = None;
    }

    fn close_with(&mut self, e: Option<Error>) {
        if self.state != State::Closed {
            self.state = State::Closed;
            if self.error.is_none() {
                self.error = e;
            }
        }
        self.rtx_at = None;
        self.persist_at = None;
    }
}

struct Listener {
    port: u16,
    backlog: usize,
    ready: VecDeque<u32>,
}

pub struct Tcp {
    socks: Vec<Tcb>,
    listeners: Vec<Listener>,
    next_id: u32,
    next_port: u16,
    pub resets_sent: u64,
}

impl Tcp {
    pub fn new() -> Tcp {
        Tcp { socks: Vec::new(), listeners: Vec::new(), next_id: 1, next_port: (crate::arch::rdtsc() % 16000) as u16, resets_sent: 0 }
    }

    fn find(&mut self, id: u32) -> Option<&mut Tcb> {
        self.socks.iter_mut().find(|t| t.id == id)
    }

    fn ephemeral(&mut self) -> u16 {
        loop {
            self.next_port = self.next_port.wrapping_add(1);
            let p = 49152 + self.next_port % 16384;
            if !self.socks.iter().any(|t| t.lport == p) {
                return p;
            }
        }
    }

    /// Run retransmission, persist and TIME-WAIT timers; free finished sockets.
    pub fn tick(&mut self, iface: &mut Iface, now: u64) {
        for t in self.socks.iter_mut() {
            if t.state == State::TimeWait && now >= t.tw_end {
                t.close_with(None);
            }
            if let Some(at) = t.persist_at {
                if now >= at && t.state != State::Closed {
                    // Zero-window probe: one byte past the window.
                    t.persist_at = Some(now + PERSIST_MS.max(t.rto));
                    let off = t.snd_nxt.wrapping_sub(t.snd_una) as usize;
                    if t.snd_wnd == 0 && off < t.tx.len() {
                        let b = [t.tx[off]];
                        let (seq, ack) = (t.snd_nxt, t.rcv_nxt);
                        segment(iface, t, seq, ack, ACK, &b, false, now);
                    } else {
                        t.persist_at = None;
                    }
                }
            }
            let Some(at) = t.rtx_at else { continue };
            if now < at {
                continue;
            }
            let limit = if matches!(t.state, State::SynSent | State::SynRcvd) { SYN_TRIES } else { DATA_TRIES };
            if t.retries >= limit {
                log!("net: tcp: {}:{} timed out in {:?}", IpFmt(t.rip), t.rport, t.state);
                let (seq, ack) = (t.snd_nxt, t.rcv_nxt);
                segment(iface, t, seq, ack, RST | ACK, &[], false, now);
                t.close_with(Some(Error::TimedOut));
                continue;
            }
            t.retries += 1;
            t.retransmits += 1;
            t.rto = (t.rto * 2).min(RTO_MAX);
            t.rtt_probe = None; // Karn: no samples from retransmitted data
            t.rtx_at = Some(now + t.rto);
            match t.state {
                State::SynSent => {
                    let iss = t.iss;
                    segment(iface, t, iss, 0, SYN, &[], true, now);
                }
                State::SynRcvd => {
                    let (iss, ack) = (t.iss, t.rcv_nxt);
                    segment(iface, t, iss, ack, SYN | ACK, &[], true, now);
                }
                State::Closed | State::TimeWait | State::FinWait2 => t.rtx_at = None,
                _ => {
                    // Go back to the oldest unacknowledged byte.
                    let flight = t.snd_nxt.wrapping_sub(t.snd_una);
                    t.ssthresh = (flight / 2).max(2 * t.mss);
                    t.cwnd = t.mss;
                    t.snd_nxt = t.snd_una;
                    if t.fin_sent && !t.fin_acked {
                        t.fin_sent = false;
                    }
                    output(iface, t, now);
                }
            }
        }
        // Free sockets nobody can reach any more.
        // (A listener's child that dies before accept is skipped by `accept`.)
        self.socks.retain(|t| {
            let free = t.state == State::Closed && (t.app_closed || t.listener.is_some());
            if free && t.app_closed {
                log!(
                    "net: tcp: {}:{} <-> port {} finished: {} bytes in, {} out, {} retransmits{}",
                    IpFmt(t.rip),
                    t.rport,
                    t.lport,
                    t.bytes_in,
                    t.bytes_out,
                    t.retransmits,
                    match t.error {
                        Some(e) => alloc::format!(", {:?}", e),
                        None => alloc::string::String::new(),
                    }
                );
            }
            !free
        });
    }

    /// Send pending ACKs (coalesced over one receive batch) and window updates.
    pub fn flush(&mut self, iface: &mut Iface, now: u64) {
        for t in self.socks.iter_mut() {
            if matches!(t.state, State::Closed | State::SynSent | State::SynRcvd) {
                continue;
            }
            // Window update once the application has freed a good amount of space.
            let w = t.rcv_wnd();
            if w > t.adv_wnd && w - t.adv_wnd >= (2 * t.mss).min(BUF_CAP as u32 / 2) {
                t.ack_due = true;
            }
            if t.ack_due {
                let (seq, ack) = (t.snd_nxt, t.rcv_nxt);
                segment(iface, t, seq, ack, ACK, &[], false, now);
            }
        }
    }
}

// ---------------------------------------------------------------- segments out

/// Build and send one segment for `t`.
#[allow(clippy::too_many_arguments)]
fn segment(iface: &mut Iface, t: &mut Tcb, seq: u32, ack: u32, flags: u8, data: &[u8], mss_opt: bool, now: u64) {
    let hlen = if mss_opt { 24 } else { 20 };
    let mut p = alloc::vec![0u8; hlen + data.len()];
    super::put16(&mut p, 0, t.lport);
    super::put16(&mut p, 2, t.rport);
    super::put32(&mut p, 4, seq);
    super::put32(&mut p, 8, if flags & ACK != 0 { ack } else { 0 });
    p[12] = (hlen as u8 / 4) << 4;
    p[13] = flags;
    let wnd = t.rcv_wnd();
    super::put16(&mut p, 14, wnd as u16);
    if mss_opt {
        p[20] = 2;
        p[21] = 4;
        super::put16(&mut p, 22, OUR_MSS);
    }
    p[hlen..].copy_from_slice(data);
    let src = iface.ip();
    let c = ipv4::pseudo_checksum(src, t.rip, ipv4::PROTO_TCP, &p);
    super::put16(&mut p, 16, c);
    if !lose(&LOSS_TX) {
        ipv4::send(iface, t.rip, ipv4::PROTO_TCP, &p, now);
    }
    if flags & ACK != 0 {
        t.adv_wnd = wnd;
        t.ack_due = false;
    }
}

/// Answer a segment that has no connection with a reset.
fn reset_for(iface: &mut Iface, src: Ip, sport: u16, dport: u16, seq: u32, ack: u32, flags: u8, dlen: usize, now: u64) {
    let mut p = alloc::vec![0u8; 20];
    super::put16(&mut p, 0, dport);
    super::put16(&mut p, 2, sport);
    if flags & ACK != 0 {
        super::put32(&mut p, 4, ack);
        p[13] = RST;
    } else {
        let len = dlen as u32 + (flags & SYN != 0) as u32 + (flags & FIN != 0) as u32;
        super::put32(&mut p, 8, seq.wrapping_add(len));
        p[13] = RST | ACK;
    }
    p[12] = 5 << 4;
    let c = ipv4::pseudo_checksum(iface.ip(), src, ipv4::PROTO_TCP, &p);
    super::put16(&mut p, 16, c);
    ipv4::send(iface, src, ipv4::PROTO_TCP, &p, now);
}

/// Send whatever data (and FIN) the windows allow.
fn output(iface: &mut Iface, t: &mut Tcb, now: u64) {
    if !matches!(t.state, State::Established | State::CloseWait | State::FinWait1 | State::Closing | State::LastAck) {
        return;
    }
    loop {
        let flight = t.snd_nxt.wrapping_sub(t.snd_una);
        let sent = (flight as usize).min(t.tx.len());
        let unsent = if t.fin_sent { 0 } else { t.tx.len() - sent };
        let wnd = t.snd_wnd.min(t.cwnd);
        if unsent > 0 {
            let room = wnd.saturating_sub(flight) as usize;
            if room == 0 {
                if t.snd_wnd == 0 && flight == 0 && t.persist_at.is_none() {
                    t.persist_at = Some(now + PERSIST_MS);
                }
                break;
            }
            let n = unsent.min(t.mss as usize).min(room);
            // Sender-side silly window avoidance: no small segment while data is in flight.
            if n < t.mss as usize && n < unsent && flight > 0 {
                break;
            }
            let data: Vec<u8> = t.tx.range(sent..sent + n).copied().collect();
            let flags = if n == unsent { ACK | PSH } else { ACK };
            let (seq, ack) = (t.snd_nxt, t.rcv_nxt);
            segment(iface, t, seq, ack, flags, &data, false, now);
            if t.rtt_probe.is_none() && t.retries == 0 {
                t.rtt_probe = Some((seq.wrapping_add(n as u32), now));
            }
            t.snd_nxt = t.snd_nxt.wrapping_add(n as u32);
            t.bytes_out += n as u64;
            t.persist_at = None;
            if t.rtx_at.is_none() {
                t.rtx_at = Some(now + t.rto);
            }
            continue;
        }
        // FIN takes one sequence number: send it only when the peer's window has room
        // (otherwise it is dropped; the next window update brings us back here).
        if t.fin_queued && !t.fin_sent && (flight < t.snd_wnd || t.retries > 0) {
            let (seq, ack) = (t.snd_nxt, t.rcv_nxt);
            segment(iface, t, seq, ack, FIN | ACK, &[], false, now);
            t.snd_nxt = t.snd_nxt.wrapping_add(1);
            t.fin_sent = true;
            t.state = match t.state {
                State::Established => State::FinWait1,
                State::CloseWait => State::LastAck,
                s => s,
            };
            if t.rtx_at.is_none() {
                t.rtx_at = Some(now + t.rto);
            }
        }
        break;
    }
}

// ---------------------------------------------------------------- segments in

struct Seg<'a> {
    sport: u16,
    dport: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    wnd: u32,
    mss: Option<u16>,
    data: &'a [u8],
}

fn parse(p: &[u8]) -> Option<Seg<'_>> {
    if p.len() < 20 {
        return None;
    }
    let off = (p[12] >> 4) as usize * 4;
    if off < 20 || off > p.len() {
        return None;
    }
    let mut mss = None;
    let mut o = &p[20..off];
    while let [kind, rest @ ..] = o {
        match *kind {
            0 => break,
            1 => o = rest,
            _ => {
                let [len, ..] = rest else { break };
                let len = *len as usize;
                if len < 2 || len > o.len() {
                    break;
                }
                if *kind == 2 && len == 4 {
                    mss = Some(u16::from_be_bytes([o[2], o[3]]));
                }
                o = &o[len..];
            }
        }
    }
    Some(Seg {
        sport: super::be16(p, 0),
        dport: super::be16(p, 2),
        seq: super::be32(p, 4),
        ack: super::be32(p, 8),
        flags: p[13],
        wnd: super::be16(p, 14) as u32,
        mss,
        data: &p[off..],
    })
}

fn isn() -> u32 {
    // Clock-driven ISN (RFC 9293 3.4.1) plus TSC noise.
    let t = crate::arch::rdtsc();
    ((super::hal::now_ns() / 4000) as u32).wrapping_add((t ^ (t >> 29)) as u32 & 0x00ff_ffff)
}

pub fn input(tcp: &mut Tcp, iface: &mut Iface, src: Ip, dst: Ip, p: &[u8], now: u64) {
    if ipv4::pseudo_checksum(src, dst, ipv4::PROTO_TCP, p) != 0 {
        iface.stats.rx_bad += 1;
        return;
    }
    let Some(s) = parse(p) else { return };
    if lose(&LOSS_RX) {
        return;
    }
    let idx = tcp
        .socks
        .iter()
        .position(|t| t.state != State::Closed && t.lport == s.dport && t.rport == s.sport && t.rip == src);
    let Some(idx) = idx else {
        if s.flags & RST != 0 {
            return;
        }
        // A new connection for a listener?
        if s.flags & (SYN | ACK) == SYN {
            let pending = tcp.socks.iter().filter(|t| t.listener == Some(s.dport) && t.state == State::SynRcvd).count();
            if let Some(l) = tcp.listeners.iter().find(|l| l.port == s.dport) {
                if l.ready.len() + pending >= l.backlog {
                    return; // backlog full: let the peer retry its SYN
                }
                let id = tcp.next_id;
                tcp.next_id += 1;
                let mut t = Tcb::new(id, s.dport, src, s.sport, isn());
                t.listener = Some(s.dport);
                t.state = State::SynRcvd;
                t.rcv_nxt = s.seq.wrapping_add(1);
                t.snd_wnd = s.wnd;
                t.snd_wl1 = s.seq;
                t.set_mss(s.mss);
                t.rtt_probe = Some((t.iss.wrapping_add(1), now));
                t.rtx_at = Some(now + t.rto);
                let (iss, ack) = (t.iss, t.rcv_nxt);
                segment(iface, &mut t, iss, ack, SYN | ACK, &[], true, now);
                tcp.socks.push(t);
                return;
            }
        }
        tcp.resets_sent += 1;
        reset_for(iface, src, s.sport, s.dport, s.seq, s.ack, s.flags, s.data.len(), now);
        return;
    };
    let t = &mut tcp.socks[idx];
    let established_now = process(iface, t, &s, now);
    if established_now {
        if let Some(port) = t.listener {
            let id = t.id;
            if let Some(l) = tcp.listeners.iter_mut().find(|l| l.port == port) {
                l.ready.push_back(id);
            }
        }
    }
}

/// The RFC 9293 3.10.7 segment-arrival rules. Returns true when a passive
/// open has just completed.
fn process(iface: &mut Iface, t: &mut Tcb, s: &Seg, now: u64) -> bool {
    if t.state == State::SynSent {
        let ack_ok = s.flags & ACK != 0 && lt(t.iss, s.ack) && le(s.ack, t.snd_nxt);
        if s.flags & ACK != 0 && !ack_ok {
            if s.flags & RST == 0 {
                reset_for(iface, t.rip, t.rport, t.lport, s.seq, s.ack, s.flags, s.data.len(), now);
            }
            return false;
        }
        if s.flags & RST != 0 {
            if ack_ok {
                log!("net: tcp: connection to {}:{} refused", IpFmt(t.rip), t.rport);
                t.close_with(Some(Error::Refused));
            }
            return false;
        }
        if s.flags & SYN != 0 {
            t.rcv_nxt = s.seq.wrapping_add(1);
            t.set_mss(s.mss);
            if ack_ok {
                t.snd_una = s.ack;
                t.snd_wnd = s.wnd;
                t.snd_wl1 = s.seq;
                t.snd_wl2 = s.ack;
                t.state = State::Established;
                t.rtx_at = None;
                t.retries = 0;
                if let Some((_, at)) = t.rtt_probe.take() {
                    t.rtt_sample(now - at);
                }
                log!("net: tcp: connected to {}:{} from port {} (mss {})", IpFmt(t.rip), t.rport, t.lport, t.mss);
                t.ack_due = true;
                output(iface, t, now);
            } else {
                // Simultaneous open.
                t.state = State::SynRcvd;
                let (iss, ack) = (t.iss, t.rcv_nxt);
                segment(iface, t, iss, ack, SYN | ACK, &[], true, now);
            }
        }
        return false;
    }

    // A retransmitted SYN while we wait for the handshake ACK: repeat the SYN-ACK.
    if t.state == State::SynRcvd && s.flags & SYN != 0 && s.seq.wrapping_add(1) == t.rcv_nxt {
        let (iss, ack) = (t.iss, t.rcv_nxt);
        segment(iface, t, iss, ack, SYN | ACK, &[], true, now);
        return false;
    }
    // 1. Sequence number acceptable?
    let seg_len = s.data.len() as u32 + (s.flags & SYN != 0) as u32 + (s.flags & FIN != 0) as u32;
    let wnd = t.rcv_wnd();
    let in_wnd = |x: u32| le(t.rcv_nxt, x) && lt(x, t.rcv_nxt.wrapping_add(wnd));
    let ok = match (seg_len, wnd) {
        (0, 0) => s.seq == t.rcv_nxt,
        (0, _) => in_wnd(s.seq),
        (_, 0) => false,
        _ => in_wnd(s.seq) || in_wnd(s.seq.wrapping_add(seg_len - 1)),
    };
    if !ok {
        if s.flags & RST == 0 {
            t.ack_due = true; // duplicate ACK tells the peer where we are
        }
        return false;
    }
    // 2. RST
    if s.flags & RST != 0 {
        if t.state != State::SynRcvd || t.listener.is_none() {
            log!("net: tcp: connection with {}:{} reset by peer", IpFmt(t.rip), t.rport);
        }
        t.close_with(Some(Error::Reset));
        return false;
    }
    // 3. SYN in the window: challenge ACK (RFC 5961).
    if s.flags & SYN != 0 {
        t.ack_due = true;
        return false;
    }
    // 4. ACK
    if s.flags & ACK == 0 {
        return false;
    }
    let mut established_now = false;
    if t.state == State::SynRcvd {
        if lt(t.snd_una, s.ack) && le(s.ack, t.snd_nxt) {
            t.state = State::Established;
            t.snd_una = t.iss.wrapping_add(1); // the SYN is acknowledged
            t.snd_wnd = s.wnd;
            t.snd_wl1 = s.seq;
            t.snd_wl2 = s.ack;
            t.rtx_at = None;
            t.retries = 0;
            if let Some((_, at)) = t.rtt_probe.take() {
                t.rtt_sample(now - at);
            }
            established_now = true;
        } else {
            reset_for(iface, t.rip, t.rport, t.lport, s.seq, s.ack, s.flags, s.data.len(), now);
            return false;
        }
    }
    if lt(t.snd_nxt, s.ack) {
        t.ack_due = true; // acknowledges something we never sent
        return established_now;
    }
    if lt(t.snd_una, s.ack) {
        let acked = s.ack.wrapping_sub(t.snd_una);
        let data_acked = (acked as usize).min(t.tx.len());
        t.tx.drain(..data_acked);
        if t.fin_sent && s.ack == t.snd_nxt {
            t.fin_acked = true;
        }
        t.snd_una = s.ack;
        t.dupacks = 0;
        t.retries = 0;
        if let Some((seq, at)) = t.rtt_probe {
            if le(seq, s.ack) {
                t.rtt_probe = None;
                t.rtt_sample(now - at);
            }
        }
        // Slow start, then congestion avoidance.
        if t.cwnd < t.ssthresh {
            t.cwnd = t.cwnd.saturating_add((acked).min(t.mss));
        } else {
            t.cwnd = t.cwnd.saturating_add((t.mss * t.mss / t.cwnd).max(1));
        }
        t.rtx_at = if t.snd_una == t.snd_nxt { None } else { Some(now + t.rto) };
    } else if s.ack == t.snd_una && s.data.is_empty() && s.wnd == t.snd_wnd && t.snd_una != t.snd_nxt && s.flags & FIN == 0 {
        t.dupacks += 1;
        if t.dupacks == 3 {
            // Fast retransmit of the first unacknowledged segment.
            let flight = t.snd_nxt.wrapping_sub(t.snd_una);
            t.ssthresh = (flight / 2).max(2 * t.mss);
            t.cwnd = t.ssthresh;
            let n = (t.mss as usize).min(t.tx.len());
            if n > 0 {
                let data: Vec<u8> = t.tx.range(..n).copied().collect();
                let (seq, ack) = (t.snd_una, t.rcv_nxt);
                segment(iface, t, seq, ack, ACK, &data, false, now);
                t.retransmits += 1;
                t.rtt_probe = None;
            }
        }
    }
    // Window update (RFC 9293 3.10.7.4).
    if lt(t.snd_wl1, s.seq) || (t.snd_wl1 == s.seq && le(t.snd_wl2, s.ack)) {
        t.snd_wnd = s.wnd;
        t.snd_wl1 = s.seq;
        t.snd_wl2 = s.ack;
        if s.wnd > 0 {
            t.persist_at = None;
        }
    }
    if t.fin_acked {
        match t.state {
            State::FinWait1 => t.state = State::FinWait2,
            State::Closing => t.enter_time_wait(now),
            State::LastAck => {
                t.close_with(None);
                return established_now;
            }
            _ => {}
        }
    }

    // 5. Data.
    let mut fin_seq = (s.flags & FIN != 0).then(|| s.seq.wrapping_add(s.data.len() as u32));
    if (!s.data.is_empty() || fin_seq.is_some()) && matches!(t.state, State::Established | State::FinWait1 | State::FinWait2) {
        let mut seq = s.seq;
        let mut data = s.data;
        if lt(seq, t.rcv_nxt) {
            let skip = (t.rcv_nxt.wrapping_sub(seq) as usize).min(data.len());
            data = &data[skip..];
            seq = seq.wrapping_add(skip as u32);
        }
        if seq != t.rcv_nxt {
            // Out of order: keep it if it fits in the window, and send a
            // duplicate ACK right away (not coalesced) so the peer fast-retransmits.
            let off = seq.wrapping_sub(t.rcv_nxt) as usize;
            let queued: usize = t.ooo.iter().map(|e| e.1.len()).sum();
            if off + data.len() <= t.rcv_wnd() as usize && queued + data.len() <= BUF_CAP && !t.ooo.iter().any(|e| e.0 == seq) {
                t.ooo.push((seq, data.to_vec(), fin_seq.is_some()));
            }
            let (sq, ack) = (t.snd_nxt, t.rcv_nxt);
            segment(iface, t, sq, ack, ACK, &[], false, now);
            return established_now;
        }
        let take = data.len().min(BUF_CAP - t.rx.len());
        t.rx.extend(&data[..take]);
        t.rcv_nxt = t.rcv_nxt.wrapping_add(take as u32);
        t.bytes_in += take as u64;
        t.ack_due = true;
        if take < data.len() {
            return established_now; // the rest (and any FIN) comes again
        }
        // Fill in from the out-of-order queue.
        while let Some(i) = t.ooo.iter().position(|e| le(e.0, t.rcv_nxt)) {
            let (q, d, fin) = t.ooo.swap_remove(i);
            let end = q.wrapping_add(d.len() as u32);
            if lt(t.rcv_nxt, end) {
                let skip = t.rcv_nxt.wrapping_sub(q) as usize;
                let n = (d.len() - skip).min(BUF_CAP - t.rx.len());
                t.rx.extend(&d[skip..skip + n]);
                t.rcv_nxt = t.rcv_nxt.wrapping_add(n as u32);
                t.bytes_in += n as u64;
            }
            if fin && end == t.rcv_nxt {
                fin_seq = Some(end);
            }
        }
    }

    // 6. FIN
    if fin_seq == Some(t.rcv_nxt) && !t.peer_fin {
        t.ooo.clear();
        t.rcv_nxt = t.rcv_nxt.wrapping_add(1);
        t.peer_fin = true;
        t.ack_due = true;
        match t.state {
            State::Established => t.state = State::CloseWait,
            State::FinWait1 => {
                if t.fin_acked {
                    t.enter_time_wait(now)
                } else {
                    t.state = State::Closing
                }
            }
            State::FinWait2 => t.enter_time_wait(now),
            _ => {}
        }
    } else if s.flags & FIN != 0 && t.state == State::TimeWait {
        t.ack_due = true;
        t.tw_end = now + TIME_WAIT_MS;
    }
    output(iface, t, now);
    established_now
}

// ---------------------------------------------------------------- public API

/// Start connecting to `ip:port`. Poll `state` until Established (or an error).
pub fn connect(ip: Ip, port: u16) -> Result<TcpSocket, Error> {
    super::with(|s| {
        if s.iface.cfg.is_none() {
            return Err(Error::NoNetwork);
        }
        let now = super::now_ms();
        let id = s.tcp.next_id;
        s.tcp.next_id += 1;
        let lport = s.tcp.ephemeral();
        let mut t = Tcb::new(id, lport, ip, port, isn());
        t.state = State::SynSent;
        t.rtt_probe = Some((t.iss.wrapping_add(1), now));
        t.rtx_at = Some(now + t.rto);
        let iss = t.iss;
        segment(&mut s.iface, &mut t, iss, 0, SYN, &[], true, now);
        s.tcp.socks.push(t);
        Ok(TcpSocket(id))
    })
    .unwrap_or(Err(Error::NoNetwork))
}

/// Accept connections on `port`, queueing up to `backlog` of them.
pub fn listen(port: u16, backlog: usize) -> Option<TcpListener> {
    super::with(|s| {
        if s.tcp.listeners.iter().any(|l| l.port == port) {
            return None;
        }
        s.tcp.listeners.push(Listener { port, backlog: backlog.max(1), ready: VecDeque::new() });
        log!("net: tcp: listening on port {}", port);
        Some(TcpListener(port))
    })
    .flatten()
}

/// Take one established connection, if any.
pub fn accept(l: TcpListener) -> Option<(TcpSocket, Ip, u16)> {
    super::with(|s| {
        let lst = s.tcp.listeners.iter_mut().find(|x| x.port == l.0)?;
        while let Some(id) = lst.ready.pop_front() {
            if let Some(t) = s.tcp.socks.iter_mut().find(|t| t.id == id) {
                t.listener = None; // owned by the application now
                return Some((TcpSocket(id), t.rip, t.rport));
            }
        }
        None
    })
    .flatten()
}

pub fn unlisten(l: TcpListener) {
    super::with(|s| s.tcp.listeners.retain(|x| x.port != l.0));
}

/// Queue data; returns how many bytes were taken (0 when the buffer is full).
pub fn send(h: TcpSocket, data: &[u8]) -> Result<usize, Error> {
    super::with(|s| {
        let now = super::now_ms();
        let t = s.tcp.socks.iter_mut().find(|t| t.id == h.0).ok_or(Error::NoSuchSocket)?;
        if !matches!(t.state, State::SynSent | State::SynRcvd | State::Established | State::CloseWait) || t.fin_queued {
            return Err(t.error.unwrap_or(Error::Closed));
        }
        let n = data.len().min(BUF_CAP - t.tx.len());
        t.tx.extend(&data[..n]);
        output(&mut s.iface, t, now);
        Ok(n)
    })
    .unwrap_or(Err(Error::NoNetwork))
}

/// Read received data. Ok(0) means nothing is buffered right now; `eof` tells
/// whether more can still arrive.
pub fn recv(h: TcpSocket, buf: &mut [u8]) -> Result<usize, Error> {
    super::with(|s| {
        let t = s.tcp.find(h.0).ok_or(Error::NoSuchSocket)?;
        let n = buf.len().min(t.rx.len());
        if n == 0 {
            if let Some(e) = t.error {
                return Err(e);
            }
        }
        for (i, b) in t.rx.drain(..n).enumerate() {
            buf[i] = b;
        }
        Ok(n)
    })
    .unwrap_or(Err(Error::NoNetwork))
}

/// True once the peer has sent FIN and all its data has been read.
pub fn eof(h: TcpSocket) -> bool {
    super::with(|s| s.tcp.find(h.0).map(|t| (t.peer_fin || t.state == State::Closed) && t.rx.is_empty()).unwrap_or(true))
        .unwrap_or(true)
}

/// Bytes queued but not yet acknowledged by the peer.
pub fn unacked(h: TcpSocket) -> usize {
    super::with(|s| s.tcp.find(h.0).map(|t| t.tx.len()).unwrap_or(0)).unwrap_or(0)
}

pub fn state(h: TcpSocket) -> State {
    super::with(|s| s.tcp.find(h.0).map(|t| t.state).unwrap_or(State::Closed)).unwrap_or(State::Closed)
}

pub fn error(h: TcpSocket) -> Option<Error> {
    super::with(|s| s.tcp.find(h.0).and_then(|t| t.error)).flatten()
}

/// (bytes in, bytes out, retransmissions, smoothed RTT ms)
pub fn stats(h: TcpSocket) -> (u64, u64, u32, u64) {
    super::with(|s| s.tcp.find(h.0).map(|t| (t.bytes_in, t.bytes_out, t.retransmits, t.srtt)).unwrap_or_default())
        .unwrap_or_default()
}

/// Graceful close: FIN after all queued data. The socket is freed once the
/// connection has fully closed; the handle must not be used afterwards.
pub fn close(h: TcpSocket) {
    super::with(|s| {
        let now = super::now_ms();
        let Some(t) = s.tcp.socks.iter_mut().find(|t| t.id == h.0) else { return };
        t.app_closed = true;
        match t.state {
            State::SynSent => t.close_with(None),
            State::SynRcvd | State::Established | State::CloseWait => {
                if t.state == State::SynRcvd {
                    let (seq, ack) = (t.snd_nxt, t.rcv_nxt);
                    segment(&mut s.iface, t, seq, ack, RST | ACK, &[], false, now);
                    t.close_with(None);
                } else {
                    t.fin_queued = true;
                    output(&mut s.iface, t, now);
                }
            }
            _ => {}
        }
    });
}

/// Abortive close: send RST and free the socket.
pub fn abort(h: TcpSocket) {
    super::with(|s| {
        let now = super::now_ms();
        let Some(t) = s.tcp.socks.iter_mut().find(|t| t.id == h.0) else { return };
        if !matches!(t.state, State::Closed | State::SynSent | State::TimeWait) {
            let (seq, ack) = (t.snd_nxt, t.rcv_nxt);
            segment(&mut s.iface, t, seq, ack, RST | ACK, &[], false, now);
        }
        t.app_closed = true;
        t.close_with(Some(Error::Closed));
    });
}
