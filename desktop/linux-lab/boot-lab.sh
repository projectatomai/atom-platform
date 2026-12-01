#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
out="${1:?Pass a Linux output directory}"
kernel="${2:?Pass a local, verified x86-64 Linux kernel file}"
rustc="${RUSTC:-rustc}"
mkdir -p "$out"
"$rustc" --edition 2021 -C opt-level=z -C strip=symbols -C target-feature=+crt-static init.rs -o "$out/init"
if readelf -l "$out/init" | grep -q INTERP; then
  echo "Init links a dynamic interpreter"; exit 1
fi
python3 pack.py "$out/init" "$out/initramfs.cpio.gz"
gzip -dc "$out/initramfs.cpio.gz" | cpio -t --quiet > "$out/inventory.txt"
diff -u <(printf 'dev\ndev/console\ndev/null\ninit\n') "$out/inventory.txt"
out="$(realpath "$out")"; kernel="$(realpath "$kernel")"
accel=tcg
if test -r /dev/kvm && test -w /dev/kvm; then accel=kvm; fi
set +e
timeout 35s qemu-system-x86_64 -accel "$accel" -m 512 -smp 2 -nic none -nodefaults \
  -display none -monitor none -serial stdio -no-reboot -kernel "$kernel" \
  -initrd "$out/initramfs.cpio.gz" -append 'console=ttyS0 quiet rdinit=/init panic=1' \
  < <(sleep 7; printf 'help\nabout\n'; sleep 40) > "$out/serial.log" 2>&1
rc=$?
set -e
if [[ "$rc" != 0 && "$rc" != 124 ]]; then tail -20 "$out/serial.log"; exit "$rc"; fi
grep -q 'BOOT_OK: Rust session started; no OS login; unprivileged.' "$out/serial.log"
grep -q 'Commands: help, about. No system shell.' "$out/serial.log"
grep -q 'Linux kernel, Rust init. No accounts or network.' "$out/serial.log"
sha256sum "$out/initramfs.cpio.gz" "$kernel" > "$out/SHA256SUMS"
printf 'Verified offline virtual boot, unprivileged session, help/about and archive contents.\n'
