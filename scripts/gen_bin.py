#!/usr/bin/env python3
"""Fills an NTFS volume with a recycle bin the way Windows 10 lays it out.

Usage: gen_bin.py fill|delete MOUNT TRUTH.json
"""
import hashlib
import json
import os
import random
import struct
import sys

SID = "$RECYCLE.BIN/S-1-5-21-1111111111-2222222222-3333333333-1001"
DELETED = 133_800_000_000_000_000


def info(path, size):
    name = path.encode("utf-16-le") + b"\0\0"
    return struct.pack("<QQQI", 2, size, DELETED, len(name) // 2) + name


def main():
    what, root, truth = sys.argv[1:4]
    b = os.path.join(root, SID)
    r = random.Random(5)
    if what == "delete":
        # Emptying the bin removes both halves of the pair.
        for n in ("$IGONE01.dat", "$RGONE01.dat"):
            os.remove(os.path.join(b, n))
        return
    os.makedirs(b)
    out = []

    def put(at, path, size, deleted):
        d = r.randbytes(size)
        os.makedirs(os.path.dirname(os.path.join(b, at)), exist_ok=True)
        with open(os.path.join(b, at), "wb") as f:
            f.write(d)
        out.append({"path": path, "size": size, "sha256": hashlib.sha256(d).hexdigest(), "deleted": deleted, "fragmented": False})

    def pair(code, path, size):
        with open(os.path.join(b, "$I" + code), "wb") as f:
            f.write(info("D:\\" + path.replace("/", "\\"), size))

    pair("PIC001.jpg", "Users/Анна/Desktop/отпуск.jpg", 70_000)
    put("$RPIC001.jpg", "Users/Анна/Desktop/отпуск.jpg", 70_000, False)
    pair("DIR001", "Work/Project", 33_300)
    put("$RDIR001/plan.txt", "Work/Project/plan.txt", 300, False)
    put("$RDIR001/deep/data.bin", "Work/Project/deep/data.bin", 33_000, False)
    pair("GONE01.dat", "Work/база.dat", 90_000)
    put("$RGONE01.dat", "Work/база.dat", 90_000, True)
    with open(os.path.join(b, "desktop.ini"), "w") as f:
        f.write("[.ShellClassInfo]\r\n")
    json.dump(out, open(truth, "w", encoding="utf-8"), ensure_ascii=False, indent=1)


main()
