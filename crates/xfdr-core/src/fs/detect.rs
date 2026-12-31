//! Which file system is on a volume, by its own signatures.

use super::{FsInfo, FsKind, btrfs, exfat, ext, fat, ntfs, xfs};
use crate::bytes::{be16, be32, cstr, has, le32, uuid_be};
use crate::source::Volume;

/// Recognizes the file system. Everything returned was validated, not only
/// matched by magic: a stray signature must not send a scan the wrong way.
pub fn detect(vol: &Volume) -> Option<FsInfo> {
    let head = vol.cached(0, 4096.min(vol.len as usize))?;
    // Encryption comes first: BitLocker keeps an NTFS-like boot sector.
    if has(&head, 3, b"-FVE-FS-") || has(&head, 3, b"MSWIN4.1") && has(&head, 424, &[0x3b, 0xd6, 0x67, 0x49]) {
        return Some(FsInfo::new(FsKind::Bitlocker, 4096, vol.len));
    }
    if has(&head, 0, b"LUKS\xba\xbe") {
        let mut i = FsInfo::new(FsKind::Luks, 512, vol.len);
        i.version = be16(&head, 6).map(|v| v.to_string());
        i.id = head.get(168..208).map(cstr);
        return Some(i);
    }
    ntfs::detect(vol)
        .or_else(|| exfat::detect(vol))
        .or_else(|| xfs::detect(vol))
        .or_else(|| btrfs::detect(vol))
        .or_else(|| ext::detect(vol))
        .or_else(|| others(vol, &head))
        // FAT last: its boot sector has no real magic number.
        .or_else(|| fat::detect(vol))
        // The start of the volume is wiped: NTFS and ext keep copies elsewhere.
        .or_else(|| previous(vol))
}

/// A file system that was here before a quick format, by its backup superblock.
/// The caller decides whether it differs from the current one.
pub fn previous(vol: &Volume) -> Option<FsInfo> {
    ntfs::backup_geometry(vol).map(|g| ntfs::describe(vol, g)).or_else(|| ext::detect_backup(vol))
}

fn others(vol: &Volume, head: &[u8]) -> Option<FsInfo> {
    let simple = |k, bs| Some(FsInfo::new(k, bs, vol.len));
    if has(head, 3, b"ReFS\0\0\0\0") {
        return simple(FsKind::Refs, 4096);
    }
    if le32(head, 1024) == Some(0xF2F5_2010) {
        let mut i = FsInfo::new(FsKind::F2fs, 4096, vol.len);
        i.id = head.get(1024 + 108..1024 + 124).and_then(uuid_be);
        return Some(i);
    }
    if matches!(head.get(1024..1028)?, b"H+\0\x04" | b"HX\0\x05") {
        return simple(FsKind::HfsPlus, be32(head, 1024 + 40).unwrap_or(4096) as u64);
    }
    if has(head, 32, b"NXSB") {
        return simple(FsKind::Apfs, le32(head, 36).unwrap_or(4096) as u64);
    }
    for s in 0..4 {
        if has(head, s * 512, b"LABELONE") {
            return simple(FsKind::Lvm, 512);
        }
    }
    for off in [0, 4096] {
        if vol.cached(off, 4).is_some_and(|b| le32(&b, 0) == Some(0xa92b_4efc)) {
            return simple(FsKind::LinuxRaid, 512);
        }
    }
    if matches!(head.get(4086..4096), Some(b"SWAPSPACE2" | b"SWAP-SPACE")) {
        return simple(FsKind::Swap, 4096);
    }
    if vol.cached(32769, 5).is_some_and(|b| b == b"CD001") {
        let mut i = FsInfo::new(FsKind::Iso9660, 2048, vol.len);
        i.label = vol.cached(32808, 32).map(|b| cstr(&b)).filter(|s| !s.is_empty());
        return Some(i);
    }
    None
}
