//! ext2, ext3 and ext4: deleted files through the inode tables and the journal.

mod journal;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{FsInfo, FsKind, FsOutcome, ScanCtx, join, orphan_dir};
use crate::alloc::AllocMap;
use crate::bytes::{cstr, is_text, le16, le32, slice, u8_at, uuid_be};
use crate::carve::{self, Fit};
use crate::category::{self, Category};
use crate::content::ContentReader;
use crate::control::{Level, Stage};
use crate::entry::{Entry, Flags, Kind, Layout, Quality, Segment, State, Times};
use crate::error::{Error, Result};
use crate::source::Volume;
use crate::text;
use journal::Journal;

const ROOT: u32 = 2;
const JOURNAL_INODE: u32 = 8;

const COMPAT_JOURNAL: u32 = 0x4;
const INCOMPAT_META_BG: u32 = 0x10;
const INCOMPAT_64BIT: u32 = 0x80;
const RO_SPARSE_SUPER: u32 = 0x1;
const RO_BIGALLOC: u32 = 0x200;
/// Either kind of group checksum; without them "unused" fields mean nothing.
const RO_CHECKSUMS: u32 = 0x410;

const FL_EXTENTS: u32 = 0x8_0000;
const FL_INLINE: u32 = 0x1000_0000;
const FL_ENCRYPT: u32 = 0x800;

const S_IFMT: u16 = 0xf000;
const S_IFREG: u16 = 0x8000;
const S_IFDIR: u16 = 0x4000;
const S_IFLNK: u16 = 0xa000;

struct Group {
    bitmap: u64,
    inodes: u64,
    itable: u64,
    flags: u16,
    /// Inodes at the end of the table that were never used.
    unused: u32,
}

pub struct Ext {
    vol: Volume,
    block: u64,
    blocks: u64,
    first_block: u64,
    per_group: u64,
    inodes: u32,
    inodes_per_group: u32,
    inode_size: usize,
    ro_compat: u32,
    cluster_blocks: u64,
    groups: Vec<Group>,
    sb: Vec<u8>,
}

fn check_super(b: &[u8]) -> Option<()> {
    let log = le32(b, 24)?;
    let ok = le16(b, 56)? == 0xef53
        && log <= 6
        && le32(b, 0)? > 0
        && le32(b, 4)? > 0
        && (1..=65536).contains(&le32(b, 40)?)
        && (256..=65536 * 8).contains(&le32(b, 32)?)
        && le32(b, 20)? == (log == 0) as u32
        && (le32(b, 76)? == 0 || matches!(le16(b, 88)?, 128 | 256 | 512 | 1024 | 2048 | 4096));
    ok.then_some(())
}

fn superblock(vol: &Volume) -> Option<Vec<u8>> {
    let b = vol.cached(1024, 1024)?;
    check_super(&b)?;
    Some(b)
}

/// Copies at the start of block group 1, for the usual block sizes.
fn backup_superblock(vol: &Volume) -> Option<Vec<u8>> {
    [32768 * 4096u64, 8193 * 1024, 16384 * 2048].into_iter().find_map(|o| {
        let b = vol.cached(o, 1024)?;
        check_super(&b)?;
        let start = (le32(&b, 32)? as u64 + le32(&b, 20)? as u64) * (1024u64 << le32(&b, 24)?);
        (le16(&b, 90)? == 1 && start == o).then_some(b)
    })
}

fn info_of(b: &[u8]) -> Option<FsInfo> {
    let (compat, incompat, ro) = (le32(b, 92)?, le32(b, 96)?, le32(b, 100)?);
    let kind = if incompat & 0x3c0 != 0 || ro & 0x478 != 0 {
        FsKind::Ext4
    } else if compat & COMPAT_JOURNAL != 0 {
        FsKind::Ext3
    } else {
        FsKind::Ext2
    };
    let bs = 1024u64 << le32(b, 24)?;
    let wide = incompat & INCOMPAT_64BIT != 0;
    let hi = |o| if wide { (le32(b, o).unwrap_or(0) as u64) << 32 } else { 0 };
    let mut i = FsInfo::new(kind, bs, (le32(b, 4)? as u64 | hi(336)).saturating_mul(bs));
    i.free = Some((le32(b, 12)? as u64 | hi(344)).saturating_mul(bs));
    i.label = Some(cstr(&b[120..136])).filter(|s| !s.is_empty());
    i.id = uuid_be(&b[104..120]);
    i.detail("inodes", le32(b, 0)?);
    i.detail("inodesFree", le32(b, 16)?);
    i.detail("inodeSize", if le32(b, 76)? == 0 { 128 } else { le16(b, 88)? });
    i.detail("mounts", le16(b, 52)?);
    i.detail("dirty", le16(b, 58)? & 1 == 0 || incompat & 4 != 0);
    for (k, o) in [("createdAt", 264), ("lastMount", 44), ("lastWrite", 48)] {
        if let Some(t) = le32(b, o).filter(|&t| t > 0) {
            i.detail(k, t as i64 * 1000);
        }
    }
    let m = cstr(&b[136..200]);
    if !m.is_empty() {
        i.detail("lastMountPoint", m);
    }
    Some(i)
}

pub fn detect(vol: &Volume) -> Option<FsInfo> {
    info_of(&superblock(vol)?)
}

/// By a backup superblock, when nothing else is recognized on the volume.
pub fn detect_backup(vol: &Volume) -> Option<FsInfo> {
    let mut i = info_of(&backup_superblock(vol)?)?;
    i.detail("fromBackup", true);
    Some(i)
}

impl Ext {
    fn open(vol: &Volume) -> Option<Self> {
        let b = superblock(vol).or_else(|| backup_superblock(vol))?;
        let (incompat, ro_compat) = (le32(&b, 96)?, le32(&b, 100)?);
        let wide = incompat & INCOMPAT_64BIT != 0;
        let block = 1024u64 << le32(&b, 24)?;
        let blocks = le32(&b, 4)? as u64 | if wide { (le32(&b, 336)? as u64) << 32 } else { 0 };
        let first_block = le32(&b, 20)? as u64;
        let per_group = le32(&b, 32)? as u64;
        let desc = if wide { (le16(&b, 254)? as usize).clamp(32, 1024) } else { 32 };
        let count = blocks.checked_sub(first_block)?.div_ceil(per_group);
        // Not more groups than the volume can hold.
        if count == 0 || count > vol.len / (per_group * block) + 2 || !desc.is_power_of_two() {
            return None;
        }
        let mut fs = Self {
            vol: vol.clone(),
            block,
            blocks,
            first_block,
            per_group,
            inodes: le32(&b, 0)?,
            inodes_per_group: le32(&b, 40)?,
            inode_size: if le32(&b, 76)? == 0 { 128 } else { le16(&b, 88)? as usize },
            ro_compat,
            cluster_blocks: if ro_compat & RO_BIGALLOC != 0 { 1 << le32(&b, 28)?.checked_sub(le32(&b, 24)?)?.min(20) } else { 1 },
            groups: Vec::new(),
            sb: b,
        };
        if fs.inode_size as u64 > block {
            return None;
        }
        let per_block = block as usize / desc;
        let meta_bg = if incompat & INCOMPAT_META_BG != 0 { le32(&fs.sb, 260)? as usize } else { usize::MAX };
        for i in 0..count.div_ceil(per_block as u64) as usize {
            let at = if i < meta_bg {
                first_block + 1 + i as u64
            } else {
                let g = (i * per_block) as u64;
                first_block + g * per_group + fs.has_super(g) as u64
            };
            let d = fs.block_at(at).unwrap_or_else(|| vec![0; block as usize]);
            for g in d.chunks_exact(desc) {
                if fs.groups.len() as u64 == count {
                    break;
                }
                let hi = |o| if desc >= 64 { (le32(g, o).unwrap_or(0) as u64) << 32 } else { 0 };
                fs.groups.push(Group {
                    bitmap: le32(g, 0)? as u64 | hi(32),
                    inodes: le32(g, 4)? as u64 | hi(36),
                    itable: le32(g, 8)? as u64 | hi(40),
                    flags: if ro_compat & RO_CHECKSUMS != 0 { le16(g, 18)? } else { 0 },
                    unused: if ro_compat & RO_CHECKSUMS != 0 { le16(g, 28)? as u32 | if desc >= 64 { (le16(g, 50)? as u32) << 16 } else { 0 } } else { 0 },
                });
            }
        }
        Some(fs)
    }

    fn has_super(&self, g: u64) -> bool {
        let power = |mut n: u64, p: u64| {
            while n.is_multiple_of(p) {
                n /= p;
            }
            n == 1
        };
        g <= 1 || self.ro_compat & RO_SPARSE_SUPER == 0 || power(g, 3) || power(g, 5) || power(g, 7)
    }

    fn block_at(&self, b: u64) -> Option<Vec<u8>> {
        self.vol.cached(b.checked_mul(self.block)?, self.block as usize)
    }

    fn itable_blocks(&self) -> u64 {
        (self.inodes_per_group as u64 * self.inode_size as u64).div_ceil(self.block)
    }

    fn inode(&self, ino: u32) -> Option<Vec<u8>> {
        let i = ino.checked_sub(1)?;
        let g = self.groups.get((i / self.inodes_per_group) as usize)?;
        let at = g.itable.checked_mul(self.block)? + (i % self.inodes_per_group) as u64 * self.inode_size as u64;
        self.vol.cached(at, self.inode_size)
    }

    fn alloc_map(&self) -> AllocMap {
        let unit = self.block * self.cluster_blocks;
        let base = self.vol.base + self.first_block * self.block;
        let mut m = AllocMap::new(base, unit, (self.blocks - self.first_block).div_ceil(self.cluster_blocks));
        let per = self.per_group / self.cluster_blocks;
        for (i, g) in self.groups.iter().enumerate() {
            let start = i as u64 * per;
            // Flag 2: the bitmap was never written and the group is empty.
            if g.flags & 2 == 0
                && let Some(b) = self.block_at(g.bitmap)
            {
                for bit in 0..per.min(b.len() as u64 * 8) {
                    if b[(bit / 8) as usize] >> (bit % 8) & 1 != 0 {
                        m.set_used(start + bit, 1);
                    }
                }
            }
            for (at, n) in [(g.bitmap, 1), (g.inodes, 1), (g.itable, self.itable_blocks())] {
                if let Some(rel) = at.checked_sub(self.first_block) {
                    m.set_used(rel / self.cluster_blocks, n.div_ceil(self.cluster_blocks));
                }
            }
        }
        m
    }
}

struct Inode<'a>(&'a [u8]);

impl Inode<'_> {
    fn mode(&self) -> u16 {
        le16(self.0, 0).unwrap_or(0)
    }
    fn links(&self) -> u16 {
        le16(self.0, 26).unwrap_or(0)
    }
    fn flags(&self) -> u32 {
        le32(self.0, 32).unwrap_or(0)
    }
    fn generation(&self) -> u32 {
        le32(self.0, 100).unwrap_or(0)
    }
    fn dtime(&self) -> u32 {
        le32(self.0, 20).unwrap_or(0)
    }
    fn size(&self) -> u64 {
        let hi = if self.mode() & S_IFMT == S_IFDIR { 0 } else { le32(self.0, 108).unwrap_or(0) as u64 };
        hi << 32 | le32(self.0, 4).unwrap_or(0) as u64
    }
    fn is_dir(&self) -> bool {
        self.mode() & S_IFMT == S_IFDIR
    }
    fn kind(&self) -> Option<Kind> {
        match self.mode() & S_IFMT {
            S_IFREG => Some(Kind::File),
            S_IFDIR => Some(Kind::Directory),
            S_IFLNK => Some(Kind::Symlink),
            _ => None,
        }
    }
    fn is_live(&self) -> bool {
        self.links() > 0 && self.mode() != 0 && self.dtime() == 0
    }
    fn times(&self) -> Times {
        let extra = self.0.len() > 128 && le16(self.0, 128).unwrap_or(0) >= 24;
        let t = |o: usize, x: usize| {
            let s = le32(self.0, o)? as i32 as i64;
            let e = if extra { le32(self.0, x).unwrap_or(0) } else { 0 };
            (s != 0).then(|| (s + ((e as i64 & 3) << 32)) * 1000 + (e >> 2) as i64 / 1_000_000)
        };
        Times { created: extra.then(|| t(144, 148)).flatten(), modified: t(16, 136), accessed: t(8, 140), deleted: None }
    }
}

/// Reads block maps; index blocks may be taken from the journal, because
/// deletion empties them on the disk.
struct Mapper<'a> {
    fs: &'a Ext,
    journal: Option<&'a Journal>,
}

struct Mapped {
    layout: Layout,
    complete: bool,
}

impl Mapper<'_> {
    /// Candidates for the content of a block: the disk, then the journal from new to old.
    fn versions(&self, b: u64) -> impl Iterator<Item = Vec<u8>> + '_ {
        let old = self.journal.and_then(|j| Some((j, j.versions.get(&b)?)));
        let old = old.into_iter().flat_map(move |(j, v)| v.iter().filter_map(move |v| j.load(self.fs, *v)));
        self.fs.block_at(b).into_iter().chain(old)
    }

    fn map(&self, inode: &Inode) -> Option<Mapped> {
        let size = inode.size();
        let body = slice(inode.0, 40, 60)?;
        if inode.flags() & FL_INLINE != 0 {
            return Some(Mapped { layout: Layout::inline(&inline_data(inode.0, size)?), complete: true });
        }
        if inode.mode() & S_IFMT == S_IFLNK && size < 60 {
            return Some(Mapped { layout: Layout::inline(&body[..size as usize]), complete: true });
        }
        // (logical block, physical block or None for zeros, count)
        let mut ext: Vec<(u64, Option<u64>, u64)> = Vec::new();
        let mut complete = true;
        if inode.flags() & FL_EXTENTS != 0 {
            self.extents(body, 0, &mut ext, &mut complete)?;
        } else {
            self.indirect(body, size, &mut ext, &mut complete);
        }
        if ext.is_empty() {
            return None;
        }
        ext.sort_by_key(|e| e.0);
        let mut layout = Layout::default();
        let mut at = 0;
        for (logical, phys, n) in ext {
            if logical < at {
                complete = false;
                continue;
            }
            layout.push(Segment::Zero { len: (logical - at) * self.fs.block });
            layout.push(match phys {
                Some(p) => Segment::Raw { off: self.fs.vol.base + p * self.fs.block, len: n * self.fs.block },
                None => Segment::Zero { len: n * self.fs.block },
            });
            at = logical + n;
        }
        layout.truncate(size);
        Some(Mapped { layout, complete })
    }

    fn extents(&self, node: &[u8], level: u32, out: &mut Vec<(u64, Option<u64>, u64)>, complete: &mut bool) -> Option<()> {
        if le16(node, 0)? != 0xf30a || level > 5 {
            return None;
        }
        let (n, depth) = (le16(node, 2)? as usize, le16(node, 6)?);
        if n * 12 + 12 > node.len() || depth > 5 || out.len() > 4_000_000 {
            return None;
        }
        for e in node[12..12 + n * 12].as_chunks::<12>().0 {
            let logical = le32(e, 0)? as u64;
            if depth == 0 {
                let len = le16(e, 4)? as u64;
                // Above 32768: reserved but not written, reads as zeros.
                let (len, written) = if len > 32768 { (len - 32768, false) } else { (len, true) };
                let start = (le16(e, 6)? as u64) << 32 | le32(e, 8)? as u64;
                if len == 0 || start + len > self.fs.blocks {
                    *complete = false;
                    continue;
                }
                out.push((logical, written.then_some(start), len));
            } else {
                let child = (le16(e, 8)? as u64) << 32 | le32(e, 4)? as u64;
                let good = |b: &Vec<u8>| le16(b, 0) == Some(0xf30a) && le16(b, 6) == Some(depth - 1) && le16(b, 2).is_some_and(|n| n > 0) && le32(b, 12) == Some(logical as u32);
                match self.versions(child).find(good) {
                    Some(b) => *complete &= self.extents(&b, level + 1, out, complete).is_some(),
                    None => *complete = false,
                }
            }
        }
        Some(())
    }

    fn indirect(&self, body: &[u8], size: u64, out: &mut Vec<(u64, Option<u64>, u64)>, complete: &mut bool) {
        let need = size.div_ceil(self.fs.block);
        let mut logical = 0u64;
        for i in 0..15 {
            if logical >= need {
                break;
            }
            let b = le32(body, i * 4).unwrap_or(0) as u64;
            self.tree(b, i.saturating_sub(11) as u32, need, &mut logical, out, complete);
        }
    }

    fn tree(&self, b: u64, depth: u32, need: u64, logical: &mut u64, out: &mut Vec<(u64, Option<u64>, u64)>, complete: &mut bool) {
        let per = self.fs.block / 4;
        if *logical >= need {
            return;
        }
        if b == 0 || b >= self.fs.blocks {
            *complete &= b == 0;
            *logical += per.pow(depth);
            return;
        }
        if depth == 0 {
            match out.last_mut() {
                Some((l, Some(p), n)) if *l + *n == *logical && *p + *n == b => *n += 1,
                _ => out.push((*logical, Some(b), 1)),
            }
            *logical += 1;
            return;
        }
        let blocks = self.fs.blocks;
        let good = |v: &Vec<u8>| {
            let mut it = v.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c) as u64);
            it.clone().any(|x| x != 0) && it.all(|x| x < blocks)
        };
        match self.versions(b).find(good) {
            Some(v) => {
                for c in v.as_chunks::<4>().0 {
                    self.tree(u32::from_le_bytes(*c) as u64, depth - 1, need, logical, out, complete);
                }
            }
            None => {
                *complete = false;
                *logical += per.pow(depth);
            }
        }
    }
}

/// Up to 60 bytes in the block map, the rest in the "system.data" attribute.
fn inline_data(ino: &[u8], size: u64) -> Option<Vec<u8>> {
    let size = size as usize;
    let mut v = slice(ino, 40, 60)?[..size.min(60)].to_vec();
    if size > 60 {
        let start = 128 + le16(ino, 128)? as usize;
        if le32(ino, start)? != 0xEA02_0000 {
            return None;
        }
        let first = start + 4;
        let mut at = first;
        loop {
            let nlen = u8_at(ino, at)? as usize;
            if nlen == 0 && u8_at(ino, at + 1)? == 0 {
                return None;
            }
            if ino[at + 1] == 7 && slice(ino, at + 16, nlen)? == b"data" {
                let n = le32(ino, at + 8)? as usize;
                v.extend_from_slice(slice(ino, first + le16(ino, at + 2)? as usize, n.min(size - 60))?);
                break;
            }
            at += (16 + nlen).next_multiple_of(4);
        }
    }
    v.resize(size, 0);
    Some(v)
}

struct Dirent {
    ino: u32,
    kind: u8,
    name: String,
    /// Found in the gap left by a removed entry.
    dead: bool,
}

fn parse_dirents(b: &[u8], max_ino: u32) -> Vec<Dirent> {
    let one = |at: usize| -> Option<(Dirent, usize)> {
        let (ino, rec, nlen, kind) = (le32(b, at)?, le16(b, at + 4)? as usize, u8_at(b, at + 6)? as usize, u8_at(b, at + 7)?);
        let raw = slice(b, at + 8, nlen)?;
        let rec = if rec == 0xffff { 65536 } else { rec };
        let ok = ino > 0 && ino <= max_ino && nlen > 0 && kind <= 7 && rec >= 8 + nlen && rec % 4 == 0 && at + rec <= b.len() && !raw.contains(&0) && !raw.contains(&b'/');
        ok.then(|| (Dirent { ino, kind, name: String::from_utf8_lossy(raw).into_owned(), dead: false }, rec))
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at + 8 <= b.len() {
        let rec = match le16(b, at + 4) {
            Some(0xffff) => 65536,
            Some(r) => r as usize,
            None => break,
        };
        if rec < 8 || rec % 4 != 0 || at + rec > b.len() {
            break;
        }
        let mut gap = at + 8;
        if let Some((d, _)) = one(at) {
            gap = at + (8 + b[at + 6] as usize).next_multiple_of(4);
            out.push(d);
        } else if le32(b, at) == Some(0) && u8_at(b, at + 6).is_some_and(|n| n > 0) {
            // A removed first entry of a block loses only its inode number.
            gap = at + (8 + b[at + 6] as usize).next_multiple_of(4);
        }
        // Older kernels leave removed entries readable inside the gap.
        while gap + 12 <= at + rec {
            match one(gap) {
                Some((mut d, _)) if d.name != "." && d.name != ".." => {
                    gap += (8 + d.name.len()).next_multiple_of(4);
                    d.dead = true;
                    out.push(d);
                }
                _ => gap += 4,
            }
        }
        at += rec;
    }
    out
}

fn is_dir_block(b: &[u8]) -> Option<u32> {
    // "." comes first and points to the directory itself.
    (le16(b, 4)? == 12 && slice(b, 6, 1)? == [1] && b[8] == b'.' && b[9] == 0).then(|| le32(b, 0)).flatten()
}

#[derive(Clone)]
struct Link {
    parent: u32,
    name: String,
    kind: u8,
    /// The first and the last journal transaction it was seen in;
    /// `u32::MAX` — on the disk now.
    first: u32,
    last: u32,
    dead: bool,
}

impl Link {
    /// How long before or after it was seen that was.
    fn far(&self, seq: u32) -> u32 {
        self.first.saturating_sub(seq).max(seq.saturating_sub(self.last))
    }
}

struct Names {
    /// Live folders: inode → parent and name.
    live: HashMap<u32, (u32, String)>,
    /// Everything else that ever pointed to an inode.
    old: HashMap<u32, Vec<Link>>,
    memo: HashMap<u32, (Arc<str>, bool)>,
}

impl Names {
    fn add(&mut self, parent: u32, d: Dirent, seq: u32) {
        let v = self.old.entry(d.ino).or_default();
        let room = v.len() < 64;
        match v.iter_mut().find(|l| l.parent == parent && l.name == d.name) {
            Some(l) => (l.first, l.last) = (l.first.min(seq), l.last.max(seq)),
            None if room => v.push(Link { parent, name: d.name, kind: d.kind, first: seq, last: seq, dead: d.dead }),
            None => {}
        }
    }

    /// `(path, lost)` of a folder.
    fn path(&mut self, ino: u32, depth: u32) -> (Arc<str>, bool) {
        if ino == ROOT {
            return ("".into(), false);
        }
        if let Some(p) = self.memo.get(&ino) {
            return p.clone();
        }
        let link = match self.live.get(&ino) {
            Some(l) => Some(l.clone()),
            None => self.old.get(&ino).and_then(|v| v.iter().filter(|l| matches!(l.kind, 0 | 2)).max_by_key(|l| l.last)).map(|l| (l.parent, l.name.clone())),
        };
        let p = match link {
            Some((parent, name)) if depth < 255 && parent != ino => {
                let (up, lost) = self.path(parent, depth + 1);
                (join(&up, &name), lost)
            }
            _ => (join(&orphan_dir(), &format!("folder-{ino}")), true),
        };
        self.memo.insert(ino, p.clone());
        p
    }

    /// The names an inode had, the nearest to transaction `seq` first.
    fn links(&self, ino: u32, dir: bool, seq: u32) -> Vec<Link> {
        let fits = |l: &&Link| l.kind == 0 || (l.kind == 2) == dir;
        let mut v: Vec<Link> = self.old.get(&ino).into_iter().flatten().filter(fits).cloned().collect();
        v.sort_by_key(|l| l.far(seq));
        v
    }
}

/// Numbers of inodes are used again and again. What is known of one: the
/// generation of each file that had it, and when it was seen.
#[derive(Default)]
struct Owners(HashMap<u32, Vec<(u32, u32)>>);

impl Owners {
    /// Whether at the time of `l` the inode was that of generation `g` rather
    /// than of another file.
    fn agree(&self, ino: u32, g: u32, l: &Link) -> bool {
        let Some(v) = self.0.get(&ino) else { return true };
        let far = |own: bool| v.iter().filter(|x| (x.0 == g) == own).map(|x| l.far(x.1)).min();
        far(false).is_none_or(|o| far(true).is_some_and(|d| d <= o))
    }
}

/// Whether the content can be that of a file with this name.
fn looks_like(vol: &Volume, e: &Entry, name: &str) -> bool {
    let mut head = vec![0; e.size.min(4096) as usize];
    let n = ContentReader::new(&vol.media, e).read(0, &mut head).0;
    head.truncate(n);
    let ext = category::extension(name);
    carve::fits(ext, &head) == Fit::Yes || matches!(Category::of_ext(ext), Category::Document | Category::Code) && is_text(&head)
}

struct Candidate {
    ino: u32,
    seq: u32,
    raw: Vec<u8>,
    dtime: Option<i64>,
}

pub fn scan(ctx: &ScanCtx, info: &mut FsInfo) -> Result<FsOutcome> {
    let fs = Ext::open(ctx.vol).ok_or_else(|| Error::corrupt("ext superblock"))?;
    let alloc = fs.alloc_map();
    info.free = Some(alloc.free_bytes());
    ctx.ctl.begin(Stage::Metadata, fs.groups.len() as u64);

    let journal = {
        let m = Mapper { fs: &fs, journal: None };
        let raw = fs.inode(JOURNAL_INODE);
        let mapped = raw.as_ref().filter(|r| Inode(r).size() > 0).and_then(|r| m.map(&Inode(r)));
        mapped.and_then(|m| Journal::read(&fs, &m.layout))
    };
    match &journal {
        Some(j) => {
            info.detail("journalSize", j.blocks * fs.block);
            info.detail("journalTransactions", j.transactions);
            info.detail("journalBlocks", j.versions.len());
        }
        None if info.kind != FsKind::Ext2 => ctx
            .ctl
            .log(Level::Warn, text!("ext: no readable journal, only names of deleted files can be found", "ext: журнал не читается, можно найти только имена удалённых файлов")),
        None => {}
    }
    let mapper = Mapper { fs: &fs, journal: journal.as_ref() };

    // 1. Inode tables as they are now.
    let mut live_dirs: Vec<(u32, Layout)> = Vec::new();
    let mut live_files: Vec<u32> = Vec::new();
    let mut dead: HashMap<u32, Candidate> = HashMap::new();
    let mut counts = (0u64, 0u64);
    for (g, group) in fs.groups.iter().enumerate() {
        ctx.ctl.checkpoint()?;
        ctx.ctl.advance(1);
        // Flag 1: the inode table of this group was never used.
        if group.flags & 1 != 0 {
            continue;
        }
        let Some(at) = group.itable.checked_mul(fs.block) else { continue };
        let mut buf = vec![0u8; fs.inodes_per_group.saturating_sub(group.unused) as usize * fs.inode_size];
        ctx.vol.read_lossy(at, &mut buf);
        ctx.ctl.mark(ctx.vol.base + at, buf.len() as u64, crate::control::cell::META | crate::control::cell::READ);
        for (i, raw) in buf.chunks_exact(fs.inode_size).enumerate() {
            let ino = g as u32 * fs.inodes_per_group + i as u32 + 1;
            let n = Inode(raw);
            if n.mode() == 0 && n.dtime() == 0 || ino < 11 && ino != ROOT {
                continue;
            }
            if n.is_live() {
                counts.0 += 1;
                if n.is_dir() {
                    if let Some(m) = mapper.map(&n) {
                        live_dirs.push((ino, m.layout));
                    }
                } else if ctx.opts.existing {
                    live_files.push(ino);
                }
            } else {
                counts.1 += 1;
                let dtime = Some(n.dtime()).filter(|&t| t > 0).map(|t| t as i64 * 1000);
                dead.insert(ino, Candidate { ino, seq: u32::MAX, raw: raw.to_vec(), dtime });
            }
        }
    }
    info.detail("inodesLive", counts.0);
    info.detail("inodesDeleted", counts.1);

    // 2. Names in live folders, including removed ones.
    let mut names = Names { live: HashMap::new(), old: HashMap::new(), memo: HashMap::new() };
    let mut owner: HashMap<u64, u32> = HashMap::new();
    let block_no = |off: u64| (off - ctx.vol.base) / fs.block;
    let mut read_dir = |names: &mut Names, dir: u32, layout: &Layout, live: bool| {
        for (off, len) in layout.disk_runs() {
            for b in 0..len.div_ceil(fs.block) {
                let no = block_no(off) + b;
                owner.insert(no, dir);
                for d in parse_dirents(&fs.block_at(no).unwrap_or_default(), fs.inodes) {
                    if d.name == "." || d.name == ".." {
                        continue;
                    }
                    if live && !d.dead && d.kind == 2 {
                        names.live.insert(d.ino, (dir, d.name));
                    } else {
                        names.add(dir, d, u32::MAX);
                    }
                }
            }
        }
    };
    for (ino, layout) in &live_dirs {
        ctx.ctl.checkpoint()?;
        read_dir(&mut names, *ino, layout, true);
    }

    // 3. Older inodes and folders from the journal.
    let mut found: HashMap<(u32, u32), Candidate> = HashMap::new();
    if let Some(j) = &journal {
        let itables: Vec<(u64, u32)> = {
            let mut v: Vec<_> = fs.groups.iter().enumerate().map(|(i, g)| (g.itable, i as u32)).collect();
            v.sort_unstable();
            v
        };
        let per_block = (fs.block / fs.inode_size as u64) as u32;
        for (&block, versions) in &j.versions {
            let i = itables.partition_point(|x| x.0 <= block);
            let table = i.checked_sub(1).map(|i| itables[i]).filter(|t| block - t.0 < fs.itable_blocks());
            let Some((start, group)) = table else { continue };
            ctx.ctl.checkpoint()?;
            let first = group * fs.inodes_per_group + (block - start) as u32 * per_block + 1;
            for v in versions {
                let Some(b) = j.load(&fs, *v) else { continue };
                for (k, raw) in b.chunks_exact(fs.inode_size).enumerate() {
                    let ino = first + k as u32;
                    let n = Inode(raw);
                    if ino < 11 || !n.is_live() || n.kind().is_none() {
                        continue;
                    }
                    // Newer versions come first: the first good one wins.
                    let key = (ino, n.generation());
                    if found.contains_key(&key) {
                        continue;
                    }
                    let Some(cur) = fs.inode(ino) else { continue };
                    let cur = Inode(&cur);
                    let same = cur.generation() == n.generation();
                    if same && cur.is_live() || n.size() > 0 && mapper.map(&n).is_none() {
                        continue;
                    }
                    let dtime = (same && cur.dtime() > 0).then(|| cur.dtime() as i64 * 1000);
                    found.insert(key, Candidate { ino, seq: v.seq, raw: raw.to_vec(), dtime });
                }
            }
        }
        // Blocks of deleted folders, then every journalled folder block.
        for c in found.values() {
            let n = Inode(&c.raw);
            if n.is_dir()
                && let Some(m) = mapper.map(&n)
            {
                read_dir(&mut names, c.ino, &m.layout, false);
            }
        }
        for (&block, versions) in &j.versions {
            let known = owner.get(&block).copied();
            for v in versions {
                let Some(b) = j.load(&fs, *v) else { continue };
                let Some(dir) = is_dir_block(&b).filter(|&d| d <= fs.inodes).or(known) else { continue };
                for d in parse_dirents(&b, fs.inodes) {
                    if d.name != "." && d.name != ".." {
                        names.add(dir, d, v.seq);
                    }
                }
            }
        }
    }

    // 4. Put them together.
    let mut owners = Owners::default();
    for (&(ino, generation), c) in &found {
        owners.0.entry(ino).or_default().push((generation, c.seq));
    }
    for (&ino, v) in &mut owners.0 {
        v.extend(fs.inode(ino).filter(|r| Inode(r).mode() != 0).map(|r| (Inode(&r).generation(), u32::MAX)));
    }
    let mut out = Vec::new();
    let recovered: HashSet<u32> = found.keys().map(|k| k.0).collect();
    let direct = dead.values().filter(|c| !recovered.contains(&c.ino));
    let mut all: Vec<(&Candidate, bool)> = found.values().map(|c| (c, true)).chain(direct.map(|c| (c, false))).collect();
    all.sort_by_key(|(c, _)| (c.ino, c.seq));
    for (c, from_journal) in all {
        let n = Inode(&c.raw);
        let Some(kind) = n.kind() else { continue };
        let mapped = if n.size() > 0 { mapper.map(&n) } else { None };
        let has_content = mapped.is_some();
        let mut e = nameless(c.ino, kind);
        if kind != Kind::Directory {
            fill(&mut e, &n, mapped, from_journal);
        }
        // The name may be that of the next owner of the inode. Then only the
        // content can speak for it.
        let own = |l: &Link| kind == Kind::Directory || owners.agree(c.ino, n.generation(), l) || has_content && looks_like(ctx.vol, &e, &l.name);
        let link = names.links(c.ino, n.is_dir(), c.seq).into_iter().find(own);
        // An empty shell without even a name says nothing to anyone.
        if link.is_none() && !has_content {
            continue;
        }
        if let Some(l) = link {
            let (dir, lost) = names.path(l.parent, 0);
            let mut x = Entry::new(l.name, dir, kind, State::Deleted);
            x.flags = Flags(e.flags.0 & !(Flags::NAME_LOST | Flags::PATH_LOST).0) | if lost { Flags::PATH_LOST } else { Flags::default() };
            e = Entry { flags: x.flags, name: x.name, dir: x.dir, category: x.category, ..e };
        }
        if from_journal {
            e.flags |= Flags::FROM_JOURNAL;
        }
        e.volume = ctx.index;
        e.origin = format!("inode {}", c.ino);
        e.times = n.times();
        e.times.deleted = c.dtime;
        out.push(e);
    }
    if ctx.opts.existing {
        let mut links: HashMap<u32, (u32, String)> = HashMap::new();
        for (ino, v) in &names.old {
            if let Some(l) = v.iter().find(|l| l.last == u32::MAX && !l.dead) {
                links.insert(*ino, (l.parent, l.name.clone()));
            }
        }
        for ino in live_files.into_iter().chain(live_dirs.iter().map(|d| d.0).filter(|&i| i != ROOT)) {
            let Some(raw) = fs.inode(ino) else { continue };
            let n = Inode(&raw);
            let Some(kind) = n.kind() else { continue };
            // On a damaged volume the folder may be gone while the file is not.
            let mut e = match links.get(&ino).or_else(|| names.live.get(&ino)).cloned() {
                Some((parent, name)) => Entry::new(name, names.path(parent, 0).0, kind, State::Existing),
                None => nameless(ino, kind),
            };
            e.times = n.times();
            e.volume = ctx.index;
            e.origin = format!("inode {ino}");
            if kind != Kind::Directory {
                fill(&mut e, &n, mapper.map(&n), true);
            }
            out.push(e);
        }
    }
    (ctx.sink)(out);

    Ok(FsOutcome { alloc: Some(alloc), ..Default::default() })
}

fn nameless(ino: u32, kind: Kind) -> Entry {
    let mut e = Entry::new(format!("{}-{ino}", if kind == Kind::Directory { "folder" } else { "inode" }), orphan_dir(), kind, State::Deleted);
    e.flags = Flags::NAME_LOST | Flags::PATH_LOST;
    e
}

/// The first block of a folder: "." and "..".
pub fn is_dir_start(b: &[u8]) -> bool {
    is_dir_block(b).is_some_and(|i| i > 0) && le16(b, 18).is_some_and(|x| x as u8 == 2) && slice(b, 20, 2) == Some(b"..") && le32(b, 12).is_some_and(|i| i > 0)
}

/// What mkfs left of the previous ext on the same place: it empties the
/// bitmaps and the root folder, while most inodes and folders stay. `dirs`
/// are folder blocks met by the sweep.
pub fn scan_lost(ctx: &ScanCtx, dirs: &[u64]) -> Result<()> {
    let fs = Ext::open(ctx.vol).ok_or_else(|| Error::corrupt("ext superblock"))?;
    let mapper = Mapper { fs: &fs, journal: None };
    let mut names = Names { live: HashMap::new(), old: HashMap::new(), memo: HashMap::new() };
    let mut read_block = |dir: Option<u32>, off: u64| {
        let Some(b) = ctx.vol.media.cached(off, fs.block as usize) else { return };
        let Some(dir) = dir.or_else(|| is_dir_block(&b)) else { return };
        for d in parse_dirents(&b, fs.inodes) {
            if d.name != "." && d.name != ".." {
                names.add(dir, d, 0);
            }
        }
    };
    for &o in dirs {
        read_block(None, o);
    }

    let mut lost: Vec<(u32, Vec<u8>)> = Vec::new();
    for (g, group) in fs.groups.iter().enumerate() {
        ctx.ctl.checkpoint()?;
        let Some(at) = group.itable.checked_mul(fs.block) else { continue };
        let bitmap = if group.flags & 1 != 0 { None } else { fs.block_at(group.inodes) };
        let mut buf = vec![0u8; fs.inodes_per_group as usize * fs.inode_size];
        ctx.vol.read_lossy(at, &mut buf);
        for (i, raw) in buf.chunks_exact(fs.inode_size).enumerate() {
            let n = Inode(raw);
            let ino = g as u32 * fs.inodes_per_group + i as u32 + 1;
            // Looks alive, yet the file system knows nothing of it.
            let taken = bitmap.as_ref().is_some_and(|b| b.get(i / 8).is_some_and(|x| x >> (i % 8) & 1 != 0));
            if n.is_live() && !taken && ino > 10 && n.kind().is_some() && n.size() < fs.blocks.saturating_mul(fs.block * 64) {
                lost.push((ino, raw.to_vec()));
            }
        }
    }
    for (ino, raw) in &lost {
        let n = Inode(raw);
        if n.is_dir()
            && let Some(m) = mapper.map(&n)
        {
            for (off, len) in m.layout.disk_runs() {
                (0..len.div_ceil(fs.block)).for_each(|b| read_block(Some(*ino), off + b * fs.block));
            }
        }
    }
    let mut out = Vec::new();
    for (ino, raw) in &lost {
        let n = Inode(raw);
        let Some(kind) = n.kind() else { continue };
        let mut e = match names.links(*ino, n.is_dir(), 0).into_iter().next() {
            Some(l) => {
                let (dir, lost) = names.path(l.parent, 0);
                let mut e = Entry::new(l.name, dir, kind, State::Lost);
                if lost {
                    e.flags |= Flags::PATH_LOST;
                }
                e
            }
            None => nameless(*ino, kind),
        };
        e.state = State::Lost;
        e.volume = ctx.index;
        e.origin = format!("inode {ino}");
        e.times = n.times();
        if kind != Kind::Directory {
            let m = if n.size() > 0 { mapper.map(&n) } else { None };
            fill(&mut e, &n, m, true);
        }
        out.push(e);
    }
    (ctx.sink)(out);
    Ok(())
}

fn fill(e: &mut Entry, n: &Inode, mapped: Option<Mapped>, size_known: bool) {
    e.size = n.size();
    if n.flags() & FL_ENCRYPT != 0 {
        e.flags |= Flags::ENCRYPTED;
    }
    match mapped {
        Some(m) => {
            if matches!(m.layout.0.first(), Some(Segment::Inline { .. })) {
                e.flags |= Flags::RESIDENT;
            }
            e.layout = m.layout;
            if !m.complete {
                e.quality = Quality::Poor;
            }
        }
        // Size zero in a wiped inode is not the size the file had.
        None if e.size > 0 || !size_known => {
            e.quality = Quality::Lost;
            e.intact = 0;
            e.flags |= Flags::NO_CONTENT;
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirent(ino: u32, rec: u16, kind: u8, name: &str) -> Vec<u8> {
        let mut v = ino.to_le_bytes().to_vec();
        v.extend(rec.to_le_bytes());
        v.push(name.len() as u8);
        v.push(kind);
        v.extend(name.as_bytes());
        v.resize((8 + name.len()).next_multiple_of(4), 0);
        v
    }

    /// Inode 20 was photo.jpg, then notes.txt, and notes.txt again.
    #[test]
    fn a_name_belongs_to_the_owner_of_its_time() {
        let mut names = Names { live: HashMap::new(), old: HashMap::new(), memo: HashMap::new() };
        let mut see = |name: &str, seq| names.add(2, Dirent { ino: 20, name: name.into(), kind: 1, dead: false }, seq);
        see("photo.jpg", 5);
        for seq in [9, 12, u32::MAX] {
            see("notes.txt", seq);
        }
        let owners = Owners(HashMap::from([(20, vec![(100, 5), (200, 9), (300, u32::MAX)]), (21, vec![(7, 3)])]));
        let of = |g, seq| {
            let v = names.links(20, false, seq);
            (v[0].name.clone(), v.iter().map(|l| owners.agree(20, g, l)).collect::<Vec<_>>())
        };
        assert_eq!(of(100, 5), ("photo.jpg".into(), vec![true, false]));
        assert_eq!(of(200, 9), ("notes.txt".into(), vec![true, false]));
        assert_eq!(of(300, u32::MAX), ("notes.txt".into(), vec![true, false]));
        // Nobody else had it: any name will do.
        assert!(owners.agree(21, 7, &names.old[&20][1]) && owners.agree(22, 1, &names.old[&20][0]));
    }

    #[test]
    fn removed_entries_are_seen_in_gaps() {
        let mut b = dirent(12, 12, 2, ".");
        b.extend(dirent(2, 12, 2, ".."));
        b.extend(dirent(13, 1000, 1, "alive.txt"));
        b.extend(dirent(14, 28, 1, "removed-one.txt"));
        b.extend(dirent(15, 900, 1, "gone"));
        b.resize(1024, 0);
        let got: Vec<_> = parse_dirents(&b, 100).into_iter().map(|d| (d.ino, d.name, d.dead)).collect();
        assert_eq!(got[2..], [(13, "alive.txt".into(), false), (14, "removed-one.txt".into(), true), (15, "gone".into(), true)]);
        assert_eq!(is_dir_block(&b), Some(12));
    }
}
