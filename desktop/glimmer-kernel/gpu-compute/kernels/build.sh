#!/bin/bash
# Rebuild the sm_89 cubins from the PTX in this directory.
# ptxas comes from NVIDIA's PyPI wheel (no GPU or CUDA install needed):
#   PTXAS=/path/to/ptxas ./build.sh     (use a given ptxas)
#   ./build.sh                          (downloads nvidia-cuda-nvcc-cu12 into ./.ptxas/)
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
cd "$HERE"
if [ -z "${PTXAS:-}" ]; then
  if [ ! -x .ptxas/bin/ptxas ]; then
    mkdir -p .ptxas/wheel
    python3 -m pip download --no-deps "nvidia-cuda-nvcc-cu12==${NVCC_WHEEL_VERSION:-12.9.86}" -d .ptxas/wheel
    python3 -I -c "import sys,zipfile,glob;z=zipfile.ZipFile(glob.glob('.ptxas/wheel/*.whl')[0]);open('.ptxas/bin_ptxas','wb').write(z.read('nvidia/cuda_nvcc/bin/ptxas'))"
    mkdir -p .ptxas/bin && mv .ptxas/bin_ptxas .ptxas/bin/ptxas && chmod +x .ptxas/bin/ptxas
  fi
  PTXAS=$HERE/.ptxas/bin/ptxas
fi
"$PTXAS" --version | tail -1
for k in vecadd sgemm; do
  "$PTXAS" -arch=sm_89 -O3 "$k.ptx" -o "$k.sm_89.cubin"
  echo "built $k.sm_89.cubin ($(wc -c < "$k.sm_89.cubin") bytes)"
done
