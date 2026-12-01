//! QMD V03_00 (Queue Meta Data) encoding for Ampere/Ada compute launches.
//!
//! Field positions are from NVIDIA open-gpu-doc `classes/compute/clc6c0qmd.h`
//! (`NVC6C0_QMDV03_00_*`, `MW(hi:lo)` = absolute bit positions in the 256-byte
//! QMD). `tests/qmd.rs` checks every constant here against the header (via
//! `tests/data/rm-abi.txt`). ADA_COMPUTE_A consumes QMD version 3.0.

/// A field `(hi, lo)` in absolute bits.
pub type QmdField = (u32, u32);

pub const QMD_SIZE_BYTES: usize = 0x100;
pub const QMD_SIZE_WORDS: usize = QMD_SIZE_BYTES / 4;

pub const QMD_GROUP_ID: QmdField = (133, 128);
pub const SM_GLOBAL_CACHING_ENABLE: QmdField = (134, 134);
pub const INVALIDATE_TEXTURE_HEADER_CACHE: QmdField = (186, 186);
pub const INVALIDATE_TEXTURE_SAMPLER_CACHE: QmdField = (187, 187);
pub const INVALIDATE_TEXTURE_DATA_CACHE: QmdField = (188, 188);
pub const INVALIDATE_SHADER_DATA_CACHE: QmdField = (189, 189);
pub const INVALIDATE_INSTRUCTION_CACHE: QmdField = (190, 190);
pub const INVALIDATE_SHADER_CONSTANT_CACHE: QmdField = (191, 191);
pub const PROGRAM_PREFETCH_ADDR_LOWER_SHIFTED: QmdField = (287, 256);
pub const CWD_MEMBAR_TYPE: QmdField = (369, 368);
pub const CWD_MEMBAR_TYPE_L1_SYSMEMBAR: u32 = 1;
pub const API_VISIBLE_CALL_LIMIT: QmdField = (378, 378);
pub const API_VISIBLE_CALL_LIMIT_NO_CHECK: u32 = 1;
pub const SAMPLER_INDEX: QmdField = (382, 382);
pub const SAMPLER_INDEX_VIA_HEADER_INDEX: u32 = 1;
pub const CTA_RASTER_WIDTH: QmdField = (415, 384);
pub const CTA_RASTER_HEIGHT: QmdField = (431, 416);
pub const CTA_RASTER_DEPTH: QmdField = (463, 448);
pub const DEPENDENT_QMD0_POINTER: QmdField = (511, 480);
pub const DEPENDENT_QMD0_ENABLE: QmdField = (512, 512);
pub const DEPENDENT_QMD0_ACTION: QmdField = (515, 513);
pub const DEPENDENT_QMD0_PREFETCH: QmdField = (516, 516);
pub const SHARED_MEMORY_SIZE: QmdField = (561, 544);
pub const MIN_SM_CONFIG_SHARED_MEM_SIZE: QmdField = (567, 562);
pub const MAX_SM_CONFIG_SHARED_MEM_SIZE: QmdField = (574, 569);
pub const QMD_VERSION: QmdField = (579, 576);
pub const QMD_MAJOR_VERSION: QmdField = (583, 580);
pub const CTA_THREAD_DIMENSION0: QmdField = (607, 592);
pub const CTA_THREAD_DIMENSION1: QmdField = (623, 608);
pub const CTA_THREAD_DIMENSION2: QmdField = (639, 624);
pub const REGISTER_COUNT_V: QmdField = (656, 648);
pub const TARGET_SM_CONFIG_SHARED_MEM_SIZE: QmdField = (662, 657);
pub const SHADER_LOCAL_MEMORY_LOW_SIZE: QmdField = (759, 736);
pub const BARRIER_COUNT: QmdField = (767, 763);
pub const RELEASE0_ADDRESS_LOWER: QmdField = (799, 768);
pub const RELEASE0_ADDRESS_UPPER: QmdField = (807, 800);
pub const RELEASE0_MEMBAR_TYPE: QmdField = (819, 819);
pub const RELEASE0_ENABLE: QmdField = (823, 823);
pub const RELEASE0_PAYLOAD64B: QmdField = (829, 829);
pub const RELEASE0_STRUCTURE_SIZE: QmdField = (831, 830);
pub const RELEASE0_STRUCTURE_SIZE_SEMAPHORE_ONE_WORD: u32 = 1;
pub const RELEASE0_PAYLOAD_LOWER: QmdField = (863, 832);
pub const RELEASE0_PAYLOAD_UPPER: QmdField = (895, 864);
pub const PROGRAM_ADDRESS_LOWER: QmdField = (1567, 1536);
pub const PROGRAM_ADDRESS_UPPER: QmdField = (1584, 1568);
pub const SHADER_LOCAL_MEMORY_HIGH_SIZE: QmdField = (1623, 1600);
pub const PROGRAM_PREFETCH_ADDR_UPPER_SHIFTED: QmdField = (1640, 1632);
pub const PROGRAM_PREFETCH_SIZE: QmdField = (1649, 1641);
pub const PROGRAM_PREFETCH_TYPE: QmdField = (1651, 1650);
pub const SASS_VERSION: QmdField = (1663, 1656);

/// Indexed fields (constant buffers 0..7): `MW((base + i*stride) ...)`.
pub const fn constant_buffer_valid(i: u32) -> QmdField {
    (640 + i, 640 + i)
}
pub const fn constant_buffer_addr_lower(i: u32) -> QmdField {
    (1055 + i * 64, 1024 + i * 64)
}
pub const fn constant_buffer_addr_upper(i: u32) -> QmdField {
    (1072 + i * 64, 1056 + i * 64)
}
pub const fn constant_buffer_prefetch_post(i: u32) -> QmdField {
    (1073 + i * 64, 1073 + i * 64)
}
pub const fn constant_buffer_invalidate(i: u32) -> QmdField {
    (1074 + i * 64, 1074 + i * 64)
}
pub const fn constant_buffer_size_shifted4(i: u32) -> QmdField {
    (1087 + i * 64, 1075 + i * 64)
}

/// A 256-byte QMD being built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Qmd {
    pub words: [u32; QMD_SIZE_WORDS],
}

impl Default for Qmd {
    fn default() -> Self {
        Qmd { words: [0; QMD_SIZE_WORDS] }
    }
}

impl Qmd {
    /// Writes `value` into field `(hi, lo)`. Panics if the value does not fit.
    pub fn set(&mut self, (hi, lo): QmdField, value: u64) {
        let width = hi - lo + 1;
        assert!(width == 64 || value >> width == 0, "QMD field {hi}:{lo} cannot hold {value:#x}");
        for bit in 0..width {
            let pos = (lo + bit) as usize;
            let (w, b) = (pos / 32, pos % 32);
            if (value >> bit) & 1 != 0 {
                self.words[w] |= 1 << b;
            } else {
                self.words[w] &= !(1 << b);
            }
        }
    }

    pub fn get(&self, (hi, lo): QmdField) -> u64 {
        let mut v = 0u64;
        for bit in 0..(hi - lo + 1) {
            let pos = (lo + bit) as usize;
            if (self.words[pos / 32] >> (pos % 32)) & 1 != 0 {
                v |= 1 << bit;
            }
        }
        v
    }

    pub fn to_bytes(&self) -> [u8; QMD_SIZE_BYTES] {
        let mut out = [0u8; QMD_SIZE_BYTES];
        for (i, w) in self.words.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

/// Everything a compute launch needs, already resolved to GPU addresses.
#[derive(Clone, Copy, Debug)]
pub struct LaunchDesc {
    pub program_addr: u64,
    pub program_size: u32,
    pub cbuf0_addr: u64,
    pub cbuf0_size: u32,
    pub grid: [u32; 3],
    pub block: [u32; 3],
    pub registers: u32,
    pub barriers: u32,
    /// Bytes of shared memory the kernel declares (`.nv.shared.<name>`).
    pub shared_bytes: u32,
    /// Per-thread local memory (stack) bytes the QMD declares.
    pub local_bytes_per_thread: u32,
    /// SM version as RM reports it (0x809 for SM 8.9).
    pub sm_version: u32,
    /// Optional QMD semaphore release (address, 32-bit payload) when the grid completes.
    pub release: Option<(u64, u32)>,
}

/// Shared memory reservation the hardware adds in front of user shared memory (as tinygrad/CUDA do).
pub const SHARED_MEM_RESERVED: u32 = 0x400;

pub fn round_up(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

/// Shared memory bytes the QMD must declare for a kernel using `shared_bytes`.
pub fn qmd_shared_size(shared_bytes: u32) -> u32 {
    round_up((SHARED_MEM_RESERVED + shared_bytes) as u64, 128) as u32
}

/// SM shared-memory carveout selector for `shmem` bytes (32/64/100 KiB choices), as encoded
/// in MIN/TARGET_SM_CONFIG_SHARED_MEM_SIZE: `KiB/4 + 1`.
pub fn smem_config(shmem: u32) -> u32 {
    let kib = [32u32, 64, 100].into_iter().find(|k| k * 1024 >= shmem).unwrap_or(100);
    kib * 1024 / 4096 + 1
}

/// Builds the QMD for one launch (field values follow tinygrad's ops_nv.py for QMD V03_00).
pub fn build_qmd(d: &LaunchDesc) -> Qmd {
    let mut q = Qmd::default();
    let shmem = qmd_shared_size(d.shared_bytes);
    let smem_cfg = smem_config(shmem);

    q.set(QMD_MAJOR_VERSION, 3);
    q.set(QMD_VERSION, 0);
    q.set(QMD_GROUP_ID, 0x3f);
    q.set(SM_GLOBAL_CACHING_ENABLE, 1);
    q.set(INVALIDATE_TEXTURE_HEADER_CACHE, 1);
    q.set(INVALIDATE_TEXTURE_SAMPLER_CACHE, 1);
    q.set(INVALIDATE_TEXTURE_DATA_CACHE, 1);
    q.set(INVALIDATE_SHADER_DATA_CACHE, 1);
    q.set(API_VISIBLE_CALL_LIMIT, API_VISIBLE_CALL_LIMIT_NO_CHECK as u64);
    q.set(SAMPLER_INDEX, SAMPLER_INDEX_VIA_HEADER_INDEX as u64);
    q.set(CWD_MEMBAR_TYPE, CWD_MEMBAR_TYPE_L1_SYSMEMBAR as u64);
    q.set(BARRIER_COUNT, core::cmp::max(1, d.barriers) as u64);
    q.set(REGISTER_COUNT_V, d.registers as u64);
    q.set(SHARED_MEMORY_SIZE, shmem as u64);
    q.set(MIN_SM_CONFIG_SHARED_MEM_SIZE, smem_cfg as u64);
    q.set(TARGET_SM_CONFIG_SHARED_MEM_SIZE, smem_cfg as u64);
    q.set(MAX_SM_CONFIG_SHARED_MEM_SIZE, 0x1a);
    q.set(SHADER_LOCAL_MEMORY_HIGH_SIZE, d.local_bytes_per_thread as u64);
    q.set(SASS_VERSION, (((d.sm_version & 0xf00) >> 4) | (d.sm_version & 0xf)) as u64);

    q.set(CTA_RASTER_WIDTH, d.grid[0] as u64);
    q.set(CTA_RASTER_HEIGHT, d.grid[1] as u64);
    q.set(CTA_RASTER_DEPTH, d.grid[2] as u64);
    q.set(CTA_THREAD_DIMENSION0, d.block[0] as u64);
    q.set(CTA_THREAD_DIMENSION1, d.block[1] as u64);
    q.set(CTA_THREAD_DIMENSION2, d.block[2] as u64);

    q.set(PROGRAM_ADDRESS_LOWER, d.program_addr & 0xffff_ffff);
    q.set(PROGRAM_ADDRESS_UPPER, d.program_addr >> 32);
    q.set(PROGRAM_PREFETCH_ADDR_LOWER_SHIFTED, (d.program_addr >> 8) & 0xffff_ffff);
    q.set(PROGRAM_PREFETCH_ADDR_UPPER_SHIFTED, d.program_addr >> 40);
    q.set(PROGRAM_PREFETCH_SIZE, core::cmp::min(d.program_size >> 8, 0x1ff) as u64);

    // Constant buffer 0: driver params followed by kernel params.
    // CONSTANT_BUFFER_SIZE_SHIFTED4 receives the byte size, exactly as tinygrad
    // does on real hardware. If the hardware reads the field as size>>4 this
    // declares a larger window than we fill, which is harmless: the program
    // only reads offsets inside our buffer (and the field fits up to 8 KiB).
    q.set(constant_buffer_valid(0), 1);
    q.set(constant_buffer_invalidate(0), 1);
    q.set(constant_buffer_addr_lower(0), d.cbuf0_addr & 0xffff_ffff);
    q.set(constant_buffer_addr_upper(0), d.cbuf0_addr >> 32);
    q.set(constant_buffer_size_shifted4(0), d.cbuf0_size as u64);

    if let Some((addr, payload)) = d.release {
        q.set(RELEASE0_ENABLE, 1);
        q.set(RELEASE0_ADDRESS_LOWER, addr & 0xffff_ffff);
        q.set(RELEASE0_ADDRESS_UPPER, addr >> 32);
        q.set(RELEASE0_PAYLOAD_LOWER, payload as u64);
        q.set(RELEASE0_STRUCTURE_SIZE, RELEASE0_STRUCTURE_SIZE_SEMAPHORE_ONE_WORD as u64);
    }
    q
}
