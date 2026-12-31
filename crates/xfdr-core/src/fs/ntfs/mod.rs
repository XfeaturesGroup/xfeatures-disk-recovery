//! NTFS: deleted files through the master file table.
//!
//! Deleting a file only clears a flag in its MFT record, so names, dates and
//! the list of clusters stay until the record is reused. Extra sources fill
//! the gaps: the recycle bin's own records give back original names, the
//! change journal gives deletion times and names of reused folders.

pub mod lost;
pub mod record;
mod usn;

use std::collections::HashMap;
use std::sync::Arc;

use rayon::prelude::*;

use super::{FsInfo, FsKind, FsOutcome, ScanCtx, join, orphan_dir};
use crate::alloc::AllocMap;
use crate::bytes::{has, le16, le32, le64, slice, u8_at, utf16le};
use crate::control::{Level, Stage};
use crate::entry::{Entry, Flags, Kind, Layout, Quality, Segment, State, Times};
use crate::error::{Error, Result};
use crate::source::Volume;
use crate::text;
use record::{ATTR_DATA, ATTR_LIST, ATTR_VOLUME_INFO, ATTR_VOLUME_NAME, Data, Record, Ref, Runs, Stream, filetime};
use usn::Journal;

const ROOT: u64 = 5;
const FIRST_USER_RECORD: u64 = 24;
const BATCH: usize = 8 << 20;
/// The journal is a ring kept by Windows, usually 32 MiB; this is a safety cap.
const MAX_JOURNAL: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub cluster: u64,
    pub record: usize,
    pub clusters: u64,
    pub mft: u64,
    pub mirror: u64,
    pub serial: u64,
    pub sector: u32,
}

impl Geometry {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if !has(b, 3, b"NTFS    ") {
            return None;
        }
        let sector = le16(b, 11)? as u64;
        let spc = match u8_at(b, 13)? {
            n @ 1..=128 => n as u64,
            // Clusters above 64 KiB are stored as a negative power of two.
            n @ 0xf0..=0xff => 1u64 << (256 - n as u32),
            _ => return None,
        };
        let cluster = sector * spc;
        if !matches!(sector, 512 | 1024 | 2048 | 4096) || !cluster.is_power_of_two() || cluster > 2 << 20 {
            return None;
        }
        let record = match u8_at(b, 64)? as i8 {
            n if n > 0 => n as u64 * cluster,
            n if (-16..=-9).contains(&n) => 1u64 << -n,
            _ => return None,
        };
        let clusters = le64(b, 40)? / spc;
        let (mft, mirror) = (le64(b, 48)?, le64(b, 56)?);
        if !matches!(record, 1024..=65536) || clusters == 0 || clusters > u64::MAX / cluster / 4 || mft >= clusters || mirror >= clusters {
            return None;
        }
        Some(Self { cluster, record: record as usize, clusters, mft, mirror, serial: le64(b, 72)?, sector: sector as u32 })
    }

    pub fn total(&self) -> u64 {
        self.clusters * self.cluster
    }

    fn info(&self) -> FsInfo {
        let mut i = FsInfo::new(FsKind::Ntfs, self.cluster, self.total());
        i.id = Some(format!("{:016X}", self.serial));
        i
    }
}

pub fn geometry(vol: &Volume) -> Option<Geometry> {
    Geometry::parse(&vol.cached(0, 512)?)
}

/// NTFS keeps a copy of the boot sector in the last sector of the partition.
/// It outlives a quick format to another file system.
pub fn backup_geometry(vol: &Volume) -> Option<Geometry> {
    [512u64, 4096].into_iter().find_map(|s| Geometry::parse(&vol.cached(vol.len.checked_sub(s)?, 512)?))
}

pub fn detect(vol: &Volume) -> Option<FsInfo> {
    let geo = geometry(vol)?;
    Some(describe(vol, geo))
}

pub fn describe(vol: &Volume, geo: Geometry) -> FsInfo {
    let mut info = geo.info();
    if let Some(mft) = Mft::open(vol, geo) {
        info.detail("mftSize", mft.size);
        info.detail("mftRecords", mft.count());
        info.detail("mftFragments", mft.runs.len());
        if let Some(rec) = mft.raw(3) {
            for a in record::attrs(&rec) {
                match (a.kind, a.value) {
                    (ATTR_VOLUME_NAME, Some(v)) => info.label = Some(utf16le(v)).filter(|s| !s.is_empty()),
                    (ATTR_VOLUME_INFO, Some(v)) if v.len() >= 12 => {
                        info.version = Some(format!("{}.{}", v[8], v[9]));
                        info.detail("dirty", v[10] & 1 != 0);
                    }
                    _ => {}
                }
            }
        }
    }
    info.detail("recordSize", geo.record);
    info
}

/// The boot sector is not a stray copy: the file table is where it says.
pub fn is_whole(vol: &Volume) -> bool {
    geometry(vol).or_else(|| backup_geometry(vol)).is_some_and(|g| Mft::open(vol, g).is_some())
}

/// The master file table, itself a file that may be fragmented.
struct Mft {
    vol: Volume,
    geo: Geometry,
    /// `(volume offset, length)` in order.
    runs: Vec<(u64, u64)>,
    size: u64,
}

impl Mft {
    fn open(vol: &Volume, geo: Geometry) -> Option<Self> {
        // The mirror holds a copy of the first four records.
        [geo.mft, geo.mirror].into_iter().find_map(|lcn| {
            let mut rec = vol.cached(lcn * geo.cluster, geo.record)?;
            if !has(&rec, 0, b"FILE") || !record::fixup(&mut rec) {
                return None;
            }
            Self::from_record(vol, geo, &rec)
        })
    }

    fn from_record(vol: &Volume, geo: Geometry, rec: &[u8]) -> Option<Self> {
        let r = record::parse(rec, Some(0), geo.clusters)?;
        let first = data_runs(&r, "")?;
        let mut mft = Mft { vol: vol.clone(), geo, runs: Vec::new(), size: first.size };
        mft.set_runs(&first);
        if r.has_list {
            // A very fragmented MFT continues in other records, listed here.
            let mut parts = vec![first];
            for ext in mft.extension_records(rec, 0) {
                parts.extend(data_runs(&ext, ""));
            }
            mft.set_runs(&record::assemble(parts)?);
        }
        (mft.size >= geo.record as u64).then_some(mft)
    }

    fn set_runs(&mut self, r: &Runs) {
        let c = self.geo.cluster;
        self.runs = r.runs.iter().map_while(|r| Some((r.lcn? * c, r.len * c))).collect();
        self.size = r.size.min(self.runs.iter().map(|r| r.1).sum());
    }

    fn count(&self) -> u64 {
        self.size / self.geo.record as u64
    }

    fn locate(&self, mut pos: u64) -> Option<u64> {
        for &(off, len) in &self.runs {
            if pos < len {
                return Some(off + pos);
            }
            pos -= len;
        }
        None
    }

    /// A record after fixups.
    fn raw(&self, no: u64) -> Option<Vec<u8>> {
        let pos = no.checked_mul(self.geo.record as u64).filter(|&p| p < self.size)?;
        // With clusters smaller than a record it may span two runs.
        let mut rec = Vec::with_capacity(self.geo.record);
        while rec.len() < self.geo.record {
            let n = (self.geo.record - rec.len()).min(self.geo.cluster as usize);
            rec.extend(self.vol.cached(self.locate(pos + rec.len() as u64)?, n)?);
        }
        (has(&rec, 0, b"FILE") && record::fixup(&mut rec)).then_some(rec)
    }

    fn record(&self, no: u64) -> Option<Record> {
        record::parse(&self.raw(no)?, Some(no), self.geo.clusters)
    }

    /// Records that continue `rec`, named by its attribute list.
    fn extension_records(&self, rec: &[u8], own: u64) -> Vec<Record> {
        let Some(list) = record::attrs(rec).find(|a| a.kind == ATTR_LIST) else { return Vec::new() };
        let bytes = match list.value {
            Some(v) => v.to_vec(),
            None => match record::nonresident(&list, self.geo.clusters).map(|s| s.data) {
                Some(Data::Runs(r)) => self.read_runs(&r, 1 << 20),
                _ => return Vec::new(),
            },
        };
        let mut nos = Vec::new();
        let mut at = 0;
        while let (Some(kind), Some(len)) = (le32(&bytes, at), le16(&bytes, at + 4)) {
            if len < 26 {
                break;
            }
            if kind == ATTR_DATA
                && let Some(r) = le64(&bytes, at + 16).map(Ref::from_raw)
                && r.no != own
                && !nos.contains(&r.no)
            {
                nos.push(r.no);
            }
            at += len as usize;
        }
        nos.iter().filter_map(|&n| self.record(n)).filter(|r| r.base.is_some_and(|b| b.no == own)).collect()
    }

    /// Reads a small system stream whole.
    fn read_runs(&self, r: &Runs, max: u64) -> Vec<u8> {
        let mut out = vec![0u8; r.size.min(max) as usize];
        let l = record::layout(r, false, self.vol.base, self.geo.cluster);
        crate::content::ContentReader::of(&self.vol.media, &l, out.len() as u64).read(0, &mut out);
        out
    }

    /// All pieces of a named stream of a live record.
    fn stream(&self, no: u64, name: &str) -> Option<Data> {
        let raw = self.raw(no)?;
        let rec = record::parse(&raw, Some(no), self.geo.clusters)?;
        if let Some(Stream { data: Data::Resident(v), .. }) = rec.streams.iter().find(|s| s.name == name) {
            return Some(Data::Resident(v.clone()));
        }
        let mut parts: Vec<Runs> = data_runs(&rec, name).into_iter().collect();
        parts.extend(self.extension_records(&raw, no).iter().filter_map(|r| data_runs(r, name)));
        record::assemble(parts).map(Data::Runs)
    }

    fn alloc_map(&self) -> Option<AllocMap> {
        let Data::Runs(r) = self.stream(6, "")? else { return None };
        let bytes = self.read_runs(&r, self.geo.clusters.div_ceil(8));
        (bytes.len() as u64 >= self.geo.clusters / 8).then(|| AllocMap::from_bitmap(self.vol.base, self.geo.cluster, self.geo.clusters, &bytes))
    }
}

fn data_runs(r: &Record, name: &str) -> Option<Runs> {
    r.streams.iter().find_map(|s| match &s.data {
        Data::Runs(d) if s.name == name => Some(d.clone()),
        _ => None,
    })
}

struct Dir {
    seq: u16,
    in_use: bool,
    parent: Ref,
    name: String,
}

/// What `$I…` in the recycle bin says about its `$R…` twin.
struct Recycled {
    dir: Arc<str>,
    name: String,
    deleted: Option<i64>,
}

fn parse_recycle_info(d: &[u8]) -> Option<Recycled> {
    let raw = match le64(d, 0)? {
        1 => slice(d, 24, 520.min(d.len().checked_sub(24)?))?,
        2 => slice(d, 28, (le32(d, 24)? as usize).checked_mul(2)?)?,
        _ => return None,
    };
    let path = utf16le(raw);
    let path = path.split('\0').next()?.replace('\\', "/");
    // "C:/Users/…" → "Users/…"
    let path = path.split_once(":/").map_or(path.as_str(), |x| x.1);
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    (!name.is_empty()).then(|| Recycled { dir: dir.into(), name: name.into(), deleted: le64(d, 16).and_then(filetime) })
}

/// Everything a pass over the records collects.
#[derive(Default)]
pub(super) struct Tables {
    dirs: HashMap<u64, Dir>,
    deleted: Vec<Record>,
    extensions: HashMap<u64, Vec<Record>>,
    /// `(record, parent)` of live files.
    live: Vec<(u32, u32)>,
    /// `$I` records by folder and the name of the `$R` file they describe.
    recycled: HashMap<(u64, String), Recycled>,
    pub live_count: u64,
}

impl Tables {
    pub(super) fn add(&mut self, r: Record, keep_live: bool) {
        if r.base.is_some() {
            if !r.streams.is_empty() || !r.names.is_empty() {
                self.extensions.entry(r.base.map_or(0, |b| b.no)).or_default().push(r);
            }
            return;
        }
        if let Some(n) = r.best_name() {
            if r.is_dir {
                self.dirs.insert(r.no, Dir { seq: r.seq, in_use: r.in_use, parent: n.parent, name: n.name.clone() });
            } else if let Some(rest) = n.name.strip_prefix("$I")
                && let Some(Stream { data: Data::Resident(d), .. }) = r.streams.first()
                && let Some(info) = parse_recycle_info(d)
            {
                self.recycled.insert((n.parent.no, format!("$R{rest}")), info);
            }
        }
        if r.in_use {
            self.live_count += 1;
            if !r.is_dir
                && r.no >= FIRST_USER_RECORD
                && let Some(n) = r.best_name()
            {
                self.live.push((r.no as u32, n.parent.no as u32));
            }
            if keep_live && r.no >= FIRST_USER_RECORD {
                self.deleted.push(r);
            }
        } else if !r.names.is_empty() || r.streams.iter().any(|s| s.name.is_empty()) {
            self.deleted.push(r);
        }
    }
}

struct Resolved {
    path: Arc<str>,
    lost: bool,
    /// Inside the recycle bin.
    bin: bool,
    /// When it was thrown there.
    thrown: Option<i64>,
}

/// Turns parent references into paths.
struct Paths<'a> {
    dirs: &'a HashMap<u64, Dir>,
    recycled: &'a HashMap<(u64, String), Recycled>,
    journal: &'a Journal,
    memo: HashMap<Ref, Arc<Resolved>>,
}

impl Paths<'_> {
    fn of(&mut self, r: Ref, depth: u32) -> Arc<Resolved> {
        if r.no == ROOT {
            return Arc::new(Resolved { path: "".into(), lost: false, bin: false, thrown: None });
        }
        if let Some(p) = self.memo.get(&r) {
            return p.clone();
        }
        let res = Arc::new(self.resolve(r, depth));
        self.memo.insert(r, res.clone());
        res
    }

    fn resolve(&mut self, r: Ref, depth: u32) -> Resolved {
        let orphan = || Resolved { path: join(&orphan_dir(), &format!("folder-{}-{}", r.no, r.seq)), lost: true, bin: false, thrown: None };
        if depth > 255 {
            return orphan();
        }
        // The record still describes the folder it did when the child was
        // created: same sequence number, or one more after its own deletion.
        let current = self.dirs.get(&r.no).filter(|d| d.seq == r.seq || !d.in_use && d.seq == r.seq.wrapping_add(1));
        let (name, parent) = match (current, self.journal.dirs.get(&r)) {
            (Some(d), _) => (d.name.clone(), d.parent),
            (None, Some((n, p))) => (n.clone(), *p),
            _ => return orphan(),
        };
        if let Some(i) = self.recycled.get(&(parent.no, name.clone())) {
            return Resolved { path: join(&i.dir, &i.name), lost: false, bin: true, thrown: i.deleted };
        }
        let up = self.of(parent, depth + 1);
        Resolved { path: join(&up.path, &name), lost: up.lost, bin: up.bin || up.path.is_empty() && name.eq_ignore_ascii_case("$Recycle.Bin"), thrown: up.thrown }
    }
}

pub fn scan(ctx: &ScanCtx, info: &mut FsInfo) -> Result<FsOutcome> {
    let vol = ctx.vol;
    let geo = geometry(vol).or_else(|| backup_geometry(vol)).ok_or_else(|| Error::corrupt("NTFS boot sector"))?;
    let mft = Mft::open(vol, geo).ok_or_else(|| Error::corrupt("NTFS master file table"))?;
    let alloc = mft.alloc_map();
    if alloc.is_none() {
        ctx.ctl.log(
            Level::Warn,
            text!("NTFS: the cluster bitmap is unreadable, overwritten files cannot be told apart", "NTFS: карта кластеров не читается, перезаписанные файлы не отличить"),
        );
    }
    info.free = alloc.as_ref().map(AllocMap::free_bytes);

    ctx.ctl.begin(Stage::Metadata, mft.size);
    let mut t = Tables::default();
    walk(ctx, &mft, &mut t)?;
    let journal = read_journal(ctx, &mft, &t);

    info.detail("filesLive", t.live_count);
    info.detail("recordsDeleted", t.deleted.len());
    if journal.records > 0 {
        info.detail("journalRecords", journal.records);
        info.detail("journalDeletions", journal.deleted.len());
        if let Some(o) = journal.oldest {
            info.detail("journalSince", o);
        }
    }
    emit(ctx, &geo, vol.base, t, &journal, Some(&mft));
    Ok(FsOutcome { alloc, ..Default::default() })
}

fn walk(ctx: &ScanCtx, mft: &Mft, t: &mut Tables) -> Result<()> {
    let rs = mft.geo.record;
    let total = mft.count();
    let mut no = 0u64;
    // Records are read in disk order and parsed in parallel. A batch never
    // splits a record; with clusters under 1 KiB it goes one by one.
    if mft.geo.cluster < rs as u64 {
        while no < total {
            if no.is_multiple_of(4096) {
                ctx.ctl.checkpoint()?;
                ctx.ctl.advance(4096 * rs as u64);
            }
            if let Some(r) = mft.record(no) {
                t.add(r, ctx.opts.existing);
            }
            no += 1;
        }
        return Ok(());
    }
    for &(off, len) in &mft.runs {
        let mut at = 0;
        while at < len && no < total {
            ctx.ctl.checkpoint()?;
            if mft.vol.media.is_lost() {
                return Err(Error::DeviceLost);
            }
            let n = (len - at).min(BATCH as u64).min((total - no) * rs as u64) as usize / rs * rs;
            if n == 0 {
                break;
            }
            let mut buf = vec![0u8; n];
            mft.vol.read_lossy(off + at, &mut buf);
            let recs: Vec<Record> = buf
                .par_chunks_mut(rs)
                .enumerate()
                .filter_map(|(i, rec)| (has(rec, 0, b"FILE") && record::fixup(rec)).then(|| record::parse(rec, Some(no + i as u64), mft.geo.clusters)).flatten())
                .collect();
            recs.into_iter().for_each(|r| t.add(r, ctx.opts.existing));
            let abs = mft.vol.base + off + at;
            ctx.ctl.mark(abs, n as u64, crate::control::cell::META | crate::control::cell::READ);
            ctx.ctl.position.store(abs, std::sync::atomic::Ordering::Relaxed);
            ctx.ctl.advance(n as u64);
            at += n as u64;
            no += (n / rs) as u64;
        }
    }
    Ok(())
}

fn read_journal(ctx: &ScanCtx, mft: &Mft, t: &Tables) -> Journal {
    let mut j = Journal::default();
    // $UsnJrnl lives in $Extend, record 11, and has no fixed number.
    let found = t.live.iter().filter(|x| x.1 == 11).find(|x| mft.record(x.0 as u64).is_some_and(|r| r.names.iter().any(|n| n.name == "$UsnJrnl")));
    let Some(&(no, _)) = found else { return j };
    let Some(Data::Runs(r)) = mft.stream(no as u64, "$J") else { return j };
    // The beginning of the stream is a hole: old entries are punched out.
    let stored: u64 = r.runs.iter().filter(|r| r.lcn.is_some()).map(|r| r.len * mft.geo.cluster).sum();
    let mut skip = stored.saturating_sub(MAX_JOURNAL);
    for run in &r.runs {
        let Some(lcn) = run.lcn else { continue };
        let (mut off, mut len) = (lcn * mft.geo.cluster, run.len * mft.geo.cluster);
        let s = skip.min(len);
        (off, len, skip) = (off + s, len - s, skip - s);
        while len > 0 && ctx.ctl.checkpoint().is_ok() {
            let mut buf = vec![0u8; len.min(BATCH as u64) as usize];
            mft.vol.read_lossy(off, &mut buf);
            j.feed(&buf, ctx.opts.traces);
            off += buf.len() as u64;
            len -= buf.len() as u64;
        }
    }
    j
}

/// Streams that carry marks of other programs, not user data.
fn is_boring_stream(name: &str) -> bool {
    matches!(name, "Zone.Identifier" | "SmartScreen" | "WofCompressedData" | "encryptable" | "favicon" | "ms-properties" | "com.dropbox.attributes" | "com.dropbox.attrs")
        || name.starts_with('$')
        || name.starts_with('\u{5}')
        || name.starts_with("AFP_")
}

const REPARSE_WOF: u32 = 0x8000_0017;
const REPARSE_DEDUP: u32 = 0x8000_0013;
const REPARSE_SYMLINK: u32 = 0xA000_000C;
const REPARSE_JUNCTION: u32 = 0xA000_0003;

/// OneDrive and other providers of files on demand.
fn is_cloud(tag: u32) -> bool {
    tag & 0xffff_0fff == 0x9000_001a
}

fn emit(ctx: &ScanCtx, geo: &Geometry, base: u64, mut t: Tables, journal: &Journal, mft: Option<&Mft>) {
    let dirs = std::mem::take(&mut t.dirs);
    let recycled = std::mem::take(&mut t.recycled);
    let mut paths = Paths { dirs: &dirs, recycled: &recycled, journal, memo: HashMap::new() };
    let lost_mode = mft.is_none();

    // Files that sit in the recycle bin are alive for NTFS but not for people.
    if let Some(mft) = mft.filter(|_| !ctx.opts.existing) {
        for &(no, parent) in &t.live {
            let Some(d) = dirs.get(&(parent as u64)) else { continue };
            if !paths.of(Ref { no: parent as u64, seq: d.seq }, 0).bin {
                continue;
            }
            if let Some(raw) = mft.raw(no as u64)
                && let Some(r) = record::parse(&raw, Some(no as u64), geo.clusters)
                && r.best_name().is_some_and(|n| !n.name.starts_with("$I") && n.name != "desktop.ini")
            {
                if r.has_list {
                    t.extensions.entry(no as u64).or_default().extend(mft.extension_records(&raw, no as u64));
                }
                t.deleted.push(r);
            }
        }
    }

    let mut batch = Vec::new();
    let mut seen: std::collections::HashSet<Ref> = Default::default();
    for mut r in std::mem::take(&mut t.deleted) {
        if ctx.opts.traces {
            seen.insert(Ref { no: r.no, seq: if r.in_use { r.seq } else { r.seq.wrapping_sub(1) } });
        }
        for e in t.extensions.remove(&r.no).unwrap_or_default() {
            let b = e.base.map_or(0, |b| b.seq);
            if b == r.seq || b == r.seq.wrapping_sub(1) {
                r.streams.extend(e.streams);
                r.names.extend(e.names);
            }
        }
        entries_of(&r, geo, base, &mut paths, journal, lost_mode, ctx.index, &mut batch);
        if batch.len() >= 4096 {
            (ctx.sink)(std::mem::take(&mut batch));
        }
    }

    if ctx.opts.traces {
        for (file, parent, name, time) in &journal.traces {
            if seen.contains(file) || name.is_empty() {
                continue;
            }
            let p = paths.of(*parent, 0);
            let mut e = Entry::new(name.clone(), p.path.clone(), Kind::File, State::Deleted);
            e.volume = ctx.index;
            e.times.deleted = Some(*time);
            e.quality = Quality::Lost;
            e.intact = 0;
            e.flags = Flags::NO_CONTENT;
            e.origin = format!("USN {}", file.no);
            batch.push(e);
        }
    }
    (ctx.sink)(batch);
}

#[allow(clippy::too_many_arguments)]
fn entries_of(r: &Record, geo: &Geometry, base: u64, paths: &mut Paths, journal: &Journal, lost: bool, volume: u16, out: &mut Vec<Entry>) {
    let mut flags = Flags::default();
    let mut deleted = if r.in_use { None } else { journal.deleted_at(r.no, r.seq) };
    let (mut dir, mut name, mut in_bin) = (orphan_dir(), String::new(), false);
    let mut times = r.std;
    match r.best_name() {
        Some(n) => {
            let p = paths.of(n.parent, 0);
            if p.lost {
                flags |= Flags::PATH_LOST;
            }
            (dir, name, in_bin) = (p.path.clone(), n.name.clone(), p.bin);
            let mut thrown = p.thrown;
            if times == Times::default() {
                times = n.times;
            }
            if let Some(i) = paths.recycled.get(&(n.parent.no, n.name.clone())) {
                (dir, name, in_bin, thrown) = (i.dir.clone(), i.name.clone(), true, i.deleted);
                flags |= Flags::RENAMED_BACK;
            }
            if in_bin {
                flags |= Flags::IN_BIN;
                if deleted.is_none() && thrown.is_some() {
                    deleted = thrown;
                    flags |= Flags::BIN_TIME;
                }
            }
        }
        None => flags |= Flags::NAME_LOST | Flags::PATH_LOST,
    }
    if name.is_empty() {
        name = format!("file-{}", r.no);
    }
    let state = match (lost, r.in_use) {
        (true, _) => State::Lost,
        (_, true) if in_bin => State::Recycled,
        (_, true) => State::Existing,
        _ => State::Deleted,
    };
    times.deleted = deleted;
    let make = |name: String, kind: Kind, flags: Flags| {
        let mut e = Entry::new(name, dir.clone(), kind, state);
        e.times = times;
        e.flags = flags;
        e.volume = volume;
        e.origin = format!("MFT {}", r.no);
        e
    };
    if r.is_dir {
        out.push(make(name, Kind::Directory, flags));
        return;
    }

    let mut names: Vec<&str> = r.streams.iter().map(|s| s.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    if !names.contains(&"") {
        names.insert(0, "");
    }
    for sname in names {
        if !sname.is_empty() && is_boring_stream(sname) {
            continue;
        }
        let parts: Vec<&Stream> = r.streams.iter().filter(|s| s.name == sname).collect();
        let kind = if !sname.is_empty() {
            Kind::Stream
        } else if matches!(r.reparse, Some(REPARSE_SYMLINK | REPARSE_JUNCTION)) {
            Kind::Symlink
        } else {
            Kind::File
        };
        let full = if sname.is_empty() { name.clone() } else { format!("{name}:{sname}") };
        let mut e = make(full, kind, flags);
        let Some(first) = parts.first() else {
            // The unnamed stream is missing altogether.
            e.quality = Quality::Lost;
            e.intact = 0;
            e.flags |= Flags::NO_CONTENT;
            out.push(e);
            continue;
        };
        if first.is_encrypted() {
            e.flags |= Flags::ENCRYPTED;
        }
        if sname.is_empty() {
            match r.reparse {
                // The content sits in another stream, packed by the system.
                Some(REPARSE_WOF | REPARSE_DEDUP) => e.flags |= Flags::UNSUPPORTED,
                Some(t) if is_cloud(t) => e.flags |= Flags::SPARSE,
                _ => {}
            }
        }
        if let Data::Resident(d) = &first.data {
            e.size = d.len() as u64;
            e.layout = Layout::inline(d);
            e.flags |= Flags::RESIDENT;
            e.quality = Quality::Excellent;
        } else {
            let runs = parts.iter().filter_map(|s| match &s.data {
                Data::Runs(r) => Some(r.clone()),
                _ => None,
            });
            match record::assemble(runs.collect()) {
                Some(a) => {
                    e.size = a.size;
                    let compressed = first.is_compressed();
                    if compressed {
                        e.flags |= Flags::COMPRESSED;
                    }
                    if first.is_sparse() {
                        e.flags |= Flags::SPARSE;
                    }
                    let covered: u64 = a.runs.iter().map(|r| r.len.saturating_mul(geo.cluster)).fold(0, u64::saturating_add);
                    e.layout = record::layout(&a, compressed, base, geo.cluster);
                    if a.broken || covered < a.valid {
                        // Part of the cluster list is gone.
                        let have: u64 = e.layout.0.iter().filter(|s| !matches!(s, Segment::Zero { .. })).map(Segment::len).sum();
                        e.intact = (have as u128 * 100 / a.size.max(1) as u128) as u8;
                        e.quality = if have == 0 { Quality::Lost } else { Quality::Poor };
                        e.flags |= Flags::NO_CONTENT;
                    }
                    if a.size > geo.total() && !first.is_sparse() && !compressed {
                        e.size = e.layout.len();
                        e.flags |= Flags::SIZE_GUESSED;
                    }
                }
                None => {
                    e.quality = Quality::Lost;
                    e.intact = 0;
                    e.flags |= Flags::NO_CONTENT;
                }
            }
        }
        out.push(e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycle_bin_records() {
        let path = r"C:\Users\Анна\Desktop\фото.jpg";
        let u: Vec<u8> = path.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let mut v2 = vec![0u8; 28];
        v2[0] = 2;
        v2[16..24].copy_from_slice(&134_000_000_000_000_000u64.to_le_bytes());
        v2[24..28].copy_from_slice(&((u.len() / 2) as u32).to_le_bytes());
        v2.extend(&u);
        let i = parse_recycle_info(&v2).unwrap();
        assert_eq!((&*i.dir, i.name.as_str()), ("Users/Анна/Desktop", "фото.jpg"));
        assert!(i.deleted.is_some());
        let mut v1 = vec![0u8; 24 + 520];
        v1[0] = 1;
        v1[24..24 + u.len()].copy_from_slice(&u);
        assert_eq!(parse_recycle_info(&v1).unwrap().name, "фото.jpg");
        assert!(parse_recycle_info(&[2; 10]).is_none());
    }

    #[test]
    fn parent_loops_end() {
        let mut dirs = HashMap::new();
        for (a, b) in [(30u64, 31u64), (31, 30)] {
            dirs.insert(a, Dir { seq: 1, in_use: true, parent: Ref { no: b, seq: 1 }, name: format!("d{a}") });
        }
        let (rec, j) = (HashMap::new(), Journal::default());
        let mut p = Paths { dirs: &dirs, recycled: &rec, journal: &j, memo: HashMap::new() };
        assert!(p.of(Ref { no: 30, seq: 1 }, 0).lost);
    }
}
