#!/bin/bash
# End-to-end live app update test in a Secure Boot VM, without rebooting it.
#   build 2: controller-tested, signed, promoted -> on screen with no reboot
#   build 3: agent commit that passes unit tests but breaks the UI -> device rolls back
#   replayed build 2 and a tampered bundle -> rejected
# Usage: live-update-test.sh WORK_DIR REPO   (after build-kiosk.sh)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(realpath "${1:?work dir}")"; repo="$(realpath "${2:?repo}")"; cd "$work"
run="$work/runs/live-update"; port=22340
rm -rf "$run"; mkdir -p "$run"
bash "$here/make-signed-disk.sh" . good out/disk-live.img >/dev/null
python3 "$here/run-vm.py" out/disk-live.img "$run" 2400 --port "$port" > "$run/runner.out" 2>&1 &
vm=$!
screendump() {
  python3 -c "
import importlib.util,sys
s=importlib.util.spec_from_file_location('rv','$here/run-vm.py'); m=importlib.util.module_from_spec(s); s.loader.exec_module(m)
from pathlib import Path; import time
r=Path('$run'); m.monitor(r/'monitor.sock', f'screendump {r}/$1.ppm'); time.sleep(2)
m.ppm_to_png(r/'$1.ppm', r/'$1.png'); (r/'$1.ppm').unlink()"
}
until grep -aq "HEALTH_OK" "$run/serial.log" 2>/dev/null; do sleep 5; done
sleep 15; screendump 1-before
C="python3 $here/release-controller.py"
common=(--port "$port" --ssh-key "$work/lab-maint" --known-hosts "$work/out/known_hosts" --ledger "$run/ledger.jsonl")

# Build 2: the current commit.
$C promote "$repo" "$(git -C "$repo" rev-parse HEAD)" 2 --key "$work/keys/release-controller.key" --out "$run" "${common[@]}"
sleep 5; screendump 2-after-build-2

# Build 3: the agent's isolated worktree commit. Unit tests pass; the UI crashes at start.
wt="$(mktemp -d)/agent"; git -C "$repo" worktree add -q -b agent/canary-fault-test "$wt" HEAD
python3 - "$wt/linux/glimmer/app.py" <<'PY'
import sys; from pathlib import Path
p = Path(sys.argv[1]); s = p.read_text()
s = s.replace('    window.columnconfigure(0, weight=1)\n', '    raise RuntimeError("canary fault: broken UI build")\n    window.columnconfigure(0, weight=1)\n', 1)
p.write_text(s)
PY
(cd "$wt/linux/glimmer" && python3 -m unittest -q 2>&1 | tail -1)
git -C "$wt" -c user.name=agent -c user.email=agent@localhost commit -qam "Agent proposal: UI change (fault-injected test)"
$C promote "$repo" "$(git -C "$wt" rev-parse HEAD)" 3 --key "$work/keys/release-controller.key" --out "$run" "${common[@]}"
sleep 5; screendump 3-after-bad-build-3
git -C "$repo" worktree remove --force "$wt"; git -C "$repo" branch -D agent/canary-fault-test >/dev/null

# Replay and tamper.
$C replay "$run/glimmer-app-2.bundle" "${common[@]}"
python3 -c "
from pathlib import Path; b=bytearray(Path('$run/glimmer-app-2.bundle').read_bytes()); b[600]^=1
Path('$run/glimmer-app-9.bundle').write_bytes(bytes(b))"
$C replay "$run/glimmer-app-9.bundle" "${common[@]}"
ssh -p "$port" -i "$work/lab-maint" -o BatchMode=yes -o UserKnownHostsFile="$work/out/known_hosts" -o HostKeyAlias=glimmer-lab maint@127.0.0.1 status > "$run/final-status.txt"
kill "$vm"; pkill -f "[q]emu-system-x86_64.*$run" || true
grep -a -E "LIVE_UPDATE|UPDATE_|data:|updated:" "$run/serial.log" | sed 's/\x1b\[[0-9;=]*[A-Za-z]//g'
cat "$run/final-status.txt"
