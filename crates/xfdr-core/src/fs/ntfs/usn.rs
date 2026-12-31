//! The change journal (`$Extend\$UsnJrnl:$J`): when files were deleted, and the
//! names of folders whose own records are already reused.

use std::collections::HashMap;

use super::record::{Ref, filetime};
use crate::bytes::{le16, le32, le64, slice, utf16le};

const REASON_DELETE: u32 = 0x200;
const ATTR_DIRECTORY: u32 = 0x10;
const PAGE: usize = 4096;

#[derive(Default)]
pub struct Journal {
    /// Deletion time of every deleted file it remembers.
    pub deleted: HashMap<Ref, i64>,
    /// Last known name and parent of folders.
    pub dirs: HashMap<Ref, (String, Ref)>,
    /// Deleted files by name, for `--traces`.
    pub traces: Vec<(Ref, Ref, String, i64)>,
    pub records: u64,
    pub oldest: Option<i64>,
}

impl Journal {
    /// Takes a run of the journal; `buf` starts on a page boundary.
    pub fn feed(&mut self, buf: &[u8], traces: bool) {
        let mut at = 0;
        while at + 60 <= buf.len() {
            match self.record(buf, at, traces) {
                Some(n) => at += n,
                // Padding up to the page end, or damage: resume at the next page.
                None => at = (at / PAGE + 1) * PAGE,
            }
        }
    }

    fn record(&mut self, b: &[u8], at: usize, traces: bool) -> Option<usize> {
        let len = le32(b, at)? as usize;
        if !(60..=65536).contains(&len) || !len.is_multiple_of(8) {
            return None;
        }
        let r = slice(b, at, len)?;
        // Version 3 has 128-bit identifiers; on NTFS the upper half is zero.
        let (file, parent, o) = match le16(r, 4)? {
            2 => (le64(r, 8)?, le64(r, 16)?, 24),
            3 => (le64(r, 8)?, le64(r, 24)?, 40),
            4 => return Some(len),
            _ => return None,
        };
        let time = filetime(le64(r, o + 8)?)?;
        let reason = le32(r, o + 16)?;
        let attrs = le32(r, o + 28)?;
        let name = utf16le(slice(r, le16(r, o + 34)? as usize, le16(r, o + 32)? as usize)?);
        let (file, parent) = (Ref::from_raw(file), Ref::from_raw(parent));
        self.records += 1;
        self.oldest = Some(self.oldest.map_or(time, |t| t.min(time)));
        if attrs & ATTR_DIRECTORY != 0 {
            self.dirs.insert(file, (name.clone(), parent));
        }
        if reason & REASON_DELETE != 0 {
            let first = self.deleted.insert(file, time).is_none();
            if traces && first && attrs & ATTR_DIRECTORY == 0 {
                self.traces.push((file, parent, name, time));
            }
        }
        Some(len)
    }

    pub fn deleted_at(&self, no: u64, seq: u16) -> Option<i64> {
        // Freeing a record increments its sequence number.
        [seq.wrapping_sub(1), seq].into_iter().find_map(|seq| self.deleted.get(&Ref { no, seq }).copied())
    }
}

#[cfg(test)]
pub(super) fn sample(file: u64, parent: u64, reason: u32, attrs: u32, name: &str, time: u64) -> Vec<u8> {
    let n: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let len = (60 + n.len()).next_multiple_of(8);
    let mut r = vec![0u8; len];
    let mut put = |o: usize, d: &[u8]| r[o..o + d.len()].copy_from_slice(d);
    put(0, &(len as u32).to_le_bytes());
    put(4, &2u16.to_le_bytes());
    put(8, &file.to_le_bytes());
    put(16, &parent.to_le_bytes());
    put(32, &time.to_le_bytes());
    put(40, &reason.to_le_bytes());
    put(52, &attrs.to_le_bytes());
    put(56, &(n.len() as u16).to_le_bytes());
    put(58, &60u16.to_le_bytes());
    put(60, &n);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_pages() {
        let t = 134_000_000_000_000_000;
        let mut page = sample(7 << 48 | 40, 5 << 48 | 5, 0x8000_0200, 0x20, "gone.txt", t);
        page.resize(PAGE, 0);
        page.extend(sample(3 << 48 | 41, 5 << 48 | 5, 0x100, 0x10, "папка", t + 10_000));
        let mut j = Journal::default();
        j.feed(&page, true);
        assert_eq!(j.records, 2);
        assert_eq!(j.deleted_at(40, 8), filetime(t));
        assert_eq!(j.deleted_at(40, 9), None);
        assert_eq!(j.dirs[&Ref { no: 41, seq: 3 }].0, "папка");
        assert_eq!(j.traces.len(), 1);
    }
}
