//! USB mass storage: Bulk-Only Transport with SCSI commands (INQUIRY, TEST
//! UNIT READY, READ CAPACITY, READ(10), WRITE(10), SYNCHRONIZE CACHE).
//!
//! A stick found during enumeration is probed right away (with the
//! controller in hand) and queued; `mount_pending()` hands it to the storage
//! layer later, outside the USB lock, because every block read or write
//! takes that lock again. Writes go through storage's block-layer policy
//! like any disk: on a stick's boot partition only `\EFI\GLIMMER\` is
//! writable.

use super::xhci::{self, Xhci};
use crate::drivers::hal::{self, Dma};
use crate::drivers::storage::block::{BlockDevice, Error, RawDevice, WriteToken};
use crate::log;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const CBW_SIG: u32 = 0x4342_5355;
const CSW_SIG: u32 = 0x5342_5355;
/// Bytes per data transfer: one TRB, one 64 KiB-aligned buffer.
const CHUNK: usize = 64 << 10;

pub struct Msc {
    pub ctrl: usize,
    pub slot: u8,
    pub iface: u8,
    pub dci_in: u8,
    pub dci_out: u8,
    pub ep_in: u8,
    pub ep_out: u8,
    pub lun: u8,
    pub path: String,
    pub vendor: String,
    pub product: String,
    pub block_size: usize,
    pub blocks: u64,
    tag: AtomicU32,
    gone: AtomicBool,
    buf: Dma,
    io: crate::drivers::storage::Lock<()>,
}

unsafe impl Send for Msc {}
unsafe impl Sync for Msc {}

static PENDING: hal::Spin<Vec<Arc<Msc>>> = hal::Spin::new(Vec::new());
static ATTACHED: hal::Spin<Vec<Arc<Msc>>> = hal::Spin::new(Vec::new());

enum Dir<'a> {
    None,
    In(usize),
    Out(&'a [u8]),
}

impl Msc {
    /// One BOT command. `In(n)` data lands in `self.buf[..n]`.
    fn command(&self, hc: &mut Xhci, cdb: &[u8], dir: Dir) -> Result<usize, String> {
        let tag = self.tag.fetch_add(1, Ordering::Relaxed);
        let (len, din) = match &dir {
            Dir::None => (0, false),
            Dir::In(n) => (*n, true),
            Dir::Out(d) => (d.len(), false),
        };
        // CBW goes in the last 31 bytes region of the buffer's first page
        // after the data area: use a separate page-sized area at offset CHUNK.
        let cbw_off = CHUNK;
        {
            let b = &mut self.buf.slice()[cbw_off..cbw_off + 31];
            b.fill(0);
            b[0..4].copy_from_slice(&CBW_SIG.to_le_bytes());
            b[4..8].copy_from_slice(&tag.to_le_bytes());
            b[8..12].copy_from_slice(&(len as u32).to_le_bytes());
            b[12] = if din { 0x80 } else { 0 };
            b[13] = self.lun;
            b[14] = cdb.len() as u8;
            b[15..15 + cdb.len()].copy_from_slice(cdb);
        }
        let phys = self.buf.phys;
        hc.bulk(self.slot, self.dci_out, phys + cbw_off as u64, 31, 2000).map_err(|c| format!("CBW failed (code {})", c))?;
        let mut moved = 0;
        if len > 0 {
            if let Dir::Out(d) = dir {
                self.buf.slice()[..d.len()].copy_from_slice(d);
            }
            let dci = if din { self.dci_in } else { self.dci_out };
            match hc.bulk(self.slot, dci, phys, len as u32, 10_000) {
                Ok(n) => moved = n,
                Err(xhci::CC_STALL) => self.clear_halt(hc, if din { self.ep_in } else { self.ep_out }),
                Err(c) => return Err(format!("data phase failed (code {})", c)),
            }
        }
        // CSW, retrying once after clearing a stalled IN endpoint.
        let csw_off = CHUNK + 64;
        let mut r = hc.bulk(self.slot, self.dci_in, phys + csw_off as u64, 13, 2000);
        if r == Err(xhci::CC_STALL) {
            self.clear_halt(hc, self.ep_in);
            r = hc.bulk(self.slot, self.dci_in, phys + csw_off as u64, 13, 2000);
        }
        let n = r.map_err(|c| format!("CSW failed (code {})", c))?;
        let c = &self.buf.slice()[csw_off..csw_off + 13];
        if n < 13 || u32::from_le_bytes([c[0], c[1], c[2], c[3]]) != CSW_SIG || u32::from_le_bytes([c[4], c[5], c[6], c[7]]) != tag {
            self.reset_recovery(hc);
            return Err(String::from("bad CSW; reset the device"));
        }
        match c[12] {
            0 => Ok(moved),
            1 => Err(String::from("command failed")),
            _ => {
                self.reset_recovery(hc);
                Err(String::from("phase error; reset the device"))
            }
        }
    }

    fn clear_halt(&self, hc: &mut Xhci, ep: u8) {
        let _ = hc.control(self.slot, 0x02, 1, 0, ep as u16, 0, &[]);
    }

    fn reset_recovery(&self, hc: &mut Xhci) {
        let _ = hc.control(self.slot, 0x21, 0xff, 0, self.iface as u16, 0, &[]);
        self.clear_halt(hc, self.ep_in);
        self.clear_halt(hc, self.ep_out);
    }

    fn sense(&self, hc: &mut Xhci) -> String {
        match self.command(hc, &[0x03, 0, 0, 0, 18, 0], Dir::In(18)) {
            Ok(_) => {
                let b = &self.buf.slice()[..18];
                format!("sense key {:#x} asc {:#04x} ascq {:#04x}", b[2] & 0xf, b[12], b[13])
            }
            Err(e) => e,
        }
    }

    fn rw10(&self, hc: &mut Xhci, write: bool, lba: u64, blocks: u16, data: Option<&[u8]>) -> Result<usize, String> {
        let l = (lba as u32).to_be_bytes();
        let n = blocks.to_be_bytes();
        let cdb = [if write { 0x2a } else { 0x28 }, 0, l[0], l[1], l[2], l[3], 0, n[0], n[1], 0];
        let bytes = blocks as usize * self.block_size;
        let r = if write { self.command(hc, &cdb, Dir::Out(data.unwrap())) } else { self.command(hc, &cdb, Dir::In(bytes)) };
        match r {
            Ok(m) if m == bytes => Ok(m),
            Ok(m) => Err(format!("short transfer ({} of {} bytes)", m, bytes)),
            Err(e) if e == "command failed" => Err(format!("{} ({})", e, self.sense(hc))),
            Err(e) => Err(e),
        }
    }

    /// Run `f` with this stick's controller, waiting for the USB lock.
    fn with_hc<R>(&self, f: impl FnOnce(&mut Xhci) -> Result<R, Error>) -> Result<R, Error> {
        if self.gone.load(Ordering::Relaxed) {
            return Err(Error::Device(String::from("USB stick removed")));
        }
        let _io = self.io.lock();
        super::with_controllers_wait(|l| match l.get_mut(self.ctrl) {
            Some(hc) if hc.dev_index(self.slot).is_some() => f(hc),
            _ => Err(Error::Device(String::from("USB stick removed"))),
        })
    }

    fn io(&self, write: bool, lba: u64, data_in: Option<&[u8]>, out: Option<&mut [u8]>) -> Result<(), Error> {
        let bs = self.block_size;
        let total = data_in.map(|d| d.len()).or(out.as_ref().map(|o| o.len())).unwrap_or(0);
        if total % bs != 0 || lba + (total / bs) as u64 > self.blocks || lba + (total / bs) as u64 > u32::MAX as u64 {
            return Err(Error::OutOfRange);
        }
        let per = (CHUNK / bs).min(0xffff);
        let mut out = out;
        self.with_hc(|hc| {
            let mut done = 0;
            while done < total {
                let nblk = ((total - done) / bs).min(per);
                let nbytes = nblk * bs;
                let at = lba + (done / bs) as u64;
                let mut tries = 0;
                loop {
                    let r = if write {
                        self.rw10(hc, true, at, nblk as u16, Some(&data_in.unwrap()[done..done + nbytes]))
                    } else {
                        self.rw10(hc, false, at, nblk as u16, None)
                    };
                    match r {
                        Ok(_) => break,
                        Err(e) if tries < 2 => {
                            tries += 1;
                            log!("usb-storage: {}: {} at lba {}: {}; retrying", self.path, if write { "write" } else { "read" }, at, e);
                        }
                        Err(e) => return Err(Error::Device(e)),
                    }
                }
                if let Some(o) = out.as_deref_mut() {
                    o[done..done + nbytes].copy_from_slice(&self.buf.slice()[..nbytes]);
                }
                done += nbytes;
            }
            Ok(())
        })
    }
}

impl BlockDevice for Msc {
    fn block_size(&self) -> usize {
        self.block_size
    }
    fn num_blocks(&self) -> u64 {
        self.blocks
    }
    fn read_blocks(&self, lba: u64, buf: &mut [u8]) -> Result<(), Error> {
        self.io(false, lba, None, Some(buf))
    }
    fn write_blocks(&self, _lba: u64, _buf: &[u8]) -> Result<(), Error> {
        Err(Error::Refused(String::from("whole-disk writes are never allowed")))
    }
}

impl RawDevice for Msc {
    fn name(&self) -> String {
        format!("usb{}", self.slot)
    }
    fn write_raw(&self, _t: &WriteToken, lba: u64, buf: &[u8]) -> Result<(), Error> {
        self.io(true, lba, Some(buf), None)
    }
    fn flush_raw(&self, _t: &WriteToken) -> Result<(), Error> {
        self.with_hc(|hc| {
            // SYNCHRONIZE CACHE(10); sticks without a cache may refuse it.
            let _ = self.command(hc, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], Dir::None);
            Ok(())
        })
    }
}

/// Bulk endpoints of a mass-storage interface, from the config descriptor:
/// (interface, (in addr, mps, burst), (out addr, mps, burst)).
pub fn parse(cfg: &[u8]) -> Option<(u8, (u8, u16, u8), (u8, u16, u8))> {
    let mut iface: Option<u8> = None;
    let (mut ein, mut eout) = (None, None);
    let mut last_in = true;
    let mut i = 0;
    while i + 2 <= cfg.len() {
        let len = cfg[i] as usize;
        if len < 2 || i + len > cfg.len() {
            break;
        }
        let d = &cfg[i..i + len];
        match d[1] {
            4 if len >= 9 => {
                if ein.is_some() && eout.is_some() {
                    break;
                }
                // Mass storage, SCSI transparent, Bulk-Only; alternate setting 0.
                iface = if d[3] == 0 && d[5] == 8 && d[6] == 6 && d[7] == 0x50 { Some(d[2]) } else { None };
                ein = None;
                eout = None;
            }
            5 if len >= 7 && iface.is_some() && d[3] & 3 == 2 => {
                let mps = u16::from_le_bytes([d[4], d[5]]) & 0x7ff;
                if d[2] & 0x80 != 0 {
                    ein = Some((d[2], mps, 0));
                    last_in = true;
                } else {
                    eout = Some((d[2], mps, 0));
                    last_in = false;
                }
            }
            0x30 if len >= 6 => {
                let e = if last_in { ein.as_mut() } else { eout.as_mut() };
                if let Some(e) = e {
                    e.2 = d[2];
                }
            }
            _ => {}
        }
        i += len;
    }
    Some((iface?, ein?, eout?))
}

/// Probe a configured mass-storage device and queue it for mounting.
pub fn attach(hc: &mut Xhci, ctrl: usize, slot: u8, iface: u8, ep_in: u8, ep_out: u8) -> Result<(), String> {
    let path = hc.dev(slot).map(|d| d.path.clone()).unwrap_or_default();
    // Max LUN; devices with one LUN may stall this request.
    let max_lun = hc.control(slot, 0xa1, 0xfe, 0, iface as u16, 1, &[]).ok().and_then(|v| v.first().copied()).unwrap_or(0);
    let m = Msc {
        ctrl,
        slot,
        iface,
        dci_in: (ep_in & 0xf) * 2 + 1,
        dci_out: (ep_out & 0xf) * 2,
        ep_in,
        ep_out,
        lun: 0,
        path: path.clone(),
        vendor: String::new(),
        product: String::new(),
        block_size: 512,
        blocks: 0,
        tag: AtomicU32::new(1),
        gone: AtomicBool::new(false),
        buf: hal::dma_alloc(CHUNK + 4096, CHUNK),
        io: crate::drivers::storage::Lock::new(()),
    };
    let mut m = m;
    m.command(hc, &[0x12, 0, 0, 0, 36, 0], Dir::In(36)).map_err(|e| format!("INQUIRY: {}", e))?;
    let q = m.buf.slice()[..36].to_vec();
    if q[0] & 0x1f != 0 {
        return Err(format!("not a disk (SCSI type {})", q[0] & 0x1f));
    }
    let txt = |b: &[u8]| String::from_utf8_lossy(b).trim().replace('\0', "");
    m.vendor = txt(&q[8..16]);
    m.product = txt(&q[16..32]);
    // Wait for media (some sticks report "becoming ready" for a while).
    let mut ready = false;
    for _ in 0..20 {
        if m.command(hc, &[0; 6], Dir::None).is_ok() {
            ready = true;
            break;
        }
        let _ = m.sense(hc);
        hal::sleep_us(100_000);
    }
    if !ready {
        return Err(String::from("medium not ready"));
    }
    m.command(hc, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], Dir::In(8)).map_err(|e| format!("READ CAPACITY: {}", e))?;
    let c = &m.buf.slice()[..8];
    let last = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
    let bs = u32::from_be_bytes([c[4], c[5], c[6], c[7]]) as usize;
    if last == u32::MAX {
        return Err(String::from("over 2 TiB (READ CAPACITY(16) not supported yet)"));
    }
    if !(512..=4096).contains(&bs) || !bs.is_power_of_two() {
        return Err(format!("unsupported block size {}", bs));
    }
    m.block_size = bs;
    m.blocks = last as u64 + 1;
    log!(
        "usb-storage: port {}: \"{} {}\", {} x {} B = {} MiB, LUNs {}",
        path, m.vendor, m.product, m.blocks, bs, (m.blocks * bs as u64) >> 20, max_lun as u32 + 1
    );
    PENDING.lock().push(Arc::new(m));
    Ok(())
}

/// The device in `slot` went away.
pub fn detach(ctrl: usize, slot: u8) {
    for m in ATTACHED.lock().iter().chain(PENDING.lock().iter()) {
        if m.ctrl == ctrl && m.slot == slot {
            m.gone.store(true, Ordering::Relaxed);
            log!("usb-storage: port {}: removed", m.path);
        }
    }
    PENDING.lock().retain(|m| !(m.ctrl == ctrl && m.slot == slot));
}

/// Hand newly found sticks to the storage layer. Must be called without the
/// USB lock held (from drivers::init or drivers::poll).
pub fn mount_pending() -> Vec<String> {
    let new: Vec<Arc<Msc>> = core::mem::take(&mut *PENDING.lock());
    let mut lines = Vec::new();
    for m in new {
        let label = format!("{} {}", m.vendor, m.product);
        let raw: Arc<dyn RawDevice> = m.clone();
        lines.extend(crate::drivers::storage::add_removable(raw, &label, m.block_size, m.blocks));
        ATTACHED.lock().push(m);
    }
    lines
}

/// From drivers::poll (outside the USB lock): mount sticks plugged in later.
pub fn poll_mount() {
    if PENDING.lock().is_empty() {
        return;
    }
    let lines = mount_pending();
    crate::drivers::STATUS.lock().extend(lines);
}
