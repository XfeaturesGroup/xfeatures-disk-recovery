//! A scan from start to finish: partitions, file systems, free space, checks.

mod merge;

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::alloc::AllocMap;
use crate::assess;
use crate::bytes::is_zero;
use crate::carve::{self, HEAD, Index, View};
use crate::category::Category;
use crate::control::{Control, Level, MAP_CELLS, Stage, cell, guarded, now_ms};
use crate::entry::{Entry, Flags, Kind, NO_VOLUME, Quality, State};
use crate::error::{Error, Result};
use crate::fs::{self, FsInfo, FsKind, FsOptions, FsOutcome, ScanCtx, ntfs};
use crate::partition::{self, Partition, Table, TableKind};
use crate::service;
use crate::source::{Media, Volume};
use crate::text;
use crate::text::{Size, Text};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// File system records only: seconds to minutes.
    Quick,
    /// Quick, then every free block of the disk: lost volumes and files by content.
    Deep,
    /// Only the search by content.
    Carve,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScanOptions {
    pub mode: Mode,
    /// List live files too: for a disk that no longer mounts.
    pub existing: bool,
    /// List names of files known only from the change journal.
    pub traces: bool,
    /// Formats, extensions or categories for the search by content; empty — all.
    pub types: Vec<String>,
    /// Search by content in space used by live files as well.
    pub used_space: bool,
    /// Look into files to grade them.
    pub check: bool,
    /// Limit of time for that look in a quick scan, seconds; 0 — none.
    pub check_seconds: u64,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self { mode: Mode::Quick, existing: false, traces: false, types: Vec::new(), used_space: false, check: true, check_seconds: 60 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Origin {
    /// The whole device is one volume.
    Whole,
    Partition,
    /// Found by the sweep: not in the partition table.
    Lost,
    /// The file system that was here before the current one.
    Previous,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanVolume {
    pub index: u16,
    pub origin: Origin,
    pub start: u64,
    pub len: u64,
    pub partition: Option<Partition>,
    pub fs: Option<FsInfo>,
    pub error: Option<Text>,
    pub found: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[repr(u8)]
pub enum Status {
    Running = 0,
    Finished = 1,
    Cancelled = 2,
    Failed = 3,
}

pub struct Scan {
    pub media: Media,
    pub opts: ScanOptions,
    pub ctl: Control,
    pub started_at: i64,
    pub entries: RwLock<Vec<Entry>>,
    pub volumes: RwLock<Vec<ScanVolume>>,
    pub table: RwLock<Option<Table>>,
    status: AtomicU8,
    error: Mutex<Option<(&'static str, Text)>>,
    finished_ms: Mutex<Option<u64>>,
    /// One disk head to move, or many channels to load.
    parallel: bool,
    next_id: AtomicU32,
    revision: AtomicU64,
    /// Counts changes of entries already listed, not new ones.
    shape: AtomicU64,
    /// Numbers that are no more, and those of the same files now.
    heirs: Mutex<HashMap<u32, u32>>,
    /// How far the search by content has got on the media.
    swept: AtomicU64,
    /// Places where the search has met structures of lost volumes. They are
    /// sorted out only at the end, all together.
    leads: Mutex<Vec<u64>>,
    /// Where it begins: later than zero when it goes on from an earlier scan.
    from: u64,
    /// Goes on from the results of an earlier scan.
    again: bool,
    /// The volume being read.
    turn: AtomicU16,
    /// The furthest [`Scan::progress`] ever told, in millionths.
    reached: AtomicU32,
}

/// What the search knows about a volume after reading its file system.
struct Known {
    vol: Volume,
    index: u16,
    kind: Option<FsKind>,
    map: Option<AllocMap>,
    folders: HashSet<u64>,
}

const WINDOW: u64 = 8 << 20;

impl Scan {
    pub fn new(media: Media, opts: ScanOptions) -> Arc<Self> {
        Arc::new(Self::build(media, opts))
    }

    fn build(media: Media, opts: ScanOptions) -> Self {
        let rotational = media.is_device() && crate::device::extents_of(media.label()).iter().any(|e| crate::device::find(&e.disk).is_some_and(|d| d.rotational == Some(true)));
        let ctl = Control::default();
        ctl.set_map_len(media.len());
        Self {
            media,
            opts,
            ctl,
            started_at: now_ms(),
            entries: RwLock::new(Vec::new()),
            volumes: RwLock::new(Vec::new()),
            table: RwLock::new(None),
            status: AtomicU8::new(Status::Running as u8),
            error: Mutex::new(None),
            finished_ms: Mutex::new(None),
            parallel: !rotational,
            next_id: AtomicU32::new(0),
            revision: AtomicU64::new(0),
            shape: AtomicU64::new(0),
            heirs: Mutex::new(HashMap::new()),
            swept: AtomicU64::new(0),
            leads: Mutex::new(Vec::new()),
            from: 0,
            again: false,
            turn: AtomicU16::new(0),
            reached: AtomicU32::new(0),
        }
    }

    /// Wraps results loaded from a session file. `swept` and `leads` as given
    /// by the methods of these names.
    pub fn restored(media: Media, opts: ScanOptions, started_at: i64, mut entries: Vec<Entry>, volumes: Vec<ScanVolume>, swept: u64, leads: Vec<u64>) -> Arc<Self> {
        service::mark(&mut entries);
        let mut s = Self::build(media, opts);
        s.started_at = started_at;
        s.next_id = AtomicU32::new(entries.last().map_or(0, |e| e.id + 1));
        s.entries = RwLock::new(entries);
        s.volumes = RwLock::new(volumes);
        s.status = AtomicU8::new(Status::Finished as u8);
        s.finished_ms = Mutex::new(Some(0));
        s.swept = AtomicU64::new(swept);
        s.leads = Mutex::new(leads);
        s.ctl.begin(Stage::Done, 0);
        Arc::new(s)
    }

    pub fn status(&self) -> Status {
        match self.status.load(Ordering::Acquire) {
            1 => Status::Finished,
            2 => Status::Cancelled,
            3 => Status::Failed,
            _ => Status::Running,
        }
    }

    /// `(code, message)` of a failed scan.
    pub fn error(&self) -> Option<(&'static str, Text)> {
        self.error.lock().ok()?.clone()
    }

    /// How much of the whole work is done, from 0 to 1. Stages differ in
    /// length; it never goes back.
    pub fn progress(&self) -> f64 {
        if self.status() != Status::Running {
            return 1.0;
        }
        let c = &self.ctl;
        let part = (c.done.load(Ordering::Relaxed) as f64 / c.total.load(Ordering::Relaxed).max(1) as f64).min(1.0);
        // Where the search by content begins and ends in the whole.
        let (a, b) = if self.opts.mode == Mode::Quick { (0.6, 0.6) } else { (0.03, 0.97) };
        let now = match c.stage() {
            Stage::Starting | Stage::Partitions => 0.0,
            Stage::Metadata => {
                let turn = self.turn.load(Ordering::Relaxed);
                let v =
                    self.volumes.read().map(|v| v.iter().filter(|v| matches!(v.origin, Origin::Whole | Origin::Partition)).map(|v| (v.index, v.len as f64)).collect::<Vec<_>>());
                let v = v.unwrap_or_default();
                let sum: f64 = v.iter().map(|v| v.1).sum();
                let before: f64 = v.iter().filter(|v| v.0 < turn).map(|v| v.1).sum();
                let own = v.iter().find(|v| v.0 == turn).map_or(0.0, |v| v.1);
                a * (before + own * part) / sum.max(1.0)
            }
            Stage::Sweep => a + (b - a) * part,
            Stage::Checking => b + (1.0 - b) * part,
            Stage::Done => 1.0,
        };
        let now = (now * 1e6) as u32;
        f64::from(self.reached.fetch_max(now, Ordering::Relaxed).max(now)) / 1e6
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.finished_ms.lock().ok().and_then(|f| *f).unwrap_or_else(|| self.ctl.elapsed().as_millis() as u64)
    }

    /// Runs to the end on the calling thread. Whatever was found before a
    /// cancellation or a failure stays available.
    pub fn run(&self) -> Result<()> {
        // Threads of its own: while the search is paused they wait, and nobody
        // else in the program may wait with them.
        let pool = rayon::ThreadPoolBuilder::new().num_threads(rayon::current_num_threads()).build();
        let work = || guarded(|| self.steps());
        let r = match &pool {
            Ok(p) => p.install(work),
            Err(_) => work(),
        };
        let status = match &r {
            Ok(()) => Status::Finished,
            Err(Error::Cancelled) => Status::Cancelled,
            Err(e) => {
                let t = e.text();
                self.ctl.log(Level::Error, text!("The search has stopped.", "Поиск прервался."));
                self.ctl.log(Level::Error, t.clone());
                if let Ok(mut g) = self.error.lock() {
                    *g = Some((e.code(), t));
                }
                Status::Failed
            }
        };
        if let Ok(mut f) = self.finished_ms.lock() {
            *f = Some(self.ctl.elapsed().as_millis() as u64);
        }
        self.ctl.begin(Stage::Done, 0);
        self.status.store(status as u8, Ordering::Release);
        r
    }

    fn add_volume(&self, origin: Origin, vol: &Volume, partition: Option<Partition>, fs: Option<FsInfo>) -> u16 {
        let Ok(mut v) = self.volumes.write() else { return 0 };
        let same = |x: &&mut ScanVolume| (x.origin, x.start, x.len) == (origin, vol.base, vol.len) && x.fs.as_ref().map(|f| f.kind) == fs.as_ref().map(|f| f.kind);
        if self.again
            && let Some(x) = v.iter_mut().find(same)
        {
            (x.partition, x.fs, x.error) = (partition, fs, None);
            return x.index;
        }
        let index = v.len() as u16;
        v.push(ScanVolume { index, origin, start: vol.base, len: vol.len, partition, fs, error: None, found: 0 });
        index
    }

    fn edit_volume(&self, index: u16, f: impl FnOnce(&mut ScanVolume)) {
        if let Ok(mut v) = self.volumes.write()
            && let Some(x) = v.get_mut(index as usize)
        {
            f(x);
        }
    }

    fn publish(&self, mut batch: Vec<Entry>) {
        service::mark(&mut batch);
        for e in &batch {
            if e.quality > Quality::Lost
                && let Some(o) = e.layout.first_offset()
            {
                self.ctl.mark(o, 1, cell::FOUND);
            }
        }
        let Ok(mut all) = self.entries.write() else { return };
        for e in &mut batch {
            e.id = self.next_id.fetch_add(1, Ordering::Relaxed);
        }
        self.count(&batch);
        all.append(&mut batch);
        self.revision.fetch_add(1, Ordering::Release);
    }

    /// Adds to the number of files found on each volume.
    fn count(&self, entries: &[Entry]) {
        let Ok(mut v) = self.volumes.write() else { return };
        for e in entries.iter().filter(|e| e.state != State::Existing) {
            if let Some(x) = v.get_mut(e.volume as usize) {
                x.found += 1;
            }
        }
    }

    /// Changes whenever the list of entries does.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Changes when entries already listed do. As long as it stands still, the
    /// list has only grown at its end.
    pub fn shape(&self) -> u64 {
        self.shape.load(Ordering::Acquire)
    }

    /// How far the search by content has got: everything on the media before
    /// this offset has been looked through. The length of the media when it
    /// was completed, zero when there was none.
    pub fn swept(&self) -> u64 {
        self.swept.load(Ordering::Acquire)
    }

    /// What an interrupted search by content has met and could not finish:
    /// places of volume headers, folders and file records.
    pub fn leads(&self) -> Vec<u64> {
        self.leads.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// Everything there is to search was searched.
    pub fn is_complete(&self) -> bool {
        self.opts.mode != Mode::Quick && self.swept() == self.media.len() && self.leads.lock().is_ok_and(|l| l.is_empty())
    }

    /// Finds an entry by its number. Numbers only grow and are never reused:
    /// a choice made while the scan runs stays the same choice afterwards.
    pub fn by_id(entries: &[Entry], id: u32) -> Option<&Entry> {
        entries.binary_search_by_key(&id, |e| e.id).ok().map(|i| &entries[i])
    }

    fn steps(&self) -> Result<()> {
        let media = &self.media;
        self.ctl.begin(Stage::Partitions, 0);
        // A first read on its own gives a clear error when access is denied.
        let mut probe = vec![0u8; (media.len().min(4096)) as usize];
        if media.is_empty() {
            return Err(Error::Unsupported(text!("There is nothing to read: the size is zero.", "Читать нечего: размер нулевой.")));
        }
        if let Err(e) = media.read_at(0, &mut probe) {
            if media.is_lost() {
                return Err(Error::DeviceLost);
            }
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                return Err(Error::AccessDenied(media.label().into()));
            }
            self.ctl.log(Level::Warn, text!("The first sectors are unreadable", "Первые секторы не читаются"));
        }

        let mut known = self.find_volumes();
        for k in &mut known {
            self.scan_volume(k)?;
        }
        if self.opts.mode == Mode::Quick {
            self.sample_free_space(&known);
        } else {
            self.sweep(&known)?;
        }
        self.check()?;
        self.conclude();
        Ok(())
    }

    fn find_volumes(&self) -> Vec<Known> {
        let media = &self.media;
        let whole = Volume::whole(media);
        let table = partition::read(media);
        let mut out = Vec::new();
        let mut add = |origin, vol: Volume, part: Option<Partition>, info: Option<FsInfo>| {
            let index = self.add_volume(origin, &vol, part, info.clone());
            out.push(Known { vol, index, kind: info.map(|i| i.kind), map: None, folders: HashSet::new() });
        };
        // A stick formatted without partitions has a boot sector whose end
        // looks like a partition table, so the file system is asked first.
        let info = if table.kind == TableKind::Gpt { None } else { fs::detect(&whole) };
        if info.is_some() || table.partitions.is_empty() {
            if info.is_none() {
                self.ctl.log(Level::Warn, text!("No partition table and no known file system", "Нет ни таблицы разделов, ни знакомой файловой системы"));
            }
            add(Origin::Whole, whole, None, info);
        } else {
            if table.from_backup {
                self.ctl.log(Level::Warn, text!("The main partition table is damaged; its backup copy is used", "Основная таблица разделов повреждена, взята резервная копия"));
            }
            for p in &table.partitions {
                let v = Volume::new(media, p.start, p.len);
                let info = fs::detect(&v);
                add(Origin::Partition, v, Some(p.clone()), info);
            }
        }
        if let Ok(mut t) = self.table.write() {
            *t = Some(table);
        }
        out
    }

    fn scan_volume(&self, k: &mut Known) -> Result<()> {
        self.ctl.checkpoint()?;
        self.turn.store(k.index, Ordering::Relaxed);
        let info = self.volumes.read().ok().and_then(|v| v.get(k.index as usize)?.fs.clone());
        let Some(mut info) = info else { return Ok(()) };
        let name = info.kind.name();
        let named = info.label.as_ref().map_or_else(|| name.to_string(), |l| format!("{name} {l}"));
        self.ctl.log(Level::Info, text!("{}: starts at {}, size {}", "{}: начало {}, размер {}", named, Size(k.vol.base), Size(k.vol.len)));
        if info.kind.is_encrypted() {
            let t = text!(
                "{}: the volume is encrypted. Unlock it and search on the unlocked volume (its drive letter or /dev/mapper device), not on the disk.",
                "{}: том зашифрован. Откройте его и ищите на открытом томе (буква диска или устройство /dev/mapper), а не на самом диске.",
                name
            );
            self.ctl.log(Level::Warn, t.clone());
            self.edit_volume(k.index, |v| v.error = Some(t));
            return Ok(());
        }
        // The file system of a previous life, by its backup boot sector.
        let old = fs::previous(&k.vol).filter(|p| p.id != info.id && (p.kind != info.kind || (p.total, p.block_size) != (info.total, info.block_size)) && p.total <= k.vol.len);
        if info.kind.is_supported() {
            let r = self.read_fs(&k.vol, k.index, &mut info, None, State::Deleted);
            match r {
                Ok(o) => {
                    if let Some(m) = &o.alloc {
                        self.mark_used(m);
                    }
                    k.map = o.alloc;
                    k.folders = o.folders;
                }
                Err(e @ (Error::Cancelled | Error::DeviceLost)) => return Err(e),
                Err(e) => {
                    let t = e.text();
                    self.ctl.log(Level::Error, t.clone().about(name));
                    self.edit_volume(k.index, |v| v.error = Some(t));
                }
            }
            self.edit_volume(k.index, |v| v.fs = Some(info));
        } else {
            self.ctl.log(
                Level::Warn,
                text!(
                    "{}: names of deleted files cannot be read here. A deeper search finds files by their content.",
                    "{}: имена удалённых файлов отсюда не прочитать. Глубокий поиск найдёт файлы по содержимому.",
                    name
                ),
            );
        }
        if let Some(mut p) = old {
            self.ctl.log(Level::Info, text!("Before formatting this volume was {}", "До форматирования здесь была {}", p.kind.name()));
            let index = self.add_volume(Origin::Previous, &k.vol, None, Some(p.clone()));
            self.lost_volume(&k.vol, index, &mut p, k.map.as_ref())?;
        }
        Ok(())
    }

    /// A file system that is no longer mounted: all its files are of interest.
    fn lost_volume(&self, vol: &Volume, index: u16, info: &mut FsInfo, map: Option<&AllocMap>) -> Result<()> {
        match self.read_fs(vol, index, info, map, State::Lost) {
            Err(e @ (Error::Cancelled | Error::DeviceLost)) => return Err(e),
            Err(e) => self.edit_volume(index, |v| v.error = Some(e.text())),
            Ok(_) => {}
        }
        self.edit_volume(index, |v| v.fs = Some(info.clone()));
        Ok(())
    }

    fn read_fs(&self, vol: &Volume, index: u16, info: &mut FsInfo, map: Option<&AllocMap>, state: State) -> Result<FsOutcome> {
        let lost = state == State::Lost;
        let got = Mutex::new(Vec::new());
        let sink = |v: Vec<Entry>| {
            if self.opts.mode != Mode::Carve
                && let Ok(mut g) = got.lock()
            {
                g.extend(v);
            }
        };
        let opts = FsOptions { existing: self.opts.existing || lost, traces: self.opts.traces && !lost };
        let r = guarded(|| fs::scan(&ScanCtx { vol, index, ctl: &self.ctl, opts, sink: &sink }, info));
        let mut list = got.into_inner().unwrap_or_default();
        // For a lost volume the blocks belong to whoever is there now.
        let own = r.as_ref().ok().and_then(|o| o.alloc.as_ref());
        let map = if lost { map } else { own };
        for e in &mut list {
            if lost {
                e.state = State::Lost;
            }
            assess::by_allocation(e, map);
        }
        assess::mark_shared(&mut list);
        if self.again {
            self.renew(index, &mut list, map);
        }
        // Files of a lost volume may already be known by their content.
        if self.again || lost {
            self.merge(&mut list);
        }
        self.publish(list);
        r
    }

    fn mark_used(&self, m: &AllocMap) {
        let len = self.media.len();
        for i in 0..MAP_CELLS as u64 {
            let (a, b) = ((len as u128 * i as u128 / MAP_CELLS as u128) as u64, (len as u128 * (i as u128 + 1) / MAP_CELLS as u128) as u64);
            let (total, used) = m.usage(a, b - a);
            if used * 2 > total {
                self.ctl.mark(a, 1, cell::USED);
            }
        }
    }

    /// A few hundred looks at free space tell whether it was trimmed.
    fn sample_free_space(&self, known: &[Known]) {
        for m in known.iter().filter_map(|k| k.map.as_ref()) {
            let free = m.blocks() - m.used_blocks();
            if free == 0 {
                continue;
            }
            let step = (m.blocks() / 256).max(1);
            let mut at = step / 2;
            while let Some((b, _)) = m.next_free(at) {
                let mut buf = vec![0u8; m.block_size().min(4096) as usize];
                if self.ctl.is_cancelled() || self.media.read_lossy(m.span().start + b * m.block_size(), &mut buf) > 0 {
                    break;
                }
                self.ctl.free_seen.fetch_add(buf.len() as u64, Ordering::Relaxed);
                if is_zero(&buf) {
                    self.ctl.free_zero.fetch_add(buf.len() as u64, Ordering::Relaxed);
                }
                at = (at + step).max(b + 1);
            }
        }
    }

    fn check(&self) -> Result<()> {
        if !self.opts.check {
            return Ok(());
        }
        // Taken out of the lock, so that the interface can go on reading.
        let mut list = self.entries.read().map(|e| e.clone()).unwrap_or_default();
        self.ctl.begin(Stage::Checking, list.iter().filter(|e| assess::needs_look(e)).count() as u64);
        let limit = if self.opts.mode == Mode::Quick && self.opts.check_seconds > 0 { Some(Instant::now() + Duration::from_secs(self.opts.check_seconds)) } else { None };
        assess::by_content(&self.media, &mut list, &self.ctl, self.parallel, limit);
        // A look inside may have given a name its extension.
        service::mark(&mut list);
        if let Ok(mut e) = self.entries.write() {
            *e = list;
            self.shape.fetch_add(1, Ordering::Release);
            self.revision.fetch_add(1, Ordering::Release);
        }
        self.ctl.checkpoint()
    }

    fn conclude(&self) {
        let (seen, zero) = (self.ctl.free_seen.load(Ordering::Relaxed), self.ctl.free_zero.load(Ordering::Relaxed));
        if seen > 0 && zero * 100 >= seen * 95 && self.media.is_device() {
            self.ctl.log(
                Level::Warn,
                text!(
                    "Almost all free space reads as zeros: it was never used, or TRIM has already erased what was deleted",
                    "Почти всё свободное место читается как нули: им не пользовались или TRIM уже стёр удалённое"
                ),
            );
        }
        let n = self.entries.read().map(|e| e.iter().filter(|e| e.state != State::Existing && e.kind != Kind::Directory && e.quality > Quality::Lost).count()).unwrap_or(0);
        self.ctl.log(Level::Info, text!("Done, files that can be recovered: {}", "Готово, можно восстановить файлов: {}", n));
        let bad: u64 = self.media.bad_ranges().iter().map(|r| r.end - r.start).sum();
        if bad > 0 {
            self.ctl.log(
                Level::Warn,
                text!("{} could not be read. Make an image of this disk before anything else", "Не прочитано: {}. Прежде всего снимите образ этого диска", Size(bad)),
            );
        }
    }

    // ---- the sweep ----------------------------------------------------------

    fn sweep(&self, known: &[Known]) -> Result<()> {
        let len = self.media.len();
        let want = |f: &carve::Format| {
            self.opts.types.is_empty()
                || self.opts.types.iter().any(|t| {
                    let t = t.trim_start_matches('.').to_ascii_lowercase();
                    t == f.id || t == f.ext || f.exts.contains(&t.as_str()) || Category::parse(&t) == Some(f.category)
                })
        };
        let index = Index::new(want);
        let space = Space { known, used_too: self.opts.used_space };

        // Blocks of files already found by name need no second discovery.
        let (claimed, starts) = {
            let e = self.entries.read().map_err(|_| Error::Internal("lock".into()))?;
            let good = e.iter().filter(|e| e.quality >= Quality::Good && e.state != State::Existing);
            let mut r: Vec<Range<u64>> = good.flat_map(|e| e.layout.disk_runs().map(|(o, l)| o..o + l)).collect();
            r.sort_unstable_by_key(|r| r.start);
            let s: HashSet<u64> = e.iter().filter(|e| e.quality > Quality::Lost).filter_map(|e| e.layout.first_offset()).collect();
            (r, s)
        };
        let mut state = Sweep {
            claimed,
            starts,
            covered: VecDeque::new(),
            followed: Vec::new(),
            records: Default::default(),
            fat_dirs: Default::default(),
            exfat_sets: Vec::new(),
            ext_dirs: Vec::new(),
            xfs_blocks: Vec::new(),
            volumes: Vec::new(),
            pending: None,
        };
        let wanted = |i: u64| space.wanted(i * WINDOW..((i + 1) * WINDOW).min(len));
        let first = self.from / WINDOW;
        let bytes = |r: Range<u64>| r.filter_map(wanted).map(|r| r.end - r.start).sum::<u64>();
        let (before, rest) = (bytes(0..first), bytes(first..len.div_ceil(WINDOW)));
        self.ctl.begin(Stage::Sweep, before + rest);
        self.ctl.advance(before);
        self.ctl.mark(0, first * WINDOW, cell::READ);
        self.ctl.log(Level::Info, text!("Searching the free space by content: {}", "Поиск по содержимому в свободном месте: {}", Size(rest)));

        for p in self.leads.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default() {
            let head = self.media.cached(p, HEAD.min(len.saturating_sub(p) as usize)).unwrap_or_default();
            if let Some(m) = structure(&head, space.volume(p).and_then(|k| k.kind)) {
                self.structure(m, p, &space, &mut state, p, &head);
            }
        }

        // Reading runs ahead of the search, so neither waits for the other.
        let (tx, rx) = std::sync::mpsc::sync_channel::<(u64, Vec<u8>)>(2);
        let result: Result<()> = std::thread::scope(|s| {
            let space = &space;
            let reader = s.spawn(move || {
                for i in first..len.div_ceil(WINDOW) {
                    if self.ctl.checkpoint().is_err() || self.media.is_lost() {
                        break;
                    }
                    let Some(r) = wanted(i) else { continue };
                    let mut buf = vec![0u8; (r.end - r.start) as usize];
                    let bad = self.media.read_lossy(r.start, &mut buf);
                    self.ctl.mark(r.start, buf.len() as u64, cell::READ);
                    if bad > 0 {
                        for b in self.media.bad_ranges() {
                            self.ctl.mark(b.start, b.end - b.start, cell::BAD);
                        }
                    }
                    if tx.send((r.start, buf)).is_err() {
                        break;
                    }
                }
            });
            for (at, buf) in rx {
                self.ctl.position.store(at, Ordering::Relaxed);
                if self.ctl.checkpoint().is_err() {
                    break;
                }
                // One bad window must not end the whole search.
                if let Err(e) = guarded(|| {
                    self.search(&index, space, &mut state, at, &buf);
                    Ok(())
                }) {
                    self.ctl.log(Level::Error, text!("At {}: {}", "Смещение {}: {}", at, e));
                }
                // Stopped in the middle: this window is still to be searched.
                if self.ctl.is_cancelled() {
                    break;
                }
                self.ctl.advance(buf.len() as u64);
                self.swept.store(at + buf.len() as u64, Ordering::Release);
            }
            let _ = reader.join();
            self.ctl.checkpoint()
        });
        if result.is_ok() && !self.media.is_lost() {
            self.swept.store(len, Ordering::Release);
        }
        self.finish_open(&mut state, u64::MAX);
        // What was collected is worth showing even after a cancellation.
        if result.is_err() {
            if !self.ctl.wind_up() {
                return result;
            }
            self.ctl.log(Level::Info, text!("Stopped. Sorting out what has been found", "Остановлено. Разбираю то, что уже найдено"));
        }
        let after = self.after_sweep(state, known);
        if self.media.is_lost() {
            return Err(Error::DeviceLost);
        }
        result.and(after)?;
        if let Ok(mut l) = self.leads.lock() {
            l.clear();
        }
        Ok(())
    }

    fn search(&self, index: &Index, space: &Space, st: &mut Sweep, at: u64, buf: &[u8]) {
        const PIECE: usize = 64 * 1024;
        // Phase one, parallel: which sectors look like the beginning of something.
        let hits: Vec<(Vec<Mark>, u64, u64)> = buf
            .par_chunks(PIECE)
            .enumerate()
            .map(|(i, piece)| {
                let base = at + (i * PIECE) as u64;
                let mut out = Vec::new();
                let (mut seen, mut zero) = (0, 0);
                let mut data = false;
                for (j, block) in piece.chunks(4096).enumerate() {
                    let o = base + j as u64 * 4096;
                    let kind = space.volume(o).and_then(|k| k.kind);
                    if !(0..8).any(|i| space.is_wanted(o + i * 512)) {
                        continue;
                    }
                    seen += block.len() as u64;
                    if is_zero(block) {
                        zero += block.len() as u64;
                        continue;
                    }
                    data = true;
                    let rel = (o - at) as usize;
                    for s in (0..block.len()).step_by(512) {
                        let p = o + s as u64;
                        if !space.is_wanted(p) {
                            continue;
                        }
                        let head = &buf[rel + s..(rel + s + HEAD).min(buf.len())];
                        if let Some(m) = structure(head, kind) {
                            out.push((p, Found::Structure(m)));
                        }
                        if space.is_file_start(p) {
                            out.extend(index.candidates(head).map(|f| (p, Found::File(f))));
                        }
                    }
                }
                if data {
                    self.ctl.mark(base, 1, cell::DATA);
                }
                (out, seen, zero)
            })
            .collect();

        // Phase two, in order: measure the candidates.
        for (list, seen, zero) in hits {
            self.ctl.free_seen.fetch_add(seen, Ordering::Relaxed);
            self.ctl.free_zero.fetch_add(zero, Ordering::Relaxed);
            for (p, f) in list {
                if self.ctl.is_cancelled() {
                    return;
                }
                match f {
                    Found::Structure(m) => self.structure(m, p, space, st, at, buf),
                    Found::File(f) => self.file(f, p, space, st, at, buf),
                }
            }
        }
    }

    fn structure(&self, m: Meta, p: u64, space: &Space, st: &mut Sweep, at: u64, buf: &[u8]) {
        if self.opts.mode == Mode::Carve {
            return;
        }
        if let Ok(mut l) = self.leads.lock() {
            l.push(p);
        }
        let k = space.volume(p);
        match m {
            Meta::MftRecord(n) => {
                let rel = (p - at) as usize;
                let rec = match buf.get(rel..rel + n) {
                    Some(b) => b.to_vec(),
                    None => match self.media.cached(p, n) {
                        Some(b) => b,
                        None => return,
                    },
                };
                st.records.offer(p, rec);
            }
            Meta::FatDir => {
                let rel = (p - at) as usize;
                st.fat_dirs.offer(p, &buf[rel..(rel + HEAD).min(buf.len())]);
            }
            Meta::ExfatSet => st.exfat_sets.push(p),
            Meta::ExtDir => st.ext_dirs.push(p),
            Meta::XfsInode => {
                if k.is_some_and(|k| k.kind == Some(FsKind::Xfs)) {
                    st.xfs_blocks.push(p);
                }
            }
            Meta::Volume => {
                // Inside a known volume it is a disk image or a leftover copy.
                if k.is_none_or(|k| k.map.is_none() && k.vol.base != p) && st.volumes.len() < 4096 {
                    st.volumes.push(p);
                }
            }
        }
    }

    fn file(&self, f: &'static carve::Format, p: u64, space: &Space, st: &mut Sweep, at: u64, buf: &[u8]) {
        while st.covered.front().is_some_and(|r| r.end <= p) {
            st.covered.pop_front();
        }
        st.followed.retain(|(_, r)| r.end > p);
        if st.covered.iter().any(|r| r.contains(&p)) || st.followed.iter().any(|(id, r)| *id == f.id && r.contains(&p)) || st.starts.contains(&p) || st.is_claimed(p) {
            return;
        }
        let mut v = View::new(&self.media, space.from(p)).with_loaded(at, buf).under(&self.ctl);
        let Some(h) = f.measure(&mut v).filter(|_| !v.is_stopped()) else { return };
        // A stump of a few bytes is of no use to anyone.
        if !h.complete && !h.open && h.size < 512 {
            return;
        }
        self.finish_open(st, p);
        let ext = h.ext.unwrap_or(f.ext);
        let (title, time) = carve::describe(f.id, &mut v);
        // The best name there is: its own, the title of the song, the time the
        // picture was taken, the place on the disk.
        let taken = time.and_then(chrono::DateTime::from_timestamp_millis).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H-%M-%S").to_string());
        let name = h.name.or(title.or(taken).map(|t| format!("{t}.{ext}"))).unwrap_or_else(|| format!("{}-{}.{ext}", ext.split('.').next().unwrap_or(ext), p / 512));
        let mut e = Entry::new(name, format!("$Carved/{ext}").into(), Kind::File, State::Carved);
        e.category = match Category::of_ext(ext.rsplit('.').next().unwrap_or(ext)) {
            Category::Other => f.category,
            c => c,
        };
        if e.category == Category::Image {
            let head = v.upto(0, 4096).to_vec();
            e.dims = crate::preview::dimensions(&head, |off, n| v.upto(off, n).to_vec()).unwrap_or_default();
        }
        e.size = h.size;
        e.layout = v.layout(h.size);
        e.times.created = time;
        e.times.modified = time;
        e.origin = format!("{} @ {p:#x}", f.id);
        e.volume = space.volume(p).map_or(NO_VOLUME, |k| k.index);
        e.flags = Flags::NAME_LOST | Flags::PATH_LOST | if h.complete { Flags::STRUCTURE_OK | Flags::HEADER_OK } else { Flags::END_UNKNOWN | Flags::HEADER_OK };
        if e.layout.fragments() > 1 {
            e.flags |= Flags::FRAGMENTED;
        }
        e.quality = if h.complete {
            Quality::Excellent
        } else if h.open {
            Quality::Fair
        } else {
            Quality::Poor
        };
        if h.complete {
            st.covered.extend(e.layout.disk_runs().map(|(o, l)| o..o + l));
            st.covered.make_contiguous().sort_unstable_by_key(|r| r.start);
        }
        if !h.complete && h.sure > 0 {
            st.followed.extend(v.layout(h.sure).disk_runs().map(|(o, l)| (f.id, o..o + l)));
        }
        if h.open {
            // Lasts until the next file begins, which is not known yet.
            st.pending = Some((p, e));
        } else {
            self.publish(vec![e]);
        }
    }

    fn finish_open(&self, st: &mut Sweep, next: u64) {
        if let Some((start, mut e)) = st.pending.take() {
            if let Some(d) = next.checked_sub(start).filter(|&d| d > 0 && d < e.size) {
                e.size = d;
                e.layout.truncate(d);
            }
            self.publish(vec![e]);
        }
    }

    /// Lost structures become volumes, folders and names.
    #[allow(clippy::type_complexity)]
    fn after_sweep(&self, mut st: Sweep, known: &[Known]) -> Result<()> {
        if self.opts.mode == Mode::Carve {
            return Ok(());
        }
        let collect = |map: Option<&AllocMap>, state: State, run: &dyn Fn(&(dyn Fn(Vec<Entry>) + Sync))| {
            let got = Mutex::new(Vec::new());
            let sink = |v: Vec<Entry>| {
                if let Ok(mut g) = got.lock() {
                    g.extend(v);
                }
            };
            if let Err(e) = guarded(|| {
                run(&sink);
                Ok(())
            }) {
                let t = e.text();
                self.ctl.log(Level::Error, t);
            }
            let mut list = got.into_inner().unwrap_or_default();
            for e in &mut list {
                e.state = state;
                assess::by_allocation(e, map);
            }
            assess::mark_shared(&mut list);
            self.merge(&mut list);
            self.publish(list);
        };

        // 1. Whole volumes first: they give the geometry for loose records.
        st.volumes.sort_unstable();
        let mut lost: Vec<(Volume, ntfs::Geometry)> = Vec::new();
        let mut accepted: Vec<(Range<u64>, FsKind, Option<String>)> = Vec::new();
        for p in std::mem::take(&mut st.volumes) {
            let Some((start, mut info)) = self.volume_of(p) else { continue };
            // Its own backup copies lie inside it; so do old generations.
            if accepted.iter().any(|(r, k, id)| r.contains(&start) && (*k, id) == (info.kind, &info.id)) || known.iter().any(|k| k.vol.base == start && k.map.is_some()) {
                continue;
            }
            accepted.push((start..start + info.total, info.kind, info.id.clone()));
            let vol = Volume::new(&self.media, start, info.total);
            let index = self.add_volume(Origin::Lost, &vol, None, Some(info.clone()));
            self.ctl.log(Level::Info, text!("Lost volume: {} at {}, size {}", "Потерянный том: {}, начало {}, размер {}", info.kind.name(), Size(start), Size(info.total)));
            if let Some(g) = ntfs::geometry(&vol) {
                lost.push((vol.clone(), g));
            }
            if info.kind.is_supported() {
                self.lost_volume(&vol, index, &mut info, None)?;
            }
        }

        // 2. Loose MFT records.
        let bases: Vec<u64> = [0, 1 << 20, 63 * 512].into_iter().chain(known.iter().map(|k| k.vol.base)).collect();
        for k in known {
            let part = st.records.split_off(k.vol.base..k.vol.base + k.vol.len);
            if part.is_empty() {
                continue;
            }
            let geo = ntfs::geometry(&k.vol).or_else(|| ntfs::backup_geometry(&k.vol)).map(|g| (k.vol.base, g));
            let Some((base, geo)) = geo.or_else(|| part.solve(self.media.len(), &bases)) else {
                self.log_homeless(part.len());
                continue;
            };
            self.ctl.log(Level::Info, text!("Records of an earlier NTFS: {}", "Записей прежней NTFS: {}", part.len()));
            let part = Mutex::new(Some(part));
            collect(k.map.as_ref(), State::Lost, &|sink| {
                if let Some(p) = part.lock().ok().and_then(|mut p| p.take()) {
                    p.emit(&self.lost_ctx(&k.vol, k.index, sink), &geo, base)
                }
            });
        }
        if !st.records.is_empty() {
            let whole = Volume::whole(&self.media);
            let geo = lost.first().map(|(v, g)| (v.base, *g)).or_else(|| st.records.solve(self.media.len(), &bases));
            match geo {
                Some((base, geo)) => {
                    let vol = Volume::new(&self.media, base, geo.total());
                    let index = self.add_volume(Origin::Lost, &vol, None, None);
                    let part = Mutex::new(Some(std::mem::take(&mut st.records)));
                    collect(None, State::Lost, &|sink| {
                        if let Some(p) = part.lock().ok().and_then(|mut p| p.take()) {
                            p.emit(&self.lost_ctx(&whole, index, sink), &geo, base)
                        }
                    });
                }
                None => self.log_homeless(st.records.len()),
            }
        }

        // 3. Folders of FAT and exFAT, inodes of ext and XFS.
        let previous: Vec<(Volume, u16, Option<FsKind>)> = {
            let v = self.volumes.read().map(|v| v.clone()).unwrap_or_default();
            v.iter().filter(|v| v.origin == Origin::Previous).map(|v| (Volume::new(&self.media, v.start, v.len), v.index, v.fs.as_ref().map(|f| f.kind))).collect()
        };
        for k in known {
            let map = k.map.as_ref();
            st.fat_dirs.forget(&k.folders);
            let folders = st.fat_dirs.split_off(k.vol.base..k.vol.base + k.vol.len);
            if !folders.is_empty() {
                let folders = Mutex::new(folders);
                collect(map, State::Lost, &|sink| {
                    let f = folders.lock().map(|mut f| std::mem::take(&mut *f)).unwrap_or_default();
                    let _ = fs::fat::scan_lost_dirs(&self.lost_ctx(&k.vol, k.index, sink), f);
                });
            }
            match k.kind {
                Some(FsKind::ExFat) if !st.exfat_sets.is_empty() => collect(map, State::Lost, &|sink| {
                    let _ = fs::exfat::scan_lost_sets(&self.lost_ctx(&k.vol, k.index, sink), &st.exfat_sets, &k.folders);
                }),
                Some(FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4) => collect(map, State::Lost, &|sink| {
                    let _ = fs::ext::scan_lost(&self.lost_ctx(&k.vol, k.index, sink), &st.ext_dirs);
                }),
                Some(FsKind::Xfs) if !st.xfs_blocks.is_empty() => collect(map, State::Deleted, &|sink| {
                    let _ = fs::xfs::scan_lost_inodes(&self.lost_ctx(&k.vol, k.index, sink), &st.xfs_blocks);
                }),
                _ => {}
            }
        }
        for (vol, index, kind) in &previous {
            let map = known.iter().find(|k| k.vol.base == vol.base).and_then(|k| k.map.as_ref());
            if matches!(kind, Some(FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4)) {
                collect(map, State::Lost, &|sink| {
                    let _ = fs::ext::scan_lost(&self.lost_ctx(vol, *index, sink), &st.ext_dirs);
                });
            }
        }
        if !st.fat_dirs.starts.is_empty() {
            let whole = Volume::whole(&self.media);
            let folders = Mutex::new(std::mem::take(&mut st.fat_dirs));
            let index = self.add_volume(Origin::Lost, &whole, None, None);
            collect(None, State::Lost, &|sink| {
                let f = folders.lock().map(|mut f| std::mem::take(&mut *f)).unwrap_or_default();
                let _ = fs::fat::scan_lost_dirs(&self.lost_ctx(&whole, index, sink), f);
            });
        }
        Ok(())
    }

    /// The volume a boot sector or superblock at `p` speaks of. It may be the
    /// first copy or a backup whose place follows from its own fields.
    fn volume_of(&self, p: u64) -> Option<(u64, FsInfo)> {
        let h = self.media.cached(p, HEAD)?;
        let at = |o: usize, m: &[u8]| crate::bytes::has(&h, o, m);
        let le32 = |o| crate::bytes::le32(&h, o).map(u64::from);
        let back: Vec<u64> = if at(3, b"NTFS    ") {
            vec![0, crate::bytes::le64(&h, 40)?.checked_mul(crate::bytes::le16(&h, 11)? as u64)?]
        } else if at(3, b"EXFAT   ") {
            vec![0, 12 * 512, 12 * 4096]
        } else if at(0, b"XFSB") {
            vec![0]
        } else if at(64, b"_BHRfS_M") {
            vec![crate::bytes::le64(&h, 48)?]
        } else if at(56, b"\x53\xef") {
            let group = crate::bytes::le16(&h, 90)? as u64;
            vec![if group == 0 { 1024 } else { (group * le32(32)? + le32(20)?) * (1024 << le32(24)?) }]
        } else {
            vec![0, 6 * 512, 6 * 4096]
        };
        back.into_iter().find_map(|b| {
            let start = p.checked_sub(b)?;
            let vol = Volume::new(&self.media, start, u64::MAX);
            let total = fs::detect(&vol).filter(|i| i.total > 0 && i.total <= vol.len + (1 << 20))?.total;
            // Again with the right end: NTFS keeps its copy in the last sector.
            let vol = Volume::new(&self.media, start, total);
            let info = fs::detect(&vol)?;
            (info.kind != FsKind::Ntfs || ntfs::is_whole(&vol)).then_some((start, info))
        })
    }

    fn lost_ctx<'a>(&'a self, vol: &'a Volume, index: u16, sink: &'a (dyn Fn(Vec<Entry>) + Sync)) -> ScanCtx<'a> {
        ScanCtx { vol, index, ctl: &self.ctl, opts: FsOptions { existing: true, traces: false }, sink }
    }

    fn log_homeless(&self, n: usize) {
        self.ctl.log(Level::Warn, text!("NTFS records without a known volume: {}", "Записи NTFS, том которых определить не удалось: {}", n));
    }
}

struct Sweep {
    /// Sorted blocks of files already found by name.
    claimed: Vec<Range<u64>>,
    starts: HashSet<u64>,
    /// Blocks of whole files found just now.
    covered: VecDeque<Range<u64>>,
    /// Broken files of one kind, as far as their parts were followed: what
    /// looks like another beginning in there is a part.
    followed: Vec<(&'static str, Range<u64>)>,
    records: ntfs::lost::LostRecords,
    fat_dirs: fs::fat::LostDirs,
    exfat_sets: Vec<u64>,
    ext_dirs: Vec<u64>,
    xfs_blocks: Vec<u64>,
    volumes: Vec<u64>,
    pending: Option<(u64, Entry)>,
}

impl Sweep {
    fn is_claimed(&self, p: u64) -> bool {
        // Ranges may overlap, so a few neighbours are looked at.
        let i = self.claimed.partition_point(|r| r.start <= p);
        self.claimed[i.saturating_sub(4)..i].iter().any(|r| r.contains(&p))
    }
}

type Mark = (u64, Found);

enum Found {
    File(&'static carve::Format),
    Structure(Meta),
}

enum Meta {
    MftRecord(usize),
    FatDir,
    ExfatSet,
    ExtDir,
    XfsInode,
    /// A boot sector or superblock.
    Volume,
}

fn structure(h: &[u8], kind: Option<FsKind>) -> Option<Meta> {
    let at = |o: usize, m: &[u8]| crate::bytes::has(h, o, m);
    match h.first()? {
        b'F' => ntfs::lost::record_size(h).map(Meta::MftRecord),
        b'I' if at(0, b"IN") && h.len() >= 6 && matches!(h[4], 1..=3) && h[5] <= 3 => Some(Meta::XfsInode),
        b'X' if at(0, b"XFSB") => Some(Meta::Volume),
        0xeb if at(3, b"NTFS    ") || at(3, b"EXFAT   ") || at(82, b"FAT32   ") || at(54, b"FAT1") => Some(Meta::Volume),
        _ if kind == Some(FsKind::ExFat) && fs::exfat::has_set(h) => Some(Meta::ExfatSet),
        _ if at(6, &[1]) && fs::ext::is_dir_start(h) => Some(Meta::ExtDir),
        _ if at(56, b"\x53\xef") && crate::bytes::le16(h, 58).is_some_and(|s| s <= 7) && (1..=6).contains(&(crate::bytes::le32(h, 24)? + 1)) => Some(Meta::Volume),
        _ if at(64, b"_BHRfS_M") => Some(Meta::Volume),
        _ if fs::fat::is_dir_sector(h) => Some(Meta::FatDir),
        _ => None,
    }
}

/// Which parts of the media are to be searched.
struct Space<'a> {
    known: &'a [Known],
    used_too: bool,
}

impl<'a> Space<'a> {
    fn volume(&self, p: u64) -> Option<&'a Known> {
        self.known.iter().find(|k| p >= k.vol.base && p - k.vol.base < k.vol.len)
    }

    fn map(&self, p: u64) -> Option<&'a AllocMap> {
        self.volume(p)?.map.as_ref().filter(|m| m.span().contains(&p))
    }

    fn is_wanted(&self, p: u64) -> bool {
        if self.used_too {
            return true;
        }
        match self.volume(p) {
            Some(k) if k.kind.is_some_and(FsKind::is_encrypted) => false,
            _ => self.map(p).is_none_or(|m| !m.is_used((p - m.span().start) / m.block_size())),
        }
    }

    /// Files begin on block boundaries of their file system.
    fn is_file_start(&self, p: u64) -> bool {
        self.map(p).is_none_or(|m| (p - m.span().start).is_multiple_of(m.block_size().min(4096)))
    }

    /// The smallest range inside `r` that holds everything wanted in it.
    fn wanted(&self, r: Range<u64>) -> Option<Range<u64>> {
        if self.used_too {
            return Some(r);
        }
        let at = |i: u64| r.start + i * 512;
        let n = (r.end - r.start).div_ceil(512);
        let first = (0..n).find(|&i| self.is_wanted(at(i)))?;
        let last = (0..n).rfind(|&i| self.is_wanted(at(i)))?;
        Some(at(first / 8 * 8)..at((last / 8 + 1) * 8).min(r.end))
    }

    /// Free space from `p` on, as a file written there would have used it.
    fn from(&self, p: u64) -> Vec<Range<u64>> {
        const PIECES: usize = 256;
        let end = self.volume(p).map(|k| k.vol.base + k.vol.len);
        match self.map(p) {
            Some(m) if !self.used_too => {
                let mut out: Vec<Range<u64>> = Vec::new();
                let mut b = (p - m.span().start) / m.block_size();
                while out.len() < PIECES
                    && let Some((s, n)) = m.next_free(b)
                {
                    let from = m.span().start + s * m.block_size();
                    out.push(from.max(p)..from + n * m.block_size());
                    b = s + n;
                }
                out
            }
            _ => {
                // Up to the next known volume.
                let next = self.known.iter().map(|k| k.vol.base).filter(|&b| b > p).min();
                vec![p..end.or(next).unwrap_or(u64::MAX).min(self.media_end())]
            }
        }
    }

    fn media_end(&self) -> u64 {
        self.known.first().map_or(u64::MAX, |k| k.vol.media.len())
    }
}
