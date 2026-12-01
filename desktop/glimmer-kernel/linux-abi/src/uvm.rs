//! Our replacement for Linux's nvidia-uvm, covering the explicit-memory path
//! libcuda uses (`cuInit`, contexts, streams, `cuMemAlloc`/`cuMemFree`).
//! Managed memory (GPU page faults, migration) is answered with
//! `NV_ERR_NOT_SUPPORTED`.
//!
//! As on Linux, libcuda creates the GPU VA space through RM and hands it to
//! UVM, which owns its page tables. We write those page tables ourselves in
//! the Pascal+ "version 2" GMMU format that Ada (RTX 4090) uses, with
//! memory and physical-page queries served by the RM core's UVM interface
//! (`rm_gpu_ops_*` in nv-kernel.o) behind [`GpuOps`].
//!
//! Unproven on hardware: encodings follow NVIDIA's published dev_mmu.h
//! (NV_MMU_VER2_*), checked by the tests below.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::nvdev::{PhysRange, Uvm};
use crate::vfs::UserMem;

// Commands (Linux numbering: plain integers, not _IOC).
pub const UVM_INITIALIZE: u32 = 0x3000_0001;
pub const UVM_DEINITIALIZE: u32 = 0x3000_0002;
pub const UVM_REGISTER_GPU_VASPACE: u32 = 25;
pub const UVM_UNREGISTER_GPU_VASPACE: u32 = 26;
pub const UVM_REGISTER_CHANNEL: u32 = 27;
pub const UVM_UNREGISTER_CHANNEL: u32 = 28;
pub const UVM_MAP_EXTERNAL_ALLOCATION: u32 = 33;
pub const UVM_FREE: u32 = 34;
pub const UVM_REGISTER_GPU: u32 = 37;
pub const UVM_UNREGISTER_GPU: u32 = 38;
pub const UVM_PAGEABLE_MEM_ACCESS: u32 = 39;
pub const UVM_UNMAP_EXTERNAL: u32 = 66;
pub const UVM_ALLOC_SEMAPHORE_POOL: u32 = 68;
pub const UVM_VALIDATE_VA_RANGE: u32 = 72;
pub const UVM_CREATE_EXTERNAL_RANGE: u32 = 73;
pub const UVM_MM_INITIALIZE: u32 = 75;

// NV_STATUS values (nvstatuscodes.h).
pub const NV_OK: u32 = 0;
pub const NV_ERR_GPU_UUID_NOT_FOUND: u32 = 0x12;
pub const NV_ERR_INVALID_ADDRESS: u32 = 0x1e;
pub const NV_ERR_INVALID_ARGUMENT: u32 = 0x1f;
pub const NV_ERR_INVALID_DEVICE: u32 = 0x26;
pub const NV_ERR_INVALID_STATE: u32 = 0x40;
pub const NV_ERR_NO_MEMORY: u32 = 0x51;
pub const NV_ERR_NOT_SUPPORTED: u32 = 0x56;
pub const NV_ERR_OBJECT_NOT_FOUND: u32 = 0x57;
pub const NV_ERR_UVM_ADDRESS_IN_USE: u32 = 0x68;

/// `UVM_MAX_GPUS` = NV_MAX_DEVICES (32) × UVM_PARENT_ID_MAX_SUB_PROCESSORS (8).
pub const UVM_MAX_GPUS: usize = 256;
/// sizeof(UvmGpuMappingAttributes): 16-byte UUID + five NvU32.
pub const GPU_ATTR_SIZE: usize = 36;

/// Parameter block sizes, from the struct layouts in uvm_ioctl.h
/// (NvU64 fields 8-aligned, NV_STATUS is NvU32).
pub fn param_size(cmd: u32) -> Option<usize> {
    Some(match cmd {
        UVM_INITIALIZE => 16,               // flags u64, rmStatus
        UVM_DEINITIALIZE => 0,
        UVM_MM_INITIALIZE => 8,             // uvmFd, rmStatus
        UVM_PAGEABLE_MEM_ACCESS => 8,       // NvBool (padded), rmStatus
        UVM_REGISTER_GPU => 40,             // uuid16, numaEnabled, numaNodeId, rmCtrlFd, hClient, hSmcPartRef, rmStatus
        UVM_UNREGISTER_GPU => 20,
        UVM_REGISTER_GPU_VASPACE => 32,     // uuid16, rmCtrlFd, hClient, hVaSpace, rmStatus
        UVM_UNREGISTER_GPU_VASPACE => 20,
        UVM_REGISTER_CHANNEL => 56,         // uuid16, fd, hClient, hChannel, pad, base, length, rmStatus, pad
        UVM_UNREGISTER_CHANNEL => 12,
        UVM_MAP_EXTERNAL_ALLOCATION => 24 + GPU_ATTR_SIZE * UVM_MAX_GPUS + 8 + 16,
        UVM_UNMAP_EXTERNAL => 40,           // base, length, uuid16, rmStatus, pad
        UVM_FREE => 16,
        UVM_ALLOC_SEMAPHORE_POOL => 16 + GPU_ATTR_SIZE * UVM_MAX_GPUS + 8 + 8,
        UVM_VALIDATE_VA_RANGE | UVM_CREATE_EXTERNAL_RANGE => 24,
        _ => return None,
    })
}

/// Offset of `rmStatus` in each block.
fn status_offset(cmd: u32) -> usize {
    match cmd {
        UVM_INITIALIZE => 8,
        UVM_MM_INITIALIZE | UVM_PAGEABLE_MEM_ACCESS => 4,
        UVM_REGISTER_GPU => 36,
        UVM_UNREGISTER_GPU | UVM_UNREGISTER_GPU_VASPACE => 16,
        UVM_REGISTER_GPU_VASPACE => 28,
        UVM_REGISTER_CHANNEL => 48,
        UVM_UNREGISTER_CHANNEL => 8,
        UVM_MAP_EXTERNAL_ALLOCATION => 24 + GPU_ATTR_SIZE * UVM_MAX_GPUS + 8 + 12,
        UVM_UNMAP_EXTERNAL => 32,
        UVM_FREE => 8,
        UVM_ALLOC_SEMAPHORE_POOL => 16 + GPU_ATTR_SIZE * UVM_MAX_GPUS + 8,
        UVM_VALIDATE_VA_RANGE | UVM_CREATE_EXTERNAL_RANGE => 16,
        _ => 0,
    }
}

fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn rd64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn uuid(b: &[u8], o: usize) -> [u8; 16] {
    b[o..o + 16].try_into().unwrap()
}

// ---------------------------------------------------------------------------
// GMMU version 2 page-table format (Pascal through Ada).

/// Where a page or page table lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aperture {
    Video,
    SysCoherent,
    SysNonCoherent,
}

pub mod gmmu {
    use super::Aperture;

    pub const PTE_VALID: u64 = 1 << 0;
    pub const PTE_VOL: u64 = 1 << 3;
    pub const PTE_PRIVILEGE: u64 = 1 << 5;
    pub const PTE_READ_ONLY: u64 = 1 << 6;
    pub const PTE_ATOMIC_DISABLE: u64 = 1 << 7;

    /// Bits of virtual address consumed at each level, top first:
    /// PD3 48:47, PD2 46:38, PD1 37:29, PD0 28:21 (dual 16-byte entries),
    /// PT 20:12 for 4 KiB pages or 20:16 for 64 KiB pages.
    pub const VA_BITS: u32 = 49;

    pub fn pde_index(level: usize, va: u64) -> usize {
        match level {
            3 => ((va >> 47) & 0x3) as usize,
            2 => ((va >> 38) & 0x1ff) as usize,
            1 => ((va >> 29) & 0x1ff) as usize,
            0 => ((va >> 21) & 0xff) as usize,
            _ => unreachable!(),
        }
    }

    pub fn pte_index(va: u64, big: bool) -> usize {
        if big { ((va >> 16) & 0x1f) as usize } else { ((va >> 12) & 0x1ff) as usize }
    }

    /// Bytes of one table at each level (entries × entry size).
    pub fn table_size(level: Option<usize>, big: bool) -> u64 {
        match level {
            Some(3) => 4 * 8,
            Some(2) | Some(1) => 512 * 8,
            Some(0) => 256 * 16,
            None if big => 32 * 8,
            None => 512 * 8,
            Some(_) => unreachable!(),
        }
    }

    fn pde_aperture(a: Aperture) -> u64 {
        match a {
            Aperture::Video => 1,
            Aperture::SysCoherent => 2,
            Aperture::SysNonCoherent => 3,
        }
    }

    fn pte_aperture(a: Aperture) -> u64 {
        match a {
            Aperture::Video => 0,
            Aperture::SysCoherent => 2,
            Aperture::SysNonCoherent => 3,
        }
    }

    /// NV_MMU_VER2_PDE: APERTURE 2:1, VOL 3:3, ADDRESS 53:8 (addr >> 12).
    pub fn pde(table: u64, a: Aperture) -> u64 {
        let vol = if a == Aperture::Video { 0 } else { 1 << 3 };
        (pde_aperture(a) << 1) | vol | ((table >> 12) << 8)
    }

    /// NV_MMU_VER2_DUAL_PDE small half: APERTURE_SMALL 66:65, VOL_SMALL 67,
    /// ADDRESS_SMALL 117:72 (addr >> 12). Returned as the upper u64.
    pub fn dual_pde_small(table: u64, a: Aperture) -> u64 {
        let vol = if a == Aperture::Video { 0 } else { 1 << 3 };
        (pde_aperture(a) << 1) | vol | ((table >> 12) << 8)
    }

    /// NV_MMU_VER2_DUAL_PDE big half: APERTURE_BIG 2:1, VOL_BIG 3,
    /// ADDRESS_BIG 53:4 (addr >> 8, since big-page tables are 256-byte aligned).
    pub fn dual_pde_big(table: u64, a: Aperture) -> u64 {
        let vol = if a == Aperture::Video { 0 } else { 1 << 3 };
        (pde_aperture(a) << 1) | vol | ((table >> 8) << 4)
    }

    /// NV_MMU_VER2_PTE: VALID 0, APERTURE 2:1, VOL 3, READ_ONLY 6,
    /// ATOMIC_DISABLE 7, ADDRESS 53:8 (addr >> 12), KIND 63:56.
    pub fn pte(phys: u64, a: Aperture, kind: u8, read_only: bool, atomic: bool) -> u64 {
        let mut v = PTE_VALID | (pte_aperture(a) << 1) | ((phys >> 12) << 8) | ((kind as u64) << 56);
        if a != Aperture::Video {
            v |= PTE_VOL;
        }
        if read_only {
            v |= PTE_READ_ONLY;
        }
        if !atomic {
            v |= PTE_ATOMIC_DISABLE;
        }
        v
    }
}

/// A physically contiguous run of an RM memory object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemChunk {
    pub phys: u64,
    pub len: u64,
    pub aperture: Aperture,
}

/// What `rm_gpu_ops_get_external_alloc_ptes` and friends tell us about an
/// RM memory object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalAlloc {
    pub chunks: Vec<MemChunk>,
    pub page_size: u64,
    pub kind: u8,
    pub size: u64,
}

/// What we need from the RM core (its UVM interface, `rm_gpu_ops_*`).
pub trait GpuOps {
    /// GPU registered with RM under this UUID (via the caller's RM client).
    fn gpu_exists(&mut self, uuid: &[u8; 16], rm_ctrl_fd: i32, h_client: u32) -> bool;
    /// Take over an RM VA space; returns the root page directory location.
    fn adopt_vaspace(&mut self, uuid: &[u8; 16], rm_ctrl_fd: i32, h_client: u32, h_vaspace: u32)
        -> Result<(u64, Aperture), u32>;
    fn release_vaspace(&mut self, uuid: &[u8; 16]);
    /// Physical layout of an RM memory object (vidmem from cuMemAlloc).
    fn external_alloc(&mut self, rm_ctrl_fd: i32, h_client: u32, h_memory: u32) -> Result<ExternalAlloc, u32>;
    /// Allocate zeroed vidmem for a page table (`size` bytes, aligned to `size`).
    fn alloc_table(&mut self, uuid: &[u8; 16], size: u64) -> Result<u64, u32>;
    /// Write little-endian u64s into a page table.
    fn write_table(&mut self, uuid: &[u8; 16], phys: u64, index: usize, values: &[u64]);
    /// Invalidate the GPU TLB for this VA space (MMU_INVALIDATE via the
    /// GPU's fault/flush method, done by RM).
    fn invalidate_tlb(&mut self, uuid: &[u8; 16]);
}

/// Software shadow of one VA space's page-table tree.
#[derive(Default)]
struct Tables {
    root: u64,
    /// (level, prefix of VA above that level) → table phys
    dirs: BTreeMap<(usize, u64), u64>,
    /// (big?, PD0-aligned VA) → PT phys
    pts: BTreeMap<(bool, u64), u64>,
}

impl Tables {
    fn prefix(level: usize, va: u64) -> u64 {
        // The VA bits that select the table at `level` (bits above it).
        match level {
            3 => 0,
            2 => va >> 47,
            1 => va >> 38,
            0 => va >> 29,
            _ => unreachable!(),
        }
    }

    /// Ensure the path to `va`'s page table exists; return the PT.
    fn walk<G: GpuOps>(&mut self, g: &mut G, uuid: &[u8; 16], va: u64, big: bool) -> Result<u64, u32> {
        let mut table = self.root;
        for level in [3usize, 2, 1] {
            let key = (level - 1, Self::prefix(level - 1, va));
            let child = match self.dirs.get(&key) {
                Some(&t) => t,
                None => {
                    let sz = gmmu::table_size(Some(level - 1), false);
                    let t = g.alloc_table(uuid, sz)?;
                    g.write_table(uuid, table, gmmu::pde_index(level, va), &[gmmu::pde(t, Aperture::Video)]);
                    self.dirs.insert(key, t);
                    t
                }
            };
            table = child;
        }
        // `table` is now the PD0 covering va.
        let pd0 = table;
        let pt_key = (big, va & !((1u64 << 21) - 1));
        if let Some(&pt) = self.pts.get(&pt_key) {
            return Ok(pt);
        }
        let pt = g.alloc_table(uuid, gmmu::table_size(None, big))?;
        let i = gmmu::pde_index(0, va);
        // Dual PDE: entry i is 16 bytes = u64 index 2i (big half), 2i+1 (small half).
        if big {
            g.write_table(uuid, pd0, 2 * i, &[gmmu::dual_pde_big(pt, Aperture::Video)]);
        } else {
            g.write_table(uuid, pd0, 2 * i + 1, &[gmmu::dual_pde_small(pt, Aperture::Video)]);
        }
        self.pts.insert(pt_key, pt);
        Ok(pt)
    }
}

struct VaSpace {
    tables: Tables,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RangeKind {
    External,
}

#[derive(Clone, Debug)]
struct Range {
    len: u64,
    kind: RangeKind,
    /// GPUs this range is mapped on (UUID), with the page size used.
    mapped: Vec<([u8; 16], u64)>,
}

#[derive(Default)]
struct FileState {
    initialized: bool,
    gpus: Vec<[u8; 16]>,
    vaspaces: BTreeMap<[u8; 16], VaSpace>,
    channels: Vec<(u32, u32)>,
    ranges: BTreeMap<u64, Range>,
}

pub struct UvmLite<G: GpuOps> {
    pub ops: G,
    files: BTreeMap<u64, FileState>,
    next: u64,
}

impl<G: GpuOps> UvmLite<G> {
    pub fn new(ops: G) -> Self {
        UvmLite { ops, files: BTreeMap::new(), next: 1 }
    }

    fn overlaps(st: &FileState, base: u64, len: u64) -> bool {
        st.ranges.range(..base + len).next_back().is_some_and(|(&b, r)| b + r.len > base)
    }

    fn map_range(&mut self, file: u64, uuid: [u8; 16], va: u64, alloc: &ExternalAlloc, offset: u64, len: u64, ro: bool)
        -> Result<u64, u32>
    {
        let st = self.files.get_mut(&file).ok_or(NV_ERR_INVALID_STATE)?;
        let vas = st.vaspaces.get_mut(&uuid).ok_or(NV_ERR_INVALID_DEVICE)?;
        let page = if alloc.page_size >= 1 << 16 && va % (1 << 16) == 0 && offset % (1 << 16) == 0 && len % (1 << 16) == 0 {
            1u64 << 16
        } else {
            4096
        };
        let big = page == 1 << 16;
        let mut done = 0;
        while done < len {
            // Physical address of alloc byte (offset + done).
            let mut o = offset + done;
            let mut phys = None;
            for c in &alloc.chunks {
                if o < c.len {
                    phys = Some((c.phys + o, c.aperture));
                    break;
                }
                o -= c.len;
            }
            let (pa, ap) = phys.ok_or(NV_ERR_INVALID_ARGUMENT)?;
            let v = va + done;
            let pt = vas.tables.walk(&mut self.ops, &uuid, v, big)?;
            let pte = gmmu::pte(pa, ap, alloc.kind, ro, true);
            self.ops.write_table(&uuid, pt, gmmu::pte_index(v, big), &[pte]);
            done += page;
        }
        self.ops.invalidate_tlb(&uuid);
        Ok(page)
    }

    fn unmap_on(&mut self, file: u64, uuid: [u8; 16], va: u64, len: u64, page: u64) {
        let Some(st) = self.files.get_mut(&file) else { return };
        let Some(vas) = st.vaspaces.get_mut(&uuid) else { return };
        let big = page == 1 << 16;
        let mut done = 0;
        while done < len {
            let v = va + done;
            if let Some(&pt) = vas.tables.pts.get(&(big, v & !((1u64 << 21) - 1))) {
                self.ops.write_table(&uuid, pt, gmmu::pte_index(v, big), &[0]);
            }
            done += page;
        }
        self.ops.invalidate_tlb(&uuid);
    }

    /// Handle one command on a parameter block; returns the NV_STATUS to
    /// store in `rmStatus`.
    pub fn handle(&mut self, file: u64, cmd: u32, p: &mut [u8]) -> u32 {
        let initialized = self.files.get(&file).is_some_and(|s| s.initialized);
        if cmd != UVM_INITIALIZE && cmd != UVM_MM_INITIALIZE && !initialized {
            return NV_ERR_INVALID_STATE;
        }
        match cmd {
            UVM_INITIALIZE => {
                self.files.entry(file).or_default().initialized = true;
                NV_OK
            }
            UVM_MM_INITIALIZE => NV_OK,
            UVM_PAGEABLE_MEM_ACCESS => {
                p[0..4].copy_from_slice(&0u32.to_le_bytes()); // no HMM
                NV_OK
            }
            UVM_REGISTER_GPU => {
                let id = uuid(p, 0);
                let (fd, hc) = (rd32(p, 24) as i32, rd32(p, 28));
                if !self.ops.gpu_exists(&id, fd, hc) {
                    return NV_ERR_GPU_UUID_NOT_FOUND;
                }
                p[16..20].copy_from_slice(&0u32.to_le_bytes()); // numaEnabled
                p[20..24].copy_from_slice(&(-1i32).to_le_bytes());
                let st = self.files.get_mut(&file).unwrap();
                if !st.gpus.contains(&id) {
                    st.gpus.push(id);
                }
                NV_OK
            }
            UVM_UNREGISTER_GPU => {
                let id = uuid(p, 0);
                let st = self.files.get_mut(&file).unwrap();
                if !st.gpus.contains(&id) {
                    return NV_ERR_INVALID_DEVICE;
                }
                st.gpus.retain(|g| *g != id);
                if st.vaspaces.remove(&id).is_some() {
                    self.ops.release_vaspace(&id);
                }
                NV_OK
            }
            UVM_REGISTER_GPU_VASPACE => {
                let id = uuid(p, 0);
                let (fd, hc, hv) = (rd32(p, 16) as i32, rd32(p, 20), rd32(p, 24));
                if !self.files[&file].gpus.contains(&id) {
                    return NV_ERR_INVALID_DEVICE;
                }
                if self.files[&file].vaspaces.contains_key(&id) {
                    return NV_ERR_INVALID_DEVICE;
                }
                match self.ops.adopt_vaspace(&id, fd, hc, hv) {
                    Ok((root, ap)) => {
                        // Child tables go in vidmem; the root may be anywhere RM put it.
                        let _ = ap;
                        let tables = Tables { root, ..Tables::default() };
                        self.files.get_mut(&file).unwrap().vaspaces.insert(id, VaSpace { tables });
                        NV_OK
                    }
                    Err(e) => e,
                }
            }
            UVM_UNREGISTER_GPU_VASPACE => {
                let id = uuid(p, 0);
                match self.files.get_mut(&file).unwrap().vaspaces.remove(&id) {
                    Some(_) => {
                        self.ops.release_vaspace(&id);
                        NV_OK
                    }
                    None => NV_ERR_INVALID_DEVICE,
                }
            }
            UVM_REGISTER_CHANNEL => {
                // Channels' instance blocks already point at the adopted VA
                // space; we only track them for fault attribution later.
                let (hc, hch) = (rd32(p, 20), rd32(p, 24));
                self.files.get_mut(&file).unwrap().channels.push((hc, hch));
                NV_OK
            }
            UVM_UNREGISTER_CHANNEL => {
                let (hc, hch) = (rd32(p, 0), rd32(p, 4));
                let ch = &mut self.files.get_mut(&file).unwrap().channels;
                let before = ch.len();
                ch.retain(|c| *c != (hc, hch));
                if ch.len() == before { NV_ERR_INVALID_ARGUMENT } else { NV_OK }
            }
            UVM_VALIDATE_VA_RANGE => {
                let (base, len) = (rd64(p, 0), rd64(p, 8));
                if len == 0 || base % 4096 != 0 || len % 4096 != 0 || base + len > 1 << gmmu::VA_BITS {
                    NV_ERR_INVALID_ADDRESS
                } else {
                    NV_OK
                }
            }
            UVM_CREATE_EXTERNAL_RANGE => {
                let (base, len) = (rd64(p, 0), rd64(p, 8));
                if len == 0 || base % 4096 != 0 || len % 4096 != 0 || base + len > 1 << gmmu::VA_BITS {
                    return NV_ERR_INVALID_ADDRESS;
                }
                let st = self.files.get_mut(&file).unwrap();
                if Self::overlaps(st, base, len) {
                    return NV_ERR_UVM_ADDRESS_IN_USE;
                }
                st.ranges.insert(base, Range { len, kind: RangeKind::External, mapped: Vec::new() });
                NV_OK
            }
            UVM_MAP_EXTERNAL_ALLOCATION => {
                let (base, len, offset) = (rd64(p, 0), rd64(p, 8), rd64(p, 16));
                let count_off = 24 + GPU_ATTR_SIZE * UVM_MAX_GPUS;
                let count = rd64(p, count_off) as usize;
                let (fd, hc, hm) = (rd32(p, count_off + 8) as i32, rd32(p, count_off + 12), rd32(p, count_off + 16));
                if count == 0 || count > UVM_MAX_GPUS || len == 0 || base % 4096 != 0 || len % 4096 != 0 {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                {
                    let st = &self.files[&file];
                    match st.ranges.get(&base) {
                        Some(r) if r.kind == RangeKind::External && r.len >= len => {}
                        _ => return NV_ERR_INVALID_ADDRESS,
                    }
                }
                let alloc = match self.ops.external_alloc(fd, hc, hm) {
                    Ok(a) => a,
                    Err(e) => return e,
                };
                if offset.checked_add(len).is_none_or(|e| e > alloc.size) {
                    return NV_ERR_INVALID_ARGUMENT;
                }
                for i in 0..count {
                    let a = 24 + i * GPU_ATTR_SIZE;
                    let id = uuid(p, a);
                    let ro = rd32(p, a + 16) == 3; // UvmGpuMappingTypeReadOnly
                    match self.map_range(file, id, base, &alloc, offset, len, ro) {
                        Ok(page) => self.files.get_mut(&file).unwrap().ranges.get_mut(&base).unwrap().mapped.push((id, page)),
                        Err(e) => return e,
                    }
                }
                NV_OK
            }
            UVM_UNMAP_EXTERNAL => {
                let (base, len, id) = (rd64(p, 0), rd64(p, 8), uuid(p, 16));
                let Some(r) = self.files[&file].ranges.get(&base).cloned() else { return NV_ERR_INVALID_ADDRESS };
                let Some(&(_, page)) = r.mapped.iter().find(|(g, _)| *g == id) else { return NV_ERR_INVALID_DEVICE };
                self.unmap_on(file, id, base, len.min(r.len), page);
                self.files.get_mut(&file).unwrap().ranges.get_mut(&base).unwrap().mapped.retain(|(g, _)| *g != id);
                NV_OK
            }
            UVM_FREE => {
                let base = rd64(p, 0);
                let Some(r) = self.files.get_mut(&file).unwrap().ranges.remove(&base) else {
                    return NV_ERR_INVALID_ADDRESS;
                };
                for (id, page) in r.mapped {
                    self.unmap_on(file, id, base, r.len, page);
                }
                NV_OK
            }
            UVM_ALLOC_SEMAPHORE_POOL => NV_ERR_NOT_SUPPORTED, // next: sysmem pool mapped on CPU + GPU
            _ => NV_ERR_NOT_SUPPORTED,
        }
    }
}

impl<G: GpuOps> Uvm for UvmLite<G> {
    fn open(&mut self) -> Result<u64, i32> {
        let id = self.next;
        self.next += 1;
        self.files.insert(id, FileState::default());
        Ok(id)
    }

    fn close(&mut self, file: u64) {
        if let Some(st) = self.files.remove(&file) {
            for id in st.vaspaces.keys() {
                self.ops.release_vaspace(id);
            }
        }
    }

    fn ioctl(&mut self, file: u64, cmd: u32, arg: u64, mem: &mut dyn UserMem) -> Result<i64, i32> {
        let Some(size) = param_size(cmd) else {
            // Unknown or unsupported command (tools, managed memory): Linux
            // nvidia-uvm returns -EINVAL for unknown numbers.
            return Err(crate::errno::EINVAL as i32);
        };
        let mut p = alloc::vec![0u8; size];
        if size > 0 {
            mem.read_user(arg, &mut p).map_err(|e| e as i32)?;
        }
        let status = self.handle(file, cmd, &mut p);
        if size > 0 {
            let so = status_offset(cmd);
            p[so..so + 4].copy_from_slice(&status.to_le_bytes());
            mem.write_user(arg, &p).map_err(|e| e as i32)?;
        }
        Ok(0)
    }

    fn mmap_info(&mut self, _file: u64, _offset: u64, _len: u64) -> Result<Vec<PhysRange>, i32> {
        Err(crate::errno::ENODEV as i32) // UVM mmaps are for managed memory
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvdev::tests::FakeMem;
    use std::collections::HashMap;

    const GPU: [u8; 16] = *b"GPU-4090-uuid-00";

    #[derive(Default)]
    struct FakeGpu {
        /// phys → u64 words
        mem: HashMap<u64, Vec<u64>>,
        next: u64,
        invalidations: u32,
        released: u32,
    }
    impl GpuOps for FakeGpu {
        fn gpu_exists(&mut self, u: &[u8; 16], _: i32, _: u32) -> bool {
            *u == GPU
        }
        fn adopt_vaspace(&mut self, _: &[u8; 16], _: i32, _: u32, _: u32) -> Result<(u64, Aperture), u32> {
            self.mem.insert(0x10_0000, vec![0; 4]);
            self.next = 0x20_0000;
            Ok((0x10_0000, Aperture::Video))
        }
        fn release_vaspace(&mut self, _: &[u8; 16]) {
            self.released += 1;
        }
        fn external_alloc(&mut self, _: i32, _: u32, h: u32) -> Result<ExternalAlloc, u32> {
            match h {
                // 2 MiB of vidmem in two 1 MiB chunks, 64 KiB pages.
                0xbeef => Ok(ExternalAlloc {
                    chunks: vec![
                        MemChunk { phys: 0x1_0000_0000, len: 1 << 20, aperture: Aperture::Video },
                        MemChunk { phys: 0x2_0000_0000, len: 1 << 20, aperture: Aperture::Video },
                    ],
                    page_size: 1 << 16,
                    kind: 0,
                    size: 2 << 20,
                }),
                _ => Err(NV_ERR_OBJECT_NOT_FOUND),
            }
        }
        fn alloc_table(&mut self, _: &[u8; 16], size: u64) -> Result<u64, u32> {
            let at = self.next;
            self.next += size.max(4096);
            self.mem.insert(at, vec![0; (size / 8) as usize]);
            Ok(at)
        }
        fn write_table(&mut self, _: &[u8; 16], phys: u64, index: usize, values: &[u64]) {
            let t = self.mem.get_mut(&phys).expect("write to unallocated table");
            t[index..index + values.len()].copy_from_slice(values);
        }
        fn invalidate_tlb(&mut self, _: &[u8; 16]) {
            self.invalidations += 1;
        }
    }

    /// Walk the fake tables like the GPU MMU would.
    fn translate(g: &FakeGpu, root: u64, va: u64) -> Option<(u64, u64)> {
        let mut t = root;
        for level in [3usize, 2, 1] {
            let e = g.mem[&t][gmmu::pde_index(level, va)];
            if (e >> 1) & 3 == 0 {
                return None;
            }
            t = ((e >> 8) & ((1 << 46) - 1)) << 12;
        }
        let i = gmmu::pde_index(0, va);
        let (big_e, small_e) = (g.mem[&t][2 * i], g.mem[&t][2 * i + 1]);
        let (pt, big) = if (big_e >> 1) & 3 != 0 {
            (((big_e >> 4) & ((1 << 50) - 1)) << 8, true)
        } else if (small_e >> 1) & 3 != 0 {
            (((small_e >> 8) & ((1 << 46) - 1)) << 12, false)
        } else {
            return None;
        };
        let pte = g.mem[&pt][gmmu::pte_index(va, big)];
        if pte & 1 == 0 {
            return None;
        }
        let page = if big { 1 << 16 } else { 4096 };
        Some(((((pte >> 8) & ((1 << 46) - 1)) << 12) + (va & (page - 1)), pte))
    }

    fn block(size: usize) -> Vec<u8> {
        vec![0u8; size]
    }

    fn call(u: &mut UvmLite<FakeGpu>, f: u64, cmd: u32, p: &mut Vec<u8>) -> u32 {
        let mut mem = FakeMem::default();
        mem.0.insert(0x1000, p.clone());
        u.ioctl(f, cmd, 0x1000, &mut mem).unwrap();
        *p = mem.0[&0x1000].clone();
        rd32(p, status_offset(cmd))
    }

    #[test]
    fn pte_and_pde_bits_match_dev_mmu() {
        // VALID, aperture video (0), address 53:8 = phys >> 12, kind 63:56.
        assert_eq!(gmmu::pte(0x1_2345_6000, Aperture::Video, 0, false, true), 1 | (0x12345_6 << 8));
        let p = gmmu::pte(0x4000, Aperture::SysNonCoherent, 0xfe, true, false);
        assert_eq!(p & 1, 1);
        assert_eq!((p >> 1) & 3, 3);
        assert_eq!(p & gmmu::PTE_VOL, gmmu::PTE_VOL);
        assert_eq!(p & gmmu::PTE_READ_ONLY, gmmu::PTE_READ_ONLY);
        assert_eq!(p & gmmu::PTE_ATOMIC_DISABLE, gmmu::PTE_ATOMIC_DISABLE);
        assert_eq!(p >> 56, 0xfe);
        assert_eq!((p >> 8) & 0xffff, 4);
        // PDE: aperture video = 1 at bits 2:1, no VALID bit.
        assert_eq!(gmmu::pde(0x20_0000, Aperture::Video), (1 << 1) | (0x200 << 8));
        // Dual PDE big half addresses in 256-byte units at 53:4.
        assert_eq!(gmmu::dual_pde_big(0x20_0100, Aperture::Video), (1 << 1) | (0x2001 << 4));
        // Index split of a 49-bit VA.
        let va = (3u64 << 47) | (0x1ab << 38) | (0x0cd << 29) | (0x7f << 21) | (0x155 << 12);
        assert_eq!(
            [gmmu::pde_index(3, va), gmmu::pde_index(2, va), gmmu::pde_index(1, va), gmmu::pde_index(0, va), gmmu::pte_index(va, false)],
            [3, 0x1ab, 0xcd, 0x7f, 0x155]
        );
        assert_eq!(gmmu::pte_index(0x1f_0000, true), 0x1f);
    }

    #[test]
    fn param_blocks_match_header_layouts() {
        assert_eq!(param_size(UVM_MAP_EXTERNAL_ALLOCATION), Some(9264));
        assert_eq!(status_offset(UVM_MAP_EXTERNAL_ALLOCATION), 9260);
        assert_eq!(param_size(UVM_REGISTER_GPU), Some(40));
        assert_eq!(param_size(12345), None);
    }

    #[test]
    fn cumemalloc_flow_maps_and_frees() {
        let mut u = UvmLite::new(FakeGpu::default());
        let f = u.open().unwrap();

        let mut p = block(8);
        assert_eq!(call(&mut u, f, UVM_PAGEABLE_MEM_ACCESS, &mut p), NV_ERR_INVALID_STATE);
        let mut p = block(16);
        assert_eq!(call(&mut u, f, UVM_INITIALIZE, &mut p), NV_OK);

        let mut p = block(40);
        p[0..16].copy_from_slice(b"GPU-other-uuid-0");
        assert_eq!(call(&mut u, f, UVM_REGISTER_GPU, &mut p), NV_ERR_GPU_UUID_NOT_FOUND);
        p[0..16].copy_from_slice(&GPU);
        assert_eq!(call(&mut u, f, UVM_REGISTER_GPU, &mut p), NV_OK);
        assert_eq!(rd32(&p, 20) as i32, -1);

        let mut p = block(32);
        p[0..16].copy_from_slice(&GPU);
        assert_eq!(call(&mut u, f, UVM_REGISTER_GPU_VASPACE, &mut p), NV_OK);

        // Reserve 2 MiB at a 64 KiB-aligned VA, then map the RM allocation.
        let base = 0x7f_c000_0000u64;
        let mut p = block(24);
        p[0..8].copy_from_slice(&base.to_le_bytes());
        p[8..16].copy_from_slice(&(2u64 << 20).to_le_bytes());
        assert_eq!(call(&mut u, f, UVM_CREATE_EXTERNAL_RANGE, &mut p), NV_OK);
        assert_eq!(call(&mut u, f, UVM_CREATE_EXTERNAL_RANGE, &mut p), NV_ERR_UVM_ADDRESS_IN_USE);

        let mut p = block(param_size(UVM_MAP_EXTERNAL_ALLOCATION).unwrap());
        p[0..8].copy_from_slice(&base.to_le_bytes());
        p[8..16].copy_from_slice(&(2u64 << 20).to_le_bytes());
        p[24..40].copy_from_slice(&GPU);
        let c = 24 + GPU_ATTR_SIZE * UVM_MAX_GPUS;
        p[c..c + 8].copy_from_slice(&1u64.to_le_bytes());
        p[c + 16..c + 20].copy_from_slice(&0xbeefu32.to_le_bytes());
        assert_eq!(call(&mut u, f, UVM_MAP_EXTERNAL_ALLOCATION, &mut p), NV_OK);

        let root = 0x10_0000;
        let (pa, pte) = translate(&u.ops, root, base + 0x1234).unwrap();
        assert_eq!(pa, 0x1_0000_1234);
        assert_eq!((pte >> 1) & 3, 0); // video aperture
        assert_eq!(translate(&u.ops, root, base + (1 << 20) + 0x10).unwrap().0, 0x2_0000_0010);
        assert_eq!(translate(&u.ops, root, base + (2 << 20) - 1).unwrap().0, 0x2_000f_ffff);
        assert!(translate(&u.ops, root, base + (2 << 20)).is_none());
        assert!(u.ops.invalidations >= 1);

        // cuMemFree
        let mut p = block(16);
        p[0..8].copy_from_slice(&base.to_le_bytes());
        assert_eq!(call(&mut u, f, UVM_FREE, &mut p), NV_OK);
        assert!(translate(&u.ops, root, base).is_none());
        assert_eq!(call(&mut u, f, UVM_FREE, &mut p), NV_ERR_INVALID_ADDRESS);

        // Managed-memory features answer NOT_SUPPORTED; unknown numbers EINVAL.
        let mut p = block(param_size(UVM_ALLOC_SEMAPHORE_POOL).unwrap());
        assert_eq!(call(&mut u, f, UVM_ALLOC_SEMAPHORE_POOL, &mut p), NV_ERR_NOT_SUPPORTED);
        let mut mem = FakeMem::default();
        assert_eq!(u.ioctl(f, 51, 0x1000, &mut mem).unwrap_err(), crate::errno::EINVAL as i32);

        u.close(f);
        assert_eq!(u.ops.released, 1);
    }

    #[test]
    fn map_without_range_or_vaspace_fails() {
        let mut u = UvmLite::new(FakeGpu::default());
        let f = u.open().unwrap();
        call(&mut u, f, UVM_INITIALIZE, &mut block(16));
        let mut p = block(param_size(UVM_MAP_EXTERNAL_ALLOCATION).unwrap());
        p[0..8].copy_from_slice(&0x10_0000u64.to_le_bytes());
        p[8..16].copy_from_slice(&0x1000u64.to_le_bytes());
        let c = 24 + GPU_ATTR_SIZE * UVM_MAX_GPUS;
        p[c..c + 8].copy_from_slice(&1u64.to_le_bytes());
        assert_eq!(call(&mut u, f, UVM_MAP_EXTERNAL_ALLOCATION, &mut p), NV_ERR_INVALID_ADDRESS);
    }
}
