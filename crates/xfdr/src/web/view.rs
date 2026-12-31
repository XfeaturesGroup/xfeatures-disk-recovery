//! What a page shows of a scan: files in groups, lists of them, and what the
//! user has marked.
//!
//! There may be millions of files, so everything about all of them stays
//! here, and the page asks for the part it draws.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use serde_json::{Value, json};

use xfdr_core::category::{Category, Family};
use xfdr_core::control::now_ms;
use xfdr_core::entry::{Entry, Flags, Kind, NO_VOLUME, Quality};
use xfdr_core::error::{Error, Result};
use xfdr_core::events::{Event, Events, What};
use xfdr_core::filter::{Filter, natural, under};
use xfdr_core::rayon::prelude::*;
use xfdr_core::recover::{FileResult, Outcome};
use xfdr_core::scan::{Scan, Status};

use super::api::{Answer, blocking, compute};
use super::state::{App, ScanSlot};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum By {
    #[default]
    Time,
    Folder,
    Kind,
}

/// Files chosen before, whatever they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Set {
    Marked,
    /// What was marked when the rescue was opened: a group whose mark is
    /// taken off there stays in sight and can be marked again.
    Basket,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Order {
    #[default]
    Natural,
    Deleted,
    Name,
    Folder,
    Size,
    State,
}

/// The place a page is at and the conditions set there.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Query {
    /// How everything found is laid out where no place is given.
    pub by: By,
    pub event: Option<String>,
    pub kind: Option<Family>,
    pub volume: Option<u16>,
    pub dir: Option<String>,

    pub text: String,
    pub only: Option<Family>,
    /// Nothing that is damaged or may be.
    pub whole: bool,
    pub exts: Vec<String>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// Bounds for the time of the last change.
    pub after: Option<i64>,
    pub before: Option<i64>,
    /// Show service files as well…
    pub service: bool,
    /// …and those of which only the name is left.
    pub lost: bool,
    pub set: Option<Set>,

    pub order: Order,
    pub desc: bool,
}

/// Numbers of files, a bit for each.
#[derive(Clone, Default, PartialEq)]
pub struct Bits(Vec<u64>);

impl Bits {
    pub fn has(&self, i: u32) -> bool {
        self.0.get(i as usize / 64).is_some_and(|w| w >> (i % 64) & 1 != 0)
    }

    pub fn put(&mut self, i: u32, on: bool) {
        let w = i as usize / 64;
        if on && w >= self.0.len() {
            self.0.resize(w + 1, 0);
        }
        if let Some(x) = self.0.get_mut(w) {
            if on { *x |= 1 << (i % 64) } else { *x &= !(1 << (i % 64)) }
        }
    }
}

/// What was done with the files of a scan.
#[derive(Default)]
pub struct Desk {
    pub marked: Bits,
    pub rescued: Bits,
    basket: Bits,
    /// Grows with every change, so that nothing is counted twice.
    pub version: u64,
    shape: u64,
    sums: Option<(u64, u64, Sums)>,
}

#[derive(Clone, Copy, Default)]
pub struct Sums {
    pub marked: usize,
    pub bytes: u64,
    pub rescued: usize,
}

impl Desk {
    /// A file described anew under another number keeps its mark.
    fn follow(&mut self, scan: &Scan) {
        let shape = scan.shape();
        if self.shape == shape {
            return;
        }
        self.shape = shape;
        for (old, new) in scan.heirs() {
            for b in [&mut self.marked, &mut self.rescued, &mut self.basket] {
                if b.has(old) {
                    b.put(old, false);
                    b.put(new, true);
                }
            }
        }
        self.version += 1;
    }

    pub fn sums(&mut self, scan: &Scan) -> Sums {
        self.follow(scan);
        let key = (self.version, scan.shape());
        if let Some((v, s, x)) = self.sums
            && (v, s) == key
        {
            return x;
        }
        let mut x = Sums::default();
        for e in scan.entries.read().iter().flat_map(|e| e.iter()) {
            if self.marked.has(e.id) {
                x.marked += 1;
                x.bytes += e.size;
            }
            x.rescued += self.rescued.has(e.id) as usize;
        }
        self.sums = Some((key.0, key.1, x));
        x
    }

    /// What was saved needs no mark any more; what was not keeps it.
    pub fn saved(&mut self, scan: &Scan, results: &[FileResult]) {
        for r in results {
            let id = scan.heir(r.id);
            match r.outcome {
                Outcome::Saved | Outcome::Damaged => {
                    self.rescued.put(id, true);
                    self.marked.put(id, false);
                }
                Outcome::Blank => self.marked.put(id, false),
                Outcome::Skipped | Outcome::Failed => {}
            }
        }
        self.version += 1;
    }

    pub fn fill_basket(&mut self) {
        self.basket = self.marked.clone();
        self.version += 1;
    }
}

struct Group {
    /// The place it opens.
    key: Value,
    count: usize,
    bytes: u64,
    damaged: usize,
    /// Pictures and other files to recognize it by.
    faces: Vec<u32>,
}

/// The answer to one query.
pub struct Listing {
    pub serial: u64,
    query: Query,
    revision: u64,
    version: u64,
    made: Instant,
    cost: Duration,
    timed: bool,
    place: Value,
    /// Everything in the place that meets the conditions, by number.
    pub all: Vec<u32>,
    bytes: u64,
    damaged: usize,
    /// For each of `all`, its group.
    group_of: Vec<u32>,
    groups: Vec<Group>,
    /// How many there would be of each kind without `only`.
    kinds: Vec<(Family, usize)>,
    /// Left out: service files, and those of which nothing is left.
    service: usize,
    lost: usize,
    /// What is shown file by file, in order.
    pub flat: Vec<u32>,
    /// Proportions of pictures in `flat`, see [`shape`].
    shapes: Vec<u8>,
    sections: Vec<(usize, Value)>,
}

/// Formats a browser can draw, or with a small picture inside that it can.
const DRAWN: &[&str] = &["jpg", "jpeg", "jpe", "jfif", "png", "gif", "webp", "bmp", "avif", "ico", "cr2", "cr3", "nef", "nrw", "arw", "dng", "orf", "rw2", "raf", "pef", "srw"];

fn is_picture(e: &Entry) -> bool {
    e.category == Category::Image
        && e.size > 0
        && e.quality > Quality::Lost
        && !e.flags.has(Flags::HEADER_MISMATCH)
        && !e.flags.has(Flags::ENCRYPTED)
        && DRAWN.iter().any(|x| e.ext().eq_ignore_ascii_case(x))
}

/// One byte for the proportions of a picture: `exp((n - 128) / 48)`. Zero is
/// not a picture; unknown proportions are those of most photographs.
fn shape(e: &Entry) -> u8 {
    if !is_picture(e) {
        return 0;
    }
    let r = match e.dims {
        [0, _] | [_, 0] => 1.5,
        [w, h] => f64::from(w) / f64::from(h),
    };
    (128.0 + r.ln() * 48.0).round().clamp(1.0, 255.0) as u8
}

fn volume_json(v: u16) -> Value {
    json!((v != NO_VOLUME).then_some(v))
}

fn event_json(e: &Event) -> Value {
    json!({ "event": e.key(), "what": e.what, "volume": volume_json(e.volume), "dir": e.path, "from": e.from, "to": e.to })
}

pub fn row(e: &Entry) -> Value {
    json!({
        "id": e.id,
        "name": e.name,
        "dir": e.dir,
        "kind": e.kind,
        "state": e.state,
        "size": e.size,
        "created": e.times.created,
        "modified": e.times.modified,
        "accessed": e.times.accessed,
        "deleted": e.times.deleted,
        "quality": e.quality,
        "intact": e.intact,
        "category": e.category,
        "flags": e.flags,
        "volume": volume_json(e.volume),
        "origin": e.origin,
        "offset": e.layout.first_offset(),
        "fragments": e.layout.fragments(),
        "picture": is_picture(e),
        "dims": (e.dims != [0; 2]).then_some(e.dims),
        "service": e.service,
    })
}

enum Place<'a> {
    Everything,
    Event(u32),
    Kind(Family),
    Folder(Option<u16>, &'a str),
    /// An event that is no more.
    Nowhere,
}

/// Nameless and orphaned files go after folders with real names.
fn is_late(dir: &str) -> bool {
    dir.starts_with('$')
}

/// How many leading folders two paths share.
fn shared_depth(a: &str, b: &str) -> usize {
    a.split('/').zip(b.split('/')).take_while(|(x, y)| x == y && !x.is_empty()).count()
}

/// The first `n` folders of a path.
fn ancestor(dir: &str, n: usize) -> &str {
    if n == 0 {
        return "";
    }
    dir.match_indices('/').nth(n - 1).map_or(dir, |(i, _)| &dir[..i])
}

#[derive(Default)]
struct Pass {
    keep: Vec<u32>,
    service: usize,
    lost: usize,
    volumes: BTreeSet<u16>,
    /// Files by the number of leading folders they share with the place.
    depth: Vec<usize>,
}

impl Pass {
    fn join(mut self, mut o: Self) -> Self {
        self.keep.append(&mut o.keep);
        self.service += o.service;
        self.lost += o.lost;
        self.volumes.append(&mut o.volumes);
        if self.depth.len() < o.depth.len() {
            self.depth.resize(o.depth.len(), 0);
        }
        o.depth.iter().enumerate().for_each(|(i, n)| self.depth[i] += n);
        self
    }
}

/// Up to twelve files that tell a group from others: pictures that open, from
/// the beginning to the end of the group, then the rest.
struct Faces {
    pictures: Vec<u32>,
    broken: Vec<u32>,
    others: Vec<u32>,
}

const FACES: usize = 12;

impl Faces {
    fn add(&mut self, id: u32, e: &Entry) {
        if is_picture(e) {
            if e.quality >= Quality::Good {
                self.pictures.push(id);
            } else if self.broken.len() < FACES {
                self.broken.push(id);
            }
        } else if self.others.len() < FACES {
            self.others.push(id);
        }
    }

    fn choose(self) -> Vec<u32> {
        let n = self.pictures.len();
        let k = n.min(FACES);
        let spread = (0..k).map(|i| self.pictures[i * n / k]);
        spread.chain(self.broken).chain(self.others).take(FACES).collect()
    }
}

struct Draft<'a> {
    /// Its place among the others, except for folders.
    rank: usize,
    key: Option<Value>,
    /// The deepest folder that holds everything in the group.
    common: Option<&'a str>,
    volume: u16,
    group: Group,
    faces: Faces,
}

impl Draft<'_> {
    fn new(rank: usize, volume: u16, key: Option<Value>) -> Self {
        Self {
            rank,
            key,
            common: None,
            volume,
            group: Group { key: Value::Null, count: 0, bytes: 0, damaged: 0, faces: Vec::new() },
            faces: Faces { pictures: Vec::new(), broken: Vec::new(), others: Vec::new() },
        }
    }
}

fn build(q: &Query, entries: &[Entry], events: &Events, set: Option<&Bits>) -> Listing {
    let filter =
        Filter { text: q.text.clone(), exts: q.exts.clone(), min_size: q.min_size, max_size: q.max_size, min_quality: q.whole.then_some(Quality::Good), ..Default::default() };
    let matcher = filter.matcher();
    let place = match (&q.event, q.kind) {
        (Some(k), _) => events.find(k).map_or(Place::Nowhere, Place::Event),
        (_, Some(k)) => Place::Kind(k),
        _ if q.dir.is_some() || q.volume.is_some() || q.by == By::Folder => Place::Folder(q.volume, q.dir.as_deref().unwrap_or("")),
        _ => Place::Everything,
    };
    let changed = |e: &Entry| {
        let t = e.times.modified.or(e.times.created);
        q.after.is_none_or(|a| t.is_some_and(|t| t >= a)) && q.before.is_none_or(|b| t.is_some_and(|t| t <= b))
    };
    let pass = entries
        .par_iter()
        .enumerate()
        .fold(Pass::default, |mut p, (i, e)| {
            if set.is_some_and(|s| !s.has(e.id)) || !matcher.matches(e) || !changed(e) {
                return p;
            }
            // Chosen files are shown whatever they are.
            let service = e.service && !q.service && set.is_none();
            let lost = e.quality == Quality::Lost && !q.lost && set.is_none();
            let inside = match place {
                Place::Everything => true,
                Place::Event(n) => events.of[i] == n,
                Place::Kind(k) => Family::of(e.category) == k,
                Place::Nowhere => false,
                Place::Folder(volume, dir) => {
                    let here = volume.is_none_or(|v| v == e.volume);
                    if !service && !lost {
                        if !p.volumes.contains(&e.volume) {
                            p.volumes.insert(e.volume);
                        }
                        if here && !dir.is_empty() {
                            let d = shared_depth(dir, &e.dir);
                            if p.depth.len() <= d {
                                p.depth.resize(d + 1, 0);
                            }
                            p.depth[d] += 1;
                        }
                    }
                    here && under(&e.dir, dir)
                }
            };
            match (inside, service, lost) {
                (false, ..) => {}
                (_, true, _) => p.service += 1,
                (_, _, true) => p.lost += 1,
                _ => p.keep.push(i as u32),
            }
            p
        })
        .reduce(Pass::default, Pass::join);

    let mut kinds = [0usize; Family::ALL.len()];
    pass.keep.iter().for_each(|&i| kinds[Family::of(entries[i as usize].category) as usize] += 1);
    let mut all = pass.keep;
    if let Some(k) = q.only {
        all.retain(|&i| Family::of(entries[i as usize].category) == k);
    }

    // Groups.
    let asked = !q.text.trim().is_empty();
    let mut drafts: Vec<Draft> = Vec::new();
    let mut group_of = vec![u32::MAX; all.len()];
    // Many volumes come before folders.
    let volumes = matches!(place, Place::Folder(None, "")) && pass.volumes.len() > 1;
    if !asked {
        let mut numbers: HashMap<(u16, &str), u32> = HashMap::new();
        let mut by_event: Vec<u32> = if matches!(place, Place::Everything) && q.by == By::Time { vec![u32::MAX; events.list.len()] } else { Vec::new() };
        let mut by_kind = [u32::MAX; Family::ALL.len()];
        for (n, &i) in all.iter().enumerate() {
            let e = &entries[i as usize];
            let next = drafts.len() as u32;
            let g = match place {
                Place::Everything if q.by == By::Kind => {
                    let f = Family::of(e.category);
                    if by_kind[f as usize] == u32::MAX {
                        by_kind[f as usize] = next;
                        drafts.push(Draft::new(f as usize, NO_VOLUME, Some(json!({ "kind": f }))));
                    }
                    by_kind[f as usize]
                }
                Place::Everything => {
                    let k = events.of[i as usize] as usize;
                    if by_event[k] == u32::MAX {
                        by_event[k] = next;
                        drafts.push(Draft::new(k, NO_VOLUME, Some(event_json(&events.list[k]))));
                    }
                    by_event[k]
                }
                Place::Folder(_, dir) => {
                    let name = if volumes {
                        ""
                    } else {
                        let rest = e.dir[dir.len()..].trim_start_matches('/');
                        if rest.is_empty() {
                            continue;
                        }
                        let end = e.dir.len() - rest.len() + rest.find('/').unwrap_or(rest.len());
                        &e.dir[..end]
                    };
                    *numbers.entry((e.volume, name)).or_insert_with(|| {
                        drafts.push(Draft::new(e.volume.into(), e.volume, volumes.then(|| json!({ "volume": volume_json(e.volume), "dir": "" }))));
                        next
                    })
                }
                _ => continue,
            };
            group_of[n] = g;
            let d = &mut drafts[g as usize];
            d.group.count += 1;
            d.group.bytes += e.size;
            d.group.damaged += (e.quality < Quality::Good) as usize;
            d.faces.add(e.id, e);
            if d.key.is_none() {
                d.common = Some(d.common.map_or(&*e.dir, |c| ancestor(c, shared_depth(c, &e.dir))));
            }
        }
    }
    // A chain of folders with nothing else in them is shown as one.
    let mut order: Vec<u32> = (0..drafts.len() as u32).collect();
    if matches!(place, Place::Folder(..)) && !volumes {
        let name = |g: u32| drafts[g as usize].common.unwrap_or("");
        order.sort_by(|&a, &b| is_late(name(a)).cmp(&is_late(name(b))).then_with(|| natural(name(a), name(b))).then(a.cmp(&b)));
    } else {
        order.sort_by_key(|&g| drafts[g as usize].rank);
    }
    let mut place_of = vec![0u32; order.len()];
    order.iter().enumerate().for_each(|(i, &g)| place_of[g as usize] = i as u32);
    group_of.iter_mut().filter(|g| **g != u32::MAX).for_each(|g| *g = place_of[*g as usize]);
    let mut drafts: Vec<Option<Draft>> = drafts.into_iter().map(Some).collect();
    let groups: Vec<Group> = order
        .iter()
        .filter_map(|&g| drafts[g as usize].take())
        .map(|d| Group { key: d.key.unwrap_or_else(|| json!({ "volume": volume_json(d.volume), "dir": d.common.unwrap_or("") })), faces: d.faces.choose(), ..d.group })
        .collect();

    // The list, file by file.
    let mut flat: Vec<u32> = match place {
        Place::Folder(_, dir) if !asked => {
            if volumes {
                Vec::new()
            } else {
                all.iter().copied().filter(|&i| *entries[i as usize].dir == *dir).collect()
            }
        }
        Place::Everything if !asked => Vec::new(),
        _ => all.clone(),
    };
    let timed = events.timed();
    sort(q, entries, events, timed, &mut flat);
    let mut sections = Vec::new();
    let several = match place {
        Place::Event(_) | Place::Nowhere => false,
        Place::Folder(..) => timed || asked,
        _ => true,
    };
    if q.order == Order::Natural && !q.desc && several {
        let mut last = None;
        for (n, &i) in flat.iter().enumerate() {
            let e = &entries[i as usize];
            let part = if timed { (events.of[i as usize], "") } else { (e.volume.into(), &*e.dir) };
            if last != Some(part) {
                last = Some(part);
                sections.push((n, if timed { event_json(&events.list[part.0 as usize]) } else { json!({ "volume": volume_json(e.volume), "dir": e.dir }) }));
            }
        }
        // One heading says nothing, thousands only get in the way.
        if sections.len() < 2 || sections.len() > 2000 || sections.len() * 2 > flat.len() + 8 {
            sections.clear();
        }
    }

    let place = match place {
        Place::Everything => Value::Null,
        Place::Nowhere => json!({ "gone": true }),
        Place::Event(n) => event_json(&events.list[n as usize]),
        Place::Kind(k) => json!({ "kind": k }),
        Place::Folder(volume, dir) => {
            // One level up is the nearest folder with something else in it.
            let depth = dir.split('/').filter(|c| !c.is_empty()).count();
            let here = pass.depth.get(depth).copied().unwrap_or(0);
            let up = (0..depth).rev().find(|&k| pass.depth.iter().skip(k).sum::<usize>() > here).map(|k| ancestor(dir, k));
            let up = match up {
                Some(d) if !d.is_empty() => json!({ "volume": volume, "dir": d }),
                _ if !dir.is_empty() && pass.volumes.len() > 1 => json!({ "volume": volume, "dir": "" }),
                _ => Value::Null,
            };
            json!({ "volume": volume, "dir": dir, "up": up })
        }
    };
    let ids = |v: &[u32]| v.iter().map(|&i| entries[i as usize].id).collect::<Vec<_>>();
    Listing {
        serial: 0,
        query: q.clone(),
        revision: 0,
        version: 0,
        made: Instant::now(),
        cost: Duration::ZERO,
        timed,
        place,
        bytes: all.iter().map(|&i| entries[i as usize].size).sum(),
        damaged: all.iter().filter(|&&i| entries[i as usize].quality < Quality::Good).count(),
        all: ids(&all),
        group_of,
        groups,
        kinds: Family::ALL.into_iter().zip(kinds).filter(|k| k.1 > 0).collect(),
        service: pass.service,
        lost: pass.lost,
        shapes: flat.iter().map(|&i| shape(&entries[i as usize])).collect(),
        flat: ids(&flat),
        sections,
    }
}

fn sort(q: &Query, entries: &[Entry], events: &Events, timed: bool, flat: &mut [u32]) {
    let e = |i: u32| &entries[i as usize];
    let names = |a: u32, b: u32| natural(&e(a).name, &e(b).name).then(a.cmp(&b));
    let folders = |a: u32, b: u32| natural(&e(a).dir, &e(b).dir).then_with(|| names(a, b));
    match q.order {
        Order::Natural => {
            // Folders are compared once, not for every two files in them.
            let mut dirs: Vec<&str> = flat.iter().map(|&i| &*e(i).dir).collect::<std::collections::HashSet<_>>().into_iter().collect();
            dirs.par_sort_by(|a, b| is_late(a).cmp(&is_late(b)).then_with(|| natural(a, b)));
            let rank: HashMap<&str, u32> = dirs.iter().enumerate().map(|(i, d)| (*d, i as u32)).collect();
            let key = |i: u32| {
                let x = e(i);
                let event = events.of[i as usize];
                let by_time = timed && events.list[event as usize].what == What::Loose;
                let part = if timed { event } else { 0 };
                let dir = if by_time || timed && events.list[event as usize].what == What::Nameless { 0 } else { rank[&*x.dir] };
                (part, if timed { 0 } else { dir }, !is_picture(x), if by_time { -x.times.deleted.unwrap_or(0) } else { 0 }, dir)
            };
            let mut v: Vec<_> = flat.par_iter().map(|&i| (key(i), i)).collect();
            v.par_sort_by(|a, b| a.0.cmp(&b.0).then_with(|| names(a.1, b.1)));
            flat.iter_mut().zip(v).for_each(|(x, y)| *x = y.1);
        }
        Order::Deleted => flat.par_sort_by(|&a, &b| e(b).times.deleted.cmp(&e(a).times.deleted).then_with(|| names(a, b))),
        Order::Name => flat.par_sort_by(|&a, &b| names(a, b)),
        Order::Folder => flat.par_sort_by(|&a, &b| folders(a, b)),
        Order::Size => flat.par_sort_by(|&a, &b| e(b).size.cmp(&e(a).size).then_with(|| names(a, b))),
        Order::State => flat.par_sort_by(|&a, &b| (e(a).quality.min(Quality::Good), e(a).intact).cmp(&(e(b).quality.min(Quality::Good), e(b).intact)).then_with(|| names(a, b))),
    }
    if q.desc {
        flat.reverse();
    }
}

/// While a scan runs, its list grows every moment. An answer is good for a
/// while, longer if it took long to find.
pub fn is_fresh(made: Instant, cost: Duration, running: bool) -> bool {
    running && made.elapsed() < (cost * 10).max(Duration::from_millis(900))
}

/// The files of a query. `serial` asks for the very answer that was given
/// before, as long as it is remembered.
pub fn listing(slot: &ScanSlot, q: &Query, serial: Option<u64>) -> Result<Arc<Listing>> {
    let scan = slot.scan();
    let lock = |_| Error::Internal("lock".into());
    let mut views = slot.views.lock().map_err(|_| Error::Internal("lock".into()))?;
    let running = scan.status() == Status::Running;
    let (version, set) = {
        let mut d = slot.desk.lock().map_err(|_| Error::Internal("lock".into()))?;
        d.follow(&scan);
        match q.set {
            None => (0, None),
            Some(Set::Marked) => (d.version, Some(d.marked.clone())),
            Some(Set::Basket) => (d.version, Some(d.basket.clone())),
        }
    };
    let revision = scan.revision();
    let known = views.iter().position(|v| {
        v.query == *q
            && (serial == Some(v.serial) || v.version == version && (v.revision == revision || serial.is_none() && !v.all.is_empty() && is_fresh(v.made, v.cost, running)))
    });
    if let Some(i) = known {
        let v = views.remove(i);
        views.push(v.clone());
        return Ok(v);
    }
    let started = Instant::now();
    let mut events = slot.events.lock().map_err(|_| Error::Internal("lock".into()))?;
    let e = scan.entries.read().map_err(lock)?;
    let shape = scan.shape();
    if events.0 != Some(shape) || !events.1.extend(&e) {
        *events = (Some(shape), compute(|| Events::new(&e, now_ms())));
    }
    let mut l = compute(|| build(q, &e, &events.1, set.as_ref()));
    drop(e);
    drop(events);
    l.serial = slot.next_serial();
    (l.revision, l.version, l.cost) = (revision, version, started.elapsed());
    let l = Arc::new(l);
    if views.len() >= 6 {
        views.remove(0);
    }
    views.push(l.clone());
    Ok(l)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Look {
    #[serde(default)]
    query: Query,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: usize,
    /// The answer this one continues.
    serial: Option<u64>,
    /// A file whose place in the list is wanted.
    seek: Option<u32>,
}

/// Groups and totals of a place.
pub async fn view(State(app): State<Arc<App>>, Path(id): Path<u32>, Json(q): Json<Look>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        let l = listing(&slot, &q.query, q.serial)?;
        let scan = slot.scan();
        let mut desk = slot.desk.lock().map_err(|_| Error::Internal("lock".into()))?;
        desk.follow(&scan);
        let mut own = vec![(0usize, 0usize); l.groups.len()];
        let (mut marked, mut rescued) = (0, 0);
        let e = scan.entries.read().map_err(|_| Error::Internal("lock".into()))?;
        for (&id, &g) in l.all.iter().zip(&l.group_of) {
            let (m, r) = (desk.marked.has(id), desk.rescued.has(id));
            if let Some(x) = own.get_mut(g as usize) {
                x.0 += m as usize;
                x.1 += r as usize;
            }
            marked += m as usize;
            rescued += r as usize;
        }
        let face = |&id: &u32| {
            Scan::by_id(&e, scan.heir(id))
                .map(|e| json!({ "id": e.id, "name": e.name, "picture": is_picture(e), "dims": (e.dims != [0; 2]).then_some(e.dims), "quality": e.quality, "intact": e.intact }))
        };
        let groups: Vec<Value> = l
            .groups
            .iter()
            .zip(&own)
            .skip(q.offset)
            .take(q.limit.min(500))
            .map(|(g, own)| {
                let mut v = g.key.clone();
                if let Value::Object(o) = &mut v {
                    o.insert("count".into(), json!(g.count));
                    o.insert("bytes".into(), json!(g.bytes));
                    o.insert("damaged".into(), json!(g.damaged));
                    o.insert("marked".into(), json!(own.0));
                    o.insert("rescued".into(), json!(own.1));
                    o.insert("faces".into(), g.faces.iter().filter_map(face).collect());
                }
                v
            })
            .collect();
        Ok(Json(json!({
            "serial": l.serial,
            "version": desk.version,
            "timed": l.timed,
            "place": l.place,
            "groups": groups,
            "groupsTotal": l.groups.len(),
            "count": l.all.len(),
            "bytes": l.bytes,
            "damaged": l.damaged,
            "marked": marked,
            "rescued": rescued,
            "kinds": l.kinds,
            "files": l.flat.len(),
            "pictures": l.shapes.iter().filter(|s| **s > 0).count(),
            "hidden": { "service": l.service, "lost": l.lost },
            "position": q.seek.and_then(|id| { let id = scan.heir(id); l.flat.iter().position(|&x| x == id) }),
        })))
    })
    .await
}

/// Proportions of all pictures of the list and its headings: enough to lay
/// out a wall of any length at once.
pub async fn wall(State(app): State<Arc<App>>, Path(id): Path<u32>, Json(q): Json<Look>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        let l = listing(&slot, &q.query, q.serial)?;
        let ends = l.sections.iter().skip(1).map(|s| s.0).chain([l.flat.len()]);
        let sections: Vec<Value> = l
            .sections
            .iter()
            .zip(ends)
            .map(|((at, key), end)| {
                let mut v = key.clone();
                if let Value::Object(o) = &mut v {
                    o.insert("at".into(), json!(at));
                    o.insert("count".into(), json!(end - at));
                }
                v
            })
            .collect();
        Ok(Json(json!({ "serial": l.serial, "shapes": xfdr_core::bytes::hex(&l.shapes), "sections": sections })))
    })
    .await
}

/// A part of the list.
pub async fn rows(State(app): State<Arc<App>>, Path(id): Path<u32>, Json(q): Json<Look>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        let l = listing(&slot, &q.query, q.serial)?;
        let scan = slot.scan();
        let desk = slot.desk.lock().map_err(|_| Error::Internal("lock".into()))?;
        let e = scan.entries.read().map_err(|_| Error::Internal("lock".into()))?;
        let rows: Vec<Value> = l
            .flat
            .iter()
            .skip(q.offset)
            .take(q.limit.min(1000))
            .map(|&id| {
                // A better description may have come since.
                Scan::by_id(&e, scan.heir(id)).map_or(Value::Null, |e| {
                    let mut v = row(e);
                    v["marked"] = json!(desk.marked.has(e.id));
                    v["rescued"] = json!(desk.rescued.has(e.id));
                    v
                })
            })
            .collect();
        Ok(Json(json!({ "serial": l.serial, "version": desk.version, "rows": rows })))
    })
    .await
}

#[derive(Deserialize)]
pub struct Mark {
    on: bool,
    /// These files…
    #[serde(default)]
    ids: Vec<u32>,
    /// …or everything a query finds…
    query: Option<Query>,
    /// …or only from one file of its list to another.
    range: Option<[u32; 2]>,
    serial: Option<u64>,
    /// Take off all marks, wherever they are.
    #[serde(default)]
    clear: bool,
}

pub async fn marks(State(app): State<Arc<App>>, Path(id): Path<u32>, Json(q): Json<Mark>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        let scan = slot.scan();
        let ids: Vec<u32> = match (&q.query, q.range) {
            (Some(x), None) => listing(&slot, x, q.serial)?.all.clone(),
            (Some(x), Some([a, b])) => {
                let l = listing(&slot, x, q.serial)?;
                let at = |id: u32| l.flat.iter().position(|&x| x == id);
                match (at(a), at(b)) {
                    (Some(a), Some(b)) => l.flat[a.min(b)..=a.max(b)].to_vec(),
                    _ => return Err(Error::NotFound("the files of the range".into())),
                }
            }
            _ => q.ids,
        };
        let mut desk = slot.desk.lock().map_err(|_| Error::Internal("lock".into()))?;
        desk.follow(&scan);
        if q.clear {
            desk.marked = Bits::default();
        }
        {
            let e = scan.entries.read().map_err(|_| Error::Internal("lock".into()))?;
            for id in ids {
                let id = scan.heir(id);
                if Scan::by_id(&e, id).is_some_and(|e| e.kind != Kind::Directory) {
                    desk.marked.put(id, q.on);
                }
            }
        }
        desk.version += 1;
        let s = desk.sums(&scan);
        Ok(Json(json!({ "version": desk.version, "marked": s.marked, "bytes": s.bytes, "rescued": s.rescued })))
    })
    .await
}

/// Remembers what is marked now as the contents of the rescue.
pub async fn basket(State(app): State<Arc<App>>, Path(id): Path<u32>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        slot.desk.lock().map_err(|_| Error::Internal("lock".into()))?.fill_basket();
        Ok(Json(json!({ "ok": true })))
    })
    .await
}
