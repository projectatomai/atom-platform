#!/bin/bash
# Gojira only. Boots the Glimmer installer once, on the next restart. Run with sudo.
# The installer erases ONLY the NVMe disk with serial 24456N802828 (WD_BLACK SN850X
# 8000GB, which holds Windows and Ubuntu) and installs Glimmer there. The Music, Games
# and Photos drives are never opened for writing. Secure Boot stays on.
# Usage: sudo bash stage-gojira-install.sh /home/brad/work/glimmer-boot-lab/kiosk/out/installer-gojira
set -euo pipefail
src="$(realpath "${1:?installer directory}")"
serial=24456N802828; model=8000GB
[[ $EUID -eq 0 ]] || { echo "Run with sudo."; exit 1; }
mokutil --sb-state | grep -q "SecureBoot enabled" || { echo "Secure Boot is not enabled; stopping."; exit 1; }
hits=0
for d in /sys/block/nvme*n1; do
  s="$(tr -d ' ' < "$d/device/serial")"; m="$(cat "$d/device/model")"
  if [[ "$s" == "$serial" && "$m" == *"$model"* ]]; then echo "TARGET:    ${d##*/}  $m  $s"; hits=$((hits + 1))
  else echo "untouched: ${d##*/}  $m  $s"; fi
done
[[ $hits -eq 1 ]] || { echo "Expected exactly one target disk; stopping."; exit 1; }
(cd "$src" && sha256sum -c SHA256SUMS)
install -d /boot/glimmer-install
install -m 644 "$src/vmlinuz" "$src/installer.initrd" /boot/glimmer-install/
cat > /boot/grub/custom.cfg <<CFG
menuentry "Glimmer installer" {
  search --no-floppy --set=root --file /boot/glimmer-install/vmlinuz
  linux /boot/glimmer-install/vmlinuz console=tty0 rdinit=/init panic=5 loglevel=4 glimmer.mode=install glimmer.install.serial=$serial glimmer.install.model=$model glimmer.net=10.21.21.8/24,10.21.21.1 glimmer.dns=10.21.21.5
  initrd /boot/glimmer-install/installer.initrd
}
CFG
grub-reboot "Glimmer installer"
grub-editenv list
echo "Restarting into the Glimmer installer in 15 seconds. Press Ctrl-C to cancel."
sleep 15
systemctl reboot
