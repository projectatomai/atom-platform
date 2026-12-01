#!/usr/bin/env bash
# Fetches NVIDIA's GPU firmware for the pinned release (GSP images and
# ucodes) from Ubuntu's archive (nvidia-firmware-620-server, same files as
# NVIDIA's own installer) and lays it out as boot modules:
#   $NV_WORK/modules/nvidia/<version>/gsp_ga10x.bin ...
# Copy $NV_WORK/modules to \glimmer\modules\ on the ESP (tools/run-vm.sh
# does this when MODULES_DIR is set). Redistribution is allowed by NVIDIA's
# firmware license (see the package's copyright file, kept next to it).
set -euo pipefail
NV_VERSION="$(cat "$(dirname "$0")/../NVIDIA_VERSION")"
NV_WORK="${NV_WORK:-$HOME/.cache/glimmer-nvidia}"
DEB="nvidia-firmware-620-server-${NV_VERSION}_${NV_VERSION}-0ubuntu1_amd64.deb"
URL="http://archive.ubuntu.com/ubuntu/pool/multiverse/n/nvidia-graphics-drivers-620-server/$DEB"
SHA256="7aedececbf931c6dfe2283f9359169997f925b9539717d73effcb5c885e6550d"

dir="$NV_WORK/fw"
mkdir -p "$dir"
if [ ! -f "$dir/$DEB" ]; then
  curl -fsSL -o "$dir/$DEB.part" "$URL"
  mv "$dir/$DEB.part" "$dir/$DEB"
fi
echo "$SHA256  $dir/$DEB" | sha256sum -c --quiet - 2>/dev/null || \
  echo "$SHA256  $dir/$DEB" | shasum -a 256 -c --quiet -

rm -rf "$dir/x"
mkdir -p "$dir/x"
if command -v dpkg-deb >/dev/null; then
  dpkg-deb -x "$dir/$DEB" "$dir/x"
else
  (cd "$dir/x" && ar x "../$DEB" && tar xf data.tar.*)
fi
out="$NV_WORK/modules/nvidia/$NV_VERSION"
mkdir -p "$out"
cp "$dir/x/lib/firmware/nvidia/$NV_VERSION/"gsp_*.bin "$out/"
cp "$dir/x/usr/share/doc/"*/copyright "$out/LICENSE.firmware"
ls -la "$out"
