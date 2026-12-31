#!/bin/bash
# Quick-formats the finished test images again and keeps only the blocks that
# changed, so that the tests can ask what is still found afterwards.
#
#   scripts/make-reformatted.sh FIXTURES_DIR
set -eu
OUT=$1
if [ -n "${TOOLS:-}" ]; then
  export PATH="$TOOLS/usr/sbin:$TOOLS/usr/bin:$TOOLS/sbin:$TOOLS/bin:$PATH"
  export LD_LIBRARY_PATH="$TOOLS/usr/lib/x86_64-linux-gnu:$TOOLS/lib/x86_64-linux-gnu"
fi
WORK=$(mktemp -d /var/tmp/xfdr-fmt.XXXXXX)
trap 'rm -rf "$WORK"' EXIT

again() {
  local from=$1 to=$2 name="$1-as-$2"; shift 2
  zstd -q -d "$OUT/$from.img.zst" -o "$WORK/$name.old"
  cp "$WORK/$name.old" "$WORK/$name.new"
  "$@" "$WORK/$name.new" >/dev/null 2>&1
  python3 - "$WORK/$name.old" "$WORK/$name.new" "$WORK/$name.patch" <<'PY'
import struct, sys
old, new = (open(p, 'rb').read() for p in sys.argv[1:3])
assert len(old) == len(new)
with open(sys.argv[3], 'wb') as f:
    for o in range(0, len(new), 4096):
        if old[o:o + 4096] != new[o:o + 4096]:
            f.write(struct.pack('<Q', o) + new[o:o + 4096].ljust(4096, b'\0'))
PY
  zstd -q -19 -f "$WORK/$name.patch" -o "$OUT/$name.patch.zst"
  echo "$name: $(stat -c %s "$WORK/$name.patch") -> $(stat -c %s "$OUT/$name.patch.zst")"
}

again ntfs ntfs mkntfs -F -Q -L AGAIN &
again ntfs fat32 mkfs.fat -F 32 -n AGAIN &
again ntfs ext4 mkfs.ext4 -q -F -E nodiscard &
again fat32 fat32 mkfs.fat -F 32 -s 1 -n AGAIN &
again exfat exfat mkfs.exfat -L AGAIN &
again ext4 ext4 mkfs.ext4 -q -F -E nodiscard,lazy_itable_init=1 -b 4096 -J size=8 &
again ext4 ntfs mkntfs -F -Q -L AGAIN &
wait
