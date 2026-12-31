#!/usr/bin/env python3
"""Fills a freshly formatted file system, deletes part of it and writes down
what a recovery tool should be able to bring back.

usage: gen_files.py fill   MOUNTPOINT MANIFEST [--samples DIR]
       gen_files.py delete MOUNTPOINT MANIFEST
"""
import hashlib, json, os, random, shutil, sys, time


def noise(seed, n):
    return random.Random(seed).randbytes(n)


def text(seed, n):
    r = random.Random(seed)
    words = "disk sector cluster journal inode record recover delete volume partition header".split()
    out = []
    size = 0
    while size < n:
        w = r.choice(words) + (" " if r.random() < 0.9 else "\n")
        out.append(w)
        size += len(w)
    return "".join(out).encode()[:n]


# path, content, delete?
def plan(samples):
    f = [
        ("keep/alive.txt", text(1, 3000), False),
        ("keep/alive.bin", noise(2, 60_000), False),
        ("note.txt", b"the shortest file worth saving\n", True),
        ("docs/readme.txt", text(3, 300), True),
        ("docs/report-2026.txt", text(4, 20_000), True),
        ("docs/keep-me.txt", text(5, 5_000), False),
        ("docs/Отчёт за год.txt", text(6, 9_000), True),
        ("docs/a rather long file name that does not fit into eight plus three characters.txt", text(7, 7_777), True),
        ("project/src/main.rs", text(8, 4_000), True),
        ("project/src/deep/nested/data.bin", noise(9, 70_001), True),
        ("project/日本語.txt", text(10, 1_500), True),
        ("project/empty.txt", b"", True),
        ("exact.bin", noise(11, 65_536), True),
    ]
    for s in sorted(os.listdir(samples)) if samples else []:
        with open(os.path.join(samples, s), "rb") as h:
            f.append(("media/" + s, h.read(), True))
    return f


def fill(root, manifest, samples):
    files = plan(samples)
    entries = []
    for path, data, delete in files:
        full = os.path.join(root, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "wb") as h:
            h.write(data)
        os.utime(full, (1_760_000_000, 1_760_000_000))
        entries.append({"path": path, "size": len(data), "sha256": hashlib.sha256(data).hexdigest(), "deleted": delete, "fragmented": False})
    # Two files grown in turns: neither is contiguous.
    a, b = noise(20, 96_000), noise(21, 96_000)
    pa, pb = os.path.join(root, "frag-a.bin"), os.path.join(root, "frag-b.bin")
    with open(pa, "wb") as ha, open(pb, "wb") as hb:
        for i in range(0, 96_000, 16_000):
            for h, d in ((ha, a), (hb, b)):
                h.write(d[i:i + 16_000])
                h.flush()
                os.fsync(h.fileno())
    for path, data, delete in (("frag-a.bin", a, True), ("frag-b.bin", b, False)):
        entries.append({"path": path, "size": len(data), "sha256": hashlib.sha256(data).hexdigest(), "deleted": delete, "fragmented": True})
    with open(manifest, "w", encoding="utf-8") as h:
        json.dump(entries, h, ensure_ascii=False, indent=1)


def delete(root, manifest):
    with open(manifest, encoding="utf-8") as h:
        entries = json.load(h)
    shutil.rmtree(os.path.join(root, "project"))
    if os.path.isdir(os.path.join(root, "media")):
        shutil.rmtree(os.path.join(root, "media"))
    for e in entries:
        p = os.path.join(root, e["path"])
        if e["deleted"] and os.path.exists(p):
            os.remove(p)


if __name__ == "__main__":
    cmd, root, manifest = sys.argv[1:4]
    if cmd == "fill":
        fill(root, manifest, sys.argv[5] if len(sys.argv) > 5 else None)
    else:
        delete(root, manifest)
