#!/bin/bash
# Fetch the open-gpu-kernel-modules headers probe.c needs (recursively, on demand)
# into $1 (default ./inc). Only raw.githubusercontent.com is used.
set -u
REL=${NV_RELEASE:-620.70.06}
B=https://raw.githubusercontent.com/NVIDIA/open-gpu-kernel-modules/$REL
OUT=${1:-inc}
HERE=$(cd "$(dirname "$0")" && pwd)
DIRS="src/common/sdk/nvidia/inc src/common/inc src/nvidia/arch/nvalloc/unix/include kernel-open/common/inc"
mkdir -p "$OUT"
# QMD layout header lives in open-gpu-doc, not in the kernel modules tree.
DOC=${NV_GPU_DOC_REV:-master}
[ -f "$OUT/clc6c0qmd.h" ] || curl -sf -o "$OUT/clc6c0qmd.h" "https://raw.githubusercontent.com/NVIDIA/open-gpu-doc/$DOC/classes/compute/clc6c0qmd.h" || { echo "cannot fetch clc6c0qmd.h"; exit 1; }
for i in $(seq 1 200); do
  out=$(gcc -std=gnu11 -fsyntax-only -I"$OUT" "$HERE/probe.c" 2>&1)
  miss=$(echo "$out" | grep -o "fatal error: [^:]*: No such file" | head -1 | sed 's/fatal error: //; s/: No such file//')
  if [ -z "$miss" ]; then echo "headers complete"; exit 0; fi
  incl=$(echo "$out" | grep "fatal error" | head -1 | cut -d: -f1)
  rel=$(dirname "${incl#$OUT/}")
  ok=0
  for pre in "" "$rel/"; do
    [ "$pre" = "./" ] && continue
    for d in $DIRS; do
      if curl -sf -o "$OUT/.tmp" "$B/$d/$pre$miss"; then
        mkdir -p "$OUT/$(dirname "$pre$miss")"; mv "$OUT/.tmp" "$OUT/$pre$miss"; echo "fetched $d/$pre$miss"; ok=1; break 2
      fi
    done
  done
  if [ $ok = 0 ]; then echo "cannot find $miss"; echo "$out" | head; exit 1; fi
done
