#!/usr/bin/env bash
# Boot the Glimmer kernel in QEMU and drive the interface with real PS/2
# keyboard and mouse input through the QEMU monitor, saving a screenshot
# after each step.
#   tools/ui-vm.sh OUT_DIR [usb]
# With "usb", a USB keyboard and mouse (xHCI) are attached and receive the input.
# Needs qemu-system-x86_64 and OVMF (Debian/Ubuntu: qemu-system-x86 ovmf).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
kernel="$here/../glimmer-kernel"
out="$(mkdir -p "$1" && cd "$1" && pwd)"
efi="$("$kernel/tools/build.sh")"
rm -rf "$out/esp" && mkdir -p "$out/esp/EFI/BOOT"
cp "$efi" "$out/esp/EFI/BOOT/BOOTX64.EFI"
cp /usr/share/OVMF/OVMF_VARS_4M.fd "$out/vars.fd"
rm -f "$out/serial.log" "$out/mon.sock" "$out"/*.png
accel=tcg; [ -w /dev/kvm ] && accel=kvm
usb=(); [ "${2:-}" = usb ] && usb=(-device qemu-xhci -device usb-kbd -device usb-mouse)
# QEMU sends monitor key presses and mouse moves to the newest device, so
# without "usb" this exercises the PS/2 path and with it the USB path.
qemu-system-x86_64 -machine q35,accel=$accel -cpu max -m 2G -smp 2 -rtc base=utc \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd \
  -drive if=pflash,format=raw,file="$out/vars.fd" \
  -drive format=raw,file=fat:rw:"$out/esp" \
  "${usb[@]}" -vga std -display none -serial file:"$out/serial.log" \
  -monitor unix:"$out/mon.sock",server,nowait -no-reboot &
qpid=$!
for _ in $(seq 60); do
  sleep 1
  grep -q "boot complete\|PANIC\|TRAP" "$out/serial.log" 2>/dev/null && break
done
sleep 3
python3 - "$out" <<'PY'
import socket, sys, time
from PIL import Image
out = sys.argv[1]
s = socket.socket(socket.AF_UNIX); s.connect(f"{out}/mon.sock"); s.recv(4096)
n = [0]
def mon(c, wait=0.15):
    s.send((c + "\n").encode()); time.sleep(wait)
    try: s.recv(65536)
    except Exception: pass
def shot(name, wait=2.5):
    time.sleep(wait)
    n[0] += 1
    p = f"{out}/{n[0]:02d}-{name}"
    mon(f"screendump {p}.ppm", 1.5)
    Image.open(p + ".ppm").save(p + ".png")
s.settimeout(0.3)
def key(k): mon(f"sendkey {k}", 0.12)
def typ(t):
    m = {" ": "spc", "'": "apostrophe", ".": "dot", ",": "comma"}
    for ch in t:
        if ch.isupper(): key("shift-" + ch.lower())
        else: key(m.get(ch, ch))
def move(dx, dy):
    # PS/2 packets carry at most 255 per axis; QEMU splits, but keep steps small.
    while dx or dy:
        sx = max(-100, min(100, dx)); sy = max(-100, min(100, dy))
        mon(f"mouse_move {sx} {sy}", 0.05); dx -= sx; dy -= sy
def click():
    mon("mouse_button 1", 0.15); mon("mouse_button 0", 0.2)
shot("today", 1)
# Pointer: the cursor starts mid-screen. Home it to the top-left, then move.
move(-3000, -3000)
move(160, 218); shot("hover-community", 2)
click(); shot("community")
mon("mouse_button 0")
key("3")  # Coach via the keyboard
time.sleep(1.5)
typ("I feel overwhelmed"); key("ret"); shot("coach")
key("esc"); key("5"); shot("plan")
move(270, -177)  # to the + button in the toolbar
click(); shot("log-moment")
typ("Walked to the library"); key("ret"); shot("after-log")
key("f2"); shot("boot-log", 1.5)
key("n"); shot("boot-log-nvidia", 1.5)
key("f2"); shot("log-closed", 1)
mon("quit")
PY
wait $qpid 2>/dev/null || true
grep -E "ui:|boot complete|PANIC|TRAP" "$out/serial.log"
