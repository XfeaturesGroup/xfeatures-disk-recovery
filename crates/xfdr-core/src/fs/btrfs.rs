//! Btrfs, the default of Fedora and openSUSE.
//!
//! Nothing is changed in place here: every update writes new tree blocks and
//! frees the old ones. Old blocks stay readable until they are reused, and
//! together they are a history of the file system. Inode numbers are never
//! given out twice, which makes the search exact.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use super::{FsInfo, FsKind, FsOutcome, ScanCtx, join, orphan_dir};
use crate::alloc::AllocMap;
use crate::bytes::{cstr, has, le16, le32, le64, slice, u8_at, uuid_be};
use crate::control::{Level, Stage};
use crate::entry::{Codec, Entry, Flags, Kind, Layout, Quality, Segment, State, Times};
use crate::error::{Error, Result};
use crate::source::Volume;
use crate::text;

const SUPER: u64 = 0x1_0000;
const HEADER: usize = 101;

const INODE_ITEM: u8 = 1;
const INODE_REF: u8 = 12;
const EXTENT_DATA: u8 = 108;
const ROOT_ITEM: u8 = 132;
const ROOT_BACKREF: u8 = 144;
const EXTENT_ITEM: u8 = 168;
const METADATA_ITEM: u8 = 169;
const CHUNK_ITEM: u8 = 228;

const TREE_EXTENT: u64 = 2;
const TREE_FS: u64 = 5;
/// Files written with fsync go through this tree first.
const TREE_LOG: u64 = u64::MAX - 5;
const FIRST_FREE: u64 = 256;
const LAST_FREE: u64 = u64::MAX - 255;

const BG_META: u64 = 4 | 2;
/// Profiles that spread one block group over several devices in stripes.
const BG_STRIPED: u64 = 1 << 3 | 1 << 6 | 1 << 7 | 1 << 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    id: u64,
    ty: u8,
    off: u64,
}

fn key(b: &[u8], o: usize) -> Option<Key> {
    Some(Key { id: le64(b, o)?, ty: u8_at(b, o + 8)?, off: le64(b, o + 9)? })
}

struct Chunk {
    logical: u64,
    len: u64,
    ty: u64,
    /// Copies on this device.
    physical: Vec<u64>,
}

struct Btrfs {
    vol: Volume,
    fsid: Vec<u8>,
    dev: u64,
    node: usize,
    sector: u32,
    total: u64,
    root: u64,
    chunk_root: u64,
    generation: u64,
    chunks: BTreeMap<u64, Chunk>,
}

fn superblock(vol: &Volume) -> Option<Vec<u8>> {
    // Mirrors at 64 MiB and 256 GiB.
    [SUPER, 64 << 20, 256 << 30].into_iter().find_map(|o| {
        let b = vol.cached(o, 4096)?;
        (has(&b, 64, b"_BHRfS_M") && le64(&b, 48) == Some(o)).then_some(b)
    })
}

impl Btrfs {
    fn open(vol: &Volume, b: &[u8]) -> Option<Self> {
        let (sector, node) = (le32(b, 144)?, le32(b, 148)?);
        if !sector.is_power_of_two() || !(512..=65536).contains(&sector) || !node.is_power_of_two() || !(4096..=65536).contains(&node) {
            return None;
        }
        // Blocks carry the metadata UUID, which may differ from the public one.
        let fsid = if le64(b, 188)? & 0x400 != 0 { slice(b, 571, 16)? } else { slice(b, 32, 16)? };
        let mut fs = Self {
            vol: vol.clone(),
            fsid: fsid.to_vec(),
            dev: le64(b, 201)?,
            node: node as usize,
            sector,
            total: le64(b, 112)?,
            root: le64(b, 80)?,
            chunk_root: le64(b, 88)?,
            generation: le64(b, 72)?,
            chunks: BTreeMap::new(),
        };
        let array = slice(b, 811, (le32(b, 160)? as usize).min(2048))?;
        let mut o = 0;
        while let Some(k) = key(array, o) {
            let n = fs.add_chunk(k.off, array.get(o + 17..)?)?;
            o += 17 + n;
        }
        let mut found = Vec::new();
        fs.walk(fs.chunk_root, &mut |_, k, d| {
            if k.ty == CHUNK_ITEM {
                found.push((k.off, d.to_vec()));
            }
        });
        for (l, d) in found {
            fs.add_chunk(l, &d);
        }
        Some(fs)
    }

    fn add_chunk(&mut self, logical: u64, d: &[u8]) -> Option<usize> {
        let n = le16(d, 44)? as usize;
        let ty = le64(d, 24)?;
        let mut physical = Vec::new();
        for i in 0..n {
            let s = slice(d, 48 + i * 32, 32)?;
            if le64(s, 0)? == self.dev {
                physical.push(le64(s, 8)?);
            }
        }
        if ty & BG_STRIPED != 0 && n > 1 {
            physical.clear();
        }
        self.chunks.insert(logical, Chunk { logical, len: le64(d, 0)?, ty, physical });
        Some(48 + n * 32)
    }

    fn chunk(&self, logical: u64) -> Option<&Chunk> {
        let c = self.chunks.range(..=logical).next_back()?.1;
        (logical - c.logical < c.len).then_some(c)
    }

    fn physical(&self, logical: u64, len: u64) -> Option<u64> {
        let c = self.chunk(logical)?;
        let p = c.physical.first()?.checked_add(logical - c.logical)?;
        self.vol.abs(p, len)?;
        Some(p)
    }

    fn good_node(&self, b: &[u8], logical: u64) -> bool {
        slice(b, 32, 16) == Some(&self.fsid) && le64(b, 48) == Some(logical)
    }

    fn read_node(&self, logical: u64) -> Option<Vec<u8>> {
        let c = self.chunk(logical)?;
        // With DUP the second copy may be good when the first is not.
        c.physical.iter().find_map(|p| self.vol.cached(p + (logical - c.logical), self.node).filter(|b| self.good_node(b, logical)))
    }

    /// Visits every item of a tree: `(leaf address, key, data)`.
    fn walk(&self, root: u64, f: &mut dyn FnMut(u64, Key, &[u8])) {
        let mut todo = vec![root];
        let mut seen = HashSet::new();
        while let Some(l) = todo.pop() {
            if !seen.insert(l) {
                continue;
            }
            let Some(b) = self.read_node(l) else { continue };
            if b[100] == 0 {
                items(&b, |k, d| f(l, k, d));
            } else {
                let n = le32(&b, 96).unwrap_or(0) as usize;
                todo.extend((0..n.min(self.node / 33)).rev().filter_map(|i| le64(&b, HEADER + i * 33 + 17)));
            }
        }
    }
}

fn items(b: &[u8], mut f: impl FnMut(Key, &[u8])) {
    let n = le32(b, 96).unwrap_or(0) as usize;
    for i in 0..n.min(b.len() / 25) {
        let o = HEADER + i * 25;
        let (Some(k), Some(off), Some(len)) = (key(b, o), le32(b, o + 17), le32(b, o + 21)) else { break };
        if let Some(d) = slice(b, HEADER + off as usize, len as usize) {
            f(k, d);
        }
    }
}

fn is_fs_tree(id: u64) -> bool {
    id == TREE_FS || (FIRST_FREE..=LAST_FREE).contains(&id)
}

pub fn detect(vol: &Volume) -> Option<FsInfo> {
    let b = superblock(vol)?;
    if le64(&b, 48) != Some(SUPER) {
        return None;
    }
    let fs = Btrfs::open(vol, &b)?;
    let mut i = FsInfo::new(FsKind::Btrfs, fs.sector as u64, fs.total);
    i.label = Some(cstr(&b[299..555])).filter(|s| !s.is_empty());
    i.id = uuid_be(&b[32..48]);
    i.free = Some(fs.total.saturating_sub(le64(&b, 120)?));
    i.detail("nodeSize", fs.node);
    i.detail("generation", fs.generation);
    i.detail("devices", le64(&b, 136)?);
    i.detail("chunks", fs.chunks.len());
    Some(i)
}

/// One version of a file extent.
struct Extent {
    leaf_gen: u64,
    off: u64,
    len: u64,
    seg: Option<Segment>,
}

#[derive(Default)]
struct Node {
    /// `(leaf generation, size, mode, links, times)`
    inode: Option<(u64, u64, u32, u32, Times)>,
    refs: Vec<(u64, u64, String)>,
    extents: Vec<Extent>,
}

impl Node {
    fn feed(&mut self, fs: &Btrfs, leaf_gen: u64, from_log: bool, k: Key, d: &[u8]) -> Option<()> {
        match k.ty {
            INODE_ITEM => {
                let links = le32(d, 40)?;
                let t = |o: usize| crate::entry::plausible((le64(d, o)? as i64).checked_mul(1000)?.checked_add((le32(d, o + 8)? / 1_000_000) as i64)?);
                // The kernel leaves the creation time unset in fsync records:
                // whatever was in memory gets written there.
                let created = if from_log { self.inode.and_then(|i| i.4.created) } else { t(148) };
                let new = (leaf_gen, le64(d, 16)?, le32(d, 52)?, links, Times { created, modified: t(136), accessed: t(112), deleted: None });
                // The last version that still had a name.
                let better = self.inode.as_ref().is_none_or(|o| (links > 0, leaf_gen, new.1) > (o.3 > 0, o.0, o.1));
                if better {
                    self.inode = Some(new);
                }
            }
            INODE_REF => {
                let n = le16(d, 8)? as usize;
                let name = slice(d, 10, n)?;
                if !name.is_empty() && !name.contains(&b'/') && !name.contains(&0) {
                    self.refs.push((leaf_gen, k.off, String::from_utf8_lossy(name).into_owned()));
                }
            }
            EXTENT_DATA => {
                let ram = le64(d, 8)?;
                let codec = match u8_at(d, 16)? {
                    0 => None,
                    1 => Some(Codec::Zlib),
                    2 => Some(Codec::Lzo),
                    3 => Some(Codec::Zstd),
                    _ => return None,
                };
                let ty = u8_at(d, 20)?;
                let (len, seg) = if ty == 0 {
                    let raw = d.get(21..)?;
                    let data = match codec {
                        None => raw.to_vec(),
                        Some(c) if ram <= 1 << 17 => crate::codec::unpack(c, raw, ram as usize, fs.sector).0,
                        Some(_) => return None,
                    };
                    (data.len() as u64, Some(Segment::Inline { data: data.into() }))
                } else {
                    let (at, stored, skip, len) = (le64(d, 21)?, le64(d, 29)?, le64(d, 37)?, le64(d, 45)?);
                    let seg = if at == 0 || ty == 2 {
                        Some(Segment::Zero { len })
                    } else {
                        fs.physical(at, stored).map(|p| match codec {
                            None => Segment::Raw { off: fs.vol.base + p + skip.min(stored), len },
                            Some(codec) => Segment::Packed { codec, pieces: vec![(fs.vol.base + p, stored)], size: ram, skip, len, sector: fs.sector },
                        })
                    };
                    (len, seg)
                };
                if len > 0 && len < 1 << 50 {
                    self.extents.push(Extent { leaf_gen, off: k.off, len, seg });
                }
            }
            _ => {}
        }
        Some(())
    }

    /// Newer extents win; older ones fill what they leave uncovered.
    fn layout(&mut self, size: u64) -> (Layout, bool) {
        self.extents.sort_by_key(|e| (std::cmp::Reverse(e.leaf_gen), e.off));
        let mut chosen: BTreeMap<u64, &Extent> = BTreeMap::new();
        for e in &self.extents {
            let end = e.off.saturating_add(e.len);
            let before = chosen.range(..end).next_back().map_or(0, |(o, x)| o + x.len);
            if before <= e.off {
                chosen.insert(e.off, e);
            }
        }
        let mut l = Layout::default();
        let (mut at, mut complete) = (0, true);
        for (off, e) in chosen {
            l.push(Segment::Zero { len: off - at });
            match &e.seg {
                Some(s) => l.push(s.clone()),
                None => {
                    complete = false;
                    l.push(Segment::Zero { len: e.len });
                }
            }
            at = off + e.len;
        }
        l.truncate(size);
        (l, complete)
    }
}

type Id = (u64, u64);

struct Paths<'a> {
    /// Newest known parent and name of every inode, live or not.
    links: &'a HashMap<Id, (u64, String)>,
    /// Subvolume → parent tree, folder in it, name.
    subvols: &'a HashMap<u64, (u64, u64, String)>,
    memo: HashMap<Id, (Arc<str>, bool)>,
}

impl Paths<'_> {
    fn of(&mut self, tree: u64, ino: u64, depth: u32) -> (Arc<str>, bool) {
        if depth > 255 {
            return (orphan_dir(), true);
        }
        if let Some(p) = self.memo.get(&(tree, ino)) {
            return p.clone();
        }
        let p = if ino == FIRST_FREE {
            match self.subvols.get(&tree) {
                _ if tree == TREE_FS => ("".into(), false),
                Some((pt, pd, name)) => {
                    let (up, lost) = self.of(*pt, *pd, depth + 1);
                    (join(&up, name), lost)
                }
                None => (join(&orphan_dir(), &format!("subvolume-{tree}")), true),
            }
        } else {
            match self.links.get(&(tree, ino)) {
                Some((parent, name)) => {
                    let (up, lost) = self.of(tree, *parent, depth + 1);
                    (join(&up, name), lost)
                }
                None => (join(&orphan_dir(), &format!("folder-{ino}")), true),
            }
        };
        self.memo.insert((tree, ino), p.clone());
        p
    }
}

pub fn scan(ctx: &ScanCtx, info: &mut FsInfo) -> Result<FsOutcome> {
    let sb = superblock(ctx.vol).ok_or_else(|| Error::corrupt("Btrfs superblock"))?;
    let fs = Btrfs::open(ctx.vol, &sb).ok_or_else(|| Error::corrupt("Btrfs superblock"))?;
    if fs.chunks.values().any(|c| c.physical.is_empty()) {
        ctx.ctl.log(
            Level::Warn,
            text!(
                "Btrfs: this file system spans several devices; data striped across them cannot be read from one",
                "Btrfs: файловая система занимает несколько устройств; данные, разложенные по ним полосами, с одного не прочитать"
            ),
        );
    }

    // 1. The live state: which leaves, inodes and extents are current.
    let mut roots: HashMap<u64, u64> = HashMap::new();
    let mut subvols: HashMap<u64, (u64, u64, String)> = HashMap::new();
    fs.walk(fs.root, &mut |_, k, d| match k.ty {
        ROOT_ITEM => {
            if let Some(b) = le64(d, 176) {
                roots.insert(k.id, b);
            }
        }
        ROOT_BACKREF => {
            if let (Some(dir), Some(n)) = (le64(d, 0), le16(d, 16))
                && let Some(name) = slice(d, 18, n as usize)
            {
                subvols.insert(k.id, (k.off, dir, String::from_utf8_lossy(name).into_owned()));
            }
        }
        _ => {}
    });
    let mut alloc = AllocMap::new(ctx.vol.base, fs.sector as u64, ctx.vol.len.min(fs.total) / fs.sector as u64);
    let mut use_logical = |at: u64, len: u64| {
        if let Some(c) = fs.chunk(at) {
            for p in &c.physical {
                alloc.set_used((p + (at - c.logical)) / fs.sector as u64, len.div_ceil(fs.sector as u64));
            }
        }
    };
    let mut have_extents = false;
    if let Some(&r) = roots.get(&TREE_EXTENT) {
        fs.walk(r, &mut |_, k, _| match k.ty {
            EXTENT_ITEM => {
                have_extents = true;
                use_logical(k.id, k.off)
            }
            METADATA_ITEM => use_logical(k.id, fs.node as u64),
            _ => {}
        });
    }
    for s in [SUPER, 64 << 20, 256 << 30] {
        alloc.set_used(s / fs.sector as u64, 4096u64.div_ceil(fs.sector as u64));
    }
    info.free = Some(alloc.free_bytes());

    let mut live_leaves: HashSet<u64> = HashSet::new();
    let mut live: HashMap<Id, Node> = HashMap::new();
    let mut live_ids: HashSet<Id> = HashSet::new();
    let mut links: HashMap<Id, (u64, String)> = HashMap::new();
    for (&tree, &root) in roots.iter().filter(|(id, _)| is_fs_tree(**id)) {
        ctx.ctl.checkpoint()?;
        fs.walk(root, &mut |leaf, k, d| {
            live_leaves.insert(leaf);
            if k.ty == INODE_ITEM {
                live_ids.insert((tree, k.id));
            }
            if ctx.opts.existing || k.ty == INODE_REF {
                let mut n = Node::default();
                let node = if ctx.opts.existing { live.entry((tree, k.id)).or_default() } else { &mut n };
                node.feed(&fs, 0, false, k, d);
                if let Some((_, parent, name)) = node.refs.last() {
                    links.insert((tree, k.id), (*parent, name.clone()));
                }
            }
        });
    }

    // 2. Every tree block that is still readable, however old.
    let meta: Vec<&Chunk> = fs.chunks.values().filter(|c| c.ty & BG_META != 0 && !c.physical.is_empty()).collect();
    ctx.ctl.begin(Stage::Metadata, meta.iter().map(|c| c.len).sum());
    let mut dead: HashMap<Id, Node> = HashMap::new();
    // Items of the fsync log do not say which subvolume they belong to.
    let mut logged: HashMap<u64, Vec<(u64, Key, Vec<u8>)>> = HashMap::new();
    let live_inos: HashSet<u64> = live_ids.iter().map(|i| i.1).collect();
    let mut stale = 0u64;
    const STEP: u64 = 4 << 20;
    for c in meta {
        for at in (0..c.len).step_by(STEP as usize) {
            ctx.ctl.checkpoint()?;
            let mut buf = vec![0u8; STEP.min(c.len - at) as usize];
            let phys = c.physical[0] + at;
            ctx.vol.read_lossy(phys, &mut buf);
            ctx.ctl.mark(ctx.vol.base + phys, buf.len() as u64, crate::control::cell::META | crate::control::cell::READ);
            ctx.ctl.advance(buf.len() as u64);
            for (i, b) in buf.chunks_exact(fs.node).enumerate() {
                let logical = c.logical + at + (i * fs.node) as u64;
                if !fs.good_node(b, logical) || b[100] != 0 || live_leaves.contains(&logical) {
                    continue;
                }
                let (Some(leaf_gen), Some(owner)) = (le64(b, 80), le64(b, 88)) else { continue };
                if owner == TREE_LOG {
                    items(b, |k, d| {
                        if k.id > FIRST_FREE && !live_inos.contains(&k.id) && matches!(k.ty, INODE_ITEM | INODE_REF | EXTENT_DATA) {
                            logged.entry(k.id).or_default().push((leaf_gen, k, d.to_vec()));
                        }
                    });
                }
                if !is_fs_tree(owner) || leaf_gen > fs.generation + 1 {
                    continue;
                }
                stale += 1;
                items(b, |k, d| {
                    if k.id > FIRST_FREE && !live_ids.contains(&(owner, k.id)) && matches!(k.ty, INODE_ITEM | INODE_REF | EXTENT_DATA) {
                        dead.entry((owner, k.id)).or_default().feed(&fs, leaf_gen, false, k, d);
                    }
                });
            }
        }
    }
    info.detail("inodesLive", live_ids.len());
    info.detail("staleLeaves", stale);
    info.detail("subvolumes", subvols.len());

    let mut trees: HashMap<u64, Vec<u64>> = HashMap::new();
    for id in dead.keys() {
        trees.entry(id.1).or_default().push(id.0);
    }
    for (ino, its) in logged {
        let tree = match trees.get(&ino).map(Vec::as_slice) {
            Some([one]) => *one,
            None => TREE_FS,
            // The same number died in several subvolumes: no way to tell which.
            Some(_) => continue,
        };
        let n = dead.entry((tree, ino)).or_default();
        for (leaf_gen, k, d) in its {
            n.feed(&fs, leaf_gen, true, k, &d);
        }
    }

    for (id, n) in &mut dead {
        n.refs.sort_by_key(|r| r.0);
        if let Some((_, p, name)) = n.refs.last() {
            links.insert(*id, (*p, name.clone()));
        }
    }
    let mut paths = Paths { links: &links, subvols: &subvols, memo: HashMap::new() };
    let mut out = Vec::new();
    let mut emit = |id: Id, mut n: Node, state: State| {
        let Some((_, size, mode, _, times)) = n.inode else { return };
        let kind = match mode & 0xf000 {
            0x8000 => Kind::File,
            0x4000 => Kind::Directory,
            0xa000 => Kind::Symlink,
            _ => return,
        };
        let mut flags = Flags::default();
        let (dir, name) = match paths.links.get(&id).cloned() {
            Some((parent, name)) => {
                let (p, lost) = paths.of(id.0, parent, 0);
                if lost {
                    flags |= Flags::PATH_LOST;
                }
                (p, name)
            }
            None if state == State::Existing => return,
            None => {
                flags |= Flags::NAME_LOST | Flags::PATH_LOST;
                (orphan_dir(), format!("{}-{}", if kind == Kind::Directory { "folder" } else { "inode" }, id.1))
            }
        };
        let mut e = Entry::new(name, dir, kind, state);
        e.flags = flags;
        e.times = times;
        e.volume = ctx.index;
        e.origin = if id.0 == TREE_FS { format!("inode {}", id.1) } else { format!("inode {}:{}", id.0, id.1) };
        if kind != Kind::Directory {
            e.size = size;
            let (l, complete) = n.layout(size);
            if l.0.iter().any(|s| matches!(s, Segment::Packed { .. })) {
                e.flags |= Flags::COMPRESSED;
            }
            if l.0.iter().any(|s| matches!(s, Segment::Inline { .. })) {
                e.flags |= Flags::RESIDENT;
            }
            if size > 0 && n.extents.is_empty() {
                e.quality = Quality::Lost;
                e.intact = 0;
                e.flags |= Flags::NO_CONTENT;
            } else if !complete {
                e.quality = Quality::Poor;
                e.flags |= Flags::UNSUPPORTED;
            }
            e.layout = l;
        }
        out.push(e);
    };
    let mut ids: Vec<Id> = dead.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        if let Some(n) = dead.remove(&id) {
            emit(id, n, State::Deleted);
        }
    }
    let mut ids: Vec<Id> = live.keys().copied().filter(|i| i.1 != FIRST_FREE).collect();
    ids.sort_unstable();
    for id in ids {
        if let Some(n) = live.remove(&id) {
            emit(id, n, State::Existing);
        }
    }
    (ctx.sink)(out);

    Ok(FsOutcome { alloc: have_extents.then_some(alloc), ..Default::default() })
}
