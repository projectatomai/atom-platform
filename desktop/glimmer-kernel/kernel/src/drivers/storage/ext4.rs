//! ext4, read-only: superblock, group descriptors (32- and 64-bit, meta_bg),
//! inodes, extent trees (and legacy block maps), directories (linear;
//! hashed/htree directories are read as linear, which they also are), and
//! file contents. Nothing here writes; the partition is read-only anyway.

use super::block::{read_bytes, BlockDevice, Error};
use super::DirEntry;
use crate::log;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

const MAGIC: u16 = 0xef53;
const INCOMPAT_FILETYPE: u32 = 0x2;
const INCOMPAT_RECOVER: u32 = 0x4;
const INCOMPAT_JOURNAL_DEV: u32 = 0x8;
const INCOMPAT_META_BG: u32 = 0x10;
const INCOMPAT_EXTENTS: u32 = 0x40;
const INCOMPAT_64BIT: u32 = 0x80;
const INCOMPAT_MMP: u32 = 0x100;
const INCOMPAT_FLEX_BG: u32 = 0x200;
const INCOMPAT_EA_INODE: u32 = 0x400;
const INCOMPAT_CSUM_SEED: u32 = 0x2000;
const INCOMPAT_LARGEDIR: u32 = 0x4000;
const INCOMPAT_INLINE_DATA: u32 = 0x8000;
const INCOMPAT_ENCRYPT: u32 = 0x10000;
const INCOMPAT_CASEFOLD: u32 = 0x20000;
const SUPPORTED: u32 = INCOMPAT_FILETYPE
    | INCOMPAT_RECOVER
    | INCOMPAT_META_BG
    | INCOMPAT_EXTENTS
    | INCOMPAT_64BIT
    | INCOMPAT_MMP
    | INCOMPAT_FLEX_BG
    | INCOMPAT_EA_INODE
    | INCOMPAT_CSUM_SEED
    | INCOMPAT_LARGEDIR
    | INCOMPAT_INLINE_DATA
    | INCOMPAT_ENCRYPT
    | INCOMPAT_CASEFOLD;

const FL_INDEX: u32 = 0x1000;
const FL_EXTENTS: u32 = 0x80000;
const FL_INLINE: u32 = 0x1000_0000;
const FL_ENCRYPT: u32 = 0x800;

const S_IFMT: u16 = 0xf000;
const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const S_IFLNK: u16 = 0xa000;

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub struct Ext4 {
    dev: Arc<dyn BlockDevice>,
    pub bs: u64,
    pub blocks: u64,
    first_data_block: u64,
    blocks_per_group: u64,
    inodes_per_group: u64,
    inode_size: u64,
    desc_size: u64,
    groups: u64,
    first_meta_bg: u64,
    incompat: u32,
    ro_compat: u32,
    pub label: String,
    pub last_mounted: String,
    pub needs_recovery: bool,
}

#[derive(Clone)]
pub struct Inode {
    pub ino: u32,
    pub mode: u16,
    pub size: u64,
    pub flags: u32,
    iblock: [u8; 60],
}

impl Inode {
    pub fn is_dir(&self) -> bool {
        self.mode & S_IFMT == S_IFDIR
    }
    pub fn is_file(&self) -> bool {
        self.mode & S_IFMT == S_IFREG
    }
    pub fn is_htree(&self) -> bool {
        self.flags & FL_INDEX != 0
    }
}

/// One mapped run: logical block, length, physical block (0 = hole/unwritten).
#[derive(Clone, Copy)]
struct Run {
    lblk: u64,
    len: u64,
    pblk: u64,
}

impl Ext4 {
    pub fn mount(dev: Arc<dyn BlockDevice>) -> Result<Ext4, Error> {
        let mut sb = [0u8; 1024];
        read_bytes(&*dev, 1024, &mut sb)?;
        if le16(&sb, 0x38) != MAGIC {
            return Err(Error::Corrupt("no ext2/3/4 superblock"));
        }
        let log_bs = le32(&sb, 0x18);
        if log_bs > 6 {
            return Err(Error::Corrupt("bad block size"));
        }
        let bs = 1024u64 << log_bs;
        let incompat = le32(&sb, 0x60);
        let ro_compat = le32(&sb, 0x64);
        if incompat & INCOMPAT_JOURNAL_DEV != 0 {
            return Err(Error::Unsupported("external journal device"));
        }
        if incompat & !SUPPORTED != 0 {
            log!("ext4: unknown incompatible features {:#x}", incompat & !SUPPORTED);
            return Err(Error::Unsupported("incompatible ext4 features"));
        }
        let is64 = incompat & INCOMPAT_64BIT != 0;
        let blocks = le32(&sb, 0x4) as u64 | if is64 { (le32(&sb, 0x150) as u64) << 32 } else { 0 };
        let rev = le32(&sb, 0x4c);
        let inode_size = if rev == 0 { 128 } else { le16(&sb, 0x58) as u64 };
        let desc_size = if is64 { (le16(&sb, 0xfe) as u64).max(32) } else { 32 };
        let bpg = le32(&sb, 0x20) as u64;
        let ipg = le32(&sb, 0x28) as u64;
        let first = le32(&sb, 0x14) as u64;
        if bpg == 0 || ipg == 0 || inode_size < 128 || !inode_size.is_power_of_two() || blocks * bs / dev.block_size() as u64 > dev.num_blocks() {
            return Err(Error::Corrupt("ext4 geometry inconsistent"));
        }
        let text = |a: usize, n: usize| -> String {
            String::from(core::str::from_utf8(&sb[a..a + n]).unwrap_or("").trim_end_matches('\0'))
        };
        let fs = Ext4 {
            dev,
            bs,
            blocks,
            first_data_block: first,
            blocks_per_group: bpg,
            inodes_per_group: ipg,
            inode_size,
            desc_size,
            groups: (blocks - first).div_ceil(bpg),
            first_meta_bg: le32(&sb, 0x104) as u64,
            incompat,
            ro_compat,
            label: text(0x78, 16),
            last_mounted: text(0x88, 64),
            needs_recovery: incompat & INCOMPAT_RECOVER != 0,
        };
        Ok(fs)
    }

    pub fn features(&self) -> String {
        let mut s = String::new();
        for (bit, n) in [
            (INCOMPAT_EXTENTS, "extents"),
            (INCOMPAT_64BIT, "64bit"),
            (INCOMPAT_FLEX_BG, "flex_bg"),
            (INCOMPAT_META_BG, "meta_bg"),
            (INCOMPAT_INLINE_DATA, "inline_data"),
            (INCOMPAT_ENCRYPT, "encrypt"),
            (INCOMPAT_CASEFOLD, "casefold"),
            (INCOMPAT_RECOVER, "needs_recovery"),
        ] {
            if self.incompat & bit != 0 {
                s.push_str(n);
                s.push(' ');
            }
        }
        if self.ro_compat & 0x400 != 0 {
            s.push_str("metadata_csum ");
        }
        String::from(s.trim_end())
    }

    fn read_block(&self, b: u64, buf: &mut [u8]) -> Result<(), Error> {
        if b >= self.blocks {
            return Err(Error::Corrupt("block number beyond the filesystem"));
        }
        read_bytes(&*self.dev, b * self.bs, buf)
    }

    fn has_super(&self, g: u64) -> bool {
        // sparse_super: groups 0, 1 and powers of 3, 5, 7.
        if g <= 1 || self.ro_compat & 1 == 0 {
            return true;
        }
        for p in [3u64, 5, 7] {
            let mut x = p;
            while x < g {
                x *= p;
            }
            if x == g {
                return true;
            }
        }
        false
    }

    /// Location of group `g`'s descriptor, in bytes.
    fn desc_offset(&self, g: u64) -> u64 {
        let per_block = self.bs / self.desc_size;
        let idx = g / per_block;
        let block = if self.incompat & INCOMPAT_META_BG != 0 && idx >= self.first_meta_bg {
            let mg = idx * per_block; // first group of this meta group
            self.first_data_block + mg * self.blocks_per_group + self.has_super(mg) as u64
        } else {
            self.first_data_block + 1 + idx
        };
        block * self.bs + (g % per_block) * self.desc_size
    }

    pub fn inode(&self, ino: u32) -> Result<Inode, Error> {
        if ino == 0 {
            return Err(Error::Corrupt("inode 0"));
        }
        let g = (ino as u64 - 1) / self.inodes_per_group;
        if g >= self.groups {
            return Err(Error::Corrupt("inode number beyond the filesystem"));
        }
        let mut d = vec![0u8; self.desc_size as usize];
        read_bytes(&*self.dev, self.desc_offset(g), &mut d)?;
        let mut table = le32(&d, 0x8) as u64;
        if self.desc_size >= 64 {
            table |= (le32(&d, 0x28) as u64) << 32;
        }
        let idx = (ino as u64 - 1) % self.inodes_per_group;
        let mut b = [0u8; 128];
        read_bytes(&*self.dev, table * self.bs + idx * self.inode_size, &mut b)?;
        let mode = le16(&b, 0);
        Ok(Inode {
            ino,
            mode,
            size: le32(&b, 0x4) as u64 | (le32(&b, 0x6c) as u64) << 32,
            flags: le32(&b, 0x20),
            iblock: b[0x28..0x28 + 60].try_into().unwrap(),
        })
    }

    fn extents(&self, node: &[u8], depth_left: u32, out: &mut Vec<Run>) -> Result<(), Error> {
        if le16(node, 0) != 0xf30a {
            return Err(Error::Corrupt("bad extent header"));
        }
        let n = le16(node, 2) as usize;
        let depth = le16(node, 6);
        if 12 + n * 12 > node.len() || depth as u32 > depth_left {
            return Err(Error::Corrupt("bad extent node"));
        }
        for i in 0..n {
            let e = &node[12 + i * 12..24 + i * 12];
            if depth == 0 {
                let mut len = le16(e, 4) as u64;
                let uninit = len > 32768;
                if uninit {
                    len -= 32768;
                }
                let p = (le16(e, 6) as u64) << 32 | le32(e, 8) as u64;
                out.push(Run { lblk: le32(e, 0) as u64, len, pblk: if uninit { 0 } else { p } });
            } else {
                let leaf = (le16(e, 8) as u64) << 32 | le32(e, 4) as u64;
                let mut b = vec![0u8; self.bs as usize];
                self.read_block(leaf, &mut b)?;
                self.extents(&b, depth as u32 - 1, out)?;
            }
        }
        Ok(())
    }

    /// Legacy (ext2/3) indirect block map, as runs.
    fn block_map(&self, ino: &Inode, nblocks: u64, out: &mut Vec<Run>) -> Result<(), Error> {
        let per = self.bs / 4;
        let mut push = |l: u64, p: u64| {
            if let Some(r) = out.last_mut() {
                if r.lblk + r.len == l && p != 0 && r.pblk != 0 && r.pblk + r.len == p {
                    r.len += 1;
                    return;
                }
            }
            out.push(Run { lblk: l, len: 1, pblk: p });
        };
        let ib = |i: usize| le32(&ino.iblock, i * 4) as u64;
        let mut l = 0u64;
        while l < nblocks.min(12) {
            push(l, ib(l as usize));
            l += 1;
        }
        let walk = |root: u64, level: u32, l: &mut u64, push: &mut dyn FnMut(u64, u64)| -> Result<(), Error> {
            fn rec(fs: &Ext4, blk: u64, level: u32, per: u64, l: &mut u64, end: u64, push: &mut dyn FnMut(u64, u64)) -> Result<(), Error> {
                let span = per.pow(level - 1);
                if blk == 0 {
                    *l = (*l + span * per).min(end);
                    return Ok(());
                }
                let mut b = vec![0u8; fs.bs as usize];
                fs.read_block(blk, &mut b)?;
                for i in 0..per as usize {
                    if *l >= end {
                        break;
                    }
                    let p = le32(&b, i * 4) as u64;
                    if level == 1 {
                        push(*l, p);
                        *l += 1;
                    } else {
                        rec(fs, p, level - 1, per, l, end, push)?;
                    }
                }
                Ok(())
            }
            rec(self, root, level, per, l, nblocks, push)
        };
        for (i, level) in [(12usize, 1u32), (13, 2), (14, 3)] {
            if l < nblocks {
                walk(ib(i), level, &mut l, &mut push)?;
            }
        }
        Ok(())
    }

    fn runs(&self, ino: &Inode) -> Result<Vec<Run>, Error> {
        let mut out = Vec::new();
        let nblocks = ino.size.div_ceil(self.bs);
        if ino.flags & FL_EXTENTS != 0 {
            self.extents(&ino.iblock, 5, &mut out)?;
        } else {
            self.block_map(ino, nblocks, &mut out)?;
        }
        out.sort_by_key(|r| r.lblk);
        Ok(out)
    }

    /// Read up to `buf.len()` bytes of the inode's data at `off`.
    pub fn read_at(&self, ino: &Inode, off: u64, buf: &mut [u8]) -> Result<usize, Error> {
        if off >= ino.size {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(ino.size - off) as usize;
        let buf = &mut buf[..n];
        if ino.flags & FL_INLINE != 0 {
            if ino.size > 60 {
                return Err(Error::Unsupported("inline data beyond the inode"));
            }
            buf.copy_from_slice(&ino.iblock[off as usize..off as usize + n]);
            return Ok(n);
        }
        if ino.flags & FL_ENCRYPT != 0 {
            return Err(Error::Unsupported("encrypted file"));
        }
        buf.fill(0);
        let end = off + n as u64;
        for r in self.runs(ino)? {
            let (rs, re) = (r.lblk * self.bs, (r.lblk + r.len) * self.bs);
            let (s, e) = (rs.max(off), re.min(end));
            if s >= e || r.pblk == 0 {
                continue;
            }
            let dev_off = r.pblk * self.bs + (s - rs);
            if r.pblk + r.len > self.blocks {
                return Err(Error::Corrupt("extent beyond the filesystem"));
            }
            read_bytes(&*self.dev, dev_off, &mut buf[(s - off) as usize..(e - off) as usize])?;
        }
        Ok(n)
    }

    fn read_dir(&self, ino: &Inode) -> Result<Vec<(String, u32, u8)>, Error> {
        if ino.size > 64 << 20 {
            return Err(Error::TooBig);
        }
        let mut d = vec![0u8; ino.size as usize];
        self.read_at(ino, 0, &mut d)?;
        let mut out = Vec::new();
        if ino.flags & FL_INLINE != 0 {
            // Inline directory: 4-byte parent inode, then entries.
            out.push((String::from(".."), le32(&d, 0), 2));
            parse_dirents(&d[4..], &mut out);
        } else {
            for blk in d.chunks(self.bs as usize) {
                parse_dirents(blk, &mut out);
            }
        }
        Ok(out)
    }

    pub fn lookup(&self, path: &str) -> Result<Inode, Error> {
        let mut cur = self.inode(2)?;
        for c in super::fat::split_path(path) {
            if !cur.is_dir() {
                return Err(Error::NotDir);
            }
            let ents = self.read_dir(&cur)?;
            let (_, ino, _) = ents.into_iter().find(|(n, _, _)| n == c).ok_or(Error::NotFound)?;
            cur = self.inode(ino)?;
        }
        Ok(cur)
    }

    pub fn list(&self, path: &str) -> Result<Vec<DirEntry>, Error> {
        let d = self.lookup(path)?;
        if !d.is_dir() {
            return Err(Error::NotDir);
        }
        let mut out = Vec::new();
        for (name, ino, ft) in self.read_dir(&d)? {
            if name == "." || name == ".." {
                continue;
            }
            // file_type: 1 file, 2 dir, 7 symlink; 0 means look at the inode.
            let (is_dir, size) = if ft == 0 || ft == 1 {
                let i = self.inode(ino)?;
                (i.is_dir(), i.size)
            } else {
                (ft == 2, 0)
            };
            let name = if ft == 7 { name + " (symlink)" } else { name };
            out.push(DirEntry { name, is_dir, size });
        }
        Ok(out)
    }

    pub fn read_file(&self, path: &str, max: usize) -> Result<Vec<u8>, Error> {
        let i = self.lookup(path)?;
        if i.is_dir() {
            return Err(Error::IsDir);
        }
        if i.mode & S_IFMT == S_IFLNK || !i.is_file() {
            return Err(Error::Unsupported("not a regular file"));
        }
        if i.size as usize > max {
            return Err(Error::TooBig);
        }
        let mut v = vec![0u8; i.size as usize];
        self.read_at(&i, 0, &mut v)?;
        Ok(v)
    }
}

fn parse_dirents(b: &[u8], out: &mut Vec<(String, u32, u8)>) {
    let mut o = 0;
    while o + 8 <= b.len() {
        let ino = le32(b, o);
        let rec = le16(b, o + 4) as usize;
        let nl = b[o + 6] as usize;
        let ft = b[o + 7];
        if rec < 8 || o + rec > b.len() {
            break;
        }
        // inode 0: unused slot, htree node, or checksum tail; skip.
        if ino != 0 && nl > 0 && o + 8 + nl <= b.len() {
            let name = String::from_utf8_lossy(&b[o + 8..o + 8 + nl]).into_owned();
            out.push((name, ino, ft));
        }
        o += rec;
    }
}
