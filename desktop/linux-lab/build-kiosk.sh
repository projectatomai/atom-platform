#!/bin/bash
# Build the Glimmer kiosk initramfs: Rust PID 1, Xorg + the Glimmer app as an
# unprivileged session, dropbear for key-only maintenance SSH. No OS login.
# Usage: build-kiosk.sh WORK_DIR MAINT_PUBKEY
# WORK_DIR must hold debs/ (userland), extra/ (kernel modules, systemd-boot-efi)
# and public-library.json (offline snapshot). Writes WORK_DIR/out/.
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
# Merged /usr layout.
for d in bin sbin lib lib64; do
  if [[ -d "$root/$d" && ! -L "$root/$d" ]]; then mkdir -p "$root/usr/$d"; cp -a "$root/$d/." "$root/usr/$d/"; rm -rf "${root:?}/$d"; fi
  mkdir -p "$root/usr/$d"; ln -sfn "usr/$d" "$root/$d"
done
rm -rf "$root"/usr/share/{doc,man,info,lintian,bug,locale} "$root"/usr/lib/python3.12/{test,idlelib,ensurepip,lib2to3,pydoc_data} \
  "$root"/usr/lib/python3.12/tkinter/test "$root"/usr/bin/Xorg "$root"/usr/lib/xorg/Xorg.wrap "$root"/etc/X11/Xwrapper.config
find "$root" -name __pycache__ -prune -exec rm -rf {} +

# Signed kernel modules, decompressed (the kernel still checks the appended signature).
tmp="$(mktemp -d)"; trap 'rm -rf -- "$tmp"' EXIT
for deb in "$work"/extra/linux-modules-*.deb; do dpkg-deb -x "$deb" "$tmp/mods"; done
mkdir -p "$root/usr/lib/modules/$kver"
for m in psmouse i6300esb nls_iso8859-1; do
  zstd -qd "$(find "$tmp/mods" -name "$m.ko.zst" | head -1)" -o "$root/usr/lib/modules/$kver/$m.ko"
done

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

# Accounts: none for people. uid 1000 runs the screen, uid 1001 is SSH maintenance only.
cat > "$root/etc/passwd" <<'EOF'
root:x:0:0:root:/root:/usr/sbin/nologin
glimmer:x:1000:1000:Glimmer session:/run/glimmer/home:/usr/sbin/nologin
maint:x:1001:1001:Glimmer maintenance:/home/maint:/usr/libexec/glimmer-maint
updater:x:1002:1002:Glimmer release updater:/nonexistent:/usr/sbin/nologin
EOF
printf 'root:x:0:\ntty:x:5:\nglimmer:x:1000:\nmaint:x:1001:\nupdater:x:1002:\n' > "$root/etc/group"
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
printf 'no-port-forwarding,no-agent-forwarding,no-X11-forwarding %s\n' "$(cat "$pubkey")" > "$root/home/maint/.ssh/authorized_keys"
chmod 600 "$root/home/maint/.ssh/authorized_keys"
printf 'home/maint 1001 1001\n' > "$tmp/owners"

python3 "$here/pack-tree.py" "$root" "$tmp/owners" "$tmp/initramfs.cpio"
zstd -q -T0 -12 -f "$tmp/initramfs.cpio" -o "$out/initramfs.cpio.zst"
du -h "$out/initramfs.cpio.zst"
