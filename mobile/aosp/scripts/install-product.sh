#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail
if [[ $# != 1 ]]; then
  printf 'Usage: %s /absolute/path/to/aosp\n' "$0" >&2
  exit 2
fi
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
root="$(cd "$1" && pwd -P)"
missing=false
for f in .repo/manifest.xml build/envsetup.sh device/google/cuttlefish/vsoc_x86_64_only/phone/aosp_cf.mk; do
  if [[ ! -f "$root/$f" ]]; then
    printf 'Expected synced AOSP source file missing: %s\n' "$f" >&2
    missing=true
  fi
done
if "$missing"; then exit 1; fi
# Reject symlinked destinations and never overwrite developer-maintained files.
for rel in device device/atom device/atom/cuttlefish; do
  if [[ -L "$root/$rel" ]]; then printf 'Refusing symlink: %s\n' "$rel" >&2; exit 1; fi
done
dest="$root/device/atom/cuttlefish"
for f in AndroidProducts.mk atom_cf_x86_64_phone.mk; do
  if [[ -L "$dest/$f" || ( -e "$dest/$f" && ! -f "$dest/$f" ) ]]; then
    printf 'Refusing unsuitable destination: %s\n' "$dest/$f" >&2; exit 1
  fi
  if [[ -f "$dest/$f" ]] && ! cmp -s "$here/device/atom/cuttlefish/$f" "$dest/$f"; then
    printf 'Refusing to overwrite modified file: %s\n' "$dest/$f" >&2; exit 1
  fi
done
mkdir -p "$dest"
for f in AndroidProducts.mk atom_cf_x86_64_phone.mk; do
  [[ -f "$dest/$f" ]] || (set -o noclobber; cat "$here/device/atom/cuttlefish/$f" > "$dest/$f")
done
printf 'Staged product: atom_cf_x86_64_phone-aosp_current-userdebug\n'
