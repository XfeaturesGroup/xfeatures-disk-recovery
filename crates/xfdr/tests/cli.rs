//! The program itself, run the way people and scripts run it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use sha2::{Digest, Sha256};

fn fixtures() -> PathBuf {
    let root = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    PathBuf::from(root).join("../xfdr-core/tests/fixtures")
}

fn image(name: &str, to: &Path) -> PathBuf {
    let f = std::fs::File::open(fixtures().join(format!("{name}.img.zst"))).unwrap();
    let mut v = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(std::io::BufReader::new(f)).unwrap().read_to_end(&mut v).unwrap();
    let p = to.join(format!("{name}.img"));
    std::fs::write(&p, v).unwrap();
    p
}

fn truth(name: &str) -> Vec<Value> {
    serde_json::from_slice(&std::fs::read(fixtures().join(format!("{name}.json"))).unwrap()).unwrap()
}

fn xfdr(args: &[&str]) -> Output {
    let exe = std::env::var_os("XFDR_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_xfdr").into());
    Command::new(exe).args(args).args(["--lang", "en"]).output().unwrap()
}

fn ok(args: &[&str]) -> String {
    let o = xfdr(args);
    let text = String::from_utf8(o.stdout).unwrap();
    assert!(o.status.success(), "{args:?}: {:?}\n{text}\n{}", o.status, String::from_utf8_lossy(&o.stderr));
    text
}

fn path_of(e: &Value) -> String {
    let (d, n) = (e["dir"].as_str().unwrap(), e["name"].as_str().unwrap());
    if d.is_empty() { n.into() } else { format!("{d}/{n}") }
}

fn sha(p: &Path) -> String {
    Sha256::digest(std::fs::read(p).unwrap()).iter().map(|b| format!("{b:02x}")).collect()
}

fn only_dir(p: &Path) -> PathBuf {
    let mut d: Vec<_> = std::fs::read_dir(p).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(d.len(), 1, "{d:?}");
    d.pop().unwrap()
}

#[test]
fn from_a_disk_to_files() {
    let dir = tempfile::tempdir().unwrap();
    let img = image("ntfs", dir.path());
    let before = sha(&img);
    let (img_s, out) = (img.to_str().unwrap(), dir.path().join("rescued"));
    let session = dir.path().join("s.xfdr");

    let found: Value = serde_json::from_str(&ok(&["scan", img_s, "--json", "--save", session.to_str().unwrap()])).unwrap();
    let files = found["entries"].as_array().unwrap();
    let deleted: Vec<Value> = truth("ntfs").into_iter().filter(|t| t["deleted"] == true && t["size"] != 0).collect();
    for t in &deleted {
        assert!(files.iter().any(|f| path_of(f) == t["path"]), "{} is not listed", t["path"]);
    }

    // From the saved search, without scanning again.
    ok(&["recover", session.to_str().unwrap(), "-o", out.to_str().unwrap(), "--yes", "--quiet"]);
    let root = only_dir(&out);
    let saved = walk(&root);
    let mut missing = Vec::new();
    for t in &deleted {
        if !saved.iter().any(|p| sha(p) == t["sha256"]) {
            missing.push(t["path"].to_string());
        }
    }
    assert!(missing.is_empty(), "not saved: {missing:?}");

    // The report lets the copies be checked later; a changed file is noticed.
    let root_s = root.to_str().unwrap();
    ok(&["verify", root_s]);
    let victim = saved.iter().find(|p| std::fs::metadata(p).unwrap().len() > 1000 && p.extension().is_some_and(|e| e == "jpg")).unwrap();
    let mut b = std::fs::read(victim).unwrap();
    b[500] ^= 1;
    std::fs::write(victim, b).unwrap();
    assert!(!xfdr(&["verify", root_s]).status.success());

    assert_eq!(sha(&img), before, "the image must not change");
}

fn walk(p: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(p).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() { out.extend(walk(&p)) } else { out.push(p) }
    }
    out
}

#[test]
fn lists_and_reports() {
    let dir = tempfile::tempdir().unwrap();
    let img = image("exfat", dir.path());
    let (img, session) = (img.to_str().unwrap(), dir.path().join("s.xfdr"));
    let session = session.to_str().unwrap();
    let text = ok(&["scan", img, "--save", session, "--no-color"]);
    assert!(!text.contains('\u{1b}'), "colours must be off: {text:?}");
    let all: Value = serde_json::from_str(&ok(&["show", session, "--json"])).unwrap();
    let jpg: Value = serde_json::from_str(&ok(&["show", session, "--json", "--ext", "jpg"])).unwrap();
    let n = |v: &Value| v["entries"].as_array().unwrap().len();
    assert!(n(&jpg) > 0 && n(&jpg) < n(&all));
    ok(&["show", session, "--tree"]);
    for f in ["csv", "json", "html"] {
        // A folder that is not there yet is made.
        let p = dir.path().join("reports").join(format!("list.{f}"));
        ok(&["export", session, "-o", p.to_str().unwrap()]);
        assert!(std::fs::metadata(&p).unwrap().len() > 100);
        assert!(!xfdr(&["export", session, "-o", p.to_str().unwrap()]).status.success(), "must not replace a file");
    }
}

#[test]
fn speaks_the_language_it_is_asked_to() {
    let dir = tempfile::tempdir().unwrap();
    let img = image("exfat", dir.path());
    let out = dir.path().join("out");
    let exe = std::env::var_os("XFDR_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_xfdr").into());
    let run = |args: &[&str]| Command::new(&exe).args(args).args(["--lang", "ru"]).output().unwrap();
    let o = run(&["recover", img.to_str().unwrap(), "-o", out.to_str().unwrap(), "--yes"]);
    assert!(o.status.success(), "{o:?}");
    let root = only_dir(&out);
    assert!(root.file_name().unwrap().to_str().unwrap().starts_with("Спасённое "), "{root:?}");
    let page = std::fs::read_to_string(root.join("xfdr-report.html")).unwrap();
    assert!(page.contains("<html lang=\"ru\"") && page.contains("Спасено"), "{}", &page[..600.min(page.len())]);
    // Files of no use to a person are left out, and it is said how to get them.
    let list = String::from_utf8(run(&["scan", img.to_str().unwrap(), "--limit", "3"]).stdout).unwrap();
    assert!(list.contains("--service"), "{list}");
    // A failure tells other programs both languages.
    let o = run(&["scan", dir.path().join("nothing.img").to_str().unwrap(), "--json"]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!((v["error"].as_str(), v["message"].is_string(), v["ru"].is_string()), (Some("not_found"), true, true), "{v}");
}

#[test]
fn an_image_is_an_exact_copy() {
    let dir = tempfile::tempdir().unwrap();
    let img = image("fat16", dir.path());
    let copy = dir.path().join("copies").join("fat.img");
    ok(&["image", img.to_str().unwrap(), copy.to_str().unwrap(), "--quiet"]);
    assert_eq!(sha(&img), sha(&copy));
    assert!(!xfdr(&["image", img.to_str().unwrap(), copy.to_str().unwrap(), "--quiet"]).status.success(), "must not replace a file");
    let hex = ok(&["hex", img.to_str().unwrap(), "--offset", "0x1f0", "--length", "16"]);
    assert!(hex.to_lowercase().contains("55 aa"), "{hex}");
}

#[test]
fn mistakes_end_with_a_code_and_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let o = xfdr(&["scan", dir.path().join("nothing.img").to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("not found"), "{o:?}");
    let o = xfdr(&["scan", dir.path().join("nothing.img").to_str().unwrap(), "--json"]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["error"], "not_found");
    // A device is never a file to write an image to.
    let img = image("fat16", dir.path());
    let device = if cfg!(windows) { r"\\.\PhysicalDrive9" } else { "/dev/xfdr-no-such" };
    assert_eq!(xfdr(&["image", img.to_str().unwrap(), device]).status.code(), Some(4));
    // Garbage is searched like any disk, and nothing is found.
    let junk = dir.path().join("junk.img");
    std::fs::write(&junk, vec![0xa5; 3_000_001]).unwrap();
    let v: Value = serde_json::from_str(&ok(&["scan", junk.to_str().unwrap(), "--deep", "--json"])).unwrap();
    assert_eq!(v["entries"].as_array().unwrap().len(), 0);
}

#[test]
fn help_speaks_both_languages() {
    let exe = std::env::var_os("XFDR_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_xfdr").into());
    let help = |lang: &str| String::from_utf8(Command::new(&exe).args(["--help", "--lang", lang]).output().unwrap().stdout).unwrap();
    assert!(help("ru").contains("Находит удалённые файлы"));
    assert!(help("en").contains("Finds deleted files"));
    for c in ["bash", "zsh", "fish", "powershell"] {
        assert!(ok(&["completions", c]).contains("xfdr"));
    }
    let formats: Value = serde_json::from_str(&ok(&["formats", "--json"])).unwrap();
    assert!(formats.as_array().unwrap().len() > 50);
    ok(&["disks", "--json"]);
    ok(&["doctor"]);
}

/// `xfdr … | head` closes the pipe while there is still something to print.
#[test]
fn work_goes_on_when_nobody_reads() {
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let img = image("ntfs", dir.path());
    let (img, out) = (img.to_str().unwrap(), dir.path().join("rescued"));
    let exe = std::env::var_os("XFDR_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_xfdr").into());
    let unheard = |args: &[&str]| {
        let mut c = Command::new(&exe).args(args).args(["--lang", "en"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        drop(c.stdout.take());
        let o = c.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(o.status.success() && !said.contains("panicked"), "{args:?}: {:?}\n{said}", o.status);
    };
    for args in [&["scan", img][..], &["scan", img, "--json"], &["formats"], &["hex", img, "--length", "65536"], &["completions", "bash"], &["--help"]] {
        unheard(args);
    }
    unheard(&["recover", img, "-o", out.to_str().unwrap(), "--yes"]);
    let saved = only_dir(&out);
    ok(&["verify", saved.to_str().unwrap()]);
    assert!(std::fs::read_dir(&saved).unwrap().count() > 1, "{saved:?}");
}

/// A list that did not fit on the disk must not look like a whole one.
#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_under_the_output_is_told() {
    let exe = std::env::var_os("XFDR_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_xfdr").into());
    let full = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
    let o = Command::new(exe).args(["formats", "--lang", "en"]).stdout(full).stderr(std::process::Stdio::piped()).spawn().unwrap().wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.code() == Some(1) && said.contains("could not be written") && !said.contains("panicked"), "{:?}\n{said}", o.status);
}
