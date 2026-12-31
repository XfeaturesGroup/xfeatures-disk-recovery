//! FAT12, FAT16 and FAT32: memory cards, USB sticks, cameras.
//!
//! Deleting a file replaces the first byte of its name with E5 and frees its
//! cluster chain. The first cluster and the size stay, the chain does not, so
//! the rest of the file is taken from the free clusters that follow.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use chrono::{Local, NaiveDate, TimeZone};

use super::{FsInfo, FsKind, FsOutcome, ScanCtx, join};
use crate::alloc::AllocMap;
use crate::bytes::{cstr, has, le16, le32, u8_at};
use crate::control::Stage;
use crate::entry::{Entry, Flags, Kind, Layout, Quality, Segment, State, Times};
use crate::error::{Error, Result};
use crate::source::Volume;

const ENTRY: usize = 32;
const ATTR_VOLUME: u8 = 0x08;
const ATTR_DIR: u8 = 0x10;
const ATTR_LFN: u8 = 0x0f;
/// A directory cannot be larger than 65536 entries.
const MAX_DIR: usize = 65536 * ENTRY;

#[derive(Clone, Debug)]
pub struct Fat {
    pub kind: FsKind,
    sector: u64,
    pub cluster: u64,
    fat_start: u64,
    fat_len: u64,
    fats: u64,
    root_start: u64,
    root_len: u64,
    root_cluster: u32,
    pub data_start: u64,
    pub clusters: u32,
}

impl Fat {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if !matches!(u8_at(b, 0)?, 0xeb | 0xe9) || le16(b, 510)? != 0xaa55 {
            return None;
        }
        let sector = le16(b, 11)? as u64;
        let spc = u8_at(b, 13)? as u64;
        let reserved = le16(b, 14)? as u64;
        let fats = u8_at(b, 16)? as u64;
        let root_entries = le16(b, 17)? as u64;
        let total = match le16(b, 19)? {
            0 => le32(b, 32)? as u64,
            n => n as u64,
        };
        let media = u8_at(b, 21)?;
        let fat16 = le16(b, 22)? as u64;
        let fat_sectors = if fat16 != 0 { fat16 } else { le32(b, 36)? as u64 };
        if !matches!(sector, 512 | 1024 | 2048 | 4096) || !spc.is_power_of_two() || reserved == 0 || !matches!(fats, 1..=4) || fat_sectors == 0 || !(media == 0xf0 || media >= 0xf8)
        {
            return None;
        }
        let root_sectors = (root_entries * ENTRY as u64).div_ceil(sector);
        let meta = reserved + fats * fat_sectors + root_sectors;
        let clusters = total.checked_sub(meta)? / spc;
        // The type is defined by the number of clusters and nothing else.
        let kind = match clusters {
            0 => return None,
            1..4085 => FsKind::Fat12,
            4085..65525 => FsKind::Fat16,
            65525..0x0fff_fff7 if root_entries == 0 => FsKind::Fat32,
            _ => return None,
        };
        // Small FAT32 volumes made by careless formatters break that rule.
        let kind = if fat16 == 0 && root_entries == 0 { FsKind::Fat32 } else { kind };
        if kind != FsKind::Fat32 && root_entries == 0 {
            return None;
        }
        Some(Self {
            kind,
            sector,
            cluster: spc * sector,
            fat_start: reserved * sector,
            fat_len: fat_sectors * sector,
            fats,
            root_start: (reserved + fats * fat_sectors) * sector,
            root_len: root_sectors * sector,
            root_cluster: if kind == FsKind::Fat32 { le32(b, 44)? } else { 0 },
            data_start: meta * sector,
            clusters: clusters as u32,
        })
    }

    fn valid(&self, c: u32) -> bool {
        c >= 2 && c - 2 < self.clusters
    }

    /// Volume offset of a cluster.
    fn offset(&self, c: u32) -> u64 {
        self.data_start + (c as u64 - 2) * self.cluster
    }

    fn total(&self) -> u64 {
        self.data_start + self.clusters as u64 * self.cluster
    }
}

fn geometry(vol: &Volume) -> Option<Fat> {
    // FAT32 keeps a copy of the boot sector in sector 6.
    [0, 6 * 512, 6 * 4096].into_iter().find_map(|o| Fat::parse(&vol.cached(o, 512)?).filter(|f| o == 0 || f.kind == FsKind::Fat32))
}

pub fn detect(vol: &Volume) -> Option<FsInfo> {
    let f = geometry(vol)?;
    // Without a magic number, the start of the table itself is the proof: its
    // first entry repeats the media byte and all ones.
    let table = vol.cached(f.fat_start, 8)?;
    if table[0] < 0xf0 || table[1] != 0xff {
        return None;
    }
    let mut i = FsInfo::new(f.kind, f.cluster, f.total());
    let b = vol.cached(0, 512)?;
    let at = if f.kind == FsKind::Fat32 { 67 } else { 39 };
    if b.get(at - 1) == Some(&0x29) {
        let id = le32(&b, at)?;
        i.id = Some(format!("{:04X}-{:04X}", id >> 16, id & 0xffff));
        i.label = b.get(at + 4..at + 15).map(cstr).filter(|s| !s.is_empty() && s != "NO NAME");
    }
    i.detail("fatCopies", f.fats);
    i.detail("oem", cstr(&b[3..11]));
    Some(i)
}

/// The allocation table in memory: one entry per cluster.
struct Table(Vec<u32>);

impl Table {
    fn read(vol: &Volume, f: &Fat) -> Self {
        let n = f.clusters as usize + 2;
        let need = match f.kind {
            FsKind::Fat12 => (n * 3).div_ceil(2),
            FsKind::Fat16 => n * 2,
            _ => n * 4,
        };
        let mut raw = vec![0u8; need.min(f.fat_len as usize) + 4];
        let len = raw.len() - 4;
        // The first readable copy is used; copies are identical on a healthy disk.
        for copy in 0..f.fats {
            if vol.read_lossy(f.fat_start + copy * f.fat_len, &mut raw[..len]) == 0 {
                break;
            }
        }
        let get = |i: usize| -> u32 {
            match f.kind {
                FsKind::Fat12 => {
                    let v = le16(&raw, i * 3 / 2).unwrap_or(0) as u32;
                    let v = if i.is_multiple_of(2) { v & 0xfff } else { v >> 4 };
                    if v >= 0xff7 { v | 0x0fff_f000 } else { v }
                }
                FsKind::Fat16 => {
                    let v = le16(&raw, i * 2).unwrap_or(0) as u32;
                    if v >= 0xfff7 { v | 0x0fff_0000 } else { v }
                }
                _ => le32(&raw, i * 4).unwrap_or(0) & 0x0fff_ffff,
            }
        };
        Self((0..n).map(get).collect())
    }

    fn next(&self, c: u32) -> u32 {
        self.0.get(c as usize).copied().unwrap_or(0)
    }

    fn is_free(&self, c: u32) -> bool {
        self.next(c) == 0
    }

    /// Clusters of a live file.
    fn chain(&self, f: &Fat, first: u32, max: usize) -> Vec<u32> {
        let mut out = Vec::new();
        let mut c = first;
        while f.valid(c) && out.len() < max {
            out.push(c);
            c = self.next(c);
        }
        out
    }
}

/// DOS date and time are local; the disk does not say which zone, so the zone
/// of this computer is assumed.
pub(super) fn dos_time(date: u16, time: u16, tenths: u8) -> Option<i64> {
    let d = NaiveDate::from_ymd_opt(1980 + (date >> 9) as i32, (date >> 5 & 15) as u32, (date & 31) as u32)?;
    let t = d.and_hms_milli_opt((time >> 11) as u32, (time >> 5 & 63) as u32, ((time & 31) * 2) as u32, 0)?;
    Some(Local.from_local_datetime(&t).earliest()?.timestamp_millis() + tenths as i64 * 10)
}

#[derive(Debug, Clone)]
struct DirEntry {
    name: String,
    deleted: bool,
    /// The first letter of the 8.3 name could not be restored.
    name_damaged: bool,
    attr: u8,
    cluster: u32,
    size: u32,
    times: Times,
}

impl DirEntry {
    fn is_dir(&self) -> bool {
        self.attr & ATTR_DIR != 0
    }
}

fn short_checksum(n: &[u8]) -> u8 {
    n.iter().fold(0u8, |s, &b| s.rotate_right(1).wrapping_add(b))
}

/// Code page 437 is close enough for the rare 8.3 name with other letters.
fn oem(b: &[u8]) -> String {
    const HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
    b.iter().map(|&c| if c < 0x80 { c as char } else { HIGH.chars().nth(c as usize - 0x80).unwrap_or('_') }).collect()
}

fn parse_dir(buf: &[u8]) -> Vec<DirEntry> {
    let mut out = Vec::new();
    // Long-name pieces seen just before the short entry they belong to.
    let mut lfn: Vec<&[u8]> = Vec::new();
    for e in buf.as_chunks::<ENTRY>().0 {
        if e[0] == 0 {
            // The end marker. Entries after it may be leftovers, and old ones
            // are welcome here, but blank space is not worth reading on.
            lfn.clear();
            continue;
        }
        if e[11] & 0x3f == ATTR_LFN {
            if e[0] & 0x40 != 0 && e[0] != 0xe5 {
                lfn.clear();
            }
            lfn.push(e);
            continue;
        }
        let parts = std::mem::take(&mut lfn);
        out.extend(parse_entry(e, &parts));
    }
    out
}

fn parse_entry(e: &[u8], lfn: &[&[u8]]) -> Option<DirEntry> {
    let deleted = e[0] == 0xe5;
    let attr = e[11];
    if attr & ATTR_VOLUME != 0 || attr & 0xc0 != 0 || e[0] == b'.' {
        return None;
    }
    let mut short: [u8; 11] = e[..11].try_into().ok()?;
    if short[0] == 0x05 {
        short[0] = 0xe5;
    }
    let mut name_damaged = false;
    // Pieces are stored last to first. For a deleted file every sequence
    // number is overwritten, but the shared checksum tells which belong here.
    let sum = lfn.last().map(|l| l[13]);
    let own: Vec<_> = lfn.iter().rev().take_while(|l| Some(l[13]) == sum && (l[0] == 0xe5) == deleted).collect();
    let mut units: Vec<u16> = Vec::new();
    for l in &own {
        for r in [1..11, 14..26, 28..32] {
            units.extend(l[r].as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)));
        }
    }
    let end = units.iter().position(|&u| u == 0 || u == 0xffff).unwrap_or(units.len());
    let long = String::from_utf16_lossy(&units[..end]);
    let mut name = None;
    if !long.is_empty() {
        if deleted {
            // The checksum covers the lost first letter, which gives it back.
            let known = (0x21..=0xffu8).find(|&c| {
                let mut s = short;
                s[0] = c;
                Some(short_checksum(&s)) == sum && !c.is_ascii_lowercase()
            });
            if known.is_some() {
                name = Some(long);
            }
        } else if Some(short_checksum(&short)) == sum {
            name = Some(long);
        }
    }
    let name = match name {
        Some(n) => n,
        None => {
            if short[1..].iter().any(|&c| c < 0x20) {
                return None;
            }
            if deleted {
                short[0] = b'_';
                name_damaged = true;
            }
            let (mut stem, mut ext) = (oem(&short[..8]).trim_end().to_string(), oem(&short[8..]).trim_end().to_string());
            // Windows NT keeps "all lowercase" as two flags.
            if e[12] & 0x08 != 0 {
                stem = stem.to_lowercase();
            }
            if e[12] & 0x10 != 0 {
                ext = ext.to_lowercase();
            }
            if ext.is_empty() { stem } else { format!("{stem}.{ext}") }
        }
    };
    if name.is_empty() || name.contains(['/', '\0']) {
        return None;
    }
    let w = |o| le16(e, o).unwrap_or(0);
    let times = Times { created: dos_time(w(16), w(14), e[13]), modified: dos_time(w(24), w(22), 0), accessed: dos_time(w(18), 0, 0), deleted: None };
    Some(DirEntry { name, deleted, name_damaged, attr, cluster: (w(20) as u32) << 16 | w(26) as u32, size: le32(e, 28)?, times })
}

struct Walker<'a, 'b> {
    ctx: &'a ScanCtx<'b>,
    fat: Fat,
    table: Table,
    seen: HashSet<u32>,
    /// Loose continuations of folders, by cluster.
    more: RefCell<BTreeSet<u32>>,
    read: RefCell<HashSet<u64>>,
    out: Vec<Entry>,
    state: State,
}

impl Walker<'_, '_> {
    fn read_chain(&self, chain: &[u32]) -> Vec<u8> {
        let mut buf = vec![0u8; (chain.len() * self.fat.cluster as usize).min(MAX_DIR)];
        for (part, &c) in buf.chunks_mut(self.fat.cluster as usize).zip(chain) {
            self.ctx.vol.read_lossy(self.fat.offset(c), part);
            self.read.borrow_mut().insert(self.ctx.vol.base + self.fat.offset(c));
        }
        buf
    }

    fn looks_like_dir(&self, c: u32, parent: Option<u32>) -> bool {
        self.ctx.vol.cached(self.fat.offset(c), 64).is_some_and(|b| is_dir_start(&b, Some(c), parent))
    }

    fn visit(&mut self, buf: &[u8], own: u32, dir: Arc<str>, lost: bool, depth: u32) -> Result<()> {
        self.ctx.ctl.checkpoint()?;
        for d in parse_dir(buf) {
            let deleted = d.deleted || lost;
            let cluster = self.real_cluster(&d, own, deleted);
            if d.is_dir() {
                let path = join(&dir, &d.name);
                let live = !deleted;
                let ok = self.fat.valid(cluster) && self.looks_like_dir(cluster, Some(own));
                if deleted || self.ctx.opts.existing {
                    let mut e = self.entry(&d, dir.clone(), Kind::Directory, deleted);
                    if !ok {
                        e.quality = Quality::Lost;
                        e.intact = 0;
                        e.flags |= Flags::NO_CONTENT;
                    }
                    self.out.push(e);
                }
                if ok && depth < 128 && self.seen.insert(cluster) {
                    let chain = if live { self.table.chain(&self.fat, cluster, MAX_DIR / self.fat.cluster as usize + 1) } else { self.dir_clusters(cluster) };
                    let b = self.read_chain(&chain);
                    self.visit(&b, cluster, path, deleted, depth + 1)?;
                }
            } else if deleted || self.ctx.opts.existing {
                let mut e = self.entry(&d, dir.clone(), Kind::File, deleted);
                e.size = d.size as u64;
                e.origin = format!("cluster {cluster}");
                if d.size > 0 {
                    self.place(&mut e, cluster, deleted);
                }
                self.out.push(e);
            }
            if self.out.len() >= 4096 {
                (self.ctx.sink)(std::mem::take(&mut self.out));
            }
        }
        Ok(())
    }

    fn entry(&self, d: &DirEntry, dir: Arc<str>, kind: Kind, deleted: bool) -> Entry {
        let mut e = Entry::new(d.name.clone(), dir, kind, if deleted { self.state } else { State::Existing });
        e.times = d.times;
        e.volume = self.ctx.index;
        if d.name_damaged {
            e.flags |= Flags::NAME_LOST;
        }
        e
    }

    /// Windows clears the upper half of the first cluster number when it
    /// deletes from FAT32. The candidates are tried until one fits.
    fn real_cluster(&self, d: &DirEntry, own: u32, deleted: bool) -> u32 {
        if !deleted || self.fat.kind != FsKind::Fat32 || d.cluster > 0xffff || self.fat.clusters <= 0xffff || d.cluster == 0 && d.size == 0 && !d.is_dir() {
            return d.cluster;
        }
        let fits = |c: u32| {
            if !self.fat.valid(c) || !self.table.is_free(c) {
                return false;
            }
            if d.is_dir() {
                return self.looks_like_dir(c, Some(own));
            }
            let want = crate::carve::expected(crate::category::extension(&d.name));
            want.is_some() && self.ctx.vol.cached(self.fat.offset(c), 512.min(self.fat.cluster as usize)).is_some_and(|b| crate::carve::matches_ext(&b, want))
        };
        if fits(d.cluster) {
            return d.cluster;
        }
        // Files tend to lie near their folder, so its neighbourhood goes first.
        let home = own >> 16;
        let mut highs: Vec<u32> = (0..=self.fat.clusters >> 16).collect();
        highs.sort_by_key(|h| h.abs_diff(home));
        highs.into_iter().map(|h| h << 16 | d.cluster).find(|&c| fits(c)).unwrap_or_else(|| {
            let near = home << 16 | d.cluster;
            if !self.table.is_free(d.cluster) && self.fat.valid(near) && self.table.is_free(near) { near } else { d.cluster }
        })
    }

    /// A deleted directory: its clusters follow each other as long as they
    /// still hold directory entries.
    fn dir_clusters(&self, first: u32) -> Vec<u32> {
        let mut v = vec![first];
        let mut c = first + 1;
        while v.len() * (self.fat.cluster as usize) < MAX_DIR && self.fat.valid(c) && self.table.is_free(c) {
            let Some(b) = self.ctx.vol.cached(self.fat.offset(c), self.fat.cluster.min(4096) as usize) else { break };
            if !is_dir_body(&b) {
                break;
            }
            v.push(c);
            c += 1;
        }
        // A folder without an end mark went on somewhere: in the next loose
        // piece, because clusters are given out in ascending order.
        let mut more = self.more.borrow_mut();
        for c in &v {
            more.remove(c);
        }
        while !more.is_empty() && v.len() * (self.fat.cluster as usize) < MAX_DIR {
            let last = v[v.len() - 1];
            let tail = self.ctx.vol.cached(self.fat.offset(last) + self.fat.cluster - ENTRY as u64, 1);
            if tail.is_none_or(|t| t[0] == 0) {
                break;
            }
            let Some(&n) = more.range(last + 1..).next() else { break };
            more.remove(&n);
            v.push(n);
        }
        v
    }

    fn place(&self, e: &mut Entry, first: u32, deleted: bool) {
        if !self.fat.valid(first) {
            e.quality = Quality::Lost;
            e.intact = 0;
            e.flags |= Flags::NO_CONTENT;
            return;
        }
        let need = e.size.div_ceil(self.fat.cluster) as usize;
        let clusters = if deleted {
            if !self.table.is_free(first) {
                // The start is taken: the rest cannot be placed reliably.
                let n = (need as u32).min(self.fat.clusters - (first - 2));
                (first..first + n).collect()
            } else {
                if need > 1 {
                    e.flags |= Flags::LAYOUT_GUESSED;
                }
                // Clusters taken by live files were most likely taken already
                // when this file was written, so it went around them.
                (first..self.fat.clusters + 2).filter(|&c| self.table.is_free(c)).take(need).collect()
            }
        } else {
            self.table.chain(&self.fat, first, need)
        };
        e.layout = to_layout(&clusters, |c| self.ctx.vol.base + self.fat.offset(c), self.fat.cluster, e.size);
    }
}

pub(super) fn to_layout(clusters: &[u32], at: impl Fn(u32) -> u64, size: u64, total: u64) -> Layout {
    let mut l = Layout::default();
    for &c in clusters {
        l.push(Segment::Raw { off: at(c), len: size });
    }
    l.truncate(total);
    l
}

/// The first two entries of every subdirectory are "." and "..".
pub fn is_dir_start(b: &[u8], own: Option<u32>, parent: Option<u32>) -> bool {
    let cluster = |o: usize| Some((le16(b, o + 20)? as u32) << 16 | le16(b, o + 26)? as u32);
    has(b, 0, b".          ")
        && has(b, 32, b"..         ")
        && b[11] & ATTR_DIR != 0
        && b[43] & ATTR_DIR != 0
        && own.is_none_or(|o| cluster(0) == Some(o))
        && parent.is_none_or(|p| cluster(32).is_some_and(|c| c == p || c == 0))
}

/// A sector of folder entries, the first one or any other.
pub fn is_dir_sector(b: &[u8]) -> bool {
    is_dir_start(b, None, None) || is_dir_body(b)
}

fn is_dir_body(b: &[u8]) -> bool {
    let mut n = 0;
    for e in b.as_chunks::<ENTRY>().0.iter().take(16) {
        if e[0] == 0 {
            // The end marker counts only after real entries.
            return n > 0;
        }
        let lfn = e[11] == ATTR_LFN && e[12] == 0 && e[26] == 0 && e[27] == 0;
        let day_ok = |o: usize| le16(e, o).is_some_and(|d| d == 0 || (1..=12).contains(&(d >> 5 & 15)) && d & 31 != 0);
        let letter = |c: &u8| *c >= 0x20 && !c.is_ascii_lowercase() && !b"\"*+,/:;<=>?[\\]|.".contains(c);
        let short = e[11] & 0xc8 == 0 && e[12] & !0x18 == 0 && e[1..11].iter().all(letter) && day_ok(24) && day_ok(16);
        if !lfn && !short || is_dir_start(b, None, None) {
            return false;
        }
        n += 1;
    }
    n > 0
}

pub fn scan(ctx: &ScanCtx, info: &mut FsInfo) -> Result<FsOutcome> {
    let fat = geometry(ctx.vol).ok_or_else(|| Error::corrupt("FAT boot sector"))?;
    ctx.ctl.begin(Stage::Metadata, fat.fat_len);
    let table = Table::read(ctx.vol, &fat);
    ctx.ctl.advance(fat.fat_len);

    let base = ctx.vol.base;
    let mut alloc = AllocMap::new(base + fat.data_start, fat.cluster, fat.clusters as u64);
    for c in 0..fat.clusters {
        if !table.is_free(c + 2) {
            alloc.set_used(c as u64, 1);
        }
    }
    info.free = Some(alloc.free_bytes());

    let (root, own) = if fat.kind == FsKind::Fat32 { (table.chain(&fat, fat.root_cluster, MAX_DIR / fat.cluster as usize + 1), 0) } else { (Vec::new(), 0) };
    let mut w = Walker { ctx, fat, table, seen: HashSet::new(), more: Default::default(), read: Default::default(), out: Vec::new(), state: State::Deleted };
    let buf = if w.fat.kind == FsKind::Fat32 {
        w.read_chain(&root)
    } else {
        let mut b = vec![0u8; w.fat.root_len as usize];
        ctx.vol.read_lossy(w.fat.root_start, &mut b);
        b
    };
    w.visit(&buf, own, "".into(), false, 0)?;
    (ctx.sink)(std::mem::take(&mut w.out));
    let _ = w.fat.sector;
    Ok(FsOutcome { alloc: Some(alloc), folders: w.read.into_inner() })
}

/// What the sweep saw of old FAT folders, by media offset.
#[derive(Default)]
pub struct LostDirs {
    /// First clusters, which begin with ".": `(offset, own cluster, parent)`.
    pub starts: Vec<(u64, u32, u32)>,
    /// Sectors full of folder entries without that beginning.
    pub more: Vec<u64>,
}

impl LostDirs {
    pub fn is_empty(&self) -> bool {
        self.starts.is_empty() && self.more.is_empty()
    }

    /// Takes note of a sector; true when it belongs to a folder.
    pub fn offer(&mut self, at: u64, b: &[u8]) -> bool {
        const MAX: usize = 4 << 20;
        if is_dir_start(b, None, None) {
            let c = |o: usize| le16(b, o + 20).zip(le16(b, o + 26)).map_or(0, |(h, l)| (h as u32) << 16 | l as u32);
            if self.starts.len() < MAX {
                self.starts.push((at, c(0), c(32)));
            }
            return true;
        }
        if self.more.len() < MAX && is_dir_body(b) {
            self.more.push(at);
            return true;
        }
        false
    }

    /// Forgets the folders read by the main scan.
    pub fn forget(&mut self, read: &HashSet<u64>) {
        self.starts.retain(|s| !read.contains(&s.0));
        self.more.retain(|o| !read.contains(o));
    }

    pub fn split_off(&mut self, r: std::ops::Range<u64>) -> Self {
        let (starts, rest) = std::mem::take(&mut self.starts).into_iter().partition(|s| r.contains(&s.0));
        self.starts = rest;
        let (more, rest) = std::mem::take(&mut self.more).into_iter().partition(|o| r.contains(o));
        self.more = rest;
        Self { starts, more }
    }
}

impl Fat {
    /// The volume as its folders describe it: each knows its own cluster
    /// number, so any two give the cluster size and the start of the data.
    fn solve(starts: &[(u64, u32, u32)], base: u64, end: u64) -> Option<Self> {
        let mut votes: std::collections::HashMap<(u64, u64), u32> = std::collections::HashMap::new();
        for (i, a) in starts.iter().enumerate() {
            // Neighbours suffice, and keep this linear.
            for b in starts[i + 1..].iter().take(16) {
                let (Some(d), Some(n)) = (b.0.checked_sub(a.0), b.1.checked_sub(a.1)) else { continue };
                if n == 0 || !d.is_multiple_of(n as u64) {
                    continue;
                }
                let cluster = d / n as u64;
                if (512..=65536).contains(&cluster)
                    && cluster.is_power_of_two()
                    && a.1 >= 2
                    && let Some(start) = a.0.checked_sub((a.1 as u64 - 2) * cluster).filter(|&s| s >= base)
                {
                    *votes.entry((cluster, start - base)).or_default() += 1;
                }
            }
        }
        let ((cluster, data_start), _) = votes.into_iter().max_by_key(|v| v.1)?;
        let clusters = ((end - base - data_start) / cluster).min(0x0fff_fff0) as u32;
        Some(Self { kind: FsKind::Fat32, sector: 512, cluster, fat_start: 0, fat_len: 0, fats: 0, root_start: 0, root_len: 0, root_cluster: 0, data_start, clusters })
    }
}

/// Folders found by the sweep that no live or deleted folder led to: after a
/// quick format the root is empty but subfolders are still in place.
pub fn scan_lost_dirs(ctx: &ScanCtx, mut dirs: LostDirs) -> Result<()> {
    let base = ctx.vol.base;
    let mut known = geometry(ctx.vol).filter(|_| detect(ctx.vol).is_some());
    // The current geometry, then as many earlier ones as the folders tell of.
    for _ in 0..8 {
        let (fat, table) = match known.take() {
            Some(f) => {
                let t = Table::read(ctx.vol, &f);
                (f, t)
            }
            None => match Fat::solve(&dirs.starts, base, base + ctx.vol.len) {
                Some(f) => (f, Table(Vec::new())),
                None => break,
            },
        };
        let number = |o: u64| {
            let rel = o.checked_sub(base + fat.data_start)?;
            let c = u32::try_from(rel / fat.cluster + 2).ok()?;
            (rel.is_multiple_of(fat.cluster) && fat.valid(c)).then_some(c)
        };
        let (own, rest): (Vec<_>, Vec<_>) = dirs.starts.iter().partition(|s| number(s.0) == Some(s.1));
        dirs.starts = rest;
        let more = dirs.more.iter().filter_map(|&o| number(o)).collect();
        if own.is_empty() {
            continue;
        }
        lost_tree(ctx, Walker { ctx, fat, table, seen: HashSet::new(), more: RefCell::new(more), read: Default::default(), out: Vec::new(), state: State::Lost }, own)?;
    }
    Ok(())
}

fn lost_tree(ctx: &ScanCtx, mut w: Walker, mut starts: Vec<(u64, u32, u32)>) -> Result<()> {
    let all: HashSet<u32> = starts.iter().map(|s| s.1).collect();
    // Tops first: their children are reached through them, with real names.
    starts.sort_by_key(|s| all.contains(&s.2));
    for (_, c, _) in starts {
        if w.seen.insert(c) {
            let b = w.read_chain(&w.dir_clusters(c));
            w.visit(&b, c, join(&super::orphan_dir(), &format!("folder-{c}")), true, 0)?;
        }
    }
    // Pieces without a beginning: most likely the rest of the old root.
    loop {
        let Some(c) = w.more.borrow_mut().pop_first() else { break };
        let b = w.read_chain(&w.dir_clusters(c));
        w.visit(&b, 0, join(&super::orphan_dir(), &format!("folder-{c}")), true, 0)?;
    }
    let mut out = std::mem::take(&mut w.out);
    for e in &mut out {
        e.flags |= Flags::PATH_LOST;
    }
    (ctx.sink)(out);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lfn_entry(seq: u8, sum: u8, units: &[u16]) -> [u8; 32] {
        let mut e = [0xffu8; 32];
        e[0] = seq;
        e[11] = ATTR_LFN;
        e[12] = 0;
        e[13] = sum;
        e[26] = 0;
        e[27] = 0;
        let mut u = units.to_vec();
        if u.len() < 13 {
            u.push(0);
        }
        u.resize(13, 0xffff);
        let slots = (1..11).step_by(2).chain((14..26).step_by(2)).chain((28..32).step_by(2));
        for (o, v) in slots.zip(u) {
            e[o..o + 2].copy_from_slice(&v.to_le_bytes());
        }
        e
    }

    #[test]
    fn deleted_long_names_come_back_whole() {
        let name: Vec<u16> = "Отпуск на море.jpg".encode_utf16().collect();
        let short = *b"OTPUSK~1JPG";
        let sum = short_checksum(&short);
        let mut dir = Vec::new();
        dir.extend(lfn_entry(0xe5, sum, &name[13..]));
        dir.extend(lfn_entry(0xe5, sum, &name[..13]));
        let mut s = [0u8; 32];
        s[..11].copy_from_slice(&short);
        s[0] = 0xe5;
        s[11] = 0x20;
        s[26] = 9;
        s[28] = 100;
        dir.extend(s);
        // A short-only neighbour must not inherit the long name.
        s[1..11].copy_from_slice(b"EADME  TXT");
        dir.extend(s);
        let got = parse_dir(&dir);
        assert_eq!(got[0].name, "Отпуск на море.jpg");
        assert!(got[0].deleted && !got[0].name_damaged);
        assert_eq!((got[0].cluster, got[0].size), (9, 100));
        assert_eq!(got[1].name, "_EADME.TXT");
        assert!(got[1].name_damaged);
    }

    #[test]
    fn dates_of_zero_are_absent() {
        assert_eq!(dos_time(0, 0, 0), None);
        assert!(dos_time((46 << 9) | (12 << 5) | 25, 0, 0).is_some());
    }
}
