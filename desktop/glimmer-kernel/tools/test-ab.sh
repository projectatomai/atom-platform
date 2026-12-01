#!/usr/bin/env bash
# End-to-end A/B update test in QEMU (one VM, persistent UEFI variables,
# real resets). Builds:
#   chooser  = ab-boot            -> \EFI\BOOT\BOOTX64.EFI
#   slot A   = kernel that stages slot B once, then reboots
#   slot B   = good kernel (scenario "good") or a kernel that hangs ("hang"),
#              or an unsigned image under Secure Boot ("unsigned")
#   tools/test-ab.sh OUT good|hang|unsigned
# Passes when the serial log shows: good -> B blessed; hang -> watchdog
# resets, B's trial fails, A boots again; unsigned -> B refused, A boots.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
out="$(mkdir -p "$1" && cd "$1" && pwd)"
scenario="${2:-good}"
secs="${SECS:-420}"
cd "$here"
build() { # env... -> copies the loader efi to $1
  local dst="$1"; shift
  env "$@" tools/build.sh >/dev/null 2>"$out/build.log" || { cat "$out/build.log"; exit 1; }
  cp target/x86_64-unknown-uefi/release/glimmer-loader.efi "$dst"
}
build "$out/slot-a.efi" GLIMMER_TEST_STAGE=1
case "$scenario" in
  good|unsigned) build "$out/slot-b.efi" ;;
  hang) build "$out/slot-b.efi" GLIMMER_TEST_HANG=1 ;;
esac
tools/build.sh >/dev/null 2>&1 # leave a normal build behind
(cd ab-boot && cargo build --release -q)
chooser=ab-boot/target/x86_64-unknown-uefi/release/glimmer-ab-boot.efi
code=/usr/share/OVMF/OVMF_CODE_4M.fd; vars=/usr/share/OVMF/OVMF_VARS_4M.fd
cp "$chooser" "$out/chooser.efi"
if [ "$scenario" = unsigned ]; then
  openssl pkey -in /usr/share/ovmf/PkKek-1-snakeoil.key -passin pass:snakeoil -out "$out/sb.key"
  for f in chooser slot-a; do
    sbsign --key "$out/sb.key" --cert /usr/share/ovmf/PkKek-1-snakeoil.pem --output "$out/$f.signed" "$out/$f.efi" 2>/dev/null
    mv "$out/$f.signed" "$out/$f.efi"
  done
  code=/usr/share/OVMF/OVMF_CODE_4M.snakeoil.fd; vars=/usr/share/OVMF/OVMF_VARS_4M.snakeoil.fd
fi
img="$out/esp.img"
rm -f "$img"; truncate -s 64M "$img"; mkfs.vfat -F 32 -n GLIMMERESP "$img" >/dev/null
mmd -i "$img" ::/EFI ::/EFI/BOOT ::/EFI/GLIMMER
mcopy -i "$img" "$out/chooser.efi" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$img" "$out/slot-a.efi" ::/EFI/GLIMMER/slot-a.efi
mcopy -i "$img" "$out/slot-b.efi" ::/EFI/GLIMMER/slot-b.efi
cp "$vars" "$out/vars.fd"
rm -f "$out/serial.log"
accel=tcg; [ -w /dev/kvm ] && accel=kvm
qemu-system-x86_64 -machine q35,accel=$accel,smm=on -cpu max -m 2G -smp 2 \
  -global driver=cfi.pflash01,property=secure,value=on \
  -drive if=pflash,format=raw,readonly=on,file="$code" \
  -drive if=pflash,format=raw,file="$out/vars.fd" \
  -drive format=raw,file="$img" \
  -vga std -display none -serial file:"$out/serial.log" &
qpid=$!
want() {
  case "$scenario" in
    good) grep -q "slot B ran healthy" "$out/serial.log" ;;
    hang) grep -q "failed its trial" "$out/serial.log" && grep -q "running slot A" <(sed -n '/failed its trial/,$p' "$out/serial.log") ;;
    unsigned) grep -q "slot B .* refused" "$out/serial.log" && grep -q "running slot A" <(sed -n '/refused/,$p' "$out/serial.log") ;;
  esac
}
ok=0
for _ in $(seq "$secs"); do
  sleep 1
  if want 2>/dev/null; then ok=1; sleep 3; break; fi
done
kill $qpid 2>/dev/null; wait $qpid 2>/dev/null || true
grep -aE "glimmer-ab:|update:|watchdog:|boot complete|PANIC" "$out/serial.log" | sed 's/\x1b\[[0-9;]*[A-Za-z]//g'
if [ $ok = 1 ]; then echo "A/B test '$scenario': PASS"; else echo "A/B test '$scenario': FAIL"; exit 1; fi
