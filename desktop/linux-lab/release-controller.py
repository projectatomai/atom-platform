"""Glimmer release controller (build host side).

The agent proposes a change as a commit made in its own isolated worktree. It can
build and test there, but it has no access to the signing key. This controller
is the only holder of that key. It does not trust the agent's tree or test
results:

  1. export the commit with `git archive` into a clean directory
  2. run the unit tests itself
  3. build a release bundle (MANIFEST + app files) with a fixed generation number
  4. sign it (Ed25519) and stage it on the device over key-only SSH
  5. watch the device: the device verifies the signature, routes new work to the
     new build, and rolls back by itself if the build never becomes ready
  6. append the outcome to an append-only ledger

Usage:
  release-controller.py promote REPO COMMIT GENERATION --key K --port P --ssh-key S --known-hosts F --ledger L --out DIR
  release-controller.py replay BUNDLE --port P --ssh-key S --known-hosts F --ledger L
"""
import argparse
import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path

FILES = ("app.py", "library.py")


def ssh(args, command, stdin=None):
    base = ["ssh", "-p", str(args.port), "-i", args.ssh_key, "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
            "-o", f"UserKnownHostsFile={args.known_hosts}", "-o", "HostKeyAlias=glimmer-lab", "-o", "ConnectTimeout=20",
            "maint@127.0.0.1", command]
    return subprocess.run(base, input=stdin, capture_output=True, timeout=120)


def ledger(args, **entry):
    entry["at"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    with open(args.ledger, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")
    print(json.dumps(entry))


def build_bundle(repo, commit, generation, key):
    with tempfile.TemporaryDirectory() as tmp:
        archive = subprocess.run(["git", "-C", repo, "archive", commit, "linux/glimmer"], check=True, capture_output=True).stdout
        tarfile.open(fileobj=io.BytesIO(archive)).extractall(tmp, filter="data")
        src = Path(tmp, "linux/glimmer")
        env = {"PATH": "/usr/bin:/bin", "HOME": tmp, "LANG": "C.UTF-8"}
        tests = subprocess.run([sys.executable, "-m", "unittest", "-q"], cwd=src, env=env, capture_output=True, text=True, timeout=600)
        if tests.returncode != 0:
            raise SystemExit(f"controller tests failed for {commit}:\n{tests.stderr[-2000:]}")
        manifest = f"generation={generation}\ncompat=glimmer-app-1\ncommit={commit}\ntests=passed\n".encode()
        raw = io.BytesIO()
        with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
            for name, data in [("MANIFEST", manifest)] + [(f, (src / f).read_bytes()) for f in FILES]:
                info = tarfile.TarInfo(name); info.size = len(data); info.mode = 0o644; info.mtime = 0
                tar.addfile(info, io.BytesIO(data))
        body = raw.getvalue()
        Path(tmp, "body").write_bytes(body)
        signature = subprocess.run(["openssl", "pkeyutl", "-sign", "-inkey", key, "-rawin", "-in", str(Path(tmp, "body"))],
                                   check=True, capture_output=True).stdout
        assert len(signature) == 64
        return signature + body


def watch(args, generation, before, timeout=300):
    marks = (f"UPDATE_PROMOTED: generation {generation}", f"UPDATE_ROLLED_BACK: generation {generation}", "UPDATE_REJECTED")
    start = time.time()
    while time.time() - start < timeout:
        time.sleep(5)
        status = ssh(args, "status").stdout.decode(errors="replace")
        for line in status.splitlines():
            if line.startswith("update_log:") and line not in before and any(m in line for m in marks):
                return line.removeprefix("update_log: "), status
    return "TIMEOUT", ""


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("promote"); p.add_argument("repo"); p.add_argument("commit"); p.add_argument("generation", type=int)
    p.add_argument("--key", required=True); p.add_argument("--out", required=True)
    r = sub.add_parser("replay"); r.add_argument("bundle")
    for x in (p, r):
        x.add_argument("--port", type=int, required=True); x.add_argument("--ssh-key", required=True)
        x.add_argument("--known-hosts", required=True); x.add_argument("--ledger", required=True)
    args = ap.parse_args()
    if args.cmd == "promote":
        bundle = build_bundle(args.repo, args.commit, args.generation, args.key)
        path = Path(args.out, f"glimmer-app-{args.generation}.bundle"); path.write_bytes(bundle)
        generation = args.generation
    else:
        bundle = Path(args.bundle).read_bytes(); path = Path(args.bundle)
        generation = int(path.stem.rsplit("-", 1)[1])
    before = ssh(args, "status").stdout.decode(errors="replace")
    staged = ssh(args, "stage-update", stdin=bundle)
    outcome, after = watch(args, generation, before.splitlines())
    boot = lambda s: next((w for w in s.split() if w.startswith("boot_id=")), "?")
    ledger(args, action=args.cmd, generation=generation, bundle=str(path), staged=staged.stdout.decode().strip(),
           outcome=outcome, boot_id_before=boot(before), boot_id_after=boot(after))


if __name__ == "__main__":
    main()
