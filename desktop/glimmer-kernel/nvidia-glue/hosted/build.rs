// Links NVIDIA's cores (built by tools/build-core.sh) into the test program.
fn main() {
    let work = std::env::var("NV_WORK")
        .unwrap_or_else(|_| format!("{}/.cache/glimmer-nvidia", std::env::var("HOME").unwrap()));
    let out = format!("{work}/out");
    println!("cargo:rerun-if-env-changed=NV_WORK");
    println!("cargo:rerun-if-changed={out}/libnvidia-core.a");
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static:+whole-archive=nvidia-core");
}
