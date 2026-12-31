//! LZO1X, as Btrfs frames it.

use crate::bytes::le32;

/// Btrfs extent: total length, then segments of `[length][data]`. A segment
/// header never straddles a sector boundary; padding is inserted instead.
pub fn btrfs(input: &[u8], out: &mut Vec<u8>, limit: usize, sector: usize) -> bool {
    let Some(total) = le32(input, 0) else { return false };
    let total = (total as usize).min(input.len());
    let mut pos = 4;
    while pos + 4 <= total && out.len() < limit {
        let left = sector - pos % sector;
        if left < 4 {
            pos += left;
        }
        let Some(n) = le32(input, pos).map(|n| n as usize) else { return false };
        pos += 4;
        let Some(seg) = input.get(pos..pos.saturating_add(n)) else { return false };
        let start = out.len();
        if n == 0 || !lzo1x(seg, out, start, sector) {
            return false;
        }
        pos += n;
    }
    true
}

/// Plain LZO1X-1 stream; at most `max` bytes are produced after `start`.
fn lzo1x(b: &[u8], out: &mut Vec<u8>, start: usize, max: usize) -> bool {
    let mut i = 0usize;
    // Number of literals copied by the previous instruction, capped at 4.
    let mut state = 0usize;

    let next = |i: &mut usize| -> Option<usize> {
        let v = *b.get(*i)?;
        *i += 1;
        Some(v as usize)
    };
    // Long lengths: a run of zero bytes, 255 each, then the remainder.
    let long = |i: &mut usize, base: usize| -> Option<usize> {
        let mut n = base;
        loop {
            match *b.get(*i)? {
                0 => {
                    n = n.checked_add(255)?;
                    *i += 1;
                }
                v => {
                    *i += 1;
                    return Some(n + v as usize);
                }
            }
        }
    };
    let literals = |i: &mut usize, n: usize, out: &mut Vec<u8>| -> Option<()> {
        if out.len() - start + n > max {
            return None;
        }
        out.extend_from_slice(b.get(*i..*i + n)?);
        *i += n;
        Some(())
    };

    let mut run = || -> Option<()> {
        let first = *b.first()? as usize;
        if first > 17 {
            i += 1;
            let n = first - 17;
            literals(&mut i, n, out)?;
            state = n.min(4);
        }
        loop {
            let t = next(&mut i)?;
            let (dist, len, trailing);
            if t < 16 {
                if state == 0 {
                    let n = if t == 0 { long(&mut i, 15)? } else { t } + 3;
                    literals(&mut i, n, out)?;
                    state = 4;
                    continue;
                }
                let h = next(&mut i)?;
                if state == 4 {
                    dist = (1 << 11) + (h << 2) + (t >> 2) + 1;
                    len = 3;
                } else {
                    dist = (h << 2) + (t >> 2) + 1;
                    len = 2;
                }
                trailing = t & 3;
            } else if t < 32 {
                len = if t & 7 == 0 { long(&mut i, 7)? } else { t & 7 } + 2;
                let lo = next(&mut i)?;
                let hi = next(&mut i)?;
                let d = ((t & 8) << 11) + (hi << 6) + (lo >> 2);
                if d == 0 {
                    // End of stream.
                    return Some(());
                }
                dist = d + (1 << 14);
                trailing = lo & 3;
            } else if t < 64 {
                len = if t & 31 == 0 { long(&mut i, 31)? } else { t & 31 } + 2;
                let lo = next(&mut i)?;
                let hi = next(&mut i)?;
                dist = (hi << 6) + (lo >> 2) + 1;
                trailing = lo & 3;
            } else {
                let h = next(&mut i)?;
                dist = (h << 3) + ((t >> 2) & 7) + 1;
                len = (t >> 5) + 1;
                trailing = t & 3;
            }
            if dist > out.len() - start || out.len() - start + len > max {
                return None;
            }
            for _ in 0..len {
                out.push(out[out.len() - dist]);
            }
            literals(&mut i, trailing, out)?;
            state = trailing;
        }
    };
    run().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_only_stream() {
        // 17 + n literals, then the end marker.
        let mut s = vec![17 + 5];
        s.extend_from_slice(b"hello");
        s.extend_from_slice(&[0x11, 0, 0]);
        let mut out = Vec::new();
        assert!(lzo1x(&s, &mut out, 0, 4096));
        assert_eq!(out, b"hello");
    }

    #[test]
    fn garbage_does_not_panic() {
        let mut x = 0x1234_5678u32;
        for _ in 0..3000 {
            let b: Vec<u8> = (0..200)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                })
                .collect();
            let mut out = Vec::new();
            lzo1x(&b, &mut out, 0, 4096);
            assert!(out.len() <= 4096);
            btrfs(&b, &mut Vec::new(), 65536, 4096);
        }
    }
}
