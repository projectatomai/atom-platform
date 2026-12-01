"""Assemble a unified kernel image (systemd-stub + kernel + initramfs + cmdline).

Usage: make-uki.py STUB KERNEL INITRD CMDLINE IMAGE_VERSION OUTPUT
ukify is not installed on the build host, so this follows the documented
objcopy layout: each new section is placed after the stub's last section.
"""
import re
import subprocess
import sys
import tempfile
from pathlib import Path


def stub_layout(stub):
    dump = subprocess.run(["objdump", "-h", "-p", stub], check=True, capture_output=True, text=True).stdout
    align = int(re.search(r"SectionAlignment\s+([0-9a-fA-F]+)", dump).group(1), 16)
    end = 0
    for m in re.finditer(r"^\s*\d+\s+\S+\s+([0-9a-f]+)\s+([0-9a-f]+)\s", dump, re.M):
        size, vma = int(m.group(1), 16), int(m.group(2), 16)
        end = max(end, vma + size)  # VMAs here include the image base, as objcopy expects
    return align, end


def main():
    stub, kernel, initrd, cmdline, version, output = sys.argv[1:]
    align, offset = stub_layout(stub)
    with tempfile.TemporaryDirectory() as tmp:
        osrel = Path(tmp, "osrel")
        osrel.write_text(f'NAME=Glimmer\nID=glimmer\nIMAGE_ID=glimmer\nIMAGE_VERSION={version}\nPRETTY_NAME="Glimmer lab {version}"\n')
        cmd = Path(tmp, "cmdline")
        cmd.write_text(cmdline)
        args = ["objcopy"]
        for name, path in ((".osrel", osrel), (".cmdline", cmd), (".initrd", Path(initrd)), (".linux", Path(kernel))):
            offset = (offset + align - 1) // align * align
            args += ["--add-section", f"{name}={path}", "--change-section-vma", f"{name}={offset:#x}"]
            offset += path.stat().st_size
        subprocess.run(args + [stub, output], check=True)


if __name__ == "__main__":
    main()
