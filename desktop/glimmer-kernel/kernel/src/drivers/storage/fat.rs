//! FAT32 (the EFI System Partition): directory trees with long file names,
//! reading files, and writing/creating/overwriting files.
//!
//! This layer writes wherever it is asked to; what actually reaches the disk
//! is decided by the partition's write policy in `block.rs` (on the ESP,
//! only `\EFI\GLIMMER\`). Write order is chosen so a refused or failed
//! write never leaves a dangling directory entry: clusters are claimed in
//! the FAT first, filled, then linked from a directory entry; on failure
//! the claimed clusters are freed again.

use super::block::{BlockDevice, Error, GateSeed};
use super::{DirEntry, Lock};
use crate::log;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

const EOC: u32 = 0x0fff_ffff;
const ATTR_DIR: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const ATTR_LFN: u8 = 0x0f;
/// No real-time clock driver yet: new entries get this date (2026-12-01).
const DOS_DATE: u16 = ((2026 - 1980) << 9) | (12 << 5) | 1;

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

/// Volume geometry from the BPB, plus read helpers that need no state.
pub struct Geo {
    bps: u64,
    spc: u64,
    cluster_bytes: u64,
    rsvd: u64,
    nfats: u64,
    fat_sz: u64,
    root: u32,
    fsinfo: Option<u64>,
    data_start: u64,
    clusters: u32,
    /// FAT copies that get writes (all, unless mirroring is disabled).
    copies: Vec<u64>,
    /// FAT copy used for reads.
    read_fat: u64,
    dev_per_sec: u64,
    pub label: String,
}

/// One cached FAT sector.
pub struct Cache {
    sec: u64,
    buf: Vec<u8>,
    dirty: bool,
}

impl Cache {
    fn new() -> Cache {
        Cache { sec: u64::MAX, buf: Vec::new(), dirty: false }
    }
}

#[derive(Clone)]
struct Ent {
    name: String,
    short: [u8; 11],
    attr: u8,
    cluster: u32,
    size: u32,
    first_slot: usize,
    slot: usize,
}

impl Ent {
    fn is_dir(&self) -> bool {
        self.attr & ATTR_DIR != 0
    }
    fn matches(&self, n: &str) -> bool {
        self.name.eq_ignore_ascii_case(n) || short_display(&self.short, 0).eq_ignore_ascii_case(n)
    }
}

fn short_display(s: &[u8; 11], nt: u8) -> String {
    let mut out = String::new();
    for (i, &c) in s[..8].iter().enumerate() {
        let c = if i == 0 && c == 0x05 { 0xe5 } else { c };
        if c == b' ' {
            break;
        }
        out.push(if nt & 0x08 != 0 { (c as char).to_ascii_lowercase() } else { c as char });
    }
    if s[8] != b' ' {
        out.push('.');
        for &c in s[8..].iter().take_while(|&&c| c != b' ') {
            out.push(if nt & 0x10 != 0 { (c as char).to_ascii_lowercase() } else { c as char });
        }
    }
    out
}

fn lfn_checksum(s: &[u8]) -> u8 {
    s[..11].iter().fold(0u8, |sum, &c| (sum >> 1 | sum << 7).wrapping_add(c))
}

const LFN_POS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

fn parse_dir(raw: &[u8]) -> Vec<Ent> {
    let mut out = Vec::new();
    let mut lfn: Vec<u16> = Vec::new();
    let (mut lfn_ok, mut lfn_sum, mut lfn_start) = (false, 0u8, 0usize);
    for i in 0..raw.len() / 32 {
        let e = &raw[i * 32..i * 32 + 32];
        if e[0] == 0 {
            break;
        }
        if e[0] == 0xe5 {
            lfn_ok = false;
            continue;
        }
        let attr = e[11];
        if attr & 0x3f == ATTR_LFN {
            let seq = e[0];
            if seq & 0x40 != 0 {
                lfn = vec![0xffff; (seq & 0x1f) as usize * 13];
                lfn_ok = true;
                lfn_sum = e[13];
                lfn_start = i;
            }
            let idx = (seq & 0x1f) as usize;
            if idx == 0 || idx * 13 > lfn.len() || e[13] != lfn_sum {
                lfn_ok = false;
                continue;
            }
            for (k, &p) in LFN_POS.iter().enumerate() {
                lfn[(idx - 1) * 13 + k] = le16(e, p);
            }
            continue;
        }
        if attr & 0x08 != 0 {
            lfn_ok = false;
            continue;
        }
        let short: [u8; 11] = e[0..11].try_into().unwrap();
        let use_lfn = lfn_ok && lfn_checksum(&short) == lfn_sum;
        let name = if use_lfn {
            char::decode_utf16(lfn.iter().copied().take_while(|&u| u != 0 && u != 0xffff)).map(|r| r.unwrap_or('?')).collect()
        } else {
            short_display(&short, e[12])
        };
        lfn_ok = false;
        if name == "." || name == ".." {
            continue;
        }
        out.push(Ent {
            name,
            short,
            attr,
            cluster: (le16(e, 20) as u32) << 16 | le16(e, 26) as u32,
            size: le32(e, 28),
            first_slot: if use_lfn { lfn_start } else { i },
            slot: i,
        });
    }
    out
}

pub fn split_path(path: &str) -> Vec<&str> {
    path.split(|c| c == '/' || c == '\\').filter(|s| !s.is_empty() && *s != ".").collect()
}

impl Geo {
    pub fn parse(dev: &dyn BlockDevice) -> Result<Geo, Error> {
        let mut b = vec![0u8; dev.block_size().max(512)];
        dev.read_blocks(0, &mut b)?;
        if b[510] != 0x55 || b[511] != 0xaa {
            return Err(Error::Corrupt("no FAT boot signature"));
        }
        let bps = le16(&b, 11) as u64;
        let spc = b[13] as u64;
        let rsvd = le16(&b, 14) as u64;
        let nfats = b[16] as u64;
        let root_ents = le16(&b, 17);
        let tot16 = le16(&b, 19) as u64;
        let fat16 = le16(&b, 22);
        let tot = if tot16 != 0 { tot16 } else { le32(&b, 32) as u64 };
        let fat_sz = le32(&b, 36) as u64;
        let ext = le16(&b, 40);
        if !bps.is_power_of_two() || !(512..=4096).contains(&bps) || spc == 0 || !spc.is_power_of_two() || nfats == 0 || rsvd == 0 {
            return Err(Error::Corrupt("bad BPB"));
        }
        if root_ents != 0 || fat16 != 0 || fat_sz == 0 {
            return Err(Error::Unsupported("FAT12/16 (only FAT32 is supported)"));
        }
        let dbs = dev.block_size() as u64;
        if bps < dbs || bps % dbs != 0 {
            return Err(Error::Unsupported("FAT sector smaller than the device block"));
        }
        let data_start = rsvd + nfats * fat_sz;
        let clusters = ((tot.saturating_sub(data_start)) / spc) as u32;
        if clusters < 65525 {
            return Err(Error::Unsupported("too few clusters for FAT32"));
        }
        if fat_sz * bps / 4 < clusters as u64 + 2 || tot > dev.num_blocks() * dbs / bps {
            return Err(Error::Corrupt("FAT size or volume size inconsistent"));
        }
        let fsinfo = match le16(&b, 48) as u64 {
            0 | 0xffff => None,
            s => Some(s),
        };
        let (copies, read_fat) = if ext & 0x80 != 0 {
            let a = (ext & 0xf) as u64;
            (vec![a], a)
        } else {
            ((0..nfats).collect(), 0)
        };
        let label = String::from(core::str::from_utf8(&b[71..82]).unwrap_or("").trim());
        Ok(Geo {
            bps,
            spc,
            cluster_bytes: bps * spc,
            rsvd,
            nfats,
            fat_sz,
            root: le32(&b, 44),
            fsinfo,
            data_start,
            clusters,
            copies,
            read_fat,
            dev_per_sec: bps / dbs,
            label,
        })
    }

    fn read_sec(&self, dev: &dyn BlockDevice, s: u64, buf: &mut [u8]) -> Result<(), Error> {
        dev.read_blocks(s * self.dev_per_sec, buf)
    }
    fn write_sec(&self, dev: &dyn BlockDevice, s: u64, buf: &[u8]) -> Result<(), Error> {
        dev.write_blocks(s * self.dev_per_sec, buf)
    }
    fn cluster_sec(&self, c: u32) -> u64 {
        self.data_start + (c as u64 - 2) * self.spc
    }
    fn valid(&self, c: u32) -> bool {
        c >= 2 && c < self.clusters + 2
    }

    fn fat_load(&self, dev: &dyn BlockDevice, cache: &mut Cache, c: u32) -> Result<usize, Error> {
        let off = c as u64 * 4;
        let sec = off / self.bps;
        if cache.sec != sec {
            self.fat_flush(dev, cache)?;
            cache.buf.resize(self.bps as usize, 0);
            self.read_sec(dev, self.rsvd + self.read_fat * self.fat_sz + sec, &mut cache.buf)?;
            cache.sec = sec;
        }
        Ok((off % self.bps) as usize)
    }
    fn fat_get(&self, dev: &dyn BlockDevice, cache: &mut Cache, c: u32) -> Result<u32, Error> {
        let o = self.fat_load(dev, cache, c)?;
        Ok(le32(&cache.buf, o) & 0x0fff_ffff)
    }
    fn fat_set(&self, dev: &dyn BlockDevice, cache: &mut Cache, c: u32, v: u32) -> Result<(), Error> {
        let o = self.fat_load(dev, cache, c)?;
        let old = le32(&cache.buf, o);
        let new = (old & 0xf000_0000) | (v & 0x0fff_ffff);
        cache.buf[o..o + 4].copy_from_slice(&new.to_le_bytes());
        cache.dirty = true;
        Ok(())
    }
    /// Write the cached FAT sector to every FAT copy.
    fn fat_flush(&self, dev: &dyn BlockDevice, cache: &mut Cache) -> Result<(), Error> {
        if cache.dirty {
            for &k in &self.copies {
                self.write_sec(dev, self.rsvd + k * self.fat_sz + cache.sec, &cache.buf)?;
            }
            cache.dirty = false;
        }
        Ok(())
    }

    fn chain(&self, dev: &dyn BlockDevice, cache: &mut Cache, start: u32) -> Result<Vec<u32>, Error> {
        let mut out = Vec::new();
        let mut c = start;
        while self.valid(c) {
            if out.len() > self.clusters as usize {
                return Err(Error::Corrupt("FAT chain loops"));
            }
            out.push(c);
            c = self.fat_get(dev, cache, c)?;
        }
        if c != 0 && c < 0x0fff_fff8 && !out.is_empty() {
            return Err(Error::Corrupt("FAT chain has a bad link"));
        }
        Ok(out)
    }

    /// Read clusters into `buf` (which may be shorter than the chain),
    /// coalescing contiguous clusters into single requests.
    fn read_clusters(&self, dev: &dyn BlockDevice, chain: &[u32], buf: &mut [u8]) -> Result<(), Error> {
        let cb = self.cluster_bytes as usize;
        let mut i = 0;
        while i < chain.len() && i * cb < buf.len() {
            let mut j = i + 1;
            while j < chain.len() && chain[j] == chain[j - 1] + 1 && (j - i) * cb < 1 << 20 {
                j += 1;
            }
            let from = i * cb;
            let to = (j * cb).min(buf.len());
            let want = to - from;
            let s = self.cluster_sec(chain[i]);
            if want % self.bps as usize == 0 {
                self.read_sec(dev, s, &mut buf[from..to])?;
            } else {
                let mut t = vec![0u8; want.next_multiple_of(self.bps as usize)];
                self.read_sec(dev, s, &mut t)?;
                buf[from..to].copy_from_slice(&t[..want]);
            }
            i = j;
        }
        Ok(())
    }

    fn read_dir(&self, dev: &dyn BlockDevice, cache: &mut Cache, dir: u32) -> Result<(Vec<u8>, Vec<u32>), Error> {
        let chain = self.chain(dev, cache, if dir == 0 { self.root } else { dir })?;
        if chain.len() > 65536 * 32 / self.cluster_bytes as usize + 1 {
            return Err(Error::Corrupt("directory too large"));
        }
        let mut raw = vec![0u8; chain.len() * self.cluster_bytes as usize];
        self.read_clusters(dev, &chain, &mut raw)?;
        Ok((raw, chain))
    }

    fn find(&self, dev: &dyn BlockDevice, cache: &mut Cache, dir: u32, name: &str) -> Result<Option<Ent>, Error> {
        let (raw, _) = self.read_dir(dev, cache, dir)?;
        Ok(parse_dir(&raw).into_iter().find(|e| e.matches(name)))
    }

    /// Resolve a path to (entry, parent dir cluster). The root has no entry.
    fn resolve(&self, dev: &dyn BlockDevice, cache: &mut Cache, path: &str) -> Result<Option<(Ent, u32)>, Error> {
        let mut dir = self.root;
        let comps = split_path(path);
        let mut last = None;
        for (i, c) in comps.iter().enumerate() {
            let e = self.find(dev, cache, dir, c)?.ok_or(Error::NotFound)?;
            if i + 1 < comps.len() {
                if !e.is_dir() {
                    return Err(Error::NotDir);
                }
                let parent = dir;
                dir = if e.cluster == 0 { self.root } else { e.cluster };
                last = Some((e, parent));
            } else {
                last = Some((e, dir));
            }
        }
        Ok(last)
    }

    fn walk_owned(&self, dev: &dyn BlockDevice, cache: &mut Cache, dir: u32, depth: u32, out: &mut BTreeSet<u32>) -> Result<(), Error> {
        out.extend(self.chain(dev, cache, dir)?);
        if depth > 16 {
            return Ok(());
        }
        let (raw, _) = self.read_dir(dev, cache, dir)?;
        for e in parse_dir(&raw) {
            if !self.valid(e.cluster) || out.contains(&e.cluster) {
                continue;
            }
            if e.is_dir() {
                self.walk_owned(dev, cache, e.cluster, depth + 1, out)?;
            } else {
                out.extend(self.chain(dev, cache, e.cluster)?);
            }
        }
        Ok(())
    }
}

/// Read-only scan of an ESP for the block layer's write gate: geometry,
/// the clusters of `\EFI`, and every cluster under `\EFI\GLIMMER`.
pub fn gate_seed(dev: &dyn BlockDevice) -> Result<GateSeed, Error> {
    let g = Geo::parse(dev)?;
    let mut cache = Cache::new();
    let efi = g.find(dev, &mut cache, g.root, "EFI")?.filter(|e| e.is_dir() && g.valid(e.cluster)).ok_or(Error::NotFound)?;
    let efi_dir: BTreeSet<u32> = g.chain(dev, &mut cache, efi.cluster)?.into_iter().collect();
    let mut owned = BTreeSet::new();
    if let Some(gl) = g.find(dev, &mut cache, efi.cluster, "GLIMMER")? {
        if gl.is_dir() && g.valid(gl.cluster) {
            g.walk_owned(dev, &mut cache, gl.cluster, 0, &mut owned)?;
        }
    }
    Ok(GateSeed {
        bps: g.bps,
        fsinfo: g.fsinfo.map(|s| s * g.bps),
        fat_start: g.rsvd * g.bps,
        fat_bytes: g.fat_sz * g.bps,
        nfats: g.nfats,
        data_start: g.data_start * g.bps,
        cluster_bytes: g.cluster_bytes,
        clusters: g.clusters,
        owned,
        efi_dir,
    })
}

// ------------------------------------------------------------ the volume

struct State {
    cache: Cache,
    hint: u32,
    free_delta: i64,
}

pub struct Fat {
    dev: Arc<dyn BlockDevice>,
    pub g: Geo,
    st: Lock<State>,
}

/// An open file: its cluster chain and size, for reading in pieces.
pub struct File {
    chain: Vec<u32>,
    pub size: u64,
}

fn valid_long_name(n: &str) -> bool {
    !n.is_empty()
        && n.encode_utf16().count() <= 255
        && n != "."
        && n != ".."
        && !n.chars().any(|c| (c as u32) < 0x20 || "\"*/:<>?\\|".contains(c))
        && !n.ends_with('.')
        && !n.ends_with(' ')
}

fn short_char(c: char) -> Option<u8> {
    let c = c.to_ascii_uppercase();
    if c.is_ascii_alphanumeric() || "$%'-_@~`!(){}^#&".contains(c) {
        Some(c as u8)
    } else {
        None
    }
}

/// The 8.3 form of `n` if it is already a plain upper-case 8.3 name.
fn exact_short(n: &str) -> Option<[u8; 11]> {
    let (base, ext) = match n.rfind('.') {
        Some(i) => (&n[..i], &n[i + 1..]),
        None => (n, ""),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || ext.contains('.') {
        return None;
    }
    let mut s = [b' '; 11];
    for (i, c) in base.chars().enumerate() {
        if c.is_ascii_lowercase() {
            return None;
        }
        s[i] = short_char(c)?;
    }
    for (i, c) in ext.chars().enumerate() {
        if c.is_ascii_lowercase() {
            return None;
        }
        s[8 + i] = short_char(c)?;
    }
    Some(s)
}

/// A unique `BASIS~N.EXT` short name for a long name.
fn gen_short(n: &str, taken: &[[u8; 11]]) -> [u8; 11] {
    let n = n.trim_start_matches('.');
    let (base, ext) = match n.rfind('.') {
        Some(i) if i > 0 => (&n[..i], &n[i + 1..]),
        _ => (n, ""),
    };
    let conv = |s: &str| -> Vec<u8> { s.chars().filter(|&c| c != ' ' && c != '.').map(|c| short_char(c).unwrap_or(b'_')).collect() };
    let mut b = conv(base);
    if b.is_empty() {
        b.push(b'_');
    }
    let e = conv(ext);
    for k in 1..1_000_000u32 {
        let tail = format!("~{}", k);
        let keep = b.len().min(8 - tail.len());
        let mut s = [b' '; 11];
        s[..keep].copy_from_slice(&b[..keep]);
        s[keep..keep + tail.len()].copy_from_slice(tail.as_bytes());
        for (i, &c) in e.iter().take(3).enumerate() {
            s[8 + i] = c;
        }
        if !taken.contains(&s) {
            return s;
        }
    }
    [b'_'; 11]
}

fn short_entry(short: &[u8; 11], attr: u8, cluster: u32, size: u32) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[..11].copy_from_slice(short);
    e[11] = attr;
    e[16..18].copy_from_slice(&DOS_DATE.to_le_bytes());
    e[18..20].copy_from_slice(&DOS_DATE.to_le_bytes());
    e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    e[24..26].copy_from_slice(&DOS_DATE.to_le_bytes());
    e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    e[28..32].copy_from_slice(&size.to_le_bytes());
    e
}

impl Fat {
    pub fn mount(dev: Arc<dyn BlockDevice>) -> Result<Fat, Error> {
        let g = Geo::parse(&*dev)?;
        let mut hint = 2;
        if let Some(s) = g.fsinfo {
            let mut b = vec![0u8; g.bps as usize];
            if g.read_sec(&*dev, s, &mut b).is_ok() && le32(&b, 0) == 0x4161_5252 && le32(&b, 484) == 0x6141_7272 {
                let nf = le32(&b, 492);
                if g.valid(nf) {
                    hint = nf;
                }
            }
        }
        Ok(Fat { dev, g, st: Lock::new(State { cache: Cache::new(), hint, free_delta: 0 }) })
    }

    pub fn cluster_bytes(&self) -> u64 {
        self.g.cluster_bytes
    }

    pub fn list(&self, path: &str) -> Result<Vec<DirEntry>, Error> {
        let mut st = self.st.lock();
        let dev = &*self.dev;
        let dir = match self.g.resolve(dev, &mut st.cache, path)? {
            None => self.g.root,
            Some((e, _)) if e.is_dir() => if e.cluster == 0 { self.g.root } else { e.cluster },
            Some(_) => return Err(Error::NotDir),
        };
        let (raw, _) = self.g.read_dir(dev, &mut st.cache, dir)?;
        Ok(parse_dir(&raw).into_iter().map(|e| DirEntry { name: e.name.clone(), is_dir: e.is_dir(), size: e.size as u64 }).collect())
    }

    pub fn open(&self, path: &str) -> Result<File, Error> {
        let mut st = self.st.lock();
        let dev = &*self.dev;
        let (e, _) = self.g.resolve(dev, &mut st.cache, path)?.ok_or(Error::IsDir)?;
        if e.is_dir() {
            return Err(Error::IsDir);
        }
        let chain = self.g.chain(dev, &mut st.cache, e.cluster)?;
        if (chain.len() as u64) * self.g.cluster_bytes < e.size as u64 {
            return Err(Error::Corrupt("file shorter than its size"));
        }
        Ok(File { chain, size: e.size as u64 })
    }

    /// Read up to `buf.len()` bytes at `off`; returns the count.
    pub fn read_at(&self, f: &File, off: u64, buf: &mut [u8]) -> Result<usize, Error> {
        if off >= f.size {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(f.size - off) as usize;
        let cb = self.g.cluster_bytes;
        let first = (off / cb) as usize;
        let skip = (off % cb) as usize;
        let last = ((off + n as u64).div_ceil(cb)) as usize;
        if skip == 0 && n % self.g.bps as usize == 0 {
            self.g.read_clusters(&*self.dev, &f.chain[first..last], &mut buf[..n])?;
        } else {
            let mut t = vec![0u8; (last - first) * cb as usize];
            self.g.read_clusters(&*self.dev, &f.chain[first..last], &mut t)?;
            buf[..n].copy_from_slice(&t[skip..skip + n]);
        }
        Ok(n)
    }

    pub fn read_file(&self, path: &str, max: usize) -> Result<Vec<u8>, Error> {
        let f = self.open(path)?;
        if f.size as usize > max {
            return Err(Error::TooBig);
        }
        let mut v = vec![0u8; f.size as usize];
        self.read_at(&f, 0, &mut v)?;
        Ok(v)
    }

    // -------------------------------------------------------- writing

    fn alloc(&self, st: &mut State, n: usize) -> Result<Vec<u32>, Error> {
        let (g, dev) = (&self.g, &*self.dev);
        let mut out = Vec::with_capacity(n);
        let mut c = if g.valid(st.hint) { st.hint } else { 2 };
        let mut scanned = 0u32;
        while out.len() < n {
            if scanned >= g.clusters {
                return Err(Error::NoSpace);
            }
            if g.fat_get(dev, &mut st.cache, c)? == 0 {
                out.push(c);
            }
            c = if c + 1 >= g.clusters + 2 { 2 } else { c + 1 };
            scanned += 1;
        }
        let r = (|| {
            for i in 0..n {
                g.fat_set(dev, &mut st.cache, out[i], if i + 1 < n { out[i + 1] } else { EOC })?;
            }
            g.fat_flush(dev, &mut st.cache)
        })();
        if let Err(e) = r {
            st.cache.dirty = false;
            st.cache.sec = u64::MAX;
            let _ = self.free(st, &out);
            return Err(e);
        }
        st.hint = c;
        st.free_delta -= n as i64;
        Ok(out)
    }

    fn free(&self, st: &mut State, chain: &[u32]) -> Result<(), Error> {
        for &c in chain {
            self.g.fat_set(&*self.dev, &mut st.cache, c, 0)?;
        }
        self.g.fat_flush(&*self.dev, &mut st.cache)?;
        st.free_delta += chain.len() as i64;
        Ok(())
    }

    fn write_clusters(&self, chain: &[u32], data: &[u8]) -> Result<(), Error> {
        let cb = self.g.cluster_bytes as usize;
        let mut i = 0;
        while i < chain.len() {
            let mut j = i + 1;
            while j < chain.len() && chain[j] == chain[j - 1] + 1 && (j - i) * cb < 1 << 20 {
                j += 1;
            }
            let (from, to) = (i * cb, j * cb);
            let s = self.g.cluster_sec(chain[i]);
            if to <= data.len() {
                self.g.write_sec(&*self.dev, s, &data[from..to])?;
            } else {
                let mut t = vec![0u8; to - from];
                let have = data.len().saturating_sub(from);
                t[..have].copy_from_slice(&data[from..from + have]);
                self.g.write_sec(&*self.dev, s, &t)?;
            }
            i = j;
        }
        Ok(())
    }

    /// Claim clusters and fill them; returns the chain (empty for no data).
    fn store(&self, st: &mut State, data: &[u8]) -> Result<Vec<u32>, Error> {
        let n = data.len().div_ceil(self.g.cluster_bytes as usize);
        if n == 0 {
            return Ok(Vec::new());
        }
        let chain = self.alloc(st, n)?;
        if let Err(e) = self.write_clusters(&chain, data) {
            let _ = self.free(st, &chain);
            return Err(e);
        }
        Ok(chain)
    }

    /// Write back the directory sectors covering bytes `a..b` of `raw`.
    fn write_dir_bytes(&self, chain: &[u32], raw: &[u8], a: usize, b: usize) -> Result<(), Error> {
        let bps = self.g.bps as usize;
        let cb = self.g.cluster_bytes as usize;
        let mut p = a / bps * bps;
        while p < b {
            let s = self.g.cluster_sec(chain[p / cb]) + ((p % cb) / bps) as u64;
            self.g.write_sec(&*self.dev, s, &raw[p..p + bps])?;
            p += bps;
        }
        Ok(())
    }

    fn add_entry(&self, st: &mut State, dir: u32, name: &str, attr: u8, cluster: u32, size: u32) -> Result<(), Error> {
        let (g, dev) = (&self.g, &*self.dev);
        let (mut raw, mut chain) = g.read_dir(dev, &mut st.cache, dir)?;
        let ents = parse_dir(&raw);
        if ents.iter().any(|e| e.matches(name)) {
            return Err(Error::Exists);
        }
        let (short, units) = match exact_short(name) {
            Some(s) => (s, Vec::new()),
            None => {
                let taken: Vec<[u8; 11]> = ents.iter().map(|e| e.short).collect();
                (gen_short(name, &taken), name.encode_utf16().collect::<Vec<u16>>())
            }
        };
        let nl = units.len().div_ceil(13);
        let need = nl + 1;
        // Find `need` consecutive free slots; grow the directory if needed.
        let start = loop {
            let slots = raw.len() / 32;
            let (mut run, mut at, mut found) = (0, 0, None);
            for i in 0..slots {
                let b0 = raw[i * 32];
                if b0 == 0 || b0 == 0xe5 {
                    if run == 0 {
                        at = i;
                    }
                    run += 1;
                    if run == need {
                        found = Some(at);
                        break;
                    }
                } else {
                    run = 0;
                }
            }
            if let Some(s) = found {
                break s;
            }
            if raw.len() + g.cluster_bytes as usize > 65536 * 32 {
                return Err(Error::NoSpace);
            }
            let c = self.alloc(st, 1)?;
            let zero = vec![0u8; g.cluster_bytes as usize];
            let r = self.write_clusters(&c, &zero).and_then(|_| {
                g.fat_set(dev, &mut st.cache, *chain.last().unwrap(), c[0])?;
                g.fat_flush(dev, &mut st.cache)
            });
            if let Err(e) = r {
                st.cache.dirty = false;
                st.cache.sec = u64::MAX;
                let _ = self.free(st, &c);
                return Err(e);
            }
            chain.push(c[0]);
            raw.extend_from_slice(&zero);
        };
        let sum = lfn_checksum(&short);
        for k in 0..nl {
            let seq = nl - k; // on disk, the last part comes first
            let e = &mut raw[(start + k) * 32..(start + k + 1) * 32];
            e.fill(0);
            e[0] = seq as u8 | if k == 0 { 0x40 } else { 0 };
            e[11] = ATTR_LFN;
            e[13] = sum;
            for (j, &p) in LFN_POS.iter().enumerate() {
                let idx = (seq - 1) * 13 + j;
                let u = if idx < units.len() { units[idx] } else if idx == units.len() { 0 } else { 0xffff };
                e[p..p + 2].copy_from_slice(&u.to_le_bytes());
            }
        }
        raw[(start + nl) * 32..(start + need) * 32].copy_from_slice(&short_entry(&short, attr, cluster, size));
        self.write_dir_bytes(&chain, &raw, start * 32, (start + need) * 32)
    }

    fn mkdir(&self, st: &mut State, parent: u32, name: &str) -> Result<u32, Error> {
        let cb = self.g.cluster_bytes as usize;
        let mut d = vec![0u8; cb];
        let c = self.alloc(st, 1)?;
        d[..32].copy_from_slice(&short_entry(b".          ", ATTR_DIR, c[0], 0));
        let up = if parent == self.g.root { 0 } else { parent };
        d[32..64].copy_from_slice(&short_entry(b"..         ", ATTR_DIR, up, 0));
        let r = self.write_clusters(&c, &d).and_then(|_| self.add_entry(st, parent, name, ATTR_DIR, c[0], 0));
        if let Err(e) = r {
            let _ = self.free(st, &c);
            return Err(e);
        }
        Ok(c[0])
    }

    fn update_fsinfo(&self, st: &mut State) -> Result<(), Error> {
        let Some(s) = self.g.fsinfo else { return Ok(()) };
        if st.free_delta == 0 {
            return Ok(());
        }
        let mut b = vec![0u8; self.g.bps as usize];
        self.g.read_sec(&*self.dev, s, &mut b)?;
        if le32(&b, 0) != 0x4161_5252 || le32(&b, 484) != 0x6141_7272 {
            return Ok(());
        }
        let free = le32(&b, 488);
        if free != 0xffff_ffff {
            let nf = (free as i64 + st.free_delta).clamp(0, self.g.clusters as i64) as u32;
            b[488..492].copy_from_slice(&nf.to_le_bytes());
        }
        b[492..496].copy_from_slice(&st.hint.to_le_bytes());
        st.free_delta = 0;
        self.g.write_sec(&*self.dev, s, &b)
    }

    /// Create or replace a file, creating missing parent directories.
    pub fn write_file(&self, path: &str, data: &[u8]) -> Result<(), Error> {
        let comps = split_path(path);
        let (&fname, dirs) = comps.split_last().ok_or(Error::BadPath)?;
        if comps.iter().any(|c| !valid_long_name(c)) {
            return Err(Error::BadPath);
        }
        if data.len() > u32::MAX as usize {
            return Err(Error::TooBig);
        }
        let mut guard = self.st.lock();
        let st = &mut *guard;
        let (g, dev) = (&self.g, &*self.dev);
        let mut dir = g.root;
        for d in dirs {
            dir = match g.find(dev, &mut st.cache, dir, d)? {
                Some(e) if e.is_dir() => if e.cluster == 0 { g.root } else { e.cluster },
                Some(_) => return Err(Error::NotDir),
                None => self.mkdir(st, dir, d)?,
            };
        }
        let existing = g.find(dev, &mut st.cache, dir, fname)?;
        if existing.as_ref().is_some_and(|e| e.is_dir()) {
            return Err(Error::IsDir);
        }
        let chain = self.store(st, data)?;
        let first = chain.first().copied().unwrap_or(0);
        let r = match &existing {
            None => self.add_entry(st, dir, fname, ATTR_ARCHIVE, first, data.len() as u32),
            Some(e) => (|| {
                let (mut raw, dchain) = g.read_dir(dev, &mut st.cache, dir)?;
                let o = e.slot * 32;
                let mut ne = short_entry(&e.short, e.attr | ATTR_ARCHIVE, first, data.len() as u32);
                ne[12..16].copy_from_slice(&raw[o + 12..o + 16]); // keep case flags and creation time
                ne[16..18].copy_from_slice(&raw[o + 16..o + 18]);
                raw[o..o + 32].copy_from_slice(&ne);
                self.write_dir_bytes(&dchain, &raw, o, o + 32)
            })(),
        };
        if let Err(e) = r {
            let _ = self.free(st, &chain);
            let _ = self.update_fsinfo(st);
            return Err(e);
        }
        if let Some(e) = existing {
            if g.valid(e.cluster) {
                let old = g.chain(dev, &mut st.cache, e.cluster)?;
                self.free(st, &old)?;
            }
        }
        if let Err(e) = self.update_fsinfo(st) {
            log!("fat: FSInfo not updated: {}", e);
        }
        self.dev.flush()
    }
}
