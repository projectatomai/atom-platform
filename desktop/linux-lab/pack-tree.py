"""Pack a directory into a newc initramfs with explicit ownership.

Usage: pack-tree.py ROOT OWNERS OUTPUT.cpio
OWNERS lines: "<path> <uid> <gid>" (applies to that path and everything under it).
Everything else is owned by root. Device nodes /dev/console and /dev/null are added.
"""
import os
import stat
import sys
from pathlib import Path


def record(name, ino, mode, uid=0, gid=0, data=b"", major=0, minor=0, links=1):
    path = name.encode() + b"\0"
    fields = (ino, mode, uid, gid, links, 0, len(data), 0, 0, major, minor, len(path), 0)
    head = b"070701" + b"".join(f"{v:08x}".encode() for v in fields) + path
    return head + b"\0" * (-len(head) % 4) + data + b"\0" * (-len(data) % 4)


def main():
    root, owners_file, output = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    owners = []
    for line in owners_file.read_text().splitlines():
        if line.strip():
            p, u, g = line.split()
            owners.append((p.strip("/"), int(u), int(g)))
    owners.sort(key=lambda o: len(o[0]), reverse=True)

    def owner(rel):
        for p, u, g in owners:
            if rel == p or rel.startswith(p + "/"):
                return u, g
        return 0, 0

    ino = 1
    with output.open("wb") as out:
        for dev, major, minor, mode in (("dev", 0, 0, 0), ("dev/console", 5, 1, 0o600), ("dev/null", 1, 3, 0o666)):
            kind = stat.S_IFDIR | 0o755 if dev == "dev" else stat.S_IFCHR | mode
            out.write(record(dev, ino, kind, major=major, minor=minor)); ino += 1
        for dirpath, dirnames, filenames in os.walk(root):
            dirnames.sort(); filenames.sort()
            for name in dirnames + filenames:
                full = Path(dirpath) / name
                rel = str(full.relative_to(root))
                if rel == "dev" or rel.startswith("dev/"):
                    continue
                st = full.lstat()
                uid, gid = owner(rel)
                perm = stat.S_IMODE(st.st_mode) & ~0o6000  # no setuid/setgid anywhere
                if stat.S_ISLNK(st.st_mode):
                    out.write(record(rel, ino, stat.S_IFLNK | 0o777, uid, gid, os.readlink(full).encode()))
                elif stat.S_ISDIR(st.st_mode):
                    out.write(record(rel, ino, stat.S_IFDIR | perm, uid, gid, links=2))
                elif stat.S_ISREG(st.st_mode):
                    out.write(record(rel, ino, stat.S_IFREG | perm, uid, gid, full.read_bytes()))
                ino += 1
        out.write(record("TRAILER!!!", ino, 0))


if __name__ == "__main__":
    main()
