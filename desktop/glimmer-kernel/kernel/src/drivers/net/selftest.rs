//! Boot self-test of the network stack. Runs only on QEMU user networking
//! (gateway 10.0.2.2), never on a real LAN. Non-blocking: driven from `net::poll`.
//!
//! 1. Ping the gateway three times.
//! 2. Resolve a name through the DHCP-provided DNS server.
//! 3. TCP client: connect to 10.0.2.2:7777 (a host test server), upload
//!    UP bytes, download DOWN bytes, check both with FNV-1a, close.
//!    Protocol: the kernel sends "GLIMMER-TEST UP <n> DOWN <m>\n" and n pattern
//!    bytes; the server replies with m pattern bytes and closes. Round 2 repeats it
//!    while dropping every 40th TCP segment each way to exercise retransmission.
//! 4. TCP server: a tiny HTTP server on port 80 (`/` status, `/big?n=N` N bytes
//!    of the test pattern), reachable from the host through a hostfwd.

use super::{dns, icmp, tcp, Ip, IpFmt};
use crate::log;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const QEMU_GW: Ip = [10, 0, 2, 2];
const HOST_PORT: u16 = 7777;
const UP: usize = 100_000;
const DOWN: usize = 200_000;
const DNS_NAME: &str = "example.com";

/// The test byte stream: byte i of any test transfer.
pub fn pattern(i: usize) -> u8 {
    ((i.wrapping_mul(31)) ^ (i >> 8)) as u8
}

pub struct Fnv(pub u32);
impl Fnv {
    pub fn new() -> Fnv {
        Fnv(0x811c_9dc5)
    }
    pub fn add(&mut self, b: &[u8]) {
        for &x in b {
            self.0 = (self.0 ^ x as u32).wrapping_mul(0x0100_0193);
        }
    }
}

enum Client {
    Idle,
    Connecting(tcp::TcpSocket, u64),
    Running { s: tcp::TcpSocket, t0: u64, header: Vec<u8>, sent_hdr: usize, up: usize, down: usize, fnv: Fnv, bad: usize },
    Closing(tcp::TcpSocket, u64),
    Done,
}

struct Conn {
    s: tcp::TcpSocket,
    peer: Ip,
    req: Vec<u8>,
    resp: Vec<u8>,
    body_len: usize,
    sent: usize,
    started: bool,
    t0: u64,
}

struct Test {
    started: bool,
    start_ms: u64,
    pings_sent: u16,
    ping_ok: u16,
    ping_done: bool,
    dns: Option<dns::Lookup>,
    client: Client,
    http: Option<tcp::TcpListener>,
    conns: Vec<Conn>,
    round: u8,
}

static TEST: super::hal::Spin<Test> = super::hal::Spin::new(Test {
    started: false,
    start_ms: 0,
    pings_sent: 0,
    ping_ok: 0,
    ping_done: false,
    dns: None,
    client: Client::Idle,
    http: None,
    conns: Vec::new(),
    round: 0,
});

pub fn poll() {
    // The test calls the stack API, so it must run with the stack unlocked.
    let mut t = TEST.lock();
    let now = super::now_ms();
    if !t.started {
        let Some(cfg) = super::config() else { return };
        if cfg.gateway != QEMU_GW {
            return;
        }
        t.started = true;
        t.start_ms = now;
        log!("net: selftest: QEMU user network detected, starting");
        t.http = tcp::listen(80, 8);
        t.dns = dns::resolve(DNS_NAME);
    }
    pings(&mut t, now);
    if let Some(h) = t.dns {
        match dns::result(h) {
            dns::Answer::Pending => {}
            a => {
                log!("net: selftest: dns {} -> {:?}", DNS_NAME, a);
                t.dns = None;
            }
        }
    }
    client(&mut t, now);
    server(&mut t, now);
}

fn pings(t: &mut Test, now: u64) {
    if t.ping_done {
        return;
    }
    let elapsed = now - t.start_ms;
    if t.pings_sent < 3 && elapsed >= t.pings_sent as u64 * 1000 {
        icmp::ping(QEMU_GW, 56);
        t.pings_sent += 1;
    }
    for r in icmp::replies() {
        t.ping_ok += 1;
        log!("net: selftest: ping reply from {} seq={} time={} ms", IpFmt(r.from), r.seq, r.rtt_ms);
    }
    if elapsed > 5000 {
        log!("net: selftest: ping {}: {}/{} replies", IpFmt(QEMU_GW), t.ping_ok, t.pings_sent);
        t.ping_done = true;
    }
}

fn client(t: &mut Test, now: u64) {
    let mut buf = [0u8; 4096];
    loop {
        match &mut t.client {
            Client::Done if t.round == 1 => t.client = Client::Idle,
            Client::Done => {
                tcp::TEST_LOSS.store(0, core::sync::atomic::Ordering::Relaxed);
                return;
            }
            Client::Idle => {
                // Round 1: clean path. Round 2: drop every 40th segment both ways.
                t.round += 1;
                if t.round == 2 {
                    log!("net: selftest: tcp client round 2: dropping every 40th TCP segment in each direction");
                    tcp::TEST_LOSS.store(40, core::sync::atomic::Ordering::Relaxed);
                }
                t.client = match tcp::connect(QEMU_GW, HOST_PORT) {
                    Ok(s) => Client::Connecting(s, now),
                    Err(e) => {
                        log!("net: selftest: tcp connect failed: {:?}", e);
                        t.round = 2;
                        Client::Done
                    }
                };
                return;
            }
            Client::Connecting(s, t0) => {
                let s = *s;
                match tcp::state(s) {
                    tcp::State::Established => {
                        let header = format!("GLIMMER-TEST UP {} DOWN {}\n", UP, DOWN).into_bytes();
                        t.client = Client::Running { s, t0: *t0, header, sent_hdr: 0, up: 0, down: 0, fnv: Fnv::new(), bad: 0 };
                    }
                    tcp::State::Closed => {
                        log!("net: selftest: tcp client: connect to {}:{} failed: {:?}", IpFmt(QEMU_GW), HOST_PORT, tcp::error(s));
                        tcp::close(s);
                        t.round = 2;
                        t.client = Client::Done;
                    }
                    _ => return,
                }
            }
            Client::Running { s, t0, header, sent_hdr, up, down, fnv, bad } => {
                let s = *s;
                // Upload: header, then the pattern.
                while *sent_hdr < header.len() {
                    match tcp::send(s, &header[*sent_hdr..]) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => *sent_hdr += n,
                    }
                }
                while *sent_hdr == header.len() && *up < UP {
                    let n = (UP - *up).min(buf.len());
                    for (i, b) in buf[..n].iter_mut().enumerate() {
                        *b = pattern(*up + i);
                    }
                    match tcp::send(s, &buf[..n]) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => *up += k,
                    }
                }
                // Download.
                loop {
                    match tcp::recv(s, &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            for (i, &b) in buf[..n].iter().enumerate() {
                                if b != pattern(*down + i) {
                                    *bad += 1;
                                }
                            }
                            fnv.add(&buf[..n]);
                            *down += n;
                        }
                    }
                }
                if tcp::eof(s) {
                    let ms = now - *t0;
                    let (_, _, rtx, srtt) = tcp::stats(s);
                    log!(
                        "net: selftest: tcp client: sent {} bytes, received {} bytes fnv1a={:#010x} mismatches={} in {} ms (retransmits {}, srtt {} ms)",
                        *up, *down, fnv.0, *bad, ms, rtx, srtt
                    );
                    if *down == DOWN && *bad == 0 && *up == UP {
                        log!("net: selftest: tcp client round {}: PASS", t.round);
                    } else {
                        log!("net: selftest: tcp client round {}: FAIL ({:?})", t.round, tcp::error(s));
                    }
                    tcp::close(s);
                    t.client = Client::Closing(s, now);
                }
                return;
            }
            Client::Closing(s, t0) => {
                let st = tcp::state(*s);
                if matches!(st, tcp::State::Closed | tcp::State::TimeWait) {
                    log!("net: selftest: tcp client: closed cleanly ({:?})", st);
                    t.client = Client::Done;
                } else if now - *t0 > 10_000 {
                    log!("net: selftest: tcp client: close stuck in {:?}", st);
                    t.client = Client::Done;
                }
                return;
            }
        }
    }
}

fn server(t: &mut Test, now: u64) {
    let Some(l) = t.http else { return };
    while let Some((s, ip, port)) = tcp::accept(l) {
        log!("net: selftest: http: connection from {}:{}", IpFmt(ip), port);
        t.conns.push(Conn { s, peer: ip, req: Vec::new(), resp: Vec::new(), body_len: 0, sent: 0, started: false, t0: now });
    }
    let mut buf = [0u8; 4096];
    t.conns.retain_mut(|c| {
        if !c.started {
            while let Ok(n) = tcp::recv(c.s, &mut buf) {
                if n == 0 {
                    break;
                }
                c.req.extend_from_slice(&buf[..n]);
            }
            let complete = c.req.windows(4).any(|w| w == b"\r\n\r\n");
            if !complete {
                if tcp::eof(c.s) || c.req.len() > 8192 || now - c.t0 > 10_000 {
                    tcp::abort(c.s);
                    return false;
                }
                return true;
            }
            let line = String::from_utf8_lossy(&c.req[..c.req.iter().position(|&b| b == b'\r').unwrap_or(0)]).into_owned();
            let path = line.split(' ').nth(1).unwrap_or("/");
            let (status, body_len, text) = if let Some(n) = path.strip_prefix("/big?n=") {
                let n = n.parse::<usize>().unwrap_or(0).min(16 << 20);
                ("200 OK", n, String::new())
            } else if path == "/" {
                let mut s = String::from("Glimmer kernel network status\n");
                for l in super::status_lines() {
                    s.push_str(&l);
                    s.push('\n');
                }
                ("200 OK", s.len(), s)
            } else {
                ("404 Not Found", 10, String::from("not found\n"))
            };
            log!("net: selftest: http: {} -> {} ({} bytes)", line, status, body_len);
            c.resp = format!(
                "HTTP/1.0 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                status,
                if text.is_empty() && body_len > 0 { "application/octet-stream" } else { "text/plain" },
                body_len,
                text
            )
            .into_bytes();
            c.body_len = if text.is_empty() { body_len } else { 0 };
            c.started = true;
        }
        // Stream the header, then the pattern body.
        loop {
            let hdr = c.resp.len();
            if c.sent < hdr {
                match tcp::send(c.s, &c.resp[c.sent..]) {
                    Ok(0) => return true,
                    Ok(n) => c.sent += n,
                    Err(_) => return finish(c, now),
                }
                continue;
            }
            let off = c.sent - hdr;
            if off >= c.body_len {
                break;
            }
            let n = (c.body_len - off).min(buf.len());
            for (i, b) in buf[..n].iter_mut().enumerate() {
                *b = pattern(off + i);
            }
            match tcp::send(c.s, &buf[..n]) {
                Ok(0) => return true,
                Ok(k) => c.sent += k,
                Err(_) => return finish(c, now),
            }
        }
        finish(c, now)
    });
}

fn finish(c: &mut Conn, now: u64) -> bool {
    let (_, _, rtx, _) = tcp::stats(c.s);
    log!(
        "net: selftest: http: response of {} bytes queued for {} in {} ms (retransmits so far {}), closing",
        c.sent,
        IpFmt(c.peer),
        now - c.t0,
        rtx
    );
    tcp::close(c.s);
    false
}
