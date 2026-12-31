//! Real file systems, written and emptied by their real drivers
//! (`scripts/make-test-images.sh`). Every deleted file is read back and
//! compared by SHA-256 with what was written.

mod common;

use common::{Expect, check};
use xfdr_core::entry::{Kind, State};
use xfdr_core::fs::FsOptions;
use xfdr_core::source::Media;

#[test]
fn ntfs() {
    check("ntfs", Expect::all());
}

#[test]
fn fat16() {
    // The chain of a fragmented file is not kept by FAT.
    check("fat16", Expect::all().except(&["frag-a.bin"]));
}

#[test]
fn fat32() {
    check("fat32", Expect::all().except(&["frag-a.bin"]));
}

#[test]
fn exfat() {
    check("exfat", Expect::all());
}

#[test]
fn ext4() {
    check("ext4", Expect::all());
}

#[test]
fn ext3() {
    check("ext3", Expect::all());
}

#[test]
fn ext2() {
    // Without a journal the kernel leaves nothing of the names, only the data.
    check("ext2", Expect::content_only());
}

#[test]
fn xfs() {
    check("xfs", Expect::all());
}

#[test]
fn btrfs() {
    check("btrfs", Expect::all());
}

#[test]
fn btrfs_compressed() {
    for c in ["zlib", "lzo", "zstd"] {
        check(&format!("btrfs-{c}"), Expect::all());
    }
}

/// Windows renames what goes to the recycle bin; people look for the old name.
#[test]
fn recycle_bin() {
    let media = Media::from_bytes(common::image("ntfs-bin"));
    let entries = common::scan_fs(&media, FsOptions::default());
    for t in common::truth("ntfs-bin") {
        let e = entries
            .iter()
            .find(|e| e.path() == t.path && e.kind == Kind::File)
            .unwrap_or_else(|| panic!("{} is not found among {:#?}", t.path, entries.iter().map(|e| format!("{} {:?}", e.path(), e.state)).collect::<Vec<_>>()));
        assert_eq!(e.state, if t.deleted { State::Deleted } else { State::Recycled }, "{}", t.path);
        assert_eq!((e.size, common::sha(&media, e)), (t.size, t.sha256.clone()), "{}", t.path);
        assert!(e.times.deleted.is_some() || t.path.contains("Project/"), "{}: no deletion date", t.path);
    }
}
