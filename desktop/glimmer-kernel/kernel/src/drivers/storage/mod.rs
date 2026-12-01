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
    let test = st.ctrls.iter().any(|c| c.serial.starts_with("GLIMMERTEST"));
    *STATE.lock() = Some(Arc::new(st));
    if test {
        selftest(&mut lines);
    }
    lines
}

// ------------------------------------------------------------ API

pub fn disks() -> Vec<DiskInfo> {
    state().map(|s| s.disks.clone()).unwrap_or_default()
}

/// Split `vol:/rest` (default volume: the ESP) and run `f` on the volume.
fn with_volume<R>(path: &str, f: impl FnOnce(&Volume, &str) -> Result<R, Error>) -> Result<R, Error> {
    let (name, rest) = match path.find(':') {
        Some(i) if !path[..i].contains(['/', '\\']) => (&path[..i], &path[i + 1..]),
        _ => ("esp", path),
    };
    let removable = REMOVABLE.lock().iter().find(|v| v.names.iter().any(|n| n.eq_ignore_ascii_case(name))).cloned();
    if let Some(v) = removable {
        return f(&v, rest);
    }
    let s = state()?;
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

// ------------------------------------------------------------ VM self-test

fn tree(path: &str, depth: usize, budget: &mut usize) {
    let ents = match list_dir(path) {
        Ok(e) => e,
        Err(e) => {
            log!("storage test: list {}: {}", path, e);
            return;
        }
    };
    let pad = "  ".repeat(depth + 1);
    let shown = ents.len().min(12);
    for e in &ents[..shown] {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        if e.is_dir {
            log!("storage test: {}{}/", pad, e.name);
            if depth < 4 {
                let sep = if path.ends_with('/') { "" } else { "/" };
                tree(&format!("{}{}{}", path, sep, e.name), depth + 1, budget);
            }
        } else {
            log!("storage test: {}{}  ({} bytes)", pad, e.name, e.size);
        }
    }
    if ents.len() > shown {
        log!("storage test: {}... {} entries in total", pad, ents.len());
    }
}

fn show_text(path: &str) {
    match read_file(path) {
        Ok(d) => {
            let s = String::from_utf8_lossy(&d);
            log!("storage test: {} ({} bytes, crc32 {:08x}): \"{}\"", path, d.len(), crc32(&d), s.trim_end().replace('\n', "\\n"));
        }
        Err(e) => log!("storage test: read {}: {}", path, e),
    }
}

fn check(what: &str, ok: bool, lines: &mut Vec<String>, pass: &mut u32, fail: &mut u32) {
    if ok {
        *pass += 1;
        log!("storage test: PASS {}", what);
    } else {
        *fail += 1;
        log!("storage test: FAIL {}", what);
        lines.push(format!("storage test FAIL: {}", what));
    }
}

/// Runs only when a controller's serial starts with GLIMMERTEST (the VM
/// test drives), so a real disk is never written by a test.
fn selftest(lines: &mut Vec<String>) {
    let (mut pass, mut fail) = (0u32, 0u32);
    let t0 = crate::drivers::hal::now_ms();
    log!("storage test: ---- begin (test drive detected) ----");
    let mut budget = 80;
    log!("storage test: tree of esp:/");
    tree("esp:/", 0, &mut budget);
    let mut budget = 60;
    log!("storage test: tree of linux:/");
    tree("linux:/", 0, &mut budget);
    show_text("esp:/README.TXT");
    show_text("esp:/docs/Notes about the Glimmer kernel/A file with a rather long name.txt");
    show_text("linux:/hello.txt");
    show_text("linux:/etc/os-release");
    show_text("linux:/deep/a/b/c/d/file.txt");
    if list_dir("linux1:/").is_ok() {
        show_text("linux1:/where.txt");
    }

    // Host-computed CRC-32s, written by the image builder.
    if let Ok(exp) = read_file("esp:/expected.txt") {
        for l in String::from_utf8_lossy(&exp).lines() {
            let mut it = l.split_whitespace();
            let (Some(p), Some(c), Some(sz)) = (it.next(), it.next(), it.next()) else { continue };
            let t = crate::drivers::hal::now_ms();
            match file_crc32(p) {
                Ok((n, crc)) => {
                    let ok = format!("{:08x}", crc) == c && format!("{}", n) == sz;
                    log!("storage test: crc32 {} = {:08x}, {} bytes, {} ms (host says {} {} bytes)", p, crc, n, crate::drivers::hal::now_ms() - t, c, sz);
                    check(&format!("crc32 of {} matches the host", p), ok, lines, &mut pass, &mut fail);
                }
                Err(e) => check(&format!("crc32 of {}: {}", p, e), false, lines, &mut pass, &mut fail),
            }
        }
    }

    // Writes inside \EFI\GLIMMER\.
    let msg = b"Hello from the Glimmer kernel: written over NVMe into \\EFI\\GLIMMER\\test.txt\n";
    let r = write_file("\\EFI\\GLIMMER\\test.txt", msg);
    check(&format!("write \\EFI\\GLIMMER\\test.txt ({:?})", r.as_ref().err().map(|e| format!("{}", e))), r.is_ok(), lines, &mut pass, &mut fail);
    let back = read_file("\\EFI\\GLIMMER\\test.txt");
    check("read back \\EFI\\GLIMMER\\test.txt", back.as_deref().ok() == Some(&msg[..]), lines, &mut pass, &mut fail);
    let big: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let p = "esp:/EFI/GLIMMER/Logs/Boot log written by Glimmer.bin";
    let r = write_file(p, &big);
    check(&format!("write {} ({} bytes, {:?})", p, big.len(), r.as_ref().err().map(|e| format!("{}", e))), r.is_ok(), lines, &mut pass, &mut fail);
    let c = file_crc32(p);
    log!("storage test: {} crc32 written {:08x}, read back {:?}", p, crc32(&big), c.as_ref().map(|(n, c)| format!("{:08x} ({} bytes)", c, n)).ok());
    check("read back the 300000-byte file", c.ok() == Some((big.len() as u64, crc32(&big))), lines, &mut pass, &mut fail);
    let small = b"overwritten: shorter content\n";
    let r = write_file(p, small);
    check("overwrite it with a shorter file", r.is_ok() && read_file(p).ok().as_deref() == Some(&small[..]), lines, &mut pass, &mut fail);
    let r = write_file(p, &big[..70_000]);
    check("overwrite it again (70000 bytes)", r.is_ok() && file_crc32(p).ok() == Some((70_000, crc32(&big[..70_000]))), lines, &mut pass, &mut fail);
    if let Ok(l) = list_dir("esp:/EFI/GLIMMER") {
        for e in l {
            log!("storage test:   \\EFI\\GLIMMER\\{}{} ({} bytes)", e.name, if e.is_dir { "\\" } else { "" }, e.size);
        }
    }

    // Writes that must be refused.
    let r = write_file("\\EFI\\BOOT\\evil.txt", b"x");
    check("API refuses \\EFI\\BOOT\\evil.txt", matches!(r, Err(Error::Refused(_))), lines, &mut pass, &mut fail);
    if let Ok(s) = state() {
        for v in s.volumes.iter().filter(|v| v.is_esp) {
            if let Fs::Fat(f) = &v.fs {
                // Straight to the FAT layer, past the API check: the block layer must refuse.
                for p in ["/EFI/BOOT/evil.txt", "/evil.txt", "/EFI/evil.txt"] {
                    let r = f.write_file(p, b"must not land on disk");
                    check(&format!("block layer refuses FAT write to {} ({:?})", p, r.as_ref().err().map(|e| format!("{}", e))), matches!(r, Err(Error::Refused(_))), lines, &mut pass, &mut fail);
                }
                let gone = f.list("/EFI/BOOT").map(|l| !l.iter().any(|e| e.name == "evil.txt")).unwrap_or(false)
                    && f.list("/").map(|l| !l.iter().any(|e| e.name == "evil.txt")).unwrap_or(false);
                check("no evil.txt anywhere after the refusals", gone, lines, &mut pass, &mut fail);
            }
            let blk = vec![0u8; v.part.block_size()];
            let r = v.part.write_blocks(0, &blk);
            check("block layer refuses the ESP boot sector", matches!(r, Err(Error::Refused(_))), lines, &mut pass, &mut fail);
        }
        for v in s.volumes.iter().filter(|v| matches!(v.fs, Fs::Ext4(_))) {
            let blk = vec![0u8; v.part.block_size()];
            let r = v.part.write_blocks(2, &blk);
            check(&format!("block layer refuses ext4 partition {}", v.part.name), matches!(r, Err(Error::Refused(_))), lines, &mut pass, &mut fail);
        }
        let r = write_file("linux:/hello.txt", b"x");
        check("API refuses writes to ext4", matches!(r, Err(Error::Refused(_))), lines, &mut pass, &mut fail);
        for ns in &s.namespaces {
            let blk = vec![0u8; ns.block_size];
            let r = ns.write_blocks(0, &blk);
            check(&format!("whole-disk write to {} refused", ns.name), matches!(r, Err(Error::Refused(_))), lines, &mut pass, &mut fail);
        }
        if let Some(ns) = s.namespaces.first() {
            let r = ns.ctrl.read_nsid(0x7777);
            check(&format!("NVMe error status decoded for a bad namespace ({:?})", r.as_ref().err().map(|e| format!("{}", e))), matches!(r, Err(Error::Device(_))), lines, &mut pass, &mut fail);
            let mut b = vec![0u8; ns.block_size];
            check("controller still works after the error", ns.read_blocks(0, &mut b).is_ok(), lines, &mut pass, &mut fail);
        }
        // Glimmer-type partitions: whole partition writable.
        for p in s.parts.iter().filter(|p| p.policy_name().starts_with("writable (Glimmer")) {
            let bs = p.block_size();
            let n = (64 << 10) / bs;
            let data: Vec<u8> = (0..n * bs).map(|i| (i as u8) ^ 0x5a).collect();
            let r = p.write_blocks(1, &data).and_then(|_| p.flush());
            let mut back = vec![0u8; n * bs];
            let ok = r.is_ok() && p.read_blocks(1, &mut back).is_ok() && back == data;
            check(&format!("write+flush+read 64 KiB on Glimmer partition {} ({} B blocks)", p.name, bs), ok, lines, &mut pass, &mut fail);
        }
    }
    log!("storage test: ---- end: {} passed, {} failed, {} ms ----", pass, fail, crate::drivers::hal::now_ms() - t0);
    lines.push(format!("storage self-test: {} passed, {} failed", pass, fail));
}

/// Flush and cleanly shut down every NVMe controller (CC.SHN), so drives
/// with a volatile write cache lose nothing. Call before reboot or power-off.
pub fn shutdown() {
    if let Ok(s) = state() {
        for c in &s.ctrls {
            c.shutdown();
        }
        crate::log!("storage: {} NVMe controller(s) shut down", s.ctrls.len());
    }
}

// ------------------------------------------------------------ removable disks

/// Volumes on removable disks (USB sticks), added after boot.
static REMOVABLE: Spin<Vec<Arc<Volume>>> = Spin::new(Vec::new());
static N_USB: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Partitions of a removable disk: GPT, else MBR, else a FAT filesystem on
/// the whole disk ("superfloppy"). (first LBA, blocks, label, index).
fn removable_parts(dev: &dyn BlockDevice, name: &str) -> Vec<(u64, u64, String, u32)> {
    if let Ok(Some(t)) = gpt::parse(dev, name) {
        return t.entries.iter().map(|e| (e.first, e.last - e.first + 1, e.name.clone(), e.index)).collect();
    }
    let mut s0 = vec![0u8; dev.block_size()];
    if dev.read_blocks(0, &mut s0).is_err() || s0[510] != 0x55 || s0[511] != 0xaa {
        return Vec::new();
    }
    // A FAT boot sector at LBA 0 means no partition table at all.
    if &s0[82..87] == b"FAT32" || &s0[54..59] == b"FAT16" || &s0[54..59] == b"FAT12" {
        return vec![(0, dev.num_blocks(), String::new(), 0)];
    }
    let mut v = Vec::new();
    for i in 0..4 {
        let e = &s0[446 + i * 16..462 + i * 16];
        let ty = e[4];
        let start = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as u64;
        let n = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as u64;
        if ty != 0 && n > 0 && start + n <= dev.num_blocks() {
            v.push((start, n, format!("MBR type {:#04x}", ty), i as u32 + 1));
        }
    }
    v
}

/// Add a USB stick (or other removable disk). FAT volumes on it are
/// writable only under `\EFI\GLIMMER\` (the same gate as the internal
/// ESP); everything else is read-only. Volumes are named `usb`, `usb1`, ...
pub fn add_removable(raw: Arc<dyn RawDevice>, label: &str, block_size: usize, blocks: u64) -> Vec<String> {
    let disk = raw.name();
    let mut lines = Vec::new();
    let parts = removable_parts(&*raw, &disk);
    if parts.is_empty() {
        log!("storage: {}: \"{}\": no partitions or filesystem found", disk, label);
    }
    for (first, n, plabel, index) in parts {
        let pname = if index == 0 { disk.clone() } else { format!("{}p{}", disk, index) };
        let probe = Partition::new(raw.clone(), first, n, pname.clone(), WritePolicy::ReadOnly("probing"));
        let is_fat = fat::Fat::mount(Arc::new(probe) as Arc<dyn BlockDevice>).is_ok();
        if !is_fat {
            log!("storage: {}: {} ({}) is not FAT32; ignored", disk, pname, plabel);
            continue;
        }
        let p = Arc::new(Partition::new_esp(raw.clone(), first, n, pname.clone()));
        let fs = match fat::Fat::mount(p.clone() as Arc<dyn BlockDevice>) {
            Ok(f) => f,
            Err(e) => {
                log!("storage: {}: mount failed: {}", pname, e);
                continue;
            }
        };
        let k = N_USB.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let vname = if k == 0 { String::from("usb") } else { format!("usb{}", k) };
        log!(
            "storage: {} \"{}\": {} = {}:, FAT32 label \"{}\", {}, {}",
            disk, label, pname, vname, fs.g.label, size_text(n * block_size as u64), p.policy_name()
        );
        lines.push(format!("USB disk {}: {} ({}), {}", vname, label, size_text(blocks * block_size as u64), p.policy_name()));
        REMOVABLE.lock().push(Arc::new(Volume { names: vec![vname, pname], part: p, is_esp: true, fs: Fs::Fat(fs) }));
    }
    lines
}

/// The internal ESP that Glimmer was booted from: the FAT ESP holding
/// `\EFI\GLIMMER-OS\glimmer.efi` (or a `\glimmer\modules` folder).
pub fn boot_esp() -> Option<String> {
    let s = state().ok()?;
    let mut fallback = None;
    for v in s.volumes.iter().filter(|v| v.is_esp) {
        let Fs::Fat(f) = &v.fs else { continue };
        if f.open("/EFI/GLIMMER-OS/glimmer.efi").is_ok() {
            return Some(v.names[0].clone());
        }
        if f.list("/glimmer/modules").is_ok() {
            fallback.get_or_insert(v.names[0].clone());
        }
    }
    fallback
}

/// The removable volume Glimmer most likely booted from: has
/// `\EFI\BOOT\BOOTX64.EFI`, preferring one that also has `\glimmer`.
pub fn boot_stick() -> Option<String> {
    let vols: Vec<Arc<Volume>> = REMOVABLE.lock().clone();
    let mut fallback = None;
    for v in vols {
        let Fs::Fat(f) = &v.fs else { continue };
        if f.open("/EFI/BOOT/BOOTX64.EFI").is_err() {
            continue;
        }
        if f.list("/glimmer").is_ok() {
            return Some(v.names[0].clone());
        }
        fallback.get_or_insert(v.names[0].clone());
    }
    fallback
}
