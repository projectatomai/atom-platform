"""Boot a Glimmer test disk under Secure Boot firmware and record what happens.

Usage: run-vm.py DISK.img RUN_DIR SECONDS [--ssh-key KEY --known-hosts FILE] [--stop-after MARKER:COUNT]
Writes RUN_DIR/serial.log, screenshots (PNG) when the session is up, and ssh.txt.
Firmware: Ubuntu OVMF with the snakeoil Secure Boot keys enrolled (enforcing).
"""
import argparse
import shutil
import socket
import struct
import subprocess
import time
import zlib
from pathlib import Path

CODE = "/usr/share/OVMF/OVMF_CODE_4M.snakeoil.fd"
VARS = "/usr/share/OVMF/OVMF_VARS_4M.snakeoil.fd"


def ppm_to_png(ppm: Path, png: Path):
    data = ppm.read_bytes()
    parts, pos = [], 0
    while len(parts) < 4:  # P6, width, height, maxval
        while data[pos:pos + 1].isspace():
            pos += 1
        end = pos
        while not data[end:end + 1].isspace():
            end += 1
        parts.append(data[pos:end]); pos = end
    pos += 1
    w, h = int(parts[1]), int(parts[2])
    rows = b"".join(b"\0" + data[pos + y * w * 3: pos + (y + 1) * w * 3] for y in range(h))
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body) & 0xFFFFFFFF)
    png.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
                    + chunk(b"IDAT", zlib.compress(rows, 6)) + chunk(b"IEND", b""))


def monitor(sock_path: Path, command: str):
    with socket.socket(socket.AF_UNIX) as s:
        s.connect(str(sock_path)); s.settimeout(5)
        time.sleep(0.3); s.recv(65536)
        s.sendall(command.encode() + b"\n"); time.sleep(1.0)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("disk"); ap.add_argument("run_dir"); ap.add_argument("seconds", type=int)
    ap.add_argument("--ssh-key"); ap.add_argument("--known-hosts"); ap.add_argument("--port", type=int, default=22322)
    ap.add_argument("--stop-after", default="")
    a = ap.parse_args()
    run = Path(a.run_dir); run.mkdir(parents=True, exist_ok=True)
    vars_fd = run / "vars.fd"; shutil.copy(VARS, vars_fd)
    serial, mon = run / "serial.log", run / "monitor.sock"
    serial.unlink(missing_ok=True)
    qemu = subprocess.Popen([
        "qemu-system-x86_64", "-machine", "q35,smm=on", "-accel", "tcg,thread=multi", "-cpu", "max", "-smp", "4", "-m", "2048",
        "-global", "driver=cfi.pflash01,property=secure,value=on",
        "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={CODE}",
        "-drive", f"if=pflash,format=raw,unit=1,file={vars_fd}",
        "-drive", f"file={a.disk},format=raw,if=virtio",
        "-device", "i6300esb", "-action", "watchdog=reset",
        "-netdev", f"user,id=n0,hostfwd=tcp:127.0.0.1:{a.port}-:22", "-device", "virtio-net-pci,netdev=n0",
        "-device", "VGA,xres=1280,yres=800", "-display", "none",
        "-serial", f"file:{serial}", "-monitor", f"unix:{mon},server,nowait"],
        stdout=open(run / "qemu.log", "w"), stderr=subprocess.STDOUT)
    start, shots, ssh_done = time.time(), 0, False
    marker, _, count = a.stop_after.partition(":")
    try:
        while time.time() - start < a.seconds and qemu.poll() is None:
            time.sleep(5)
            log = serial.read_text(errors="replace") if serial.exists() else ""
            if "HEALTH_OK" in log and shots == 0:
                time.sleep(20)
                monitor(mon, f"screendump {run}/screen-1.ppm"); shots = 1
            if "HEALTH_OK" in log and a.ssh_key and not ssh_done:
                ssh_done = True
                base = ["ssh", "-p", str(a.port), "-i", a.ssh_key, "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
                        "-o", f"UserKnownHostsFile={a.known_hosts}", "-o", "HostKeyAlias=glimmer-lab", "-o", "ConnectTimeout=20"]
                with open(run / "ssh.txt", "w") as out:
                    for label, extra in (("key auth, status", ["maint@127.0.0.1", "status"]),
                                         ("system shell attempt", ["maint@127.0.0.1", "/bin/sh -c id"]),
                                         ("password auth (must fail)", ["-o", "PubkeyAuthentication=no", "-o", "PasswordAuthentication=yes", "maint@127.0.0.1", "status"])):
                        r = subprocess.run(base + extra, capture_output=True, text=True, timeout=90)
                        out.write(f"$ {label}: exit {r.returncode}\n{r.stdout}{r.stderr}\n")
            if marker and log.count(marker) >= int(count or 1):
                time.sleep(15); break
        if shots == 1:
            time.sleep(10); monitor(mon, f"screendump {run}/screen-2.ppm")
    finally:
        qemu.kill(); qemu.wait()
    for ppm in run.glob("*.ppm"):
        ppm_to_png(ppm, ppm.with_suffix(".png")); ppm.unlink()
    print(f"ran {int(time.time() - start)}s")


if __name__ == "__main__":
    main()
