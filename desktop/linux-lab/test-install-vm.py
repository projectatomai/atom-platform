"""Prove the Glimmer installer and recovery in a VM with Microsoft Secure Boot keys.

Disks mirror Gojira: an NVMe target with the 8 TB WD's serial and three NVMe decoys
with the serials of the Music, Games and Photos drives, filled with random data.
  phase 1  boot the installer from a separate disk; it must pick only the target
  phase 2  installer disk removed; firmware boots Glimmer from the new boot entry
  phase 3  stage a signed kernel bundle whose initrd panics -> two tries, fallback
  phase 4  stage a signed bundle whose SSH never starts -> watchdog resets, fallback
  phase 5  stage a good signed bundle -> trial boot is blessed and becomes known-good
  phase 6  installer with a wrong serial refuses and writes nothing
Decoy hashes are compared before and after.
Usage: test-install-vm.py WORK_DIR RUN_DIR
"""
import hashlib
import io
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path

CODE = "/usr/share/OVMF/OVMF_CODE_4M.ms.fd"
VARS = "/usr/share/OVMF/OVMF_VARS_4M.ms.fd"
TARGET = "24456N802828"
DECOYS = {"music": "23010K802790", "games": "S6B0NL0TC31425A", "photos": "23083N800123"}
PORT = 22350
here = Path(__file__).resolve().parent
work, run = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
inst = work / "out/installer"
S = Path(os.environ.get("SYSROOT", Path.home() / "work/glimmer-boot-lab/sysroot"))
env = dict(os.environ, MTOOLS_SKIP_CHECK="1", PATH=f"{S}/usr/bin:{os.environ['PATH']}")
results = []


def note(line):
    print(line, flush=True); results.append(line)


def sha(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def installer_disk(path, serial):
    """A separate FAT disk with shim + GRUB that boots the installer, like a USB stick."""
    tmp = Path(tempfile.mkdtemp())
    esp = tmp / "esp"
    (esp / "EFI/BOOT").mkdir(parents=True); (esp / "EFI/ubuntu").mkdir(); (esp / "glimmer/install").mkdir(parents=True)
    for f in ("BOOTX64.EFI", "mmx64.efi", "grubx64.efi"):
        shutil.copy(inst / "esp/EFI/BOOT" / f, esp / "EFI/BOOT" / f)
    cfg = ("set timeout=0\nmenuentry \"Install Glimmer\" {\n"
           "  linux /glimmer/install/vmlinuz console=ttyS0,115200 rdinit=/init panic=5 loglevel=4 "
           f"glimmer.mode=install glimmer.install.serial={serial} glimmer.install.model=QEMU\n"
           "  initrd /glimmer/install/initrd\n}\n")
    for d in ("EFI/BOOT", "EFI/ubuntu"):
        (esp / d / "grub.cfg").write_text(cfg)
    shutil.copy(inst / "vmlinuz", esp / "glimmer/install/vmlinuz")
    shutil.copy(inst / "installer.initrd", esp / "glimmer/install/initrd")
    mib = sum(f.stat().st_size for f in esp.rglob("*") if f.is_file()) // (1 << 20) + 96
    fat = tmp / "esp.fat"
    subprocess.run(["mkfs.vfat", "-C", "-F", "32", "-n", "INSTALL", str(fat), str(mib * 1024)], check=True, env=env, capture_output=True)
    subprocess.run(["mcopy", "-s", "-i", str(fat)] + [str(p) for p in esp.iterdir()] + ["::/"], check=True, env=env)
    path.unlink(missing_ok=True)
    subprocess.run(["truncate", "-s", f"{mib + 2}M", str(path)], check=True)
    subprocess.run(["sfdisk", "-q", str(path)], input=b'label: gpt\nstart=2048, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="installer"\n', check=True)
    subprocess.run(["dd", f"if={fat}", f"of={path}", "bs=1M", "seek=1", "conv=notrunc", "status=none"], check=True)
    shutil.rmtree(tmp)


def qemu(label, installer=None, seconds=900, until=None, reboot=True):
    log = run / f"serial-{label}.log"
    log.unlink(missing_ok=True)
    args = ["qemu-system-x86_64", "-machine", "q35,smm=on", "-accel", "tcg,thread=multi", "-cpu", "max", "-smp", "4", "-m", "3072",
            "-global", "driver=cfi.pflash01,property=secure,value=on",
            "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={CODE}",
            "-drive", f"if=pflash,format=raw,unit=1,file={run / 'vars.fd'}",
            "-drive", f"file={run / 'target.img'},if=none,id=t,format=raw", "-device", f"nvme,serial={TARGET},drive=t"]
    for name, serial in DECOYS.items():
        args += ["-drive", f"file={run / (name + '.img')},if=none,id={name},format=raw", "-device", f"nvme,serial={serial},drive={name}"]
    if installer:
        args += ["-drive", f"file={installer},if=none,id=usb,format=raw", "-device", "qemu-xhci", "-device", "usb-storage,drive=usb"]
    args += ["-device", "i6300esb", "-action", "watchdog=reset",
             "-netdev", f"user,id=n0,hostfwd=tcp:127.0.0.1:{PORT}-:22", "-device", "virtio-net-pci,netdev=n0",
             "-device", "VGA,xres=1280,yres=800", "-display", "none", "-serial", f"file:{log}",
             "-monitor", f"unix:{run / 'monitor.sock'},server,nowait"]
    if not reboot:
        args.append("-no-reboot")
    proc = subprocess.Popen(args, stdout=open(run / f"qemu-{label}.log", "w"), stderr=subprocess.STDOUT)
    start = time.time()
    while proc.poll() is None and time.time() - start < seconds:
        time.sleep(5)
        text = log.read_text(errors="replace") if log.exists() else ""
        if until and until(text):
            break
    return proc, log


def stop(proc):
    if proc.poll() is None:
        proc.kill()
    proc.wait()


def ssh(command, stdin=None):
    base = ["ssh", "-p", str(PORT), "-i", str(work / "lab-maint"), "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
            "-o", f"UserKnownHostsFile={work / 'out/known_hosts'}", "-o", "HostKeyAlias=glimmer-lab", "-o", "ConnectTimeout=20",
            "maint@127.0.0.1", command]
    return subprocess.run(base, input=stdin, capture_output=True, timeout=600)


def boot_bundle(generation, fault):
    """A signed kernel bundle like the release controller would make; fault goes in an appended archive."""
    initrd = (inst / "esp/glimmer/a/initrd").read_bytes()
    if fault:
        tmp = Path(tempfile.mkdtemp())
        (tmp / "root/etc/glimmer").mkdir(parents=True)
        (tmp / "root/etc/glimmer/test-fault").write_text(fault + "\n")
        (tmp / "owners").write_text("")
        subprocess.run([sys.executable, str(here / "pack-tree.py"), str(tmp / "root"), str(tmp / "owners"), str(tmp / "f.cpio")], check=True)
        initrd = initrd + b"\0" * (-len(initrd) % 512) + (tmp / "f.cpio").read_bytes()
        shutil.rmtree(tmp)
    manifest = f"generation={generation}\ncompat=glimmer-boot-1\nfault={fault or 'none'}\n".encode()
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for name, data in (("MANIFEST", manifest), ("vmlinuz", (inst / "vmlinuz").read_bytes()), ("initrd", initrd)):
            info = tarfile.TarInfo(name); info.size = len(data); info.mode = 0o644
            tar.addfile(info, io.BytesIO(data))
    body = raw.getvalue()
    with tempfile.NamedTemporaryFile() as f:
        f.write(body); f.flush()
        sig = subprocess.run(["openssl", "pkeyutl", "-sign", "-inkey", str(work / "keys/release-controller.key"), "-rawin", "-in", f.name],
                             check=True, capture_output=True).stdout
    return sig + body


def grep(log, *words):
    lines = [l for l in log.read_text(errors="replace").splitlines() if any(w in l for w in words)]
    return "\n".join("    " + l.replace("\x1b", "")[:220] for l in lines)


def main():
    if run.exists():
        shutil.rmtree(run)
    run.mkdir(parents=True)
    shutil.copy(VARS, run / "vars.fd")
    subprocess.run(["truncate", "-s", "6G", str(run / "target.img")], check=True)
    for name in DECOYS:
        with open(run / f"{name}.img", "wb") as f:
            f.write(os.urandom(96 << 20))
    before = {n: sha(run / f"{n}.img") for n in DECOYS}
    installer_disk(run / "installer.img", TARGET)
    note("phase 1: installer (target serial %s, decoys %s)" % (TARGET, ", ".join(DECOYS.values())))
    proc, log = qemu("1-install", installer=run / "installer.img", seconds=2400, reboot=False)
    stop(proc)
    note(grep(log, "INSTALL", "Secure Boot", "  efibootmgr", "  sfdisk: /dev"))
    (run / "installer.img").unlink()

    note("phase 2: first boot from the installed disk (installer removed)")
    proc, log = qemu("2-boot", seconds=1200, until=lambda t: "HEALTH_OK" in t or "HEALTH_FAILED" in t)
    time.sleep(20)
    st = ssh("status"); gpu = ssh("gpu"); sh = ssh("/bin/sh -c id")
    note(grep(log, "BdsDxe: loading", "bootd:", "HEALTH", "BOOT_BLESSED", "network:", "gpu:", "module nvidia"))
    note("    ssh status: exit %d\n%s" % (st.returncode, "\n".join("      " + l for l in st.stdout.decode().splitlines())))
    note("    ssh gpu: " + (gpu.stdout + gpu.stderr).decode().strip()[:200])
    note("    ssh shell attempt: " + (sh.stdout + sh.stderr).decode().strip())
    subprocess.run(["python3", "-c", f"""
import importlib.util
s=importlib.util.spec_from_file_location('rv','{here / 'run-vm.py'}'); m=importlib.util.module_from_spec(s); s.loader.exec_module(m)
from pathlib import Path; import time
r=Path('{run}'); m.monitor(r/'monitor.sock', f'screendump {{r}}/installed.ppm'); time.sleep(2)
m.ppm_to_png(r/'installed.ppm', r/'installed.png'); (r/'installed.ppm').unlink()"""])

    gen = 2
    for label, fault, expect in (("3-boot-failure", "panic", "FELL_BACK"), ("4-ssh-failure", "nossh", "FELL_BACK"), ("5-good-kernel", None, "slot b is now the known-good slot")):
        note(f"phase {label}: stage signed kernel bundle (fault: {fault or 'none'})")
        staged = ssh("stage-boot", stdin=boot_bundle(gen, fault)); gen += 1
        note("    " + staged.stdout.decode().strip())
        mark = log.read_text(errors="replace").count("HEALTH_OK")
        deadline = time.time() + 1800
        while time.time() < deadline:
            time.sleep(10)
            text = log.read_text(errors="replace")
            if text.count("HEALTH_OK") > mark and ("BOOT_BLESSED" in text.split("BOOT_UPDATE_STAGED")[-1]):
                break
        time.sleep(15)
        tail = log.read_text(errors="replace").split("BOOT_UPDATE_STAGED")[-2:]
        seg = run / f"serial-{label}.log"; seg.write_text("BOOT_UPDATE_STAGED".join(tail))
        note(grep(seg, "BOOT_UPDATE", "TEST FAULT", "Kernel panic", "bootd: slot", "HEALTH", "BOOT_BLESSED", "BdsDxe: loading"))
        st = ssh("status")
        note("    status: " + " | ".join(st.stdout.decode().splitlines()[:3]))
        note(f"    expected '{expect}': {'PASS' if expect in seg.read_text(errors='replace') else 'FAIL'}")
    stop(proc)

    note("phase 6: installer with a serial that matches no disk")
    installer_disk(run / "installer.img", "NOT-A-REAL-SERIAL")
    shutil.copy(VARS, run / "vars.fd")  # fresh firmware settings, so it boots the installer, not the installed disk
    target_before = sha(run / "target.img")
    proc, log = qemu("6-refuse", installer=run / "installer.img", seconds=1500, until=lambda t: "INSTALL_REFUSED" in t or "INSTALL_DONE" in t)
    time.sleep(5); stop(proc)
    note(grep(log, "INSTALL"))
    note("    target unchanged by refused installer: " + ("PASS" if sha(run / "target.img") == target_before else "FAIL"))
    (run / "installer.img").unlink()

    after = {n: sha(run / f"{n}.img") for n in DECOYS}
    for n in DECOYS:
        note(f"decoy {n} ({DECOYS[n]}): {'UNCHANGED' if before[n] == after[n] else 'CHANGED'} sha256 {after[n][:16]}")
    (run / "report.txt").write_text("\n".join(results) + "\n")
    for f in ("target.img",) + tuple(f"{n}.img" for n in DECOYS):
        (run / f).unlink()


if __name__ == "__main__":
    main()
