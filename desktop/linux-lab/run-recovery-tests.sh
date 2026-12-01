#!/bin/bash
# Run every Secure Boot / recovery scenario in parallel VMs and print the evidence.
# Usage: run-recovery-tests.sh WORK_DIR   (after build-kiosk.sh)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(realpath "${1:?work dir}")"; cd "$work"
export MTOOLS_SKIP_CHECK=1 PATH="${SYSROOT:-$HOME/work/glimmer-boot-lab/sysroot}/usr/bin:$PATH"
echo "glimmer-lab $(cut -d' ' -f1,2 out/host_key.pub)" > out/known_hosts
declare -A stop=([good]="BOOT_BLESSED:1" [boot-failure]="HEALTH_OK:1" [ssh-failure]="HEALTH_OK:1" [unsigned]="")
declare -A secs=([good]=600 [boot-failure]=900 [ssh-failure]=1500 [unsigned]=240)
port=22320
for s in good boot-failure ssh-failure unsigned; do
  bash "$here/make-signed-disk.sh" . "$s" "out/disk-$s.img" >/dev/null
  rm -rf "runs/$s"; port=$((port + 1))
  python3 "$here/run-vm.py" "out/disk-$s.img" "runs/$s" "${secs[$s]}" --port "$port" \
    --ssh-key "$work/lab-maint" --known-hosts "$work/out/known_hosts" --stop-after "${stop[$s]}" > "runs-$s.out" 2>&1 &
done
wait
for s in good boot-failure ssh-failure unsigned; do
  echo "=== $s"
  grep -a -E "bootd: entry|HEALTH_|BOOT_BLESSED|BLESS_FAILED|TEST FAULT|Kernel panic - not|watchdog|Security Violation|Access Denied|Failed to start|Error loading" "runs/$s/serial.log" \
    | sed 's/\x1b\[[0-9;=]*[A-Za-z]//g' | head -20 || true
  echo "--- loader files afterwards:"; mdir -i "out/disk-$s.img@@1M" -b ::/EFI/Linux 2>/dev/null || true
  [[ -f "runs/$s/ssh.txt" ]] && { echo "--- ssh:"; cat "runs/$s/ssh.txt"; }
done
