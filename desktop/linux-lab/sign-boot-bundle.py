"""Make a signed Glimmer kernel bundle for `maint stage-boot` (run make-installer.sh first).

  sign-boot-bundle.py WORK GENERATION OUT [--fault panic|nossh] [--os-install KIT.zip]

--os-install appends a one-shot archive to the initrd: a marker plus the Glimmer OS kit.
That trial boot copies \\EFI\\BOOT\\BOOTX64.EFI to \\EFI\\GLIMMER-OS\\glimmer.efi and
glimmer/modules to \\glimmer\\modules, adds a "Glimmer OS" firmware entry last in BootOrder,
sets BootNext to it and reboots. It refuses while Secure Boot is on, and it resets grubenv to
the known-good slot first, so the one-shot slot never boots again.
"""
import argparse
import io
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path

here = Path(__file__).resolve().parent


def extra_archive(files):
    """files: {path inside the image: bytes} -> newc cpio via pack-tree.py."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp, "root")
        for rel, data in files.items():
            p = root / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(data)
        Path(tmp, "owners").write_text("")
        subprocess.run([sys.executable, str(here / "pack-tree.py"), str(root), str(Path(tmp, "owners")), str(Path(tmp, "x.cpio"))], check=True)
        return Path(tmp, "x.cpio").read_bytes()


def bundle(work, generation, fault=None, os_install=None):
    inst = Path(work, "out/installer")
    initrd = (inst / "esp/glimmer/a/initrd").read_bytes()
    files = {}
    if fault:
        files["etc/glimmer/test-fault"] = (fault + "\n").encode()
    if os_install:
        files["etc/glimmer/oneshot-os-install"] = b"one-shot Glimmer OS install\n"
        with zipfile.ZipFile(os_install) as z:
            for name in z.namelist():
                if not name.endswith("/") and (name == "EFI/BOOT/BOOTX64.EFI" or name.startswith("glimmer/modules/")):
                    files[f"payload/glimmer-os/{name}"] = z.read(name)
        if "payload/glimmer-os/EFI/BOOT/BOOTX64.EFI" not in files:
            raise SystemExit("kit has no EFI/BOOT/BOOTX64.EFI")
    if files:
        initrd = initrd + b"\0" * (-len(initrd) % 512) + extra_archive(files)
    kind = "os-install" if os_install else (fault or "none")
    manifest = f"generation={generation}\ncompat=glimmer-boot-1\nkind={kind}\n".encode()
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for name, data in (("MANIFEST", manifest), ("vmlinuz", (inst / "vmlinuz").read_bytes()), ("initrd", initrd)):
            info = tarfile.TarInfo(name); info.size = len(data); info.mode = 0o644
            tar.addfile(info, io.BytesIO(data))
    body = raw.getvalue()
    with tempfile.NamedTemporaryFile() as f:
        f.write(body); f.flush()
        sig = subprocess.run(["openssl", "pkeyutl", "-sign", "-inkey", str(Path(work, "keys/release-controller.key")), "-rawin", "-in", f.name],
                             check=True, capture_output=True).stdout
    assert len(sig) == 64
    return sig + body


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("work"); ap.add_argument("generation", type=int); ap.add_argument("out")
    ap.add_argument("--fault"); ap.add_argument("--os-install")
    a = ap.parse_args()
    data = bundle(a.work, a.generation, a.fault, a.os_install)
    Path(a.out).write_bytes(data)
    print(f"{a.out}: {len(data) >> 20} MB, generation {a.generation}")
