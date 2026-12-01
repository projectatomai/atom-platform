#!/usr/bin/env bash
# Regenerates the Rust views of NVIDIA's C interface (struct layouts and
# function signatures) from the pinned open-gpu-kernel-modules source.
#   tools/gen-bindings.sh [NV_SRC]   (default: $NV_WORK/open-gpu-kernel-modules)
# Needs: bindgen (cargo install bindgen-cli) and libclang.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
NV_WORK="${NV_WORK:-$HOME/.cache/glimmer-nvidia}"
src="${1:-$NV_WORK/open-gpu-kernel-modules}"
rm_dir="$src/src/nvidia"
kms_dir="$src/src/nvidia-modeset"
common="$src/src/common"

port_defs=(-DNVRM -D_LANGUAGE_C -D__NO_CTYPE -DNV_LINUX -DPORT_IS_KERNEL_BUILD=1
  -DPORT_IS_CHECKED_BUILD=0 -DPORT_ATOMIC_64_BIT_SUPPORTED=1 -DLOCK_VAL_ENABLED=0
  -DPORT_MODULE_atomic=1 -DPORT_MODULE_core=1 -DPORT_MODULE_cpu=1 -DPORT_MODULE_crypto=1
  -DPORT_MODULE_debug=1 -DPORT_MODULE_memory=1 -DPORT_MODULE_safe=1 -DPORT_MODULE_string=1
  -DPORT_MODULE_sync=1 -DPORT_MODULE_thread=1 -DPORT_MODULE_time=1 -DPORT_MODULE_util=1
  -DPORT_MODULE_example=0 -DPORT_MODULE_mmio=0 -DRS_STANDALONE=0 -DRS_STANDALONE_TEST=0
  -DRS_COMPATABILITY_MODE=1 -DRS_PROVIDES_API_STATE=0 -DNV_CONTAINERS_NO_TEMPLATES)

rm_inc=()
while read -r p; do rm_inc+=("-I$rm_dir/${p//\$(SRC_COMMON)/../common}"); done \
  < <(grep -oE '^CFLAGS \+= -I \S+' "$rm_dir/Makefile" | awk '{print $4}' | grep -v MBEDTLS)
rm_inc+=("-I$rm_dir/generated")

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

cat > "$tmp/rm.h" <<'EOF'
#include "nvtypes.h"
#include "nvstatus.h"
#include "nv.h"
#include "os-interface.h"
#include "nv-caps.h"
#include "nv-ioctl.h"
#include "nv-ioctl-numbers.h"
#include "nv-reg.h"
EOF

common_args=(--use-core --no-layout-tests --no-doc-comments --default-enum-style consts
  --raw-line '#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code, clippy::all)]')

bindgen "$tmp/rm.h" "${common_args[@]}" \
  --allowlist-function '(os|nv|rm|nvidia)_.*|out_string' \
  --allowlist-type '(nv|nvidia|os)_.*|NV_STATUS|NvU.*|NvS.*|NvBool|NvHandle|NvP64' \
  --allowlist-var '(NV|OS|NVOS|NV_ESC|NV_DBG)_.*' \
  -o "$here/src/bindings.rs" -- \
  -include "$common/sdk/nvidia/inc/cpuopsys.h" "${rm_inc[@]}" "${port_defs[@]}" \
  --target=x86_64-unknown-linux-gnu -ffreestanding -w

cat > "$tmp/kms.h" <<'EOF'
#include "nvtypes.h"
#include "nvidia-modeset-os-interface.h"
#include "nvkms-kapi.h"
EOF

bindgen "$tmp/kms.h" "${common_args[@]}" \
  --allowlist-function 'nvkms_.*|nvKms.*' \
  --allowlist-type 'nvkms_.*|NvKms.*|NVKMS.*' \
  --allowlist-var 'NVKMS_.*' \
  -o "$here/src/kms/bindings.rs" -- \
  -I"$common/sdk/nvidia/inc" -I"$common/shared/inc" -I"$common/inc" \
  -I"$common/unix/common/inc" -I"$common/modeset" \
  -I"$kms_dir/os-interface/include" -I"$kms_dir/kapi/interface" -I"$kms_dir/interface" \
  -I"$kms_dir/include" -I"$rm_dir/arch/nvalloc/unix/include" \
  -D_LANGUAGE_C -D__NO_CTYPE -DNV_LINUX --target=x86_64-unknown-linux-gnu -ffreestanding -w

cat > "$tmp/uvm.h" <<'EOF'
#include "nvtypes.h"
#include "nvstatus.h"
#include "nv.h"
#include "nv_uvm_types.h"
#include "rm-gpu-ops.h"
EOF

# rm_gpu_ops_*: the RM's interface for the unified-memory layer (Linux's
# nvidia-uvm reaches it through nv_uvm_interface.c). rm-gpu-ops.h lives only
# in the Linux glue's tree.
bindgen "$tmp/uvm.h" "${common_args[@]}" \
  --allowlist-function 'rm_gpu_ops_.*' \
  --allowlist-type 'Uvm.*|uvm.*|nvgpu.*|gpu.*' \
  --allowlist-var 'UVM_.*' \
  --blocklist-type 'nvidia_stack_t' --raw-line 'pub type nvidia_stack_t = crate::bindings::nvidia_stack_t;' \
  -o "$here/src/uvm/bindings.rs" -- \
  -include "$common/sdk/nvidia/inc/cpuopsys.h" "${rm_inc[@]}" -I"$src/kernel-open/common/inc" "${port_defs[@]}" \
  --target=x86_64-unknown-linux-gnu -ffreestanding -w

echo "bindings: $(grep -c 'pub fn' "$here/src/bindings.rs") RM fns, $(grep -c 'pub fn' "$here/src/kms/bindings.rs") KMS fns, $(grep -c 'pub fn' "$here/src/uvm/bindings.rs") UVM fns"
