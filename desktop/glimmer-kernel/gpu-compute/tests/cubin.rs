//! Cubin parsing of the committed sm_89 kernels. Expected values were read
//! independently with binutils `readelf` and from the PTX source.

mod common;

use common::{SGEMM, VECADD};
use gpu_compute::cubin::{Arg, Cubin, Param, pack_params};
use gpu_compute::gpu::cbuf0_image;

#[test]
fn vecadd_facts() {
    let c = Cubin::parse(VECADD).unwrap();
    assert_eq!(c.sm, 89); // e_flags 0x590559
    assert_eq!(c.kernel_names(), vec!["vecadd"]);
    let k = c.kernel("vecadd").unwrap();
    assert_eq!(k.text_size, 0x200);
    assert_eq!(c.text(&k), c.section_bytes(".text.vecadd").unwrap());
    assert_eq!(k.registers, 12); // .text sh_info 0x0c000006
    assert_eq!(k.barriers, 0);
    assert_eq!(k.shared_size, 0);
    assert_eq!(k.const0_size, 0x17c);
    assert_eq!(k.param_base, 0x160);
    assert_eq!(k.param_size, 28);
    let p = |ordinal, offset, size| Param { ordinal, offset, size };
    assert_eq!(k.params, vec![p(0, 0, 8), p(1, 8, 8), p(2, 16, 8), p(3, 24, 4)]);
    assert_eq!(k.req_threads, None);
    assert_eq!(k.threads_limit(), 1024);
}

#[test]
fn sgemm_facts() {
    let c = Cubin::parse(SGEMM).unwrap();
    assert_eq!(c.sm, 89);
    let k = c.kernel("sgemm_tiled").unwrap();
    assert_eq!(k.text_size, 0x600);
    assert_eq!(k.registers, 36); // sh_info 0x24000007
    assert_eq!(k.barriers, 1);
    assert_eq!(k.shared_size, 0x800); // .nv.shared.sgemm_tiled
    assert_eq!(k.const0_size, 0x18c);
    assert_eq!(k.param_base, 0x160);
    assert_eq!(k.param_size, 0x2c);
    let offs: Vec<(u16, u16)> = k.params.iter().map(|p| (p.offset, p.size)).collect();
    assert_eq!(offs, vec![(0, 8), (8, 8), (16, 8), (24, 4), (28, 4), (32, 4), (36, 4), (40, 4)]);
    assert_eq!(k.req_threads, Some([16, 16, 1]));
    assert_eq!(k.threads_limit(), 256);
    assert!(c.kernel("nope").is_err());
}

#[test]
fn params_and_cbuf0() {
    let c = Cubin::parse(VECADD).unwrap();
    let k = c.kernel("vecadd").unwrap();
    let args = [Arg::Ptr(0x1111_2222_3333), Arg::Ptr(0x4444_5555_6666), Arg::Ptr(0x7777_8888_9999), Arg::U32(12345)];
    let cb = cbuf0_image(&k, c.kernel_const0("vecadd").unwrap(), &args).unwrap();
    assert_eq!(cb.len(), 0x200);
    let u32_at = |o: usize| u32::from_le_bytes(cb[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(cb[o..o + 8].try_into().unwrap());
    // Driver words (tinygrad, SM < 10): shared window, local window, 0xfffdc0.
    assert_eq!(u64_at(0x18), 0x7294_0000_0000);
    assert_eq!(u64_at(0x20), 0x7293_0000_0000);
    assert_eq!(u32_at(0x28), 0xfffdc0);
    assert_eq!(u64_at(0x160), 0x1111_2222_3333);
    assert_eq!(u64_at(0x168), 0x4444_5555_6666);
    assert_eq!(u64_at(0x170), 0x7777_8888_9999);
    assert_eq!(u32_at(0x178), 12345);

    let mut buf = vec![0u8; 0x200];
    assert!(pack_params(&k, &args[..3], &mut buf).is_err(), "argument count checked");
    let wrong = [args[0], args[1], args[2], Arg::U64(1)];
    assert!(pack_params(&k, &wrong, &mut buf).is_err(), "argument size checked");
}

#[test]
fn rejects_garbage() {
    assert!(Cubin::parse(b"not an elf").is_err());
    let mut bad = VECADD.to_vec();
    bad[4] = 1; // ELFCLASS32
    assert!(Cubin::parse(&bad).is_err());
    assert!(Cubin::parse(&VECADD[..200]).is_err());
}
