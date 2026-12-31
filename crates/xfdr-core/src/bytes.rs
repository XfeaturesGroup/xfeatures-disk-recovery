//! Bounds-checked integer reads.
//!
//! Every number in this crate comes from a disk that may be damaged, so no
//! parser indexes a slice directly: a field outside the buffer is `None`.

macro_rules! getter {
    ($name:ident, $ty:ty, $from:ident) => {
        #[inline]
        pub fn $name(b: &[u8], off: usize) -> Option<$ty> {
            const N: usize = size_of::<$ty>();
            let end = off.checked_add(N)?;
            Some(<$ty>::$from(b.get(off..end)?.try_into().ok()?))
        }
    };
}

getter!(le16, u16, from_le_bytes);
getter!(le32, u32, from_le_bytes);
getter!(le64, u64, from_le_bytes);
getter!(be16, u16, from_be_bytes);
getter!(be32, u32, from_be_bytes);
getter!(be64, u64, from_be_bytes);

#[inline]
pub fn u8_at(b: &[u8], off: usize) -> Option<u8> {
    b.get(off).copied()
}

#[inline]
pub fn be24(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off.checked_add(3)?)?;
    Some(u32::from_be_bytes([0, s[0], s[1], s[2]]))
}

#[inline]
pub fn slice(b: &[u8], off: usize, len: usize) -> Option<&[u8]> {
    b.get(off..off.checked_add(len)?)
}

#[inline]
pub fn has(b: &[u8], off: usize, magic: &[u8]) -> bool {
    slice(b, off, magic.len()) == Some(magic)
}

/// UTF-16LE text; unpaired surrogates become U+FFFD instead of failing.
pub fn utf16le(b: &[u8]) -> String {
    let units = b.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c));
    char::decode_utf16(units).map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// Text up to the first NUL, trimmed; control characters are dropped.
pub fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
}

/// A GUID as Windows and GPT store it: the first three fields little-endian.
pub fn guid_le(b: &[u8]) -> Option<String> {
    let d = slice(b, 0, 16)?;
    Some(format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        le32(d, 0)?,
        le16(d, 4)?,
        le16(d, 6)?,
        d[8],
        d[9],
        d[10],
        d[11],
        d[12],
        d[13],
        d[14],
        d[15]
    ))
}

/// A UUID stored in byte order, as Linux file systems do.
pub fn uuid_be(b: &[u8]) -> Option<String> {
    let d = slice(b, 0, 16)?;
    let h = hex(d);
    Some(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
}

pub fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(D[(x >> 4) as usize] as char);
        s.push(D[(x & 15) as usize] as char);
    }
    s
}

/// Text in some encoding: nothing in it that is not a letter or a space.
pub fn is_plain(b: &[u8]) -> bool {
    !b.is_empty() && b.iter().all(|&c| c >= 0x20 && c != 0x7f || matches!(c, b'\t' | b'\n' | b'\r' | 0x0c))
}

/// Text in UTF-8, maybe cut in the middle of a letter; zeros may follow it.
pub fn is_text(b: &[u8]) -> bool {
    let b = &b[..b.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1)];
    is_plain(b) && (std::str::from_utf8(b).is_ok() || std::str::from_utf8(b).is_err_and(|e| e.valid_up_to() + 4 > b.len()))
}

#[inline]
pub fn is_zero(b: &[u8]) -> bool {
    // Whole words first: this runs over every free sector of the disk.
    let (words, tail) = b.as_chunks::<16>();
    words.iter().all(|w| u128::from_ne_bytes(*w) == 0) && tail.iter().all(|&x| x == 0)
}

const fn crc_table(poly: u32) -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { poly ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC32: [u32; 256] = crc_table(0xEDB8_8320);
static CRC32C: [u32; 256] = crc_table(0x82F6_3B78);

fn crc(table: &[u32; 256], seed: u32, b: &[u8]) -> u32 {
    b.iter().fold(seed, |c, &x| table[((c ^ x as u32) & 0xff) as usize] ^ (c >> 8))
}

/// CRC-32 (zlib, GPT, PNG).
pub fn crc32(b: &[u8]) -> u32 {
    !crc(&CRC32, !0, b)
}

/// CRC-32C (Btrfs, XFS).
pub fn crc32c(b: &[u8]) -> u32 {
    !crc(&CRC32C, !0, b)
}

pub fn human_size(n: u64) -> String {
    size_in(n, &["B", "KB", "MB", "GB", "TB", "PB"], '.')
}

pub fn human_size_ru(n: u64) -> String {
    size_in(n, &["Б", "КБ", "МБ", "ГБ", "ТБ", "ПБ"], ',')
}

/// Powers of 1024, as Explorer and most file managers show them.
pub fn size_in(n: u64, units: &[&str; 6], point: char) -> String {
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    let digits = if i == 0 || v >= 100.0 { 0 } else { 1 };
    format!("{v:.digits$} {}", units[i]).replace('.', &point.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_outside_the_buffer_are_none() {
        assert_eq!(le32(&[1, 2, 3], 0), None);
        assert_eq!(le32(&[1, 0, 0, 0], 0), Some(1));
        assert_eq!(le64(&[0; 16], usize::MAX), None);
        assert_eq!(slice(&[0; 4], usize::MAX, 2), None);
        assert_eq!(be24(&[0, 1, 2], 0), Some(0x0102));
    }

    #[test]
    fn zero_check() {
        assert!(is_zero(&[0; 4096]));
        assert!(is_zero(&[]));
        for i in [0, 15, 16, 17, 4095] {
            let mut b = vec![0u8; 4096];
            b[i] = 1;
            assert!(!is_zero(&b), "{i}");
        }
        assert!(!is_zero(&[0, 0, 1]));
    }

    #[test]
    fn checksums() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!((human_size(1536), human_size_ru(1536)), ("1.5 KB".into(), "1,5 КБ".into()));
        assert_eq!(human_size(500 * 1024 * 1024), "500 MB");
    }
}
