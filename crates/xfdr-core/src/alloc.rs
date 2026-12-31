//! Which blocks of a volume belong to live files.

use std::ops::Range;

/// One bit per block; 1 — in use.
#[derive(Clone, Debug)]
pub struct AllocMap {
    /// Media offset of block 0.
    base: u64,
    block: u64,
    count: u64,
    bits: Vec<u64>,
}

impl AllocMap {
    pub fn new(base: u64, block: u64, count: u64) -> Self {
        Self { base, block: block.max(1), count, bits: vec![0; count.div_ceil(64) as usize] }
    }

    /// From an on-disk bitmap, least significant bit first.
    pub fn from_bitmap(base: u64, block: u64, count: u64, raw: &[u8]) -> Self {
        let mut m = Self::new(base, block, count);
        for (w, c) in m.bits.iter_mut().zip(raw.chunks(8)) {
            let mut b = [0u8; 8];
            b[..c.len()].copy_from_slice(c);
            *w = u64::from_le_bytes(b);
        }
        m
    }

    pub fn block_size(&self) -> u64 {
        self.block
    }

    pub fn blocks(&self) -> u64 {
        self.count
    }

    /// The part of the media this map speaks about.
    pub fn span(&self) -> Range<u64> {
        self.base..self.base + self.count * self.block
    }

    pub fn is_used(&self, block: u64) -> bool {
        block < self.count && self.bits[(block / 64) as usize] >> (block % 64) & 1 != 0
    }

    pub fn set_used(&mut self, block: u64, n: u64) {
        let end = block.saturating_add(n).min(self.count);
        let mut b = block;
        while b < end {
            if b.is_multiple_of(64) && end - b >= 64 {
                self.bits[(b / 64) as usize] = u64::MAX;
                b += 64;
            } else {
                self.bits[(b / 64) as usize] |= 1 << (b % 64);
                b += 1;
            }
        }
    }

    pub fn used_blocks(&self) -> u64 {
        let full = (self.count / 64) as usize;
        let mut n: u64 = self.bits[..full].iter().map(|w| w.count_ones() as u64).sum();
        if !self.count.is_multiple_of(64) {
            n += (self.bits[full] & ((1 << (self.count % 64)) - 1)).count_ones() as u64;
        }
        n
    }

    pub fn free_bytes(&self) -> u64 {
        (self.count - self.used_blocks()) * self.block
    }

    /// `(blocks, of them in use)` for a media range; blocks outside count as neither.
    pub fn usage(&self, off: u64, len: u64) -> (u64, u64) {
        let span = self.span();
        let (s, e) = (off.max(span.start), off.saturating_add(len).min(span.end));
        if s >= e {
            return (0, 0);
        }
        let (a, b) = ((s - self.base) / self.block, (e - self.base).div_ceil(self.block));
        let mut used = 0;
        let mut i = a;
        while i < b {
            if i.is_multiple_of(64) && b - i >= 64 {
                used += self.bits[(i / 64) as usize].count_ones() as u64;
                i += 64;
            } else {
                used += self.is_used(i) as u64;
                i += 1;
            }
        }
        (b - a, used)
    }

    /// The first free run at or after `block`: `(start, length)`.
    pub fn next_free(&self, mut block: u64) -> Option<(u64, u64)> {
        while block < self.count {
            let w = !self.bits[(block / 64) as usize] >> (block % 64);
            if w != 0 {
                block += w.trailing_zeros() as u64;
                break;
            }
            block = (block / 64 + 1) * 64;
        }
        if block >= self.count {
            return None;
        }
        let mut end = block;
        while end < self.count {
            let w = self.bits[(end / 64) as usize] >> (end % 64);
            if w != 0 {
                end += w.trailing_zeros() as u64;
                break;
            }
            end = (end / 64 + 1) * 64;
        }
        Some((block, end.min(self.count) - block))
    }

    /// Free runs as media ranges.
    pub fn free_ranges(&self) -> impl Iterator<Item = Range<u64>> + '_ {
        let mut at = 0;
        std::iter::from_fn(move || {
            let (s, n) = self.next_free(at)?;
            at = s + n;
            Some(self.base + s * self.block..self.base + at * self.block)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_runs_match_a_naive_walk() {
        let mut m = AllocMap::new(1000, 10, 333);
        for (a, n) in [(0, 3), (64, 64), (130, 1), (200, 100), (332, 1)] {
            m.set_used(a, n);
        }
        let mut naive = Vec::new();
        let mut b = 0;
        while b < 333 {
            if m.is_used(b) {
                b += 1;
                continue;
            }
            let s = b;
            while b < 333 && !m.is_used(b) {
                b += 1;
            }
            naive.push(1000 + s * 10..1000 + b * 10);
        }
        assert_eq!(m.free_ranges().collect::<Vec<_>>(), naive);
        assert_eq!(m.used_blocks(), 169);
        assert_eq!(m.usage(1000, 3330), (333, 169));
        assert_eq!(m.usage(1000 + 64 * 10, 640), (64, 64));
        assert_eq!(m.usage(0, 1005), (1, 1));
        assert_eq!(m.usage(9000, 100), (0, 0));
    }

    #[test]
    fn bitmap_order() {
        let m = AllocMap::from_bitmap(0, 1, 12, &[0b0000_0101, 0b1111_1000]);
        assert!(m.is_used(0) && !m.is_used(1) && m.is_used(2) && !m.is_used(8) && m.is_used(11));
        assert!(!m.is_used(12));
        assert_eq!(m.used_blocks(), 3);
    }
}
