//! Whole scans: formatted volumes, lost partitions, files without names.

mod common;

use common::{Score, image, reformatted, run_scan, score, truth};
use xfdr_core::bytes::crc32;
use xfdr_core::entry::{Flags, Quality, State};
use xfdr_core::fs::FsKind;
use xfdr_core::partition::TableKind;
use xfdr_core::scan::{Mode, Origin, Scan, ScanOptions, Status};

fn deep() -> ScanOptions {
    ScanOptions { mode: Mode::Deep, ..Default::default() }
}

fn dump(s: &Scan) {
    for v in s.volumes.read().unwrap().iter() {
        println!("vol {} {:?} {}+{} {:?} {:?} found {}", v.index, v.origin, v.start, v.len, v.fs.as_ref().map(|f| f.kind), v.error, v.found);
    }
    for l in s.ctl.log_lines() {
        println!("log {:?} {}", l.level, l.text.en);
    }
    for e in s.entries.read().unwrap().iter() {
        println!("{:?} {:?} {:?} {}% v{} {} {} [{}] {:?}", e.state, e.kind, e.quality, e.intact, e.volume, e.path(), e.size, e.origin, e.flags.names());
    }
}

/// What a quick format leaves: `(name, right name and content, right content)`.
#[test]
fn quick_formats() {
    let expect = [
        // The records of the old table stay behind the new, short one.
        ("ntfs-as-ntfs", 19, 0),
        // On such a small volume the new tables lie over the old MFT.
        ("ntfs-as-fat32", 0, 4),
        ("ntfs-as-ext4", 0, 4),
        // Folders stay, only the root is emptied.
        ("fat32-as-fat32", 0, 15),
        ("exfat-as-exfat", 0, 15),
        ("ext4-as-ext4", 0, 7),
        ("ext4-as-ntfs", 0, 5),
    ];
    for (name, named, content) in expect {
        let s = run_scan(reformatted(name), deep());
        println!("==== {name}");
        dump(&s);
        let r = score(&s, &truth(name.split("-as-").next().unwrap()));
        println!("{r:?}");
        assert!(r.named >= named && r.named + r.content >= named + content, "{name}: {r:?}");
        no_duplicates(&s, name);
    }
}

/// No file may be offered twice.
fn no_duplicates(s: &Scan, name: &str) {
    let e = s.entries.read().unwrap();
    let mut at: Vec<_> = e.iter().filter(|e| e.quality > Quality::Lost).filter_map(|e| Some((e.layout.first_offset()?, e.size))).collect();
    let n = at.len();
    at.sort_unstable();
    at.dedup();
    assert_eq!(at.len(), n, "{name}: duplicates");
    // By content only what no name was found for.
    let named: std::collections::HashSet<_> = e.iter().filter(|e| e.state != State::Carved && e.quality >= Quality::Fair).filter_map(|e| e.layout.first_offset()).collect();
    for x in e.iter().filter(|e| e.state == State::Carved) {
        assert!(!named.contains(&x.layout.first_offset().unwrap()), "{name}: {} has a name", x.path());
    }
}

/// A disk with a GPT and one partition for every image.
fn disk(names: &[&str]) -> (Vec<u8>, Vec<u64>) {
    const MIB: usize = 1 << 20;
    let mut d = vec![0u8; MIB];
    let mut starts = Vec::new();
    for n in names {
        starts.push(d.len() as u64);
        d.extend(image(n));
        // Not every partition begins on a round number.
        d.resize(d.len().next_multiple_of(MIB) + 4096, 0);
    }
    d.resize(d.len().next_multiple_of(MIB) + MIB, 0);
    let sectors = d.len() as u64 / 512;
    let mut table = vec![0u8; 128 * 128];
    for (i, (&s, n)) in starts.iter().zip(names).enumerate() {
        let e = &mut table[i * 128..][..128];
        e[..16].copy_from_slice(&[0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7]);
        e[16] = i as u8 + 1;
        e[32..40].copy_from_slice(&(s / 512).to_le_bytes());
        e[40..48].copy_from_slice(&(s / 512 + image(n).len() as u64 / 512 - 1).to_le_bytes());
    }
    let header = |own: u64, other: u64, entries: u64| {
        let mut h = b"EFI PART\0\0\x01\0\x5c\0\0\0".to_vec();
        h.resize(92, 0);
        h[24..32].copy_from_slice(&own.to_le_bytes());
        h[32..40].copy_from_slice(&other.to_le_bytes());
        h[40..48].copy_from_slice(&34u64.to_le_bytes());
        h[48..56].copy_from_slice(&(sectors - 34).to_le_bytes());
        h[56] = 7;
        h[72..80].copy_from_slice(&entries.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h[88..92].copy_from_slice(&crc32(&table).to_le_bytes());
        let c = crc32(&h);
        h[16..20].copy_from_slice(&c.to_le_bytes());
        h
    };
    let (a, b) = (header(1, sectors - 1, 2), header(sectors - 1, 1, sectors - 33));
    d[446 + 4] = 0xee;
    d[446 + 8] = 1;
    d[446 + 12..446 + 16].copy_from_slice(&u32::MAX.to_le_bytes());
    d[510..512].copy_from_slice(&[0x55, 0xaa]);
    d[512..512 + 92].copy_from_slice(&a);
    d[1024..1024 + table.len()].copy_from_slice(&table);
    let end = d.len();
    d[end - 33 * 512..][..table.len()].copy_from_slice(&table);
    d[end - 512..][..92].copy_from_slice(&b);
    (d, starts)
}

const ALL: [&str; 6] = ["ntfs", "ext4", "fat32", "exfat", "xfs", "btrfs"];

fn complete(name: &str, r: &Score) -> bool {
    // FAT does not keep the chain of a fragmented file.
    r.missing.iter().all(|m| name == "fat32" && m == "frag-a.bin")
}

#[test]
fn partitions_and_their_backup_table() {
    let (mut d, starts) = disk(&["ntfs", "ext4", "fat32", "exfat"]);
    for damaged in [false, true] {
        if damaged {
            d[..34 * 512].fill(0);
        }
        let s = run_scan(d.clone(), ScanOptions { existing: true, ..Default::default() });
        let t = s.table.read().unwrap().clone().unwrap();
        assert_eq!((t.kind, t.from_backup, t.partitions.len()), (TableKind::Gpt, damaged, 4));
        assert_eq!(s.volumes.read().unwrap().iter().map(|v| v.start).collect::<Vec<_>>(), starts);
        for n in ["ntfs", "ext4", "fat32", "exfat"] {
            let r = score(&s, &truth(n));
            assert!(complete(n, &r) && r.content == 0, "{n}: {r:?}");
        }
    }
}

#[test]
fn lost_partitions_are_found() {
    let (mut d, starts) = disk(&ALL);
    d[..34 * 512].fill(0);
    let end = d.len();
    d[end - 34 * 512..].fill(0);
    let s = run_scan(d, deep());
    dump(&s);
    let v = s.volumes.read().unwrap().clone();
    let lost: Vec<_> = v.iter().filter(|v| v.origin == Origin::Lost).map(|v| v.start).collect();
    assert_eq!(lost, starts, "{v:?}");
    for n in ALL {
        let r = score(&s, &truth(n));
        assert!(complete(n, &r) && r.content == 0, "{n}: {r:?}");
    }
    // Everything on them is lost to the user, whether deleted or not.
    assert!(s.entries.read().unwrap().iter().all(|e| matches!(e.state, State::Lost | State::Carved)));
    no_duplicates(&s, "lost partitions");
}

#[test]
fn ntfs_without_boot_sectors() {
    let mut d = image("ntfs");
    let end = d.len();
    d[..8192].fill(0);
    d[end - 4096..].fill(0);
    let s = run_scan(d, deep());
    dump(&s);
    let r = score(&s, &truth("ntfs"));
    assert_eq!((r.named, r.missing.len()), (r.of, 0), "{r:?}");
}

#[test]
fn a_deep_scan_adds_nothing_twice() {
    for n in ALL {
        let quick = run_scan(image(n), ScanOptions::default());
        let s = run_scan(image(n), deep());
        dump(&s);
        let r = score(&s, &truth(n).into_iter().filter(|t| t.deleted).collect::<Vec<_>>());
        assert!(complete(n, &r) && r.content == 0, "{n}: {r:?}");
        let count = |s: &Scan| s.entries.read().unwrap().iter().filter(|e| e.quality > Quality::Lost).count();
        assert_eq!(count(&quick), count(&s), "{n}");
    }
}

#[test]
fn files_without_a_file_system() {
    let mut d = vec![0u8; 3 << 20];
    let mut want = Vec::new();
    let mut names: Vec<_> = std::fs::read_dir(common::fixture("samples")).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    for (i, p) in names.iter().enumerate() {
        let b = std::fs::read(p).unwrap();
        let at = d.len();
        d.extend(&b);
        // Some follow each other at once, some after a hole.
        d.resize(d.len().next_multiple_of(4096) + (i % 3) * 8192, 0);
        want.push((p.file_name().unwrap().to_string_lossy().into_owned(), at as u64, b.len() as u64));
    }
    let s = run_scan(d, deep());
    dump(&s);
    let e = s.entries.read().unwrap();
    for (name, at, len) in &want {
        let f = e.iter().find(|e| e.layout.first_offset() == Some(*at)).unwrap_or_else(|| panic!("{name} at {at} is not found"));
        assert_eq!((f.size, f.quality, f.flags.has(Flags::STRUCTURE_OK)), (*len, Quality::Excellent, true), "{name}");
    }
    assert_eq!(e.len(), want.len(), "something extra");
    drop(e);

    // A search for photographs only.
    let photos = run_scan(std::fs::read(common::fixture("samples/photo.jpg")).unwrap(), ScanOptions { mode: Mode::Carve, types: vec!["images".into()], ..Default::default() });
    assert_eq!(photos.entries.read().unwrap().len(), 1);
}

#[test]
fn encrypted_and_empty_sources() {
    let mut d = vec![0u8; 1 << 20];
    d[..6].copy_from_slice(b"LUKS\xba\xbe");
    let s = run_scan(d, deep());
    assert_eq!(s.volumes.read().unwrap()[0].fs.as_ref().unwrap().kind, FsKind::Luks);
    assert!(s.volumes.read().unwrap()[0].error.is_some());

    let s = run_scan(vec![0u8; 1 << 20], deep());
    assert_eq!((s.status(), s.entries.read().unwrap().len()), (Status::Finished, 0));
    let s = Scan::new(xfdr_core::source::Media::from_bytes(Vec::new()), deep());
    assert!(s.run().is_err());
    assert_eq!((s.status(), s.error().unwrap().0), (Status::Failed, "unsupported"));
}

type Listed = Vec<(String, u64, State, Quality)>;

fn listed(s: &Scan) -> Listed {
    let mut v: Vec<_> = s.entries.read().unwrap().iter().map(|e| (e.path(), e.size, e.state, e.quality)).collect();
    v.sort();
    v
}

/// Every number ever given still leads to a file.
fn none_is_forgotten(s: &Scan) {
    let e = s.entries.read().unwrap();
    assert!(e.windows(2).all(|w| w[0].id < w[1].id));
    for id in 0..e.last().map_or(0, |e| e.id + 1) {
        assert!(Scan::by_id(&e, s.heir(id)).is_some(), "{id}");
    }
}

#[test]
fn a_longer_search_adds_to_a_shorter_one() {
    let images = ALL.map(|n| (n, image(n))).into_iter().chain(["ntfs-as-ntfs", "fat32-as-fat32", "ext4-as-ntfs"].map(|n| (n, reformatted(n))));
    for (n, data) in images {
        let s = run_scan(data.clone(), ScanOptions::default());
        let before: Vec<_> = s.entries.read().unwrap().iter().map(|e| (e.id, e.path(), e.size)).collect();
        let s = s.deeper(deep()).unwrap();
        s.run().unwrap();
        none_is_forgotten(&s);
        let e = s.entries.read().unwrap();
        for (id, path, size) in before {
            let x = Scan::by_id(&e, s.heir(id)).unwrap();
            assert_eq!((x.path(), x.size), (path, size), "{n}: {id}");
        }
        drop(e);
        assert_eq!(listed(&s), listed(&run_scan(data, deep())), "{n}");
        // Once more: there is nothing left to find.
        let again = s.deeper(deep()).unwrap();
        again.run().unwrap();
        let all = |s: &Scan| s.entries.read().unwrap().iter().map(|e| (e.id, e.path(), e.size, e.state, e.quality, e.flags)).collect::<Vec<_>>();
        assert_eq!(all(&s), all(&again), "{n}");
        let found = |s: &Scan| s.volumes.read().unwrap().iter().map(|v| (v.start, v.found)).collect::<Vec<_>>();
        assert_eq!(found(&s), found(&again), "{n}");
    }
}

/// A disk whose owner loses patience when it comes to a certain place.
struct Impatient {
    data: Vec<u8>,
    at: u64,
    scan: std::sync::Arc<std::sync::OnceLock<std::sync::Weak<Scan>>>,
}

impl xfdr_core::source::BlockSource for Impatient {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        buf.copy_from_slice(&self.data[offset as usize..][..buf.len()]);
        if buf.len() > 4 << 20
            && offset >= self.at
            && let Some(s) = self.scan.get().and_then(|s| s.upgrade())
        {
            s.ctl.cancel();
        }
        Ok(())
    }
}

#[test]
fn an_interrupted_search_goes_on_from_its_place() {
    let (mut d, _) = disk(&["ntfs", "ext4", "fat32"]);
    d[..34 * 512].fill(0);
    let end = d.len();
    d[end - 34 * 512..].fill(0);
    let whole = run_scan(d.clone(), deep());
    let link = std::sync::Arc::new(std::sync::OnceLock::new());
    let s = Scan::new(xfdr_core::source::Media::from_source(Impatient { data: d, at: end as u64 / 2, scan: link.clone() }, "test"), deep());
    link.set(std::sync::Arc::downgrade(&s)).unwrap();
    assert!(s.run().is_err());
    let at = s.swept();
    println!("stopped at {at} of {end}");
    assert!(s.status() == Status::Cancelled && at > 0 && at < end as u64 && !s.is_complete());
    // Volumes met before that are shown at once.
    assert!(s.entries.read().unwrap().iter().any(|e| e.path() == "docs/readme.txt"));
    let next = s.deeper(deep()).unwrap();
    next.run().unwrap();
    none_is_forgotten(&next);
    assert!(next.is_complete());
    no_duplicates(&next, "after an interruption");
    let good = |s: &Scan| listed(s).into_iter().filter(|e| e.3 >= Quality::Good && e.1 > 0).map(|e| (e.0, e.1)).collect::<std::collections::BTreeSet<_>>();
    let (a, b) = (good(&whole), good(&next));
    assert_eq!(a.difference(&b).collect::<Vec<_>>(), Vec::<&(String, u64)>::new());
}

#[test]
fn a_cancelled_scan_keeps_its_results() {
    let s = Scan::new(xfdr_core::source::Media::from_bytes(image("ntfs")), deep());
    s.ctl.cancel();
    assert!(s.run().is_err());
    assert_eq!(s.status(), Status::Cancelled);
}
