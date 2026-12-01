//! QMD V03_00 built by the crate, decoded independently with the field
//! positions gcc printed from open-gpu-doc's clc6c0qmd.h.

mod common;

use common::{Golden, get_bits};
use gpu_compute::gpu::qmd::*;

fn desc() -> LaunchDesc {
    LaunchDesc {
        program_addr: 0x12_3456_7800,
        program_size: 0x600,
        cbuf0_addr: 0x23_4567_8900,
        cbuf0_size: 0x200,
        grid: [70_000, 3, 2],
        block: [16, 16, 1],
        registers: 36,
        barriers: 1,
        shared_bytes: 0x800,
        local_bytes_per_thread: 0x240,
        sm_version: 0x809,
        release: Some((0x34_5678_9a00, 0xdead_beef)),
    }
}

#[test]
fn qmd_fields_decode() {
    let g = Golden::load();
    let d = desc();
    let bytes = build_qmd(&d).to_bytes();
    let q = |n: &str| get_bits(&bytes, g.qmd(n));
    assert_eq!(q("QMD_MAJOR_VERSION"), 3);
    assert_eq!(q("QMD_VERSION"), 0);
    assert_eq!(q("SASS_VERSION"), 0x89);
    assert_eq!(q("QMD_GROUP_ID"), 0x3f);
    assert_eq!(q("SM_GLOBAL_CACHING_ENABLE"), 1);
    for f in [
        "INVALIDATE_TEXTURE_HEADER_CACHE",
        "INVALIDATE_TEXTURE_SAMPLER_CACHE",
        "INVALIDATE_TEXTURE_DATA_CACHE",
        "INVALIDATE_SHADER_DATA_CACHE",
    ] {
        assert_eq!(q(f), 1, "{f}");
    }
    assert_eq!(q("API_VISIBLE_CALL_LIMIT"), g.consts["NVC6C0_QMDV03_00_API_VISIBLE_CALL_LIMIT_NO_CHECK"]);
    assert_eq!(q("SAMPLER_INDEX"), g.consts["NVC6C0_QMDV03_00_SAMPLER_INDEX_VIA_HEADER_INDEX"]);
    assert_eq!(q("CWD_MEMBAR_TYPE"), g.consts["NVC6C0_QMDV03_00_CWD_MEMBAR_TYPE_L1_SYSMEMBAR"]);
    assert_eq!([q("CTA_RASTER_WIDTH"), q("CTA_RASTER_HEIGHT"), q("CTA_RASTER_DEPTH")], [70_000, 3, 2]);
    assert_eq!([q("CTA_THREAD_DIMENSION0"), q("CTA_THREAD_DIMENSION1"), q("CTA_THREAD_DIMENSION2")], [16, 16, 1]);
    assert_eq!(q("REGISTER_COUNT_V"), 36);
    assert_eq!(q("BARRIER_COUNT"), 1);
    assert_eq!(q("SHARED_MEMORY_SIZE"), 0xc00); // round_up(0x400 + 0x800, 128)
    assert_eq!(q("MIN_SM_CONFIG_SHARED_MEM_SIZE"), 9); // 32 KiB / 4 KiB + 1
    assert_eq!(q("TARGET_SM_CONFIG_SHARED_MEM_SIZE"), 9);
    assert_eq!(q("MAX_SM_CONFIG_SHARED_MEM_SIZE"), 0x1a);
    assert_eq!(q("SHADER_LOCAL_MEMORY_HIGH_SIZE"), 0x240);
    assert_eq!(q("SHADER_LOCAL_MEMORY_LOW_SIZE"), 0);
    assert_eq!(q("PROGRAM_ADDRESS_LOWER") | (q("PROGRAM_ADDRESS_UPPER") << 32), d.program_addr);
    assert_eq!(
        (q("PROGRAM_PREFETCH_ADDR_LOWER_SHIFTED") | (q("PROGRAM_PREFETCH_ADDR_UPPER_SHIFTED") << 32)) << 8,
        d.program_addr
    );
    assert_eq!(q("PROGRAM_PREFETCH_SIZE"), 6);
    assert_eq!(q("CONSTANT_BUFFER_VALID_0"), 1);
    assert_eq!(q("CONSTANT_BUFFER_INVALIDATE_0"), 1);
    assert_eq!(q("CONSTANT_BUFFER_ADDR_LOWER_0") | (q("CONSTANT_BUFFER_ADDR_UPPER_0") << 32), d.cbuf0_addr);
    assert_eq!(q("CONSTANT_BUFFER_SIZE_SHIFTED4_0"), 0x200); // byte size, as tinygrad writes it
    assert_eq!(q("CONSTANT_BUFFER_VALID_1"), 0);
    assert_eq!(q("RELEASE0_ENABLE"), 1);
    assert_eq!(q("RELEASE0_ADDRESS_LOWER") | (q("RELEASE0_ADDRESS_UPPER") << 32), 0x34_5678_9a00);
    assert_eq!(q("RELEASE0_PAYLOAD_LOWER"), 0xdead_beef);
    assert_eq!(q("RELEASE0_STRUCTURE_SIZE"), g.consts["NVC6C0_QMDV03_00_RELEASE0_STRUCTURE_SIZE_SEMAPHORE_ONE_WORD"]);
    assert_eq!(q("DEPENDENT_QMD0_ENABLE"), 0);
}

#[test]
fn qmd_set_get_roundtrip_every_field() {
    let g = Golden::load();
    // Every golden QMD field: setting all-ones through the crate's setter lands exactly on the golden bits.
    for (name, &(hi, lo)) in g.fields.iter().filter(|(n, _)| n.starts_with("NVC6C0_QMDV03_00_")) {
        let mut q = Qmd::default();
        let width = hi - lo + 1;
        let ones = if width >= 64 { u64::MAX } else { (1u64 << width) - 1 };
        q.set((hi, lo), ones);
        let b = q.to_bytes();
        assert_eq!(get_bits(&b, (hi, lo)), ones, "{name}");
        let total: u32 = b.iter().map(|x| x.count_ones()).sum();
        assert_eq!(total, width, "{name}: bits outside the field were touched");
        assert_eq!(q.get((hi, lo)), ones);
    }
}

#[test]
fn shared_memory_helpers_match_tinygrad() {
    // tinygrad: min(c*1024 for c in [32,64,100] if c*1024 >= shmem) // 4096 + 1
    for (shmem, cfg) in [(0x400, 9), (32 * 1024, 9), (32 * 1024 + 1, 17), (64 * 1024, 17), (90 * 1024, 26)] {
        assert_eq!(smem_config(shmem), cfg, "shmem {shmem:#x}");
    }
    assert_eq!(qmd_shared_size(0), 0x400);
    assert_eq!(qmd_shared_size(1), 0x480);
}
