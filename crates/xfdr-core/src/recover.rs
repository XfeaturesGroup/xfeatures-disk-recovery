//! Saving found files: only to a safe place, only as new files.

use std::collections::HashMap;
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::bytes::{hex, is_zero};
use crate::category::Family;
use crate::content::ContentReader;
use crate::control::{Control, Level, Stage, guarded, now_ms};
use crate::entry::{Entry, Kind, Quality, Segment};
use crate::error::{Error, Result};
use crate::guard;
use crate::source::Media;
use crate::text;
use crate::text::{Lang, Text};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Arrange {
    /// As they were: folders inside folders.
    #[default]
    Tree,
    /// A folder for each kind: Photos, Documents…
    Type,
    /// All in one folder.
    Flat,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecoverOptions {
    pub arrange: Arrange,
    /// Read every saved file back and compare.
    pub verify: bool,
    /// Try files graded "lost" as well.
    pub hopeless: bool,
    /// Write `xfdr-report.*` and `SHA256SUMS` beside the files.
    pub report: bool,
    /// Make the very folder that was named, not a dated one inside it. If it
    /// exists already, one with the next number is made beside it.
    pub exact: bool,
    /// Of the report and of the folders that get their names here.
    pub lang: Lang,
    /// Accept an unsafe destination. Never set by the web interface.
    #[serde(skip)]
    pub force: bool,
}

impl Default for RecoverOptions {
    fn default() -> Self {
        Self { arrange: Arrange::Tree, verify: true, hopeless: false, report: true, exact: false, lang: Lang::En, force: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Saved,
    /// Saved, but parts were unreadable or did not unpack.
    Damaged,
    /// Saved, but there is nothing in it except zeros.
    Blank,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileResult {
    pub id: u32,
    pub path: String,
    /// Relative to the folder of the recovery.
    pub saved_as: Option<String>,
    pub size: u64,
    pub sha256: Option<String>,
    pub quality: Quality,
    /// Percent of the content that nobody has overwritten.
    pub intact: u8,
    pub outcome: Outcome,
    /// Bytes replaced with zeros.
    pub missing: u64,
    pub error: Option<Text>,
}

/// One recovery, observable while it runs.
pub struct Job {
    pub ctl: Control,
    pub started_at: i64,
    pub root: PathBuf,
    pub files_total: u64,
    pub files_done: AtomicU64,
    pub bytes_written: AtomicU64,
    pub results: Mutex<Vec<FileResult>>,
    pub current: Mutex<String>,
    opts: RecoverOptions,
}

/// The folder every recovery makes for itself. A new folder cannot contain a
/// link or a mount point leading back to the scanned disk.
fn fresh_folder(dest: &Path, exact: bool, lang: Lang) -> Result<PathBuf> {
    let dated = || (dest, format!("{} {}", lang.pick("Recovered", "Спасённое"), chrono::Local::now().format("%Y-%m-%d %H-%M-%S")));
    let (parent, name) = match (dest.parent(), dest.file_name()) {
        (Some(p), Some(n)) if exact => (p, n.to_string_lossy().into_owned()),
        _ => dated(),
    };
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }
    for n in 1..1000 {
        let p = parent.join(if n == 1 { name.clone() } else { format!("{name} ({n})") });
        match fs::create_dir(&p) {
            Ok(()) => {
                owner::give(&p);
                return Ok(p.canonicalize().unwrap_or(p));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Internal("no free folder name".into()))
}

/// Makes a name every system accepts. `strict` applies the rules of Windows,
/// which the file systems of USB sticks follow on Linux too.
pub fn sanitize(name: &str, strict: bool) -> String {
    let mut s: String = name
        .chars()
        .map(|c| match c {
            '/' | '\0' => '_',
            // Control characters break terminals and scripts everywhere, and
            // direction marks disguise names ("exe.jpg").
            c if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') => '_',
            '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*' if strict => '_',
            c => c,
        })
        .collect();
    if strict {
        s.truncate(s.trim_end_matches([' ', '.']).len());
        let stem = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|r| matches!(r, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$") || numbered("COM") || numbered("LPT") {
            s.insert(0, '_');
        }
    }
    if s.is_empty() || s == "." || s == ".." {
        s = "_".repeat(s.len().max(1));
    }
    shorten(&s, 200)
}

/// At most `max` bytes, keeping the extension.
fn shorten(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.into();
    }
    let ext = crate::category::extension(s);
    let tail = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let mut n = max - tail.len();
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    format!("{}{tail}", &s[..n])
}

/// "name.txt" → "name (2).txt"
fn numbered(name: &str, n: u32) -> String {
    let ext = crate::category::extension(name);
    if n < 2 {
        name.into()
    } else if ext.is_empty() {
        format!("{name} ({n})")
    } else {
        format!("{} ({n}).{ext}", &name[..name.len() - ext.len() - 1])
    }
}

impl Job {
    /// Checks the destination and the space, and makes the folder.
    pub fn new(media: &Media, dest: &Path, entries: &[Entry], opts: RecoverOptions) -> Result<Self> {
        let d = guard::require(media, dest, opts.force)?;
        let need: u64 = entries.iter().map(on_disk).sum();
        if let Some(free) = d.free
            && need > free
        {
            return Err(Error::Unsupported(crate::imaging::no_room(need, free)));
        }
        let root = fresh_folder(dest, opts.exact, opts.lang)?;
        // The folder exists now, so its place is certain.
        if let Err(e) = guard::require(media, &root, opts.force) {
            let _ = fs::remove_dir(&root);
            return Err(e);
        }
        let ctl = Control::default();
        ctl.begin(Stage::Starting, entries.iter().map(|e| e.size).sum());
        Ok(Self {
            ctl,
            started_at: now_ms(),
            root,
            files_total: entries.iter().filter(|e| e.kind != Kind::Directory).count() as u64,
            files_done: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
            results: Mutex::new(Vec::new()),
            current: Mutex::new(String::new()),
            opts,
        })
    }

    /// Saves everything on the calling thread. Failures of single files are
    /// recorded; only a lost device, a full disk or a cancellation stop it.
    pub fn run(&self, media: &Media, mut entries: Vec<Entry>) -> Result<()> {
        // In the order of the disk: gentler on a failing drive, faster on any.
        entries.sort_by_key(|e| (e.kind != Kind::Directory, e.layout.first_offset().unwrap_or(0)));
        let mut dirs = Dirs { root: &self.root, made: HashMap::new(), strict: cfg!(windows) };
        let mut fatal = Ok(());
        for e in &entries {
            if let Err(x) = self.ctl.checkpoint() {
                fatal = Err(x);
                break;
            }
            if e.kind == Kind::Directory {
                if self.opts.arrange == Arrange::Tree {
                    let _ = dirs.make(&e.path());
                }
                continue;
            }
            if let Ok(mut c) = self.current.lock() {
                *c = e.path();
            }
            let r = if e.quality == Quality::Lost && !self.opts.hopeless {
                result(e, Outcome::Skipped, None)
            } else {
                match guarded(|| self.save(media, e, &mut dirs)) {
                    Ok(r) => r,
                    Err(x) => {
                        let r = result(e, Outcome::Failed, Some(x.text()));
                        if is_fatal(&x) || media.is_lost() {
                            fatal = Err(if media.is_lost() { Error::DeviceLost } else { x });
                        }
                        r
                    }
                }
            };
            if let Ok(mut v) = self.results.lock() {
                v.push(r);
            }
            self.files_done.fetch_add(1, Ordering::Relaxed);
            if fatal.is_err() {
                break;
            }
        }
        if self.opts.report
            && let Err(e) = self.write_report(media)
        {
            self.ctl.log(Level::Warn, text!("The report was not written.", "Отчёт не записан."));
            self.ctl.log(Level::Warn, e.text());
        }
        self.ctl.begin(Stage::Done, 0);
        fatal
    }

    fn save(&self, media: &Media, e: &Entry, dirs: &mut Dirs) -> Result<FileResult> {
        let dir = match self.opts.arrange {
            Arrange::Tree => e.dir.to_string(),
            Arrange::Type => Family::of(e.category).name(self.opts.lang).to_string(),
            Arrange::Flat => String::new(),
        };
        let folder = dirs.make(&dir)?;
        let name = match e.kind {
            // Links are kept as text: a real one could lead anywhere.
            Kind::Symlink => format!("{}.symlink", e.name),
            _ => e.name.clone(),
        };
        let part = folder.join(format!(".xfdr-{}.partial", e.id));
        let r = self.write(media, e, &part).and_then(|(sha, missing, blank)| {
            let target = settle(&part, &folder, &name, dirs.strict)?;
            Ok((sha, missing, blank, target))
        });
        let (sha, missing, blank, target) = match r {
            Ok(v) => v,
            Err(x) => {
                let _ = fs::remove_file(&part);
                return Err(x);
            }
        };
        let mut r = result(
            e,
            if missing > 0 {
                Outcome::Damaged
            } else if blank {
                Outcome::Blank
            } else {
                Outcome::Saved
            },
            None,
        );
        r.saved_as = Some(target.strip_prefix(&self.root).unwrap_or(&target).to_string_lossy().replace('\\', "/"));
        r.sha256 = Some(sha);
        r.missing = missing;
        Ok(r)
    }

    fn write(&self, media: &Media, e: &Entry, part: &Path) -> Result<(String, u64, bool)> {
        const CHUNK: usize = 1 << 20;
        let mut out = OpenOptions::new().write(true).read(true).create_new(true).open(part)?;
        owner::give_file(&out);
        let sparse = e.layout.0.iter().any(|s| matches!(s, Segment::Zero { len } if *len >= CHUNK as u64)) || e.layout.len().saturating_add(CHUNK as u64) < e.size;
        if sparse {
            crate::device::set_sparse(&out);
        }
        let mut r = ContentReader::new(media, e);
        let mut buf = vec![0u8; CHUNK.min(e.size.max(1) as usize)];
        let mut hash = Sha256::new();
        let (mut pos, mut missing, mut blank) = (0u64, 0u64, e.size > 0);
        while pos < e.size {
            self.ctl.checkpoint()?;
            let (n, dmg) = r.read(pos, &mut buf);
            if n == 0 {
                break;
            }
            if media.is_lost() {
                return Err(Error::DeviceLost);
            }
            missing += dmg.unreadable + dmg.undecoded;
            hash.update(&buf[..n]);
            let zero = is_zero(&buf[..n]);
            blank &= zero;
            if zero && sparse {
                out.seek(SeekFrom::Current(n as i64))?;
            } else {
                out.write_all(&buf[..n])?;
            }
            pos += n as u64;
            self.ctl.advance(n as u64);
            self.bytes_written.fetch_add(n as u64, Ordering::Relaxed);
        }
        out.set_len(e.size)?;
        let sha = hex(&hash.finalize());
        if self.opts.verify {
            out.flush()?;
            out.seek(SeekFrom::Start(0))?;
            let mut h = Sha256::new();
            loop {
                let n = out.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
                self.ctl.checkpoint()?;
            }
            if hex(&h.finalize()) != sha {
                return Err(Error::Unsupported(text!(
                    "The copy differs from what was read: the disk it is written to is unreliable.",
                    "Копия отличается от прочитанного: диск, на который пишем, ненадёжен."
                )));
            }
        }
        // Times are a courtesy; a file system that refuses them is no error.
        let _ = out.set_times(times(e));
        Ok((sha, missing, blank))
    }

    fn write_report(&self, media: &Media) -> Result<()> {
        let results = self.results.lock().map(|r| r.clone()).unwrap_or_default();
        let new = |name: &str| OpenOptions::new().write(true).create_new(true).open(self.root.join(name)).inspect(owner::give_file);
        let mut sums = String::new();
        for r in &results {
            if let (Some(s), Some(p)) = (&r.sha256, &r.saved_as) {
                sums.push_str(&format!("{s}  {p}\n"));
            }
        }
        if !sums.is_empty() {
            new("SHA256SUMS")?.write_all(sums.as_bytes())?;
        }
        crate::report::recovery_json(new("xfdr-report.json")?, media.label(), self.started_at, &results)?;
        crate::report::recovery_html(new("xfdr-report.html")?, self.opts.lang, media.label(), self.started_at, self.opts.verify, &results)?;
        Ok(())
    }

    /// Whether a report is written beside the files.
    pub fn has_report(&self) -> bool {
        self.opts.report
    }

    pub fn count(&self, o: Outcome) -> usize {
        self.results.lock().map(|r| r.iter().filter(|x| x.outcome == o).count()).unwrap_or(0)
    }
}

fn result(e: &Entry, outcome: Outcome, error: Option<Text>) -> FileResult {
    FileResult { id: e.id, path: e.path(), saved_as: None, size: e.size, sha256: None, quality: e.quality, intact: e.intact, outcome, missing: 0, error }
}

/// Space a file will take: holes are left out.
fn on_disk(e: &Entry) -> u64 {
    let holes: u64 = e.layout.0.iter().map(|s| if let Segment::Zero { len } = s { *len } else { 0 }).sum();
    e.size.min(e.layout.len()).saturating_sub(holes)
}

/// Errors after which every next file would fail the same way.
fn is_fatal(e: &Error) -> bool {
    match e {
        Error::Cancelled | Error::DeviceLost => true,
        Error::Io(e) => matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::ReadOnlyFilesystem),
        _ => false,
    }
}

/// Reading a disk takes the rights of root, but what was saved should belong
/// to the person who asked for it, not to root.
#[cfg(unix)]
pub mod owner {
    use std::fs::File;
    use std::os::unix::fs::{MetadataExt, fchown, lchown};
    use std::path::{Path, PathBuf};
    use std::sync::LazyLock;

    struct Person {
        uid: u32,
        gid: u32,
        home: PathBuf,
    }

    /// Who ran `sudo` or `pkexec`, if anybody.
    fn asker() -> Option<Person> {
        let id = |name: &str| std::env::var(name).ok()?.parse::<u32>().ok();
        let uid = id("SUDO_UID").or_else(|| id("PKEXEC_UID")).filter(|&u| u != 0)?;
        // The variables mean something only to root; anyone else could not
        // give files away.
        if std::fs::metadata("/proc/self").ok()?.uid() != 0 {
            return None;
        }
        // Users of a company's directory are not in this file.
        let users = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
        let line = users.lines().map(|l| l.split(':').collect::<Vec<_>>()).find(|f| f.get(2).and_then(|u| u.parse().ok()) == Some(uid));
        let field = |n: usize| line.as_ref().and_then(|l| l.get(n).copied());
        let name = std::env::var("SUDO_USER").unwrap_or_default();
        Some(Person { uid, gid: id("SUDO_GID").or_else(|| field(3)?.parse().ok())?, home: field(5).map_or_else(|| Path::new("/home").join(name), PathBuf::from) })
    }

    static OWNER: LazyLock<Option<Person>> = LazyLock::new(asker);

    /// The home folder of that person, and not of root.
    pub fn home() -> Option<PathBuf> {
        OWNER.as_ref().map(|p| p.home.clone()).filter(|h| h.is_dir()).or_else(|| std::env::var_os("HOME").map(PathBuf::from))
    }

    /// File systems without owners refuse, and that is fine.
    pub fn give(p: &Path) {
        if let Some(o) = &*OWNER {
            let _ = lchown(p, Some(o.uid), Some(o.gid));
        }
    }

    pub fn give_file(f: &File) {
        if let Some(o) = &*OWNER {
            let _ = fchown(f, Some(o.uid), Some(o.gid));
        }
    }
}

#[cfg(not(unix))]
pub mod owner {
    pub fn home() -> Option<std::path::PathBuf> {
        std::env::var_os("USERPROFILE").map(Into::into)
    }
    pub fn give(_: &std::path::Path) {}
    pub fn give_file(_: &std::fs::File) {}
}

fn times(e: &Entry) -> FileTimes {
    let at = |ms: i64| if ms >= 0 { UNIX_EPOCH.checked_add(Duration::from_millis(ms as u64)) } else { None };
    let mut t = FileTimes::new();
    if let Some(m) = e.times.modified.or(e.times.created).and_then(at) {
        t = t.set_modified(m);
    }
    if let Some(a) = e.times.accessed.and_then(at) {
        t = t.set_accessed(a);
    }
    #[cfg(windows)]
    if let Some(c) = e.times.created.and_then(at) {
        use std::os::windows::fs::FileTimesExt;
        t = t.set_created(c);
    }
    t
}

/// Gives a finished file its name, or the nearest free one.
fn settle(part: &Path, folder: &Path, name: &str, strict: bool) -> Result<PathBuf> {
    let mut clean = sanitize(name, strict);
    let mut n = 1;
    loop {
        let target = folder.join(numbered(&clean, n));
        // The folder was created by this job and nobody else writes there.
        if target.symlink_metadata().is_ok() {
            n += 1;
            if n > 100_000 {
                return Err(Error::Internal("no free name".into()));
            }
            continue;
        }
        match fs::rename(part, &target) {
            Ok(()) => return Ok(target),
            // A Windows file system mounted on Linux.
            Err(_) if clean != sanitize(name, true) => clean = sanitize(name, true),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Folders already made, by their original path.
struct Dirs<'a> {
    root: &'a Path,
    made: HashMap<String, PathBuf>,
    strict: bool,
}

impl Dirs<'_> {
    fn make(&mut self, dir: &str) -> Result<PathBuf> {
        if dir.is_empty() {
            return Ok(self.root.to_path_buf());
        }
        if let Some(p) = self.made.get(dir) {
            return Ok(p.clone());
        }
        let (up, name) = dir.rsplit_once('/').unwrap_or(("", dir));
        // Endless nesting comes only from damaged data.
        let parent = if dir.matches('/').count() > 100 { self.root.to_path_buf() } else { self.make(up)? };
        let mut p = parent.clone();
        // On Windows most programs stop at 260 characters.
        if parent.as_os_str().len() < self.root.as_os_str().len() + 150 {
            let mut clean = shorten(&sanitize(name, self.strict), 100);
            let mut n = 1;
            loop {
                p = parent.join(if n == 1 { clean.clone() } else { format!("{clean} ({n})") });
                match fs::create_dir(&p) {
                    Ok(()) => {
                        owner::give(&p);
                        break;
                    }
                    // Made for another spelling of the same name, or taken by a file.
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        if p.is_dir() {
                            break;
                        }
                        n += 1;
                    }
                    Err(_) if clean != sanitize(name, true) && !self.strict => clean = shorten(&sanitize(name, true), 100),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        self.made.insert(dir.to_string(), p.clone());
        Ok(p)
    }
}

/// Checks files against `SHA256SUMS` in a folder: `(good, bad or missing)`.
pub fn verify_folder(dir: &Path, mut each: impl FnMut(&str, bool)) -> Result<(usize, usize)> {
    let sums = fs::read_to_string(dir.join("SHA256SUMS"))?;
    let (mut good, mut bad) = (0, 0);
    for line in sums.lines() {
        let Some((want, name)) = line.split_once("  ") else { continue };
        let ok = hash_file(&dir.join(name)).is_ok_and(|h| h == want);
        each(name, ok);
        if ok { good += 1 } else { bad += 1 }
    }
    Ok((good, bad))
}

pub fn hash_file(p: &Path) -> io::Result<String> {
    let mut f = File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(hex(&h.finalize())),
            n => h.update(&buf[..n]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_safe() {
        for (raw, lax, strict) in [
            ("photo.jpg", "photo.jpg", "photo.jpg"),
            ("a:b?.txt", "a:b?.txt", "a_b_.txt"),
            ("../../etc/passwd", ".._.._etc_passwd", ".._.._etc_passwd"),
            ("..", "__", "_"),
            ("CON", "CON", "_CON"),
            ("con.txt", "con.txt", "_con.txt"),
            ("com1.log", "com1.log", "_com1.log"),
            ("common.log", "common.log", "common.log"),
            ("dots...", "dots...", "dots"),
            ("a\u{202e}gpj.exe", "a_gpj.exe", "a_gpj.exe"),
            ("line\nbreak", "line_break", "line_break"),
            ("", "_", "_"),
        ] {
            assert_eq!((sanitize(raw, false), sanitize(raw, true)), (lax.into(), strict.into()), "{raw:?}");
        }
        let long = format!("{}.jpeg", "я".repeat(300));
        let s = sanitize(&long, true);
        assert!(s.len() <= 200 && s.ends_with(".jpeg"));
        assert_eq!(numbered("a.tar.gz", 2), "a.tar (2).gz");
        assert_eq!(numbered("noext", 3), "noext (3)");
    }
}
