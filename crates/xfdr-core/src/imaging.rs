//! A copy of a whole disk into a file, for disks that may not live long.
//!
//! The healthy parts are copied first, fast and without lingering at errors;
//! only then are the bad areas approached, in ever smaller steps. Progress is
//! kept in a map file in the format of GNU ddrescue, so a copy can be
//! continued later, by this program or by ddrescue itself.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::bytes::is_zero;
use crate::control::{Control, Level, Stage, cell, guarded};
use crate::device;
use crate::error::{Error, Result};
use crate::guard;
use crate::source::Media;
use crate::text;
use crate::text::{Size, Text};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[repr(u8)]
pub enum Status {
    Untried = b'?',
    /// A large block failed; its edges are still to be tried.
    Untrimmed = b'*',
    /// Between two bad sectors; still to be read one by one.
    Unscraped = b'/',
    Bad = b'-',
    Copied = b'+',
}

impl Status {
    fn parse(c: &str) -> Option<Self> {
        [Status::Untried, Status::Untrimmed, Status::Unscraped, Status::Bad, Status::Copied].into_iter().find(|s| c.as_bytes() == [*s as u8])
    }
}

/// Which part of the disk is in what state: start → (end, status).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RescueMap {
    len: u64,
    runs: BTreeMap<u64, (u64, Status)>,
}

impl RescueMap {
    pub fn new(len: u64) -> Self {
        Self { len, runs: if len > 0 { BTreeMap::from([(0, (len, Status::Untried))]) } else { BTreeMap::new() } }
    }

    pub fn set(&mut self, r: Range<u64>, s: Status) {
        let r = r.start..r.end.min(self.len);
        if r.is_empty() {
            return;
        }
        // Cut the runs at both ends, drop what lies between, glue neighbours.
        for at in [r.start, r.end] {
            if let Some((&a, &(b, t))) = self.runs.range(..at).next_back()
                && b > at
            {
                self.runs.insert(a, (at, t));
                self.runs.insert(at, (b, t));
            }
        }
        let inside: Vec<u64> = self.runs.range(r.clone()).map(|x| *x.0).collect();
        for k in inside {
            self.runs.remove(&k);
        }
        let (mut start, mut end) = (r.start, r.end);
        if let Some((&a, &(b, t))) = self.runs.range(..start).next_back()
            && b == start
            && t == s
        {
            self.runs.remove(&a);
            start = a;
        }
        if let Some(&(b, t)) = self.runs.get(&end)
            && t == s
        {
            self.runs.remove(&end);
            end = b;
        }
        self.runs.insert(start, (end, s));
    }

    pub fn of(&self, s: Status) -> Vec<Range<u64>> {
        self.runs.iter().filter(|(_, v)| v.1 == s).map(|(&a, &(b, _))| a..b).collect()
    }

    pub fn total(&self, s: Status) -> u64 {
        self.of(s).iter().map(|r| r.end - r.start).sum()
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn to_text(&self, pos: u64, status: char) -> String {
        let mut t = format!(
            "# Mapfile. Created by Xfeatures Disk Recovery {}\n# current_pos  current_status  current_pass\n0x{pos:08X}     {status}               1\n#      pos        size  status\n",
            env!("CARGO_PKG_VERSION")
        );
        for (a, (b, s)) in &self.runs {
            t.push_str(&format!("0x{a:08X}  0x{:08X}  {}\n", b - a, *s as u8 as char));
        }
        t
    }

    /// Reads a map written here or by ddrescue; parts it does not mention are untried.
    pub fn parse(text: &str, len: u64) -> Option<Self> {
        let num = |s: &str| match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        };
        let mut m = Self::new(len);
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
        num(lines.next()?.split_whitespace().next()?)?;
        for l in lines {
            let mut f = l.split_whitespace();
            let (a, n, s) = (num(f.next()?)?, num(f.next()?)?, Status::parse(f.next()?)?);
            m.set(a..a.checked_add(n)?, s);
        }
        Some(m)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ImageOptions {
    /// Continue an interrupted copy by its map file.
    pub resume: bool,
    /// Extra attempts at sectors that failed.
    pub retries: u32,
    /// Leave bad areas after the first pass: the least strain for the disk.
    pub quick: bool,
    /// Accept an unsafe destination or too little space. Never set by the web interface.
    #[serde(skip)]
    pub force: bool,
}

impl Default for ImageOptions {
    fn default() -> Self {
        Self { resume: false, retries: 1, quick: false, force: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[repr(u8)]
pub enum Pass {
    Copy = 0,
    Remains = 1,
    Trim = 2,
    Scrape = 3,
    Retry = 4,
    Done = 5,
}

pub struct ImageJob {
    pub ctl: Control,
    pub path: PathBuf,
    pub map_path: PathBuf,
    pub map: Mutex<RescueMap>,
    pub errors: AtomicU64,
    pass: AtomicU8,
    opts: ImageOptions,
    file: Mutex<Option<File>>,
}

const BLOCK: u64 = 1 << 20;

/// `disk.img` → `disk.img.map`
/// Told also by [`crate::recover`].
pub(crate) fn no_room(need: u64, free: u64) -> Text {
    text!("Not enough room: {} needed, {} free.", "Не хватает места: нужно {}, свободно {}.", Size(need), Size(free))
}

pub fn map_path(image: &Path) -> PathBuf {
    let mut p = image.as_os_str().to_owned();
    p.push(".map");
    p.into()
}

impl ImageJob {
    pub fn new(media: &Media, path: &Path, opts: ImageOptions) -> Result<Self> {
        // The one way to destroy a disk with a copying program is to swap
        // source and destination, so a device is never a destination.
        if device::is_device_path(&path.to_string_lossy()) {
            return Err(Error::UnsafeDestination(text!("{} is a device, not a file.", "{}: это устройство, а не файл.", path.display())));
        }
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let d = guard::require(media, parent, opts.force)?;
        let len = media.len();
        let map_file = map_path(path);
        let (file, map) = if opts.resume {
            let meta = fs::metadata(path)?;
            if !meta.is_file() {
                return Err(Error::UnsafeDestination(text!("{} is not an ordinary file.", "{}: это не обычный файл.", path.display())));
            }
            let map = RescueMap::parse(&fs::read_to_string(&map_file)?, len)
                .ok_or_else(|| Error::Unsupported(text!("{} is not the map of an image.", "{}: это не карта образа.", map_file.display())))?;
            if meta.len() != len {
                return Err(Error::Unsupported(text!("{} was made from another disk: the size differs.", "{} снят с другого диска: размер не совпадает.", path.display())));
            }
            (OpenOptions::new().write(true).read(true).open(path)?, map)
        } else {
            if let Some(free) = d.free
                && free < len
                && !opts.force
            {
                return Err(Error::Unsupported(no_room(len, free)));
            }
            if map_file.exists() {
                return Err(Error::Unsupported(text!(
                    "{} is there already. Go on with that image or choose another name.",
                    "{} уже есть. Продолжите тот образ или выберите другое имя.",
                    map_file.display()
                )));
            }
            guard::folder_for(media, path, opts.force)?;
            let f = OpenOptions::new().write(true).read(true).create_new(true).open(path)?;
            device::set_sparse(&f);
            if let Err(e) = f.set_len(len) {
                drop(f);
                let _ = fs::remove_file(path);
                return Err(Error::Unsupported(text!(
                    "A file of {} cannot be made there: {}. FAT32 holds no files over 4 GB; NTFS, exFAT and ext4 do.",
                    "Файл на {} там не создать: {}. На FAT32 не бывает файлов больше 4 ГБ, а на NTFS, exFAT и ext4 бывают.",
                    Size(len),
                    e
                )));
            }
            (f, RescueMap::new(len))
        };
        let ctl = Control::default();
        ctl.set_map_len(len);
        for (s, c) in [(Status::Copied, cell::READ), (Status::Bad, cell::BAD)] {
            map.of(s).iter().for_each(|r| ctl.mark(r.start, r.end - r.start, c));
        }
        let left = len - map.total(Status::Copied);
        ctl.begin(Stage::Sweep, len);
        ctl.advance(len - left);
        Ok(Self { ctl, path: path.into(), map_path: map_file, map: Mutex::new(map), errors: AtomicU64::new(0), pass: AtomicU8::new(0), opts, file: Mutex::new(Some(file)) })
    }

    pub fn pass(&self) -> Pass {
        match self.pass.load(Ordering::Relaxed) {
            0 => Pass::Copy,
            1 => Pass::Remains,
            2 => Pass::Trim,
            3 => Pass::Scrape,
            4 => Pass::Retry,
            _ => Pass::Done,
        }
    }

    /// Copies on the calling thread. The map is written also after an error or
    /// a cancellation, so nothing done is lost.
    pub fn run(&self, media: &Media) -> Result<()> {
        let Some(file) = self.file.lock().ok().and_then(|mut f| f.take()) else { return Err(Error::Internal("already started".into())) };
        let mut w = Worker { job: self, media, file: &file, saved: Instant::now(), buf: vec![0; BLOCK as usize] };
        let r = guarded(|| w.passes());
        let flushed = file.sync_all().map_err(Error::from);
        let kept = self.save_map(0, if r.is_ok() { '+' } else { '?' });
        self.ctl.begin(Stage::Done, 0);
        r.and(flushed).and(kept)?;
        self.pass.store(Pass::Done as u8, Ordering::Relaxed);
        let bad = self.map.lock().map(|m| m.len() - m.total(Status::Copied)).unwrap_or(0);
        if bad > 0 {
            self.ctl.log(Level::Warn, text!("{} could not be read", "Не прочитано: {}", Size(bad)));
        }
        Ok(())
    }

    fn save_map(&self, pos: u64, status: char) -> Result<()> {
        let text = self.map.lock().map_err(|_| Error::Internal("lock".into()))?.to_text(pos, status);
        let mut tmp = self.map_path.as_os_str().to_owned();
        tmp.push(".tmp");
        let mut f = File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &self.map_path)?;
        Ok(())
    }
}

struct Worker<'a> {
    job: &'a ImageJob,
    media: &'a Media,
    file: &'a File,
    saved: Instant,
    buf: Vec<u8>,
}

impl Worker<'_> {
    /// Copies one piece; `Ok(false)` — unreadable.
    fn copy(&mut self, r: Range<u64>, failed: Status) -> Result<bool> {
        self.job.ctl.checkpoint()?;
        self.job.ctl.position.store(r.start, Ordering::Relaxed);
        let n = (r.end - r.start) as usize;
        let ok = self.media.read_at(r.start, &mut self.buf[..n]).is_ok();
        if self.media.is_lost() {
            return Err(Error::DeviceLost);
        }
        if ok {
            // Zeros are left as a hole.
            if !is_zero(&self.buf[..n]) {
                self.file.seek(SeekFrom::Start(r.start)).and_then(|_| self.file.write_all(&self.buf[..n])).map_err(|e| {
                    if e.kind() == io::ErrorKind::StorageFull {
                        Error::Unsupported(text!(
                            "The disk with the image is full. Free some space and go on with the image.",
                            "На диске с образом кончилось место. Освободите его и продолжите образ."
                        ))
                    } else {
                        e.into()
                    }
                })?;
            }
            self.job.ctl.advance(n as u64);
            self.job.ctl.mark(r.start, n as u64, cell::READ);
        } else {
            self.job.errors.fetch_add(1, Ordering::Relaxed);
            self.job.ctl.mark(r.start, n as u64, cell::BAD);
        }
        if let Ok(mut m) = self.job.map.lock() {
            m.set(r.clone(), if ok { Status::Copied } else { failed });
        }
        if self.saved.elapsed() > Duration::from_secs(20) {
            self.file.sync_data()?;
            self.job.save_map(r.end, '?')?;
            self.saved = Instant::now();
        }
        Ok(ok)
    }

    fn areas(&self, s: Status) -> Vec<Range<u64>> {
        self.job.map.lock().map(|m| m.of(s)).unwrap_or_default()
    }

    fn begin(&self, p: Pass) {
        self.job.pass.store(p as u8, Ordering::Relaxed);
    }

    fn passes(&mut self) -> Result<()> {
        // An interrupted copy must be resumable from its first second.
        self.job.save_map(0, '?')?;
        // Around a bad spot the first pass jumps ahead, further each time.
        self.begin(Pass::Copy);
        for a in self.areas(Status::Untried) {
            let (mut at, mut skip) = (a.start, 0u64);
            while at < a.end {
                let end = (at / BLOCK * BLOCK + BLOCK).min(a.end);
                if self.copy(at..end, Status::Untrimmed)? {
                    skip = 0;
                    at = end;
                } else {
                    skip = if skip == 0 { BLOCK } else { (skip * 2).min((self.media.len() / 100).max(BLOCK)) };
                    at = end.saturating_add(skip);
                }
            }
        }
        self.begin(Pass::Remains);
        for a in self.areas(Status::Untried) {
            let mut at = a.start;
            while at < a.end {
                let end = (at + BLOCK / 8).min(a.end);
                self.copy(at..end, Status::Untrimmed)?;
                at = end;
            }
        }
        if self.job.opts.quick {
            return Ok(());
        }
        // Drives with 4 KiB physical sectors fail in fours of kilobytes, but a
        // smaller logical sector may still be readable.
        let step = self.media.sector_size().max(512) as u64;
        self.begin(Pass::Trim);
        for a in self.areas(Status::Untrimmed) {
            let (mut lo, mut hi) = (a.start, a.end);
            while lo < hi && self.copy(lo..(lo + step).min(hi), Status::Bad)? {
                lo = (lo + step).min(hi);
            }
            lo = (lo + step).min(hi);
            while lo < hi && self.copy(hi.saturating_sub(step).max(lo)..hi, Status::Bad)? {
                hi = hi.saturating_sub(step).max(lo);
            }
            hi = hi.saturating_sub(step).max(lo);
            if let Ok(mut m) = self.job.map.lock() {
                m.set(lo..hi, Status::Unscraped);
            }
        }
        self.begin(Pass::Scrape);
        self.one_by_one(Status::Unscraped, step)?;
        self.begin(Pass::Retry);
        for _ in 0..self.job.opts.retries {
            self.one_by_one(Status::Bad, step)?;
        }
        Ok(())
    }

    fn one_by_one(&mut self, s: Status, step: u64) -> Result<()> {
        for a in self.areas(s) {
            for at in (a.start..a.end).step_by(step as usize) {
                self.copy(at..(at + step).min(a.end), Status::Bad)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::BlockSource;

    /// A disk that cannot read some sectors.
    struct Sick(Vec<u8>, Vec<Range<u64>>);

    impl BlockSource for Sick {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        fn read_at(&self, o: u64, b: &mut [u8]) -> io::Result<()> {
            let e = o + b.len() as u64;
            if self.1.iter().any(|r| r.start < e && o < r.end) {
                return Err(io::Error::other("bad sector"));
            }
            b.copy_from_slice(&self.0[o as usize..e as usize]);
            Ok(())
        }
    }

    fn noise(n: usize) -> Vec<u8> {
        let mut x = 1u32;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 16) as u8 | 1
            })
            .collect()
    }

    #[test]
    fn map_edits_and_text() {
        let mut m = RescueMap::new(1000);
        m.set(100..200, Status::Copied);
        m.set(200..300, Status::Copied);
        m.set(150..160, Status::Bad);
        m.set(900..5000, Status::Untrimmed);
        assert_eq!(m.of(Status::Copied), [100..150, 160..300]);
        assert_eq!((m.total(Status::Untried), m.total(Status::Untrimmed)), (700, 100));
        let t = m.to_text(0, '?');
        assert_eq!(RescueMap::parse(&t, 1000).unwrap(), m);
        m.set(0..1000, Status::Copied);
        assert_eq!(m.of(Status::Copied), [0..1000]);
        // As ddrescue writes it.
        let d = "# Mapfile. Created by GNU ddrescue version 1.27\n# Command line: ddrescue a b c\n# current_pos  current_status  current_pass\n0x00000200     +               1\n#      pos        size  status\n0x00000000  0x00000200  +\n0x00000200  0x00000100  -\n";
        let m = RescueMap::parse(d, 1024).unwrap();
        assert_eq!((m.total(Status::Copied), m.total(Status::Bad), m.total(Status::Untried)), (512, 256, 256));
        assert!(RescueMap::parse("hello", 10).is_none());
    }

    #[test]
    fn only_the_bad_sectors_are_missing() {
        let mut data = noise(12 << 20);
        data[5 << 20..7 << 20].fill(0);
        let bad = vec![(1 << 20) + 512..(1 << 20) + 1024, 3_000_320..3_001_344, (12 << 20) - 512..12 << 20];
        let media = Media::from_source(Sick(data.clone(), bad.clone()), "sick");
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.img");
        let job = ImageJob::new(&media, &p, ImageOptions::default()).unwrap();
        job.run(&media).unwrap();
        let got = fs::read(&p).unwrap();
        assert_eq!(job.map.lock().unwrap().of(Status::Bad), bad);
        for r in &bad {
            data[r.start as usize..r.end as usize].fill(0);
        }
        assert!(got == data);
        // Never over an existing file.
        assert!(ImageJob::new(&media, &p, ImageOptions::default()).is_err());

        // The disk reads better on another day: only the rest is asked for.
        let healed = Media::from_source(Sick(noise(12 << 20), vec![]), "healed");
        let job = ImageJob::new(&healed, &p, ImageOptions { resume: true, ..Default::default() }).unwrap();
        job.run(&healed).unwrap();
        assert_eq!(healed.stats().bytes.load(Ordering::Relaxed), 2048);
        assert_eq!(job.map.lock().unwrap().of(Status::Copied), [0..12 << 20]);
        let clean = noise(12 << 20);
        assert!(fs::read(&p).unwrap()[..5 << 20] == clean[..5 << 20]);
    }

    #[test]
    fn a_cancelled_copy_can_go_on() {
        let data = noise(3 << 20);
        let media = Media::from_bytes(data.clone());
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.img");
        let job = ImageJob::new(&media, &p, ImageOptions::default()).unwrap();
        job.ctl.cancel();
        assert!(matches!(job.run(&media), Err(Error::Cancelled)));
        let job = ImageJob::new(&media, &p, ImageOptions { resume: true, ..Default::default() }).unwrap();
        job.run(&media).unwrap();
        assert!(fs::read(&p).unwrap() == data);
    }

    #[test]
    fn a_device_is_never_a_destination() {
        let media = Media::from_bytes(vec![1; 4096]);
        for p in if cfg!(windows) { [r"\\.\PhysicalDrive9", r"\\.\Z:"] } else { ["/dev/sdz", "/dev/nvme9n1"] } {
            assert!(matches!(ImageJob::new(&media, Path::new(p), ImageOptions { force: true, ..Default::default() }), Err(Error::UnsafeDestination(_))), "{p}");
            assert!(matches!(ImageJob::new(&media, Path::new(p), ImageOptions { force: true, resume: true, ..Default::default() }), Err(Error::UnsafeDestination(_))), "{p}");
        }
    }
}
