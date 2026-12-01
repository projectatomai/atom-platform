//! End-to-end through the real `RmClient` escape encoding and the `gpu` layer,
//! against the fake RM + software GPU in `common/fake.rs`.
//!
//! Proves host-side self-consistency only (encodings decoded with the NVIDIA
//! header bit positions), not hardware behaviour.

mod common;

use common::fake::*;
use common::{SGEMM, VECADD};
use gpu_compute::backend::{RmClient, VersionPolicy};
use gpu_compute::cubin::{Arg, Cubin};
use gpu_compute::error::Error;
use gpu_compute::gpu::{Gpu, MemKind, OpenOptions};
use gpu_compute::rm::Abi;
use gpu_compute::rm::escape::NV_RM_API_VERSION_CMD_STRICT;

fn soft_kernels() -> Vec<SoftKernel> {
    let mut v = Vec::new();
    for (bin, name, run) in
        [(VECADD, "vecadd", soft_vecadd as fn(&GpuMem, &LaunchRecord, &[u8])), (SGEMM, "sgemm_tiled", soft_sgemm)]
    {
        let c = Cubin::parse(bin).unwrap();
        let k = c.kernel(name).unwrap();
        v.push(SoftKernel { name: name.into(), text: c.text(&k).to_vec(), run });
    }
    v
}

fn open(abi: Abi) -> (FakeRm, SoftGpu, Gpu<RmClient<FakeRm>>) {
    let fake = FakeRm::new(abi.version());
    fake.lock().kernels = soft_kernels();
    let soft = fake.start_gpu();
    let rm = RmClient::open(fake.clone(), VersionPolicy::Exact).expect("RmClient::open");
    let opts = OpenOptions { staging_bytes: 1 << 20, wait_spins: 200_000_000, ..Default::default() };
    let gpu = match Gpu::open(rm, opts) {
        Ok(g) => g,
        Err(e) => {
            let errors = fake.lock().errors.clone();
            panic!("Gpu::open: {e}\nerrors: {errors:?}\nlog tail: {:?}", tail(&fake))
        }
    };
    (fake, soft, gpu)
}

fn tail(f: &FakeRm) -> Vec<String> {
    let s = f.lock();
    s.log.iter().rev().take(12).rev().cloned().collect()
}

fn assert_clean(f: &FakeRm) {
    let e = f.lock().errors.clone();
    assert!(e.is_empty(), "fake RM / soft GPU errors: {e:?}");
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}
fn bytes_f32(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
}

fn open_sequence_and_doorbell(abi: Abi) {
    let (fake, soft, gpu) = open(abi);
    assert_eq!(gpu.info.abi, Some(abi));
    assert_eq!(gpu.info.compute_class, gpu_compute::rm::classes::ADA_COMPUTE_A);
    assert_eq!(gpu.info.sm_version, 0x809);
    assert_eq!(gpu.info.sm_count(), 128);
    assert!(gpu.debugger.is_some());
    {
        let s = fake.lock();
        // Version: query then strict.
        assert!(s.log.iter().any(|l| *l == format!("version cmd {:#x}", NV_RM_API_VERSION_CMD_STRICT)));
        // Both init pushes went through the doorbell with the channels' own tokens.
        assert_eq!(s.doorbells, vec![FAKE_TOKEN_BASE, FAKE_TOKEN_BASE + 1]);
        assert_eq!(s.sem_releases, 2);
        assert!(s.channels.iter().all(|c| c.subc.contains(&0)));
        assert_eq!(s.channels[0].subc[1], gpu_compute::rm::classes::ADA_COMPUTE_A);
        assert_eq!(s.channels[1].subc[4], gpu_compute::rm::classes::AMPERE_DMA_COPY_B);
        // Every GPU VA stayed below 1 TiB.
        assert!(s.va_maps.iter().all(|m| m.0 + m.1 <= 1 << 40));
    }
    assert_eq!(gpu.fence_completed(), 2);
    assert_clean(&fake);
    drop(gpu);
    drop(soft);
    let s = fake.lock();
    assert_eq!(s.open_files, 0, "all RM files closed after drop");
    assert!(s.log.iter().any(|l| l == "free client"));
}

#[test]
fn version_mismatch_is_refused() {
    let fake = FakeRm::new("575.51.02");
    let r = RmClient::open(fake.clone(), VersionPolicy::Exact);
    assert!(matches!(r, Err(Error::VersionMismatch { .. })));
    // SameMajor goes through the relaxed check, which this fake RM rejects (different major).
    assert!(RmClient::open(fake, VersionPolicy::SameMajor).is_err());
    let fake = FakeRm::new("620.11.00");
    assert!(RmClient::open(fake, VersionPolicy::SameMajor).is_ok());
}

fn upload_download_roundtrip(abi: Abi) {
    let (fake, _soft, mut gpu) = open(abi);
    // Larger than the 1 MiB staging buffer: exercises chunking.
    let data: Vec<u8> = (0..(3 << 20) + 123).map(|i| (i * 7 + 3) as u8).collect();
    let buf = gpu.alloc(MemKind::Vidmem, data.len() as u64, false).unwrap();
    gpu.upload(&buf, 0, &data).unwrap();
    let mut back = vec![0u8; data.len()];
    gpu.download(&buf, 0, &mut back).unwrap();
    assert!(back == data);
    gpu.free(buf).unwrap();
    assert_clean(&fake);
}

fn vecadd_end_to_end(abi: Abi) {
    let (fake, _soft, mut gpu) = open(abi);
    let k = gpu.load_kernel(VECADD, "vecadd").unwrap();
    let n = 100_003usize; // not a multiple of the block size
    let a: Vec<f32> = (0..n).map(|i| i as f32 * 0.5).collect();
    let b: Vec<f32> = (0..n).map(|i| 1000.0 - i as f32).collect();
    let bytes = (n * 4) as u64;
    let (ba, bb, bc) = (
        gpu.alloc(MemKind::Vidmem, bytes, false).unwrap(),
        gpu.alloc(MemKind::Vidmem, bytes, false).unwrap(),
        gpu.alloc(MemKind::Vidmem, bytes, false).unwrap(),
    );
    gpu.upload(&ba, 0, &f32_bytes(&a)).unwrap();
    gpu.upload(&bb, 0, &f32_bytes(&b)).unwrap();
    let block = 256u32;
    let grid = (n as u32).div_ceil(block);
    gpu.launch(
        &k,
        [grid, 1, 1],
        [block, 1, 1],
        &[Arg::Ptr(ba.gpu_va), Arg::Ptr(bb.gpu_va), Arg::Ptr(bc.gpu_va), Arg::U32(n as u32)],
    )
    .unwrap();
    let mut out = vec![0u8; n * 4];
    gpu.download(&bc, 0, &mut out).unwrap();
    let c = bytes_f32(&out);
    for i in 0..n {
        assert_eq!(c[i], a[i] + b[i], "element {i}");
    }
    let s = fake.lock();
    let l = s.launches.last().unwrap();
    assert_eq!((l.kernel.as_str(), l.grid, l.block), ("vecadd", [grid, 1, 1], [block, 1, 1]));
    drop(s);
    assert_clean(&fake);
}

fn sgemm_end_to_end(abi: Abi) {
    let (fake, _soft, mut gpu) = open(abi);
    let k = gpu.load_kernel(SGEMM, "sgemm_tiled").unwrap();
    let (m, n, kk) = (70usize, 45usize, 33usize);
    let a: Vec<f32> = (0..m * kk).map(|i| ((i % 13) as f32 - 6.0) * 0.25).collect();
    let b: Vec<f32> = (0..kk * n).map(|i| ((i % 7) as f32 - 3.0) * 0.5).collect();
    let c0: Vec<f32> = (0..m * n).map(|i| (i % 5) as f32).collect();
    let (alpha, beta) = (1.5f32, 0.25f32);
    let up = |gpu: &mut Gpu<RmClient<FakeRm>>, v: &[f32]| {
        let buf = gpu.alloc(MemKind::Vidmem, (v.len() * 4) as u64, false).unwrap();
        gpu.upload(&buf, 0, &f32_bytes(v)).unwrap();
        buf
    };
    let (ba, bb, bc) = (up(&mut gpu, &a), up(&mut gpu, &b), up(&mut gpu, &c0));
    let grid = [(n as u32).div_ceil(16), (m as u32).div_ceil(16), 1];
    let args = [
        Arg::Ptr(ba.gpu_va),
        Arg::Ptr(bb.gpu_va),
        Arg::Ptr(bc.gpu_va),
        Arg::U32(m as u32),
        Arg::U32(n as u32),
        Arg::U32(kk as u32),
        Arg::F32(alpha),
        Arg::F32(beta),
    ];
    // .reqntid 16x16x1 is enforced.
    assert!(gpu.launch(&k, grid, [32, 8, 1], &args).is_err());
    gpu.launch(&k, grid, [16, 16, 1], &args).unwrap();
    let mut out = vec![0u8; m * n * 4];
    gpu.download(&bc, 0, &mut out).unwrap();
    let c = bytes_f32(&out);
    for r in 0..m {
        for col in 0..n {
            let mut acc = 0f64;
            for i in 0..kk {
                acc += a[r * kk + i] as f64 * b[i * n + col] as f64;
            }
            let want = alpha as f64 * acc + beta as f64 * c0[r * n + col] as f64;
            assert!((c[r * n + col] as f64 - want).abs() < 1e-3, "C[{r}][{col}] = {} want {want}", c[r * n + col]);
        }
    }
    assert_clean(&fake);
}

fn many_submissions_wrap_the_ring(abi: Abi) {
    let (fake, _soft, mut gpu) = open(abi);
    let buf = gpu.alloc(MemKind::Vidmem, 0x1000, false).unwrap();
    // More than the 1024-entry ring: forces the drain/reuse path.
    for i in 0..1100u32 {
        gpu.upload(&buf, 0, &i.to_le_bytes()).unwrap();
    }
    let mut out = [0u8; 4];
    gpu.download(&buf, 0, &mut out).unwrap();
    assert_eq!(u32::from_le_bytes(out), 1099);
    assert_clean(&fake);
}

/// Every end-to-end test runs once per RM ABI (the fake RM then checks parameter
/// sizes and decodes channel parameters with that release's golden table).
macro_rules! per_abi {
    ($($name:ident),*) => {
        mod r620 { use super::*; $( #[test] fn $name() { super::$name(Abi::R620_70_06) } )* }
        mod r595 { use super::*; $( #[test] fn $name() { super::$name(Abi::R595_91_07) } )* }
    };
}
per_abi!(
    open_sequence_and_doorbell,
    upload_download_roundtrip,
    vecadd_end_to_end,
    sgemm_end_to_end,
    many_submissions_wrap_the_ring
);

#[test]
fn abi_is_chosen_from_the_driver_version() {
    for (v, abi) in [("620.70.06", Abi::R620_70_06), ("595.91.07", Abi::R595_91_07)] {
        let rm = RmClient::open(FakeRm::new(v), VersionPolicy::Exact).unwrap();
        assert_eq!(gpu_compute::backend::RmBackend::abi(&rm), abi);
    }
    // Relaxed: same major as a supported release selects that release's ABI.
    let rm = RmClient::open(FakeRm::new("595.58.03"), VersionPolicy::SameMajor).unwrap();
    assert_eq!(gpu_compute::backend::RmBackend::abi(&rm), Abi::R595_91_07);
    assert!(RmClient::open(FakeRm::new("595.58.03"), VersionPolicy::Exact).is_err());
}

#[test]
fn wrong_abi_struct_sizes_are_refused() {
    // A 595 driver must reject 620-sized TSG parameters (and vice versa): the fake checks
    // paramsSize against the release's golden table, so opening with a mismatched pair fails.
    let fake = FakeRm::new("595.91.07");
    fake.lock().abi_table = common::Golden::load(); // pretend the driver were 620-shaped
    fake.lock().kernels = soft_kernels();
    let _soft = fake.start_gpu();
    let rm = RmClient::open(fake.clone(), VersionPolicy::Exact).unwrap();
    assert!(
        Gpu::open(rm, OpenOptions { staging_bytes: 1 << 20, wait_spins: 50_000_000, ..Default::default() }).is_err()
    );
}
