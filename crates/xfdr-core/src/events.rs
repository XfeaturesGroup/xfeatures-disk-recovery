//! What happened to the files.
//!
//! People do not remember names, they remember that yesterday they emptied
//! the bin or deleted a folder. Files that went together are put together
//! here: by the time of deletion where the file system keeps it, by the
//! folder that is gone, by the volume that disappeared.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use chrono::{Datelike, Days, Local, NaiveDate, TimeZone};
use serde::Serialize;

use crate::entry::{Entry, Flags, Kind, NO_VOLUME, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum What {
    /// The bin was emptied.
    Emptied,
    /// Still in the bin.
    InBin,
    /// Was in the bin; when it left it is not known.
    FromBin,
    /// A folder deleted with everything in it.
    Folder,
    /// Many files or folders at once out of a folder that stayed.
    Part,
    /// Deleted one by one, put together by day, month or year.
    Loose,
    /// From a volume that is no more.
    Volume,
    /// Found by content.
    Nameless,
    /// Not deleted at all: listed when asked for.
    Living,
}

impl What {
    const ALL: [What; 9] = [What::Emptied, What::InBin, What::FromBin, What::Folder, What::Part, What::Loose, What::Volume, What::Nameless, What::Living];

    fn name(self) -> &'static str {
        match self {
            What::Emptied => "emptied",
            What::InBin => "bin",
            What::FromBin => "from",
            What::Folder => "folder",
            What::Part => "part",
            What::Loose => "loose",
            What::Volume => "volume",
            What::Nameless => "nameless",
            What::Living => "living",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub what: What,
    /// [`NO_VOLUME`] where it does not matter.
    pub volume: u16,
    /// The folder, of those that have one.
    pub path: Arc<str>,
    /// When the first and the last of its files went.
    pub from: Option<i64>,
    pub to: Option<i64>,
}

impl Event {
    /// A name for it that lives longer than its number: while a scan runs,
    /// events move, grow and join.
    pub fn key(&self) -> String {
        format!("{}-{}-{}-{:x}", self.what.name(), self.volume, self.to.unwrap_or(0).max(0), short_hash(&self.path))
    }

    /// Later first; without a time, by certainty.
    fn order(&self) -> (u8, i64) {
        match self.what {
            What::Volume => (2, 0),
            What::Nameless => (3, 0),
            What::Living => (4, 0),
            _ => self.to.map_or((1, 0), |t| (0, -t)),
        }
    }
}

fn short_hash(s: &str) -> u32 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish() as u32
}

#[derive(Clone, Debug, Default)]
pub struct Events {
    pub list: Vec<Event>,
    /// For every entry, by its place in the list, the number of its event.
    pub of: Vec<u32>,
}

const MINUTE: i64 = 60_000;
/// Files deleted by one act follow each other without a pause. A folder may be
/// large and the disk slow, so there the pause may be longer.
const PAUSE: i64 = 2 * MINUTE;
const FOLDER_PAUSE: i64 = 10 * MINUTE;
/// Fewer files out of a living folder are just separate files.
const MANY: usize = 5;
/// Up to so many folders deleted together each get a line of their own.
const MANY_FOLDERS: usize = 8;
/// A folder without a name is worth a line of its own from this size on.
const MANY_ORPHANS: usize = 20;

type Timed = (i64, u32);

struct Folder {
    volume: u16,
    path: Arc<str>,
    orphan: bool,
    /// When the folder itself went.
    own: Option<i64>,
    timed: Vec<Timed>,
    /// Of unknown time.
    rest: Vec<u32>,
}

/// A folder and all that went with it.
struct Whole {
    volume: u16,
    path: Arc<str>,
    at: Option<i64>,
    members: Vec<u32>,
}

/// The deleted folders of a volume, and when they went.
type Gone = HashMap<String, Option<i64>>;

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |x| x.0)
}

/// Splits by pauses longer than `pause`.
fn bursts(v: &mut [Timed], pause: i64) -> impl Iterator<Item = &[Timed]> {
    v.sort_unstable();
    v.chunk_by(move |a, b| b.0 - a.0 <= pause)
}

/// The first moments of the last seven days, twelve months, and of all years
/// before, oldest first.
fn calendar(now: i64) -> Vec<i64> {
    let today = Local.timestamp_millis_opt(now).earliest().map_or(NaiveDate::default(), |t| t.date_naive());
    let days = (0..7).filter_map(|n| today.checked_sub_days(Days::new(n)));
    let month = |n: i32| {
        let m = today.year() * 12 + today.month0() as i32 - n;
        NaiveDate::from_ymd_opt(m.div_euclid(12), m.rem_euclid(12) as u32 + 1, 1)
    };
    let last = month(11).map_or(1970, |d| d.year());
    let years = (1970..=last).filter_map(|y| NaiveDate::from_ymd_opt(y, 1, 1));
    let start = |d: NaiveDate| {
        // Where clocks change at midnight, the day begins an hour later.
        let t = d.and_hms_opt(0, 0, 0)?;
        Local.from_local_datetime(&t).earliest().or_else(|| Local.from_local_datetime(&(t + chrono::Duration::hours(1))).earliest())
    };
    let mut v: Vec<i64> = days.chain((0..12).filter_map(month)).chain(years).filter_map(start).map(|t| t.timestamp_millis()).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// The topmost of the deleted folders around `dir`, itself included.
fn top_of<'a>(gone: Option<&Gone>, dir: &'a str) -> Option<&'a str> {
    let gone = gone?;
    let (mut cur, mut top) = (dir, None);
    while !cur.is_empty() && gone.contains_key(cur) {
        top = Some(cur);
        cur = parent(cur);
    }
    top
}

/// The topmost folder on the way from `dir` up to `root` that went between
/// `a` and `z`.
fn top_within<'a>(gone: &Gone, dir: &'a str, root: &str, a: i64, z: i64) -> Option<&'a str> {
    let (mut cur, mut top) = (dir, None);
    while cur.len() > root.len() {
        if gone.get(cur).copied().flatten().is_some_and(|t| (a..=z).contains(&t)) {
            top = Some(cur);
        }
        cur = parent(cur);
    }
    top
}

/// `$Orphans/folder-12-3/a/b` → `$Orphans/folder-12-3`.
fn orphan_of(dir: &str) -> Option<&str> {
    let rest = dir.strip_prefix(crate::fs::ORPHANS)?.strip_prefix('/')?;
    let n = rest.find('/').unwrap_or(rest.len());
    Some(&dir[..dir.len() - rest.len() + n])
}

impl Events {
    pub fn new(entries: &[Entry], now: i64) -> Self {
        let mut s = Self { list: Vec::new(), of: vec![0; entries.len()] };
        let mut gone: HashMap<u16, Gone> = HashMap::new();
        for e in entries.iter().filter(|e| e.kind == Kind::Directory && e.state == State::Deleted) {
            let t = gone.entry(e.volume).or_default().entry(e.path()).or_default();
            *t = (*t).max(e.times.deleted);
        }

        let mut folders: Vec<Folder> = Vec::new();
        let mut numbers: HashMap<(u16, Arc<str>), usize> = HashMap::new();
        // Files of one folder share its name in memory, so the way up is
        // walked once for each.
        let mut known: HashMap<(u16, *const u8), Option<usize>> = HashMap::new();
        let mut number = |volume: u16, path: &str, orphan: bool| {
            let path: Arc<str> = path.into();
            *numbers.entry((volume, path.clone())).or_insert_with(|| {
                folders.push(Folder { volume, path, orphan, own: None, timed: Vec::new(), rest: Vec::new() });
                folders.len() - 1
            })
        };
        let mut place: Vec<(usize, u32)> = Vec::new();
        let (mut emptied, mut single): (Vec<Timed>, Vec<u32>) = Default::default();
        let mut sets: HashMap<(What, u16), Vec<u32>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            let i = i as u32;
            match e.state {
                State::Existing => sets.entry((What::Living, NO_VOLUME)).or_default().push(i),
                State::Carved => sets.entry((What::Nameless, NO_VOLUME)).or_default().push(i),
                State::Lost => sets.entry((What::Volume, e.volume)).or_default().push(i),
                State::Recycled => sets.entry((What::InBin, NO_VOLUME)).or_default().push(i),
                State::Deleted if e.flags.has(Flags::IN_BIN) => match e.times.deleted.filter(|_| !e.flags.has(Flags::BIN_TIME)) {
                    Some(t) => emptied.push((t, i)),
                    None => sets.entry((What::FromBin, NO_VOLUME)).or_default().push(i),
                },
                State::Deleted => {
                    let up = *known.entry((e.volume, e.dir.as_ptr())).or_insert_with(|| match orphan_of(&e.dir) {
                        Some(p) => Some(number(e.volume, p, true)),
                        None => top_of(gone.get(&e.volume), &e.dir).map(|p| number(e.volume, p, false)),
                    });
                    match up {
                        Some(n) => place.push((n, i)),
                        None if e.kind == Kind::Directory => place.push((number(e.volume, &e.path(), false), i)),
                        None => single.push(i),
                    }
                }
            }
        }
        for (n, i) in place {
            let (e, f) = (&entries[i as usize], &mut folders[n]);
            if e.kind == Kind::Directory && e.path() == *f.path {
                f.own = f.own.max(e.times.deleted);
            }
            match e.times.deleted {
                Some(t) => f.timed.push((t, i)),
                None => f.rest.push(i),
            }
        }

        for v in bursts(&mut emptied, PAUSE) {
            s.add(What::Emptied, NO_VOLUME, "".into(), entries, v.iter().map(|x| x.1));
        }
        let mut whole: Vec<Whole> = Vec::new();
        for f in &mut folders {
            if f.orphan && f.timed.len() + f.rest.len() < MANY_ORPHANS {
                single.extend(f.timed.iter().map(|x| x.1).chain(f.rest.iter().copied()));
                continue;
            }
            // What was deleted out of the folder earlier is another story, and
            // there may have been whole folders in it.
            let own = f.own;
            let mut last: &[Timed] = &[];
            let mut inner: HashMap<(usize, &str), Whole> = HashMap::new();
            for (n, p) in bursts(&mut f.timed, FOLDER_PAUSE).enumerate() {
                let its = own.is_none_or(|t| p[0].0 <= t);
                let old = if its { std::mem::replace(&mut last, p) } else { p };
                let (Some(&(a, _)), Some(&(z, _))) = (old.first(), old.last()) else { continue };
                let mut known: HashMap<*const u8, Option<&str>> = HashMap::new();
                for &(t, i) in old {
                    let e = &entries[i as usize];
                    let here = gone.get(&f.volume).and_then(|g| {
                        let up = *known.entry(e.dir.as_ptr()).or_insert_with(|| top_within(g, &e.dir, &f.path, a, z));
                        up.or_else(|| g.get_key_value(&e.path()).filter(|_| e.kind == Kind::Directory).map(|x| x.0.as_str()))
                    });
                    let Some(path) = here else {
                        single.push(i);
                        continue;
                    };
                    let w = inner.entry((n, path)).or_insert_with(|| Whole { volume: f.volume, path: path.into(), at: None, members: Vec::new() });
                    w.at = w.at.max(Some(t));
                    w.members.push(i);
                }
            }
            whole.extend(inner.into_values());
            let members: Vec<u32> = last.iter().map(|x| x.1).chain(f.rest.iter().copied()).collect();
            if !members.is_empty() {
                whole.push(Whole { volume: f.volume, path: f.path.clone(), at: last.last().map(|x| x.0), members });
            }
        }

        // Neighbours that went at once: files, and folders numbered after them.
        let files = entries.len() as u32;
        type When = (Option<i64>, u32);
        let mut near: HashMap<(u16, &str), Vec<When>> = HashMap::new();
        let mut loose: HashMap<usize, Vec<u32>> = HashMap::new();
        for i in single {
            let e = &entries[i as usize];
            match e.times.deleted {
                Some(_) => near.entry((e.volume, &e.dir)).or_default().push((e.times.deleted, i)),
                None => loose.entry(0).or_default().push(i),
            }
        }
        for (n, w) in whole.iter().enumerate() {
            if orphan_of(&w.path).is_some() {
                s.add(What::Folder, w.volume, w.path.clone(), entries, w.members.iter().copied());
            } else {
                near.entry((w.volume, parent(&w.path))).or_default().push((w.at, files + n as u32));
            }
        }
        let calendar = calendar(now);
        for ((volume, dir), mut v) in near {
            v.sort_unstable();
            for b in v.chunk_by(|a, b| b.0.zip(a.0).map_or(b.0 == a.0, |(b, a)| b - a <= PAUSE)) {
                let folders = b.iter().filter(|x| x.1 >= files).count();
                if b.len() - folders >= MANY || folders > MANY_FOLDERS {
                    let its = |i: u32| if i < files { vec![i] } else { whole[(i - files) as usize].members.clone() };
                    s.add(What::Part, volume, dir.into(), entries, b.iter().flat_map(|x| its(x.1)));
                    continue;
                }
                for &(t, i) in b {
                    if i < files {
                        loose.entry(calendar.partition_point(|&d| Some(d) <= t).max(1)).or_default().push(i);
                    } else {
                        let w = &whole[(i - files) as usize];
                        s.add(What::Folder, w.volume, w.path.clone(), entries, w.members.iter().copied());
                    }
                }
            }
        }
        for v in loose.into_values() {
            s.add(What::Loose, NO_VOLUME, "".into(), entries, v.into_iter());
        }
        for ((what, volume), v) in sets {
            s.add(what, volume, "".into(), entries, v.into_iter());
        }
        s.arrange();
        s
    }

    fn add(&mut self, what: What, volume: u16, path: Arc<str>, entries: &[Entry], members: impl Iterator<Item = u32>) {
        let n = self.list.len() as u32;
        let mut e = Event { what, volume, path, from: None, to: None };
        for i in members {
            self.of[i as usize] = n;
            if !matches!(what, What::Volume | What::Nameless | What::Living)
                && let Some(t) = entries[i as usize].times.deleted
            {
                e.from = Some(e.from.map_or(t, |x| x.min(t)));
                e.to = e.to.max(Some(t));
            }
        }
        self.list.push(e);
    }

    fn arrange(&mut self) {
        let mut order: Vec<u32> = (0..self.list.len() as u32).collect();
        order.sort_by(|&a, &b| {
            let (a, b) = (&self.list[a as usize], &self.list[b as usize]);
            a.order().cmp(&b.order()).then_with(|| (a.what as u8, a.volume, &a.path).cmp(&(b.what as u8, b.volume, &b.path)))
        });
        let mut new = vec![0; order.len()];
        for (i, &o) in order.iter().enumerate() {
            new[o as usize] = i as u32;
        }
        self.of.iter_mut().for_each(|n| *n = new[*n as usize]);
        self.list = order.iter().map(|&o| self.list[o as usize].clone()).collect();
    }

    /// Takes in what was added at the end of the list since. Only files found
    /// by content fit in so easily; `false` — everything has to be done anew.
    pub fn extend(&mut self, entries: &[Entry]) -> bool {
        let Some(new) = entries.get(self.of.len()..) else { return false };
        if new.iter().any(|e| e.state != State::Carved) {
            return false;
        }
        if new.is_empty() {
            return true;
        }
        let n = match self.list.iter().rposition(|e| e.what == What::Nameless) {
            Some(n) => n,
            // Its place would be before them.
            None if self.list.last().is_some_and(|e| e.what == What::Living) => return false,
            None => {
                self.list.push(Event { what: What::Nameless, volume: NO_VOLUME, path: "".into(), from: None, to: None });
                self.list.len() - 1
            }
        };
        self.of.resize(entries.len(), n as u32);
        true
    }

    /// The event a key speaks of, or what became of it.
    pub fn find(&self, key: &str) -> Option<u32> {
        let parts: Vec<&str> = key.split('-').collect();
        let &[what, volume, time, path] = parts.as_slice() else { return None };
        let what = What::ALL.into_iter().find(|w| w.name() == what)?;
        let (volume, time, path) = (volume.parse::<u16>().ok()?, time.parse::<i64>().ok()?, u32::from_str_radix(path, 16).ok()?);
        let far = |e: &Event| match (e.from, e.to) {
            (Some(a), _) if time < a => a - time,
            (_, Some(b)) if time > b => time - b,
            (None, None) => time,
            _ => 0,
        };
        let same = |e: &Event| e.what == what && e.volume == volume && short_hash(&e.path) == path;
        self.list.iter().enumerate().filter(|(_, e)| same(e)).min_by_key(|(_, e)| far(e)).map(|(i, _)| i as u32)
    }

    /// Whether any deletion has a time.
    pub fn timed(&self) -> bool {
        self.list.iter().any(|e| e.to.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 60 * MINUTE;
    /// Noon, so that a few hours to either side are the same day everywhere.
    fn noon() -> i64 {
        Local.with_ymd_and_hms(2026, 12, 19, 12, 0, 0).unwrap().timestamp_millis()
    }

    fn e(path: &str, state: State, deleted: Option<i64>) -> Entry {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut e = Entry::new(name, dir.into(), if name.contains('.') { Kind::File } else { Kind::Directory }, state);
        e.times.deleted = deleted;
        e
    }

    fn told(s: &Events) -> Vec<(What, String, usize)> {
        let count = |i: usize| s.of.iter().filter(|&&n| n == i as u32).count();
        s.list.iter().enumerate().map(|(i, x)| (x.what, x.path.to_string(), count(i))).collect()
    }

    #[test]
    fn a_folder_goes_as_a_whole() {
        let t = noon() - 26 * HOUR;
        let mut v = vec![
            // Deleted a month before the folder itself.
            e("Users/me/Trip/old.jpg", State::Deleted, Some(t - 700 * HOUR)),
            e("Users/me/Trip/a.jpg", State::Deleted, Some(t)),
            e("Users/me/Trip/Day 2/b.jpg", State::Deleted, Some(t + 1000)),
            e("Users/me/Trip/Day 2/unknown.jpg", State::Deleted, None),
            e("Users/me/Trip/Day 2", State::Deleted, Some(t + 1500)),
            e("Users/me/Trip", State::Deleted, Some(t + 2000)),
            e("Users/me/alive.txt", State::Existing, None),
            e("Users/me/single.txt", State::Deleted, Some(t)),
        ];
        let s = Events::new(&v, noon());
        assert_eq!(told(&s), [(What::Folder, "Users/me/Trip".into(), 5), (What::Loose, "".into(), 1), (What::Loose, "".into(), 1), (What::Living, "".into(), 1)]);
        assert_eq!((s.of[6], s.of[0]), (3, 2));
        assert_eq!((s.list[0].from, s.list[0].to), (Some(t), Some(t + 2000)));
        // Another list, the same event.
        let key = s.list[0].key();
        v.insert(0, e("new.txt", State::Deleted, Some(noon())));
        v.push(e("Users/me/Trip/late.jpg", State::Deleted, Some(t + 5000)));
        let s = Events::new(&v, noon());
        assert_eq!(s.find(&key), Some(1));
        assert_eq!((s.find("folder-9-0-0"), s.find("nonsense"), s.find("")), (None, None, None));
    }

    #[test]
    fn folders_inside_folders_and_beside_them() {
        let t = noon() - 100 * HOUR;
        let mut v = vec![
            // Two folders out of Photos, and days later Photos itself.
            e("Photos/Sea/a.jpg", State::Deleted, Some(t)),
            e("Photos/Sea/best/b.jpg", State::Deleted, Some(t)),
            e("Photos/Sea/best", State::Deleted, Some(t + 100)),
            e("Photos/Sea", State::Deleted, Some(t + 200)),
            e("Photos/Cat/c.jpg", State::Deleted, Some(t + 6 * MINUTE)),
            e("Photos/Cat", State::Deleted, Some(t + 6 * MINUTE)),
            e("Photos/d.jpg", State::Deleted, Some(t + 60 * HOUR)),
            e("Photos", State::Deleted, Some(t + 60 * HOUR)),
        ];
        let folder = |p: &str, n| (What::Folder, p.to_string(), n);
        assert_eq!(told(&Events::new(&v, noon())), [folder("Photos", 2), folder("Photos/Cat", 2), folder("Photos/Sea", 4)]);
        // A few folders at once are named, a heap of them is not.
        let dirs =
            |n: i64, t: Option<i64>| (0..n).flat_map(move |i| [e(&format!("mods/p{i}/x.js"), State::Deleted, t), e(&format!("mods/p{i}"), State::Deleted, t.map(|t| t + i))]);
        v.clear();
        v.extend(dirs(8, Some(t)));
        assert_eq!(told(&Events::new(&v, noon())).len(), 8);
        for t in [Some(t), None] {
            v.clear();
            v.extend(dirs(9, t));
            v.push(e("mods/readme.md", State::Deleted, t));
            let s = Events::new(&v, noon());
            assert_eq!(told(&s)[0], (What::Part, "mods".into(), if t.is_some() { 19 } else { 18 }));
            assert_eq!(s.list[0].to, t.map(|t| t + 8));
        }
    }

    #[test]
    fn the_bin() {
        let t = noon() - 3 * HOUR;
        let bin = |path: &str, state, time, thrown: bool| {
            let mut x = e(path, state, time);
            x.flags = Flags::IN_BIN | if thrown { Flags::BIN_TIME } else { Flags::default() };
            x
        };
        let v = [
            bin("Desktop/a.docx", State::Deleted, Some(t), false),
            bin("Desktop/Old/b.docx", State::Deleted, Some(t + MINUTE), false),
            bin("Desktop/c.docx", State::Deleted, Some(t - 40 * MINUTE), false),
            bin("Desktop/d.docx", State::Deleted, Some(t - 900 * HOUR), true),
            bin("Desktop/e.docx", State::Recycled, Some(t - HOUR), true),
        ];
        let s = Events::new(&v, noon());
        assert_eq!(told(&s).iter().map(|x| (x.0, x.2)).collect::<Vec<_>>(), [(What::Emptied, 2), (What::Emptied, 1), (What::InBin, 1), (What::FromBin, 1)]);
    }

    #[test]
    fn many_at_once_and_one_by_one() {
        let t = noon() - 50 * HOUR;
        let mut v: Vec<Entry> = (0..6).map(|i| e(&format!("Photos/{i}.jpg"), State::Deleted, Some(t + i * 1000))).collect();
        v.push(e("Photos/later.jpg", State::Deleted, Some(t + HOUR)));
        v.push(e("Docs/a.txt", State::Deleted, Some(t)));
        v.push(e("Docs/b.txt", State::Deleted, Some(t - 5000 * HOUR)));
        v.push(e("Docs/c.txt", State::Deleted, None));
        v.extend((0..30).map(|i| e(&format!("$Orphans/folder-7-1/sub/{i}.txt"), State::Deleted, None)));
        v.push(e("$Orphans/folder-8-1/x.txt", State::Deleted, None));
        let s = Events::new(&v, noon());
        assert_eq!(
            told(&s),
            [
                (What::Loose, "".into(), 2),
                (What::Part, "Photos".into(), 6),
                (What::Loose, "".into(), 1),
                (What::Folder, "$Orphans/folder-7-1".into(), 30),
                (What::Loose, "".into(), 2),
            ]
        );
        assert!(s.timed() && s.list[4].to.is_none());
    }

    #[test]
    fn files_by_content_are_added_on_the_way() {
        let mut v = vec![e("a.txt", State::Deleted, None), e("b.txt", State::Lost, None)];
        v[1].volume = 3;
        let mut s = Events::new(&v, noon());
        assert!(!s.timed());
        v.extend([e("$Carved/jpg/1.jpg", State::Carved, None), e("$Carved/jpg/2.jpg", State::Carved, None)]);
        assert!(s.extend(&v));
        v.push(e("$Carved/jpg/3.jpg", State::Carved, None));
        assert!(s.extend(&v) && s.extend(&v));
        assert_eq!(told(&s).iter().map(|x| (x.0, x.2)).collect::<Vec<_>>(), [(What::Loose, 1), (What::Volume, 1), (What::Nameless, 3)]);
        assert_eq!(told(&s), told(&Events::new(&v, noon())));
        v.push(e("c.txt", State::Deleted, None));
        assert!(!s.extend(&v));
        let mut v = vec![e("a.txt", State::Existing, None)];
        let mut s = Events::new(&v, noon());
        v.push(e("$Carved/jpg/1.jpg", State::Carved, None));
        assert!(!s.extend(&v));
    }

    #[test]
    fn days_months_years() {
        let c = calendar(noon());
        let date = |t: i64| Local.timestamp_millis_opt(t).unwrap().date_naive().to_string();
        let v: Vec<String> = c.iter().map(|&t| date(t)).collect();
        assert_eq!(v[v.len() - 8..], ["2026-12-01", "2026-12-13", "2026-12-14", "2026-12-15", "2026-12-16", "2026-12-17", "2026-12-18", "2026-12-19"]);
        assert_eq!((v[0].as_str(), v.iter().filter(|x| x.starts_with("2026-0")).count()), ("1970-01-01", 9));
        assert!(v.contains(&"2025-01-01".into()) && !v.contains(&"2025-02-01".into()));
    }
}
