"""VM proof for the rebuilt image: GPU probe, firmware-setup and the one-shot Glimmer OS install.

The target disk is built straight from the installer payload (the installer itself is unchanged
and proven by test-install-vm.py); the firmware finds it through \\EFI\\BOOT\\BOOTX64.EFI.
  A  Secure Boot on: boots healthy; the vecadd probe runs and logs; esp-log answers
  B  Secure Boot on: the one-shot bundle refuses, resets grubenv and comes back healthy
  C  Secure Boot on: firmware-setup sets OsIndications and the firmware opens its setup screen
  D  Secure Boot off: the one-shot bundle copies the kit, adds "Glimmer OS" last with BootNext,
     boots it once; the next boot is Glimmer again and esp-log shows \\EFI\\GLIMMER\\log.txt
Usage: test-rebuild-vm.py WORK_DIR RUN_DIR KIT.zip
"""
import importlib.util
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

here = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("sb", here / "sign-boot-bundle.py"); sb = importlib.util.module_from_spec(spec); spec.loader.exec_module(sb)
spec = importlib.util.spec_from_file_location("rv", here / "run-vm.py"); rv = importlib.util.module_from_spec(spec); spec.loader.exec_module(rv)
CODE = "/usr/share/OVMF/OVMF_CODE_4M.ms.fd"
VARS_SB = "/usr/share/OVMF/OVMF_VARS_4M.ms.fd"
VARS_OFF = "/usr/share/OVMF/OVMF_VARS_4M.fd"
PORT = 22360
work, run, kit = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve()
inst = work / "out/installer"
env = dict(os.environ, MTOOLS_SKIP_CHECK="1")
results = []


def note(line):
    print(line, flush=True); results.append(line)


def make_target():
    img = run / "target.img"
    subprocess.run(["truncate", "-s", "3G", str(img)], check=True)
    subprocess.run(["sfdisk", "-q", str(img)], check=True, input=b'label: gpt\nstart=2048, size=1GiB, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="glimmer-esp"\ntype=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name="glimmer-data"\n')
    fat, data = run / "esp.fat", run / "data.ext4"
    subprocess.run(["mkfs.vfat", "-C", "-F", "32", "-n", "GLIMMER", str(fat), str(1 << 20)], check=True, capture_output=True)
    subprocess.run(["mcopy", "-s", "-i", str(fat)] + [str(p) for p in (inst / "esp").iterdir()] + ["::/"], check=True, env=env)
    subprocess.run(["dd", f"if={fat}", f"of={img}", "bs=1M", "seek=1", "conv=notrunc", "status=none"], check=True)
    size_mb = 3 * 1024 - 1025 - 1
    subprocess.run(["truncate", "-s", f"{size_mb}M", str(data)], check=True)
    subprocess.run(["mkfs.ext4", "-F", "-q", "-L", "glimmer-data", "-E", "root_owner=0:0", str(data)], check=True)
    subprocess.run(["dd", f"if={data}", f"of={img}", "bs=1M", f"seek={1025}", "conv=notrunc", "status=none"], check=True)
    fat.unlink(); data.unlink()


def esp_read(path):
    """Read a file from the target's ESP (partition 1 at 1 MiB)."""
    out = subprocess.run(["mtype", "-i", f"{run / 'target.img'}@@1M", f"::{path}"], capture_output=True, env=env)
    return out.stdout if out.returncode == 0 else None


def esp_ls(path):
    return subprocess.run(["mdir", "-b", "-i", f"{run / 'target.img'}@@1M", f"::{path}"], capture_output=True, env=env, text=True).stdout


def qemu(label, vars_fd, seconds, until):
    log = run / f"serial-{label}.log"
    args = ["qemu-system-x86_64", "-machine", "q35,smm=on", "-accel", "tcg,thread=multi", "-cpu", "max", "-smp", "2", "-m", "3072",
            "-global", "driver=cfi.pflash01,property=secure,value=on",
            "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={CODE}",
            "-drive", f"if=pflash,format=raw,unit=1,file={vars_fd}",
            "-drive", f"file={run / 'target.img'},if=none,id=t,format=raw", "-device", "nvme,serial=24456N802828,drive=t",
            "-device", "i6300esb", "-action", "watchdog=reset",
            "-netdev", f"user,id=n0,hostfwd=tcp:127.0.0.1:{PORT}-:22", "-device", "virtio-net-pci,netdev=n0",
            "-device", "VGA,xres=1280,yres=800", "-display", "none", "-serial", f"file:{log}",
            "-monitor", f"unix:{run / 'monitor.sock'},server,nowait"]
    proc = subprocess.Popen(args, stdout=open(run / f"qemu-{label}.log", "w"), stderr=subprocess.STDOUT)
    wait(proc, log, seconds, until)
    return proc, log


def wait(proc, log, seconds, until):
    start = time.time()
    while proc.poll() is None and time.time() - start < seconds:
        time.sleep(5)
        if until(log.read_text(errors="replace") if log.exists() else ""):
            return True
    return False


def stop(proc):
    if proc.poll() is None:
        proc.kill()
    proc.wait()


def ssh(command, stdin=None):
    base = ["ssh", "-p", str(PORT), "-i", str(work / "lab-maint"), "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no",
            "-o", "UserKnownHostsFile=/dev/null", "-o", "LogLevel=ERROR", "-o", "ConnectTimeout=20", "maint@127.0.0.1", command]
    return subprocess.run(base, input=stdin, capture_output=True, timeout=900)


def grep(text, *words):
    return "\n".join("    " + l.replace("\x1b", "")[:230] for l in text.splitlines() if any(w in l for w in words))


def screendump(name):
    rv.monitor(run / "monitor.sock", f"screendump {run}/{name}.ppm"); time.sleep(2)
    rv.ppm_to_png(run / f"{name}.ppm", run / f"{name}.png"); (run / f"{name}.ppm").unlink()


def healthy_count(text):
    return text.count("HEALTH_OK")


def main():
    if run.exists():
        shutil.rmtree(run)
    run.mkdir(parents=True)
    make_target()
    shutil.copy(VARS_SB, run / "vars-sb.fd")

    note("A: Secure Boot on, first boot")
    proc, log = qemu("sb", run / "vars-sb.fd", 2400, lambda t: "HEALTH_OK" in t or "HEALTH_FAILED" in t)
    wait(proc, log, 180, lambda t: "vecadd: exited" in t or "vecadd: KILLED" in t or "vecadd: could not" in t)
    text = log.read_text(errors="replace")
    note(grep(text, "bootd:", "HEALTH", "vecadd"))
    st = ssh("status"); el = ssh("esp-log"); hl = ssh("help")
    note("    status: " + " | ".join(st.stdout.decode().splitlines()[:3]))
    note("    esp-log: " + el.stdout.decode().strip())
    note("    help: " + hl.stdout.decode().strip())
    vec = [l for l in text.splitlines() if "vecadd:" in l]
    note("    expected vecadd FAILED + health ok: " + ("PASS" if any("FAILED" in l for l in vec) and "HEALTH_OK" in text else "FAIL"))

    note("B: Secure Boot on, one-shot bundle must refuse")
    staged = ssh("stage-boot", stdin=sb.bundle(work, 2, os_install=kit))
    note("    " + staged.stdout.decode().strip())
    mark = healthy_count(text)
    wait(proc, log, 2400, lambda t: healthy_count(t) > mark)
    text = log.read_text(errors="replace")
    seg = text.split("BOOT_UPDATE_STAGED")[-1]
    note(grep(seg, "BOOT_UPDATE", "OS_INSTALL", "bootd:", "HEALTH"))
    env_after = (esp_read("/glimmer/grubenv") or b"").decode(errors="replace").split("#")[0].replace("\n", " ")
    note("    grubenv: " + env_after)
    note("    expected refusal, back on slot a, no GLIMMER-OS: " + ("PASS" if "OS_INSTALL_FAILED: Secure Boot is enabled" in seg and "bootd: slot a" in seg.split("OS_INSTALL_FAILED")[-1] and "GLIMMER-OS" not in esp_ls("/EFI").upper().replace("GLIMMER-OS", "GLIMMER-OS") or False else "CHECK"))
    note("    \\EFI listing: " + " ".join(esp_ls("/EFI").split()))

    note("C: firmware-setup")
    fw = ssh("firmware-setup")
    note("    " + fw.stdout.decode().strip())
    before = log.read_text(errors="replace").count("PID1 up")
    wait(proc, log, 300, lambda t: "FIRMWARE_SETUP" in t)
    time.sleep(120)
    text = log.read_text(errors="replace")
    note(grep(text.split("firmware-setup")[-1] if False else text, "FIRMWARE_SETUP"))
    booted_again = text.count("PID1 up") > before
    screendump("C-firmware-setup")
    note("    Linux booted again after the request: " + str(booted_again) + "; screen saved C-firmware-setup.png")
    note("    expected setup screen (no new boot): " + ("PASS" if "FIRMWARE_SETUP: OsIndications set" in text and not booted_again else "FAIL"))
    stop(proc)

    note("D: Secure Boot off, one-shot Glimmer OS install")
    shutil.copy(VARS_OFF, run / "vars-off.fd")
    proc, log = qemu("off", run / "vars-off.fd", 2400, lambda t: "HEALTH_OK" in t or "HEALTH_FAILED" in t)
    note(grep(log.read_text(errors="replace"), "bootd:", "HEALTH"))
    staged = ssh("stage-boot", stdin=sb.bundle(work, 3, os_install=kit))
    note("    " + staged.stdout.decode().strip())
    wait(proc, log, 2400, lambda t: "OS_INSTALL_DONE" in t or "OS_INSTALL_FAILED" in t)
    time.sleep(240)  # reboot into Glimmer OS once (BootNext)
    screendump("D-glimmer-os")
    text = log.read_text(errors="replace")
    note(grep(text.split("BOOT_UPDATE_STAGED")[-1], "OS_INSTALL", "efibootmgr", "BdsDxe"))
    stop(proc)
    note("    ESP after: \\EFI = " + " ".join(esp_ls("/EFI").split()) + " ; glimmer.efi bytes = " + str(len(esp_read("/EFI/GLIMMER-OS/glimmer.efi") or b"")))
    note("    grubenv: " + (esp_read("/glimmer/grubenv") or b"").decode(errors="replace").split("#")[0].replace("\n", " "))
    proc, log2 = qemu("off-again", run / "vars-off.fd", 2400, lambda t: "HEALTH_OK" in t or "HEALTH_FAILED" in t)
    text2 = log2.read_text(errors="replace")
    note(grep(text2, "BdsDxe", "bootd:", "HEALTH"))
    el = ssh("esp-log")
    note("    esp-log after Glimmer OS ran: " + el.stdout.decode().strip()[:600])
    stop(proc)
    ok = "OS_INSTALL_DONE" in text and "HEALTH_OK" in text2 and "bootd: slot a" in text2
    note("    expected install + back to Glimmer slot a: " + ("PASS" if ok else "FAIL"))
    (run / "report.txt").write_text("\n".join(results) + "\n")


if __name__ == "__main__":
    main()
