"""Write a minimal newc initramfs with no accounts, shell or start-up services."""
import gzip
import stat
import sys
from pathlib import Path


def record(name, ino, mode, contents=b"", major=0, minor=0, links=1):
    path = name.encode("ascii") + b"\0"
    fields = (ino, mode, 0, 0, links, 0, len(contents), 0, 0, major, minor, len(path), 0)
    head = b"070701" + b"".join(f"{v:08x}".encode("ascii") for v in fields) + path
    return head + b"\0" * (-len(head) % 4) + contents + b"\0" * (-len(contents) % 4)


binary, output = map(Path, sys.argv[1:])
raw = b"".join((
    record("dev", 1, stat.S_IFDIR | 0o755, links=2),
    record("dev/console", 2, stat.S_IFCHR | 0o600, major=5, minor=1),
    record("dev/null", 3, stat.S_IFCHR | 0o666, major=1, minor=3),
    record("init", 4, stat.S_IFREG | 0o755, binary.read_bytes()),
    record("TRAILER!!!", 5, 0),
))
output.write_bytes(gzip.compress(raw, mtime=0))
