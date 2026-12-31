//! LZNT1, the NTFS compression format ([MS-XCA] 2.5).

/// Unpacks a compression unit: 4 KiB chunks, each with a 16-bit header.
pub fn decompress(mut input: &[u8], out: &mut Vec<u8>, limit: usize) -> bool {
    while out.len() < limit && input.len() >= 2 {
        let header = u16::from_le_bytes([input[0], input[1]]);
        if header == 0 {
            return true;
        }
        if header >> 12 & 7 != 3 {
            return false;
        }
        let size = (header & 0xfff) as usize + 1;
        let Some(chunk) = input.get(2..2 + size) else { return false };
        input = &input[2 + size..];
        let start = out.len();
        if header & 0x8000 == 0 {
            out.extend_from_slice(chunk);
        } else if !unpack_chunk(chunk, out) {
            // Keep the following chunks at their place.
            out.resize(start + 4096, 0);
            return false;
        }
        // A chunk may stop short; the next one still begins on 4 KiB.
        if out.len() - start < 4096 {
            out.resize((start + 4096).min(limit.max(start)), 0);
        }
    }
    true
}

fn unpack_chunk(c: &[u8], out: &mut Vec<u8>) -> bool {
    let start = out.len();
    let mut i = 0;
    while i < c.len() {
        let tags = c[i];
        i += 1;
        for bit in 0..8 {
            if i >= c.len() {
                return true;
            }
            if tags >> bit & 1 == 0 {
                out.push(c[i]);
                i += 1;
                continue;
            }
            let Some(&hi) = c.get(i + 1) else { return false };
            let token = u16::from_le_bytes([c[i], hi]) as usize;
            i += 2;
            let pos = out.len() - start;
            if pos == 0 || pos >= 4096 {
                return false;
            }
            // The split between offset and length moves as the chunk fills up.
            let mut shift = 12;
            while pos > 1 << (16 - shift) {
                shift -= 1;
            }
            let back = (token >> shift) + 1;
            let len = (token & ((1 << shift) - 1)) + 3;
            if back > pos || pos + len > 4096 {
                return false;
            }
            for _ in 0..len {
                out.push(out[out.len() - back]);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_example() {
        // [MS-XCA] 3.3
        let packed = [
            0x38, 0xb0, 0x88, 0x46, 0x23, 0x20, 0x00, 0x20, 0x47, 0x20, 0x41, 0x00, 0x10, 0xa2, 0x47, 0x01, 0xa0, 0x45, 0x20, 0x44, 0x00, 0x08, 0x45, 0x01, 0x50, 0x79, 0x00, 0xc0,
            0x45, 0x20, 0x05, 0x24, 0x13, 0x88, 0x05, 0xb4, 0x02, 0x4a, 0x44, 0xef, 0x03, 0x58, 0x02, 0x8c, 0x09, 0x16, 0x01, 0x48, 0x45, 0x00, 0xbe, 0x00, 0x9e, 0x00, 0x04, 0x01,
            0x18, 0x90, 0x00,
        ];
        let want = "F# F# G A A G F# E D D E F# F# E E F# F# G A A G F# E D D E F# E D D E E F# D E F# G F# D E F# G F# E D E A F# F# G A A G F# E D D E F# E D D\0";
        let mut out = Vec::new();
        assert!(decompress(&packed, &mut out, 4096));
        assert_eq!(&out[..want.len()], want.as_bytes());
        assert!(out[want.len()..].iter().all(|&b| b == 0));
    }

    #[test]
    fn garbage_does_not_panic() {
        for seed in 0..2000u32 {
            let mut x = seed.wrapping_mul(2654435761) | 1;
            let b: Vec<u8> = (0..300)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                })
                .collect();
            let mut b2 = b.clone();
            b2[1] = 0xb0 | (b2[1] & 1);
            for s in [&b, &b2] {
                let mut out = Vec::new();
                decompress(s, &mut out, 65536);
                assert!(out.len() <= 65536 + 4096);
            }
        }
    }
}
