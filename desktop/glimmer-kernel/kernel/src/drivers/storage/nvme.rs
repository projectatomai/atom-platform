//! NVMe controller driver (NVM command set), polled.
//!
//! One admin queue pair and one I/O queue pair per controller, one command
//! in flight per queue. Data moves through a per-controller DMA bounce
//! buffer (physically contiguous), described with PRP1/PRP2 or a PRP list.
//! Interrupts are masked; the places where MSI-X completions would be
//! signaled are marked "MSI-X:".

use super::block::{BlockDevice, Error, RawDevice, WriteToken};
use crate::drivers::hal::{self, Dma, PciDevice, Spin};
use crate::log;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

const CAP: usize = 0x00;
const VS: usize = 0x08;
const INTMS: usize = 0x0c;
const CC: usize = 0x14;
const CSTS: usize = 0x1c;
const AQA: usize = 0x24;
const ASQ: usize = 0x28;
const ACQ: usize = 0x30;

const ADMIN_DEPTH: u16 = 32;
const IO_DEPTH: u16 = 64;
/// Bounce buffer size, in controller pages (512 KiB with 4 KiB pages).
const BOUNCE_PAGES: usize = 128;
const ADMIN_TIMEOUT_MS: u64 = 10_000;
const IO_TIMEOUT_MS: u64 = 30_000;

const OP_FLUSH: u8 = 0x00;
const OP_WRITE: u8 = 0x01;
const OP_READ: u8 = 0x02;
const ADM_CREATE_SQ: u8 = 0x01;
const ADM_CREATE_CQ: u8 = 0x05;
const ADM_IDENTIFY: u8 = 0x06;
const ADM_SET_FEATURES: u8 = 0x09;

struct Queue {
    qid: u16,
    sq: Dma,
    cq: Dma,
    depth: u16,
    tail: u16,
    head: u16,
    phase: bool,
    sq_db: usize,
    cq_db: usize,
    cid: u16,
    /// Set after a timeout: a late completion could otherwise be mistaken
    /// for a later command's. Recovery would be a controller reset.
    dead: bool,
}

struct Io {
    q: Queue,
    bounce: Dma,
    prp: Dma,
}

pub struct Controller {
    pub index: usize,
    regs: *mut u8,
    pub page: usize,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub version: u32,
    pub pci: String,
    /// Largest transfer per command, in bytes.
    max_xfer: usize,
    pub volatile_cache: bool,
    admin: Spin<Queue>,
    io: Spin<Option<Io>>,
}
unsafe impl Send for Controller {}
unsafe impl Sync for Controller {}

pub fn status_text(sct: u8, sc: u8) -> &'static str {
    match (sct, sc) {
        (0, 0x00) => "success",
        (0, 0x01) => "invalid command opcode",
        (0, 0x02) => "invalid field in command",
        (0, 0x03) => "command ID conflict",
        (0, 0x04) => "data transfer error",
        (0, 0x05) => "aborted: power loss",
        (0, 0x06) => "internal error",
        (0, 0x07) => "abort requested",
        (0, 0x08) => "aborted: SQ deleted",
        (0, 0x0a) => "invalid namespace or format",
        (0, 0x0b) => "invalid namespace or format",
        (0, 0x0c) => "command sequence error",
        (0, 0x0d) => "invalid SGL descriptor",
        (0, 0x0f) => "invalid PRP offset",
        (0, 0x80) => "LBA out of range",
        (0, 0x81) => "capacity exceeded",
        (0, 0x82) => "namespace not ready",
        (0, 0x83) => "reservation conflict",
        (1, 0x00) => "completion queue invalid",
        (1, 0x01) => "invalid queue identifier",
        (1, 0x02) => "invalid queue size",
        (1, 0x08) => "invalid interrupt vector",
        (1, 0x0b) => "invalid namespace or format",
        (1, 0x80) => "conflicting attributes",
        (1, 0x82) => "attempted write to read-only range",
        (2, 0x80) => "write fault",
        (2, 0x81) => "unrecovered read error",
        (2, 0x82) => "end-to-end guard check error",
        (2, 0x83) => "end-to-end application tag check error",
        (2, 0x84) => "end-to-end reference tag check error",
        (2, 0x85) => "compare failure",
        (2, 0x86) => "access denied",
        (2, 0x87) => "deallocated or unwritten block",
        (3, _) => "path related status",
        (7, _) => "vendor specific",
        _ => "unknown status",
    }
}

fn op_name(admin: bool, op: u8) -> &'static str {
    match (admin, op) {
        (false, OP_READ) => "READ",
        (false, OP_WRITE) => "WRITE",
        (false, OP_FLUSH) => "FLUSH",
        (true, ADM_IDENTIFY) => "IDENTIFY",
        (true, ADM_CREATE_CQ) => "CREATE IO CQ",
        (true, ADM_CREATE_SQ) => "CREATE IO SQ",
        (true, ADM_SET_FEATURES) => "SET FEATURES",
        _ => "command",
    }
}

fn ascii(b: &[u8]) -> String {
    let s: String = b.iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { ' ' }).collect();
    String::from(s.trim())
}

impl Queue {
    fn new(qid: u16, depth: u16, page: usize, dstrd: u32) -> Queue {
        let stride = 4usize << dstrd;
        Queue {
            qid,
            sq: hal::dma_alloc(depth as usize * 64, page),
            cq: hal::dma_alloc(depth as usize * 16, page),
            depth,
            tail: 0,
            head: 0,
            phase: true,
            sq_db: 0x1000 + (2 * qid as usize) * stride,
            cq_db: 0x1000 + (2 * qid as usize + 1) * stride,
            cid: 0,
            dead: false,
        }
    }
}

impl Controller {
    fn csts(&self) -> u32 {
        hal::r32(self.regs, CSTS)
    }

    /// Submit one command and poll for its completion. Returns CQE dword 0.
    fn submit(&self, q: &mut Queue, mut cmd: [u32; 16], timeout_ms: u64) -> Result<u32, Error> {
        let admin = q.qid == 0;
        let op = cmd[0] as u8;
        if q.dead {
            return Err(Error::Device(format!("nvme{} queue {} disabled after a timeout", self.index, q.qid)));
        }
        let cid = q.cid;
        q.cid = q.cid.wrapping_add(1);
        cmd[0] = (cmd[0] & 0xffff) | (cid as u32) << 16;
        let slot = unsafe { q.sq.as_ptr::<u32>().add(q.tail as usize * 16) };
        for (i, w) in cmd.iter().enumerate() {
            unsafe { core::ptr::write_volatile(slot.add(i), *w) };
        }
        q.tail = (q.tail + 1) % q.depth;
        hal::fence();
        hal::w32(self.regs, q.sq_db, q.tail as u32);

        // MSI-X: with interrupts, this is where the thread would sleep until
        // the queue's vector fires, then reap the CQ from the handler.
        let cqe = unsafe { q.cq.as_ptr::<u32>().add(q.head as usize * 4) };
        let phase = q.phase;
        let done = hal::wait_until(timeout_ms, || {
            let dw3 = unsafe { core::ptr::read_volatile(cqe.add(3)) };
            (dw3 >> 16 & 1 != 0) == phase
        });
        if !done {
            q.dead = true;
            let st = self.csts();
            log!(
                "nvme{}: {} timed out after {} ms on queue {} (CSTS {:#x}{})",
                self.index, op_name(admin, op), timeout_ms, q.qid, st, if st & 2 != 0 { ", controller fatal status" } else { "" }
            );
            return Err(Error::Timeout);
        }
        hal::fence();
        let dw0 = unsafe { core::ptr::read_volatile(cqe) };
        let dw3 = unsafe { core::ptr::read_volatile(cqe.add(3)) };
        q.head += 1;
        if q.head == q.depth {
            q.head = 0;
            q.phase = !q.phase;
        }
        hal::w32(self.regs, q.cq_db, q.head as u32);
        if dw3 as u16 != cid {
            log!("nvme{}: completion for cid {} while waiting for {}", self.index, dw3 as u16, cid);
        }
        let status = dw3 >> 17;
        let (sc, sct) = (status as u8, (status >> 8 & 7) as u8);
        if sc != 0 || sct != 0 {
            let dnr = status >> 14 & 1;
            let t = status_text(sct, sc);
            log!("nvme{}: {} failed: SCT {} SC {:#04x} ({}){}", self.index, op_name(admin, op), sct, sc, t, if dnr != 0 { ", do not retry" } else { "" });
            return Err(Error::Device(format!("nvme{} {}: SCT {} SC {:#04x} {}", self.index, op_name(admin, op), sct, sc, t)));
        }
        Ok(dw0)
    }

    fn admin(&self, op: u8, nsid: u32, prp1: u64, cdw10: u32, cdw11: u32) -> Result<u32, Error> {
        let mut c = [0u32; 16];
        c[0] = op as u32;
        c[1] = nsid;
        c[6] = prp1 as u32;
        c[7] = (prp1 >> 32) as u32;
        c[10] = cdw10;
        c[11] = cdw11;
        let mut q = self.admin.lock();
        self.submit(&mut q, c, ADMIN_TIMEOUT_MS)
    }

    /// Read or write whole blocks through the bounce buffer.
    fn rw(&self, nsid: u32, bs: usize, write: bool, mut lba: u64, rd: Option<&mut [u8]>, wr: Option<&[u8]>) -> Result<(), Error> {
        let mut io = self.io.lock();
        let io = io.as_mut().ok_or(Error::Device(String::from("no I/O queue")))?;
        let total = rd.as_ref().map(|b| b.len()).or(wr.map(|b| b.len())).unwrap_or(0);
        let max_blocks = (self.max_xfer / bs).min(65536).max(1);
        let page = self.page;
        let (mut rd, mut done) = (rd, 0usize);
        while done < total {
            let n = ((total - done) / bs).min(max_blocks);
            let bytes = n * bs;
            if let Some(w) = wr {
                io.bounce.slice()[..bytes].copy_from_slice(&w[done..done + bytes]);
            }
            let pages = bytes.div_ceil(page);
            let prp1 = io.bounce.phys;
            let prp2 = match pages {
                0 | 1 => 0,
                2 => io.bounce.phys + page as u64,
                _ => {
                    let list = io.prp.as_ptr::<u64>();
                    for i in 1..pages {
                        unsafe { core::ptr::write_volatile(list.add(i - 1), io.bounce.phys + (i * page) as u64) };
                    }
                    io.prp.phys
                }
            };
            let mut c = [0u32; 16];
            c[0] = if write { OP_WRITE } else { OP_READ } as u32;
            c[1] = nsid;
            c[6] = prp1 as u32;
            c[7] = (prp1 >> 32) as u32;
            c[8] = prp2 as u32;
            c[9] = (prp2 >> 32) as u32;
            c[10] = lba as u32;
            c[11] = (lba >> 32) as u32;
            c[12] = (n - 1) as u32;
            self.submit(&mut io.q, c, IO_TIMEOUT_MS)?;
            if let Some(r) = rd.as_mut() {
                r[done..done + bytes].copy_from_slice(&io.bounce.slice()[..bytes]);
            }
            done += bytes;
            lba += n as u64;
        }
        Ok(())
    }

    /// Test hook: read one 512-byte block from `nsid`, which need not exist
    /// (exercises error status decoding).
    pub(super) fn read_nsid(&self, nsid: u32) -> Result<(), Error> {
        let mut b = [0u8; 512];
        self.rw(nsid, 512, false, 0, Some(&mut b), None)
    }

    fn flush(&self, nsid: u32) -> Result<(), Error> {
        let mut io = self.io.lock();
        let io = io.as_mut().ok_or(Error::Device(String::from("no I/O queue")))?;
        let mut c = [0u32; 16];
        c[0] = OP_FLUSH as u32;
        c[1] = nsid;
        self.submit(&mut io.q, c, IO_TIMEOUT_MS).map(|_| ())
    }

    /// Orderly shutdown (CC.SHN = normal) so the drive flushes its cache.
    /// To be called before power-off or reboot once the kernel has those.
    pub fn shutdown(&self) {
        let cc = hal::r32(self.regs, CC);
        hal::w32(self.regs, CC, (cc & !(3 << 14)) | 1 << 14);
        hal::wait_until(5_000, || self.csts() >> 2 & 3 == 2);
    }
}

pub struct Namespace {
    pub ctrl: Arc<Controller>,
    pub nsid: u32,
    pub block_size: usize,
    pub blocks: u64,
    pub name: String,
}

impl BlockDevice for Namespace {
    fn block_size(&self) -> usize {
        self.block_size
    }
    fn num_blocks(&self) -> u64 {
        self.blocks
    }
    fn read_blocks(&self, lba: u64, buf: &mut [u8]) -> Result<(), Error> {
        if buf.len() % self.block_size != 0 || lba + (buf.len() / self.block_size) as u64 > self.blocks {
            return Err(Error::OutOfRange);
        }
        self.ctrl.rw(self.nsid, self.block_size, false, lba, Some(buf), None)
    }
    fn write_blocks(&self, lba: u64, _buf: &[u8]) -> Result<(), Error> {
        log!("storage: REFUSED write {} lba {}: whole-disk writes are never allowed", self.name, lba);
        Err(Error::Refused(format!("{}: whole-disk writes are never allowed", self.name)))
    }
}

impl RawDevice for Namespace {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn write_raw(&self, _t: &WriteToken, lba: u64, buf: &[u8]) -> Result<(), Error> {
        if buf.len() % self.block_size != 0 || lba + (buf.len() / self.block_size) as u64 > self.blocks {
            return Err(Error::OutOfRange);
        }
        self.ctrl.rw(self.nsid, self.block_size, true, lba, None, Some(buf))
    }
    fn flush_raw(&self, _t: &WriteToken) -> Result<(), Error> {
        self.ctrl.flush(self.nsid)
    }
}

/// Reset and enable one controller, identify it and its namespaces.
pub fn probe(index: usize, d: &PciDevice) -> Result<(Arc<Controller>, Vec<Arc<Namespace>>), String> {
    d.enable();
    let bar = d.bar(0);
    if bar == 0 {
        return Err(String::from("BAR0 is not a memory BAR"));
    }
    let size = hal::bar_size(d, 0);
    let regs = hal::map_mmio(bar, size.max(0x2000));
    let cap = hal::r64(regs, CAP);
    if cap == u64::MAX {
        return Err(String::from("registers read all-ones (device not responding)"));
    }
    let mqes = (cap & 0xffff) as u32 + 1;
    let dstrd = (cap >> 32 & 0xf) as u32;
    let to_ms = ((cap >> 24 & 0xff) * 500).max(500);
    let css = cap >> 37 & 0xff;
    let mpsmin = (cap >> 48 & 0xf) as u32;
    let page = 1usize << (12 + mpsmin);
    let vs = hal::r32(regs, VS);
    if css & 1 == 0 {
        return Err(String::from("controller does not support the NVM command set"));
    }
    log!(
        "nvme{}: {:02x}:{:02x}.{} BAR0 {:#x} ({} KiB), NVMe {}.{}, MQES {}, DSTRD {}, timeout {} ms, page {} KiB",
        index, d.bus, d.dev, d.func, bar, size >> 10, vs >> 16, vs >> 8 & 0xff, mqes, dstrd, to_ms, page >> 10
    );

    // Disable (reset). Wait for RDY to match EN before changing EN.
    let cc = hal::r32(regs, CC);
    if cc & 1 != 0 {
        hal::wait_until(to_ms, || hal::r32(regs, CSTS) & 1 == 1);
        hal::w32(regs, CC, cc & !1);
    }
    if !hal::wait_until(to_ms, || hal::r32(regs, CSTS) & 1 == 0) {
        return Err(format!("reset timed out (CSTS {:#x})", hal::r32(regs, CSTS)));
    }
    hal::w32(regs, INTMS, 0xffff_ffff); // polling; MSI-X: unmask per vector instead

    let mut c = Controller {
        index,
        regs,
        page,
        model: String::new(),
        serial: String::new(),
        firmware: String::new(),
        version: vs,
        pci: format!("{:02x}:{:02x}.{} {:04x}:{:04x}", d.bus, d.dev, d.func, d.vendor, d.device),
        max_xfer: BOUNCE_PAGES * page,
        volatile_cache: false,
        admin: Spin::new(Queue::new(0, ADMIN_DEPTH, page, dstrd)),
        io: Spin::new(None),
    };
    {
        let a = c.admin.lock();
        hal::w32(regs, AQA, (ADMIN_DEPTH as u32 - 1) << 16 | (ADMIN_DEPTH as u32 - 1));
        hal::w64(regs, ASQ, a.sq.phys);
        hal::w64(regs, ACQ, a.cq.phys);
    }
    // CSS=NVM, MPS=MPSMIN, AMS=round robin, IOSQES=64 B, IOCQES=16 B, EN.
    hal::w32(regs, CC, mpsmin << 7 | 6 << 16 | 4 << 20 | 1);
    let ok = hal::wait_until(to_ms, || hal::r32(regs, CSTS) & 3 != 0);
    let st = hal::r32(regs, CSTS);
    if !ok || st & 2 != 0 {
        return Err(format!("enable failed (CSTS {:#x}{})", st, if st & 2 != 0 { ", fatal status" } else { ", timeout" }));
    }

    // Identify Controller.
    let id = hal::dma_alloc(4096, page);
    c.admin(ADM_IDENTIFY, 0, id.phys, 1, 0).map_err(|e| format!("identify controller: {}", e))?;
    let b = id.slice();
    c.serial = ascii(&b[4..24]);
    c.model = ascii(&b[24..64]);
    c.firmware = ascii(&b[64..72]);
    let mdts = b[77];
    let nn = u32::from_le_bytes(b[516..520].try_into().unwrap());
    c.volatile_cache = b[525] & 1 != 0;
    if mdts != 0 {
        c.max_xfer = c.max_xfer.min(page << mdts);
    }
    log!(
        "nvme{}: model \"{}\" serial \"{}\" firmware \"{}\", {} namespace(s), max transfer {} KiB, volatile cache {}",
        index, c.model, c.serial, c.firmware, nn, c.max_xfer >> 10, if c.volatile_cache { "yes" } else { "no" }
    );

    // One I/O queue pair. MSI-X: set IEN and the vector in CREATE IO CQ.
    let _ = c.admin(ADM_SET_FEATURES, 0, 0, 0x07, 0); // Number of Queues = 1/1
    let depth = (IO_DEPTH as u32).min(mqes) as u16;
    let q = Queue::new(1, depth, page, dstrd);
    c.admin(ADM_CREATE_CQ, 0, q.cq.phys, (depth as u32 - 1) << 16 | 1, 1).map_err(|e| format!("create I/O CQ: {}", e))?;
    c.admin(ADM_CREATE_SQ, 0, q.sq.phys, (depth as u32 - 1) << 16 | 1, 1 << 16 | 1).map_err(|e| format!("create I/O SQ: {}", e))?;
    assert!(BOUNCE_PAGES - 1 <= page / 8);
    *c.io.lock() = Some(Io { q, bounce: hal::dma_alloc(BOUNCE_PAGES * page, page), prp: hal::dma_alloc(page, page) });
    let c = Arc::new(c);

    // Namespaces: the active list (NVMe 1.1+), else probe 1..=NN.
    let mut ids: Vec<u32> = Vec::new();
    for b in id.slice().iter_mut() {
        *b = 0;
    }
    if c.admin(ADM_IDENTIFY, 0, id.phys, 2, 0).is_ok() {
        for ch in id.slice()[..4096].chunks(4) {
            let v = u32::from_le_bytes(ch.try_into().unwrap());
            if v == 0 {
                break;
            }
            ids.push(v);
        }
    } else {
        ids.extend(1..=nn.min(64));
    }
    let mut nss = Vec::new();
    for nsid in ids {
        for b in id.slice().iter_mut() {
            *b = 0;
        }
        if c.admin(ADM_IDENTIFY, nsid, id.phys, 0, 0).is_err() {
            continue;
        }
        let b = id.slice();
        let nsze = u64::from_le_bytes(b[0..8].try_into().unwrap());
        if nsze == 0 {
            continue;
        }
        let flbas = b[26];
        let fmt = (flbas & 0xf) as usize | ((flbas >> 5 & 3) as usize) << 4;
        let lbaf = u32::from_le_bytes(b[128 + fmt * 4..132 + fmt * 4].try_into().unwrap());
        let ms = lbaf & 0xffff;
        let lbads = (lbaf >> 16 & 0xff) as u32;
        let name = format!("nvme{}n{}", index, nsid);
        if !(9..=16).contains(&lbads) {
            log!("nvme{}: {} has unsupported LBA size 2^{}; skipped", index, name, lbads);
            continue;
        }
        let bs = 1usize << lbads;
        if ms != 0 {
            log!("nvme{}: {} uses {} bytes of metadata per block (format {}); not supported, skipped", index, name, ms, fmt);
            continue;
        }
        if bs > c.max_xfer {
            continue;
        }
        log!(
            "nvme{}: {}: {} blocks x {} B = {} MiB (LBA format {} of {})",
            index, name, nsze, bs, (nsze * bs as u64) >> 20, fmt, b[25] as u32 + 1
        );
        nss.push(Arc::new(Namespace { ctrl: c.clone(), nsid, block_size: bs, blocks: nsze, name }));
    }
    Ok((c, nss))
}
