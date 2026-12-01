//! Generates one interrupt entry stub per vector (0..=255) and links the
//! kernel at its fixed address.
use std::fmt::Write;

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg=-T{dir}/linker.ld");
    println!("cargo:rerun-if-changed=linker.ld");
    // Vectors where the CPU pushes an error code.
    let err = [8, 10, 11, 12, 13, 14, 17, 21, 29, 30];
    let mut s = String::from(".section .text\n.balign 16\n.global isr_stubs\nisr_stubs:\n");
    for v in 0..256 {
        writeln!(s, ".balign 16").unwrap();
        if !err.contains(&v) {
            writeln!(s, "push 0").unwrap();
        }
        writeln!(s, "push {v}\njmp isr_common").unwrap();
    }
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(format!("{out}/isr.s"), s).unwrap();
    nvidia_core();
}

/// NVIDIA's resource manager and display cores (`libnvidia-core.a` from
/// nvidia-glue/tools/build-core.sh). Linked only when NVIDIA_CORE_DIR names
/// the directory holding it; then `cfg(nvidia_core)` turns on the code in
/// drivers/nvidia that starts the RM through nvidia-glue. Without it the
/// kernel builds and boots exactly as before.
fn nvidia_core() {
    println!("cargo:rustc-check-cfg=cfg(nvidia_core)");
    println!("cargo:rerun-if-env-changed=NVIDIA_CORE_DIR");
    let Ok(dir) = std::env::var("NVIDIA_CORE_DIR") else { return };
    if dir.is_empty() {
        return;
    }
    let lib = format!("{dir}/libnvidia-core.a");
    assert!(std::path::Path::new(&lib).exists(), "NVIDIA_CORE_DIR is set but {lib} does not exist");
    println!("cargo:rerun-if-changed={lib}");
    println!("cargo:rustc-cfg=nvidia_core");
    // Whole archive: the cores are two big objects and every part of them
    // is reached only through each other or through the glue's exports.
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=static:+whole-archive=nvidia-core");
}
