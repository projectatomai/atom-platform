//! Block layer: the `BlockDevice` trait, partition views, and the write
//! policy that keeps Glimmer read-only on every disk it does not own.
//!
//! Safety model (enforced here, not by convention):
//! - A whole disk is never writable. Its `write_blocks` always refuses.
//! - Raw device writes need a `WriteToken`, which only this file can make,
//!   so no other code (filesystems included) can reach a device's write path
//!   except through `Partition::write_blocks` and its policy check.
//! - A partition is writable only if its GPT type is the Glimmer data type
//!   (`gpt::GLIMMER_DATA`), or it is the EFI System Partition, where the
//!   `EspGate` lets through only byte changes that belong to `\EFI\GLIMMER\`
//!   (its clusters, FAT entries of free or Glimmer-owned clusters, the
//!   FSInfo hint, and creating the `GLIMMER` entry in `\EFI`).
//! - Everything else is read-only. Nothing here formats or repartitions.

use crate::drivers::hal::Spin;
use crate::log;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

#[derive(Debug, Clone)]
pub enum Error {
    /// The device reported an error (text includes SCT/SC for NVMe).
    Device(String),
    Timeout,
    OutOfRange,
    /// A write the safety policy does not allow.
    Refused(String),
    NotFound,
    NotDir,
    IsDir,
    Exists,
    NoSpace,
    BadPath,
    TooBig,
    Corrupt(&'static str),
    Unsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Device(s) => write!(f, "device error: {}", s),
            Error::Timeout => write!(f, "device timeout"),
            Error::OutOfRange => write!(f, "block out of range"),
            Error::Refused(s) => write!(f, "write refused: {}", s),
            Error::NotFound => write!(f, "not found"),
            Error::NotDir => write!(f, "not a directory"),
            Error::IsDir => write!(f, "is a directory"),
            Error::Exists => write!(f, "already exists"),
            Error::NoSpace => write!(f, "no space left"),
            Error::BadPath => write!(f, "bad path"),
            Error::TooBig => write!(f, "too big"),
            Error::Corrupt(s) => write!(f, "corrupt: {}", s),
            Error::Unsupported(s) => write!(f, "unsupported: {}", s),
        }
    }
}

pub trait BlockDevice: Send + Sync {
    fn block_size(&self) -> usize;
    fn num_blocks(&self) -> u64;
    /// Read `buf.len() / block_size` blocks starting at `lba`.
    fn read_blocks(&self, lba: u64, buf: &mut [u8]) -> Result<(), Error>;
    /// Write whole blocks starting at `lba`, subject to the write policy.
    fn write_blocks(&self, lba: u64, buf: &[u8]) -> Result<(), Error>;
    fn flush(&self) -> Result<(), Error> {
        Ok(())
    }
}

/// Proof that the block layer approved a write. Only this module can make one.
pub struct WriteToken(());

/// A device with a write path that only the block layer may use.
pub trait RawDevice: BlockDevice {
    fn name(&self) -> String;
    fn write_raw(&self, t: &WriteToken, lba: u64, buf: &[u8]) -> Result<(), Error>;
    fn flush_raw(&self, t: &WriteToken) -> Result<(), Error>;
}

/// Read `buf.len()` bytes at byte offset `off`, any alignment.
pub fn read_bytes(dev: &dyn BlockDevice, off: u64, buf: &mut [u8]) -> Result<(), Error> {
    let bs = dev.block_size() as u64;
    if off % bs == 0 && buf.len() as u64 % bs == 0 {
        return dev.read_blocks(off / bs, buf);
    }
    let first = off / bs;
    let last = (off + buf.len() as u64 + bs - 1) / bs;
    let mut tmp = vec![0u8; ((last - first) * bs) as usize];
    dev.read_blocks(first, &mut tmp)?;
    let s = (off - first * bs) as usize;
    buf.copy_from_slice(&tmp[s..s + buf.len()]);
    Ok(())
}

fn check_range(dev_blocks: u64, bs: usize, lba: u64, len: usize) -> Result<u64, Error> {
    if len % bs != 0 {
        return Err(Error::OutOfRange);
    }
    let n = (len / bs) as u64;
    if lba.checked_add(n).map_or(true, |e| e > dev_blocks) {
        return Err(Error::OutOfRange);
    }
    Ok(n)
}

pub enum WritePolicy {
    ReadOnly(&'static str),
    /// Glimmer's own partition type: the whole partition is writable.
    Glimmer,
    /// EFI System Partition: only `\EFI\GLIMMER\` (see `EspGate`).
    Esp(Spin<EspGate>),
}

/// A window onto a range of a raw device, with a write policy.
pub struct Partition {
    dev: Arc<dyn RawDevice>,
    start: u64,
    blocks: u64,
    policy: WritePolicy,
    pub name: String,
}

impl Partition {
    pub fn new(dev: Arc<dyn RawDevice>, start: u64, blocks: u64, name: String, policy: WritePolicy) -> Partition {
        Partition { dev, start, blocks, policy, name }
    }

    /// An ESP view: read-only unless the FAT32 layout can be checked, in
    /// which case writes are limited to `\EFI\GLIMMER\`.
    pub fn new_esp(dev: Arc<dyn RawDevice>, start: u64, blocks: u64, name: String) -> Partition {
        let ro = Partition::new(dev.clone(), start, blocks, name.clone(), WritePolicy::ReadOnly("probing"));
        let policy = match super::fat::gate_seed(&ro) {
            Ok(seed) => WritePolicy::Esp(Spin::new(EspGate::from_seed(seed))),
            Err(e) => {
                log!("storage: {}: ESP stays read-only ({})", name, e);
                WritePolicy::ReadOnly("ESP is not a FAT32 volume with \\EFI")
            }
        };
        Partition::new(dev, start, blocks, name, policy)
    }

    pub fn start(&self) -> u64 {
        self.start
    }

    pub fn policy_name(&self) -> &'static str {
        match &self.policy {
            WritePolicy::ReadOnly(_) => "read-only",
            WritePolicy::Glimmer => "writable (Glimmer partition)",
            WritePolicy::Esp(_) => "writable only under \\EFI\\GLIMMER\\",
        }
    }

    pub fn owned_clusters(&self) -> usize {
        match &self.policy {
            WritePolicy::Esp(g) => g.lock().owned.len(),
            _ => 0,
        }
    }

    fn refuse(&self, lba: u64, n: u64, why: &str) -> Error {
        log!("storage: REFUSED write {} lba {} (+{}): {}", self.name, lba, n, why);
        Error::Refused(alloc::format!("{}: {}", self.name, why))
    }
}

impl BlockDevice for Partition {
    fn block_size(&self) -> usize {
        self.dev.block_size()
    }
    fn num_blocks(&self) -> u64 {
        self.blocks
    }
    fn read_blocks(&self, lba: u64, buf: &mut [u8]) -> Result<(), Error> {
        check_range(self.blocks, self.block_size(), lba, buf.len())?;
        self.dev.read_blocks(self.start + lba, buf)
    }
    fn write_blocks(&self, lba: u64, buf: &[u8]) -> Result<(), Error> {
        let n = check_range(self.blocks, self.block_size(), lba, buf.len())?;
        let t = WriteToken(());
        match &self.policy {
            WritePolicy::ReadOnly(why) => Err(self.refuse(lba, n, why)),
            WritePolicy::Glimmer => self.dev.write_raw(&t, self.start + lba, buf),
            WritePolicy::Esp(g) => {
                let mut g = g.lock();
                let bs = self.block_size() as u64;
                let mut old = vec![0u8; buf.len()];
                self.dev.read_blocks(self.start + lba, &mut old)?;
                let fat_start = g.fat_start;
                let fat_read = |c: u32| -> Result<u32, Error> {
                    let off = fat_start + c as u64 * 4;
                    let mut b = [0u8; 4];
                    read_bytes(self, off, &mut b)?;
                    Ok(u32::from_le_bytes(b) & 0x0fff_ffff)
                };
                let pending = match g.check(lba * bs, &old, buf, fat_read) {
                    Ok(p) => p,
                    Err(why) => return Err(self.refuse(lba, n, &why)),
                };
                self.dev.write_raw(&t, self.start + lba, buf)?;
                g.commit(pending);
                Ok(())
            }
        }
    }
    fn flush(&self) -> Result<(), Error> {
        match self.policy {
            WritePolicy::ReadOnly(_) => Ok(()),
            _ => self.dev.flush_raw(&WriteToken(())),
        }
    }
}

// ------------------------------------------------------------ ESP gate

/// What the FAT layer's read-only scan tells the gate about the ESP.
pub struct GateSeed {
    pub bps: u64,
    pub fsinfo: Option<u64>,
    pub fat_start: u64,
    pub fat_bytes: u64,
    pub nfats: u64,
    pub data_start: u64,
    pub cluster_bytes: u64,
    pub clusters: u32,
    /// Every cluster of `\EFI\GLIMMER` and everything under it.
    pub owned: BTreeSet<u32>,
    /// The clusters of the `\EFI` directory.
    pub efi_dir: BTreeSet<u32>,
}

pub struct EspGate {
    bps: u64,
    fsinfo: Option<u64>,
    fat_start: u64,
    fat_bytes: u64,
    nfats: u64,
    data_start: u64,
    cluster_bytes: u64,
    clusters: u32,
    owned: BTreeSet<u32>,
    efi_dir: BTreeSet<u32>,
}

/// Clusters a write claims from the free pool. Claimed clusters stay owned
/// for the rest of the boot even if freed again (so the second FAT copy can
/// be updated after the first); the set is rebuilt from disk at each boot.
pub struct Pending {
    claim: Vec<u32>,
}

const EOC_MIN: u32 = 0x0fff_fff8;

impl EspGate {
    fn from_seed(s: GateSeed) -> EspGate {
        EspGate {
            bps: s.bps,
            fsinfo: s.fsinfo,
            fat_start: s.fat_start,
            fat_bytes: s.fat_bytes,
            nfats: s.nfats,
            data_start: s.data_start,
            cluster_bytes: s.cluster_bytes,
            clusters: s.clusters,
            owned: s.owned,
            efi_dir: s.efi_dir,
        }
    }

    /// Decide whether replacing `old` with `new` at partition byte offset
    /// `off` stays inside Glimmer's area. Every changed byte must be allowed.
    fn check(
        &self,
        off: u64,
        old: &[u8],
        new: &[u8],
        mut fat_read: impl FnMut(u32) -> Result<u32, Error>,
    ) -> Result<Pending, String> {
        let mut p = Pending { claim: Vec::new() };
        let fat_end = self.fat_start + self.fat_bytes * self.nfats;
        let data_end = self.data_start + self.cluster_bytes * self.clusters as u64;
        let len = new.len() as u64;
        // FAT entries first, so a chain claimed by this write counts as owned.
        let mut i = 0u64;
        while i < len {
            let pos = off + i;
            if pos >= self.fat_start && pos < fat_end {
                let rel = (pos - self.fat_start) % self.fat_bytes;
                let e = (rel / 4) as u32;
                let k = i as usize;
                if (rel % 4) != 0 || k + 4 > new.len() {
                    return Err(String::from("unaligned FAT write"));
                }
                let o = u32::from_le_bytes(old[k..k + 4].try_into().unwrap());
                let n = u32::from_le_bytes(new[k..k + 4].try_into().unwrap());
                if o != n {
                    if e < 2 || e >= self.clusters + 2 {
                        return Err(alloc::format!("FAT entry {} is reserved", e));
                    }
                    let (ov, nv) = (o & 0x0fff_ffff, n & 0x0fff_ffff);
                    let mine = self.owned.contains(&e) || p.claim.contains(&e);
                    if ov != 0 && !mine {
                        return Err(alloc::format!("FAT entry for cluster {} belongs to another file", e));
                    }
                    if ov == 0 && nv != 0 && !p.claim.contains(&e) {
                        p.claim.push(e);
                    }
                    if nv != 0 && nv < EOC_MIN {
                        let ok = self.owned.contains(&nv)
                            || p.claim.contains(&nv)
                            || (nv >= 2 && nv < self.clusters + 2 && fat_read(nv).map_err(|_| String::from("FAT read failed"))? == 0);
                        if !ok {
                            return Err(alloc::format!("cluster {} would link into cluster {} it does not own", e, nv));
                        }
                    }
                }
                i += 4;
            } else {
                i += 1;
            }
        }
        // Everything else, byte ranges outside the FAT.
        let mut i = 0u64;
        while i < len {
            let pos = off + i;
            if pos >= self.fat_start && pos < fat_end {
                i += 1;
                continue;
            }
            if old[i as usize] == new[i as usize] {
                i += 1;
                continue;
            }
            if pos < self.fat_start {
                let sec = pos / self.bps;
                let in_sec = pos % self.bps;
                if Some(sec * self.bps) == self.fsinfo && (488..496).contains(&in_sec) {
                    i += 1;
                    continue;
                }
                return Err(alloc::format!("reserved sector {} (boot sector/FSInfo) is not Glimmer's", sec));
            }
            if pos >= self.data_start && pos < data_end {
                let c = ((pos - self.data_start) / self.cluster_bytes) as u32 + 2;
                if self.owned.contains(&c) || p.claim.contains(&c) {
                    i += 1;
                    continue;
                }
                if self.efi_dir.contains(&c) {
                    // A 32-byte slot in \EFI: only creating GLIMMER (and its LFN).
                    let base = (i - (pos - self.data_start) % 32) as usize;
                    if base + 32 > new.len() {
                        return Err(String::from("partial directory entry write in \\EFI"));
                    }
                    let (o, n) = (&old[base..base + 32], &new[base..base + 32]);
                    if o[0] != 0 && o[0] != 0xe5 {
                        return Err(String::from("would change an existing entry in \\EFI"));
                    }
                    let lfn = n[11] == 0x0f;
                    let glimmer = &n[0..11] == b"GLIMMER    " && n[11] & 0x10 != 0 && {
                        let cl = (u16::from_le_bytes([n[20], n[21]]) as u32) << 16 | u16::from_le_bytes([n[26], n[27]]) as u32;
                        self.owned.contains(&cl) || p.claim.contains(&cl)
                    };
                    if !(lfn || glimmer || n[0] == 0 || n[0] == 0xe5) {
                        return Err(String::from("only the GLIMMER directory may be added to \\EFI"));
                    }
                    i = (base + 32) as u64;
                    continue;
                }
                return Err(alloc::format!("cluster {} is outside \\EFI\\GLIMMER", c));
            }
            return Err(String::from("outside the FAT data area"));
        }
        Ok(p)
    }

    fn commit(&mut self, p: Pending) {
        for c in p.claim {
            self.owned.insert(c);
        }
    }
}
