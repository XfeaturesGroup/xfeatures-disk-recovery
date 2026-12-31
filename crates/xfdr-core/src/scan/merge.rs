//! One list out of several findings: the same file met twice, a volume read
//! again, a longer search that goes on from a shorter one.
//!
//! The rule everywhere: a file keeps its number, and only the description
//! gets better. Whoever has chosen it still has it chosen.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};

use super::{Scan, ScanOptions, Status};
use crate::alloc::AllocMap;
use crate::assess;
use crate::control::cell;
use crate::entry::{Entry, Flags, Kind, Quality, Segment, State};
use crate::error::{Error, Result};
use crate::service;
use crate::source::Media;
use crate::text;

/// Files with blocks are told apart by their place and size, others by path
/// and by what is kept in the record itself.
#[derive(PartialEq, Eq, Hash)]
enum Key {
    At(u64, u64),
    Of(String, u64),
}

fn key(e: &Entry) -> Key {
    if let Some(o) = e.layout.first_offset() {
        return Key::At(o, e.size);
    }
    let mut h = DefaultHasher::new();
    if e.kind == Kind::Directory {
        e.volume.hash(&mut h);
    }
    for s in &e.layout.0 {
        if let Segment::Inline { data } = s {
            data.hash(&mut h);
        }
    }
    e.size.hash(&mut h);
    Key::Of(e.path(), h.finish())
}

/// How much is known: content only, a record without a name, a name without
/// its folder, everything.
fn rank(e: &Entry) -> u8 {
    match e.state {
        State::Carved => 0,
        _ if e.flags.has(Flags::NAME_LOST) => 1,
        _ if e.flags.has(Flags::PATH_LOST) => 2,
        _ => 3,
    }
}

/// What a record says of itself. A look inside may have added an extension to
/// a made-up name, so of such a name only the beginning counts.
fn label(e: &Entry) -> (&str, &str, &str, Kind) {
    let name = if e.flags.has(Flags::NAME_LOST) { e.name.split('.').next().unwrap_or("") } else { e.name.as_str() };
    (&e.origin, &e.dir, name, e.kind)
}

fn same_content(a: &Entry, b: &Entry) -> bool {
    let at = a.layout.first_offset();
    at == b.layout.first_offset() && (a.size == b.size || (a.flags | b.flags).has(Flags::SIZE_GUESSED)) && (at.is_some() || a.layout == b.layout)
}

/// A known file met again in the records.
fn refresh(old: &mut Entry, new: &Entry) {
    if old.state != new.state {
        // Emptied out of the bin, for one. The new record knows better.
        let (id, name, category) = (old.id, std::mem::take(&mut old.name), old.category);
        *old = Entry { id, ..new.clone() };
        if new.flags.has(Flags::NAME_LOST) {
            (old.name, old.category) = (name, category);
        }
        return;
    }
    // Blocks that are free again held another file in between, so the state of
    // a file only ever gets worse.
    if new.intact < old.intact {
        old.flags |= new.flags;
        old.intact = new.intact;
        old.quality = old.quality.min(new.quality);
        old.checked = false;
    }
    if new.flags.has(Flags::SHARED) {
        old.flags |= Flags::SHARED;
        old.quality = old.quality.min(Quality::Fair);
    }
    old.times.deleted = old.times.deleted.or(new.times.deleted);
}

impl Scan {
    /// Goes on from the results of this scan with another, usually longer one:
    /// what is listed stays under its number, what is new is added. A search
    /// by content that was stopped continues from where it was.
    pub fn deeper(&self, opts: ScanOptions) -> Result<Arc<Self>> {
        if self.status() == Status::Running {
            return Err(Error::Unsupported(text!("The search is still running.", "Поиск ещё идёт.")));
        }
        // A disk that was unplugged comes back as another one for the system.
        let media = if self.media.is_lost() { Media::open(self.media.label())? } else { self.media.clone() };
        if media.len() != self.media.len() {
            return Err(Error::Unsupported(text!("{} is another disk now: the size differs.", "{}: теперь это другой диск, размер не совпадает.", media.label())));
        }
        media.forget();
        let entries = self.entries.read().map_err(|_| Error::Internal("lock".into()))?.clone();
        // A search of another kind has to look at everything itself.
        let same = (self.opts.mode, &self.opts.types, self.opts.used_space) == (opts.mode, &opts.types, opts.used_space);
        let (from, leads) = if same { (self.swept(), self.leads()) } else { (0, Vec::new()) };
        let mut s = Self::build(media, opts);
        s.ctl.adopt_log(self.ctl.log_lines());
        for e in entries.iter().filter(|e| e.quality > Quality::Lost) {
            if let Some(o) = e.layout.first_offset() {
                s.ctl.mark(o, 1, cell::FOUND);
            }
        }
        s.next_id = AtomicU32::new(entries.last().map_or(0, |e| e.id + 1));
        s.volumes = RwLock::new(self.volumes.read().map(|v| v.clone()).unwrap_or_default());
        s.entries = RwLock::new(entries);
        s.heirs = Mutex::new(self.heirs.lock().map(|h| h.clone()).unwrap_or_default());
        s.swept = AtomicU64::new(from);
        s.leads = Mutex::new(leads);
        // Counters go on too: whoever watches them sees a change.
        s.revision = AtomicU64::new(self.revision() + 1);
        s.shape = AtomicU64::new(self.shape() + 1);
        s.from = from;
        s.again = true;
        Ok(Arc::new(s))
    }

    /// Numbers that gave way, and those of the same files now.
    pub fn heirs(&self) -> Vec<(u32, u32)> {
        let old: Vec<u32> = self.heirs.lock().map(|h| h.keys().copied().collect()).unwrap_or_default();
        old.into_iter().map(|i| (i, self.heir(i))).collect()
    }

    /// The number a file has now: another only if its entry gave way to a
    /// better one that was already taken by a third.
    pub fn heir(&self, mut id: u32) -> u32 {
        if let Ok(h) = self.heirs.lock() {
            while let Some(&n) = h.get(&id) {
                id = n;
            }
        }
        id
    }

    /// The same file may be found twice: by content, by a record without a
    /// name, by a complete one. The best description stays; what is new to the
    /// scan is left in `list`.
    pub(super) fn merge(&self, list: &mut Vec<Entry>) {
        let mut best: HashMap<Key, u8> = HashMap::new();
        {
            let Ok(all) = self.entries.read() else { return };
            for e in all.iter().filter(|e| e.state != State::Existing) {
                let r = best.entry(key(e)).or_default();
                *r = (*r).max(rank(e) + 1);
            }
        }
        list.retain(|e| {
            // A live file is no second copy of a deleted one.
            if e.state == State::Existing {
                return true;
            }
            let r = best.entry(key(e)).or_default();
            let better = rank(e) + 1 > *r;
            *r = (*r).max(rank(e) + 1);
            better
        });
        self.take_over(list);
    }

    /// Puts better descriptions of listed files into their places.
    pub(super) fn take_over(&self, list: &mut Vec<Entry>) {
        service::mark(list);
        let Ok(mut all) = self.entries.write() else { return };
        // Content alone gives way to whatever begins at the same place, a
        // record to a better one of the same size.
        let mut starts: HashMap<u64, usize> = HashMap::new();
        let mut named: HashMap<Key, usize> = HashMap::new();
        for (i, e) in list.iter().enumerate() {
            if e.quality >= Quality::Fair
                && let Some(o) = e.layout.first_offset()
            {
                starts.entry(o).or_insert(i);
            }
            let n = named.entry(key(e)).or_insert(i);
            if rank(e) > rank(&list[*n]) {
                *n = i;
            }
        }
        let mut taken: Vec<Option<u32>> = vec![None; list.len()];
        let mut heirs = Vec::new();
        all.retain_mut(|e| {
            let new = match rank(e) {
                0 => e.layout.first_offset().and_then(|o| starts.get(&o)),
                _ if e.state == State::Existing => None,
                r => named.get(&key(e)).filter(|&&i| rank(&list[i]) > r),
            };
            let Some(&i) = new else { return true };
            if let Some(id) = taken[i] {
                heirs.push((e.id, id));
                return false;
            }
            taken[i] = Some(e.id);
            *e = Entry { id: e.id, dims: e.dims, ..list[i].clone() };
            true
        });
        let mut i = 0;
        list.retain(|_| {
            i += 1;
            taken[i - 1].is_none()
        });
        if let Ok(mut h) = self.heirs.lock() {
            h.extend(heirs);
        }
        self.changed(&all);
    }

    /// A volume was read again: what it says of listed files refreshes them,
    /// and only news stay in `list`.
    pub(super) fn renew(&self, index: u16, list: &mut Vec<Entry>, map: Option<&AllocMap>) {
        service::mark(list);
        let Ok(mut all) = self.entries.write() else { return };
        let mine = |e: &Entry| e.volume == index && e.state != State::Carved;
        let pairs: Vec<(usize, usize)> = {
            let mut old: HashMap<_, Vec<usize>> = HashMap::new();
            for (i, e) in all.iter().enumerate().filter(|(_, e)| mine(e)) {
                old.entry(label(e)).or_default().push(i);
            }
            let mut pairs = Vec::new();
            for (n, e) in list.iter().enumerate() {
                if let Some(v) = old.get_mut(&label(e))
                    && let Some(k) = v.iter().position(|&i| same_content(&all[i], e))
                {
                    pairs.push((v.swap_remove(k), n));
                }
            }
            pairs
        };
        let mut met = vec![false; all.len()];
        let mut known = vec![false; list.len()];
        for (i, n) in pairs {
            (met[i], known[n]) = (true, true);
            refresh(&mut all[i], &list[n]);
        }
        // The record is gone, the content may still be there.
        for (e, _) in all.iter_mut().zip(met).filter(|(e, met)| !met && mine(e) && e.kind != Kind::Directory) {
            if matches!(e.state, State::Recycled | State::Existing) {
                e.state = State::Deleted;
            }
            if let Some(m) = map {
                assess::taken_since(e, m);
            }
        }
        let mut i = 0;
        list.retain(|_| {
            i += 1;
            !known[i - 1]
        });
        self.changed(&all);
    }

    fn changed(&self, all: &[Entry]) {
        if let Ok(mut v) = self.volumes.write() {
            v.iter_mut().for_each(|x| x.found = 0);
        }
        self.count(all);
        self.shape.fetch_add(1, Ordering::Release);
        self.revision.fetch_add(1, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan() -> Arc<Scan> {
        Scan::new(Media::from_bytes(vec![1; 1 << 20]), ScanOptions::default())
    }

    fn file(name: &str, off: u64, size: u64, state: State) -> Entry {
        let dir = if state == State::Carved { "$Carved/jpg" } else { "Photos" };
        let mut e = Entry::new(name, dir.into(), Kind::File, state);
        e.volume = 0;
        e.origin = name.into();
        e.size = size;
        e.layout.push(Segment::Raw { off, len: size });
        e
    }

    fn listed(s: &Scan) -> Vec<(u32, String)> {
        s.entries.read().unwrap().iter().map(|e| (e.id, e.name.clone())).collect()
    }

    #[test]
    fn a_name_comes_to_the_file_not_a_file_to_the_name() {
        let s = scan();
        s.publish(vec![file("1.jpg", 4096, 1000, State::Carved), file("2.jpg", 8192, 1000, State::Carved), file("3.jpg", 40960, 1000, State::Carved)]);
        let shape = s.shape();
        // The end of a file found by content is a guess, its beginning is not.
        let mut new = vec![file("trip.jpg", 8192, 1200, State::Lost), file("new.jpg", 81920, 10, State::Lost)];
        s.merge(&mut new);
        assert_eq!(new.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["new.jpg"]);
        s.publish(new);
        assert_eq!(listed(&s), [(0, "1.jpg".into()), (1, "trip.jpg".into()), (2, "3.jpg".into()), (3, "new.jpg".into())]);
        assert!(s.shape() > shape);
        // The same again changes nothing.
        let mut again = vec![file("trip.jpg", 8192, 1200, State::Lost)];
        s.merge(&mut again);
        assert!(again.is_empty() && listed(&s).len() == 4);
    }

    #[test]
    fn the_worse_of_two_leaves_an_heir() {
        let s = scan();
        let mut nameless = file("file-77", 4096, 1200, State::Lost);
        nameless.flags |= Flags::NAME_LOST | Flags::PATH_LOST;
        s.publish(vec![file("1.jpg", 4096, 1000, State::Carved), file("x.jpg", 8192, 5, State::Carved), nameless]);
        let mut new = vec![file("trip.jpg", 4096, 1200, State::Lost)];
        s.merge(&mut new);
        assert!(new.is_empty());
        assert_eq!(listed(&s), [(0, "trip.jpg".into()), (1, "x.jpg".into())]);
        assert_eq!([0, 1, 2, 9].map(|i| s.heir(i)), [0, 1, 0, 9]);
    }

    #[test]
    fn small_files_of_two_volumes_are_not_one() {
        let s = scan();
        let note = |volume, text: &[u8]| {
            let mut e = Entry::new("note.txt", "".into(), Kind::File, State::Lost);
            e.volume = volume;
            e.layout.push(Segment::Inline { data: text.into() });
            e.size = text.len() as u64;
            e
        };
        s.publish(vec![note(0, b"milk")]);
        let mut new = vec![note(1, b"milk"), note(1, b"salt")];
        s.merge(&mut new);
        assert_eq!(new.len(), 1);
    }

    #[test]
    fn a_volume_read_again() {
        let s = scan();
        let mut thrown = file("thrown.jpg", 20480, 100, State::Recycled);
        thrown.quality = Quality::Excellent;
        s.publish(vec![file("a.jpg", 4096, 1000, State::Deleted), file("gone.jpg", 8192, 4096, State::Deleted), thrown, file("c.jpg", 12288, 1000, State::Carved)]);
        // Since then the bin was emptied, and somebody took the blocks of
        // `gone.jpg` together with its record.
        let mut map = AllocMap::new(0, 4096, 256);
        map.set_used(2, 1);
        let mut new = vec![file("a.jpg", 4096, 1000, State::Deleted), file("thrown.jpg", 20480, 100, State::Deleted), file("b.jpg", 16384, 10, State::Deleted)];
        s.renew(0, &mut new, Some(&map));
        assert_eq!(new.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["b.jpg"]);
        let e = s.entries.read().unwrap();
        assert_eq!(
            e.iter().map(|e| (e.id, e.state, e.quality)).collect::<Vec<_>>(),
            [(0, State::Deleted, Quality::Good), (1, State::Deleted, Quality::Lost), (2, State::Deleted, Quality::Good), (3, State::Carved, Quality::Good)]
        );
        assert!(e[1].flags.has(Flags::REUSED));
    }
}
