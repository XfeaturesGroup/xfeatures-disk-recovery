#!/bin/bash
# The same small disk in every container format, written by qemu-img.
#
#   scripts/make-containers.sh FIXTURES_DIR
set -eu
OUT=$1/containers; mkdir -p "$OUT"
if [ -n "${TOOLS:-}" ]; then
  export PATH="$TOOLS/usr/bin:$TOOLS/bin:$PATH"
  export LD_LIBRARY_PATH="$TOOLS/usr/lib/x86_64-linux-gnu:$TOOLS/lib/x86_64-linux-gnu:$TOOLS/usr/lib/x86_64-linux-gnu/ceph"
fi
W=$(mktemp -d /var/tmp/xfdr-box.XXXXXX); trap 'rm -rf "$W"' EXIT
python3 - "$W/raw" <<'PY'
import hashlib, sys
# Noise in scattered places, one block repeated, the rest is empty.
d = bytearray(20 << 20)
for i, at in enumerate([0, 65536, 70000, 1 << 20, (2 << 20) - 100, 5 << 20, (8 << 20) + 512, (16 << 20) - 4096, (20 << 20) - 512]):
    n = min(3000, len(d) - at)
    d[at:at + n] = b''.join(hashlib.sha256(b'%d %d' % (i, k)).digest() for k in range(100))[:n]
d[10 << 20:(10 << 20) + 200000] = b'compress me ' * 16666 + b'        '
open(sys.argv[1], 'wb').write(d)
PY
c() { qemu-img convert -f raw -O "$1" ${3:+$3} "$W/raw" "$W/$2" && zstd -q -19 -f "$W/$2" -o "$OUT/$2.zst"; }
c vpc dynamic.vhd "-o subformat=dynamic,force_size=on"
c vpc fixed.vhd "-o subformat=fixed,force_size=on"
c vhdx dynamic.vhdx "-o subformat=dynamic,block_size=1M"
c vhdx fixed.vhdx "-o subformat=fixed"
c qcow2 plain.qcow2
c qcow2 small.qcow2 "-o cluster_size=4096"
c qcow2 compressed.qcow2 -c
c vmdk sparse.vmdk "-o subformat=monolithicSparse"
c vmdk stream.vmdk "-o subformat=streamOptimized"
zstd -q -19 -f "$W/raw" -o "$OUT/disk.raw.zst"
ls -l "$OUT"
