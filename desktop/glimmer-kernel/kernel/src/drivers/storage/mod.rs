//! Storage: NVMe controllers, GPT partitions, FAT32 (the ESP, read/write
//! under `\EFI\GLIMMER\` only) and ext4 (read-only).
//!
//! The rest of the kernel uses the small API here:
//! - `disks()`: controllers, namespaces and partitions.
//! - `list_dir(path)`, `read_file(path)`, `file_crc32(path)`.
//! - `write_file(path, data)`: only `\EFI\GLIMMER\...` on the ESP, or a
//!   FAT volume on a Glimmer-type partition.
//!
//! Paths are `\EFI\GLIMMER\x.txt` (the ESP) or `volume:/path`, where the
//! volume is `esp`, `linux` (the first ext4 volume), or a partition name
//! such as `nvme0n1p2`. `/` and `\` both separate components.
//!
//! Safety: disks are read-only unless the block layer (`block.rs`) allows a
//! write. Nothing here formats or repartitions.

#![allow(dead_code)] // API for the rest of the kernel; not all of it has callers yet

pub mod block;
pub mod ext4;
pub mod fat;
pub mod gpt;
pub mod nvme;

use crate::drivers::hal::{PciDevice, Spin};
use crate::log;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use block::{BlockDevice, Error, Partition, RawDevice, WritePolicy};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

// ------------------------------------------------------------ helpers

/// A lock for long operations (a whole file write). Unlike `hal::Spin` it
/// leaves interrupts on, so the timer keeps running during disk I/O.
pub struct Lock<T> {
    busy: AtomicBool,
    v: UnsafeCell<T>,
}
unsafe impl<T: Send> Sync for Lock<T> {}
unsafe impl<T: Send> Send for Lock<T> {}
pub struct LockGuard<'a, T>(&'a Lock<T>);
impl<T> Lock<T> {
    pub const fn new(v: T) -> Self {
        Lock { busy: AtomicBool::new(false), v: UnsafeCell::new(v) }
    }
    pub fn lock(&self) -> LockGuard<'_, T> {
        while self.busy.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
        LockGuard(self)
    }
}
impl<T> core::ops::Deref for LockGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.0.v.get() }
    }
}
impl<T> core::ops::DerefMut for LockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.0.v.get() }
    }
}
impl<T> Drop for LockGuard<'_, T> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

static CRC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

/// CRC-32 (IEEE 802.3, as used by GPT, zlib and Python's `zlib.crc32`).
pub fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &b in data {
        c = CRC_TABLE[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}
pub fn crc32(data: &[u8]) -> u32 {
    crc32_update(0, data)
}

// ------------------------------------------------------------ API types

#[derive(Clone)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone)]
pub struct PartInfo {
    pub name: String,
    pub index: u32,
    pub type_name: &'static str,
    pub type_guid: String,
    pub label: String,
    pub first_lba: u64,
    pub blocks: u64,
    pub fs: &'static str,
    pub access: &'static str,
}

#[derive(Clone)]
pub struct DiskInfo {
    pub name: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub block_size: usize,
    pub blocks: u64,
    pub partitions: Vec<PartInfo>,
}

enum Fs {
    Fat(fat::Fat),
    Ext4(ext4::Ext4),
}

struct Volume {
    names: Vec<String>,
    part: Arc<Partition>,
    is_esp: bool,
    fs: Fs,
}

struct State {
    ctrls: Vec<Arc<nvme::Controller>>,
    namespaces: Vec<Arc<nvme::Namespace>>,
    disks: Vec<DiskInfo>,
    parts: Vec<Arc<Partition>>,
    volumes: Vec<Volume>,
}

static STATE: Spin<Option<Arc<State>>> = Spin::new(None);

fn state() -> Result<Arc<State>, Error> {
    STATE.lock().clone().ok_or(Error::NotFound)
}

const MAX_READ: usize = 32 << 20;

fn size_text(bytes: u64) -> String {
    if bytes >= 10 << 30 {
        format!("{} GiB", bytes >> 30)
    } else {
        format!("{} MiB", bytes >> 20)
    }
}

// ------------------------------------------------------------ init

fn probe_fs(p: &Arc<Partition>) -> Option<Fs> {
    let dev: Arc<dyn BlockDevice> = p.clone();
    if let Ok(e) = ext4::Ext4::mount(dev.clone()) {
        return Some(Fs::Ext4(e));
    }
    fat::Fat::mount(dev).ok().map(Fs::Fat)
}

/// Find NVMe controllers, read their partition tables and mount what we can.
pub fn init(devs: &[PciDevice]) -> Vec<String> {
    let mut st = State { ctrls: Vec::new(), namespaces: Vec::new(), disks: Vec::new(), parts: Vec::new(), volumes: Vec::new() };
    let mut lines = Vec::new();
    for d in devs.iter().filter(|d| d.class == 0x01 && d.subclass == 0x08 && d.prog_if == 0x02) {
        let i = st.ctrls.len();
        match nvme::probe(i, d) {
            Ok((c, nss)) => {
                st.ctrls.push(c);
                st.namespaces.extend(nss);
            }
            Err(e) => {
                log!("nvme{}: {:02x}:{:02x}.{}: {}", i, d.bus, d.dev, d.func, e);
                lines.push(format!("NVMe {:02x}:{:02x}.{}: {}", d.bus, d.dev, d.func, e));
            }
        }
    }
    let (mut n_esp, mut n_linux) = (0, 0);
    for ns in st.namespaces.clone() {
        let raw: Arc<dyn RawDevice> = ns.clone();
        let mut info = DiskInfo {
            name: ns.name.clone(),
            model: ns.ctrl.model.clone(),
            serial: ns.ctrl.serial.clone(),
            firmware: ns.ctrl.firmware.clone(),
            block_size: ns.block_size,
            blocks: ns.blocks,
            partitions: Vec::new(),
        };
        let table = match gpt::parse(&*ns, &ns.name) {
            Ok(t) => t,
            Err(e) => {
                log!("gpt: {}: {}", ns.name, e);
                None
            }
        };
        let mut found = Vec::new();
        match &table {
            Some(t) => {
                log!(
                    "gpt: {}: disk {}, {} partition(s){}",
                    ns.name, t.disk_guid, t.entries.len(), if t.from_backup { " (from backup header)" } else { "" }
                );
                for e in &t.entries {
                    let name = format!("{}p{}", ns.name, e.index);
                    let blocks = e.last - e.first + 1;
                    let p = if e.type_guid == gpt::ESP {
                        Partition::new_esp(raw.clone(), e.first, blocks, name)
                    } else if e.type_guid == gpt::GLIMMER_DATA {
                        Partition::new(raw.clone(), e.first, blocks, name, WritePolicy::Glimmer)
                    } else {
                        Partition::new(raw.clone(), e.first, blocks, name, WritePolicy::ReadOnly("not a Glimmer partition"))
                    };
                    found.push((Arc::new(p), e.index, e.type_guid, e.name.clone()));
                }
            }
            None => {
                log!("gpt: {}: no partition table; probing the whole disk read-only", ns.name);
                let p = Partition::new(raw.clone(), 0, ns.blocks, ns.name.clone(), WritePolicy::ReadOnly("disk without a GPT"));
                found.push((Arc::new(p), 0, gpt::Guid([0; 16]), String::new()));
            }
        }
        for (p, index, ty, label) in found {
            let fs = probe_fs(&p);
            let fs_name = match &fs {
                Some(Fs::Fat(_)) => "FAT32",
                Some(Fs::Ext4(_)) => "ext4",
                None => "-",
            };
            let pi = PartInfo {
                name: p.name.clone(),
                index,
                type_name: if index == 0 { "whole disk" } else { gpt::type_name(&ty) },
                type_guid: format!("{}", ty),
                label,
                first_lba: p.start(),
                blocks: p.num_blocks(),
                fs: fs_name,
                access: p.policy_name(),
            };
            log!(
                "gpt: {} #{} \"{}\" {} ({}) LBA {}..{} = {}, fs {}, {}",
                pi.name, index, pi.label, pi.type_name, pi.type_guid, pi.first_lba,
                pi.first_lba + pi.blocks - 1, size_text(pi.blocks * ns.block_size as u64), fs_name, pi.access
            );
            if ty == gpt::ESP {
                log!("storage: {}: {} clusters under \\EFI\\GLIMMER at mount", p.name, p.owned_clusters());
            }
            info.partitions.push(pi);
            if let Some(fs) = fs {
                let mut names = vec![p.name.clone()];
                let is_esp = ty == gpt::ESP;
                match &fs {
                    Fs::Fat(f) => {
                        if is_esp {
                            names.push(if n_esp == 0 { String::from("esp") } else { format!("esp{}", n_esp) });
                            n_esp += 1;
                        }
                        log!("fat: {}: label \"{}\", {}-byte clusters", p.name, f.g.label, f.cluster_bytes());
                    }
                    Fs::Ext4(e) => {
                        names.push(if n_linux == 0 { String::from("linux") } else { format!("linux{}", n_linux) });
                        n_linux += 1;
                        log!(
                            "ext4: {}: label \"{}\", {} x {} B blocks, last mounted on \"{}\", features: {}",
                            p.name, e.label, e.blocks, e.bs, e.last_mounted, e.features()
                        );
                        if e.needs_recovery {
                            log!("ext4: {}: journal needs recovery; recent changes may not be visible", p.name);
                        }
                    }
                }
                st.volumes.push(Volume { names, part: p.clone(), is_esp, fs });
            }
            st.parts.push(p);
        }
        lines.push(format!(
            "{}: {} ({}), {}, {} partition(s)",
            info.name, info.model, info.serial, size_text(info.blocks * info.block_size as u64), info.partitions.len()
        ));
        st.disks.push(info);
    }
    if st.ctrls.is_empty() {
        log!("storage: no NVMe controllers");
    }
    *STATE.lock() = Some(Arc::new(st));
    lines
}

// ------------------------------------------------------------ API

pub fn disks() -> Vec<DiskInfo> {
    state().map(|s| s.disks.clone()).unwrap_or_default()
}

/// Split `vol:/rest` (default volume: the ESP) and run `f` on the volume.
fn with_volume<R>(path: &str, f: impl FnOnce(&Volume, &str) -> Result<R, Error>) -> Result<R, Error> {
    let s = state()?;
    let (name, rest) = match path.find(':') {
        Some(i) if !path[..i].contains(['/', '\\']) => (&path[..i], &path[i + 1..]),
        _ => ("esp", path),
    };
    let v = s.volumes.iter().find(|v| v.names.iter().any(|n| n.eq_ignore_ascii_case(name))).ok_or(Error::NotFound)?;
    f(v, rest)
}

pub fn list_dir(path: &str) -> Result<Vec<DirEntry>, Error> {
    with_volume(path, |v, p| match &v.fs {
        Fs::Fat(f) => f.list(p),
        Fs::Ext4(e) => e.list(p),
    })
}

pub fn read_file(path: &str) -> Result<Vec<u8>, Error> {
    with_volume(path, |v, p| match &v.fs {
        Fs::Fat(f) => f.read_file(p, MAX_READ),
        Fs::Ext4(e) => e.read_file(p, MAX_READ),
    })
}

/// Size and CRC-32 of a file of any size, read in 512 KiB pieces.
pub fn file_crc32(path: &str) -> Result<(u64, u32), Error> {
    with_volume(path, |v, p| {
        let mut buf = vec![0u8; 512 << 10];
        let mut crc = 0;
        let mut off = 0u64;
        match &v.fs {
            Fs::Fat(f) => {
                let h = f.open(p)?;
                while off < h.size {
                    let n = f.read_at(&h, off, &mut buf)?;
                    crc = crc32_update(crc, &buf[..n]);
                    off += n as u64;
                }
            }
            Fs::Ext4(e) => {
                let i = e.lookup(p)?;
                if !i.is_file() {
                    return Err(Error::Unsupported("not a regular file"));
                }
                while off < i.size {
                    let n = e.read_at(&i, off, &mut buf)?;
                    crc = crc32_update(crc, &buf[..n]);
                    off += n as u64;
                }
            }
        }
        Ok((off, crc))
    })
}

fn under_glimmer(p: &str) -> bool {
    let c = fat::split_path(p);
    c.len() > 2 && c[0].eq_ignore_ascii_case("EFI") && c[1].eq_ignore_ascii_case("GLIMMER")
}

/// Create or replace a file. On the ESP only under `\EFI\GLIMMER\`; ext4
/// is read-only. (The block layer enforces this again for every block.)
pub fn write_file(path: &str, data: &[u8]) -> Result<(), Error> {
    with_volume(path, |v, p| {
        if v.is_esp && !under_glimmer(p) {
            log!("storage: REFUSED write_file {}: only \\EFI\\GLIMMER\\ is writable on the ESP", path);
            return Err(Error::Refused(String::from("only \\EFI\\GLIMMER\\ is writable on the ESP")));
        }
        match &v.fs {
            Fs::Fat(f) => f.write_file(p, data),
            Fs::Ext4(_) => Err(Error::Refused(String::from("ext4 is mounted read-only"))),
        }
    })
}
