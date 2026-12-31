//! From an image to files on the disk, and back again from a session.

mod common;

use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;

use common::{image, run_scan, truth};
use xfdr_core::entry::{Entry, Flags, Kind, Layout, Quality, Segment, State};
use xfdr_core::filter::Filter;
use xfdr_core::recover::{Arrange, Job, Outcome, RecoverOptions, hash_file, verify_folder};
use xfdr_core::scan::ScanOptions;
use xfdr_core::source::Media;
use xfdr_core::text::Lang;
use xfdr_core::{report, session};

fn files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() { todo.push(p) } else { out.push(p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/")) }
        }
    }
    out.sort();
    out
}

#[test]
fn deleted_files_come_back_whole() {
    let s = run_scan(image("ntfs"), ScanOptions::default());
    let dir = tempfile::tempdir().unwrap();
    let list = s.entries.read().unwrap().clone();
    let job = Job::new(&s.media, dir.path(), &list, RecoverOptions::default()).unwrap();
    job.run(&s.media, list).unwrap();
    for r in job.results.lock().unwrap().iter() {
        println!("{r:?}");
    }
    for t in truth("ntfs").iter().filter(|t| t.deleted) {
        assert_eq!(hash_file(&job.root.join(&t.path)).unwrap(), t.sha256, "{}", t.path);
    }
    assert_eq!(job.files_done.load(Ordering::Relaxed), job.files_total);
    let (good, bad) = verify_folder(&job.root, |_, _| ()).unwrap();
    assert!(good >= 16 && bad == 0, "{good} {bad}");
    assert!(job.root.join("xfdr-report.json").exists() && job.root.join("xfdr-report.html").exists());
    // The time of change is the original one.
    let e = s.entries.read().unwrap().iter().find(|e| e.path() == "docs/readme.txt").unwrap().times.modified.unwrap();
    let m = fs::metadata(job.root.join("docs/readme.txt")).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap();
    assert!((m.as_millis() as i64 - e).abs() < 2000);
    // Nothing half-done is left behind, and nothing lies outside.
    assert!(files(dir.path()).iter().all(|f| !f.contains(".partial") && f.starts_with("Recovered ")));
}

fn file(name: &str, dir: &str, off: u64, len: u64) -> Entry {
    let mut e = Entry::new(name, dir.into(), Kind::File, State::Deleted);
    e.layout.push(Segment::Raw { off, len });
    e.size = len;
    e
}

#[test]
fn hostile_names_stay_inside() {
    let media = Media::from_bytes((0..100_000u32).map(|i| i as u8 | 1).collect());
    let mut list = vec![
        file("passwd", "../../../etc", 0, 10),
        file("..", "a/..", 10, 10),
        file("con", "NUL", 20, 10),
        file("a:b", "C:/Windows", 30, 10),
        file("same.txt", "x", 40, 10),
        file("same.txt", "x", 50, 10),
        file("SAME.TXT", "x", 60, 10),
        file("x", "", 70, 10),
        file("tail. ", "x", 80, 10),
        file(&"long".repeat(100), &"deep/".repeat(150), 90, 10),
    ];
    for (i, e) in list.iter_mut().enumerate() {
        e.id = i as u32;
    }
    let dir = tempfile::tempdir().unwrap();
    for arrange in [Arrange::Tree, Arrange::Flat, Arrange::Type] {
        let job = Job::new(&media, dir.path(), &list, RecoverOptions { arrange, ..Default::default() }).unwrap();
        job.run(&media, list.clone()).unwrap();
        let r = job.results.lock().unwrap().clone();
        assert!(r.iter().all(|r| r.outcome == Outcome::Saved), "{r:?}");
        let mut names: Vec<_> = r.iter().map(|r| r.saved_as.clone().unwrap()).map(|n| if cfg!(windows) { n.to_lowercase() } else { n }).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), list.len());
        for x in &r {
            let p = job.root.join(x.saved_as.as_ref().unwrap());
            assert_eq!(hash_file(&p).unwrap(), *x.sha256.as_ref().unwrap());
            assert!(p.canonicalize().unwrap().starts_with(&job.root));
        }
    }
    // Everything made is under the three folders of the three jobs.
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[test]
fn the_named_folder_is_made_and_never_shared() {
    let media = Media::from_bytes(vec![7; 1000]);
    let dir = tempfile::tempdir().unwrap();
    let want = dir.path().join("new").join("Спасённое");
    let opts = || RecoverOptions { exact: true, report: false, ..Default::default() };
    for name in ["Спасённое", "Спасённое (2)"] {
        let list = vec![file("a.txt", "x", 0, 10)];
        let job = Job::new(&media, &want, &list, opts()).unwrap();
        job.run(&media, list).unwrap();
        assert_eq!(job.root.file_name().unwrap(), name);
        assert_eq!(files(&job.root), ["x/a.txt"]);
    }
    // A disk has no name to give: a dated folder is made on it.
    let root = dir.path().ancestors().last().unwrap();
    assert!(root.file_name().is_none());
}

#[test]
fn trouble_is_reported_not_hidden() {
    let mut data = vec![0u8; 200_000];
    data[100_000..].fill(7);
    let media = Media::from_bytes(data);
    let mut hopeless = file("lost.bin", "", 0, 10);
    hopeless.quality = Quality::Lost;
    hopeless.flags |= Flags::NO_CONTENT;
    let mut sparse = file("sparse.bin", "", 100_000, 5000);
    sparse.layout.push(Segment::Zero { len: 40 << 20 });
    sparse.layout.push(Segment::Raw { off: 100_000, len: 100 });
    sparse.size = sparse.layout.len();
    let mut packed = file("packed.bin", "", 0, 0);
    packed.layout = Layout(vec![Segment::Packed { codec: xfdr_core::entry::Codec::Zstd, pieces: vec![(100_000, 4096)], size: 8192, skip: 0, len: 8192, sector: 0 }]);
    packed.size = 8192;
    let mut list = vec![file("zeros.bin", "", 0, 5000), hopeless, sparse, packed, file("beyond.bin", "", 199_000, 5000)];
    for (i, e) in list.iter_mut().enumerate() {
        e.id = i as u32;
    }
    let dir = tempfile::tempdir().unwrap();
    let job = Job::new(&media, dir.path(), &list, RecoverOptions::default()).unwrap();
    job.run(&media, list).unwrap();
    let r = job.results.lock().unwrap();
    let get = |n: &str| r.iter().find(|r| r.path == n).unwrap();
    assert_eq!(get("zeros.bin").outcome, Outcome::Blank);
    assert_eq!((get("lost.bin").outcome, &get("lost.bin").saved_as), (Outcome::Skipped, &None));
    assert_eq!((get("packed.bin").outcome, get("packed.bin").missing), (Outcome::Damaged, 8192));
    assert_eq!((get("beyond.bin").outcome, get("beyond.bin").missing), (Outcome::Damaged, 4000));
    assert_eq!(get("sparse.bin").outcome, Outcome::Saved);
    let b = fs::read(job.root.join("sparse.bin")).unwrap();
    assert_eq!((b.len(), b[4999], b[5000], b[b.len() - 1]), (5000 + (40 << 20) + 100, 7, 0, 7));
}

#[test]
fn a_session_brings_everything_back() {
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("disk.img");
    fs::write(&img, image("btrfs-zstd")).unwrap();
    let s = xfdr_core::scan::Scan::new(Media::open(img.to_str().unwrap()).unwrap(), ScanOptions::default());
    s.run().unwrap();
    let p = dir.path().join("new folder").join("deeper").join("night.xfdr");
    session::save(&s, &p, false).unwrap();
    assert!(session::save(&s, &p, false).is_err(), "an existing file must not be replaced");
    assert_eq!(session::header(&p).unwrap().entries, s.entries.read().unwrap().len());
    let back = session::load(&p, None).unwrap();
    let (a, b) = (s.entries.read().unwrap(), back.entries.read().unwrap());
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(b.iter()) {
        assert_eq!((x.path(), &x.layout, x.flags, x.times, x.quality), (y.path(), &y.layout, y.flags, y.times, y.quality));
        assert_eq!(common::sha(&s.media, x), common::sha(&back.media, y));
    }
    // A disk of another size has other contents at the same places.
    fs::write(dir.path().join("other.img"), vec![0; 5 << 20]).unwrap();
    assert!(session::load(&p, dir.path().join("other.img").to_str()).is_err());

    // Moved together with the image it still opens; with another disk under
    // the same name it does not.
    let away = tempfile::tempdir().unwrap();
    let moved = away.path().join(p.file_name().unwrap());
    fs::rename(&p, &moved).unwrap();

    let near = away.path().join("disk.img");
    fs::rename(&img, &near).unwrap();
    assert!(session::load(&moved, None).is_ok());
    let mut b = fs::read(&near).unwrap();
    b[0x1_0020] ^= 0xff;
    fs::write(&near, &b).unwrap();
    assert!(session::load(&moved, None).is_err(), "another serial number");
    assert!(session::load(&moved, near.to_str()).is_ok(), "the user knows better");
    fs::write(dir.path().join("junk.xfdr"), b"not a session").unwrap();
    assert!(session::load(&dir.path().join("junk.xfdr"), None).is_err());
}

#[test]
fn reports_are_well_formed() {
    let s = run_scan(image("fat32"), ScanOptions::default());
    let e = s.entries.read().unwrap();
    let order = Filter::default().apply(&e);
    let pick = || order.iter().map(|&i| &e[i as usize]);
    let mut json = Vec::new();
    report::scan_json(&mut json, &s, pick()).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(v["entries"].as_array().unwrap().len(), order.len());
    let mut csv = Vec::new();
    report::entries_csv(&mut csv, pick()).unwrap();
    assert_eq!(String::from_utf8(csv).unwrap().lines().count(), order.len() + 1);
    for (lang, word) in [(Lang::En, "Found: "), (Lang::Ru, "Нашлось: ")] {
        let mut html = Vec::new();
        report::scan_html(&mut html, lang, &s, &mut pick()).unwrap();
        let html = String::from_utf8(html).unwrap();
        assert!(html.contains("<span>docs/</span>Отчёт за год.txt") && html.contains(word));
    }
}
