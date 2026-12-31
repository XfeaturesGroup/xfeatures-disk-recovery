//! Pictures, video and sound.

use super::{Hit, View};
use crate::bytes::{be16, be32, crc32, le16, le32};

fn sized(v: &View, n: u64) -> Option<Hit> {
    if n <= v.len() { Hit::done(n) } else { Hit::cut(v.len()) }
}

/// JPEG: marker segments, then entropy-coded data up to the end marker.
pub fn jpeg(v: &mut View) -> Option<Hit> {
    let mut at = 2u64;
    let mut scans = 0;
    let mut frame = false;
    loop {
        let Some(m) = v.get(at, 2).map(|b| [b[0], b[1]]) else { return if scans > 0 { Hit::cut(v.len()) } else { None } };
        if m[0] != 0xff {
            return if scans > 0 { Hit::cut(at) } else { None };
        }
        match m[1] {
            0xff => at += 1,
            0xd9 => return if scans > 0 { Hit::done(at + 2) } else { None },
            0x01 | 0xd0..=0xd7 => at += 2,
            0xc0..=0xcf | 0xda..=0xfe => {
                let n = v.be16(at + 2)? as u64;
                if n < 2 {
                    return None;
                }
                let sos = m[1] == 0xda;
                frame |= matches!(m[1], 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf);
                at += 2 + n;
                if sos {
                    if !frame {
                        return None;
                    }
                    scans += 1;
                    at = match entropy_end(v, at) {
                        Ok(e) => e,
                        Err(e) => return Hit::cut(e),
                    };
                }
            }
            _ => return if scans > 0 { Hit::cut(at) } else { None },
        }
    }
}

/// The next real marker after compressed data, or where the data ends without
/// one. Every few hundred bytes of it there is an `ff`: a megabyte without any
/// is something else.
fn entropy_end(v: &mut View, mut at: u64) -> Result<u64, u64> {
    let mut last = at;
    loop {
        let b = v.upto(at, 64 * 1024);
        if b.len() < 2 {
            return Err(v.len());
        }
        let mut i = 0;
        while let Some(p) = memchr::memchr(0xff, &b[i..b.len() - 1]) {
            i += p;
            last = at + i as u64;
            match b[i + 1] {
                0x00 | 0xd0..=0xd7 => i += 2,
                0xff => i += 1,
                _ => return Ok(at + i as u64),
            }
            if i >= b.len() - 1 {
                break;
            }
        }
        at += b.len() as u64 - 1;
        if at - last > super::view::VOID as u64 {
            return Err(last);
        }
    }
}

pub fn png(v: &mut View) -> Option<Hit> {
    let mut at = 8u64;
    let mut first = true;
    loop {
        let Some(h) = v.get(at, 8).map(<[u8]>::to_vec) else { return if first { None } else { Hit::cut(v.len()) } };
        let n = be32(&h, 0)? as u64;
        let kind = &h[4..8];
        let ok = kind.iter().all(u8::is_ascii_alphabetic) && n < 1 << 31 && (!first || kind == b"IHDR" && n == 13);
        // Checksums tell a whole picture from one mixed with another file.
        let crc = if ok { chunk_crc(v, at + 4, n + 4) } else { None };
        if !ok || crc.is_none() || crc != v.be32(at + 8 + n) {
            return if first { None } else { Hit::cut(at.min(v.len())) };
        }
        first = false;
        at += 12 + n;
        if kind == b"IEND" {
            return Hit::done(at);
        }
    }
}

fn chunk_crc(v: &mut View, mut at: u64, mut n: u64) -> Option<u32> {
    if at + n > v.len() {
        return None;
    }
    if n < 256 {
        return Some(crc32(v.get(at, n as usize)?));
    }
    let mut c = flate2::Crc::new();
    while n > 0 {
        let k = n.min(64 * 1024) as usize;
        c.update(v.get(at, k)?);
        at += k as u64;
        n -= k as u64;
    }
    Some(c.sum())
}

pub fn gif(v: &mut View) -> Option<Hit> {
    let f = v.u8(10)?;
    if v.le16(6)? == 0 || v.le16(8)? == 0 {
        return None;
    }
    let mut at = 13 + if f & 0x80 != 0 { 3u64 << ((f & 7) + 1) } else { 0 };
    let mut frames = 0;
    loop {
        let Some(b) = v.u8(at) else { return if frames > 0 { Hit::cut(v.len()) } else { None } };
        let start = at;
        // Each point takes twelve bits at most.
        let mut most = 1u64 << 20;
        match b {
            0x3b => return if frames > 0 { Hit::done(at + 1) } else { None },
            0x21 => at += 2,
            0x2c => {
                let f = v.u8(at + 9)?;
                most += u64::from(v.le16(at + 5)?) * u64::from(v.le16(at + 7)?) * 2;
                at += 10 + if f & 0x80 != 0 { 3u64 << ((f & 7) + 1) } else { 0 } + 1;
                frames += 1;
            }
            _ => return if frames > 0 { Hit::cut(at) } else { None },
        }
        // Data sub-blocks, each with its length, up to an empty one.
        loop {
            let Some(n) = v.u8(at) else { return if frames > 0 { Hit::cut(v.len()) } else { None } };
            at += 1 + n as u64;
            if n == 0 {
                break;
            }
            if at - start > most {
                return if frames > 0 { Hit::cut(at) } else { None };
            }
        }
    }
}

pub fn bmp(v: &mut View) -> Option<Hit> {
    let h = v.get(0, 34)?.to_vec();
    let (size, data, info) = (le32(&h, 2)? as u64, le32(&h, 10)? as u64, le32(&h, 14)?);
    let planes = if info == 12 { le16(&h, 22)? } else { le16(&h, 26)? };
    let bpp = if info == 12 { le16(&h, 24)? } else { le16(&h, 28)? };
    if !matches!(info, 12 | 40 | 52 | 56 | 64 | 108 | 124) || planes != 1 || !matches!(bpp, 0 | 1 | 2 | 4 | 8 | 16 | 24 | 32) || le32(&h, 6)? != 0 {
        return None;
    }
    if data < 14 + info as u64 || data > 4096 || size <= data {
        return None;
    }
    if info != 12 && le32(&h, 30)? == 0 {
        // Uncompressed: the size follows from the dimensions.
        let (w, hh) = (le32(&h, 18)? as i32, le32(&h, 22)? as i32);
        let row = (w.unsigned_abs() as u64 * bpp as u64).div_ceil(32) * 4;
        let want = data + row * hh.unsigned_abs() as u64;
        if w <= 0 || hh == 0 || size < want || size > want + 4096 {
            return None;
        }
    }
    sized(v, size)
}

/// TIFF and the camera formats built on it. The size is the end of the last
/// piece any directory points to.
pub fn tiff(v: &mut View) -> Option<Hit> {
    let head = v.get(0, 16)?.to_vec();
    let little = head[0] == b'I';
    let n16 = |v: &mut View, o: u64| if little { v.le16(o) } else { v.be16(o) };
    let n32 = |v: &mut View, o: u64| if little { v.le32(o) } else { v.be32(o) };
    let mut todo = vec![n32(v, 4)? as u64];
    let mut seen = std::collections::HashSet::new();
    let mut end = 0u64;
    let mut ext = match &head[2..4] {
        b"RO" => Some("orf"),
        b"U\0" => Some("rw2"),
        _ if &head[8..10] == b"CR" => Some("cr2"),
        _ => None,
    };
    let mut cut = false;
    let mut dirs = 0;
    while let Some(ifd) = todo.pop() {
        if ifd < 8 || !seen.insert(ifd) || seen.len() > 200 {
            continue;
        }
        let Some(n) = n16(v, ifd) else {
            cut = true;
            continue;
        };
        if n == 0 || n > 1000 {
            if dirs == 0 {
                return None;
            }
            continue;
        }
        let mut offsets: Vec<u64> = Vec::new();
        let mut counts: Vec<u64> = Vec::new();
        for i in 0..n as u64 {
            let e = ifd + 2 + i * 12;
            let (Some(tag), Some(ty), Some(count)) = (n16(v, e), n16(v, e + 2), n32(v, e + 4)) else {
                cut = true;
                break;
            };
            let unit = match ty {
                1 | 2 | 6 | 7 => 1u64,
                3 | 8 => 2,
                4 | 9 | 11 | 13 => 4,
                5 | 10 | 12 => 8,
                _ if dirs == 0 => return None,
                _ => continue,
            };
            let bytes = unit * count as u64;
            let at = if bytes <= 4 { e + 8 } else { n32(v, e + 8)? as u64 };
            if bytes > 4 {
                end = end.max(at.saturating_add(bytes));
            }
            let values = |v: &mut View| -> Vec<u64> {
                (0..(count as u64).min(1 << 20)).map_while(|k| if unit == 2 { n16(v, at + k * 2).map(u64::from) } else { n32(v, at + k * 4).map(u64::from) }).collect()
            };
            match tag {
                // Strips, tiles, embedded previews.
                273 | 324 | 513 => offsets.extend(values(v)),
                279 | 325 | 514 => counts.extend(values(v)),
                330 | 34665 | 34853 => todo.extend(values(v)),
                271 if ext.is_none() => {
                    let make = String::from_utf8_lossy(v.upto(at, bytes.min(32) as usize)).to_uppercase();
                    ext = [("NIKON", "nef"), ("SONY", "arw"), ("PENTAX", "pef"), ("SAMSUNG", "srw")].into_iter().find(|m| make.starts_with(m.0)).map(|m| m.1);
                }
                50706 => ext = Some("dng"),
                _ => {}
            }
        }
        for (o, c) in offsets.iter().zip(&counts) {
            end = end.max(o.saturating_add(*c));
        }
        dirs += 1;
        end = end.max(ifd + 2 + n as u64 * 12 + 4);
        if let Some(next) = n32(v, ifd + 2 + n as u64 * 12) {
            todo.push(next as u64);
        }
    }
    if dirs == 0 {
        return None;
    }
    let h = if cut { Hit::cut(end.min(v.len())) } else { sized(v, end) }?;
    Some(match ext {
        Some(e) => h.ext(e),
        None => h,
    })
}

pub fn raf(v: &mut View) -> Option<Hit> {
    let mut end = 0;
    for o in [84, 92, 100] {
        end = end.max(v.be32(o)? as u64 + v.be32(o + 4)? as u64);
    }
    if end < 160 { None } else { sized(v, end) }
}

pub fn psd(v: &mut View) -> Option<Hit> {
    let big = match v.be16(4)? {
        1 => false,
        2 => true,
        _ => return None,
    };
    let h = v.get(0, 26)?.to_vec();
    let (channels, rows, cols, depth) = (be16(&h, 12)? as u64, be32(&h, 14)? as u64, be32(&h, 18)? as u64, be16(&h, 22)? as u64);
    if h[6..12] != [0; 6] || !(1..=56).contains(&channels) || rows == 0 || cols == 0 || rows > 300_000 || cols > 300_000 || !matches!(depth, 1 | 8 | 16 | 32) {
        return None;
    }
    let mut at = 26u64;
    at += 4 + v.be32(at)? as u64;
    at += 4 + v.be32(at)? as u64;
    at += if big { 8 + v.be64(at)? } else { 4 + v.be32(at)? as u64 };
    if at >= v.len() {
        return Hit::cut(v.len());
    }
    let row = (cols * depth).div_ceil(8);
    let end = match v.be16(at)? {
        0 => at + 2 + row * rows * channels,
        1 => {
            let lines = rows * channels;
            let w = if big { 4 } else { 2 };
            let mut sum = 0u64;
            for i in 0..lines {
                let Some(n) = (if big { v.be32(at + 2 + i * 4).map(u64::from) } else { v.be16(at + 2 + i * 2).map(u64::from) }) else { return Hit::cut(v.len()) };
                sum += n;
            }
            at + 2 + lines * w + sum
        }
        _ => return Hit::open(v.len()),
    };
    sized(v, end).map(|h| if big { h.ext("psb") } else { h })
}

pub fn ico(v: &mut View) -> Option<Hit> {
    let n = v.le16(4)? as u64;
    if !(1..=64).contains(&n) {
        return None;
    }
    let mut end = 6 + n * 16;
    let table = end;
    for i in 0..n {
        let e = v.get(6 + i * 16, 16)?.to_vec();
        let (planes, bpp, size, off) = (le16(&e, 4)?, le16(&e, 6)?, le32(&e, 8)? as u64, le32(&e, 12)? as u64);
        if e[3] != 0 || planes > 1 || !matches!(bpp, 0 | 1 | 4 | 8 | 16 | 24 | 32) || size < 40 || off < table {
            return None;
        }
        // Each picture is a PNG or a bitmap without its file header.
        if !(v.has(off, b"\x89PNG") || v.le32(off) == Some(40)) {
            return None;
        }
        end = end.max(off + size);
    }
    sized(v, end)
}

pub fn riff(v: &mut View) -> Option<Hit> {
    let ext = match v.get(8, 4)? {
        b"WAVE" => "wav",
        b"AVI " => "avi",
        b"WEBP" => "webp",
        b"ACON" => "ani",
        b"RMID" => "mid",
        _ => return None,
    };
    let mut n = v.le32(4)? as u64;
    if v.has(0, b"RF64") {
        n = v.le64(20)?;
    }
    if n < 4 {
        return None;
    }
    let mut end = 8 + n.checked_next_multiple_of(2)?;
    // An interrupted recording leaves the size at its placeholder.
    if n >= 0xffff_fff0 {
        return Hit::cut(v.len()).map(|h| h.ext(ext));
    }
    // AVI files over 1 GiB continue in further RIFF chunks.
    while ext == "avi" && v.has(end, b"RIFF") && v.has(end + 8, b"AVIX") {
        end += 8 + (v.le32(end + 4)? as u64).next_multiple_of(2);
    }
    // The padding byte may be missing at the very end.
    if end == v.len() + 1 {
        end -= 1;
    }
    sized(v, end).map(|h| h.ext(ext))
}

const TOP_BOXES: &[&[u8; 4]] = &[
    b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"uuid", b"meta", b"moof", b"mfra", b"sidx", b"styp", b"udta", b"PICT", b"idat", b"ssix", b"prft", b"emsg",
    b"inst", b"beam", b"jp2h", b"jp2c", b"xml ",
];

pub fn isobmff(v: &mut View) -> Option<Hit> {
    let brand = if v.has(4, b"ftyp") { v.get(8, 4)?.to_vec() } else { b"qt  ".to_vec() };
    let ext = match &brand[..] {
        b"qt  " => "mov",
        b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => "heic",
        b"avif" | b"avis" => "avif",
        b"crx " => "cr3",
        b"M4A " | b"M4B " | b"M4P " => "m4a",
        b"M4V " | b"M4VH" | b"M4VP" => "m4v",
        [b'3', b'g', b'p', _] => "3gp",
        [b'3', b'g', b'2', _] => "3g2",
        _ => "mp4",
    };
    let (end, seen, ok) = boxes(v, 0)?;
    // An index and data: without either one nothing can be played.
    let whole = seen.contains(b"moov") && (seen.contains(b"mdat") || seen.contains(b"moof")) || seen.contains(b"meta") && ok;
    if !seen.contains(b"ftyp") && !seen.contains(b"moov") {
        return None;
    }
    let h = if ok && whole { Hit::done(end) } else { Hit::cut(end) }?;
    Some(h.ext(ext))
}

/// Walks top-level boxes: `(end, kinds seen, ended cleanly)`.
fn boxes(v: &mut View, mut at: u64) -> Option<(u64, Vec<[u8; 4]>, bool)> {
    let mut seen = Vec::new();
    let mut n = 0;
    while let Some(h) = v.get(at, 8) {
        let kind: [u8; 4] = h[4..8].try_into().ok()?;
        let mut size = be32(h, 0)? as u64;
        if !TOP_BOXES.contains(&&kind) || kind == *b"ftyp" && n > 0 {
            break;
        }
        let min = if size == 1 {
            size = v.be64(at + 8)?;
            16
        } else {
            8
        };
        if size == 0 {
            // "Up to the end of the file", which nobody wrote down.
            seen.push(kind);
            return Some((v.len(), seen, false));
        }
        if size < min || kind == *b"ftyp" && size > 4096 {
            break;
        }
        seen.push(kind);
        n += 1;
        at = at.checked_add(size)?;
        if at > v.len() {
            return Some((v.len(), seen, false));
        }
    }
    (n >= 2).then_some((at, seen, true))
}

pub fn jp2(v: &mut View) -> Option<Hit> {
    let (end, seen, ok) = boxes(v, 12)?;
    if !seen.contains(b"jp2c") {
        return None;
    }
    if ok { Hit::done(end) } else { Hit::open(end) }
}

/// EBML variable-length number: `(value, bytes)`; `None` value — "unknown size".
fn vint(v: &mut View, at: u64, keep_marker: bool) -> Option<(Option<u64>, u64)> {
    let first = v.u8(at)?;
    let n = first.leading_zeros() as u64 + 1;
    if n > 8 {
        return None;
    }
    let b = v.get(at, n as usize)?;
    let mut x = b.iter().fold(0u64, |a, &c| a << 8 | c as u64);
    if !keep_marker {
        let mask = if n == 8 { (1u64 << 56) - 1 } else { (1u64 << (7 * n)) - 1 };
        x &= mask;
        if x == mask {
            return Some((None, n));
        }
    }
    Some((Some(x), n))
}

pub fn matroska(v: &mut View) -> Option<Hit> {
    let (n, l) = vint(v, 4, false)?;
    let head_end = 4 + l + n.filter(|&n| n < 4096)?;
    let head = v.get(0, head_end as usize)?;
    let ext = if memchr::memmem::find(head, b"webm").is_some() {
        "webm"
    } else if memchr::memmem::find(head, b"matroska").is_some() {
        "mkv"
    } else {
        return None;
    };
    let mut at = head_end;
    // Padding may stand before the segment.
    while v.u8(at)? == 0xec {
        let (n, l) = vint(v, at + 1, false)?;
        at += 1 + l + n?;
    }
    if !v.has(at, b"\x18\x53\x80\x67") {
        return None;
    }
    let (n, l) = vint(v, at + 4, false)?;
    at += 4 + l;
    if let Some(n) = n {
        return sized(v, at.checked_add(n)?).map(|h| h.ext(ext));
    }
    // A live recording: the size is unknown, so its parts are walked.
    while let Some((Some(id), a)) = vint(v, at, true) {
        if !matches!(
            id,
            0x114D_9B74 | 0x1549_A966 | 0x1654_AE6B | 0x1F43_B675 | 0x1C53_BB6B | 0x1941_A469 | 0x1043_A770 | 0x1254_C367 | 0xEC | 0xBF | 0xA3 | 0xA0 | 0xE7 | 0xA7 | 0xAB
        ) {
            break;
        }
        let Some((n, b)) = vint(v, at + a, false) else { break };
        at += a + b + if id == 0x1F43_B675 { n.unwrap_or(0) } else { n? };
    }
    Hit::cut(at.min(v.len())).map(|h| h.ext(ext))
}

pub fn flv(v: &mut View) -> Option<Hit> {
    if v.u8(4)? & !5 != 0 || v.be32(5)? != 9 {
        return None;
    }
    let mut at = 13u64;
    let mut n = 0;
    while let Some(t) = v.get(at, 11) {
        let size = u32::from_be_bytes([0, t[1], t[2], t[3]]) as u64;
        if !matches!(t[0], 8 | 9 | 18) || t[8..11] != [0; 3] {
            break;
        }
        // Every tag is followed by its own size.
        if v.be32(at + 11 + size) != Some(size as u32 + 11) {
            break;
        }
        at += 15 + size;
        n += 1;
    }
    match n {
        0 => None,
        _ if v.len() - at.min(v.len()) < 11 && !crate::bytes::is_zero(v.upto(at, 11)) => Hit::cut(v.len()),
        _ => Hit::done(at),
    }
}

pub fn asf(v: &mut View) -> Option<Hit> {
    const FILE_PROPS: &[u8] = b"\xa1\xdc\xab\x8c\x47\xa9\xcf\x11\x8e\xe4\x00\xc0\x0c\x20\x53\x65";
    const VIDEO: &[u8] = b"\xc0\xef\x19\xbc\x4d\x5b\xcf\x11\xa8\xfd\x00\x80\x5f\x5c\x44\x2b";
    let n = v.le64(16)?;
    if !(30..=16 << 20).contains(&n) {
        return None;
    }
    let p = v.find(30, n, FILE_PROPS)?;
    let size = v.le64(p + 40)?;
    let video = v.find(30, n, VIDEO).is_some();
    if size < n {
        return Hit::open(v.len());
    }
    sized(v, size).map(|h| if video { h } else { h.ext("wma") })
}

pub fn mpeg_ps(v: &mut View) -> Option<Hit> {
    let mut at = 0u64;
    let mut n = 0u32;
    while let Some(h) = v.get(at, 4).map(|b| [b[0], b[1], b[2], b[3]]) {
        if h[..3] != [0, 0, 1] {
            // Discs pad packs with zeros.
            let z = v.upto(at, 4096).iter().take_while(|c| **c == 0).count() as u64;
            if (2..4096).contains(&z) && v.has(at + z - 2, &[0, 0, 1]) {
                at += z - 2;
                continue;
            }
            break;
        }
        at += match h[3] {
            0xb9 => return if n > 4 { Hit::done(at + 4) } else { None },
            0xba => match v.u8(at + 4)? >> 6 {
                1 => 14 + (v.u8(at + 13)? & 7) as u64,
                _ => 12,
            },
            0xbb..=0xff => 6 + v.be16(at + 4)? as u64,
            _ => break,
        };
        n += 1;
    }
    if n > 16 { Hit::cut(at.min(v.len())).map(|h| h.sure(at)) } else { None }
}

pub fn mpeg_ts(v: &mut View) -> Option<Hit> {
    // 188-byte packets; cameras and Blu-ray put 4 bytes before each.
    let (step, lead, ext) = if v.u8(0)? == 0x47 && v.u8(188)? == 0x47 { (188u64, 0u64, "ts") } else { (192, 4, "m2ts") };
    let mut n = 0u64;
    let mut table = false;
    while let Some(p) = v.get(n * step + lead, 4) {
        if p[0] != 0x47 || p[1] & 0x80 != 0 {
            break;
        }
        table |= p[1] & 0x1f == 0 && p[2] == 0;
        n += 1;
        // A piece from the middle: every packet of it looks like a beginning,
        // and each would be followed to the very end.
        if n == 200 && !table {
            return None;
        }
    }
    if n < 24 || !table { None } else { Hit::done(n * step).map(|h| h.ext(ext)) }
}

/// Length of an MPEG audio frame, layers I–III.
fn mpeg_frame(h: u32) -> Option<u64> {
    if h >> 21 != 0x7ff {
        return None;
    }
    let (ver, layer, br, sr, pad) = (h >> 19 & 3, h >> 17 & 3, (h >> 12 & 15) as usize, (h >> 10 & 3) as usize, h >> 9 & 1);
    if ver == 1 || layer != 1 || br == 0 || br == 15 || sr == 3 {
        return None;
    }
    const V1: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const V2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let rate = [44100, 48000, 32000][sr]
        >> if ver == 3 {
            0
        } else if ver == 2 {
            1
        } else {
            2
        };
    let (kbps, k) = if ver == 3 { (V1[br], 144_000) } else { (V2[br], 72_000) };
    Some((k * kbps / rate + pad) as u64)
}

pub fn mp3(v: &mut View) -> Option<Hit> {
    let mut at = 0u64;
    let tagged = v.has(0, b"ID3");
    if tagged {
        let h = v.get(0, 10)?;
        if h[3] > 4 || h[6..10].iter().any(|b| b & 0x80 != 0) {
            return None;
        }
        at = 10 + h[6..10].iter().fold(0u64, |a, &b| a << 7 | b as u64) + if h[5] & 0x10 != 0 { 10 } else { 0 };
        // Some writers pad with zeros after the tag.
        let z = v.upto(at, 4096).iter().take_while(|c| **c == 0).count() as u64;
        at += z;
    }
    let mut n = 0u32;
    while let Some(l) = v.be32(at).and_then(mpeg_frame) {
        if at + l > v.len() {
            return if n > 16 { Hit::cut(v.len()) } else { None };
        }
        at += l;
        n += 1;
    }
    // Without a tag two bytes of signature are not enough; many frames are.
    if n < if tagged { 3 } else { 24 } {
        return None;
    }
    if v.has(at, b"TAG") {
        at += 128;
    }
    sized(v, at)
}

pub fn adts(v: &mut View) -> Option<Hit> {
    let mut at = 0u64;
    let mut n = 0;
    while let Some(h) = v.get(at, 7) {
        let l = ((h[3] & 3) as u64) << 11 | (h[4] as u64) << 3 | h[5] as u64 >> 5;
        if h[0] != 0xff || h[1] & 0xf6 != 0xf0 || h[2] >> 2 & 15 > 12 || l < 7 {
            break;
        }
        at += l;
        n += 1;
    }
    if n < 24 { None } else { sized(v, at) }
}

fn crc8(b: &[u8]) -> u8 {
    b.iter().fold(0u8, |mut c, &x| {
        c ^= x;
        for _ in 0..8 {
            c = if c & 0x80 != 0 { c << 1 ^ 7 } else { c << 1 };
        }
        c
    })
}

fn crc16_step(c: u16, x: u8) -> u16 {
    let mut c = c ^ (x as u16) << 8;
    for _ in 0..8 {
        c = if c & 0x8000 != 0 { c << 1 ^ 0x8005 } else { c << 1 };
    }
    c
}

/// Length of a FLAC frame header if one is valid here.
fn flac_header(b: &[u8]) -> Option<usize> {
    if b.len() < 16 || b[0] != 0xff || b[1] & 0xfe != 0xf8 || b[2] >> 4 == 0 || b[2] & 15 == 15 || b[3] & 1 != 0 || b[3] >> 4 > 10 {
        return None;
    }
    let extra = match b[4].leading_ones() {
        0 => 0,
        n @ 2..=7 => n as usize - 1,
        _ => return None,
    };
    let mut n = 5 + extra;
    n += match b[2] >> 4 {
        6 => 1,
        7 => 2,
        _ => 0,
    };
    n += match b[2] & 15 {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    (crc8(b.get(..n)?) == *b.get(n)?).then_some(n + 1)
}

/// Frames have no length field: each ends where its checksum fits and the
/// next one (or the end of the file) begins.
pub fn flac(v: &mut View) -> Option<Hit> {
    let mut at = 4u64;
    loop {
        let h = v.get(at, 4)?;
        let (last, kind, n) = (h[0] & 0x80 != 0, h[0] & 0x7f, u32::from_be_bytes([0, h[1], h[2], h[3]]) as u64);
        if at == 4 && (kind != 0 || n != 34) || kind > 126 {
            return None;
        }
        at += 4 + n;
        if last {
            break;
        }
    }
    let largest = v.get(8, 10).map(|b| u32::from_be_bytes([0, b[7], b[8], b[9]]) as u64).filter(|&n| n > 0).unwrap_or(512 << 10);
    let mut frames = 0;
    'frame: loop {
        if flac_header(v.upto(at, 16)).is_none() {
            break;
        }
        // Places where this frame may end if it is the last one.
        let mut ends: Vec<u64> = Vec::new();
        let (mut crc, mut i, mut run) = (0u16, 0u64, false);
        while i <= largest {
            let b = v.upto(at + i, 32 * 1024 + 16);
            if b.is_empty() {
                break;
            }
            let body = b.len().saturating_sub(16).max(1);
            for k in 0..body {
                // The checksum of a frame with its checksum appended is zero.
                crc = crc16_step(crc, b[k]);
                let hit = crc == 0 && i + k as u64 > 10;
                if hit && flac_header(&b[k + 1..]).is_some() {
                    at += i + k as u64 + 1;
                    frames += 1;
                    continue 'frame;
                }
                // Zeros after the end keep the checksum at zero.
                if hit && !run {
                    ends.push(at + i + k as u64 + 1);
                }
                run = hit;
            }
            i += body as u64;
        }
        // Of several matches the real end is the one followed by the empty
        // rest of a sector.
        let slack = |v: &mut View, e: u64| crate::bytes::is_zero(v.upto(e, (e.next_multiple_of(512) - e) as usize));
        if let Some(e) = ends.iter().copied().find(|&e| slack(v, e)) {
            return Hit::done(e);
        }
        return match ends.first() {
            Some(&e) => Hit::cut(e),
            None if frames > 0 => Hit::cut(at),
            None => None,
        };
    }
    if frames == 0 { None } else { Hit::cut(at) }
}

/// When a picture was taken, from its EXIF block: "2024:05:03 14:22:10".
pub fn exif_time(v: &mut View) -> Option<i64> {
    let b = v.upto(0, 64 * 1024);
    let t = if b.starts_with(b"\xff\xd8") { crate::preview::exif_block(b)? } else { b };
    // Digits and separators at fixed places; the first match is good enough.
    let ok = |s: &[u8]| {
        s.iter().enumerate().all(|(i, c)| match i {
            4 | 7 | 13 | 16 => *c == b':',
            10 => *c == b' ',
            _ => c.is_ascii_digit(),
        })
    };
    let s = t.windows(20).find(|w| w[19] == 0 && w[4] == b':' && ok(&w[..19]))?;
    let d = chrono::NaiveDateTime::parse_from_str(std::str::from_utf8(&s[..19]).ok()?, "%Y:%m:%d %H:%M:%S").ok()?;
    use chrono::TimeZone;
    // Cameras write local time.
    crate::entry::plausible(chrono::Local.from_local_datetime(&d).earliest()?.timestamp_millis())
}

/// Creation time of an MP4 or MOV from its movie header.
pub fn movie_time(v: &mut View) -> Option<i64> {
    let mut at = 0u64;
    loop {
        let size = v.be32(at)? as u64;
        if v.has(at + 4, b"moov") {
            break;
        }
        at += match size {
            1 => v.be64(at + 8)?,
            n if n >= 8 => n,
            _ => return None,
        };
    }
    let m = v.find(at, at + 256, b"mvhd")?;
    let t = if v.u8(m + 4)? == 1 { v.be64(m + 8)? } else { v.be32(m + 8)? as u64 };
    // Seconds since 1904.
    crate::entry::plausible((t as i64).checked_sub(2_082_844_800)?.checked_mul(1000)?)
}

/// "Artist - Title" from an ID3v2 tag.
pub fn song_name(v: &mut View) -> Option<String> {
    let h = v.get(0, 10)?;
    if !h.starts_with(b"ID3") || !(3..=4).contains(&h[3]) {
        return None;
    }
    let (v4, end) = (h[3] == 4, 10 + h[6..10].iter().fold(0u64, |a, &b| a << 7 | b as u64));
    let (mut at, mut title, mut artist) = (10u64, None, None);
    while at + 10 <= end {
        let f = v.get(at, 10)?.to_vec();
        if !f[0].is_ascii_uppercase() {
            break;
        }
        let n = if v4 { f[4..8].iter().fold(0u64, |a, &b| a << 7 | (b & 0x7f) as u64) } else { be32(&f, 4)? as u64 };
        if matches!(&f[..4], b"TIT2" | b"TPE1") && (2..=512).contains(&n) {
            let d = v.get(at + 10, n as usize)?;
            let s = match d[0] {
                1 if d.get(1..3) == Some(&[0xff, 0xfe]) => crate::bytes::utf16le(&d[3..]),
                3 | 0 => String::from_utf8_lossy(&d[1..]).into_owned(),
                _ => String::new(),
            };
            let s = s.trim_matches(['\0', ' ']).to_string();
            if !s.is_empty() && !s.contains(char::REPLACEMENT_CHARACTER) {
                *(if f[0..4] == *b"TIT2" { &mut title } else { &mut artist }) = Some(s);
            }
        }
        at += 10 + n;
    }
    match (artist, title) {
        (Some(a), Some(t)) => Some(format!("{a} - {t}")),
        (_, t) => t,
    }
}

pub fn ogg(v: &mut View) -> Option<Hit> {
    let mut at = 0u64;
    let mut open = std::collections::HashSet::new();
    let mut ext = "ogg";
    while let Some(h) = v.get(at, 27).map(<[u8]>::to_vec) {
        if &h[..4] != b"OggS" || h[4] != 0 {
            break;
        }
        let segments = h[26] as usize;
        let body: u64 = v.get(at + 27, segments)?.iter().map(|&b| b as u64).sum();
        let data = at + 27 + segments as u64;
        let serial = le32(&h, 14)?;
        if h[5] & 2 != 0 {
            open.insert(serial);
            let p = v.upto(data, 8);
            if p.starts_with(b"OpusHead") {
                ext = "opus";
            } else if p.starts_with(b"\x80theora") {
                ext = "ogv";
            }
        }
        at = data + body;
        if h[5] & 4 != 0 {
            open.remove(&serial);
            if open.is_empty() {
                return sized(v, at).map(|h| h.ext(ext));
            }
        }
        if at > v.len() {
            break;
        }
    }
    if at < 58 { None } else { Hit::cut(at.min(v.len())).map(|h| h.ext(ext)) }
}

pub fn iff(v: &mut View) -> Option<Hit> {
    if !matches!(v.get(8, 4)?, b"AIFF" | b"AIFC") {
        return None;
    }
    let n = (v.be32(4)? as u64 + 8).next_multiple_of(2);
    sized(v, n)
}

pub fn midi(v: &mut View) -> Option<Hit> {
    let tracks = v.be16(10)?;
    if v.be16(8)? > 2 || tracks == 0 {
        return None;
    }
    let mut at = 14u64;
    for i in 0..tracks {
        if !v.has(at, b"MTrk") {
            return if i > 0 { Hit::cut(at.min(v.len())) } else { None };
        }
        at += 8 + v.be32(at + 4)? as u64;
    }
    sized(v, at)
}
