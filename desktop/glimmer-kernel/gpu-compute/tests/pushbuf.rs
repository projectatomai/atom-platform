//! Pushbuffer / GPFIFO encoding checked against the NVIDIA header bit
//! positions (golden) and tinygrad's hand-written formulas.

mod common;

use common::{Golden, get_bits};
use gpu_compute::gpu::pushbuf::*;
use gpu_compute::rm::methods::*;

fn decode(g: &Golden, w: u32) -> (u64, u64, u64, u64) {
    let b = w.to_le_bytes();
    (
        get_bits(&b, g.field("NVC56F_DMA_INCR_OPCODE")),
        get_bits(&b, g.field("NVC56F_DMA_INCR_COUNT")),
        get_bits(&b, g.field("NVC56F_DMA_INCR_SUBCHANNEL")),
        get_bits(&b, g.field("NVC56F_DMA_INCR_ADDRESS")) << 2,
    )
}

#[test]
fn method_headers_match_tinygrad_and_headers() {
    let g = Golden::load();
    for (subc, mthd, count) in [(0u32, 0x5cu32, 5u32), (1, 0x2b4, 1), (4, 0x400, 4), (7, 0x1ffc, 8191)] {
        // tinygrad ops_nv.py: incrementing (2<<28), non-incrementing (6<<28).
        let tg_incr = (2 << 28) | (count << 16) | (subc << 13) | (mthd >> 2);
        let tg_nonincr = (6 << 28) | (count << 16) | (subc << 13) | (mthd >> 2);
        let h = method_header(MethodKind::Incrementing, subc, mthd, count);
        assert_eq!(h, tg_incr);
        assert_eq!(method_header(MethodKind::NonIncrementing, subc, mthd, count), tg_nonincr);
        assert_eq!(decode(&g, h), (g.consts["NVC56F_DMA_INCR_OPCODE_VALUE"], count as u64, subc as u64, mthd as u64));
        let one = method_header(MethodKind::IncrementOnce, subc, mthd, count);
        assert_eq!(decode(&g, one).0, g.consts["NVC56F_DMA_ONEINCR_OPCODE_VALUE"]);
    }
    let im = immediate_header(1, 0x1698, 0x1abc & 0x1fff);
    let b = im.to_le_bytes();
    assert_eq!(get_bits(&b, g.field("NVC56F_DMA_IMMD_OPCODE")), g.consts["NVC56F_DMA_IMMD_OPCODE_VALUE"]);
    assert_eq!(get_bits(&b, g.field("NVC56F_DMA_IMMD_DATA")), 0x1abc);
    assert_eq!(get_bits(&b, g.field("NVC56F_DMA_IMMD_SUBCHANNEL")), 1);
    assert_eq!(get_bits(&b, g.field("NVC56F_DMA_IMMD_ADDRESS")) << 2, 0x1698);
}

#[test]
fn gp_entry_fields() {
    let g = Golden::load();
    let (addr, len) = (0xab_1234_5600u64, 0x1234u32);
    let e = gp_entry(addr, len);
    let b = e.to_le_bytes();
    let shift = |f: (u32, u32), base: u32| (f.0 + base, f.1 + base);
    assert_eq!(get_bits(&b, g.field("NVC56F_GP_ENTRY0_GET")) << 2, addr & 0xffff_ffff);
    assert_eq!(get_bits(&b, shift(g.field("NVC56F_GP_ENTRY1_GET_HI"), 32)), addr >> 32);
    assert_eq!(get_bits(&b, shift(g.field("NVC56F_GP_ENTRY1_LENGTH"), 32)), len as u64);
    assert_eq!(get_bits(&b, shift(g.field("NVC56F_GP_ENTRY1_LEVEL"), 32)), g.consts["NVC56F_GP_ENTRY1_LEVEL_MAIN"]);
    assert_eq!(get_bits(&b, shift(g.field("NVC56F_GP_ENTRY1_SYNC"), 32)), 0);
    // tinygrad: (addr//4 << 2) | (len << 42) [| LEVEL bit 41, which tinygrad sets and we leave MAIN].
    assert_eq!(e, (addr & 0xff_ffff_fffc) & 0xffff_ffff | ((addr >> 32) << 32) | ((len as u64) << 42));
}

#[test]
fn semaphore_release_words() {
    let g = Golden::load();
    let mut pb = PushBuf::new();
    pb.sem_release(0x12_3456_7890, 0x1_0000_0002);
    let w = &pb.words;
    assert_eq!(w.len(), 6);
    assert_eq!(decode(&g, w[0]), (1, 5, 0, g.consts["NVC56F_SEM_ADDR_LO"]));
    assert_eq!(&w[1..5], &[0x3456_7890, 0x12, 2, 1]);
    let e = w[5].to_le_bytes();
    assert_eq!(get_bits(&e, g.field("NVC56F_SEM_EXECUTE_OPERATION")), g.consts["NVC56F_SEM_EXECUTE_OPERATION_RELEASE"]);
    assert_eq!(get_bits(&e, g.field("NVC56F_SEM_EXECUTE_RELEASE_WFI")), 1);
    assert_eq!(
        get_bits(&e, g.field("NVC56F_SEM_EXECUTE_PAYLOAD_SIZE")),
        g.consts["NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_64BIT"]
    );
    // tinygrad's literal for the same release (minus its timestamp bit 25): (1<<0)|(1<<20)|(1<<24)
    assert_eq!(w[5], (1 << 0) | (1 << 20) | (1 << 24));
}

#[test]
fn copy_and_launch_words() {
    let g = Golden::load();
    let mut pb = PushBuf::new();
    pb.ce_copy(SUBC_COPY, 0x2_0000_1000, 0x3_0000_2000, 0x1234);
    let w = &pb.words;
    assert_eq!(decode(&g, w[0]), (1, 4, 4, g.consts["NVC7B5_OFFSET_IN_UPPER"]));
    assert_eq!(&w[1..5], &[3, 0x2000, 2, 0x1000]);
    assert_eq!(decode(&g, w[5]).3, g.consts["NVC7B5_LINE_LENGTH_IN"]);
    assert_eq!(w[6], 0x1234);
    assert_eq!(decode(&g, w[7]).3, g.consts["NVC7B5_LAUNCH_DMA"]);
    let l = w[8].to_le_bytes();
    assert_eq!(get_bits(&l, g.field("NVC7B5_LAUNCH_DMA_DATA_TRANSFER_TYPE")), 2);
    assert_eq!(get_bits(&l, g.field("NVC7B5_LAUNCH_DMA_FLUSH_ENABLE")), 1);
    assert_eq!(get_bits(&l, g.field("NVC7B5_LAUNCH_DMA_SRC_MEMORY_LAYOUT")), 1);
    assert_eq!(get_bits(&l, g.field("NVC7B5_LAUNCH_DMA_DST_MEMORY_LAYOUT")), 1);
    assert_eq!(get_bits(&l, g.field("NVC7B5_LAUNCH_DMA_MULTI_LINE_ENABLE")), 0);
    // tinygrad's copy launch literal: 0x182 (pitch/pitch/non-pipelined) | flush (bit 2).
    assert_eq!(w[8], 0x182 | 0x4);

    // Copies above 2 GiB split into pieces.
    let mut big = PushBuf::new();
    big.ce_copy(SUBC_COPY, 0, 1 << 32, (5u64 << 30) + 1);
    assert_eq!(big.words.len(), 9 * 3);

    let mut pb = PushBuf::new();
    pb.launch_qmd(SUBC_COMPUTE, 0x12_3456_7800);
    assert_eq!(decode(&g, pb.words[0]), (1, 1, 1, g.consts["NVC6C0_SEND_PCAS_A"]));
    assert_eq!(pb.words[1], 0x1234_5678);
    assert_eq!(decode(&g, pb.words[2]).3, g.consts["NVC6C0_SEND_SIGNALING_PCAS2_B"]);
    assert_eq!(pb.words[3] as u64, g.consts["NVC6C0_SEND_SIGNALING_PCAS2_B_PCAS_ACTION_PREFETCH_SCHEDULE"]);
    assert_eq!(NVC6C0_SEND_PCAS_A as u64, g.consts["NVC6C0_SEND_PCAS_A"]);
}
