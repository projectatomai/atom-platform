#!/bin/bash
set -euo pipefail
kernel=$(realpath "${1:?Kernel file required}")
initrd=$(realpath "${2:?Verified initramfs required}")
output="${3:?New ISO file path required}"
test -r "$kernel" && test -r "$initrd"
[[ "$output" == *.iso && ! -e "$output" ]]
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/media/boot/grub"
install -m 644 "$kernel" "$work/media/boot/vmlinuz"
install -m 644 "$initrd" "$work/media/boot/lab.cpio.gz"
cat > "$work/media/boot/grub/grub.cfg" <<'GRUB'
serial --unit=0 --speed=115200
terminal_output console serial
set timeout=2
set default=0
menuentry "Glimmer Lab (offline, no disk writes)" {
  linux /boot/vmlinuz quiet console=tty0 console=ttyS0,115200 rdinit=/init panic=0
  initrd /boot/lab.cpio.gz
}
menuentry "Glimmer Lab (local display and keyboard)" {
  linux /boot/vmlinuz quiet console=tty0 rdinit=/init panic=0
  initrd /boot/lab.cpio.gz
}
GRUB
grub-mkrescue -o "$work/live.iso" "$work/media"
install -m 600 "$work/live.iso" "$output"
sha256sum "$output" > "$output.sha256"
xorriso -indev "$output" -report_el_torito plain 2>&1 | grep -E 'El Torito boot img.*(BIOS|UEFI)'
