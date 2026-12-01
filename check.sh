#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
export PYTHONDONTWRITEBYTECODE=1
(cd mobile/aosp && bash -n scripts/install-product.sh && python3 -m unittest discover -s tests -v)
(cd platform/sync && python3 -m unittest -v && python3 demo.py)
(cd linux/glimmer && python3 -m unittest -v)
(cd platform/wallet && python3 -m unittest -v)
(cd desktop/glimmer-kernel && cargo build --release --quiet)
