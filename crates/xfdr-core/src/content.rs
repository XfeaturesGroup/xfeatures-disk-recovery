//! Reads the content of a found file back from the media.

use crate::codec;
use crate::entry::{Entry, Layout, Segment};
use crate::source::Media;

/// Compressed runs larger than this are not real: Btrfs stops at 128 KiB,
/// NTFS units at 64 KiB.
const MAX_PACKED: u64 = 16 << 20;

/// What went wrong while reading, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Damage {
    /// Unreadable sectors, replaced with zeros.
    pub unreadable: u64,
    /// Compressed data that did not unpack.
    pub undecoded: u64,
}

impl Damage {
    pub fn any(self) -> bool {
        self.unreadable + self.undecoded > 0
    }

    fn add(&mut self, o: Damage) {
        self.unreadable += o.unreadable;
        self.undecoded += o.undecoded;
    }
}

/// Random access to a file described by a [`Layout`].
pub struct ContentReader<'a> {
    media: &'a Media,
    layout: &'a Layout,
    size: u64,
    /// File offset at which each segment starts.
    starts: Vec<u64>,
    /// The last unpacked segment.
    unpacked: Option<(usize, Vec<u8>, bool)>,
}

impl<'a> ContentReader<'a> {
    pub fn new(media: &'a Media, entry: &'a Entry) -> Self {
        Self::of(media, &entry.layout, entry.size)
    }

    pub fn of(media: &'a Media, layout: &'a Layout, size: u64) -> Self {
        let mut at = 0u64;
        let starts = layout
            .0
            .iter()
            .map(|s| {
                let a = at;
                at = at.saturating_add(s.len());
                a
            })
            .collect();
        Self { media, layout, size, starts, unpacked: None }
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Fills `buf` from file offset `pos`; returns the bytes delivered (short
    /// only at the end of the file) and the damage met on the way.
    pub fn read(&mut self, pos: u64, buf: &mut [u8]) -> (usize, Damage) {
        let want = self.size.saturating_sub(pos).min(buf.len() as u64) as usize;
        let mut dmg = Damage::default();
        let mut done = 0usize;
        let mut i = self.starts.partition_point(|&s| s <= pos).saturating_sub(1);
        while done < want {
            let at = pos + done as u64;
            let Some(seg) = self.layout.0.get(i) else {
                // Past the last segment: a hole.
                buf[done..want].fill(0);
                break;
            };
            let within = at - self.starts[i];
            if within >= seg.len() {
                i += 1;
                continue;
            }
            let n = (seg.len() - within).min((want - done) as u64) as usize;
            let out = &mut buf[done..done + n];
            match seg {
                Segment::Raw { off, .. } => match off.checked_add(within) {
                    Some(o) => dmg.unreadable += self.media.read_lossy(o, out),
                    None => out.fill(0),
                },
                Segment::Zero { .. } => out.fill(0),
                Segment::Inline { data } => out.copy_from_slice(&data[within as usize..within as usize + n]),
                Segment::Packed { .. } => dmg.add(self.packed(i, within, out)),
            }
            done += n;
        }
        (want, dmg)
    }

    fn packed(&mut self, i: usize, within: u64, out: &mut [u8]) -> Damage {
        let mut dmg = Damage::default();
        let Segment::Packed { codec, pieces, size, skip, sector, .. } = &self.layout.0[i] else { return dmg };
        if self.unpacked.as_ref().is_none_or(|(k, _, _)| *k != i) {
            let total: u64 = pieces.iter().fold(0u64, |a, p| a.saturating_add(p.1));
            if total > MAX_PACKED || *size > MAX_PACKED {
                out.fill(0);
                dmg.undecoded += out.len() as u64;
                return dmg;
            }
            let mut raw = vec![0u8; total as usize];
            let mut at = 0;
            for &(off, len) in pieces {
                dmg.unreadable += self.media.read_lossy(off, &mut raw[at..at + len as usize]);
                at += len as usize;
            }
            let (plain, ok) = codec::unpack(*codec, &raw, *size as usize, *sector);
            self.unpacked = Some((i, plain, ok));
        }
        if let Some((_, plain, ok)) = &self.unpacked {
            let from = skip.saturating_add(within).min(plain.len() as u64) as usize;
            let n = out.len().min(plain.len() - from);
            out[..n].copy_from_slice(&plain[from..from + n]);
            out[n..].fill(0);
            if !ok {
                dmg.undecoded += out.len() as u64;
            }
        }
        dmg
    }

    /// The first `n` bytes (fewer when the file is shorter).
    pub fn head(&mut self, n: usize) -> Vec<u8> {
        let mut b = vec![0u8; n.min(self.size.min(usize::MAX as u64) as usize)];
        let got = self.read(0, &mut b).0;
        b.truncate(got);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Codec;

    #[test]
    fn segments_are_joined() {
        let media = Media::from_bytes((0..=255).collect());
        let mut l = Layout::default();
        l.push(Segment::Inline { data: vec![9, 9].into() });
        l.push(Segment::Raw { off: 10, len: 3 });
        l.push(Segment::Zero { len: 2 });
        l.push(Segment::Raw { off: 200, len: 2 });
        let mut r = ContentReader::of(&media, &l, 11);
        assert_eq!(r.head(99), [9, 9, 10, 11, 12, 0, 0, 200, 201, 0, 0]);
        let mut b = [1u8; 4];
        assert_eq!(r.read(3, &mut b), (4, Damage::default()));
        assert_eq!(b, [11, 12, 0, 0]);
        assert_eq!(r.read(11, &mut b).0, 0);
        assert_eq!(r.read(u64::MAX, &mut b).0, 0);
    }

    #[test]
    fn hostile_layouts_are_harmless() {
        let media = Media::from_bytes(vec![1; 64]);
        let l = Layout(vec![
            Segment::Raw { off: u64::MAX - 1, len: 100 },
            Segment::Packed { codec: Codec::Zlib, pieces: vec![(0, u64::MAX)], size: 4096, skip: 0, len: 10, sector: 0 },
            Segment::Packed { codec: Codec::Zstd, pieces: vec![(0, 64)], size: 4096, skip: u64::MAX, len: 10, sector: 0 },
        ]);
        let mut r = ContentReader::of(&media, &l, u64::MAX);
        let mut b = vec![7u8; 200];
        let (n, d) = r.read(0, &mut b);
        assert_eq!(n, 200);
        assert!(d.any());
        assert!(b.iter().all(|&x| x == 0));
    }
}
