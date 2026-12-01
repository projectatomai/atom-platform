#!/usr/bin/env bash
# Make the USB kit that boots our kernel on a PC whose firmware enforces
# Secure Boot (Gojira):
#   tools/sb-kit.sh KEY_DIR OUT_DIR
# KEY_DIR holds our Secure Boot signing key. It is created on first use
# (glimmer-db.key, glimmer-db.crt) and must stay private and out of git;
# keep it on the Expand drive. OUT_DIR gets, ready to copy to a FAT USB stick:
#   EFI/BOOT/BOOTX64.EFI   loader + kernel, signed with our key
#   glimmer/modules/...    firmware files (MODULES_DIR is copied in)
#   glimmer-db.cer         our certificate (DER) to append to the firmware db
# Enrolling: firmware setup > Secure Boot > Key Management > db > Append
# (or "Enroll from file") > pick glimmer-db.cer on the stick. Keep the
# Microsoft keys, so the installed Linux Glimmer keeps booting. No password
# or MOK step is involved.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
keys="${1:?usage: sb-kit.sh KEY_DIR OUT_DIR}"
out="${2:?usage: sb-kit.sh KEY_DIR OUT_DIR}"
mkdir -p "$keys" "$out/EFI/BOOT"
chmod 700 "$keys"
if [ ! -f "$keys/glimmer-db.key" ]; then
  # RSA-2048 / SHA-256: what every UEFI firmware accepts in db.
  openssl req -new -x509 -newkey rsa:2048 -sha256 -nodes -days 7300 \
    -subj "/CN=Glimmer Secure Boot db/" \
    -keyout "$keys/glimmer-db.key" -out "$keys/glimmer-db.crt" 2>/dev/null
  chmod 600 "$keys/glimmer-db.key"
  echo "sb-kit: new signing key in $keys" >&2
fi
efi="$("$here/tools/build.sh")"
sbsign --key "$keys/glimmer-db.key" --cert "$keys/glimmer-db.crt" \
  --output "$out/EFI/BOOT/BOOTX64.EFI" "$efi" >&2
openssl x509 -in "$keys/glimmer-db.crt" -outform DER -out "$out/glimmer-db.cer"
mkdir -p "$out/glimmer/modules"
[ -n "${MODULES_DIR:-}" ] && cp -r "$MODULES_DIR"/. "$out/glimmer/modules/"
sbverify --cert "$keys/glimmer-db.crt" "$out/EFI/BOOT/BOOTX64.EFI" >&2
echo "$out"
