//! File systems: recognition and the search for deleted entries.

pub mod btrfs;
pub mod exfat;
pub mod ext;
pub mod fat;
pub mod ntfs;
pub mod xfs;

mod detect;

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::alloc::AllocMap;
use crate::control::Control;
use crate::entry::Entry;
use crate::error::{Error, Result};
use crate::source::Volume;
use crate::text;

pub use detect::{detect, previous};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FsKind {
    Ntfs,
    Fat12,
    Fat16,
    Fat32,
    ExFat,
    Ext2,
    Ext3,
    Ext4,
    Xfs,
    Btrfs,
    // Recognized, not parsed.
    Refs,
    F2fs,
    HfsPlus,
    Apfs,
    Iso9660,
    Bitlocker,
    Luks,
    Lvm,
    LinuxRaid,
    Swap,
}

impl FsKind {
    pub fn name(self) -> &'static str {
        match self {
            FsKind::Ntfs => "NTFS",
            FsKind::Fat12 => "FAT12",
            FsKind::Fat16 => "FAT16",
            FsKind::Fat32 => "FAT32",
            FsKind::ExFat => "exFAT",
            FsKind::Ext2 => "ext2",
            FsKind::Ext3 => "ext3",
            FsKind::Ext4 => "ext4",
            FsKind::Xfs => "XFS",
            FsKind::Btrfs => "Btrfs",
            FsKind::Refs => "ReFS",
            FsKind::F2fs => "F2FS",
            FsKind::HfsPlus => "HFS+",
            FsKind::Apfs => "APFS",
            FsKind::Iso9660 => "ISO 9660",
            FsKind::Bitlocker => "BitLocker",
            FsKind::Luks => "LUKS",
            FsKind::Lvm => "LVM",
            FsKind::LinuxRaid => "Linux RAID",
            FsKind::Swap => "Linux swap",
        }
    }

    /// Deleted files can be found through the file system itself.
    pub fn is_supported(self) -> bool {
        matches!(self, FsKind::Ntfs | FsKind::Fat12 | FsKind::Fat16 | FsKind::Fat32 | FsKind::ExFat | FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 | FsKind::Xfs | FsKind::Btrfs)
    }

    /// The content is ciphertext: neither names nor signatures can be found.
    pub fn is_encrypted(self) -> bool {
        matches!(self, FsKind::Bitlocker | FsKind::Luks)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsInfo {
    pub kind: FsKind,
    pub label: Option<String>,
    /// Serial number or UUID.
    pub id: Option<String>,
    pub version: Option<String>,
    pub block_size: u64,
    /// Size according to the file system.
    pub total: u64,
    pub free: Option<u64>,
    /// More facts for the curious: `(name, value)`.
    pub details: Vec<(String, String)>,
}

impl FsInfo {
    pub fn new(kind: FsKind, block_size: u64, total: u64) -> Self {
        Self { kind, label: None, id: None, version: None, block_size, total, free: None, details: Vec::new() }
    }

    pub fn detail(&mut self, k: &str, v: impl ToString) {
        self.details.push((k.to_string(), v.to_string()));
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FsOptions {
    /// Also list files that are not deleted: for disks that no longer mount.
    pub existing: bool,
    /// Also list names known only from the change journal.
    pub traces: bool,
}

/// What a file-system scan is given.
pub struct ScanCtx<'a> {
    pub vol: &'a Volume,
    pub index: u16,
    pub ctl: &'a Control,
    pub opts: FsOptions,
    /// Receives finished entries in batches.
    pub sink: &'a (dyn Fn(Vec<Entry>) + Sync),
}

/// What it reports besides the entries.
#[derive(Default)]
pub struct FsOutcome {
    pub alloc: Option<AllocMap>,
    /// Media offsets of the folder clusters already read, on FAT and exFAT.
    pub folders: HashSet<u64>,
}

pub fn scan(ctx: &ScanCtx, info: &mut FsInfo) -> Result<FsOutcome> {
    match info.kind {
        FsKind::Ntfs => ntfs::scan(ctx, info),
        FsKind::Fat12 | FsKind::Fat16 | FsKind::Fat32 => fat::scan(ctx, info),
        FsKind::ExFat => exfat::scan(ctx, info),
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => ext::scan(ctx, info),
        FsKind::Xfs => xfs::scan(ctx, info),
        FsKind::Btrfs => btrfs::scan(ctx, info),
        k => Err(Error::Unsupported(text!(
            "{}: names of deleted files cannot be read here. A deeper search finds files by their content.",
            "{}: имена удалённых файлов отсюда не прочитать. Глубокий поиск найдёт файлы по содержимому.",
            k.name()
        ))),
    }
}

/// Folder shown for entries whose real one is unknown.
pub const ORPHANS: &str = "$Orphans";

pub(crate) fn orphan_dir() -> Arc<str> {
    ORPHANS.into()
}

/// Joins without producing a leading slash for the root.
pub(crate) fn join(dir: &str, name: &str) -> Arc<str> {
    if dir.is_empty() { name.into() } else { format!("{dir}/{name}").into() }
}
