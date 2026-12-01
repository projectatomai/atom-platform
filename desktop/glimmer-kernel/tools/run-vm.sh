#!/usr/bin/env bash
# Boot the Glimmer kernel in QEMU with OVMF UEFI firmware.
#   tools/run-vm.sh OUT_DIR [secure|unsigned-secure|ms|ms-enrolled]
# Writes OUT_DIR/serial.log and OUT_DIR/screen.png. With "secure", the kernel
# is signed with OVMF's snakeoil test key and booted with Secure Boot enforcing.
# "ms" and "ms-enrolled" stand in for Gojira: firmware that trusts only
# Microsoft's keys, without and with our certificate appended to db. Both
# sign with the key in SB_KEY_DIR (default OUT_DIR/keys, via tools/sb-kit.sh).
# Optional env: SECS (boot timeout), NVME_IMG (raw image for the NVMe drive),
# NIC (e1000e|igb), NETDEV_OPTS (extra user-net options, e.g.
# hostfwd=tcp::5555-:80), EXTRA_QEMU (more qemu args), INPUT (monitor
# commands sent after boot, ';'-separated, e.g. "sendkey a;mouse_move 5 5"),
# AFTER (seconds to keep running after INPUT, before the screenshot).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
out="$(mkdir -p "$1" && cd "$1" && pwd)"
mode="${2:-plain}"
secs="${SECS:-25}"
efi="$("$here/tools/build.sh")"
rm -rf "$out/esp" && mkdir -p "$out/esp/EFI/BOOT"
if [ "$mode" = unsigned-secure ]; then
  cp "$efi" "$out/esp/EFI/BOOT/BOOTX64.EFI"
  code=/usr/share/OVMF/OVMF_CODE_4M.snakeoil.fd; vars=/usr/share/OVMF/OVMF_VARS_4M.snakeoil.fd
elif [ "$mode" = secure ]; then
  # Debian ships the snakeoil test key encrypted with the passphrase "snakeoil".
  openssl pkey -in /usr/share/ovmf/PkKek-1-snakeoil.key -passin pass:snakeoil -out "$out/sb.key"
  sbsign --key "$out/sb.key" --cert /usr/share/ovmf/PkKek-1-snakeoil.pem \
    --output "$out/esp/EFI/BOOT/BOOTX64.EFI" "$efi" >&2
  code=/usr/share/OVMF/OVMF_CODE_4M.snakeoil.fd; vars=/usr/share/OVMF/OVMF_VARS_4M.snakeoil.fd
elif [ "$mode" = ms ] || [ "$mode" = ms-enrolled ]; then
  keys="${SB_KEY_DIR:-$out/keys}"
  MODULES_DIR= "$here/tools/sb-kit.sh" "$keys" "$out/kit" >/dev/null
  cp "$out/kit/EFI/BOOT/BOOTX64.EFI" "$out/esp/EFI/BOOT/BOOTX64.EFI"
  code=/usr/share/OVMF/OVMF_CODE_4M.ms.fd; vars=/usr/share/OVMF/OVMF_VARS_4M.ms.fd
  if [ "$mode" = ms-enrolled ]; then
    # What the firmware setup screen's "append db" does.
    virt-fw-vars --input "$vars" --output "$out/vars-enrolled.fd" \
      --add-db 7d1e1a3c-8f2b-4c5e-9a61-676c696d6d72 "$out/kit/glimmer-db.cer" >/dev/null
    vars="$out/vars-enrolled.fd"
  fi
else
  cp "$efi" "$out/esp/EFI/BOOT/BOOTX64.EFI"
  code=/usr/share/OVMF/OVMF_CODE_4M.fd; vars=/usr/share/OVMF/OVMF_VARS_4M.fd
fi
cp "$vars" "$out/vars.fd"
[ -n "${NVME_IMG:-}" ] || truncate -s 1M "$out/nvme.img"
# Test module, standing in for NVIDIA GSP firmware.
mkdir -p "$out/esp/glimmer/modules/test/sub"
printf 'glimmer module test\n' > "$out/esp/glimmer/modules/test/sub/hello.txt"
# First user program: a static glibc Linux binary.
if command -v gcc >/dev/null; then
  mkdir -p "$out/esp/glimmer/modules/root/bin"
  gcc -static -O2 -pthread -o "$out/esp/glimmer/modules/root/bin/hello" "$here/tools/hello.c" >&2
fi
[ -n "${MODULES_DIR:-}" ] && cp -r "$MODULES_DIR"/. "$out/esp/glimmer/modules/"
rm -f "$out/serial.log" "$out/mon.sock"
accel=tcg; [ -w /dev/kvm ] && accel=kvm
qemu-system-x86_64 -machine q35,accel=$accel,smm=on -cpu ${CPU:-max} -m ${MEM:-2G} -smp ${SMP:-4} \
  -global driver=cfi.pflash01,property=secure,value=on \
  -drive if=pflash,format=raw,readonly=on,file="$code" \
  -drive if=pflash,format=raw,file="$out/vars.fd" \
  -drive format=raw,file=fat:rw:"$out/esp" \
  -device nvme,serial=GLIMMERTEST,drive=nv -drive if=none,id=nv,format=raw,file="${NVME_IMG:-$out/nvme.img}" \
  -device qemu-xhci,id=xhci -device usb-kbd,bus=xhci.0 -device usb-mouse,bus=xhci.0 \
  -netdev "user,id=n0${NETDEV_OPTS:+,$NETDEV_OPTS}" -device "${NIC:-e1000e},netdev=n0" ${EXTRA_QEMU:-} \
  -vga std -display none -serial file:"$out/serial.log" \
  -monitor unix:"$out/mon.sock",server,nowait -no-reboot &
qpid=$!
for _ in $(seq "$secs"); do
  sleep 1
  grep -q "boot complete\|PANIC\|TRAP" "$out/serial.log" 2>/dev/null && break
done
sleep 2
python3 - "$out" "${INPUT:-}" "${AFTER:-0}" <<'PY'
import socket, sys, time
out, inp, after = sys.argv[1], sys.argv[2], float(sys.argv[3])
s = socket.socket(socket.AF_UNIX); s.connect(f"{out}/mon.sock")
s.recv(4096)
for cmd in [c.strip() for c in inp.split(";") if c.strip()]:
    s.send((cmd + "\n").encode()); time.sleep(0.7)
time.sleep(after)
s.send(f"screendump {out}/screen.ppm\n".encode()); time.sleep(2)
s.send(b"quit\n"); time.sleep(0.5)
from PIL import Image
Image.open(f"{out}/screen.ppm").save(f"{out}/screen.png")
PY
wait $qpid 2>/dev/null || true
cat "$out/serial.log"
