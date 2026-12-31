#!/bin/bash
# Builds the test images: real file systems, filled and emptied by their real
# drivers. Needs root (loop mounts) and the mkfs tools; TOOLS may point to a
# directory with unpacked packages instead of installed ones.
#
#   sudo scripts/make-test-images.sh SAMPLES_DIR OUT_DIR [fs…]
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
SAMPLES=$1; OUT=$2; shift 2
if [ -n "${TOOLS:-}" ]; then
  export PATH="$TOOLS/usr/sbin:$TOOLS/usr/bin:$TOOLS/sbin:$TOOLS/bin:$PATH"
  export LD_LIBRARY_PATH="$TOOLS/usr/lib/x86_64-linux-gnu:$TOOLS/lib/x86_64-linux-gnu"
fi
WORK=$(mktemp -d /var/tmp/xfdr-img.XXXXXX)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$OUT"

# A few small samples are enough here; carving has its own image.
mkdir "$WORK/samples"
for f in photo.jpg image.png letter.docx sound.wav paper.pdf; do cp "$SAMPLES/$f" "$WORK/samples/"; done

build() {
  local fs=$1 mnt img loop
  img="$WORK/$fs.img"; mnt="$WORK/$fs.mnt"; mkdir "$mnt"
  case $fs in
    ntfs)   truncate -s 48M "$img"; mkntfs -q -F -L TESTNTFS -c 4096 "$img" >/dev/null 2>&1 ;;
    ntfs-bin) truncate -s 12M "$img"; mkntfs -q -F -L TESTBIN -c 4096 "$img" >/dev/null 2>&1 ;;
    fat16)  truncate -s 24M "$img"; mkfs.fat -F 16 -n TESTFAT16 "$img" >/dev/null ;;
    fat32)  truncate -s 48M "$img"; mkfs.fat -F 32 -s 1 -n TESTFAT32 "$img" >/dev/null ;;
    exfat)  truncate -s 32M "$img"; mkfs.exfat -L TESTEXFAT "$img" >/dev/null ;;
    ext4)   truncate -s 64M "$img"; mkfs.ext4 -q -L TESTEXT4 -b 4096 -J size=8 "$img" ;;
    ext3)   truncate -s 48M "$img"; mkfs.ext3 -q -L TESTEXT3 -b 1024 "$img" ;;
    ext2)   truncate -s 24M "$img"; mkfs.ext2 -q -L TESTEXT2 -b 1024 "$img" ;;
    xfs)    truncate -s 300M "$img"; mkfs.xfs -q -L TESTXFS "$img" ;;
    btrfs)  truncate -s 128M "$img"; mkfs.btrfs -q -L TESTBTRFS "$img" ;;
    btrfs-zstd|btrfs-lzo|btrfs-zlib) truncate -s 128M "$img"; mkfs.btrfs -q -L TESTCOMP "$img" ;;
    *) echo "unknown $fs"; return 1 ;;
  esac
  mnt_on() {
    case $fs in
      ntfs*)  ntfs-3g -o compression,big_writes "$img" "$mnt" ;;
      exfat) loop=$(losetup -f --show "$img") && mount.exfat-fuse "$loop" "$mnt" >/dev/null ;;
      fat*)  mount -o loop,utf8 "$img" "$mnt" ;;
      btrfs-*) mount -o "loop,compress-force=${fs#btrfs-}" "$img" "$mnt" ;;
      *)     mount -o loop "$img" "$mnt" ;;
    esac || { echo "$fs: mount failed"; return 1; }
  }
  mnt_off() { sync; for _ in 1 2 3 4 5 6 7 8; do umount "$mnt" 2>/dev/null && { [ "$fs" = exfat ] && losetup -d "$loop"; return; }; sleep 0.5; done; echo "$fs: umount failed"; }
  mnt_on || return 1
  if [ "$fs" = ntfs ]; then
    mkdir "$mnt/project"; python3 -c "import os,struct,sys; os.setxattr(sys.argv[1],'system.ntfs_attrib',struct.pack('<I',0x810))" "$mnt/project"
  fi
  local gen=(gen_files.py) samples=(--samples "$WORK/samples")
  [ "$fs" = ntfs-bin ] && gen=(gen_bin.py) samples=()
  python3 "$HERE/$gen" fill "$mnt" "$OUT/$fs.json" "${samples[@]}"
  mnt_off
  # A second mount, as after a reboot: deletion must not depend on cached state.
  mnt_on || return 1
  python3 "$HERE/$gen" delete "$mnt" "$OUT/$fs.json"
  mnt_off
  case $fs in ntfs*|exfat) sleep 0.5 ;; esac
  zstd -q -19 -f "$img" -o "$OUT/$fs.img.zst"
  echo "$fs: $(stat -c %s "$OUT/$fs.img.zst") bytes"
}

for fs in "$@"; do build "$fs" 2>&1 & done
wait
