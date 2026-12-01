fn main() {
    let k = std::env::var("GLIMMER_KERNEL_ELF").expect("set GLIMMER_KERNEL_ELF (use tools/build.sh)");
    println!("cargo:rerun-if-env-changed=GLIMMER_KERNEL_ELF");
    println!("cargo:rerun-if-changed={k}");
    println!("cargo:rustc-env=GLIMMER_KERNEL_ELF={k}");
}
