#![allow(dead_code)]

use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use xfdr_core::bytes::hex;
use xfdr_core::content::ContentReader;
use xfdr_core::control::Control;
use xfdr_core::entry::{Entry, Kind, State};
use xfdr_core::fs::{self, FsOptions, ScanCtx};
use xfdr_core::source::{Media, Volume};

pub fn fixture(name: &str) -> PathBuf {
    // At run time too: test programs built on one system are run on another.
    let root = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    PathBuf::from(root).join("tests/fixtures").join(name)
}

pub fn image(name: &str) -> Vec<u8> {
    let f = std::fs::File::open(fixture(&format!("{name}.img.zst"))).unwrap();
    let mut d = ruzstd::decoding::StreamingDecoder::new(std::io::BufReader::new(f)).unwrap();
    let mut v = Vec::new();
    d.read_to_end(&mut v).unwrap();
    v
}

#[derive(Deserialize, Debug, Clone)]
pub struct Truth {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub deleted: bool,
    pub fragmented: bool,
}

pub fn truth(name: &str) -> Vec<Truth> {
    serde_json::from_slice(&std::fs::read(fixture(&format!("{name}.json"))).unwrap()).unwrap()
}

pub fn scan_fs(media: &Media, opts: FsOptions) -> Vec<Entry> {
    let vol = Volume::whole(media);
    let mut info = fs::detect(&vol).expect("file system not recognized");
    let out = Mutex::new(Vec::new());
    let ctl = Control::default();
    let sink = |v: Vec<Entry>| out.lock().unwrap().extend(v);
    fs::scan(&ScanCtx { vol: &vol, index: 0, ctl: &ctl, opts, sink: &sink }, &mut info).unwrap();
    println!("{info:?}");
    out.into_inner().unwrap()
}

pub fn sha(media: &Media, e: &Entry) -> String {
    let mut r = ContentReader::new(media, e);
    let b = r.head(e.size as usize);
    hex(&Sha256::digest(&b))
}

pub struct Expect {
    except: Vec<String>,
    /// Names are not kept by this file system after deletion.
    pub by_content: bool,
}

impl Expect {
    pub fn all() -> Self {
        Self { except: Vec::new(), by_content: false }
    }
    pub fn content_only() -> Self {
        Self { except: Vec::new(), by_content: true }
    }
    pub fn except(mut self, p: &[&str]) -> Self {
        self.except = p.iter().map(|s| s.to_string()).collect();
        self
    }
}

/// Every deleted file must be listed under its own path with its own content.
pub fn check(name: &str, expect: Expect) {
    let media = Media::from_bytes(image(name));
    let entries = scan_fs(&media, FsOptions::default());
    for e in &entries {
        println!("{:?} {:?} {} {} [{}] {:?}", e.state, e.kind, e.path(), e.size, e.origin, e.flags.names());
    }
    let mut problems = Vec::new();
    for t in truth(name) {
        let same: Vec<_> = entries.iter().filter(|e| e.path() == t.path && e.kind == Kind::File).collect();
        if !t.deleted {
            if same.iter().any(|e| e.state != State::Existing) {
                problems.push(format!("{} is alive but listed as deleted", t.path));
            }
            continue;
        }
        if expect.by_content {
            if t.size > 0 && !entries.iter().any(|e| e.size == t.size && sha(&media, e) == t.sha256) {
                problems.push(format!("content of {} is not found", t.path));
            }
            continue;
        }
        if same.is_empty() {
            problems.push(format!("{} is not found", t.path));
        } else if !same.iter().any(|e| e.size == t.size && sha(&media, e) == t.sha256) && !expect.except.contains(&t.path) {
            problems.push(format!("{} has wrong content (size {} of {})", t.path, same[0].size, t.size));
        }
    }
    assert!(problems.is_empty(), "{name}:\n{}", problems.join("\n"));

    // Asked for live files too, the scan must read them correctly as well.
    let all = scan_fs(&media, FsOptions { existing: true, ..Default::default() });
    for t in truth(name).iter().filter(|t| !t.deleted) {
        let e = all.iter().find(|e| e.path() == t.path && e.state == State::Existing).unwrap_or_else(|| panic!("{name}: live {} is missing", t.path));
        assert_eq!((e.size, sha(&media, e)), (t.size, t.sha256.clone()), "{name}: live {}", t.path);
    }
}

/// An image after a quick format: the original plus the blocks that changed.
pub fn reformatted(name: &str) -> Vec<u8> {
    let mut v = image(name.split("-as-").next().unwrap());
    let f = std::fs::File::open(fixture(&format!("{name}.patch.zst"))).unwrap();
    let mut p = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(std::io::BufReader::new(f)).unwrap().read_to_end(&mut p).unwrap();
    for c in p.chunks(4104) {
        let o = u64::from_le_bytes(c[..8].try_into().unwrap()) as usize;
        v[o..o + 4096].copy_from_slice(&c[8..]);
    }
    v
}

pub fn run_scan(data: Vec<u8>, opts: xfdr_core::scan::ScanOptions) -> std::sync::Arc<xfdr_core::scan::Scan> {
    let s = xfdr_core::scan::Scan::new(Media::from_bytes(data), opts);
    s.run().unwrap();
    s
}

#[derive(Debug, Default, PartialEq)]
pub struct Score {
    /// Right path and content.
    pub named: usize,
    /// Right content only.
    pub content: usize,
    pub of: usize,
    pub missing: Vec<String>,
}

/// Compares what a scan found with what had been on the volume.
pub fn score(s: &xfdr_core::scan::Scan, truth: &[Truth]) -> Score {
    let entries = s.entries.read().unwrap();
    let mut r = Score::default();
    for t in truth.iter().filter(|t| t.size > 0) {
        r.of += 1;
        let same: Vec<_> = entries.iter().filter(|e| e.size == t.size && sha(&s.media, e) == t.sha256).collect();
        if same.iter().any(|e| e.path() == t.path) {
            r.named += 1;
        } else if !same.is_empty() {
            r.content += 1;
        } else {
            r.missing.push(t.path.clone());
        }
    }
    r
}
