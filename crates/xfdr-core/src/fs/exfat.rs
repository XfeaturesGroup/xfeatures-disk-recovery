//! exFAT: large memory cards and USB drives.
//!
//! Deleting clears the "in use" bit of each directory entry and the bits of
//! the clusters; names, sizes and the first cluster stay intact.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::fat::{dos_time, to_layout};
use super::{FsInfo, FsKind, FsOutcome, ScanCtx, join};
use crate::alloc::AllocMap;
use crate::bytes::{has, le16, le32, le64, u8_at, utf16le};
use crate::control::Stage;
use crate::entry::{Entry, Flags, Kind, Quality, State, Times};
use crate::error::{Error, Result};
use crate::source::Volume;

const ENTRY: usize = 32;
const IN_USE: u8 = 0x80;
const MAX_DIR: u64 = 256 << 20;

struct ExFat {
    cluster: u64,
    clusters: u32,
    heap: u64,
    fat: u64,
    fat_len: u64,
    root: u32,
    serial: u32,
    version: u16,
    total: u64,
}

impl ExFat {
    fn parse(b: &[u8]) -> Option<Self> {
        if !has(b, 3, b"EXFAT   ") {
            return None;
        }
        let (bs, cs) = (u8_at(b, 108)? as u32, u8_at(b, 109)? as u32);
        if !(9..=12).contains(&bs) || bs + cs > 25 {
            return None;
        }
        let s = 1u64 << bs;
        let f = Self {
            cluster: s << cs,
            clusters: le32(b, 92)?,
            heap: le32(b, 88)? as u64 * s,
            fat: le32(b, 80)? as u64 * s,
            fat_len: le32(b, 84)? as u64 * s,
            root: le32(b, 96)?,
            serial: le32(b, 100)?,
            version: le16(b, 104)?,
            total: le64(b, 72)?.checked_mul(s)?,
        };
        (f.clusters > 0 && f.valid(f.root) && f.fat > 0 && f.heap > f.fat).then_some(f)
    }

    fn valid(&self, c: u32) -> bool {
        c >= 2 && c - 2 < self.clusters
    }

    fn offset(&self, c: u32) -> u64 {
        self.heap + (c as u64 - 2) * self.cluster
    }
}

fn geometry(vol: &Volume) -> Option<ExFat> {
    // The backup boot region begins at sector 12.
    [0, 12 * 512, 12 * 4096].into_iter().find_map(|o| ExFat::parse(&vol.cached(o, 512)?))
}

pub fn detect(vol: &Volume) -> Option<FsInfo> {
    let f = geometry(vol)?;
    // The root folder starts with system entries: label, bitmap or case table.
    if !matches!(vol.cached(f.offset(f.root), 1)?[0], 0x01..=0x05 | 0x81..=0x85) {
        return None;
    }
    let mut i = FsInfo::new(FsKind::ExFat, f.cluster, f.total.min(vol.len));
    i.id = Some(format!("{:04X}-{:04X}", f.serial >> 16, f.serial & 0xffff));
    i.version = Some(format!("{}.{}", f.version >> 8, f.version & 0xff));
    let root = vol.cached(f.offset(f.root), f.cluster.min(65536) as usize).unwrap_or_default();
    i.label = root.as_chunks::<ENTRY>().0.iter().find(|e| e[0] == 0x83).map(|e| utf16le(&e[2..2 + (e[1] as usize).min(11) * 2])).filter(|s| !s.is_empty());
    Some(i)
}

struct Item {
    name: String,
    deleted: bool,
    dir: bool,
    first: u32,
    size: u64,
    valid: u64,
    contiguous: bool,
    times: Times,
    intact: bool,
}

/// Timestamps carry their zone in quarters of an hour, when the writer knew it.
fn stamp(v: u32, tenths: u8, zone: u8) -> Option<i64> {
    let (date, time) = ((v >> 16) as u16, v as u16);
    if zone & 0x80 == 0 {
        return dos_time(date, time, tenths);
    }
    let q = ((zone << 1) as i8 >> 1) as i64;
    let d = chrono::NaiveDate::from_ymd_opt(1980 + (date >> 9) as i32, (date >> 5 & 15) as u32, (date & 31) as u32)?;
    let t = d.and_hms_opt((time >> 11) as u32, (time >> 5 & 63) as u32, ((time & 31) * 2) as u32)?;
    Some(t.and_utc().timestamp_millis() + tenths as i64 * 10 - q * 15 * 60_000)
}

fn parse_dir(b: &[u8]) -> Vec<Item> {
    let e: Vec<&[u8]> = b.as_chunks::<ENTRY>().0.iter().map(|e| &e[..]).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < e.len() {
        if e[i][0] | IN_USE != 0x85 {
            i += 1;
            continue;
        }
        match parse_set(&e[i..]) {
            Some((item, n)) => {
                out.push(item);
                i += n;
            }
            None => i += 1,
        }
    }
    out
}

fn parse_set(e: &[&[u8]]) -> Option<(Item, usize)> {
    let f = e[0];
    let used = f[0] & IN_USE;
    let n = f[1] as usize + 1;
    let set = e.get(..n)?;
    if n < 3 || set[1][0] != 0x40 | used {
        return None;
    }
    let s = set[1];
    // The checksum was made while the "in use" bits were set.
    let mut sum = 0u16;
    for (k, x) in set.iter().enumerate() {
        for (j, &v) in x.iter().enumerate() {
            if k == 0 && (j == 2 || j == 3) {
                continue;
            }
            let v = if j == 0 { v | IN_USE } else { v };
            sum = sum.rotate_right(1).wrapping_add(v as u16);
        }
    }
    let intact = Some(sum) == le16(f, 2);
    let mut raw = Vec::new();
    for x in &set[2..] {
        if x[0] | IN_USE == 0xc1 {
            raw.extend_from_slice(&x[2..32]);
        }
    }
    let len = s[3] as usize * 2;
    let name = utf16le(raw.get(..len)?);
    if name.is_empty() || name.contains(['/', '\0']) {
        return None;
    }
    let t = |o: usize, tenths: u8, z: usize| stamp(le32(f, o)?, tenths, f[z]);
    let item = Item {
        name,
        deleted: used == 0,
        dir: le16(f, 4)? & 0x10 != 0,
        first: le32(s, 20)?,
        size: le64(s, 24)?,
        valid: le64(s, 8)?,
        contiguous: s[1] & 2 != 0,
        times: Times { created: t(8, f[20], 22), modified: t(12, f[21], 23), accessed: t(16, 0, 24), deleted: None },
        intact,
    };
    // A damaged set whose sizes make no sense is noise.
    (intact || item.valid <= item.size && item.size < 1 << 50).then_some((item, n))
}

struct Walker<'a, 'b> {
    ctx: &'a ScanCtx<'b>,
    fs: ExFat,
    fat: Vec<u32>,
    alloc: Option<AllocMap>,
    seen: HashSet<u32>,
    out: Vec<Entry>,
    read: RefCell<HashSet<u64>>,
    state: State,
}

impl Walker<'_, '_> {
    fn free(&self, c: u32) -> bool {
        self.alloc.as_ref().is_none_or(|a| !a.is_used(c as u64 - 2))
    }

    fn chain(&self, first: u32, max: usize) -> Vec<u32> {
        let mut v = Vec::new();
        let mut c = first;
        while self.fs.valid(c) && v.len() < max {
            v.push(c);
            c = self.fat.get(c as usize).copied().unwrap_or(0);
        }
        v
    }

    /// Clusters of an item and whether they are a guess.
    fn clusters(&self, i: &Item, deleted: bool) -> (Vec<u32>, bool) {
        let need = i.size.div_ceil(self.fs.cluster).min(self.fs.clusters as u64) as usize;
        if !self.fs.valid(i.first) || need == 0 {
            return (Vec::new(), false);
        }
        let run = |n: usize| (i.first..(i.first as u64 + n as u64).min(self.fs.clusters as u64 + 2) as u32).collect::<Vec<_>>();
        if i.contiguous || need == 1 {
            return (run(need), false);
        }
        let chain = self.chain(i.first, need);
        // The table is not cleared on deletion, so the chain often survives.
        if chain.len() == need && (!deleted || chain.iter().all(|&c| self.free(c))) {
            return (chain, false);
        }
        if !deleted {
            return (chain, true);
        }
        if !self.free(i.first) {
            return (run(need), true);
        }
        ((i.first..self.fs.clusters + 2).filter(|&c| self.free(c)).take(need).collect(), true)
    }

    fn read(&self, clusters: &[u32], size: u64) -> Vec<u8> {
        let mut buf = vec![0u8; (clusters.len() as u64 * self.fs.cluster).min(size).min(MAX_DIR) as usize];
        for (part, &c) in buf.chunks_mut(self.fs.cluster as usize).zip(clusters) {
            self.ctx.vol.read_lossy(self.fs.offset(c), part);
            self.read.borrow_mut().insert(self.ctx.vol.base + self.fs.offset(c));
        }
        buf
    }

    fn entry(&self, i: &Item, dir: Arc<str>, deleted: bool) -> Entry {
        let (clusters, guess) = self.clusters(i, deleted);
        let kind = if i.dir { Kind::Directory } else { Kind::File };
        let mut e = Entry::new(i.name.clone(), dir, kind, if deleted { self.state } else { State::Existing });
        e.times = i.times;
        e.volume = self.ctx.index;
        e.origin = format!("cluster {}", i.first);
        if !i.dir {
            e.size = i.size;
            let base = self.ctx.vol.base;
            e.layout = to_layout(&clusters, |c| base + self.fs.offset(c), self.fs.cluster, i.valid.min(i.size));
            if guess {
                e.flags |= Flags::LAYOUT_GUESSED;
            }
        }
        if i.size > 0 && clusters.is_empty() {
            e.quality = Quality::Lost;
            e.intact = 0;
            e.flags |= Flags::NO_CONTENT;
        }
        if !i.intact {
            e.quality = e.quality.min(Quality::Fair);
        }
        e
    }

    fn visit(&mut self, buf: &[u8], dir: Arc<str>, lost: bool, depth: u32) -> Result<()> {
        self.ctx.ctl.checkpoint()?;
        for i in parse_dir(buf) {
            let deleted = i.deleted || lost;
            if deleted || self.ctx.opts.existing {
                let e = self.entry(&i, dir.clone(), deleted);
                self.out.push(e);
            }
            let clusters = if i.dir { self.clusters(&i, deleted).0 } else { Vec::new() };
            if !clusters.is_empty() && depth < 128 && self.seen.insert(i.first) {
                let b = self.read(&clusters, i.size);
                self.visit(&b, join(&dir, &i.name), deleted, depth + 1)?;
            }
            if self.out.len() >= 4096 {
                (self.ctx.sink)(std::mem::take(&mut self.out));
            }
        }
        Ok(())
    }
}

pub fn scan(ctx: &ScanCtx, info: &mut FsInfo) -> Result<FsOutcome> {
    let fs = geometry(ctx.vol).ok_or_else(|| Error::corrupt("exFAT boot sector"))?;
    let n = (fs.clusters as u64 + 2) * 4;
    ctx.ctl.begin(Stage::Metadata, n);
    let mut raw = vec![0u8; n.min(fs.fat_len) as usize];
    ctx.vol.read_lossy(fs.fat, &mut raw);
    ctx.ctl.advance(n);
    let fat = raw.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
    let base = ctx.vol.base;
    let (heap, cluster, clusters, root) = (fs.heap, fs.cluster, fs.clusters, fs.root);
    let mut w = Walker { ctx, fs, fat, alloc: None, seen: HashSet::from([root]), out: Vec::new(), read: Default::default(), state: State::Deleted };
    let chain = w.chain(root, (MAX_DIR / cluster) as usize);
    let buf = w.read(&chain, u64::MAX);
    if let Some(e) = buf.as_chunks::<ENTRY>().0.iter().find(|e| e[0] == 0x81) {
        let (first, len) = (le32(e, 20).unwrap_or(0), le64(e, 24).unwrap_or(0).min(clusters as u64 / 8 + 1));
        let c = w.chain(first, len.div_ceil(cluster) as usize);
        // The bitmap is written in one piece; its chain may be left out of the table.
        let c = if c.len() as u64 * cluster < len && w.fs.valid(first) { (first..first + len.div_ceil(cluster) as u32).collect() } else { c };
        let bits = w.read(&c, len);
        if bits.len() as u64 >= clusters as u64 / 8 {
            w.alloc = Some(AllocMap::from_bitmap(base + heap, cluster, clusters as u64, &bits));
        }
    }
    info.free = w.alloc.as_ref().map(AllocMap::free_bytes);
    w.visit(&buf, "".into(), false, 0)?;
    (ctx.sink)(std::mem::take(&mut w.out));
    Ok(FsOutcome { alloc: w.alloc, folders: w.read.into_inner() })
}

/// A sector that holds the beginning of an entry set.
pub fn has_set(b: &[u8]) -> bool {
    let e = b.as_chunks::<ENTRY>().0;
    e.iter().enumerate().any(|(i, x)| {
        x[0] | IN_USE == 0x85 && (2..=18).contains(&x[1]) && x[5..8] == [0; 3] && x[25..] == [0; 7] && e.get(i + 1).is_none_or(|s| s[0] == 0x40 | x[0] & IN_USE && s[3] > 0)
    })
}

/// Folders of an earlier format of the card, by sectors that hold their
/// entries. Every set carries a checksum, so there is no guessing here.
pub fn scan_lost_sets(ctx: &ScanCtx, offsets: &[u64], read: &HashSet<u64>) -> Result<()> {
    let fs = geometry(ctx.vol).ok_or_else(|| Error::corrupt("exFAT boot sector"))?;
    let base = ctx.vol.base;
    let heap = base + fs.heap;
    let clusters: BTreeSet<u32> =
        offsets.iter().filter_map(|o| u32::try_from(o.checked_sub(heap)? / fs.cluster + 2).ok()).filter(|&c| fs.valid(c) && !read.contains(&(base + fs.offset(c)))).collect();
    let mut w = Walker { ctx, fs, fat: Vec::new(), alloc: None, seen: HashSet::new(), out: Vec::new(), read: Default::default(), state: State::Lost };

    // Every folder cluster on its own, with a look into the next one for a set
    // that crosses the border.
    let mut items: Vec<(u32, Item)> = Vec::new();
    let mut roots = HashSet::new();
    for &c in &clusters {
        ctx.ctl.checkpoint()?;
        let mut b = w.read(&[c, c + 1], u64::MAX);
        b.truncate(w.fs.cluster as usize + 18 * ENTRY);
        if matches!(b[0], 0x81..=0x83) {
            roots.insert(c);
        }
        let own = w.fs.cluster as usize / ENTRY;
        let e: Vec<&[u8]> = b.as_chunks::<ENTRY>().0.iter().map(|e| &e[..]).collect();
        let mut i = 0;
        while i < own {
            match (e[i][0] | IN_USE == 0x85).then(|| parse_set(&e[i..])).flatten().filter(|(x, _)| x.intact) {
                Some((item, n)) => {
                    items.push((c, item));
                    i += n;
                }
                None => i += 1,
            }
        }
    }

    // Which folder a cluster belongs to: folders are nearly always in one piece.
    let mut owner: HashMap<u32, usize> = HashMap::new();
    for (k, (_, i)) in items.iter().enumerate().filter(|(_, (_, i))| i.dir && w.fs.valid(i.first)) {
        let n = i.size.div_ceil(w.fs.cluster).clamp(1, 65536) as u32;
        for c in i.first..i.first.saturating_add(n) {
            // The newest folder wins when two claim a cluster.
            let newer = owner.get(&c).is_none_or(|&o| items[o].1.times.modified < i.times.modified);
            if clusters.contains(&c) && newer {
                owner.insert(c, k);
            }
        }
    }
    let path = |mut c: u32| -> (Arc<str>, bool) {
        let mut names: Vec<&str> = Vec::new();
        for _ in 0..128 {
            match owner.get(&c) {
                Some(&k) => {
                    names.push(&items[k].1.name);
                    c = items[k].0;
                }
                None => break,
            }
        }
        let known = roots.contains(&c);
        let top = if known { String::new() } else { format!("{}/folder-{c}", super::orphan_dir()) };
        names.push(&top);
        names.reverse();
        (names.join("/").trim_start_matches('/').into(), known)
    };
    let mut paths: HashMap<u32, (Arc<str>, bool)> = HashMap::new();
    for &(c, ref i) in &items {
        let (dir, known) = paths.entry(c).or_insert_with(|| path(c)).clone();
        let mut e = w.entry(i, dir, true);
        if !known {
            e.flags |= Flags::PATH_LOST;
        }
        w.out.push(e);
    }
    (ctx.sink)(std::mem::take(&mut w.out));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_zones() {
        let v = ((46u32 << 9) | (1 << 5) | 1) << 16 | (12 << 11);
        let utc = stamp(v, 0, 0x80).unwrap();
        // +03:00 is 12 quarters: the same clock reading is three hours earlier.
        assert_eq!(utc - stamp(v, 0, 0x80 | 12).unwrap(), 3 * 3_600_000);
        assert_eq!(stamp(v, 0, 0x80 | 0x7c).unwrap() - utc, 3_600_000);
    }

    #[test]
    fn short_or_broken_sets_are_skipped() {
        assert!(parse_dir(&[0x05; 31]).is_empty());
        assert!(parse_dir(&[0x85; 320]).is_empty());
        assert!(parse_dir(&[0x05; 320]).is_empty());
    }
}
