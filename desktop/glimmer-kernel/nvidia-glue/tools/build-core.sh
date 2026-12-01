#!/usr/bin/env bash
# Fetches NVIDIA's open GPU kernel modules at the pinned release and builds the
# two OS-agnostic cores we link into the Glimmer kernel:
#   nv-kernel.o          resource manager (RM), talks to the GPU and its GSP
#   nv-modeset-kernel.o  display core (NVKMS)
# Then packs them, plus the glue's C-free pieces, into $NV_WORK/out/.
#
# The objects are large (about 20 MB), so they are rebuilt, not committed.
# On Brad's Mac set NV_WORK=/Volumes/Expand/glimmer-nvidia.
set -euo pipefail
NV_VERSION="$(cat "$(dirname "$0")/../NVIDIA_VERSION")"
NV_WORK="${NV_WORK:-$HOME/.cache/glimmer-nvidia}"
src="$NV_WORK/open-gpu-kernel-modules"
out="$NV_WORK/out"
jobs="${JOBS:-$(nproc 2>/dev/null || sysctl -n hw.ncpu)}"

mkdir -p "$NV_WORK" "$out"
if [ ! -d "$src/.git" ] && [ ! -e "$src/src" ]; then
  git clone --depth 1 --branch "$NV_VERSION" \
    https://github.com/NVIDIA/open-gpu-kernel-modules "$src"
fi
have="$(git -C "$src" describe --tags 2>/dev/null || echo unknown)"
if [ "$have" != "$NV_VERSION" ]; then
  echo "error: $src is $have, expected $NV_VERSION" >&2
  exit 1
fi

# The cores must be built as for Linux/x86_64 (TARGET_OS only picks NV_LINUX
# defines, the cores contain no Linux headers).
make -C "$src/src/nvidia" -j"$jobs" TARGET_OS=Linux TARGET_ARCH=x86_64 >/dev/null
make -C "$src/src/nvidia-modeset" -j"$jobs" TARGET_OS=Linux TARGET_ARCH=x86_64 >/dev/null

cp "$src/src/nvidia/_out/Linux_x86_64/nv-kernel.o" "$out/"
# Both cores carry a private copy of nvstatusToString; keep the display
# core's copy local so the two link into one kernel.
"${OBJCOPY:-objcopy}" --localize-symbol=nvstatusToString \
  "$src/src/nvidia-modeset/_out/Linux_x86_64/nv-modeset-kernel.o" "$out/nv-modeset-kernel.o"
rm -f "$out/libnvidia-core.a"
ar rcs "$out/libnvidia-core.a" "$out/nv-kernel.o" "$out/nv-modeset-kernel.o"

# Keep the measured import lists honest.
nm -u "$out/nv-kernel.o" | awk '{print $2}' | sort > "$out/rm-imports.txt"
nm -u "$out/nv-modeset-kernel.o" | awk '{print $2}' | sort > "$out/kms-imports.txt"
echo "built $NV_VERSION: $(wc -l < "$out/rm-imports.txt") RM imports, $(wc -l < "$out/kms-imports.txt") KMS imports -> $out"
