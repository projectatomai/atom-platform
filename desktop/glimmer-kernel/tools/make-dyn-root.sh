#!/bin/sh
# Build a MODULES_DIR holding a dynamically linked glibc test program and
# the host's ld-linux + libraries, for the linux-abi dynamic-loading test:
#   MODULES_DIR=$(tools/make-dyn-root.sh /tmp/dynroot) tools/run-vm.sh OUT
# Expect "hello from dlopen'd libm: 1.414214" and exit 0 in serial.log.
set -eu
dir=${1:?usage: make-dyn-root.sh DIR}
here=$(cd "$(dirname "$0")/.." && pwd)
root="$dir/root"
mkdir -p "$root/bin" "$root/lib64" "$root/lib/x86_64-linux-gnu"
gcc -O2 -pthread -o "$root/bin/hello-dyn" "$here/tools/hello-dyn.c" -ldl >&2
for lib in $(ldd "$root/bin/hello-dyn" | awk '/=>/ {print $3} /ld-linux/ {print $1}') \
           /lib/x86_64-linux-gnu/libm.so.6; do
  case "$lib" in
    */ld-linux-x86-64.so.2) cp -L "$lib" "$root/lib64/ld-linux-x86-64.so.2"
                            cp -L "$lib" "$root/lib/x86_64-linux-gnu/" ;;
    /*) cp -L "$lib" "$root/lib/x86_64-linux-gnu/" ;;
  esac
done
echo "$dir"
