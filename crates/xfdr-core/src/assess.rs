//! How much of a found file can be expected back, and why.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use rayon::prelude::*;

use crate::alloc::AllocMap;
use crate::carve::{self, Fit};
use crate::category::Category;
use crate::content::ContentReader;
use crate::control::Control;
use crate::entry::{Entry, Flags, Kind, Quality, State};
use crate::source::Media;

/// Files up to this size are followed to their end when their layout or size
/// was guessed; for larger ones only the beginning is checked.
const MEASURE_LIMIT: u64 = 64 << 20;

/// Grades an entry by who owns its blocks now.
pub fn by_allocation(e: &mut Entry, map: Option<&AllocMap>) {
    if e.kind == Kind::Directory {
        return;
    }
    if e.flags.has(Flags::NO_CONTENT) && e.layout.is_empty() {
        e.quality = Quality::Lost;
        e.intact = 0;
        return;
    }
    if matches!(e.state, State::Existing | State::Recycled) {
        // Its own blocks are of course in use.
        e.quality = e.quality.min(if e.flags.has(Flags::UNSUPPORTED) { Quality::Poor } else { Quality::Excellent });
        if e.quality == Quality::Good && !e.flags.has(Flags::UNSUPPORTED) {
            e.quality = Quality::Excellent;
        }
        return;
    }
    let (mut total, mut used) = (0u64, 0u64);
    for (off, len) in e.layout.disk_runs() {
        let (t, u) = map.map_or((0, 0), |m| m.usage(off, len));
        total += t;
        used += u;
    }
    if e.layout.fragments() > 1 {
        e.flags |= Flags::FRAGMENTED;
    }
    let by_blocks = if e.layout.disk_runs().next().is_none() {
        // Kept in the metadata, or empty.
        Quality::Excellent
    } else if used == 0 {
        if total > 0 {
            e.flags |= Flags::ALL_FREE;
        }
        // A guessed layout in one piece is very likely right.
        if e.flags.has(Flags::LAYOUT_GUESSED) && e.layout.fragments() > 1 { Quality::Fair } else { Quality::Good }
    } else {
        let free = ((total - used) as u128 * 100 / total.max(1) as u128) as u8;
        e.intact = e.intact.min(free);
        if used == total {
            e.flags |= Flags::REUSED;
            Quality::Lost
        } else {
            e.flags |= Flags::PARTLY_REUSED;
            // The beginning matters most: without it many formats do not open.
            let head_taken = e.layout.disk_runs().next().and_then(|(o, _)| map.map(|m| m.usage(o, 1).1 > 0)).unwrap_or(false);
            if free >= 90 && !head_taken { Quality::Fair } else { Quality::Poor }
        }
    };
    let cap = if e.flags.has(Flags::UNSUPPORTED) {
        Quality::Poor
    } else if e.flags.has(Flags::ENCRYPTED) {
        Quality::Fair
    } else {
        Quality::Excellent
    };
    // Parsers start from Good; a lower grade from them is a finding of their own.
    e.quality = if e.quality < Quality::Good { e.quality.min(by_blocks) } else { by_blocks }.min(cap);
}

/// Lowers the grade of an entry known from before if others have taken its
/// blocks since.
pub fn taken_since(e: &mut Entry, map: &AllocMap) {
    let (mut total, mut used) = (0u64, 0u64);
    for (off, len) in e.layout.disk_runs() {
        let (t, u) = map.usage(off, len);
        total += t;
        used += u;
    }
    if used > 0 && (total - used) * 100 / total < e.intact as u64 {
        by_allocation(e, Some(map));
        e.checked = false;
    }
}

/// Two deleted files that claim the same blocks cannot both be whole. The
/// older one gives way.
pub fn mark_shared(entries: &mut [Entry]) {
    let mut runs: Vec<(u64, u64, usize)> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        if e.quality > Quality::Poor && matches!(e.state, State::Deleted | State::Lost) {
            runs.extend(e.layout.disk_runs().map(|(o, l)| (o, o.saturating_add(l), i)));
        }
    }
    runs.sort_unstable();
    let mut losers = Vec::new();
    let mut top: Option<(u64, usize)> = None;
    for (start, end, i) in runs {
        if let Some((e, j)) = top
            && start < e
            && i != j
        {
            let age = |k: usize| entries[k].times.created.or(entries[k].times.modified);
            match (age(i), age(j)) {
                (Some(a), Some(b)) if a != b => losers.push(if a < b { i } else { j }),
                _ => losers.extend([i, j]),
            }
        }
        if top.is_none_or(|(e, _)| end > e) {
            top = Some((end, i));
        }
    }
    for i in losers {
        entries[i].flags |= Flags::SHARED;
        entries[i].quality = entries[i].quality.min(Quality::Fair);
    }
}

/// Whether [`by_content`] would look at it.
pub fn needs_look(e: &Entry) -> bool {
    e.kind != Kind::Directory
        && e.size > 0
        && !e.layout.is_empty()
        && e.quality > Quality::Lost
        && !matches!(e.state, State::Carved | State::Existing)
        && !e.flags.has(Flags::ENCRYPTED)
        && !e.checked
}

/// Looks at the content itself. Entries are visited in disk order; on a
/// spinning disk one at a time. Stops at the deadline: what was not looked at
/// keeps the grade given by its blocks.
pub fn by_content(media: &Media, entries: &mut [Entry], ctl: &Control, parallel: bool, deadline: Option<Instant>) {
    let mut order: Vec<(u64, &mut Entry)> = entries.iter_mut().filter(|e| needs_look(e)).map(|e| (e.layout.first_offset().unwrap_or(0), e)).collect();
    order.sort_by_key(|x| x.0);
    let late = AtomicU64::new(0);
    let one = |e: &mut Entry| {
        if late.load(Ordering::Relaxed) != 0 || ctl.checkpoint().is_err() || media.is_lost() || deadline.is_some_and(|d| Instant::now() > d) {
            late.store(1, Ordering::Relaxed);
            return;
        }
        look(media, e);
        ctl.advance(1);
    };
    if parallel {
        order.into_par_iter().for_each(|(_, e)| one(e));
    } else {
        order.into_iter().for_each(|(_, e)| one(e));
    }
}

/// Checks one file: is there anything but zeros, and is it what it claims to be?
pub fn look(media: &Media, e: &mut Entry) {
    e.checked = true;
    let mut r = ContentReader::new(media, e);
    let mut head = vec![0u8; e.size.min(4096) as usize];
    let (n, dmg) = r.read(0, &mut head);
    head.truncate(n);
    let has_blocks = e.layout.disk_runs().next().is_some();
    let mut flags = e.flags;
    let mut quality = e.quality;
    if dmg.unreadable > 0 {
        flags |= Flags::BAD_SECTORS;
        quality = quality.min(Quality::Poor);
    }
    if has_blocks && crate::bytes::is_zero(&head) {
        // Trimmed blocks read as zeros. A few more samples make sure.
        let blank = (1..8).all(|i| {
            let mut b = vec![0u8; 4096];
            let (n, _) = r.read(e.size / 8 * i, &mut b);
            crate::bytes::is_zero(&b[..n])
        });
        if blank {
            e.flags = flags | Flags::ZEROED;
            e.quality = Quality::Lost;
            e.intact = 0;
            return;
        }
    }
    let guessed = flags.has(Flags::LAYOUT_GUESSED) || flags.has(Flags::SIZE_GUESSED);
    let measured = if (guessed || flags.has(Flags::NAME_LOST)) && e.size <= MEASURE_LIMIT { carve::measure(media, &e.layout) } else { None };
    if flags.has(Flags::NAME_LOST) && e.ext().is_empty() {
        let ext = measured.as_ref().map(|(f, h)| h.ext.unwrap_or(f.ext)).or_else(|| carve::sniff(&head).map(|f| f.ext)).or_else(|| crate::bytes::is_text(&head).then_some("txt"));
        if let Some(x) = ext {
            e.name = format!("{}.{x}", e.name);
            e.category = Category::of_ext(x);
        }
    }
    match carve::fits(crate::category::extension(&e.name), &head) {
        Fit::Yes => {
            flags |= Flags::HEADER_OK;
            if quality == Quality::Good && !guessed {
                quality = Quality::Excellent;
            }
        }
        Fit::No => {
            flags |= Flags::HEADER_MISMATCH;
            quality = quality.min(Quality::Poor);
        }
        Fit::Unsure => {}
    }
    if e.category == Category::Image && flags.has(Flags::HEADER_OK) {
        let mut r = ContentReader::new(media, e);
        let more = |off: u64, n: usize| {
            let mut b = vec![0u8; n];
            let n = r.read(off, &mut b).0;
            b.truncate(n);
            b
        };
        e.dims = crate::preview::dimensions(&head, more).unwrap_or_default();
    }
    if let Some((_, h)) = measured {
        // A guessed layout that parses to the very end was guessed right.
        let fits = flags.has(Flags::SIZE_GUESSED) || h.size <= e.size && e.size - h.size < 4096;
        if h.complete && fits {
            flags |= Flags::STRUCTURE_OK;
            if quality >= Quality::Fair {
                quality = Quality::Excellent;
            }
            if flags.has(Flags::SIZE_GUESSED) {
                e.size = h.size;
                e.layout.truncate(h.size);
            }
        } else if flags.has(Flags::HEADER_OK) && !h.open && h.size < e.size / 2 {
            // The structure breaks half-way: another file's blocks follow.
            quality = quality.min(Quality::Poor);
        }
    } else if flags.has(Flags::SIZE_GUESSED) && e.size > 0 {
        trim_text(media, e);
    }
    e.flags = flags;
    e.quality = quality;
}

/// Text never ends in zeros: they are the unused rest of the last block. For
/// other content nobody can tell, so extra zeros are kept rather than cut.
fn trim_text(media: &Media, e: &mut Entry) {
    let from = e.size.saturating_sub(65536);
    let mut tail = vec![0u8; (e.size - from) as usize];
    ContentReader::new(media, e).read(from, &mut tail);
    let Some(end) = tail.iter().rposition(|&c| c != 0).map(|i| i + 1) else { return };
    if tail.len() - end < 65536 && crate::bytes::is_text(&tail[end.saturating_sub(512)..end]) {
        e.size = from + end as u64;
        e.layout.truncate(e.size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Segment;

    fn file(name: &str, runs: &[(u64, u64)]) -> Entry {
        let mut e = Entry::new(name, "".into(), Kind::File, State::Deleted);
        for &(off, len) in runs {
            e.layout.push(Segment::Raw { off, len });
        }
        e.size = e.layout.len();
        e
    }

    #[test]
    fn blocks_decide() {
        let mut m = AllocMap::new(0, 4096, 100);
        m.set_used(10, 10);
        let grade = |runs: &[(u64, u64)]| {
            let mut e = file("a.bin", runs);
            by_allocation(&mut e, Some(&m));
            (e.quality, e.intact)
        };
        assert_eq!(grade(&[(0, 8192)]), (Quality::Good, 100));
        assert_eq!(grade(&[(10 * 4096, 4096)]), (Quality::Lost, 0));
        assert_eq!(grade(&[(0, 10 * 4096), (10 * 4096, 4096)]), (Quality::Fair, 90));
        assert_eq!(grade(&[(10 * 4096, 4096), (0, 10 * 4096)]), (Quality::Poor, 90));
        assert_eq!(grade(&[(8 * 4096, 4 * 4096)]), (Quality::Poor, 50));
    }

    #[test]
    fn trimmed_files_are_lost() {
        let media = Media::from_bytes(vec![0; 100_000]);
        let mut e = file("a.jpg", &[(4096, 50_000)]);
        look(&media, &mut e);
        assert_eq!((e.quality, e.flags.has(Flags::ZEROED)), (Quality::Lost, true));
    }

    #[test]
    fn a_wrong_header_is_noticed() {
        let media = Media::from_bytes(vec![0x41; 100_000]);
        let mut e = file("a.jpg", &[(4096, 50_000)]);
        look(&media, &mut e);
        assert!(e.flags.has(Flags::HEADER_MISMATCH) && e.quality == Quality::Poor);
    }

    #[test]
    fn the_older_of_two_claims_gives_way() {
        let mut v = vec![file("old", &[(0, 8192)]), file("new", &[(4096, 8192)]), file("apart", &[(40960, 10)])];
        v[0].times.created = Some(1000);
        v[1].times.created = Some(2000);
        mark_shared(&mut v);
        assert_eq!([0, 1, 2].map(|i| v[i].flags.has(Flags::SHARED)), [true, false, false]);
    }
}
