//! A look inside a file without saving it.

use serde::Serialize;

use crate::bytes::{be16, be32, le16, le32};

/// What a browser may be given to draw. Only formats without scripts, links or
/// other active content: the file comes from an unknown disk.
pub fn image_mime(head: &[u8]) -> Option<&'static str> {
    let has = |o: usize, m: &[u8]| crate::bytes::has(head, o, m);
    match () {
        _ if has(0, b"\xff\xd8\xff") => Some("image/jpeg"),
        _ if has(0, b"\x89PNG\r\n\x1a\n") => Some("image/png"),
        _ if has(0, b"GIF87a") || has(0, b"GIF89a") => Some("image/gif"),
        _ if has(0, b"RIFF") && has(8, b"WEBP") => Some("image/webp"),
        _ if has(0, b"BM") && has(6, &[0; 4]) => Some("image/bmp"),
        _ if has(4, b"ftypavif") => Some("image/avif"),
        _ if has(0, b"\0\0\x01\0") => Some("image/x-icon"),
        _ => None,
    }
}

/// Width and height of a picture the way it is shown: a camera held upright
/// says so in a field of its own. `head` is the beginning of the file, `read`
/// gives up to so many bytes further on.
pub fn dimensions(head: &[u8], read: impl FnMut(u64, usize) -> Vec<u8>) -> Option<[u16; 2]> {
    let h = head;
    let has = |o: usize, m: &[u8]| crate::bytes::has(h, o, m);
    if has(0, b"\xff\xd8\xff") {
        return jpeg_dimensions(h, read);
    }
    let (w, h) = if has(0, b"\x89PNG") && has(12, b"IHDR") {
        (be32(h, 16)?, be32(h, 20)?)
    } else if has(0, b"GIF8") {
        (le16(h, 6)?.into(), le16(h, 8)?.into())
    } else if has(0, b"BM") {
        ((le32(h, 18)? as i32).unsigned_abs(), (le32(h, 22)? as i32).unsigned_abs())
    } else if has(0, b"RIFF") && has(8, b"WEBP") {
        match h.get(12..16)? {
            b"VP8X" => ((le32(h, 24)? & 0xff_ffff) + 1, (le32(h, 26)? >> 8) + 1),
            b"VP8L" => {
                let b = le32(h, 21)?;
                ((b & 0x3fff) + 1, (b >> 14 & 0x3fff) + 1)
            }
            _ => ((le16(h, 26)? & 0x3fff).into(), (le16(h, 28)? & 0x3fff).into()),
        }
    } else if has(4, b"ftyp") {
        let at = memchr::memmem::find(h, b"ispe")?;
        (be32(h, at + 8)?, be32(h, at + 12)?)
    } else {
        return None;
    };
    fit(w, h)
}

/// Only the proportions matter, so what is too large is halved.
fn fit(mut w: u32, mut h: u32) -> Option<[u16; 2]> {
    while w > u16::MAX.into() || h > u16::MAX.into() {
        (w, h) = (w / 2, h / 2);
    }
    (w > 0 && h > 0).then_some([w as u16, h as u16])
}

fn jpeg_dimensions(head: &[u8], mut read: impl FnMut(u64, usize) -> Vec<u8>) -> Option<[u16; 2]> {
    let (mut buf, mut base, mut at) = (head.to_vec(), 0u64, 2u64);
    let mut turn = 1;
    for _ in 0..64 {
        if at + 10 > base + buf.len() as u64 {
            (buf, base) = (read(at, 4096), at);
        }
        let m = buf.get((at - base) as usize..).filter(|m| m.len() >= 10 && m[0] == 0xff)?;
        match m[1] {
            // Any number of these may stand before a marker.
            0xff => {
                at += 1;
                continue;
            }
            0xe1 if m[4..].starts_with(b"Exif\0\0") => turn = orientation(&m[10..]),
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                let (h, w) = (be16(m, 5)?.into(), be16(m, 7)?.into());
                return if turn > 4 { fit(h, w) } else { fit(w, h) };
            }
            0xd9 | 0xda => return None,
            _ => {}
        }
        // What the marker holds is skipped unread.
        at += 2 + u64::from(be16(m, 2)?).max(2);
    }
    None
}

/// The EXIF block of a JPEG. It is reached from marker to marker and never
/// looked for: where a file was written over, another picture may lie in the
/// middle of it, with a block of its own.
pub fn exif_block(jpeg: &[u8]) -> Option<&[u8]> {
    let mut at = 2;
    while let Some(m) = jpeg.get(at..at + 4).filter(|m| m[0] == 0xff && !matches!(m[1], 0xd9 | 0xda)) {
        if m[1] == 0xff {
            at += 1;
            continue;
        }
        let end = at + 2 + usize::from(be16(m, 2)?).max(2);
        let body = &jpeg[at + 4..end.clamp(at + 4, jpeg.len())];
        if m[1] == 0xe1 && body.starts_with(b"Exif\0\0") {
            return Some(&body[6..]);
        }
        at = end;
    }
    None
}

/// Smaller ones are icons, or no pictures at all.
const SMALLEST: usize = 1000;

/// The small picture that a camera put into the header of a photograph, and
/// how it has to be turned. `whole`: nobody has written over the file.
pub fn small_picture(head: &[u8], whole: bool) -> Option<(&[u8], u16)> {
    if head.starts_with(b"\xff\xd8") {
        let block = exif_block(head)?;
        return Some((exif_thumbnail(block)?, orientation(block)));
    }
    let raw = head.starts_with(b"II") || head.starts_with(b"MM") || crate::bytes::has(head, 4, b"ftypcrx");
    raw.then(|| raw_preview(head, whole)).flatten().map(|p| (p, orientation(head)))
}

/// The second directory of the block says where the small picture is.
fn exif_thumbnail(tiff: &[u8]) -> Option<&[u8]> {
    let little = tiff.starts_with(b"II");
    let u16_at = |o: usize| if little { le16(tiff, o) } else { be16(tiff, o) };
    let u32_at = |o: usize| if little { le32(tiff, o) } else { be32(tiff, o) };
    let first = u32_at(4)? as usize;
    let second = u32_at(first.checked_add(2 + 12 * usize::from(u16_at(first)?))?)? as usize;
    let n = usize::from(u16_at(second)?).min(200);
    let field = |tag: u16| {
        let o = (0..n).map(|i| second + 2 + i * 12).find(|&o| u16_at(o) == Some(tag))?;
        if u16_at(o + 2)? == 3 { u16_at(o + 8).map(usize::from) } else { u32_at(o + 8).map(|v| v as usize) }
    };
    let (at, len) = (field(0x201)?, field(0x202)?);
    tiff.get(at..at.checked_add(len)?).filter(|p| p.len() > SMALLEST && p.starts_with(b"\xff\xd8\xff"))
}

/// Every maker of cameras keeps it elsewhere, so it is looked for. A picture
/// of another file, which has taken a part of this one, starts where a block
/// of the disk does, and nothing in this header tells of it.
fn raw_preview(head: &[u8], whole: bool) -> Option<&[u8]> {
    let find = |b: &[u8], what: &[u8]| memchr::memmem::find(b, what);
    let boxes = crate::bytes::has(head, 4, b"ftyp");
    let is_told_of = |at: usize| {
        if boxes {
            let before = &head[at.saturating_sub(32)..at];
            return find(before, b"THMB").or_else(|| find(before, b"PRVW")).is_some();
        }
        // Notes of the maker count from a header of their own.
        let own = [&b"II*\0"[..], b"MM\0*"].into_iter().flat_map(|m| memchr::memmem::find_iter(&head[..at], m).take(4));
        std::iter::once(0).chain(own).any(|from| {
            let v = (at - from) as u32;
            find(&head[..at], &v.to_le_bytes()).or_else(|| find(&head[..at], &v.to_be_bytes())).is_some()
        })
    };
    let mut from = 2;
    while let Some(i) = find(head.get(from..)?, b"\xff\xd8\xff") {
        let at = from + i;
        from = at + 3;
        if (at % 512 == 0 || !whole) && !is_told_of(at) {
            if at % 512 == 0 {
                return None;
            }
            continue;
        }
        if let Some(n) = find(&head[at..], b"\xff\xd9")
            && n > SMALLEST
        {
            return Some(&head[at..at + n + 2]);
        }
    }
    None
}

/// How a picture has to be turned, from its EXIF block: 1 — it stands right,
/// 5 to 8 — it lies on its side.
pub fn orientation(tiff: &[u8]) -> u16 {
    let little = tiff.starts_with(b"II");
    let u16_at = |o: usize| if little { le16(tiff, o) } else { be16(tiff, o) };
    let u32_at = |o: usize| if little { le32(tiff, o) } else { be32(tiff, o) };
    let find = || {
        let at = u32_at(4)? as usize;
        let n = u16_at(at)? as usize;
        (0..n.min(200)).map(|i| at + 2 + i * 12).find(|&o| u16_at(o) == Some(0x112)).and_then(|o| u16_at(o + 8))
    };
    find().filter(|v| (1..=8).contains(v)).unwrap_or(1)
}

/// Sound and video that browsers play.
pub fn media_mime(head: &[u8]) -> Option<&'static str> {
    let has = |o: usize, m: &[u8]| crate::bytes::has(head, o, m);
    match () {
        _ if has(4, b"ftypM4A") => Some("audio/mp4"),
        _ if has(4, b"ftyp") && !has(8, b"heic") && !has(8, b"mif1") && !has(8, b"crx") && !has(8, b"avif") => Some("video/mp4"),
        _ if has(0, b"\x1a\x45\xdf\xa3") => Some("video/webm"),
        _ if has(0, b"ID3") || head.len() > 3 && head[0] == 0xff && matches!(head[1], 0xfb | 0xf3 | 0xf2 | 0xfa) => Some("audio/mpeg"),
        _ if has(0, b"RIFF") && has(8, b"WAVE") => Some("audio/wav"),
        _ if has(0, b"fLaC") => Some("audio/flac"),
        _ if has(0, b"OggS") => Some("audio/ogg"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Text {
    pub encoding: &'static str,
    pub text: String,
}

const CP1251: &str = "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—\u{98}™љ›њќћџ\u{a0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{ad}®Ї°±Ііґµ¶·ё№є»јЅѕїАБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмнопрстуфхцчшщъыьэюя";
const CP866: &str = "АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмноп░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀рстуфхцчшщъыьэюяЁёЄєЇїЎў°∙·√№¤■\u{a0}";

fn table(b: &[u8], high: &str) -> String {
    let t: Vec<char> = high.chars().collect();
    b.iter().map(|&c| if c < 0x80 { c as char } else { t[c as usize - 0x80] }).collect()
}

/// Reads bytes as text if they are text. The end may be cut anywhere.
pub fn text(b: &[u8]) -> Option<Text> {
    if b.is_empty() {
        return None;
    }
    let wide = |b: &[u8], le: bool| {
        let u: Vec<u16> = b.as_chunks().0.iter().map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) }).collect();
        String::from_utf16_lossy(&u)
    };
    if let Some(r) = b.strip_prefix(b"\xff\xfe") {
        return Some(Text { encoding: "UTF-16", text: wide(r, true) });
    }
    if let Some(r) = b.strip_prefix(b"\xfe\xff") {
        return Some(Text { encoding: "UTF-16 BE", text: wide(r, false) });
    }
    let b = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b);
    let odd = b.iter().filter(|&&c| c < 0x20 && !matches!(c, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b)).count();
    // UTF-16 without a mark: every other byte of Latin text is zero.
    if odd * 5 > b.len() * 2 && b.len() >= 8 && b.iter().skip(1).step_by(2).filter(|&&c| c == 0).count() * 10 > b.len() * 4 {
        return Some(Text { encoding: "UTF-16", text: wide(b, true) });
    }
    if odd > 0 {
        return None;
    }
    match std::str::from_utf8(b) {
        Ok(s) => return Some(Text { encoding: "UTF-8", text: s.into() }),
        Err(e) if e.valid_up_to() + 4 > b.len() => return Some(Text { encoding: "UTF-8", text: String::from_utf8_lossy(&b[..e.valid_up_to()]).into_owned() }),
        Err(_) => {}
    }
    let high = b.iter().filter(|&&c| c >= 0x80).count();
    if b.contains(&0x7f) {
        return None;
    }
    // Letters of Russian text: small ones are most frequent, and each code
    // page keeps them in another place.
    let small1251 = b.iter().filter(|&&c| c >= 0xe0).count();
    let small866 = b.iter().filter(|&&c| (0xa0..0xb0).contains(&c) || (0xe0..0xf0).contains(&c)).count();
    if high * 10 > b.len() && small866 * 10 > high * 8 && small866 > small1251 {
        return Some(Text { encoding: "CP866", text: table(b, CP866) });
    }
    if small1251 * 2 > high {
        return Some(Text { encoding: "Windows-1251", text: table(b, CP1251) });
    }
    // A few accented letters are Latin-1; many random high bytes are not text.
    (high * 4 < b.len()).then(|| Text { encoding: "Latin-1", text: b.iter().map(|&c| c as char).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_of_pictures() {
        let none = |_: u64, _: usize| Vec::new();
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend([0, 0, 4, 0, 0, 0, 3, 0, 8]);
        assert_eq!(dimensions(&png, none), Some([1024, 768]));
        assert_eq!(dimensions(b"GIF89a\x40\x01\xf0\0", none), Some([320, 240]));
        assert_eq!(dimensions(b"BM", none), None);
        let mut webp = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0".to_vec();
        webp.extend([0x7f, 0x07, 0, 0x37, 0x04, 0]);
        assert_eq!(dimensions(&webp, none), Some([1920, 1080]));
        assert_eq!(fit(200_000, 100_000), Some([50_000, 25_000]));

        // A photograph taken upright, with a thumbnail before the picture.
        let jpeg = |turn: u8, exif: usize| {
            let mut d = b"\xff\xd8\xff\xe1".to_vec();
            d.extend((exif as u16).to_be_bytes());
            d.extend(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0");
            d.push(turn);
            d.resize(4 + exif, 0xaa);
            d.extend(b"\xff\xff\xc0\0\x11\x08\x0f\xa0\x17\x70\x03\x01\x22\0\x02\x11\x01");
            d
        };
        for (turn, exif, want) in [(1, 100, [6000, 4000]), (6, 100, [4000, 6000]), (8, 30_000, [4000, 6000]), (3, 30_000, [6000, 4000])] {
            let d = jpeg(turn, exif);
            let read = |o: u64, n: usize| d[(o as usize).min(d.len())..(o as usize + n).min(d.len())].to_vec();
            assert_eq!(dimensions(&d[..d.len().min(4096)], read), Some(want), "{turn} {exif}");
        }
        assert_eq!(dimensions(&jpeg(1, 30_000)[..4096], none), None);
    }

    fn picture(len: usize, of: u8) -> Vec<u8> {
        let mut p = b"\xff\xd8\xff\xdb\0\x43".to_vec();
        p.resize(len - 2, of);
        p.extend(b"\xff\xd9");
        p
    }

    /// A photograph with a small picture in its header, turned by 6.
    fn photo(small: &[u8], len: usize) -> Vec<u8> {
        let mut t = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\x1a\0\0\0".to_vec();
        t.extend(b"\x02\0\x01\x02\x04\0\x01\0\0\0\x40\0\0\0\x02\x02\x04\0\x01\0\0\0");
        t.extend((small.len() as u32).to_le_bytes());
        t.resize(0x40, 0);
        t.extend(small);
        let mut d = b"\xff\xd8\xff\xe0\0\x04\0\0\xff\xe1".to_vec();
        d.extend((t.len() as u16 + 8).to_be_bytes());
        d.extend(b"Exif\0\0");
        d.extend(t);
        d.extend(b"\xff\xdb\0\x43");
        d.resize(len, 1);
        d
    }

    #[test]
    fn small_pictures_of_photographs() {
        let small = picture(3000, 7);
        let d = photo(&small, 100_000);
        assert_eq!(small_picture(&d, true), Some((&small[..], 6)));
        assert_eq!(small_picture(&d, false), Some((&small[..], 6)));
        // A damaged header must not lead out of the file.
        for n in 0..600 {
            small_picture(&d[..n], true);
        }
        let mut wrong = d.clone();
        for i in 8..90 {
            for v in [0, 0xff] {
                let was = std::mem::replace(&mut wrong[i], v);
                small_picture(&wrong, true);
                wrong[i] = was;
            }
        }
        assert_eq!(small_picture(b"\x89PNG", true), None);
    }

    /// The place of a deleted photograph was partly taken by another one.
    #[test]
    fn a_picture_of_another_file_is_not_shown() {
        let other = photo(&picture(3000, 9), 40_000);
        let mut plain = picture(90_000, 3);
        plain[45_056..85_056].copy_from_slice(&other);
        assert_eq!((small_picture(&plain, false), exif_block(&plain)), (None, None));
        // The space may be free again, and nobody knows that it was taken.
        assert_eq!(small_picture(&plain, true), None);

        let small = picture(2000, 7);
        let mut mine = photo(&small, 90_000);
        mine[4096..44_096].copy_from_slice(&other);
        assert_eq!(small_picture(&mine, false), Some((&small[..], 6)));
    }

    #[test]
    fn previews_of_raw_photographs() {
        let small = picture(3000, 7);
        let other = picture(5000, 9);
        // The header tells where it is, right on the edge of a block too.
        for at in [700usize, 1024] {
            let mut d = b"II*\0\x08\0\0\0".to_vec();
            d.extend((at as u32).to_le_bytes());
            d.resize(at, 0);
            d.extend(&small);
            d.resize(20_480, 0);
            d.extend(&other);
            assert_eq!(small_picture(&d, false), Some((&small[..], 1)), "{at}");
            d[8..12].fill(0);
            // Not told of: believed only in a whole file and off the edges.
            assert_eq!(small_picture(&d, true), (at == 700).then_some((&small[..], 1)), "{at}");
            assert_eq!(small_picture(&d, false), None, "{at}");
        }
        let mut d = b"\0\0\0\x18ftypcrx \0\0\0\0".to_vec();
        d.resize(1000, 0);
        d.extend(b"THMB\0\0\0\0\0\xa0\0\x78\0\0\x0b\xb8\0\x01\0\0");
        d.extend(&small);
        assert_eq!(small_picture(&d, false), Some((&small[..], 1)));
    }

    #[test]
    fn encodings() {
        let e = |b: &[u8]| text(b).map(|t| (t.encoding, t.text));
        assert_eq!(e("Привет, мир".as_bytes()), Some(("UTF-8", "Привет, мир".into())));
        assert_eq!(e(&"Привет".as_bytes()[..5]), Some(("UTF-8", "Пр".into())));
        let utf16: Vec<u8> = "Hello, world".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(e(&utf16), Some(("UTF-16", "Hello, world".into())));
        let code = |s: &str, t: &str| s.chars().map(|c| if c.is_ascii() { c as u8 } else { 0x80 + t.chars().position(|x| x == c).unwrap() as u8 }).collect::<Vec<u8>>();
        assert_eq!((CP1251.chars().count(), CP866.chars().count()), (128, 128));
        let s = "Съешь ещё этих мягких французских булок";
        assert_eq!(e(&code(s, CP1251)), Some(("Windows-1251", s.into())));
        assert_eq!(e(&code(s, CP866)), Some(("CP866", s.into())));
        assert_eq!(e(b"\x00\x01\x02\x03binary"), None);
        assert_eq!(e(&(128..=255).collect::<Vec<u8>>()[..90]), None);
    }
}
