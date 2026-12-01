//! DNS stub resolver: A records over UDP to the DHCP-provided server.

use super::{udp, Iface, Ip, IpFmt, ZERO_IP};
use crate::log;
use alloc::string::String;
use alloc::vec::Vec;

const RETRY_MS: u64 = 2000;
const TRIES: u32 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    NoServer,
    Timeout,
    NotFound,
    ServerFailure(u8),
    BadName,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    Pending,
    Done(Ip),
    Failed(Error),
}

struct Query {
    handle: u32,
    id: u16,
    port: u16,
    name: String,
    server: Ip,
    tries: u32,
    sent: u64,
    answer: Answer,
}

#[derive(Default)]
pub struct Dns {
    queries: Vec<Query>,
    next: u32,
}

impl Dns {
    pub fn owns(&self, port: u16) -> bool {
        self.queries.iter().any(|q| q.port == port && q.answer == Answer::Pending)
    }

    pub fn input(&mut self, port: u16, src: Ip, sport: u16, p: &[u8]) {
        let Some(q) = self.queries.iter_mut().find(|q| q.port == port && q.answer == Answer::Pending) else { return };
        if sport != 53 || src != q.server || p.len() < 12 || super::be16(p, 0) != q.id || p[2] & 0x80 == 0 {
            return;
        }
        q.answer = parse(p);
        match q.answer {
            Answer::Done(ip) => log!("net: dns: {} is {}", q.name, IpFmt(ip)),
            Answer::Failed(e) => log!("net: dns: {}: {:?}", q.name, e),
            Answer::Pending => {}
        }
    }

    pub fn tick(&mut self, iface: &mut Iface, now: u64) {
        let mut resend = Vec::new();
        for q in self.queries.iter_mut().filter(|q| q.answer == Answer::Pending) {
            if now.saturating_sub(q.sent) >= RETRY_MS {
                if q.tries >= TRIES {
                    q.answer = Answer::Failed(Error::Timeout);
                    log!("net: dns: {}: no answer from {} after {} tries", q.name, IpFmt(q.server), q.tries);
                } else {
                    q.tries += 1;
                    q.sent = now;
                    resend.push((q.server, q.port, q.id, q.name.clone()));
                }
            }
        }
        for (server, port, id, name) in resend {
            send_query(iface, server, port, id, &name, now);
        }
    }
}

fn encode(name: &str, id: u16) -> Option<Vec<u8>> {
    let mut p = alloc::vec![0u8; 12];
    super::put16(&mut p, 0, id);
    super::put16(&mut p, 2, 0x0100); // recursion desired
    super::put16(&mut p, 4, 1);
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        p.push(label.len() as u8);
        p.extend_from_slice(label.as_bytes());
    }
    p.push(0);
    p.extend_from_slice(&[0, 1, 0, 1]); // A, IN
    if p.len() > 512 { None } else { Some(p) }
}

fn send_query(iface: &mut Iface, server: Ip, port: u16, id: u16, name: &str, now: u64) {
    if let Some(p) = encode(name, id) {
        let src = iface.ip();
        udp::send_raw(iface, src, port, server, 53, &p, now);
    }
}

/// Skip a (possibly compressed) name; returns the offset after it.
fn skip_name(p: &[u8], mut o: usize) -> Option<usize> {
    loop {
        let l = *p.get(o)? as usize;
        if l == 0 {
            return Some(o + 1);
        }
        if l & 0xc0 == 0xc0 {
            return Some(o + 2);
        }
        o += 1 + l;
    }
}

fn parse(p: &[u8]) -> Answer {
    let rcode = p[3] & 0xf;
    if rcode == 3 {
        return Answer::Failed(Error::NotFound);
    }
    if rcode != 0 {
        return Answer::Failed(Error::ServerFailure(rcode));
    }
    let qd = super::be16(p, 4);
    let an = super::be16(p, 6);
    let mut o = 12;
    for _ in 0..qd {
        let Some(n) = skip_name(p, o) else { return Answer::Failed(Error::ServerFailure(0xff)) };
        o = n + 4;
    }
    for _ in 0..an {
        let Some(n) = skip_name(p, o) else { break };
        if n + 10 > p.len() {
            break;
        }
        let ty = super::be16(p, n);
        let class = super::be16(p, n + 2);
        let rdlen = super::be16(p, n + 8) as usize;
        let rd = n + 10;
        if rd + rdlen > p.len() {
            break;
        }
        if ty == 1 && class == 1 && rdlen == 4 {
            return Answer::Done(super::ip_at(p, rd));
        }
        o = rd + rdlen; // CNAME and others: the A record follows
    }
    Answer::Failed(Error::NotFound)
}

// ---------------------------------------------------------------- public API

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Lookup(pub u32);

/// Start resolving `name`; poll `result` with the returned handle.
pub fn resolve(name: &str) -> Option<Lookup> {
    super::with(|s| {
        let now = super::now_ms();
        let server = s.iface.cfg.map(|c| c.dns).unwrap_or(ZERO_IP);
        let handle = s.dns.next;
        s.dns.next += 1;
        let port = s.udp.ephemeral();
        let id = (crate::arch::rdtsc() as u16) ^ handle as u16;
        let mut q = Query { handle, id, port, name: String::from(name), server, tries: 1, sent: now, answer: Answer::Pending };
        if server == ZERO_IP {
            q.answer = Answer::Failed(Error::NoServer);
        } else if encode(name, id).is_none() {
            q.answer = Answer::Failed(Error::BadName);
        } else {
            log!("net: dns: asking {} for {}", IpFmt(server), name);
            send_query(&mut s.iface, server, port, id, name, now);
        }
        s.dns.queries.push(q);
        Lookup(handle)
    })
}

/// The answer so far. A finished query is forgotten once its result is read.
pub fn result(h: Lookup) -> Answer {
    super::with(|s| {
        let Some(i) = s.dns.queries.iter().position(|q| q.handle == h.0) else { return Answer::Failed(Error::Timeout) };
        let a = s.dns.queries[i].answer;
        if a != Answer::Pending {
            s.dns.queries.remove(i);
        }
        a
    })
    .unwrap_or(Answer::Failed(Error::NoServer))
}

/// Blocking lookup (polls the stack); not for use inside the poll loop.
pub fn resolve_blocking(name: &str, timeout_ms: u64) -> Result<Ip, Error> {
    let Some(h) = resolve(name) else { return Err(Error::NoServer) };
    match super::block_on(timeout_ms, || match result(h) {
        Answer::Pending => None,
        a => Some(a),
    }) {
        Some(Answer::Done(ip)) => Ok(ip),
        Some(Answer::Failed(e)) => Err(e),
        _ => Err(Error::Timeout),
    }
}
