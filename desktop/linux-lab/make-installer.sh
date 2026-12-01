#!/bin/bash
# Build the Glimmer installer from the kiosk image (run build-kiosk.sh first).
# The installed disk boots only vendor-signed code, so Secure Boot stays on with the
# keys already in the firmware: shim (Microsoft) -> GRUB (Canonical) -> kernel (Canonical);
# kernel modules are Canonical-signed and enforced. The initramfs itself is not signed.
# A/B kernel slots: GRUB reads /glimmer/grubenv; a trial slot gets two tries, then GRUB
# falls back to the known-good slot on its own.
# Usage: make-installer.sh WORK_DIR "INSTALLED_CMDLINE"
# Writes WORK_DIR/out/${OUT_NAME:-installer}/{vmlinuz,installer.initrd,esp/}
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(realpath "${1:?work dir}")"; cmdline="${2:?installed kernel command line}"
out="$work/out/${OUT_NAME:-installer}"; tmp="$(mktemp -d)"; trap 'rm -rf -- "$tmp"' EXIT
rm -rf "$out"; mkdir -p "$out"
dpkg-deb -x "$work"/extra2/shim-signed_*.deb "$tmp/shim"
dpkg-deb -x "$work"/extra2/grub-efi-amd64-signed_*.deb "$tmp/grub"
dpkg-deb -x "$work"/extra2/linux-image-6.8.0-142-generic_*.deb "$tmp/kernel"
kernel="$tmp/kernel/boot/vmlinuz-6.8.0-142-generic"

esp="$tmp/pl/payload/esp"
mkdir -p "$esp"/EFI/{BOOT,glimmer,ubuntu} "$esp"/glimmer/{a,b}
cp "$tmp/shim/usr/lib/shim/shimx64.efi.signed.latest" "$esp/EFI/BOOT/BOOTX64.EFI"
cp "$tmp/shim/usr/lib/shim/shimx64.efi.signed.latest" "$esp/EFI/glimmer/shimx64.efi"
for d in BOOT glimmer; do
  cp "$tmp/shim/usr/lib/shim/mmx64.efi" "$esp/EFI/$d/mmx64.efi"
  cp "$tmp/grub/usr/lib/grub/x86_64-efi-signed/grubx64.efi.signed" "$esp/EFI/$d/grubx64.efi"
done
cat > "$tmp/grub.cfg" <<'CFG'
set timeout=0
set default=0
search --no-floppy --set=root --file /glimmer/glimmer-esp.id
set slot_good=a
set trial_slot=
set trial_tries=0
set trial_failed=
if [ -s /glimmer/grubenv ]; then load_env -f /glimmer/grubenv slot_good trial_slot trial_tries trial_failed; fi
set slot=$slot_good
if [ -n "$trial_slot" ]; then
  if [ "$trial_tries" = "2" ]; then
    set trial_tries=1
    set slot=$trial_slot
  elif [ "$trial_tries" = "1" ]; then
    set trial_tries=0
    set slot=$trial_slot
  else
    set trial_failed=$trial_slot
    set trial_slot=
  fi
  save_env -f /glimmer/grubenv slot_good trial_slot trial_tries trial_failed
fi
export slot
menuentry "Glimmer" {
  linux /glimmer/$slot/vmlinuz @CMDLINE@ glimmer.slot=$slot
  initrd /glimmer/$slot/initrd
}
CFG
sed -i "s|@CMDLINE@|$cmdline|" "$tmp/grub.cfg"
for d in BOOT glimmer ubuntu; do cp "$tmp/grub.cfg" "$esp/EFI/$d/grub.cfg"; done
echo "Glimmer boot partition" > "$esp/glimmer/glimmer-esp.id"
python3 - "$esp/glimmer/grubenv" <<'PY'
import sys
body = "# GRUB Environment Block\nslot_good=a\ntrial_slot=\ntrial_tries=0\ntrial_failed=\n"
open(sys.argv[1], "w").write(body + "#" * (1024 - len(body)))
PY
cp "$kernel" "$esp/glimmer/a/vmlinuz"
cp "$work/out/initramfs.cpio.zst" "$esp/glimmer/a/initrd"

# Installer initrd = the Glimmer image + the payload as a second (uncompressed) archive.
: > "$tmp/owners"
python3 "$here/pack-tree.py" "$tmp/pl" "$tmp/owners" "$tmp/payload.cpio"
cp "$work/out/initramfs.cpio.zst" "$out/installer.initrd"
truncate -s %512 "$out/installer.initrd"   # zero padding between archives
cat "$tmp/payload.cpio" >> "$out/installer.initrd"
cp "$kernel" "$out/vmlinuz"; chmod 644 "$out/vmlinuz"
cp -a "$esp" "$out/esp"
(cd "$out" && sha256sum vmlinuz installer.initrd > SHA256SUMS && cat SHA256SUMS && du -sh installer.initrd esp)
