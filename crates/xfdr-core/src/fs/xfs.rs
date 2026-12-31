//! XFS, the default of RHEL and its relatives.
//!
//! Freeing an inode zeroes its mode, size and extent count but leaves the
//! extent records themselves in place. Sizes and names come from the log and
//! from freed entries in directory blocks.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{FsInfo, FsKind, FsOutcome, ScanCtx, join, orphan_dir};
use crate::alloc::AllocMap;
use crate::bytes::{be16, be32, be64, cstr, has, le16, le32, le64, slice, u8_at, uuid_be};
use crate::control::Stage;
use crate::entry::{Entry, Flags, Kind, Layout, Quality, Segment, State, Times};
use crate::error::{Error, Result};
use crate::source::Volume;

const S_IFMT: u16 = 0xf000;
const FMT_LOCAL: u8 = 1;
const FMT_EXTENTS: u8 = 2;
const FMT_BTREE: u8 = 3;

struct Xfs {
    vol: Volume,
    block: u64,
    blocks: u64,
    root: u64,
    ag_blocks: u64,
    ag_count: u32,
    sector: u64,
    inode_size: usize,
    inodes_log: u32,
    ag_log: u32,
    dir_block: usize,
    v5: bool,
    ftype: bool,
    log_start: u64,
    log_blocks: u64,
    root_ino: u64,
}

impl Xfs {
    fn parse(vol: &Volume, b: &[u8]) -> Option<Self> {
        if !has(b, 0, b"XFSB") {
            return None;
        }
        let version = be16(b, 100)? & 15;
        let x = Self {
            vol: vol.clone(),
            block: be32(b, 4)? as u64,
            blocks: be64(b, 8)?,
            root: be64(b, 56)?,
            ag_blocks: be32(b, 84)? as u64,
            ag_count: be32(b, 88)?,
            sector: be16(b, 102)? as u64,
            inode_size: be16(b, 104)? as usize,
            inodes_log: u8_at(b, 123)? as u32,
            ag_log: u8_at(b, 124)? as u32,
            dir_block: 0,
            v5: version == 5,
            ftype: version == 5 && be32(b, 216)? & 1 != 0 || version == 4 && be32(b, 200)? & 0x200 != 0,
            log_start: be64(b, 48)?,
            log_blocks: be32(b, 96)? as u64,
            root_ino: be64(b, 56)?,
        };
        let dir_log = u8_at(b, 192)? as u32;
        let ok = matches!(version, 4 | 5)
            && x.block.is_power_of_two()
            && (512..=65536).contains(&x.block)
            && x.sector.is_power_of_two()
            && (512..=32768).contains(&x.sector)
            && x.inode_size.is_power_of_two()
            && (256..=2048).contains(&x.inode_size)
            && x.inode_size as u64 <= x.block
            && x.block / x.inode_size as u64 == 1 << x.inodes_log
            && x.ag_blocks > 0
            && x.ag_log <= 32
            && x.ag_blocks <= 1 << x.ag_log
            && x.ag_count > 0
            && x.blocks > (x.ag_count as u64 - 1) * x.ag_blocks
            && x.blocks <= x.ag_count as u64 * x.ag_blocks
            && dir_log <= 7;
        ok.then(|| Self { dir_block: (x.block as usize) << dir_log, ..x })
    }

    /// Volume block of a packed (group, block) address.
    fn linear(&self, fsb: u64) -> Option<u64> {
        let (ag, b) = (fsb >> self.ag_log, fsb & ((1 << self.ag_log) - 1));
        let l = ag.checked_mul(self.ag_blocks)? + b;
        (ag < self.ag_count as u64 && b < self.ag_blocks && l < self.blocks).then_some(l)
    }

    fn block_at(&self, linear: u64) -> Option<Vec<u8>> {
        self.vol.cached(linear.checked_mul(self.block)?, self.block as usize)
    }

    fn inode_offset(&self, ino: u64) -> Option<u64> {
        let b = self.linear(ino >> self.inodes_log)?;
        Some(b * self.block + (ino & ((1 << self.inodes_log) - 1)) * self.inode_size as u64)
    }

    fn inode(&self, ino: u64) -> Option<Vec<u8>> {
        self.vol.cached(self.inode_offset(ino)?, self.inode_size).filter(|b| has(b, 0, b"IN"))
    }

    fn core(&self) -> usize {
        if self.v5 { 176 } else { 100 }
    }

    /// Walks a short-form B-tree of an allocation group down to its leaves.
    fn btree(&self, ag: u32, root: u32, key: usize, rec: usize, magics: [&[u8; 4]; 2], f: &mut dyn FnMut(&[u8])) {
        let base = ag as u64 * self.ag_blocks;
        let head = if self.v5 { 56 } else { 16 };
        let mut todo = vec![root];
        let mut seen = HashSet::new();
        while let Some(n) = todo.pop() {
            if n as u64 >= self.ag_blocks || !seen.insert(n) {
                continue;
            }
            let Some(b) = self.block_at(base + n as u64) else { continue };
            if !magics.iter().any(|m| has(&b, 0, *m)) {
                continue;
            }
            let (level, count) = (be16(&b, 4).unwrap_or(0), be16(&b, 6).unwrap_or(0) as usize);
            if level == 0 {
                b[head..].chunks_exact(rec).take(count).for_each(&mut *f);
            } else {
                let max = (b.len() - head) / (key + 4);
                todo.extend((0..count.min(max)).filter_map(|i| be32(&b, head + max * key + i * 4)));
            }
        }
    }

    fn alloc_map(&self) -> AllocMap {
        let mut free = Vec::new();
        for ag in 0..self.ag_count {
            let at = ag as u64 * self.ag_blocks;
            let agf = self.vol.cached(at * self.block + self.sector, 512).filter(|b| has(b, 0, b"XAGF"));
            if let Some(root) = agf.and_then(|b| be32(&b, 16)) {
                self.btree(ag, root, 8, 8, [b"AB3B", b"ABTB"], &mut |r| {
                    if let (Some(s), Some(n)) = (be32(r, 0), be32(r, 4)) {
                        free.push((at + s as u64, n as u64));
                    }
                });
            }
        }
        free.sort_unstable();
        let mut m = AllocMap::new(self.vol.base, self.block, self.blocks);
        let mut at = 0;
        for (s, n) in free {
            m.set_used(at, s.saturating_sub(at));
            at = at.max(s + n);
        }
        m.set_used(at, self.blocks.saturating_sub(at));
        m
    }

    /// First inode number of every allocated chunk of 64.
    fn chunks(&self) -> Vec<u64> {
        let mut out = Vec::new();
        for ag in 0..self.ag_count {
            let at = ag as u64 * self.ag_blocks * self.block;
            let agi = self.vol.cached(at + 2 * self.sector, 512).filter(|b| has(b, 0, b"XAGI"));
            if let Some(root) = agi.and_then(|b| be32(&b, 20)) {
                self.btree(ag, root, 4, 16, [b"IAB3", b"IABT"], &mut |r| {
                    if let Some(s) = be32(r, 0) {
                        out.push((ag as u64) << (self.ag_log + self.inodes_log) | s as u64);
                    }
                });
            }
        }
        out
    }

    fn extent(&self, r: &[u8]) -> Option<(u64, u64, u64, bool)> {
        let (a, b) = (be64(r, 0)?, be64(r, 8)?);
        let (off, start, n) = (a >> 9 & ((1 << 54) - 1), (a & 0x1ff) << 43 | b >> 21, b & 0x1f_ffff);
        let first = self.linear(start)?;
        // An extent never leaves its allocation group.
        (n > 0 && first % self.ag_blocks + n <= self.ag_blocks && off < 1 << 52).then_some((off, first, n, a >> 63 != 0))
    }

    /// Extents of a live inode.
    fn extents(&self, n: &Inode) -> Vec<(u64, u64, u64, bool)> {
        let fork = n.fork(self.core());
        match n.format() {
            FMT_EXTENTS => fork.as_chunks::<16>().0.iter().take(n.extents() as usize).map_while(|r| self.extent(r)).collect(),
            FMT_BTREE => {
                let (Some(level), Some(count)) = (be16(fork, 0), be16(fork, 2)) else { return Vec::new() };
                let max = (fork.len() - 4) / 16;
                let mut todo: Vec<(u64, u16)> = (0..(count as usize).min(max)).filter_map(|i| Some((be64(fork, 4 + max * 8 + i * 8)?, level.checked_sub(1)?))).collect();
                let mut out = Vec::new();
                let head = if self.v5 { 72 } else { 24 };
                let mut left = 1_000_000;
                while let Some((p, level)) = todo.pop() {
                    left -= 1;
                    let Some(b) = self.linear(p).and_then(|l| self.block_at(l)) else { continue };
                    if left == 0 || !(has(&b, 0, b"BMA3") || has(&b, 0, b"BMAP")) || be16(&b, 4) != Some(level) {
                        continue;
                    }
                    let count = be16(&b, 6).unwrap_or(0) as usize;
                    if level == 0 {
                        out.extend(b[head..].as_chunks::<16>().0.iter().take(count).map_while(|r| self.extent(r)));
                    } else {
                        let max = (b.len() - head) / 16;
                        todo.extend((0..count.min(max)).filter_map(|i| Some((be64(&b, head + max * 8 + i * 8)?, level - 1))));
                    }
                }
                out.sort_unstable();
                out
            }
            _ => Vec::new(),
        }
    }

    /// Extent records left behind in a freed inode.
    fn leftover(&self, fork: &[u8]) -> Vec<(u64, u64, u64, bool)> {
        let mut out: Vec<(u64, u64, u64, bool)> = Vec::new();
        for r in fork.as_chunks::<16>().0 {
            let next = out.last().map_or(0, |e| e.0 + e.2);
            match self.extent(r) {
                // The first record must describe the beginning of the file,
                // otherwise these bytes are something else.
                Some(e) if e.0 >= next && (!out.is_empty() || e.0 == 0) && e.0 - next < 1 << 32 => out.push(e),
                _ => break,
            }
        }
        out
    }

    fn layout(&self, ext: &[(u64, u64, u64, bool)]) -> Layout {
        let mut l = Layout::default();
        let mut at = 0;
        for &(off, first, n, unwritten) in ext {
            l.push(Segment::Zero { len: off.saturating_sub(at) * self.block });
            l.push(if unwritten { Segment::Zero { len: n * self.block } } else { Segment::Raw { off: self.vol.base + first * self.block, len: n * self.block } });
            at = off + n;
        }
        l
    }
}

struct Inode<'a>(&'a [u8]);

impl<'a> Inode<'a> {
    fn mode(&self) -> u16 {
        be16(self.0, 2).unwrap_or(0)
    }
    fn format(&self) -> u8 {
        self.0[5]
    }
    fn size(&self) -> u64 {
        be64(self.0, 56).unwrap_or(0)
    }
    fn flags2(&self) -> u64 {
        if self.0[4] >= 3 { be64(self.0, 120).unwrap_or(0) } else { 0 }
    }
    fn extents(&self) -> u64 {
        if self.flags2() & 16 != 0 { be64(self.0, 24).unwrap_or(0) } else { be32(self.0, 76).unwrap_or(0) as u64 }
    }
    fn fork(&self, core: usize) -> &'a [u8] {
        let end = match self.0[82] as usize * 8 {
            0 => self.0.len(),
            n => (core + n).min(self.0.len()),
        };
        &self.0[core..end]
    }
    fn times(&self, deleted: bool) -> Times {
        let big = self.flags2() & 8 != 0;
        let t = |o: usize| {
            let v = be64(self.0, o)?;
            if v == 0 {
                return None;
            }
            crate::entry::plausible(if big { (v / 1_000_000) as i64 - (1i64 << 31) * 1000 } else { (v >> 32) as i32 as i64 * 1000 + (v as u32 / 1_000_000) as i64 })
        };
        Times {
            created: if self.0[4] >= 3 { t(144) } else { None },
            modified: t(40),
            accessed: t(32),
            // Freeing the inode is the last change it saw.
            deleted: if deleted { t(48) } else { None },
        }
    }
}

fn kind_of(mode: u16) -> Option<Kind> {
    match mode & S_IFMT {
        0x8000 => Some(Kind::File),
        0x4000 => Some(Kind::Directory),
        0xa000 => Some(Kind::Symlink),
        _ => None,
    }
}

pub fn detect(vol: &Volume) -> Option<FsInfo> {
    let b = vol.cached(0, 512)?;
    let x = Xfs::parse(vol, &b)?;
    let mut i = FsInfo::new(FsKind::Xfs, x.block, x.blocks * x.block);
    i.label = Some(cstr(&b[108..120])).filter(|s| !s.is_empty());
    i.id = uuid_be(&b[32..48]);
    i.version = Some(if x.v5 { "5" } else { "4" }.into());
    i.free = be64(&b, 144).map(|f| f.saturating_mul(x.block));
    i.detail("inodes", be64(&b, 128)?);
    i.detail("inodesFree", be64(&b, 136)?);
    i.detail("inodeSize", x.inode_size);
    i.detail("allocationGroups", x.ag_count);
    Some(i)
}

/// What the log remembers of an inode.
#[derive(Clone, Default)]
struct Logged {
    size: u64,
    mode: u16,
    times: Times,
    extents: Vec<(u64, u64, u64, bool)>,
}

#[derive(Default)]
struct Names {
    live: HashMap<u64, (u64, String)>,
    /// Lower half of the inode number → possible names; freeing an entry
    /// overwrites the upper half.
    old: HashMap<u32, Vec<(u64, String, u8)>>,
    memo: HashMap<u64, (Arc<str>, bool)>,
}

impl Names {
    fn add(&mut self, parent: u64, ino: u32, name: String, ftype: u8) {
        let v = self.old.entry(ino).or_default();
        if v.len() < 32 && !v.iter().any(|x| x.0 == parent && x.1 == name) {
            v.push((parent, name, ftype));
        }
    }

    fn find(&self, ino: u64, dir: Option<bool>) -> Option<&(u64, String, u8)> {
        let fits = |t: u8| t == 0 || dir.is_none_or(|d| (t == 2) == d);
        self.old.get(&(ino as u32))?.iter().rev().find(|x| fits(x.2))
    }

    fn path(&mut self, fs: &Xfs, ino: u64, depth: u32) -> (Arc<str>, bool) {
        if ino == fs.root {
            return ("".into(), false);
        }
        if let Some(p) = self.memo.get(&ino) {
            return p.clone();
        }
        let link = self.live.get(&ino).cloned().or_else(|| self.find(ino, Some(true)).map(|l| (l.0, l.1.clone())));
        let p = match link {
            Some((parent, name)) if depth < 255 && parent != ino => {
                let (up, lost) = self.path(fs, parent, depth + 1);
                (join(&up, &name), lost)
            }
            _ => (join(&orphan_dir(), &format!("folder-{ino}")), true),
        };
        self.memo.insert(ino, p.clone());
        p
    }
}

fn valid_name(b: &[u8]) -> Option<String> {
    (!b.is_empty() && !b.contains(&0) && !b.contains(&b'/') && b != b"." && b != b"..").then(|| String::from_utf8_lossy(b).into_owned())
}

/// A directory small enough to live in its inode: `(inode, name, type)`.
fn short_form(d: &[u8], ftype: bool) -> Option<Vec<(u64, String, u8)>> {
    let wide = u8_at(d, 1)? > 0;
    let ilen = if wide { 8 } else { 4 };
    let mut at = 2 + ilen;
    let mut out = Vec::new();
    for _ in 0..u8_at(d, 0)? {
        let n = u8_at(d, at)? as usize;
        let name = slice(d, at + 3, n)?;
        at += 3 + n;
        let t = if ftype { u8_at(d, at)? } else { 0 };
        at += ftype as usize;
        let ino = if wide { be64(d, at)? } else { be32(d, at)? as u64 };
        at += ilen;
        out.push((ino, valid_name(name)?, t));
    }
    Some(out)
}

/// Entries of a directory data block: `(inode, name, type, freed)`.
fn data_block(b: &[u8], ftype: bool) -> Vec<(u64, String, u8, bool)> {
    let head = match b.get(..4) {
        Some(b"XDB3" | b"XDD3") => 64,
        Some(b"XD2B" | b"XD2D") => 16,
        _ => return Vec::new(),
    };
    // A single-block directory ends with its own lookup table.
    let end = if matches!(&b[..4], b"XDB3" | b"XD2B") {
        let count = be32(b, b.len() - 8).unwrap_or(0) as usize;
        b.len().saturating_sub(8 + count.saturating_mul(8)).max(head)
    } else {
        b.len()
    };
    let entry = |o: usize| -> Option<(u64, String, u8, usize)> {
        let n = u8_at(b, o + 8)? as usize;
        let len = (9 + n + ftype as usize + 2).next_multiple_of(8);
        let name = valid_name(slice(b, o + 9, n)?)?;
        // The last two bytes of an entry repeat its own position.
        (o + len <= end && be16(b, o + len - 2)? as usize == o).then_some(())?;
        Some((be64(b, o)?, name, if ftype { u8_at(b, o + 9 + n)? } else { 0 }, len))
    };
    let mut out = Vec::new();
    let mut o = head;
    while o + 16 <= end {
        if be16(b, o) == Some(0xffff) {
            let len = be16(b, o + 2).unwrap_or(0) as usize;
            if len < 16 || !len.is_multiple_of(8) || o + len > end {
                break;
            }
            let mut p = o;
            while p + 16 <= o + len {
                match entry(p) {
                    Some((ino, name, t, n)) => {
                        out.push((ino & 0xffff_ffff, name, t, true));
                        p += n;
                    }
                    None => p += 8,
                }
            }
            o += len;
        } else if let Some((ino, name, t, n)) = entry(o) {
            out.push((ino, name, t, false));
            o += n;
        } else {
            // "." and ".." are entries too; step over them by length.
            let n = u8_at(b, o + 8).unwrap_or(0) as usize;
            o += (9 + n + ftype as usize + 2).next_multiple_of(8);
        }
    }
    out
}

/// Reads the internal log for older versions of inodes and small directories.
fn read_log(fs: &Xfs, names: &mut Names) -> HashMap<u64, Logged> {
    let mut found = HashMap::new();
    let Some(start) = fs.linear(fs.log_start).filter(|_| fs.log_start != 0) else { return found };
    let len = (fs.log_blocks * fs.block).min(2 << 30);
    let mut log = vec![0u8; len as usize];
    fs.vol.read_lossy(start * fs.block, &mut log);
    let mut records = Vec::new();
    for at in (0..log.len()).step_by(512) {
        if be32(&log, at) == Some(0xFEED_BABE)
            && let (Some(cycle), Some(n)) = (be32(&log, at + 4), be32(&log, at + 12))
            && (12..=1 << 20).contains(&n)
        {
            records.push((cycle, at, n as usize));
        }
    }
    records.sort_unstable();
    for (_, at, n) in records {
        let _ = parse_log_record(fs, &log, at, n, names, &mut found);
    }
    found
}

fn parse_log_record(fs: &Xfs, log: &[u8], at: usize, n: usize, names: &mut Names, found: &mut HashMap<u64, Logged>) -> Option<()> {
    // Big records have more header sectors, one per 32 KiB of data.
    let heads = if be32(log, at + 8)? & 2 != 0 { (be32(log, at + 320)? as usize).div_ceil(32768).clamp(1, 8) } else { 1 };
    let mut data = Vec::with_capacity(n);
    for i in 0..n.div_ceil(512) {
        let mut s = slice(log, (at + (heads + i) * 512) % log.len(), 512)?.to_vec();
        // The first word of every sector is swapped out for a cycle number.
        let word = if i < 64 { at + 44 + i * 4 } else { at + i / 64 * 512 + 4 + i % 64 * 4 };
        s[..4].copy_from_slice(slice(log, word, 4)?);
        data.extend(s);
    }
    data.truncate(n);
    let mut o = 0;
    let mut regions = Vec::new();
    while let Some(len) = be32(&data, o + 4) {
        let Some(r) = slice(&data, o + 12, len as usize) else { break };
        regions.push(r);
        o += 12 + (len as usize).next_multiple_of(4);
    }
    for (i, r) in regions.iter().enumerate() {
        // An inode item: its header, the core in CPU byte order, then the fork.
        if le16(r, 0) != Some(0x123b) || r.len() < 24 {
            continue;
        }
        let (fields, ino) = (le32(r, 4)?, le64(r, 16)?);
        let Some(c) = regions.get(i + 1).filter(|c| c.len() >= 96 && has(c, 0, b"NI")) else { continue };
        let (mode, size) = (le16(c, 2)?, le64(c, 56)?);
        let Some(kind) = kind_of(mode) else { continue };
        let fork = regions.get(i + 2).copied().unwrap_or(&[]);
        let e: &mut Logged = found.entry(ino).or_default();
        // Records come in time order; deletion ends with an empty inode, which must not win.
        if size > 0 || e.mode == 0 {
            let old = std::mem::take(&mut e.extents);
            let sec = |o: usize| le32(c, o).map(|s| s as i32 as i64 * 1000).filter(|&s| s != 0);
            let big = c.len() >= 128 && le64(c, 120)? & 8 != 0;
            *e = Logged { size, mode, times: Times { modified: if big { None } else { sec(40) }, ..Default::default() }, extents: old };
        }
        if fields & 4 != 0 {
            let x = fs.leftover(fork);
            if x.iter().map(|e| e.2).sum::<u64>() >= e.extents.iter().map(|e| e.2).sum() {
                e.extents = x;
            }
        }
        if fields & 2 != 0 && kind == Kind::Directory {
            for (child, name, t) in short_form(fork, fs.ftype).unwrap_or_default() {
                names.add(ino, child as u32, name, t);
            }
        }
    }
    Some(())
}

pub fn scan(ctx: &ScanCtx, info: &mut FsInfo) -> Result<FsOutcome> {
    let sb = ctx.vol.cached(0, 512).ok_or_else(|| Error::corrupt("XFS superblock"))?;
    let fs = Xfs::parse(ctx.vol, &sb).ok_or_else(|| Error::corrupt("XFS superblock"))?;
    let alloc = fs.alloc_map();
    info.free = Some(alloc.free_bytes());
    let chunks = fs.chunks();
    ctx.ctl.begin(Stage::Metadata, chunks.len() as u64);

    let mut names = Names::default();
    let logged = read_log(&fs, &mut names);
    let mut inos: Vec<u64> = chunks.iter().flat_map(|&c| c..c + 64).collect();
    let known: HashSet<u64> = inos.iter().copied().collect();
    // A chunk whose last file is gone is given back to free space without
    // touching the inodes in it. The log still knows some of their numbers.
    let extra: std::collections::BTreeSet<u64> = logged.keys().map(|i| i & !63).filter(|i| !known.contains(i)).collect();
    inos.extend(extra.into_iter().flat_map(|c| c..c + 64));

    process(ctx, &fs, info, &inos, &known, names, logged)?;
    Ok(FsOutcome { alloc: Some(alloc), ..Default::default() })
}

/// Inodes found by the sweep in chunks that were given back to free space.
pub fn scan_lost_inodes(ctx: &ScanCtx, offsets: &[u64]) -> Result<()> {
    let sb = ctx.vol.cached(0, 512).ok_or_else(|| Error::corrupt("XFS superblock"))?;
    let fs = Xfs::parse(ctx.vol, &sb).ok_or_else(|| Error::corrupt("XFS superblock"))?;
    let mut names = Names::default();
    let logged = read_log(&fs, &mut names);
    let live: HashSet<u64> = fs.chunks().iter().flat_map(|&c| c..c + 64).collect();
    // The first pass has already been through these.
    let done: HashSet<u64> = logged.keys().flat_map(|i| (i & !63)..(i & !63) + 64).chain(live.iter().copied()).collect();
    let mut inos = Vec::new();
    for &o in offsets {
        let Some(rel) = o.checked_sub(ctx.vol.base) else { continue };
        let b = rel / fs.block;
        let first = (((b / fs.ag_blocks) << fs.ag_log) | (b % fs.ag_blocks)) << fs.inodes_log;
        inos.extend((first..first + (1 << fs.inodes_log)).filter(|i| !done.contains(i)));
    }
    let mut info = FsInfo::new(FsKind::Xfs, fs.block, 0);
    process(ctx, &fs, &mut info, &inos, &live, names, logged)
}

fn process(ctx: &ScanCtx, fs: &Xfs, info: &mut FsInfo, inos: &[u64], known: &HashSet<u64>, mut names: Names, logged: HashMap<u64, Logged>) -> Result<()> {
    let core = fs.core();
    let read_dir = |names: &mut Names, dir: u64, ext: &[(u64, u64, u64, bool)], live: bool, files: &mut HashMap<u64, (u64, String)>| {
        let per = fs.dir_block as u64 / fs.block;
        for &(off, first, n, _) in ext {
            // Lookup tables start at 32 GiB of the directory's address space.
            if off >= (32u64 << 30) / fs.block {
                break;
            }
            for i in (0..n.min(1 << 16)).step_by(per as usize) {
                let Some(b) = fs.vol.cached((first + i) * fs.block, fs.dir_block) else { continue };
                for (ino, name, t, freed) in data_block(&b, fs.ftype) {
                    if live && !freed {
                        files.insert(ino, (dir, name.clone()));
                        names.live.insert(ino, (dir, name));
                    } else {
                        names.add(dir, ino as u32, name, t);
                    }
                }
            }
        }
    };

    let mut dead = Vec::new();
    let mut live = Vec::new();
    let mut files = HashMap::new();
    for (i, &ino) in inos.iter().enumerate() {
        if i % 64 == 0 {
            ctx.ctl.checkpoint()?;
            ctx.ctl.advance(1);
        }
        let Some(raw) = fs.inode(ino) else { continue };
        let n = Inode(&raw);
        if n.mode() == 0 || !known.contains(&ino) {
            // Never used inodes have no change time.
            if be64(&raw, 48) != Some(0) || logged.contains_key(&ino) {
                dead.push((ino, raw));
            }
            continue;
        }
        if kind_of(n.mode()) == Some(Kind::Directory) {
            if n.format() == FMT_LOCAL {
                for (child, name, _) in short_form(n.fork(core), fs.ftype).unwrap_or_default() {
                    files.insert(child, (ino, name.clone()));
                    names.live.insert(child, (ino, name));
                }
            } else {
                read_dir(&mut names, ino, &fs.extents(&n), true, &mut files);
            }
        }
        if ctx.opts.existing {
            live.push((ino, raw));
        }
    }
    for (ino, raw) in &dead {
        let n = Inode(raw);
        if kind_of(n.mode()) == Some(Kind::Directory) && n.format() == FMT_LOCAL {
            for (child, name, t) in short_form(n.fork(core), fs.ftype).unwrap_or_default() {
                names.add(*ino, child as u32, name, t);
            }
        }
        let ext = if n.mode() != 0 { fs.extents(&n) } else { fs.leftover(&raw[core..]) };
        read_dir(&mut names, *ino, &ext, false, &mut files);
    }
    info.detail("inodesDeleted", dead.len());

    let mut out = Vec::new();
    for (ino, raw) in &dead {
        let n = Inode(raw);
        let log = logged.get(ino);
        // Inodes of a freed chunk are left as they were, mode and size included.
        let whole = n.mode() != 0;
        let left = if whole { fs.extents(&n) } else { fs.leftover(&raw[core..]) };
        let blocks = |e: &[(u64, u64, u64, bool)]| e.iter().map(|e| e.2).sum::<u64>();
        let ext = match log {
            Some(l) if blocks(&l.extents) > blocks(&left) => &l.extents,
            _ => &left,
        };
        let mode = if whole { n.mode() } else { log.map_or(0, |l| l.mode) };
        let inline = if whole && n.format() == FMT_LOCAL { Some(n.fork(core)) } else { None };
        let is_dir = (mode != 0).then_some(mode & S_IFMT == 0x4000);
        let first_block = ext.first().and_then(|e| fs.block_at(e.1));
        let is_dir = is_dir.or_else(|| first_block.as_ref().map(|b| b.starts_with(b"XDB3") || b.starts_with(b"XDD3") || b.starts_with(b"XD2")));
        let link = names.find(*ino, is_dir).cloned();
        let is_dir = is_dir.unwrap_or_else(|| link.as_ref().is_some_and(|l| l.2 == 2));
        if link.is_none() && ext.is_empty() && inline.is_none() {
            continue;
        }
        let mut flags = if log.is_some() { Flags::FROM_JOURNAL } else { Flags::default() };
        let (dir, name) = match &link {
            Some(l) => {
                let (p, lost) = names.path(fs, l.0, 0);
                if lost {
                    flags |= Flags::PATH_LOST;
                }
                (p, l.1.clone())
            }
            None => {
                flags |= Flags::NAME_LOST | Flags::PATH_LOST;
                (orphan_dir(), format!("{}-{ino}", if is_dir { "folder" } else { "inode" }))
            }
        };
        let kind = if is_dir { Kind::Directory } else { kind_of(mode).unwrap_or(Kind::File) };
        let mut e = Entry::new(name, dir, kind, State::Deleted);
        e.volume = ctx.index;
        e.origin = format!("inode {ino}");
        e.times = n.times(!whole);
        if let Some(m) = log.and_then(|l| l.times.modified) {
            e.times.modified = Some(m);
        }
        e.flags = flags;
        if kind != Kind::Directory {
            e.layout = match inline {
                Some(d) => Layout::inline(&d[..(n.size() as usize).min(d.len())]),
                None => fs.layout(ext),
            };
            let size = log.map_or(0, |l| l.size).max(if whole { n.size() } else { 0 });
            match Some(size).filter(|&s| s > 0 || whole) {
                Some(s) => {
                    e.size = s;
                    e.layout.truncate(s);
                }
                None => {
                    // Only whole blocks are known; the end is found later.
                    e.size = e.layout.len();
                    e.flags |= Flags::SIZE_GUESSED;
                }
            }
            if e.layout.is_empty() {
                if e.size > 0 || log.is_none() && !whole {
                    e.quality = Quality::Lost;
                    e.intact = 0;
                    e.flags |= Flags::NO_CONTENT;
                } else {
                    e.flags = Flags(e.flags.0 & !Flags::SIZE_GUESSED.0);
                }
            }
        }
        out.push(e);
    }
    for (ino, raw) in &live {
        let n = Inode(raw);
        let (Some(kind), Some((parent, name))) = (kind_of(n.mode()), files.get(ino).cloned()) else { continue };
        if *ino == fs.root_ino {
            continue;
        }
        let mut e = Entry::new(name, names.path(fs, parent, 0).0, kind, State::Existing);
        e.volume = ctx.index;
        e.origin = format!("inode {ino}");
        e.times = n.times(false);
        if kind != Kind::Directory {
            e.size = n.size();
            e.layout = if n.format() == FMT_LOCAL { Layout::inline(&n.fork(core)[..(n.size() as usize).min(n.fork(core).len())]) } else { fs.layout(&fs.extents(&n)) };
            e.layout.truncate(e.size);
        }
        out.push(e);
    }
    (ctx.sink)(out);
    Ok(())
}
