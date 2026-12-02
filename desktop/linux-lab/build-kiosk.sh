#!/bin/bash
# Build the Glimmer kiosk initramfs: Rust PID 1, Xorg + the Glimmer app as an
# unprivileged session, dropbear for key-only maintenance SSH. No OS login.
# Usage: build-kiosk.sh WORK_DIR MAINT_PUBKEY
# WORK_DIR must hold debs/ (userland), extra/ (kernel modules), extra2/ (installer
# tools, NVIDIA driver) and public-library.json (offline snapshot). Writes WORK_DIR/out/.
# MAINT_PUBKEY may hold several keys, one per line.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
work="$(realpath "${1:?work dir}")"
pubkey="$(realpath "${2:?maintenance public key}")"
kver=6.8.0-142-generic
out="$work/out"; root="$work/rootfs"
mkdir -p "$out"
rm -rf "$root"; mkdir -p "$root"

for deb in "$work"/debs/*.deb; do dpkg-deb -x "$deb" "$root"; done
# Installer tools (sfdisk, mkfs.fat, mkfs.ext4, efibootmgr) and their libraries.
for deb in "$work"/extra2/{fdisk,libfdisk1,libsmartcols1,dosfstools,e2fsprogs,libext2fs2t64,libcom-err2,libss2,efibootmgr,libefiboot1t64,libefivar1t64}_*.deb; do
  dpkg-deb -x "$deb" "$root"
done
# Merged /usr layout.
for d in bin sbin lib lib64; do
  if [[ -d "$root/$d" && ! -L "$root/$d" ]]; then mkdir -p "$root/usr/$d"; cp -a "$root/$d/." "$root/usr/$d/"; rm -rf "${root:?}/$d"; fi
  mkdir -p "$root/usr/$d"; ln -sfn "usr/$d" "$root/$d"
done
rm -rf "$root"/usr/share/{doc,man,info,lintian,bug,locale} "$root"/usr/lib/python3.12/{test,idlelib,ensurepip,lib2to3,pydoc_data} \
  "$root"/usr/lib/python3.12/tkinter/test "$root"/usr/bin/Xorg "$root"/usr/lib/xorg/Xorg.wrap "$root"/etc/X11/Xwrapper.config
find "$root" -name __pycache__ -prune -exec rm -rf {} +

# Canonical-signed kernel modules, decompressed (the kernel still checks the appended
# signature under Secure Boot lockdown), listed in dependency order for PID 1.
tmp="$(mktemp -d)"; trap 'rm -rf -- "$tmp"' EXIT
for deb in "$work"/extra/linux-modules-*.deb "$work"/extra2/linux-modules-nvidia-*.deb; do dpkg-deb -x "$deb" "$tmp/mods"; done
find "$tmp/mods" -name '*.ko.zst' -exec zstd -q -d --rm {} \;
/usr/sbin/depmod -b "$tmp/mods" "$kver"
mkdir -p "$root/usr/lib/modules/$kver" "$root/etc/glimmer"
: > "$root/etc/glimmer/modules"
# VM devices, then Gojira's: Intel NIC, NVMe, USB input, Intel watchdog, RTX 4090.
for m in psmouse i6300esb nls_iso8859-1 igc nvme xhci-pci usbhid hid-generic iTCO_wdt nvidia nvidia-modeset nvidia-uvm; do
  /usr/sbin/modprobe -d "$tmp/mods" -S "$kver" --show-depends "$m" | awk '$1=="insmod"{print $2}'
done | awk '!seen[$0]++' | while read -r ko; do
  install -m 644 "$ko" "$root/usr/lib/modules/$kver/"
  basename "$ko" >> "$root/etc/glimmer/modules"
done
echo "modules: $(tr '\n' ' ' < "$root/etc/glimmer/modules")"
# NVIDIA: GSP firmware for Ampere/Ada, nvidia-smi and NVML only (no CUDA userspace yet).
dpkg-deb -x "$work"/extra2/nvidia-firmware-595-*.deb "$tmp/nvfw"
mkdir -p "$root/usr/lib/firmware/nvidia/595.91.07"
install -m 644 "$tmp/nvfw/lib/firmware/nvidia/595.91.07/gsp_ga10x.bin" "$root/usr/lib/firmware/nvidia/595.91.07/"
dpkg-deb -x "$work"/extra2/nvidia-utils-595_*.deb "$tmp/nvu"; dpkg-deb -x "$work"/extra2/libnvidia-compute-595_*.deb "$tmp/nvc"
install -m 755 "$tmp/nvu/usr/bin/nvidia-smi" "$root/usr/bin/"
cp -a "$tmp/nvc/usr/lib/x86_64-linux-gnu/"libnvidia-ml.so* "$root/usr/lib/x86_64-linux-gnu/"

# Glimmer: init, maintenance shell, app and offline snapshot.
S="${SYSROOT:-$HOME/work/glimmer-boot-lab/sysroot}"
LD_LIBRARY_PATH="$S/usr/lib/x86_64-linux-gnu:$S/usr/lib" "$S/usr/bin/rustc" --edition 2021 -O -C strip=symbols \
  -C target-feature=+crt-static "$here/glimmer-init.rs" -o "$root/init"
if readelf -l "$root/init" | grep -q INTERP; then echo "init must be static"; exit 1; fi
mkdir -p "$root/usr/libexec" "$root/opt/glimmer" "$root/usr/share/glimmer"
ln -s /init "$root/usr/libexec/glimmer-maint"
ln -sfn /init "$root/usr/bin/sh"  # keymap-only shim, not a shell
install -m 644 "$repo/linux/glimmer/app.py" "$repo/linux/glimmer/library.py" "$root/opt/glimmer/"
install -m 644 "$work/public-library.json" "$root/usr/share/glimmer/public-library.json"
# Optional one-shot GPU compute probe (static binary; run by PID 1's gpucheck service).
if [[ -f "$work/vecadd_linux" ]]; then install -m 755 "$work/vecadd_linux" "$root/usr/libexec/vecadd_linux"; fi

# Accounts: none for people. uid 1000 runs the screen, uid 1001 is SSH maintenance only.
cat > "$root/etc/passwd" <<'EOF'
root:x:0:0:root:/root:/usr/sbin/nologin
glimmer:x:1000:1000:Glimmer session:/run/glimmer/home:/usr/sbin/nologin
maint:x:1001:1001:Glimmer maintenance:/home/maint:/usr/libexec/glimmer-maint
updater:x:1002:1002:Glimmer release updater:/nonexistent:/usr/sbin/nologin
gpuprobe:x:1005:1004:Glimmer GPU probe:/nonexistent:/usr/sbin/nologin
EOF
printf 'root:x:0:\ntty:x:5:\nglimmer:x:1000:\nmaint:x:1001:\nupdater:x:1002:\ngpu:x:1004:maint,glimmer\n' > "$root/etc/group"
# Trust root for app updates: the release controller's public key, inside the signed image.
mkdir -p "$root/etc/glimmer"
openssl pkey -in "$work/keys/release-controller.key" -pubout -out "$root/etc/glimmer/release-pub.pem"
printf '/usr/libexec/glimmer-maint\n' > "$root/etc/shells"
printf 'passwd: files\ngroup: files\nshadow: files\nhosts: files dns\n' > "$root/etc/nsswitch.conf"
printf '127.0.0.1 localhost glimmer\n' > "$root/etc/hosts"
printf 'nameserver 10.0.2.3\n' > "$root/etc/resolv.conf"
printf 'NAME=Glimmer\nID=glimmer\nPRETTY_NAME="Glimmer (lab)"\n' > "$root/etc/os-release"
mkdir -p "$root/etc/dropbear" "$root/home/maint/.ssh" "$root/proc" "$root/sys" "$root/run" "$root/tmp" "$root/root"
chmod 700 "$root/home/maint" "$root/home/maint/.ssh" "$root/root"
if [[ ! -f "$out/dropbear_ed25519_host_key" ]]; then
  LD_LIBRARY_PATH="$root/usr/lib/x86_64-linux-gnu" "$root/usr/bin/dropbearkey" -t ed25519 -f "$out/dropbear_ed25519_host_key" >/dev/null
fi
LD_LIBRARY_PATH="$root/usr/lib/x86_64-linux-gnu" "$root/usr/bin/dropbearkey" -y -f "$out/dropbear_ed25519_host_key" | grep '^ssh-ed25519' > "$out/host_key.pub"
install -m 600 "$out/dropbear_ed25519_host_key" "$root/etc/dropbear/"
grep '^ssh-' "$pubkey" | sed 's/^/no-port-forwarding,no-agent-forwarding,no-X11-forwarding /' > "$root/home/maint/.ssh/authorized_keys"
chmod 600 "$root/home/maint/.ssh/authorized_keys"
printf 'home/maint 1001 1001\n' > "$tmp/owners"

python3 "$here/pack-tree.py" "$root" "$tmp/owners" "$tmp/initramfs.cpio"
zstd -q -T0 -12 -f "$tmp/initramfs.cpio" -o "$out/initramfs.cpio.zst"
du -h "$out/initramfs.cpio.zst"
