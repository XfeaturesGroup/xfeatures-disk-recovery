#!/usr/bin/env python3
"""Small valid files of many formats, for the carving tests.

usage: gen_samples.py OUTDIR     (needs ffmpeg in PATH for the media formats)
"""
import bz2, gzip, io, lzma, os, sqlite3, struct, subprocess, sys, tarfile, wave, zipfile, zlib

out = sys.argv[1]
os.makedirs(out, exist_ok=True)
p = lambda n: os.path.join(out, n)
import random
rnd = random.Random(77)


def ff(name, *args):
    r = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-bitexact", *args, "-fflags", "+bitexact", p(name)], capture_output=True, text=True)
    if r.returncode:
        print("skip", name, r.stderr.strip()[:200])
        if os.path.exists(p(name)):
            os.remove(p(name))


V = ["-f", "lavfi", "-i", "testsrc2=size=160x120:rate=5:duration=1"]
A = ["-f", "lavfi", "-i", "sine=frequency=440:duration=1"]
ff("photo.jpg", *V, "-frames:v", "1", "-q:v", "4")
ff("image.png", *V, "-frames:v", "1")
ff("anim.gif", *V)
ff("picture.bmp", *V, "-frames:v", "1")
ff("scan.tif", *V, "-frames:v", "1")
ff("web.webp", *V, "-frames:v", "1")
ff("clip.mp4", *V, *A, "-c:v", "mpeg4", "-c:a", "aac", "-shortest")
ff("clip.mov", *V, "-c:v", "mpeg4")
ff("clip.mkv", *V, "-c:v", "mpeg4")
ff("clip.webm", *V, "-c:v", "libvpx", "-b:v", "50k")
ff("clip.avi", *V, "-c:v", "mpeg4")
ff("clip.flv", *V, "-c:v", "flv1")
ff("clip.wmv", *V, "-c:v", "wmv2")
ff("song.mp3", *A, "-c:a", "libmp3lame", "-b:a", "64k", "-id3v2_version", "3", "-metadata", "title=Test")
ff("song.flac", *A)
ff("song.ogg", *A, "-c:a", "libvorbis")
ff("song.aiff", *A, "-ar", "8000")

with wave.open(p("sound.wav"), "wb") as w:
    w.setparams((1, 2, 8000, 0, "NONE", ""))
    w.writeframes(b"".join(struct.pack("<h", rnd.randint(-9000, 9000)) for _ in range(6000)))

FIXED = (2026, 1, 2, 3, 4, 6)


def zf(name, files):
    with zipfile.ZipFile(p(name), "w") as z:
        for n, d in files:
            i = zipfile.ZipInfo(n, FIXED)
            i.compress_type = zipfile.ZIP_DEFLATED if n != "mimetype" else zipfile.ZIP_STORED
            z.writestr(i, d)


xml = "<?xml version='1.0'?><w>" + "".join(f"<p>{rnd.random()}</p>" for _ in range(300)) + "</w>"
ct = "<?xml version='1.0'?><Types/>"
zf("archive.zip", [("a.txt", "hello " * 50), ("b/c.bin", rnd.randbytes(9000))])
zf("letter.docx", [("[Content_Types].xml", ct), ("_rels/.rels", "<r/>"), ("word/document.xml", xml)])
zf("table.xlsx", [("[Content_Types].xml", ct), ("_rels/.rels", "<r/>"), ("xl/workbook.xml", xml)])
zf("slides.pptx", [("[Content_Types].xml", ct), ("_rels/.rels", "<r/>"), ("ppt/presentation.xml", xml)])
zf("text.odt", [("mimetype", "application/vnd.oasis.opendocument.text"), ("content.xml", xml)])
zf("book.epub", [("mimetype", "application/epub+zip"), ("META-INF/container.xml", xml)])

body = rnd.randbytes(5000)
with open(p("data.gz"), "wb") as h:
    with gzip.GzipFile("data", "wb", 9, h, 0) as g:
        g.write(xml.encode())
open(p("data.bz2"), "wb").write(bz2.compress(xml.encode()))
open(p("data.xz"), "wb").write(lzma.compress(xml.encode()))
with tarfile.open(p("backup.tar"), "w") as t:
    for n in ("one.txt", "two.bin"):
        d = body[:2500]
        i = tarfile.TarInfo(n)
        i.size, i.mtime = len(d), 1_760_000_000
        t.addfile(i, io.BytesIO(d))

if os.path.exists(p("base.sqlite")):
    os.remove(p("base.sqlite"))
c = sqlite3.connect(p("base.sqlite"))
c.execute("create table t(id integer primary key, v text)")
c.executemany("insert into t(v) values(?)", [(f"row {i} {rnd.random()}",) for i in range(200)])
c.commit()
c.close()

objs = [b"<</Type/Catalog/Pages 2 0 R>>", b"<</Type/Pages/Kids[3 0 R]/Count 1>>", b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Contents 4 0 R>>"]
s = zlib.compress(b"BT /F1 12 Tf 20 100 Td (Recovered) Tj ET" * 40)
objs.append(b"<</Length %d/Filter/FlateDecode>>stream\n" % len(s) + s + b"\nendstream")
pdf = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n"
offs = []
for i, o in enumerate(objs):
    offs.append(len(pdf))
    pdf += b"%d 0 obj\n" % (i + 1) + o + b"\nendobj\n"
x = len(pdf)
pdf += b"xref\n0 5\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % o for o in offs) + b"trailer<</Size 5/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF\n" % x
open(p("paper.pdf"), "wb").write(pdf)
open(p("letter.rtf"), "wb").write(b"{\\rtf1\\ansi{\\fonttbl\\f0 Arial;}\\f0 " + b"Recovered text. " * 60 + b"}")
open(p("key.pem"), "wb").write(b"-----BEGIN CERTIFICATE-----\n" + b"\n".join(b"QUJD" * 16 for _ in range(12)) + b"\n-----END CERTIFICATE-----\n")
print("\n".join(f"{os.path.getsize(p(n)):8} {n}" for n in sorted(os.listdir(out))))
