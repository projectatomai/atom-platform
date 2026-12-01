#!/usr/bin/env bash
# Build the kernel (ELF) and the loader that carries it (UEFI PE).
# Prints the path of the finished BOOTX64.EFI image.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
cd "$here"
cargo build --release -p glimmer-kernel --target x86_64-unknown-none >&2
kernel="$here/target/x86_64-unknown-none/release/glimmer-kernel"
GLIMMER_KERNEL_ELF="$kernel" cargo build --release -p glimmer-loader --target x86_64-unknown-uefi >&2
echo "$here/target/x86_64-unknown-uefi/release/glimmer-loader.efi"
