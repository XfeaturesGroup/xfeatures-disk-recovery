//! A file candidate as a continuous run of bytes.

use std::ops::Range;

use memchr::memmem;

use crate::control::Control;
use crate::entry::{Layout, Segment};
use crate::source::Media;

/// Read at once: little for a jump from table to table, more and more while
/// the file is read in a row.
const LEAST: usize = 16 * 1024;
const MOST: usize = 1 << 20;
/// Steps of a search.
const STEP: usize = 64 * 1024;
/// So many zeros are no part of any file: this space was never written, or
/// the drive has erased it.
pub const VOID: usize = 1 << 20;

/// Bytes from the beginning of a candidate on. When the map of free space is
/// known, blocks of other files are left out, as a fragmented file would.
pub struct View<'a> {
    media: &'a Media,
    ranges: Vec<Range<u64>>,
    len: u64,
    /// The part of the media the sweep has in memory: most files end inside
    /// it and are measured without touching the disk again.
    loaded: Option<(u64, &'a [u8])>,
    buf: Vec<u8>,
    buf_at: u64,
    window: usize,
    ctl: Option<&'a Control>,
    stopped: bool,
}

impl<'a> View<'a> {
    pub fn new(media: &'a Media, ranges: Vec<Range<u64>>) -> Self {
        let len = ranges.iter().fold(0u64, |a, r| a.saturating_add(r.end.saturating_sub(r.start)));
        Self { media, ranges, len, loaded: None, buf: Vec::new(), buf_at: 0, window: LEAST, ctl: None, stopped: false }
    }

    pub fn with_loaded(mut self, at: u64, data: &'a [u8]) -> Self {
        self.loaded = Some((at, data));
        self
    }

    /// Every further read waits while the work is paused. Once it is stopped,
    /// the file ends where it is: see [`View::is_stopped`].
    pub fn under(mut self, ctl: &'a Control) -> Self {
        self.ctl = Some(ctl);
        self
    }

    /// What was measured is not to be believed.
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn limit(&mut self, max: u64) {
        self.len = self.len.min(max);
    }

    /// Reads `out` at `off`; parts that cannot be read are zeros.
    fn fill(&self, mut off: u64, mut out: &mut [u8]) {
        for r in &self.ranges {
            let n = r.end - r.start;
            if off >= n {
                off -= n;
                continue;
            }
            let take = (n - off).min(out.len() as u64) as usize;
            let (part, rest) = out.split_at_mut(take);
            let at = r.start + off;
            let hit = self.loaded.and_then(|(base, d)| d.get(at.checked_sub(base)? as usize..)?.get(..take));
            match hit {
                Some(s) => part.copy_from_slice(s),
                None => {
                    self.media.read_lossy(at, part);
                }
            }
            out = rest;
            off = 0;
            if out.is_empty() {
                return;
            }
        }
        out.fill(0);
    }

    /// `n` bytes at `off`, or `None` past the end.
    pub fn get(&mut self, off: u64, n: usize) -> Option<&[u8]> {
        if off.checked_add(n as u64)? > self.len {
            return None;
        }
        let inside = off >= self.buf_at && off + n as u64 <= self.buf_at + self.buf.len() as u64;
        if !inside {
            if self.ctl.is_some_and(|c| c.checkpoint().is_err()) {
                self.stopped = true;
                self.len = 0;
                return None;
            }
            // Aligned to 4 KiB, so that a device read needs no copying.
            let at = off & !4095;
            let ahead = self.buf_at + self.buf.len() as u64;
            let in_row = !self.buf.is_empty() && (self.buf_at..=ahead).contains(&at);
            self.window = if in_row { (self.window * 2).min(MOST) } else { LEAST };
            let want = self.window.max(n + 4096).min((self.len - at) as usize);
            let mut b = std::mem::take(&mut self.buf);
            b.resize(want, 0);
            self.fill(at, &mut b);
            self.buf = b;
            self.buf_at = at;
        }
        let s = (off - self.buf_at) as usize;
        self.buf.get(s..s + n)
    }

    /// Up to `n` bytes, fewer at the end.
    pub fn upto(&mut self, off: u64, n: usize) -> &[u8] {
        let n = self.len.saturating_sub(off).min(n as u64) as usize;
        self.get(off, n).unwrap_or(&[])
    }

    pub fn u8(&mut self, off: u64) -> Option<u8> {
        self.get(off, 1).map(|b| b[0])
    }
    pub fn le16(&mut self, off: u64) -> Option<u16> {
        crate::bytes::le16(self.get(off, 2)?, 0)
    }
    pub fn le32(&mut self, off: u64) -> Option<u32> {
        crate::bytes::le32(self.get(off, 4)?, 0)
    }
    pub fn le64(&mut self, off: u64) -> Option<u64> {
        crate::bytes::le64(self.get(off, 8)?, 0)
    }
    pub fn be16(&mut self, off: u64) -> Option<u16> {
        crate::bytes::be16(self.get(off, 2)?, 0)
    }
    pub fn be32(&mut self, off: u64) -> Option<u32> {
        crate::bytes::be32(self.get(off, 4)?, 0)
    }
    pub fn be64(&mut self, off: u64) -> Option<u64> {
        crate::bytes::be64(self.get(off, 8)?, 0)
    }

    pub fn has(&mut self, off: u64, magic: &[u8]) -> bool {
        self.get(off, magic.len()) == Some(magic)
    }

    /// First occurrence of `needle` in `from..until`, unless a void comes first.
    pub fn find(&mut self, from: u64, until: u64, needle: &[u8]) -> Option<u64> {
        let until = until.min(self.len);
        let f = memmem::Finder::new(needle);
        let mut at = from;
        let mut void = 0;
        while at + needle.len() as u64 <= until {
            let n = (until - at).min(STEP as u64) as usize;
            let b = self.get(at, n)?;
            if let Some(i) = f.find(b) {
                return Some(at + i as u64);
            }
            void = if crate::bytes::is_zero(b) { void + n } else { 0 };
            if void >= VOID {
                return None;
            }
            at += (n - (needle.len() - 1)) as u64;
        }
        None
    }

    /// Length of the run of text from `from`: any UTF-8 or 8-bit letters, but
    /// no control characters.
    pub fn text_end(&mut self, from: u64) -> u64 {
        let mut at = from;
        loop {
            let b = self.upto(at, 32 * 1024);
            if b.is_empty() {
                return at;
            }
            match b.iter().position(|&c| c < 0x20 && !matches!(c, b'\t' | b'\n' | b'\r' | 0x0c) || c == 0x7f) {
                Some(i) => return at + i as u64,
                None => at += b.len() as u64,
            }
        }
    }

    /// Where the first `size` bytes are on the media.
    pub fn layout(&self, size: u64) -> Layout {
        let mut l = Layout::default();
        let mut left = size;
        for r in &self.ranges {
            if left == 0 {
                break;
            }
            let n = (r.end - r.start).min(left);
            l.push(Segment::Raw { off: r.start, len: n });
            left -= n;
        }
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_are_skipped() {
        let data: Vec<u8> = (0..1_000_000u32).map(|i| (i / 7) as u8).collect();
        let m = Media::from_bytes(data.clone());
        let ranges = vec![1000..200_000, 500_000..900_000];
        let joined: Vec<u8> = [&data[1000..200_000], &data[500_000..900_000]].concat();
        let mut v = View::new(&m, ranges).with_loaded(150_000, &data[150_000..400_000]);
        for (o, n) in [(0u64, 10usize), (198_990, 100), (300_000, 5000), (148_000, 60_000), (598_999, 1)] {
            assert_eq!(v.get(o, n).unwrap(), &joined[o as usize..o as usize + n], "{o}");
        }
        assert!(v.get(598_999, 2).is_none());
        assert_eq!(v.layout(199_001).0, [Segment::Raw { off: 1000, len: 199_000 }, Segment::Raw { off: 500_000, len: 1 }]);
    }

    #[test]
    fn find_crosses_windows() {
        let mut d = vec![b'a'; 200_000];
        d[65_534..65_540].copy_from_slice(b"needle");
        let m = Media::from_bytes(d);
        let mut v = View::new(&m, vec![0..200_000]);
        assert_eq!(v.find(3, u64::MAX, b"needle"), Some(65_534));
        assert_eq!(v.find(65_535, u64::MAX, b"needle"), None);
        assert_eq!(v.find(0, 65_539, b"needle"), None);
    }
}
