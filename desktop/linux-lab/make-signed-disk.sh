#!/bin/bash
# Build signed Glimmer UKIs and an A/B boot disk with systemd-boot boot counting.
# Usage: make-signed-disk.sh WORK_DIR SCENARIO OUTPUT.img
#   SCENARIO: good | boot-failure | ssh-failure | unsigned
# A (version 1) is the known-good image. B (version 2) is the trial candidate,
# named glimmer-2+2.efi so the loader gives it two tries before falling back to A.
# Lab signing key: OVMF's snakeoil key, trusted only by the matching test firmware.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(realpath "${1:?work dir}")"; scenario="${2:?scenario}"; image="${3:?output image}"
key="${SB_KEY:-/usr/share/ovmf/PkKek-1-snakeoil.key}"; cert="${SB_CERT:-/usr/share/ovmf/PkKek-1-snakeoil.pem}"
kernel="${KERNEL:-$HOME/work/glimmer-boot-lab/sysroot/boot/vmlinuz-6.8.0-142-generic}"
S="${SYSROOT:-$HOME/work/glimmer-boot-lab/sysroot}"
export MTOOLS_SKIP_CHECK=1 PATH="$S/usr/bin:$PATH"
out="$work/out"; tmp="$(mktemp -d)"; trap 'rm -rf -- "$tmp"' EXIT
dpkg-deb -x "$(ls "$work"/extra/systemd-boot-efi_*.deb)" "$tmp/sdboot"
efi="$tmp/sdboot/usr/lib/systemd/boot/efi"
base="console=ttyS0,115200 rdinit=/init panic=5 softlockup_panic=1 loglevel=4 vt.global_cursor_default=0"

uki() { # version, extra cmdline, output, sign?
  python3 "$here/make-uki.py" "$efi/linuxx64.efi.stub" "$kernel" "$out/initramfs.cpio.zst" "$base $2" "$1" "$tmp/raw.efi"
  if [[ "$4" == sign ]]; then sbsign --key "$key" --cert "$cert" --output "$3" "$tmp/raw.efi" >/dev/null; sbverify --cert "$cert" "$3" >/dev/null
  else cp "$tmp/raw.efi" "$3"; fi
}

mkdir -p "$tmp/esp/EFI/BOOT" "$tmp/esp/EFI/Linux" "$tmp/esp/loader"
sbsign --key "$key" --cert "$cert" --output "$tmp/esp/EFI/BOOT/BOOTX64.EFI" "$efi/systemd-bootx64.efi" >/dev/null
printf 'timeout 0\neditor no\nauto-entries no\nauto-firmware no\nconsole-mode keep\n' > "$tmp/esp/loader/loader.conf"
case "$scenario" in
  good)         uki 1 "" "$tmp/esp/EFI/Linux/glimmer-1.efi" sign; uki 2 "" "$tmp/esp/EFI/Linux/glimmer-2+2.efi" sign ;;
  boot-failure) uki 1 "" "$tmp/esp/EFI/Linux/glimmer-1.efi" sign; uki 2 "glimmer.test=panic" "$tmp/esp/EFI/Linux/glimmer-2+2.efi" sign ;;
  ssh-failure)  uki 1 "" "$tmp/esp/EFI/Linux/glimmer-1.efi" sign; uki 2 "glimmer.test=nossh" "$tmp/esp/EFI/Linux/glimmer-2+2.efi" sign ;;
  unsigned)     uki 2 "" "$tmp/esp/EFI/Linux/glimmer-2.efi" nosign ;;
  *) echo "unknown scenario"; exit 2 ;;
esac

mib=$(( $(du -sm "$tmp/esp" | cut -f1) * 13 / 10 + 64 ))
mkfs.vfat -C -F 32 -n GLIMMERESP "$tmp/esp.fat" $((mib * 1024)) >/dev/null
for d in EFI EFI/BOOT EFI/Linux loader; do mmd -i "$tmp/esp.fat" "::/$d"; done
for f in EFI/BOOT/BOOTX64.EFI loader/loader.conf $(cd "$tmp/esp" && ls EFI/Linux/*.efi); do mcopy -i "$tmp/esp.fat" "$tmp/esp/$f" "::/$f"; done
# Persistent data partition for app releases (ext4, root-owned; PID 1 sets per-service owners).
mkfs.ext4 -q -F -L glimmer-data -E root_owner=0:0 "$tmp/data.ext4" 64M
rm -f "$image"; truncate -s $(( (mib + 64 + 3) * 1024 * 1024 )) "$image"
printf 'label: gpt\nstart=2048, size=%sMiB, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="ESP"\nsize=64MiB, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name="glimmer-data"\n' "$mib" | sfdisk -q "$image"
dd if="$tmp/esp.fat" of="$image" bs=1M seek=1 conv=notrunc status=none
dd if="$tmp/data.ext4" of="$image" bs=1M seek=$((1 + mib)) conv=notrunc status=none
mdir -i "$image@@1M" -b ::/EFI/Linux
