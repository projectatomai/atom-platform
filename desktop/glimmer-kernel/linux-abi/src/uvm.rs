//! Our replacement for Linux's nvidia-uvm, covering the explicit-memory path
//! libcuda uses (`cuInit`, contexts, streams, `cuMemAlloc`/`cuMemFree`).
//! Managed memory (GPU page faults, migration) is answered with
//! `NV_ERR_NOT_SUPPORTED`.
//!
//! The flow follows NVIDIA's nvidia-uvm (open-gpu-kernel-modules 620.70.06):
//!
//! - `UVM_REGISTER_GPU` retains the GPU in RM (`uvm_gpu.c`: register by
//!   UUID, `get_gpu_info`, `device_create`, UVM's own address space and
//!   copy-engine channel).
//! - `UVM_REGISTER_GPU_VASPACE` dups libcuda's RM VA space
//!   (`dup_address_space`), builds a page tree of UVM's own with a fresh,
//!   zeroed root, and hands that root to RM with `set_page_directory`
//!   (`uvm_va_space.c`). libcuda allocates the VA space externally owned,
//!   so from then on UVM writes every PDE and PTE in it, including the
//!   ones for the channels' context buffers (`UVM_REGISTER_CHANNEL`,
//!   `uvm_user_channel.c`: `retain_channel`, map each resource with
//!   `get_channel_resource_ptes`, `bind_channel_resources`).
//! - `UVM_MAP_EXTERNAL_ALLOCATION` dups the caller's RM memory
//!   (`dup_memory`), asks RM for ready-made PTEs (`get_external_alloc_ptes`)
//!   and copies them into the tree (`uvm_map_external.c`).
//! - Page-table memory is vidmem. All writes to it go through the GPU's
//!   copy engine on UVM's channel (CE memset for new tables and clears, CE
//!   copy from inline pushbuffer data for PDEs and PTEs), then a host
//!   WFI + membar, then a host `MMU_TLB_INVALIDATE` for the page directory,
//!   then a semaphore release the CPU waits on (`uvm_mmu.c`,
//!   `uvm_pte_batch.c`, `uvm_ampere_host.c`, `uvm_turing_ce.c`).
//!
//! This module holds the hardware-independent part: ioctl decoding, the
//! page tree in the Turing..Ada GMMU version 2 format, the bookkeeping, and
//! the method encodings for the pushes ([`push`]). The RM calls sit behind
//! [`GpuOps`]; `uvm_rm.rs` implements it with `rm_gpu_ops_*` (feature
//! `nvidia`). The host tests drive the whole ioctl flow against a fake GPU.
//!
//! Unproven on hardware: encodings follow NVIDIA's published dev_mmu.h,
//! clc56f.h and clc7b5.h, checked only by the tests below.

use alloc::collections::{BTreeMap, BTreeSet};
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
pub const NV_ERR_IN_USE: u32 = 0x17;
pub const NV_ERR_INVALID_ADDRESS: u32 = 0x1e;
pub const NV_ERR_INVALID_ARGUMENT: u32 = 0x1f;
pub const NV_ERR_INVALID_CHANNEL: u32 = 0x21;
pub const NV_ERR_INVALID_DEVICE: u32 = 0x26;
pub const NV_ERR_INVALID_OFFSET: u32 = 0x37;
pub const NV_ERR_INVALID_STATE: u32 = 0x40;
pub const NV_ERR_NO_MEMORY: u32 = 0x51;
pub const NV_ERR_NOT_SUPPORTED: u32 = 0x56;
pub const NV_ERR_OBJECT_NOT_FOUND: u32 = 0x57;
pub const NV_ERR_OUT_OF_RANGE: u32 = 0x5b;
pub const NV_ERR_RC_ERROR: u32 = 0x60;
pub const NV_ERR_TIMEOUT: u32 = 0x65;
pub const NV_ERR_UVM_ADDRESS_IN_USE: u32 = 0x68;

/// `UVM_MAX_GPUS` = NV_MAX_DEVICES (32) × UVM_PARENT_ID_MAX_SUB_PROCESSORS (8).
pub const UVM_MAX_GPUS: usize = 256;
/// sizeof(UvmGpuMappingAttributes): 16-byte UUID + five NvU32.
pub const GPU_ATTR_SIZE: usize = 36;

pub const PAGE_4K: u64 = 1 << 12;
pub const PAGE_64K: u64 = 1 << 16;
pub const PAGE_2M: u64 = 1 << 21;
/// UVM_BIG_PAGE_SIZE: UVM only accepts VA spaces with 64 KiB big pages.
pub const BIG_PAGE_SIZE: u64 = PAGE_64K;
/// Channel buffers must sit below this VA on Turing..Ada (`max_channel_va`).
pub const MAX_CHANNEL_VA: u64 = 1 << 40;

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
        UVM_UNREGISTER_CHANNEL => 12,       // hClient, hChannel, rmStatus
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

/// `uvm_api_range_invalid_4k`
fn range_invalid(base: u64, len: u64) -> bool {
    len == 0 || base % PAGE_4K != 0 || len % PAGE_4K != 0 || base.checked_add(len).is_none_or(|e| e > 1 << gmmu::VA_BITS)
}

// ---------------------------------------------------------------------------
// GMMU version 2 page-table format (Turing through Ada; what uvm_turing_mmu.c
// writes, Ampere/Ada only add 512M pages, which we do not use).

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
    /// NV_MMU_PTE_KIND_GENERIC_MEMORY on Turing+.
    pub const KIND_GENERIC: u8 = 0x06;

    /// Bits of virtual address consumed at each level, top first:
    /// PD3 48:47, PD2 46:38, PD1 37:29, PD0 28:21 (dual 16-byte entries,
    /// or a 2 MiB PTE), PT 20:12 for 4 KiB pages or 20:16 for 64 KiB pages.
    pub const VA_BITS: u32 = 49;
    /// Entries in the root (PD3); what `set_page_directory` is told.
    pub const ROOT_ENTRIES: u32 = 4;
    /// UVM allocates every directory as 4 KiB (the root needs only 32 bytes
    /// but must be 4 KiB aligned; `allocation_size_turing`).
    pub const TABLE_BYTES: u64 = 4096;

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

    /// Bytes of one table actually used at each level.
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

    /// NV_MMU_VER2_PDE: IS_PDE 0 (=0), APERTURE 2:1, VOL 3 (UVM always sets
    /// it), ADDRESS 53:8 (sys) / 32:8 (vid), in 4 KiB units.
    pub fn pde(table: u64, a: Aperture) -> u64 {
        (pde_aperture(a) << 1) | (1 << 3) | ((table >> 12) << 8)
    }

    /// NV_MMU_VER2_DUAL_PDE small half (the upper u64): APERTURE_SMALL
    /// 66:65, VOL_SMALL 67, ADDRESS_SMALL 117:72 (4 KiB units).
    pub fn dual_pde_small(table: u64, a: Aperture) -> u64 {
        (pde_aperture(a) << 1) | (1 << 3) | ((table >> 12) << 8)
    }

    /// NV_MMU_VER2_DUAL_PDE big half (the lower u64): APERTURE_BIG 2:1,
    /// VOL_BIG 3, ADDRESS_BIG 53:4 (256-byte units: big-page tables are
    /// 256-byte aligned). IS_PDE (bit 0, =0) covers the whole entry.
    pub fn dual_pde_big(table: u64, a: Aperture) -> u64 {
        (pde_aperture(a) << 1) | (1 << 3) | ((table >> 8) << 4)
    }

    /// NV_MMU_VER2_PTE as `make_pte_turing` builds it: VALID 0, APERTURE
    /// 2:1, VOL 3 (set unless cached), READ_ONLY 6, ATOMIC_DISABLE 7,
    /// address in 4 KiB units at 53:8 (sys) or 32:8 + COMPTAGLINE 53:36
    /// (vid), KIND 63:56. RM builds the PTEs for external allocations; this
    /// is for tests and UVM-internal mappings.
    pub fn pte(phys: u64, a: Aperture, kind: u8, read_only: bool, atomic: bool) -> u64 {
        let ap = match a {
            Aperture::Video => 0,
            Aperture::SysCoherent => 2,
            Aperture::SysNonCoherent => 3,
        };
        let mut v = PTE_VALID | (ap << 1) | ((kind as u64) << 56);
        let addr = phys >> 12;
        if a == Aperture::Video {
            v |= (addr & ((1 << 25) - 1)) << 8 | (addr >> 25) << 36;
        } else {
            v |= PTE_VOL | addr << 8;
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

// ---------------------------------------------------------------------------
// What we need from RM.

/// A user RM object as named in UVM params (`uvm_rm_user_object_t`). Like
/// nvidia-uvm, we pass the client handle straight to RM; `rm_ctrl_fd` is
/// carried for validation, which nvidia-uvm does not do either (its
/// "Bug 1624521" TODO).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RmObject {
    pub rm_ctrl_fd: i32,
    pub h_client: u32,
    pub h_object: u32,
}

/// UvmGpuMappingAttributes minus the UUID.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapAttrs {
    pub mapping: u32,
    pub caching: u32,
    pub format: u32,
    pub element_bits: u32,
    pub compression: u32,
}

impl MapAttrs {
    fn from_block(b: &[u8], o: usize) -> Self {
        MapAttrs {
            mapping: rd32(b, o + 16),
            caching: rd32(b, o + 20),
            format: rd32(b, o + 24),
            element_bits: rd32(b, o + 28),
            compression: rd32(b, o + 32),
        }
    }

    /// `uvm_api_mapping_type_invalid`, `uvm_api_caching_type_invalid`,
    /// `uvm_api_kind_type_invalid`.
    fn valid(&self) -> bool {
        self.mapping <= 3
            && self.caching <= 2
            && self.compression < 2
            && self.format <= 1
            && matches!(self.element_bits, 0 | 1 | 2 | 4 | 5 | 6)
            && ((self.format == 0) == (self.element_bits == 0))
    }
}

/// What `dup_memory` reports (UvmGpuMemoryInfo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemInfo {
    pub size: u64,
    pub page_size: u64,
    pub sysmem: bool,
}

/// PTEs as RM formats them: `pte_size` bytes each (8, or 16 for a 2 MiB
/// PTE in a dual PDE0 slot), as little-endian u64 words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ptes {
    pub words: Vec<u64>,
    pub pte_size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaInfo {
    pub handle: u64,
    pub big_page_size: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuCaps {
    pub numa_enabled: bool,
    pub numa_node: i32,
}

/// One buffer a channel needs mapped (UvmGpuChannelResourceInfo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelResource {
    pub descriptor: u64,
    pub id: u32,
    pub alignment: u64,
    pub size: u64,
    pub page_size: u64,
    pub sysmem: bool,
}

/// What `retain_channel` reports (UvmGpuChannelInstanceInfo, trimmed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelInstance {
    /// The retained-channel pointer RM hands back.
    pub handle: u64,
    pub runlist: u32,
    /// TSG id if the channel is in a TSG (resources are shared per TSG).
    pub tsg: Option<u32>,
    pub resources: Vec<ChannelResource>,
}

/// Memory barrier kinds (uvm_membar_t).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Membar {
    None,
    Gpu,
    Sys,
}

/// One step of a page-table update, executed in order on UVM's channel.
/// Table addresses are vidmem physical; indexes count u64 words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtOp {
    /// `count` words from `index` set to `value` (CE memset_8).
    Fill { table: u64, index: usize, count: usize, value: u64 },
    /// Words written from `index` (CE copy from inline pushbuffer data).
    Write { table: u64, index: usize, words: Vec<u64> },
    /// Host WFI + membar between dependent groups (`uvm_hal_wfi_membar`).
    Barrier(Membar),
}

/// The RM side, mirroring the `nvUvmInterface*` calls nvidia-uvm makes.
/// Errors are NV_STATUS values.
pub trait GpuOps {
    /// `gpu_retain_by_uuid`: register the GPU with RM (first retain),
    /// `get_gpu_info` with the caller's client, `device_create`, and bring
    /// up UVM's own address space and channel. Counted per call.
    fn retain_gpu(&mut self, uuid: &[u8; 16], client: RmObject) -> Result<GpuCaps, u32>;
    fn release_gpu(&mut self, uuid: &[u8; 16]);
    /// `dup_address_space` of the caller's FERMI_VASPACE_A (`h_object`).
    fn dup_vaspace(&mut self, uuid: &[u8; 16], vaspace: RmObject) -> Result<VaInfo, u32>;
    /// `address_space_destroy`.
    fn destroy_vaspace(&mut self, va: u64);
    /// `set_page_directory`: point the VA space at our root (vidmem).
    fn set_page_directory(&mut self, va: u64, root: u64, entries: u32) -> Result<(), u32>;
    fn unset_page_directory(&mut self, va: u64);
    /// Vidmem for one page table, `size` bytes, aligned to 4 KiB. Contents
    /// are undefined; we clear it with a [`PtOp::Fill`].
    fn alloc_table(&mut self, uuid: &[u8; 16], size: u64) -> Result<u64, u32>;
    fn free_table(&mut self, uuid: &[u8; 16], table: u64);
    /// Push `ops` on UVM's channel for this GPU; if `invalidate` is set,
    /// follow with WFI + membar and a TLB invalidate of that PDB with that
    /// membar. Returns once the GPU has finished.
    fn commit(&mut self, uuid: &[u8; 16], ops: &[PtOp], invalidate: Option<(u64, Membar)>) -> Result<(), u32>;
    /// `dup_memory`: take a reference on the caller's RM memory.
    fn dup_memory(&mut self, uuid: &[u8; 16], h_client: u32, h_memory: u32) -> Result<(u64, MemInfo), u32>;
    /// `free_duped_handle`.
    fn free_memory(&mut self, uuid: &[u8; 16], mem: u64);
    /// `get_external_alloc_ptes` for `[offset, offset + size)` of `mem`.
    fn external_ptes(&mut self, va: u64, mem: u64, offset: u64, size: u64, page_size: u64, attrs: MapAttrs)
        -> Result<Ptes, u32>;
    /// `retain_channel`.
    fn retain_channel(&mut self, va: u64, h_client: u32, h_channel: u32) -> Result<ChannelInstance, u32>;
    /// `get_channel_resource_ptes`.
    fn channel_ptes(&mut self, va: u64, descriptor: u64, offset: u64, size: u64, page_size: u64) -> Result<Ptes, u32>;
    /// `bind_channel_resources` with (resource id, VA) pairs.
    fn bind_channel(&mut self, channel: u64, resources: &[(u32, u64)]) -> Result<(), u32>;
    /// `stop_channel` (not immediate).
    fn stop_channel(&mut self, channel: u64);
    /// `release_channel`.
    fn release_channel(&mut self, channel: u64);
}

// ---------------------------------------------------------------------------
// Page tree (uvm_page_tree_t, without directory freeing: tables live until
// the GPU VA space is unregistered).

/// Ops for one page-tree update, ordered as `write_gpu_state_gpu` and
/// `uvm_pte_batch` order them.
#[derive(Default)]
struct Batch {
    /// Clears of newly allocated tables.
    fills: Vec<PtOp>,
    /// PTE writes and clears.
    ptes: Vec<PtOp>,
    /// PDE writes, top-down as walked; emitted bottom-up.
    pdes: Vec<PtOp>,
}

impl Batch {
    fn write(v: &mut Vec<PtOp>, table: u64, index: usize, words: &[u64]) {
        if let Some(PtOp::Write { table: t, index: i, words: w }) = v.last_mut() {
            if *t == table && *i + w.len() == index && w.len() + words.len() <= 512 {
                w.extend_from_slice(words);
                return;
            }
        }
        v.push(PtOp::Write { table, index, words: words.to_vec() });
    }

    fn clear(v: &mut Vec<PtOp>, table: u64, index: usize, count: usize) {
        if let Some(PtOp::Fill { table: t, index: i, count: c, value: 0 }) = v.last_mut() {
            if *t == table && *i + *c == index {
                *c += count;
                return;
            }
        }
        v.push(PtOp::Fill { table, index, count, value: 0 });
    }

    fn into_ops(self) -> Vec<PtOp> {
        let mut ops = self.fills;
        if !ops.is_empty() {
            // New tables must read as empty before anything points at them.
            ops.push(PtOp::Barrier(Membar::Gpu));
        }
        ops.extend(self.ptes);
        ops.extend(self.pdes.into_iter().rev());
        ops
    }
}

struct PageTree {
    root: u64,
    /// (child level, VA bits above it) → PD2/PD1/PD0 table
    dirs: BTreeMap<(usize, u64), u64>,
    /// (big?, PD0-aligned VA) → PT
    pts: BTreeMap<(bool, u64), u64>,
    /// 2 MiB-aligned VAs mapped by a 2 MiB PTE in their PD0 slot.
    huge: BTreeSet<u64>,
    /// Every table we allocated, root included.
    tables: Vec<u64>,
}

impl PageTree {
    fn prefix(level: usize, va: u64) -> u64 {
        // The VA bits that select the table at `level` (bits above it).
        match level {
            2 => va >> 47,
            1 => va >> 38,
            0 => va >> 29,
            _ => unreachable!(),
        }
    }

    fn new_table<G: GpuOps>(&mut self, g: &mut G, uuid: &[u8; 16], b: &mut Batch) -> Result<u64, u32> {
        let t = g.alloc_table(uuid, gmmu::TABLE_BYTES)?;
        self.tables.push(t);
        b.fills.push(PtOp::Fill { table: t, index: 0, count: (gmmu::TABLE_BYTES / 8) as usize, value: 0 });
        Ok(t)
    }

    /// Ensure the directories down to the PD0 covering `va`; return it.
    fn pd0<G: GpuOps>(&mut self, g: &mut G, uuid: &[u8; 16], va: u64, b: &mut Batch) -> Result<u64, u32> {
        let mut table = self.root;
        for level in [3usize, 2, 1] {
            let key = (level - 1, Self::prefix(level - 1, va));
            table = match self.dirs.get(&key) {
                Some(&t) => t,
                None => {
                    let t = self.new_table(g, uuid, b)?;
                    Batch::write(&mut b.pdes, table, gmmu::pde_index(level, va), &[gmmu::pde(t, Aperture::Video)]);
                    self.dirs.insert(key, t);
                    t
                }
            };
        }
        Ok(table)
    }

    /// Ensure the 4 KiB or 64 KiB page table covering `va`; return it.
    fn pt<G: GpuOps>(&mut self, g: &mut G, uuid: &[u8; 16], va: u64, big: bool, b: &mut Batch) -> Result<u64, u32> {
        let base = va & !(PAGE_2M - 1);
        if let Some(&pt) = self.pts.get(&(big, base)) {
            return Ok(pt);
        }
        if self.huge.contains(&base) {
            return Err(NV_ERR_INVALID_STATE);
        }
        let pd0 = self.pd0(g, uuid, va, b)?;
        let pt = self.new_table(g, uuid, b)?;
        self.pts.insert((big, base), pt);
        // The dual PDE names both halves; rewrite it whole.
        let bigh = self.pts.get(&(true, base)).map_or(0, |&t| gmmu::dual_pde_big(t, Aperture::Video));
        let small = self.pts.get(&(false, base)).map_or(0, |&t| gmmu::dual_pde_small(t, Aperture::Video));
        Batch::write(&mut b.pdes, pd0, 2 * gmmu::pde_index(0, va), &[bigh, small]);
        Ok(pt)
    }

    /// 2 MiB PTEs need the PD0 slot free of page tables.
    fn huge_ok(&self, va: u64, len: u64) -> bool {
        (0..len / PAGE_2M).all(|i| {
            let v = va + i * PAGE_2M;
            !self.pts.contains_key(&(true, v)) && !self.pts.contains_key(&(false, v))
        })
    }

    /// Write RM's PTEs for `[va, va + n * page)`.
    fn map<G: GpuOps>(&mut self, g: &mut G, uuid: &[u8; 16], va: u64, page: u64, ptes: &Ptes, b: &mut Batch)
        -> Result<(), u32>
    {
        let per = (ptes.pte_size / 8) as usize;
        if per == 0 || ptes.words.len() % per != 0 {
            return Err(NV_ERR_INVALID_STATE);
        }
        for (n, pte) in ptes.words.chunks(per).enumerate() {
            let v = va + n as u64 * page;
            if page == PAGE_2M {
                let pd0 = self.pd0(g, uuid, v, b)?;
                let mut e = [0u64; 2];
                e[..per.min(2)].copy_from_slice(&pte[..per.min(2)]);
                Batch::write(&mut b.ptes, pd0, 2 * gmmu::pde_index(0, v), &e);
                self.huge.insert(v);
            } else {
                if per != 1 {
                    return Err(NV_ERR_INVALID_STATE);
                }
                let big = page == PAGE_64K;
                let pt = self.pt(g, uuid, v, big, b)?;
                Batch::write(&mut b.ptes, pt, gmmu::pte_index(v, big), pte);
            }
        }
        Ok(())
    }

    /// Clear the PTEs for `[va, va + len)` mapped with `page`.
    fn unmap(&mut self, va: u64, len: u64, page: u64, b: &mut Batch) {
        let mut v = va;
        while v < va + len {
            let base = v & !(PAGE_2M - 1);
            if page == PAGE_2M {
                if self.huge.remove(&v) {
                    if let Some(&pd0) = self.dirs.get(&(0, Self::prefix(0, v))) {
                        Batch::clear(&mut b.ptes, pd0, 2 * gmmu::pde_index(0, v), 2);
                    }
                }
            } else {
                let big = page == PAGE_64K;
                if let Some(&pt) = self.pts.get(&(big, base)) {
                    Batch::clear(&mut b.ptes, pt, gmmu::pte_index(v, big), 1);
                }
            }
            v += page;
        }
    }
}

// ---------------------------------------------------------------------------
// Per-file state.

struct GpuVaSpace {
    va: u64,
    tree: PageTree,
}

/// One GPU mapping inside an external range (uvm_ext_gpu_map_t).
#[derive(Clone, Copy, Debug)]
struct ExtMap {
    gpu: [u8; 16],
    base: u64,
    len: u64,
    page: u64,
    mem: u64,
}

#[derive(Clone, Debug)]
enum RangeKind {
    External { maps: Vec<ExtMap> },
    /// A channel resource (uvm_va_range_channel_t), shared within a TSG.
    Channel { gpu: [u8; 16], descriptor: u64, runlist: u32, tsg: Option<u32>, refs: u32, page: u64, mapped: bool },
}

#[derive(Clone, Debug)]
struct Range {
    len: u64,
    kind: RangeKind,
}

struct UserChannel {
    gpu: [u8; 16],
    h_client: u32,
    h_channel: u32,
    handle: u64,
    ranges: Vec<u64>,
    bound: bool,
}

#[derive(Default)]
struct FileState {
    initialized: bool,
    gpus: Vec<[u8; 16]>,
    vaspaces: BTreeMap<[u8; 16], GpuVaSpace>,
    channels: Vec<UserChannel>,
    ranges: BTreeMap<u64, Range>,
    /// Duped RM memory handles → number of ExtMaps using them.
    mems: BTreeMap<([u8; 16], u64), u32>,
}

impl FileState {
    fn overlaps(&self, base: u64, len: u64) -> bool {
        self.ranges.range(..base + len).next_back().is_some_and(|(&b, r)| b + r.len > base)
    }

    /// First free VA of `size`, aligned, inside [lo, hi] (`find_va_in_range`).
    fn find_va(&self, lo: u64, hi: u64, size: u64, align: u64) -> Option<u64> {
        let mut at = lo;
        loop {
            at = at.checked_add(align - 1)? & !(align - 1);
            let end = at.checked_add(size - 1)?;
            if end > hi {
                return None;
            }
            match self.ranges.range(..=end).next_back() {
                Some((&b, r)) if b + r.len > at => at = b + r.len,
                _ => return Some(at),
            }
        }
    }

    fn mem_put<G: GpuOps>(&mut self, g: &mut G, gpu: [u8; 16], mem: u64) {
        if let Some(n) = self.mems.get_mut(&(gpu, mem)) {
            *n -= 1;
            if *n == 0 {
                self.mems.remove(&(gpu, mem));
                g.free_memory(&gpu, mem);
            }
        }
    }
}

/// Commit a batch; on error the tree is still consistent because PDEs to
/// new (cleared) tables are kept even when the PTE writes are dropped.
fn commit<G: GpuOps>(g: &mut G, gpu: &[u8; 16], root: u64, b: Batch, membar: Membar) -> Result<(), u32> {
    let ops = b.into_ops();
    if ops.is_empty() {
        return Ok(());
    }
    g.commit(gpu, &ops, Some((root, membar)))
}

fn commit_tables_only<G: GpuOps>(g: &mut G, gpu: &[u8; 16], root: u64, mut b: Batch) {
    b.ptes.clear();
    let _ = commit(g, gpu, root, b, Membar::None);
}

/// Largest of 2M/64K/4K not above the lowest set bit of `alignments`
/// (`uvm_mmu_biggest_page_size_up_to`).
fn page_size_for(alignments: u64) -> u64 {
    let smallest = alignments & alignments.wrapping_neg();
    [PAGE_2M, PAGE_64K, PAGE_4K].into_iter().find(|&p| p <= smallest).unwrap_or(0)
}

/// Write PTEs from RM into a GPU VA space and invalidate (upgrade: no membar).
fn map_ptes<G: GpuOps>(g: &mut G, gpu: [u8; 16], vas: &mut GpuVaSpace, va: u64, page: u64, ptes: &Ptes) -> Result<(), u32> {
    let mut b = Batch::default();
    if let Err(e) = vas.tree.map(g, &gpu, va, page, ptes, &mut b) {
        commit_tables_only(g, &gpu, vas.tree.root, b);
        return Err(e);
    }
    commit(g, &gpu, vas.tree.root, b, Membar::None)
}

/// Clear PTEs and invalidate (downgrade: membar sys, as nvidia-uvm does by
/// default, `uvm_downgrade_force_membar_sys`).
fn unmap_ptes<G: GpuOps>(g: &mut G, gpu: [u8; 16], vas: &mut GpuVaSpace, va: u64, len: u64, page: u64) {
    let mut b = Batch::default();
    vas.tree.unmap(va, len, page, &mut b);
    let _ = commit(g, &gpu, vas.tree.root, b, Membar::Sys);
}

/// `uvm_unmap_external_in_range` for one GPU: clear `[start, end)` and split
/// mappings that only partly overlap.
fn unmap_external<G: GpuOps>(g: &mut G, st: &mut FileState, range_base: u64, gpu: [u8; 16], start: u64, end: u64) -> Result<(), u32> {
    let Some(Range { kind: RangeKind::External { maps }, .. }) = st.ranges.get(&range_base) else {
        return Err(NV_ERR_INVALID_ADDRESS);
    };
    let mut keep = Vec::new();
    let mut gone = Vec::new();
    let mut freed = Vec::new();
    for m in maps.iter().copied() {
        if m.gpu != gpu || m.base + m.len <= start || m.base >= end {
            keep.push(m);
            continue;
        }
        let (lo, hi) = (start.max(m.base), end.min(m.base + m.len));
        if lo % m.page != 0 || hi % m.page != 0 {
            return Err(NV_ERR_INVALID_ADDRESS); // uvm_ext_gpu_map_split
        }
        gone.push((lo, hi - lo, m.page));
        let mut pieces = 0;
        if m.base < lo {
            keep.push(ExtMap { len: lo - m.base, ..m });
            pieces += 1;
        }
        if hi < m.base + m.len {
            keep.push(ExtMap { base: hi, len: m.base + m.len - hi, ..m });
            pieces += 1;
        }
        match pieces {
            0 => freed.push(m.mem),
            2 => *st.mems.entry((gpu, m.mem)).or_insert(0) += 1,
            _ => {}
        }
    }
    if let Some(vas) = st.vaspaces.get_mut(&gpu) {
        let mut b = Batch::default();
        for &(va, len, page) in &gone {
            vas.tree.unmap(va, len, page, &mut b);
        }
        let _ = commit(g, &gpu, vas.tree.root, b, Membar::Sys);
    }
    if let Some(Range { kind: RangeKind::External { maps }, .. }) = st.ranges.get_mut(&range_base) {
        *maps = keep;
    }
    for mem in freed {
        st.mem_put(g, gpu, mem);
    }
    Ok(())
}

/// Unmap and forget everything this file has on one GPU's VA space, then
/// give the VA space back to RM (`destroy_gpu_va_space`).
fn teardown_vaspace<G: GpuOps>(g: &mut G, st: &mut FileState, gpu: [u8; 16]) {
    // Channels: stop, drop their ranges, release.
    let (mine, rest): (Vec<_>, Vec<_>) = core::mem::take(&mut st.channels).into_iter().partition(|c| c.gpu == gpu);
    st.channels = rest;
    for c in mine {
        if c.bound {
            g.stop_channel(c.handle);
        }
        for b in c.ranges {
            st.ranges.remove(&b);
        }
        g.release_channel(c.handle);
    }
    // External mappings on this GPU.
    let mut mems = Vec::new();
    for r in st.ranges.values_mut() {
        if let RangeKind::External { maps } = &mut r.kind {
            maps.retain(|m| {
                if m.gpu == gpu {
                    mems.push(m.mem);
                }
                m.gpu != gpu
            });
        }
    }
    for m in mems {
        st.mem_put(g, gpu, m);
    }
    if let Some(vas) = st.vaspaces.remove(&gpu) {
        g.unset_page_directory(vas.va);
        for t in vas.tree.tables {
            g.free_table(&gpu, t);
        }
        g.destroy_vaspace(vas.va);
    }
}

fn unregister_channel<G: GpuOps>(g: &mut G, st: &mut FileState, i: usize) {
    let c = st.channels.remove(i);
    if c.bound {
        g.stop_channel(c.handle);
    }
    drop_channel_ranges(g, st, c.gpu, &c.ranges);
    g.release_channel(c.handle);
}

fn drop_channel_ranges<G: GpuOps>(g: &mut G, st: &mut FileState, gpu: [u8; 16], ranges: &[u64]) {
    for &b in ranges {
        let Some(r) = st.ranges.get_mut(&b) else { continue };
        let RangeKind::Channel { refs, page, mapped, .. } = &mut r.kind else { continue };
        *refs -= 1;
        if *refs > 0 {
            continue;
        }
        let (len, page, mapped) = (r.len, *page, *mapped);
        st.ranges.remove(&b);
        if mapped {
            if let Some(vas) = st.vaspaces.get_mut(&gpu) {
                unmap_ptes(g, gpu, vas, b, len, page);
            }
        }
    }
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

    fn register_gpu_vaspace(&mut self, file: u64, gpu: [u8; 16], obj: RmObject) -> u32 {
        let g = &mut self.ops;
        let st = self.files.get_mut(&file).unwrap();
        if !st.gpus.contains(&gpu) || st.vaspaces.contains_key(&gpu) {
            return NV_ERR_INVALID_DEVICE;
        }
        let info = match g.dup_vaspace(&gpu, obj) {
            Ok(i) => i,
            Err(e) => return e,
        };
        if info.big_page_size != BIG_PAGE_SIZE {
            g.destroy_vaspace(info.handle);
            return NV_ERR_INVALID_FLAGS_BIG_PAGE;
        }
        // uvm_page_tree_init: our own root, cleared on the GPU before RM sees it.
        let root = match g.alloc_table(&gpu, gmmu::TABLE_BYTES) {
            Ok(r) => r,
            Err(e) => {
                g.destroy_vaspace(info.handle);
                return e;
            }
        };
        let clear = [PtOp::Fill { table: root, index: 0, count: (gmmu::TABLE_BYTES / 8) as usize, value: 0 }];
        let r = g.commit(&gpu, &clear, None).and_then(|_| g.set_page_directory(info.handle, root, gmmu::ROOT_ENTRIES));
        if let Err(e) = r {
            g.free_table(&gpu, root);
            g.destroy_vaspace(info.handle);
            // RM answers NOT_SUPPORTED when the VA space already has a UVM root.
            return if e == NV_ERR_NOT_SUPPORTED { NV_ERR_INVALID_DEVICE } else { e };
        }
        let tree = PageTree { root, dirs: BTreeMap::new(), pts: BTreeMap::new(), huge: BTreeSet::new(), tables: alloc::vec![root] };
        st.vaspaces.insert(gpu, GpuVaSpace { va: info.handle, tree });
        NV_OK
    }

    fn register_channel(&mut self, file: u64, gpu: [u8; 16], h_client: u32, h_channel: u32, base: u64, len: u64) -> u32 {
        let g = &mut self.ops;
        let st = self.files.get_mut(&file).unwrap();
        let Some(va) = st.vaspaces.get(&gpu).map(|v| v.va) else { return NV_ERR_INVALID_DEVICE };
        if st.channels.iter().any(|c| c.h_client == h_client && c.h_channel == h_channel) {
            return NV_ERR_INVALID_CHANNEL;
        }
        let inst = match g.retain_channel(va, h_client, h_channel) {
            Ok(i) => i,
            Err(e) => return e,
        };
        let fail = |g: &mut G, st: &mut FileState, ranges: &[u64], e: u32| {
            drop_channel_ranges(g, st, gpu, ranges);
            g.release_channel(inst.handle);
            e
        };
        // get_rm_channel_resources: alignment at least the page size, sizes
        // rounded to pages, biggest alignment first.
        let mut res = inst.resources.clone();
        for r in &mut res {
            r.page_size = r.page_size.max(PAGE_4K);
            r.alignment = r.alignment.max(r.page_size);
            r.size = r.size.div_ceil(r.page_size) * r.page_size;
        }
        res.sort_by(|a, b| b.alignment.cmp(&a.alignment));
        if !res.is_empty() {
            if range_invalid(base, len) {
                return fail(g, st, &[], NV_ERR_INVALID_ADDRESS);
            }
            if base + len - 1 >= MAX_CHANNEL_VA {
                return fail(g, st, &[], NV_ERR_OUT_OF_RANGE);
            }
        }
        let mut ranges = Vec::new();
        let mut binds = Vec::new();
        for r in &res {
            // Reuse a TSG sibling's mapping of the same buffer (find_va_range).
            let shared = st.ranges.iter_mut().find_map(|(&b, x)| match &mut x.kind {
                RangeKind::Channel { gpu: g2, descriptor, runlist, tsg: Some(t), refs, .. }
                    if *g2 == gpu && *descriptor == r.descriptor && *runlist == inst.runlist && Some(*t) == inst.tsg =>
                {
                    *refs += 1;
                    Some(b)
                }
                _ => None,
            });
            let at = match shared {
                Some(b) => b,
                None => {
                    let Some(at) = st.find_va(base, base + len - 1, r.size, r.alignment) else {
                        return fail(g, st, &ranges, NV_ERR_INVALID_ADDRESS);
                    };
                    st.ranges.insert(at, Range {
                        len: r.size,
                        kind: RangeKind::Channel {
                            gpu,
                            descriptor: r.descriptor,
                            runlist: inst.runlist,
                            tsg: inst.tsg,
                            refs: 1,
                            page: r.page_size,
                            mapped: false,
                        },
                    });
                    at
                }
            };
            ranges.push(at);
            binds.push((r.id, at));
        }
        // uvm_user_channel_map_resources: RM's PTEs, default attributes.
        for (r, &at) in res.iter().zip(&ranges) {
            let Some(Range { kind: RangeKind::Channel { mapped: false, .. }, .. }) = st.ranges.get(&at) else { continue };
            let ptes = match g.channel_ptes(va, r.descriptor, 0, r.size, r.page_size) {
                Ok(p) => p,
                Err(e) => return fail(g, st, &ranges, e),
            };
            let vas = st.vaspaces.get_mut(&gpu).unwrap();
            if let Err(e) = map_ptes(g, gpu, vas, at, r.page_size, &ptes) {
                return fail(g, st, &ranges, e);
            }
            if let Some(Range { kind: RangeKind::Channel { mapped, .. }, .. }) = st.ranges.get_mut(&at) {
                *mapped = true;
            }
        }
        if let Err(e) = g.bind_channel(inst.handle, &binds) {
            return fail(g, st, &ranges, e);
        }
        st.channels.push(UserChannel { gpu, h_client, h_channel, handle: inst.handle, ranges, bound: true });
        NV_OK
    }

    fn map_external(&mut self, file: u64, p: &[u8]) -> u32 {
        let (base, len, offset) = (rd64(p, 0), rd64(p, 8), rd64(p, 16));
        let count_off = 24 + GPU_ATTR_SIZE * UVM_MAX_GPUS;
        let count = rd64(p, count_off) as usize;
        let (hc, hm) = (rd32(p, count_off + 12), rd32(p, count_off + 16));
        if range_invalid(base, len) {
            return NV_ERR_INVALID_ADDRESS;
        }
        if count == 0 || count > UVM_MAX_GPUS {
            return NV_ERR_INVALID_ARGUMENT;
        }
        let g = &mut self.ops;
        let st = self.files.get_mut(&file).unwrap();
        let range_base = match st.ranges.range(..=base).next_back() {
            Some((&b, Range { len: rl, kind: RangeKind::External { .. } })) if b + rl >= base + len => b,
            _ => return NV_ERR_INVALID_ADDRESS,
        };
        let mut done: Vec<[u8; 16]> = Vec::new();
        for i in 0..count {
            let a = 24 + i * GPU_ATTR_SIZE;
            let gpu = uuid(p, a);
            let attrs = MapAttrs::from_block(p, a);
            let r = if !attrs.valid() {
                Err(NV_ERR_INVALID_ARGUMENT)
            } else if !st.vaspaces.contains_key(&gpu) {
                Err(NV_ERR_INVALID_DEVICE)
            } else {
                Self::map_on_gpu(g, st, range_base, gpu, base, len, offset, hc, hm, attrs)
            };
            if let Err(e) = r {
                // Tear down only the mappings made by this call.
                for d in done {
                    let _ = unmap_external(g, st, range_base, d, base, base + len);
                }
                return e;
            }
            done.push(gpu);
        }
        NV_OK
    }

    #[allow(clippy::too_many_arguments)]
    fn map_on_gpu(
        g: &mut G,
        st: &mut FileState,
        range_base: u64,
        gpu: [u8; 16],
        base: u64,
        len: u64,
        offset: u64,
        hc: u32,
        hm: u32,
        attrs: MapAttrs,
    ) -> Result<(), u32> {
        unmap_external(g, st, range_base, gpu, base, base + len)?;
        let (mem, info) = g.dup_memory(&gpu, hc, hm)?;
        let res = (|| {
            if offset.checked_add(len).is_none_or(|e| e > info.size) {
                return Err(NV_ERR_INVALID_OFFSET);
            }
            let mut page = page_size_for(info.page_size | base | len | offset);
            let vas = st.vaspaces.get_mut(&gpu).ok_or(NV_ERR_INVALID_DEVICE)?;
            if page == PAGE_2M && !vas.tree.huge_ok(base, len) {
                page = PAGE_64K;
            }
            if page == 0 {
                return Err(NV_ERR_INVALID_ADDRESS);
            }
            let ptes = g.external_ptes(vas.va, mem, offset, len, page, attrs)?;
            if ptes.words.len() as u64 != len / page * (ptes.pte_size as u64 / 8) {
                return Err(NV_ERR_INVALID_STATE);
            }
            map_ptes(g, gpu, vas, base, page, &ptes)?;
            Ok(page)
        })();
        match res {
            Ok(page) => {
                *st.mems.entry((gpu, mem)).or_insert(0) += 1;
                if let Some(Range { kind: RangeKind::External { maps }, .. }) = st.ranges.get_mut(&range_base) {
                    maps.push(ExtMap { gpu, base, len, page, mem });
                }
                Ok(())
            }
            Err(e) => {
                g.free_memory(&gpu, mem);
                Err(e)
            }
        }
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
                p[0..4].copy_from_slice(&0u32.to_le_bytes()); // no HMM / ATS
                NV_OK
            }
            UVM_REGISTER_GPU => {
                let id = uuid(p, 0);
                let obj = RmObject { rm_ctrl_fd: rd32(p, 24) as i32, h_client: rd32(p, 28), h_object: rd32(p, 32) };
                if self.files[&file].gpus.contains(&id) {
                    return NV_ERR_INVALID_DEVICE;
                }
                let caps = match self.ops.retain_gpu(&id, obj) {
                    Ok(c) => c,
                    Err(e) => return e,
                };
                p[16..20].copy_from_slice(&(caps.numa_enabled as u32).to_le_bytes());
                p[20..24].copy_from_slice(&(if caps.numa_enabled { caps.numa_node } else { -1 }).to_le_bytes());
                self.files.get_mut(&file).unwrap().gpus.push(id);
                NV_OK
            }
            UVM_UNREGISTER_GPU => {
                let id = uuid(p, 0);
                let st = self.files.get_mut(&file).unwrap();
                if !st.gpus.contains(&id) {
                    return NV_ERR_INVALID_DEVICE;
                }
                teardown_vaspace(&mut self.ops, st, id);
                st.gpus.retain(|g| *g != id);
                self.ops.release_gpu(&id);
                NV_OK
            }
            UVM_REGISTER_GPU_VASPACE => {
                let id = uuid(p, 0);
                let obj = RmObject { rm_ctrl_fd: rd32(p, 16) as i32, h_client: rd32(p, 20), h_object: rd32(p, 24) };
                self.register_gpu_vaspace(file, id, obj)
            }
            UVM_UNREGISTER_GPU_VASPACE => {
                let id = uuid(p, 0);
                let st = self.files.get_mut(&file).unwrap();
                if !st.vaspaces.contains_key(&id) {
                    return NV_ERR_INVALID_DEVICE;
                }
                teardown_vaspace(&mut self.ops, st, id);
                NV_OK
            }
            UVM_REGISTER_CHANNEL => {
                let id = uuid(p, 0);
                let (hc, hch, base, len) = (rd32(p, 20), rd32(p, 24), rd64(p, 32), rd64(p, 40));
                self.register_channel(file, id, hc, hch, base, len)
            }
            UVM_UNREGISTER_CHANNEL => {
                let (hc, hch) = (rd32(p, 0), rd32(p, 4));
                let st = self.files.get_mut(&file).unwrap();
                match st.channels.iter().position(|c| c.h_client == hc && c.h_channel == hch) {
                    Some(i) => {
                        unregister_channel(&mut self.ops, st, i);
                        NV_OK
                    }
                    None => NV_ERR_INVALID_CHANNEL,
                }
            }
            UVM_VALIDATE_VA_RANGE => {
                let (base, len) = (rd64(p, 0), rd64(p, 8));
                if range_invalid(base, len) { NV_ERR_INVALID_ADDRESS } else { NV_OK }
            }
            UVM_CREATE_EXTERNAL_RANGE => {
                let (base, len) = (rd64(p, 0), rd64(p, 8));
                if range_invalid(base, len) {
                    return NV_ERR_INVALID_ADDRESS;
                }
                let st = self.files.get_mut(&file).unwrap();
                if st.overlaps(base, len) {
                    return NV_ERR_UVM_ADDRESS_IN_USE;
                }
                st.ranges.insert(base, Range { len, kind: RangeKind::External { maps: Vec::new() } });
                NV_OK
            }
            UVM_MAP_EXTERNAL_ALLOCATION => self.map_external(file, p),
            UVM_UNMAP_EXTERNAL => {
                let (base, len, id) = (rd64(p, 0), rd64(p, 8), uuid(p, 16));
                if range_invalid(base, len) {
                    return NV_ERR_INVALID_ADDRESS;
                }
                let st = self.files.get_mut(&file).unwrap();
                let range_base = match st.ranges.range(..=base).next_back() {
                    Some((&b, Range { len: rl, kind: RangeKind::External { .. } })) if b + rl >= base + len => b,
                    _ => return NV_ERR_INVALID_ADDRESS,
                };
                if !st.vaspaces.contains_key(&id) {
                    return NV_ERR_INVALID_DEVICE;
                }
                match unmap_external(&mut self.ops, st, range_base, id, base, base + len) {
                    Ok(()) => NV_OK,
                    Err(e) => e,
                }
            }
            UVM_FREE => {
                let base = rd64(p, 0);
                let st = self.files.get_mut(&file).unwrap();
                let (len, gpus) = match st.ranges.get(&base) {
                    Some(Range { len, kind: RangeKind::External { maps } }) => {
                        let mut g: Vec<[u8; 16]> = maps.iter().map(|m| m.gpu).collect();
                        g.dedup();
                        (*len, g)
                    }
                    _ => return NV_ERR_INVALID_ADDRESS,
                };
                for gpu in gpus {
                    let _ = unmap_external(&mut self.ops, st, base, gpu, base, base + len);
                }
                st.ranges.remove(&base);
                NV_OK
            }
            UVM_ALLOC_SEMAPHORE_POOL => NV_ERR_NOT_SUPPORTED,
            _ => NV_ERR_NOT_SUPPORTED,
        }
    }
}

/// UVM refuses VA spaces whose big page size is not 64 KiB (it asserts;
/// we report it as invalid flags).
const NV_ERR_INVALID_FLAGS_BIG_PAGE: u32 = 0x29;

impl<G: GpuOps> Uvm for UvmLite<G> {
    fn open(&mut self) -> Result<u64, i32> {
        let id = self.next;
        self.next += 1;
        self.files.insert(id, FileState::default());
        Ok(id)
    }

    fn close(&mut self, file: u64) {
        if let Some(mut st) = self.files.remove(&file) {
            let gpus = st.gpus.clone();
            for id in &gpus {
                teardown_vaspace(&mut self.ops, &mut st, *id);
            }
            for id in &gpus {
                self.ops.release_gpu(id);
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

// ---------------------------------------------------------------------------
// Pushbuffer encoding for UVM's copy-engine channel (Turing..Ada).

pub mod push {
    use super::{Membar, PtOp};
    use alloc::vec::Vec;

    pub const TURING_CHANNEL_GPFIFO_A: u32 = 0xc46f;
    pub const AMPERE_CHANNEL_GPFIFO_A: u32 = 0xc56f;
    pub const TURING_DMA_COPY_A: u32 = 0xc5b5;
    pub const AMPERE_DMA_COPY_A: u32 = 0xc6b5;
    pub const AMPERE_DMA_COPY_B: u32 = 0xc7b5;
    pub const GP100_UVM_SW: u32 = 0xc076;

    /// Host methods ignore the subchannel; CE has a fixed one; UVM's SW
    /// object sits on 5 (uvm_push_macros.h).
    pub const SUBCH_HOST: u32 = 0;
    pub const SUBCH_CE: u32 = 4;
    pub const SUBCH_SW: u32 = 5;

    // Host (clc46f.h / clc56f.h).
    pub const SET_OBJECT: u32 = 0x0000;
    pub const NOP: u32 = 0x0008;
    pub const MEM_OP_A: u32 = 0x0028;
    pub const WFI: u32 = 0x0078;
    // CE (clc5b5.h .. clc7b5.h).
    pub const CE_SET_SEMAPHORE_A: u32 = 0x0240;
    pub const CE_SET_DST_PHYS_MODE: u32 = 0x0264;
    pub const CE_LAUNCH_DMA: u32 = 0x0300;
    pub const CE_OFFSET_IN_UPPER: u32 = 0x0400;
    pub const CE_OFFSET_OUT_UPPER: u32 = 0x0408;
    pub const CE_LINE_LENGTH_IN: u32 = 0x0418;
    pub const CE_SET_REMAP_CONST_A: u32 = 0x0700;

    // LAUNCH_DMA fields.
    pub const DMA_NON_PIPELINED: u32 = 2 << 0;
    pub const DMA_FLUSH_ENABLE: u32 = 1 << 2;
    pub const DMA_SEMAPHORE_ONE_WORD: u32 = 1 << 3;
    pub const DMA_SRC_PITCH: u32 = 1 << 7;
    pub const DMA_DST_PITCH: u32 = 1 << 8;
    pub const DMA_REMAP_ENABLE: u32 = 1 << 10;
    pub const DMA_DST_PHYSICAL: u32 = 1 << 13;
    pub const DMA_FLUSH_TYPE_GL: u32 = 1 << 25;
    pub const DMA_DISABLE_PLC: u32 = 1 << 26;

    /// Largest method count in one header (`DMA_INCR_COUNT` 28:16).
    pub const METHOD_COUNT_MAX: usize = 0x1fff;
    /// Inline data per CE copy; the PTE batch limit is in this range too.
    pub const INLINE_MAX_BYTES: usize = 4096;

    /// `UVM_METHOD_INC`
    pub const fn inc(subch: u32, method: u32, count: u32) -> u32 {
        (1 << 29) | (count << 16) | (subch << 13) | (method >> 2)
    }

    /// `UVM_METHOD_NONINC`
    pub const fn noninc(subch: u32, method: u32, count: u32) -> u32 {
        (3 << 29) | (count << 16) | (subch << 13) | (method >> 2)
    }

    /// GP_ENTRY0/1: pushbuffer VA (4-byte aligned) and length in dwords.
    pub fn gpfifo_entry(va: u64, len_bytes: u32, sync_wait: bool) -> u64 {
        let lo = (va as u32) & !3;
        let hi = ((va >> 32) as u32 & 0xff) | ((len_bytes >> 2) << 10) | ((sync_wait as u32) << 31);
        lo as u64 | (hi as u64) << 32
    }

    /// One push being built.
    pub struct Push {
        pub words: Vec<u32>,
        pub host_class: u32,
        pub ce_class: u32,
    }

    impl Push {
        pub fn new(host_class: u32, ce_class: u32) -> Self {
            Push { words: Vec::new(), host_class, ce_class }
        }

        pub fn bytes(&self) -> usize {
            self.words.len() * 4
        }

        pub fn methods(&mut self, subch: u32, method: u32, data: &[u32]) {
            self.words.push(inc(subch, method, data.len() as u32));
            self.words.extend_from_slice(data);
        }

        /// Channel init (`uvm_hal_turing_ce_init` + `uvm_hal_turing_host_init`):
        /// CE class on subchannel 0, UVM's SW class on subchannel 5.
        pub fn init_channel(&mut self) {
            self.methods(SUBCH_HOST, SET_OBJECT, &[self.ce_class]);
            self.methods(SUBCH_SW, SET_OBJECT, &[GP100_UVM_SW]);
        }

        pub fn wfi(&mut self) {
            self.methods(SUBCH_HOST, WFI, &[0]);
        }

        /// Host MEM_OP membar (`membar_gpu` / `membar_sys`).
        pub fn membar(&mut self, m: Membar) {
            let ty = match m {
                Membar::None => return,
                Membar::Sys => 0,
                Membar::Gpu => 1,
            };
            self.methods(SUBCH_HOST, MEM_OP_A, &[0, 0, ty, 5 << 27]);
        }

        /// `uvm_hal_wfi_membar`
        pub fn wfi_membar(&mut self, m: Membar) {
            self.wfi();
            self.membar(m);
        }

        /// `tlb_invalidate_all` (Turing / Ampere host): invalidate every
        /// level up to PDE3 minus `depth`, for one PDB, GPC included.
        pub fn tlb_invalidate_all(&mut self, pdb: u64, vidmem: bool, depth: u32, membar: Membar) {
            let pdb = pdb >> 12;
            let (lo, hi) = ((pdb & 0xf_ffff) as u32, (pdb >> 20) as u32);
            let mut a = if membar == Membar::Sys { 1 << 11 } else { 0 };
            if self.host_class >= AMPERE_CHANNEL_GPFIFO_A {
                a |= 2 << 6; // INVAL_SCOPE NON_LINK_TLBS
            }
            let level = 5 - depth; // UP_TO_PDE3 - depth
            let mut c = (lo << 12) | (level << 7) | if vidmem { 0 } else { 2 << 10 };
            if membar != Membar::None {
                c |= 1 << 5; // ACK_TYPE GLOBALLY
            }
            let d = (9 << 27) | (hi & 0x7ff_ffff);
            self.methods(SUBCH_HOST, MEM_OP_A, &[a, 0, c, d]);
            if membar == Membar::Gpu {
                self.membar(Membar::Gpu);
            }
        }

        fn plc(&self) -> u32 {
            if self.ce_class >= AMPERE_DMA_COPY_B { DMA_DISABLE_PLC } else { 0 }
        }

        /// `memset_8` to vidmem physical `dst`, `bytes` a multiple of 8.
        pub fn ce_memset8(&mut self, dst: u64, value: u64, bytes: u64) {
            let comps = 4 | (5 << 4) | (3 << 16) | (1 << 24); // X=CONST_A Y=CONST_B, 4-byte, two
            self.methods(SUBCH_CE, CE_SET_REMAP_CONST_A, &[value as u32, (value >> 32) as u32, comps]);
            self.methods(SUBCH_CE, CE_SET_DST_PHYS_MODE, &[0]); // LOCAL_FB
            self.methods(SUBCH_CE, CE_OFFSET_OUT_UPPER, &[(dst >> 32) as u32 & 0x1ffff, dst as u32]);
            self.methods(SUBCH_CE, CE_LINE_LENGTH_IN, &[(bytes / 8) as u32]);
            let launch = DMA_SRC_PITCH | DMA_DST_PITCH | DMA_REMAP_ENABLE | DMA_DST_PHYSICAL | DMA_NON_PIPELINED | self.plc();
            self.methods(SUBCH_CE, CE_LAUNCH_DMA, &[launch]);
        }

        /// Embed `data` in the push behind a NOP (`uvm_push_inline_data_*`);
        /// returns its byte offset from the start of the push.
        pub fn inline_data(&mut self, data: &[u32]) -> usize {
            assert!(data.len() <= METHOD_COUNT_MAX);
            self.words.push(noninc(SUBCH_HOST, NOP, data.len() as u32));
            let at = self.bytes();
            self.words.extend_from_slice(data);
            at
        }

        /// `memcopy` from virtual `src` to vidmem physical `dst`.
        pub fn ce_copy_to_phys(&mut self, dst: u64, src_va: u64, bytes: u32) {
            self.methods(SUBCH_CE, CE_SET_DST_PHYS_MODE, &[0]);
            self.methods(
                SUBCH_CE,
                CE_OFFSET_IN_UPPER,
                &[(src_va >> 32) as u32 & 0x1ffff, src_va as u32, (dst >> 32) as u32 & 0x1ffff, dst as u32],
            );
            self.methods(SUBCH_CE, CE_LINE_LENGTH_IN, &[bytes]);
            let launch = DMA_SRC_PITCH | DMA_DST_PITCH | DMA_DST_PHYSICAL | DMA_NON_PIPELINED | self.plc();
            self.methods(SUBCH_CE, CE_LAUNCH_DMA, &[launch]);
        }

        /// CE one-word semaphore release with a sys flush (end of every push).
        pub fn ce_semaphore_release(&mut self, va: u64, payload: u32) {
            self.methods(SUBCH_CE, CE_SET_SEMAPHORE_A, &[(va >> 32) as u32 & 0x1ffff, va as u32, payload]);
            self.methods(SUBCH_CE, CE_LAUNCH_DMA, &[DMA_FLUSH_ENABLE | DMA_SEMAPHORE_ONE_WORD | self.plc()]);
        }

        /// Encode page-table ops. `push_va` is the GPU VA the push will be
        /// fetched from (inline data is copied from there).
        pub fn page_table_ops(&mut self, push_va: u64, ops: &[PtOp]) {
            for op in ops {
                match op {
                    PtOp::Fill { table, index, count, value } => {
                        self.ce_memset8(table + *index as u64 * 8, *value, *count as u64 * 8)
                    }
                    PtOp::Write { table, index, words } => {
                        for (k, chunk) in words.chunks(INLINE_MAX_BYTES / 8).enumerate() {
                            let data: Vec<u32> = chunk.iter().flat_map(|w| [*w as u32, (*w >> 32) as u32]).collect();
                            let at = self.inline_data(&data);
                            let dst = table + (*index + k * (INLINE_MAX_BYTES / 8)) as u64 * 8;
                            self.ce_copy_to_phys(dst, push_va + at as u64, chunk.len() as u32 * 8);
                        }
                    }
                    PtOp::Barrier(m) => self.wfi_membar(*m),
                }
            }
        }
    }

    /// Upper bound on the push bytes `op` encodes to.
    pub fn op_bytes(op: &PtOp) -> usize {
        match op {
            PtOp::Fill { .. } => 64,
            PtOp::Write { words, .. } => words.len() * 8 + words.len().div_ceil(INLINE_MAX_BYTES / 8) * 64,
            PtOp::Barrier(_) => 32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvdev::tests::FakeMem;
    use std::collections::HashMap;

    const GPU: [u8; 16] = *b"GPU-4090-uuid-00";
    const VA: u64 = 0x5a;

    #[derive(Default)]
    struct FakeGpu {
        /// phys → u64 words (4 KiB tables)
        mem: HashMap<u64, Vec<u64>>,
        next: u64,
        retained: i32,
        root: Option<(u64, u32)>,
        unset: u32,
        destroyed: u32,
        freed_tables: u32,
        dup_mems: i32,
        invalidations: Vec<(u64, Membar)>,
        commits_without_invalidate: u32,
        /// Retained channels: (handle, bound, stopped), one entry per retain.
        channels: Vec<(u64, bool, bool)>,
        binds: Vec<(u32, u64)>,
        dups_made: u64,
    }

    impl FakeGpu {
        fn apply(&mut self, op: &PtOp) {
            match op {
                PtOp::Fill { table, index, count, value } => {
                    let t = self.mem.get_mut(table).expect("fill of unallocated table");
                    t[*index..*index + *count].iter_mut().for_each(|w| *w = *value);
                }
                PtOp::Write { table, index, words } => {
                    let t = self.mem.get_mut(table).expect("write to unallocated table");
                    t[*index..*index + words.len()].copy_from_slice(words);
                }
                PtOp::Barrier(_) => {}
            }
        }
    }

    /// RM-style memory: handle 0xbeef = 4 MiB vidmem in two 2 MiB chunks,
    /// 2 MiB pages; 0xf00d = 128 KiB sysmem, 4 KiB pages.
    fn phys_of(h: u64, off: u64) -> (u64, Aperture) {
        match h >> 16 {
            0xbeef => (if off < PAGE_2M { 0x1_0000_0000 + off } else { 0x2_0000_0000 + off - PAGE_2M }, Aperture::Video),
            _ => (0x8000_0000 + off, Aperture::SysCoherent),
        }
    }

    impl GpuOps for FakeGpu {
        fn retain_gpu(&mut self, u: &[u8; 16], c: RmObject) -> Result<GpuCaps, u32> {
            if *u != GPU {
                return Err(NV_ERR_GPU_UUID_NOT_FOUND);
            }
            assert_eq!(c.h_client, 0xc1);
            self.retained += 1;
            Ok(GpuCaps::default())
        }
        fn release_gpu(&mut self, _: &[u8; 16]) {
            self.retained -= 1;
        }
        fn dup_vaspace(&mut self, _: &[u8; 16], v: RmObject) -> Result<VaInfo, u32> {
            assert_eq!(v.h_object, 0x7a);
            Ok(VaInfo { handle: VA, big_page_size: BIG_PAGE_SIZE })
        }
        fn destroy_vaspace(&mut self, va: u64) {
            assert_eq!(va, VA);
            self.destroyed += 1;
        }
        fn set_page_directory(&mut self, va: u64, root: u64, n: u32) -> Result<(), u32> {
            assert_eq!(va, VA);
            assert!(self.mem[&root].iter().all(|w| *w == 0), "root not cleared before RM sees it");
            self.root = Some((root, n));
            Ok(())
        }
        fn unset_page_directory(&mut self, _: u64) {
            self.unset += 1;
        }
        fn alloc_table(&mut self, _: &[u8; 16], size: u64) -> Result<u64, u32> {
            if self.next == 0 {
                self.next = 0x20_0000;
            }
            let at = self.next;
            self.next += size.max(4096);
            self.mem.insert(at, vec![0xdead_dead_dead_dead; (size / 8) as usize]); // garbage until cleared
            Ok(at)
        }
        fn free_table(&mut self, _: &[u8; 16], t: u64) {
            self.mem.remove(&t).unwrap();
            self.freed_tables += 1;
        }
        fn commit(&mut self, _: &[u8; 16], ops: &[PtOp], inv: Option<(u64, Membar)>) -> Result<(), u32> {
            for op in ops {
                self.apply(op);
            }
            match inv {
                Some(i) => self.invalidations.push(i),
                None => self.commits_without_invalidate += 1,
            }
            Ok(())
        }
        fn dup_memory(&mut self, _: &[u8; 16], hc: u32, hm: u32) -> Result<(u64, MemInfo), u32> {
            assert_eq!(hc, 0xc1);
            let info = match hm {
                0xbeef => MemInfo { size: 4 << 20, page_size: PAGE_2M, sysmem: false },
                0xf00d => MemInfo { size: 128 << 10, page_size: PAGE_4K, sysmem: true },
                _ => return Err(NV_ERR_OBJECT_NOT_FOUND),
            };
            self.dup_mems += 1;
            self.dups_made += 1;
            Ok(((hm as u64) << 16 | self.dups_made, info))
        }
        fn free_memory(&mut self, _: &[u8; 16], _: u64) {
            self.dup_mems -= 1;
        }
        fn external_ptes(&mut self, va: u64, mem: u64, off: u64, size: u64, page: u64, a: MapAttrs) -> Result<Ptes, u32> {
            assert_eq!(va, VA);
            let mut words = Vec::new();
            let mut o = off;
            while o < off + size {
                let (pa, ap) = phys_of(mem, o);
                words.push(gmmu::pte(pa, ap, gmmu::KIND_GENERIC, a.mapping == 3, true));
                if page == PAGE_2M {
                    words.push(0);
                }
                o += page;
            }
            Ok(Ptes { words, pte_size: if page == PAGE_2M { 16 } else { 8 } })
        }
        fn retain_channel(&mut self, _: u64, _: u32, hch: u32) -> Result<ChannelInstance, u32> {
            let handle = 0x1000 + hch as u64;
            self.channels.push((handle, false, false));
            // Two buffers, the second shared within TSG 3.
            Ok(ChannelInstance {
                handle,
                runlist: 1,
                tsg: Some(3),
                resources: vec![
                    ChannelResource { descriptor: 0x10 + hch as u64, id: 1, alignment: 0, size: 0x3000, page_size: PAGE_4K, sysmem: false },
                    ChannelResource { descriptor: 0x99, id: 2, alignment: PAGE_2M, size: 0x10000, page_size: PAGE_64K, sysmem: false },
                ],
            })
        }
        fn channel_ptes(&mut self, _: u64, desc: u64, off: u64, size: u64, page: u64) -> Result<Ptes, u32> {
            let words = (0..size / page).map(|i| gmmu::pte(desc << 24 | (off + i * page), Aperture::Video, 0, false, true)).collect();
            Ok(Ptes { words, pte_size: 8 })
        }
        fn bind_channel(&mut self, c: u64, r: &[(u32, u64)]) -> Result<(), u32> {
            self.channels.iter_mut().rev().find(|e| e.0 == c).unwrap().1 = true;
            self.binds.extend_from_slice(r);
            Ok(())
        }
        fn stop_channel(&mut self, c: u64) {
            self.channels.iter_mut().rev().find(|e| e.0 == c).unwrap().2 = true;
        }
        fn release_channel(&mut self, c: u64) {
            let i = self.channels.iter().rposition(|e| e.0 == c).unwrap();
            let (_, bound, stopped) = self.channels.remove(i);
            assert!(!bound || stopped, "bound channel released before stop");
        }
    }

    /// Walk the tables like the GPU MMU would.
    fn translate(g: &FakeGpu, va: u64) -> Option<(u64, u64)> {
        let mut t = g.root?.0;
        for level in [3usize, 2, 1] {
            let e = g.mem[&t][gmmu::pde_index(level, va)];
            if (e >> 1) & 3 == 0 {
                return None;
            }
            t = ((e >> 8) & ((1 << 46) - 1)) << 12;
        }
        let i = gmmu::pde_index(0, va);
        let (lo, hi) = (g.mem[&t][2 * i], g.mem[&t][2 * i + 1]);
        let pte_addr = |p: u64| {
            if (p >> 1) & 3 == 0 { ((p >> 8) & ((1 << 25) - 1) | ((p >> 36) & 0x3ffff) << 25) << 12 } else { ((p >> 8) & ((1 << 46) - 1)) << 12 }
        };
        if lo & 1 == 1 {
            // 2 MiB PTE in the PD0 slot.
            return Some((pte_addr(lo) + (va & (PAGE_2M - 1)), lo));
        }
        // GMMU v2: the big PTE is looked up first; a zero big PTE (no
        // privilege bit) falls through to the 4 KiB table.
        let lookup = |pt: u64, big: bool| {
            // A 64 KiB table is the first 256 bytes of a 4 KiB allocation here.
            let pte = g.mem[&(pt & !0xfff)][((pt & 0xfff) / 8) as usize + gmmu::pte_index(va, big)];
            let page = if big { PAGE_64K } else { PAGE_4K };
            (pte & 1 == 1).then(|| (pte_addr(pte) + (va & (page - 1)), pte))
        };
        if (lo >> 1) & 3 != 0 {
            if let Some(r) = lookup(((lo >> 4) & ((1 << 50) - 1)) << 8, true) {
                return Some(r);
            }
        }
        if (hi >> 1) & 3 != 0 {
            return lookup(((hi >> 8) & ((1 << 46) - 1)) << 12, false);
        }
        None
    }

    fn call(u: &mut UvmLite<FakeGpu>, f: u64, cmd: u32, p: &mut Vec<u8>) -> u32 {
        let mut mem = FakeMem::default();
        mem.0.insert(0x1000, p.clone());
        u.ioctl(f, cmd, 0x1000, &mut mem).unwrap();
        *p = mem.0[&0x1000].clone();
        rd32(p, status_offset(cmd))
    }

    fn block(cmd: u32) -> Vec<u8> {
        vec![0u8; param_size(cmd).unwrap()]
    }

    fn setup() -> (UvmLite<FakeGpu>, u64) {
        let mut u = UvmLite::new(FakeGpu::default());
        let f = u.open().unwrap();
        assert_eq!(call(&mut u, f, UVM_INITIALIZE, &mut block(UVM_INITIALIZE)), NV_OK);
        let mut p = block(UVM_REGISTER_GPU);
        p[0..16].copy_from_slice(&GPU);
        p[28..32].copy_from_slice(&0xc1u32.to_le_bytes());
        assert_eq!(call(&mut u, f, UVM_REGISTER_GPU, &mut p), NV_OK);
        assert_eq!(rd32(&p, 20) as i32, -1);
        let mut p = block(UVM_REGISTER_GPU_VASPACE);
        p[0..16].copy_from_slice(&GPU);
        p[20..24].copy_from_slice(&0xc1u32.to_le_bytes());
        p[24..28].copy_from_slice(&0x7au32.to_le_bytes());
        assert_eq!(call(&mut u, f, UVM_REGISTER_GPU_VASPACE, &mut p), NV_OK);
        (u, f)
    }

    fn range(u: &mut UvmLite<FakeGpu>, f: u64, base: u64, len: u64) -> u32 {
        let mut p = block(UVM_CREATE_EXTERNAL_RANGE);
        p[0..8].copy_from_slice(&base.to_le_bytes());
        p[8..16].copy_from_slice(&len.to_le_bytes());
        call(u, f, UVM_CREATE_EXTERNAL_RANGE, &mut p)
    }

    fn map(u: &mut UvmLite<FakeGpu>, f: u64, base: u64, len: u64, off: u64, h: u32, mapping: u32) -> u32 {
        let mut p = block(UVM_MAP_EXTERNAL_ALLOCATION);
        p[0..8].copy_from_slice(&base.to_le_bytes());
        p[8..16].copy_from_slice(&len.to_le_bytes());
        p[16..24].copy_from_slice(&off.to_le_bytes());
        p[24..40].copy_from_slice(&GPU);
        p[40..44].copy_from_slice(&mapping.to_le_bytes());
        let c = 24 + GPU_ATTR_SIZE * UVM_MAX_GPUS;
        p[c..c + 8].copy_from_slice(&1u64.to_le_bytes());
        p[c + 12..c + 16].copy_from_slice(&0xc1u32.to_le_bytes());
        p[c + 16..c + 20].copy_from_slice(&h.to_le_bytes());
        call(u, f, UVM_MAP_EXTERNAL_ALLOCATION, &mut p)
    }

    fn unmap(u: &mut UvmLite<FakeGpu>, f: u64, base: u64, len: u64) -> u32 {
        let mut p = block(UVM_UNMAP_EXTERNAL);
        p[0..8].copy_from_slice(&base.to_le_bytes());
        p[8..16].copy_from_slice(&len.to_le_bytes());
        p[16..32].copy_from_slice(&GPU);
        call(u, f, UVM_UNMAP_EXTERNAL, &mut p)
    }

    #[test]
    fn pte_and_pde_bits_match_dev_mmu() {
        // VALID, aperture video (0), vid address 32:8 = phys >> 12, kind 63:56.
        assert_eq!(gmmu::pte(0x1_2345_6000, Aperture::Video, 0, false, true), 1 | (0x12345_6 << 8));
        // Vid addresses above 2^37 continue in COMPTAGLINE 53:36.
        assert_eq!(gmmu::pte(1 << 37, Aperture::Video, 0, false, true), 1 | (1 << 36));
        let p = gmmu::pte(0x4000, Aperture::SysNonCoherent, 0xfe, true, false);
        assert_eq!(p & 1, 1);
        assert_eq!((p >> 1) & 3, 3);
        assert_eq!(p & gmmu::PTE_VOL, gmmu::PTE_VOL);
        assert_eq!(p & gmmu::PTE_READ_ONLY, gmmu::PTE_READ_ONLY);
        assert_eq!(p & gmmu::PTE_ATOMIC_DISABLE, gmmu::PTE_ATOMIC_DISABLE);
        assert_eq!(p >> 56, 0xfe);
        assert_eq!((p >> 8) & 0xffff, 4);
        // PDE: IS_PDE (bit 0) = 0, aperture video = 1 at 2:1, VOL set as UVM does.
        assert_eq!(gmmu::pde(0x20_0000, Aperture::Video), (1 << 1) | (1 << 3) | (0x200 << 8));
        // Dual PDE big half addresses in 256-byte units at 53:4.
        assert_eq!(gmmu::dual_pde_big(0x20_0100, Aperture::Video), (1 << 1) | (1 << 3) | (0x2001 << 4));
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
    fn page_size_choice_follows_uvm() {
        assert_eq!(page_size_for(PAGE_2M | 0x7f_c000_0000 | (4 << 20)), PAGE_2M);
        assert_eq!(page_size_for(PAGE_2M | 0x7f_c001_0000), PAGE_64K);
        assert_eq!(page_size_for(PAGE_64K | 0x3000), PAGE_4K);
    }

    #[test]
    fn vaspace_gets_own_root_via_set_page_directory() {
        let (u, _) = setup();
        let (root, n) = u.ops.root.unwrap();
        assert_eq!(n, 4);
        assert!(u.ops.mem[&root].iter().all(|w| *w == 0));
        assert_eq!(u.ops.commits_without_invalidate, 1); // the root clear
        assert_eq!(u.ops.retained, 1);
    }

    #[test]
    fn cumemalloc_flow_maps_and_frees() {
        let (mut u, f) = setup();
        let base = 0x7f_c000_0000u64;
        assert_eq!(range(&mut u, f, base, 4 << 20), NV_OK);
        assert_eq!(range(&mut u, f, base + 0x1000, 0x1000), NV_ERR_UVM_ADDRESS_IN_USE);

        // 4 MiB of 2 MiB-page vidmem at a 2 MiB-aligned VA: two 2 MiB PTEs.
        assert_eq!(map(&mut u, f, base, 4 << 20, 0, 0xbeef, 0), NV_OK);
        let (pa, pte) = translate(&u.ops, base + 0x1234).unwrap();
        assert_eq!(pa, 0x1_0000_1234);
        assert_eq!((pte >> 1) & 3, 0); // video aperture
        assert_eq!(translate(&u.ops, base + PAGE_2M + 0x10).unwrap().0, 0x2_0000_0010);
        assert!(translate(&u.ops, base + (4 << 20)).is_none());
        // Map is an upgrade: TLB invalidate of our root, no membar.
        let root = u.ops.root.unwrap().0;
        assert_eq!(*u.ops.invalidations.last().unwrap(), (root, Membar::None));
        // No table is left with garbage reachable from the root.
        assert!(u.ops.mem.values().all(|t| t.iter().all(|w| *w != 0xdead_dead_dead_dead)));

        // A remap that would split a 2 MiB page is refused (split_span_as_needed).
        assert_eq!(map(&mut u, f, base + PAGE_2M, 0x10000, 0x10000, 0xbeef, 3), NV_ERR_INVALID_ADDRESS);
        // Remap the whole second half read-only at a 64 KiB offset: the old
        // mapping is split off and the block falls back to 64 KiB pages.
        assert_eq!(map(&mut u, f, base + PAGE_2M, PAGE_2M, 0x10000, 0xbeef, 3), NV_OK);
        let (pa, pte) = translate(&u.ops, base + PAGE_2M + 0x20).unwrap();
        assert_eq!(pa, 0x1_0001_0020);
        assert_eq!(pte & gmmu::PTE_READ_ONLY, gmmu::PTE_READ_ONLY);
        assert_eq!(translate(&u.ops, base + PAGE_2M + 0x10000).unwrap().0, 0x1_0002_0000);
        assert_eq!(translate(&u.ops, base + 0x10).unwrap().0, 0x1_0000_0010);
        assert_eq!(u.ops.dup_mems, 2);

        // Unmap is a downgrade: membar sys on the invalidate.
        assert_eq!(unmap(&mut u, f, base, PAGE_2M), NV_OK);
        assert!(translate(&u.ops, base).is_none());
        assert_eq!(u.ops.invalidations.last().unwrap().1, Membar::Sys);
        assert_eq!(u.ops.dup_mems, 1);

        // cuMemFree
        let mut p = block(UVM_FREE);
        p[0..8].copy_from_slice(&base.to_le_bytes());
        assert_eq!(call(&mut u, f, UVM_FREE, &mut p), NV_OK);
        assert!(translate(&u.ops, base + PAGE_2M + 0x20).is_none());
        assert_eq!(u.ops.dup_mems, 0);
        assert_eq!(call(&mut u, f, UVM_FREE, &mut p), NV_ERR_INVALID_ADDRESS);

        // Sysmem with 4 KiB pages at an odd offset.
        assert_eq!(range(&mut u, f, 0x10_0000_0000, 0x10_0000), NV_OK);
        assert_eq!(map(&mut u, f, 0x10_0000_3000, 0x2000, 0x5000, 0xf00d, 0), NV_OK);
        let (pa, pte) = translate(&u.ops, 0x10_0000_4008).unwrap();
        assert_eq!(pa, 0x8000_6008);
        assert_eq!((pte >> 1) & 3, 2);
        // Past the end of the allocation.
        assert_eq!(map(&mut u, f, 0x10_0000_0000, 0x2000, 127 << 10, 0xf00d, 0), NV_ERR_INVALID_OFFSET);
        assert_eq!(u.ops.dup_mems, 1);

        // Managed-memory features answer NOT_SUPPORTED; unknown numbers EINVAL.
        let mut p = block(UVM_ALLOC_SEMAPHORE_POOL);
        assert_eq!(call(&mut u, f, UVM_ALLOC_SEMAPHORE_POOL, &mut p), NV_ERR_NOT_SUPPORTED);
        let mut mem = FakeMem::default();
        assert_eq!(u.ioctl(f, 51, 0x1000, &mut mem).unwrap_err(), crate::errno::EINVAL as i32);

        // Closing gives everything back to RM.
        let tables = u.ops.mem.len() as u32;
        u.close(f);
        assert_eq!((u.ops.unset, u.ops.destroyed, u.ops.retained, u.ops.dup_mems), (1, 1, 0, 0));
        assert_eq!(u.ops.freed_tables, tables);
    }

    #[test]
    fn channel_resources_are_mapped_and_bound() {
        let (mut u, f) = setup();
        let reg = |u: &mut UvmLite<FakeGpu>, hch: u32, base: u64, len: u64| {
            let mut p = block(UVM_REGISTER_CHANNEL);
            p[0..16].copy_from_slice(&GPU);
            p[20..24].copy_from_slice(&0xc1u32.to_le_bytes());
            p[24..28].copy_from_slice(&hch.to_le_bytes());
            p[32..40].copy_from_slice(&base.to_le_bytes());
            p[40..48].copy_from_slice(&len.to_le_bytes());
            call(u, f, UVM_REGISTER_CHANNEL, &mut p)
        };
        let base = 0x20_0000_0000u64;
        assert_eq!(reg(&mut u, 7, base, 0x40_0000), NV_OK);
        // Biggest alignment first: the 2 MiB-aligned buffer at base, then the other.
        assert_eq!(u.ops.binds, vec![(2, base), (1, base + 0x10000)]);
        assert_eq!(translate(&u.ops, base + 0x20).unwrap().0, (0x99 << 24) + 0x20);
        assert_eq!(translate(&u.ops, base + 0x10000 + 0x2004).unwrap().0, (0x17 << 24) + 0x2004);
        // Same handles twice.
        assert_eq!(reg(&mut u, 7, base, 0x40_0000), NV_ERR_INVALID_CHANNEL);
        // A TSG sibling shares descriptor 0x99 and gets its own buffer after it.
        assert_eq!(reg(&mut u, 8, base, 0x40_0000), NV_OK);
        assert_eq!(&u.ops.binds[2..], &[(2, base), (1, base + 0x13000)]);
        // External ranges cannot overlap channel buffers.
        assert_eq!(range(&mut u, f, base, 0x1000), NV_ERR_UVM_ADDRESS_IN_USE);
        // Out of channel VA range.
        assert_eq!(reg(&mut u, 9, MAX_CHANNEL_VA, 0x40_0000), NV_ERR_OUT_OF_RANGE);
        assert_eq!(u.ops.channels.len(), 2);

        let unreg = |u: &mut UvmLite<FakeGpu>, hch: u32| {
            let mut p = block(UVM_UNREGISTER_CHANNEL);
            p[0..4].copy_from_slice(&0xc1u32.to_le_bytes());
            p[4..8].copy_from_slice(&hch.to_le_bytes());
            call(u, f, UVM_UNREGISTER_CHANNEL, &mut p)
        };
        assert_eq!(unreg(&mut u, 7), NV_OK);
        // The shared buffer stays mapped for channel 8; channel 7's own one is gone.
        assert!(translate(&u.ops, base + 0x20).is_some());
        assert!(translate(&u.ops, base + 0x10000).is_none());
        assert_eq!(unreg(&mut u, 7), NV_ERR_INVALID_CHANNEL);
        assert_eq!(unreg(&mut u, 8), NV_OK);
        assert!(translate(&u.ops, base + 0x20).is_none());
        assert!(u.ops.channels.is_empty());
    }

    #[test]
    fn map_without_range_or_vaspace_fails() {
        let mut u = UvmLite::new(FakeGpu::default());
        let f = u.open().unwrap();
        call(&mut u, f, UVM_INITIALIZE, &mut block(UVM_INITIALIZE));
        assert_eq!(map(&mut u, f, 0x10_0000, 0x1000, 0, 0xf00d, 0), NV_ERR_INVALID_ADDRESS);
        assert_eq!(range(&mut u, f, 0x10_0000, 0x1000), NV_OK);
        assert_eq!(map(&mut u, f, 0x10_0000, 0x1000, 0, 0xf00d, 0), NV_ERR_INVALID_DEVICE);
        assert_eq!(map(&mut u, f, 0x10_0000, 0x1000, 0, 0xf00d, 9), NV_ERR_INVALID_ARGUMENT);
        let mut p = block(UVM_REGISTER_GPU);
        p[0..16].copy_from_slice(b"GPU-other-uuid-0");
        assert_eq!(call(&mut u, f, UVM_REGISTER_GPU, &mut p), NV_ERR_GPU_UUID_NOT_FOUND);
        let mut p = block(UVM_PAGEABLE_MEM_ACCESS);
        let g = u.open().unwrap();
        assert_eq!(call(&mut u, g, UVM_PAGEABLE_MEM_ACCESS, &mut p), NV_ERR_INVALID_STATE);
    }

    #[test]
    fn push_methods_match_class_headers() {
        use push::*;
        // _IOWR-free check of the method header: INC, count 1, subch 4, LAUNCH_DMA.
        assert_eq!(inc(SUBCH_CE, CE_LAUNCH_DMA, 1), 0x2001_80c0);
        assert_eq!(noninc(SUBCH_HOST, NOP, 3), 0x6003_0002);
        let mut p = Push::new(AMPERE_CHANNEL_GPFIFO_A, AMPERE_DMA_COPY_B);
        p.tlb_invalidate_all(0x12_3456_7000, true, 0, Membar::Sys);
        // MEM_OP_A..D: sysmembar + NON_LINK_TLBS; PDB lo in C 31:12, level
        // UP_TO_PDE3 (5) at 9:7, ack GLOBALLY; D = MMU_TLB_INVALIDATE | PDB hi.
        assert_eq!(p.words, vec![inc(0, MEM_OP_A, 4), (1 << 11) | (2 << 6), 0, (0x34567 << 12) | (5 << 7) | (1 << 5), (9 << 27) | 0x12]);
        let mut p = Push::new(TURING_CHANNEL_GPFIFO_A, TURING_DMA_COPY_A);
        p.tlb_invalidate_all(0x1000, false, 0, Membar::Gpu);
        assert_eq!(p.words[1], 0); // no scope field on Turing
        assert_eq!(p.words[3], (1 << 12) | (5 << 7) | (2 << 10) | (1 << 5));
        assert_eq!(&p.words[5..], &[inc(0, MEM_OP_A, 4), 0, 0, 1, 5 << 27]); // + membar gpu

        let mut p = Push::new(AMPERE_CHANNEL_GPFIFO_A, AMPERE_DMA_COPY_B);
        p.ce_memset8(0x1_0000_2000, 0x1122_3344_5566_7788, 64);
        assert_eq!(&p.words[..4], &[inc(4, CE_SET_REMAP_CONST_A, 3), 0x5566_7788, 0x1122_3344, 0x0103_0054]);
        assert_eq!(&p.words[6..9], &[inc(4, CE_OFFSET_OUT_UPPER, 2), 1, 0x2000]);
        assert_eq!(&p.words[9..11], &[inc(4, CE_LINE_LENGTH_IN, 1), 8]);
        assert_eq!(p.words[12], 0x0400_2582); // pitch/pitch, remap, dst physical, non-pipelined, no PLC

        // A PTE write: NOP-wrapped inline data, then a copy from its VA.
        let mut p = Push::new(AMPERE_CHANNEL_GPFIFO_A, AMPERE_DMA_COPY_B);
        p.page_table_ops(0x40_0000, &[PtOp::Write { table: 0x30_0000, index: 2, words: vec![0xaaaa_bbbb_cccc_dddd] }]);
        assert_eq!(&p.words[..3], &[noninc(0, NOP, 2), 0xcccc_dddd, 0xaaaa_bbbb]);
        assert_eq!(&p.words[5..10], &[inc(4, CE_OFFSET_IN_UPPER, 4), 0, 0x40_0004, 0, 0x30_0010]);

        assert_eq!(gpfifo_entry(0x1_2345_6780, 0x100, false), 0x2345_6780 | ((0x01 | (0x40 << 10)) as u64) << 32);
    }
}
