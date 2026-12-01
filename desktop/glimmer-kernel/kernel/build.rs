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
}
