//! Hardware proof on Linux: open the GPU through RM ioctls only (no libcuda,
//! no nvidia-uvm), upload data with the copy engine, launch vecadd and a
//! tiled SGEMM through QMD V03_00, download and check against the CPU.
//!
//!   cargo run --release --features linux --example vecadd_linux
//!
//! Environment:
//!   GPU_INDEX=n          card index from NV_ESC_CARD_INFO (default 0)
//!   RM_RELAXED_VERSION=1 accept a driver that is not exactly 620.70.06 or 595.91.07
//!                        but has the same major version as one of them (that
//!                        release's ABI is then used; only the exact releases were verified)
//!
//! The RM ABI (620.70.06 or 595.91.07, Gojira's Ubuntu driver) is chosen at run
//! time from the version string the driver reports.
//!
//! Exit code 0 only if both kernels produce correct results.

use gpu_compute::backend::VersionPolicy;
use gpu_compute::backend_linux::open_rm;
use gpu_compute::cubin::Arg;
use gpu_compute::gpu::{Gpu, MemKind, OpenOptions};
use std::time::Instant;

static VECADD: &[u8] = include_bytes!("../kernels/vecadd.sm_89.cubin");
static SGEMM: &[u8] = include_bytes!("../kernels/sgemm.sm_89.cubin");

fn f32s_to_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}
fn bytes_to_f32s(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
}

/// Small deterministic generator so runs are reproducible.
fn lcg(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    ((*seed >> 8) as f32 / (1u32 << 24) as f32) - 0.5
}

fn main() {
    if let Err(e) = run() {
        eprintln!("FAILED: {e}");
        std::process::exit(1);
    }
}

fn run() -> gpu_compute::Result<()> {
    let policy =
        if std::env::var("RM_RELAXED_VERSION").is_ok() { VersionPolicy::SameMajor } else { VersionPolicy::Exact };
    let index = std::env::var("GPU_INDEX").ok().and_then(|s| s.parse().ok()).unwrap_or(0);

    let t0 = Instant::now();
    let rm = open_rm(policy)?;
    println!(
        "RM driver version: {} (using the {:?} ABI)",
        gpu_compute::backend::RmBackend::driver_version(&rm),
        gpu_compute::backend::RmBackend::abi(&rm)
    );
    let mut gpu = Gpu::open(rm, OpenOptions { index, ..Default::default() })?;
    let i = &gpu.info;
    println!(
        "GPU: {} (PCI device {:#06x}, /dev/nvidia{}), SM {}.{}, {} GPCs x {} TPC x {} SM (litter), shader pipes {}, ~{} SMs",
        i.name,
        i.pci_device_id,
        i.minor,
        i.sm_version >> 8,
        i.sm_version & 0xff,
        i.num_gpcs,
        i.num_tpc_per_gpc,
        i.num_sm_per_tpc,
        i.shader_pipes,
        i.sm_count()
    );
    println!(
        "classes: compute {:#x} copy {:#x} gpfifo {:#x} usermode {:#x}; opened in {:?}",
        i.compute_class,
        i.copy_class,
        i.gpfifo_class,
        i.usermode_class,
        t0.elapsed()
    );

    // ---- vecadd ----------------------------------------------------------------
    let n: u32 = 1 << 20;
    let mut seed = 1;
    let a: Vec<f32> = (0..n).map(|_| lcg(&mut seed)).collect();
    let b: Vec<f32> = (0..n).map(|_| lcg(&mut seed)).collect();
    let bytes = n as u64 * 4;
    let (da, db, dc) = (
        gpu.alloc(MemKind::Vidmem, bytes, false)?,
        gpu.alloc(MemKind::Vidmem, bytes, false)?,
        gpu.alloc(MemKind::Vidmem, bytes, false)?,
    );
    gpu.upload(&da, 0, &f32s_to_bytes(&a))?;
    gpu.upload(&db, 0, &f32s_to_bytes(&b))?;
    let vecadd = gpu.load_kernel(VECADD, "vecadd")?;
    println!("vecadd: {} regs, params {:?}", vecadd.info.registers, vecadd.info.params);
    let t = Instant::now();
    gpu.launch(
        &vecadd,
        [n.div_ceil(256), 1, 1],
        [256, 1, 1],
        &[Arg::Ptr(da.gpu_va), Arg::Ptr(db.gpu_va), Arg::Ptr(dc.gpu_va), Arg::U32(n)],
    )?;
    let dt = t.elapsed();
    let mut out = vec![0u8; bytes as usize];
    gpu.download(&dc, 0, &mut out)?;
    let c = bytes_to_f32s(&out);
    let bad = (0..n as usize).filter(|&k| c[k] != a[k] + b[k]).count();
    println!("vecadd n={n}: {} mismatches, launch+wait {:?}", bad, dt);
    if bad != 0 {
        // Diagnose: which elements are right, and does waiting longer fix it
        // (fence fired early) or not (only part of the grid ran)?
        let ok_ranges = |c: &[f32]| {
            let mut r: Vec<(usize, usize)> = Vec::new();
            for k in 0..n as usize {
                if c[k] == a[k] + b[k] {
                    match r.last_mut() {
                        Some(x) if x.1 == k => x.1 = k + 1,
                        _ => r.push((k, k + 1)),
                    }
                }
            }
            r
        };
        let r = ok_ranges(&c);
        println!("vecadd correct ranges (first 8 of {}): {:?}", r.len(), &r[..r.len().min(8)]);
        println!("vecadd c[0..4]={:?} c[256..260]={:?} c[n-4..]={:?}", &c[0..4], &c[256..260], &c[n as usize - 4..]);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let mut out2 = vec![0u8; bytes as usize];
        gpu.download(&dc, 0, &mut out2)?;
        let c2 = bytes_to_f32s(&out2);
        let bad2 = (0..n as usize).filter(|&k| c2[k] != a[k] + b[k]).count();
        println!("vecadd after 200 ms re-read: {bad2} mismatches (fence {})", gpu.fence_completed());
        return Err(gpu_compute::Error::Launch("vecadd produced wrong results"));
    }

    // ---- SGEMM -----------------------------------------------------------------
    let (m, nn, k) = (512u32, 384u32, 300u32); // not multiples of 16 on purpose (edge handling)
    let ha: Vec<f32> = (0..m * k).map(|_| lcg(&mut seed)).collect();
    let hb: Vec<f32> = (0..k * nn).map(|_| lcg(&mut seed)).collect();
    let hc: Vec<f32> = (0..m * nn).map(|_| lcg(&mut seed)).collect();
    let (alpha, beta) = (1.5f32, 0.25f32);
    let ga = gpu.alloc(MemKind::Vidmem, (m * k * 4) as u64, false)?;
    let gb = gpu.alloc(MemKind::Vidmem, (k * nn * 4) as u64, false)?;
    let gc = gpu.alloc(MemKind::Vidmem, (m * nn * 4) as u64, false)?;
    gpu.upload(&ga, 0, &f32s_to_bytes(&ha))?;
    gpu.upload(&gb, 0, &f32s_to_bytes(&hb))?;
    gpu.upload(&gc, 0, &f32s_to_bytes(&hc))?;
    let sgemm = gpu.load_kernel(SGEMM, "sgemm_tiled")?;
    println!(
        "sgemm_tiled: {} regs, {} B shared, {} barriers",
        sgemm.info.registers, sgemm.info.shared_size, sgemm.info.barriers
    );
    let t = Instant::now();
    gpu.launch(
        &sgemm,
        [nn.div_ceil(16), m.div_ceil(16), 1],
        [16, 16, 1],
        &[
            Arg::Ptr(ga.gpu_va),
            Arg::Ptr(gb.gpu_va),
            Arg::Ptr(gc.gpu_va),
            Arg::U32(m),
            Arg::U32(nn),
            Arg::U32(k),
            Arg::F32(alpha),
            Arg::F32(beta),
        ],
    )?;
    let dt = t.elapsed();
    let mut out = vec![0u8; (m * nn * 4) as usize];
    gpu.download(&gc, 0, &mut out)?;
    let gpu_c = bytes_to_f32s(&out);
    let mut max_err = 0f32;
    for r in 0..m as usize {
        for col in 0..nn as usize {
            let mut acc = 0f64;
            for kk in 0..k as usize {
                acc += ha[r * k as usize + kk] as f64 * hb[kk * nn as usize + col] as f64;
            }
            let want = (alpha as f64 * acc + beta as f64 * hc[r * nn as usize + col] as f64) as f32;
            max_err = max_err.max((gpu_c[r * nn as usize + col] - want).abs());
        }
    }
    let gflops = 2.0 * m as f64 * nn as f64 * k as f64 / dt.as_secs_f64() / 1e9;
    println!("sgemm {m}x{nn}x{k}: max abs error {max_err:e}, launch+wait {dt:?} ({gflops:.1} GFLOP/s incl. submit)");
    if max_err > 1e-3 {
        return Err(gpu_compute::Error::Launch("sgemm produced wrong results"));
    }

    for buf in [da, db, dc, ga, gb, gc] {
        gpu.free(buf)?;
    }
    println!("PASS: vecadd and sgemm correct on {}", gpu.info.name);
    Ok(())
}
