//! Archives and packages.

use flate2::{Decompress, FlushDecompress, Status};

use super::{Hit, View};
use crate::bytes::{crc32, cstr, le16, le32, slice};

fn sized(v: &View, n: u64) -> Option<Hit> {
    if n <= v.len() { Hit::done(n) } else { Hit::cut(v.len()) }
}

/// ZIP and everything built on it. Entries are walked one by one up to the
/// central directory, so a file cut in the middle is noticed.
pub fn zip(v: &mut View) -> Option<Hit> {
    let mut at = 0u64;
    let mut kind = Kind::default();
    let mut entries = 0u32;
    let mut sure = 0;
    while v.has(at, b"PK\x03\x04") {
        sure = at;
        let h = v.get(at, 30)?.to_vec();
        let (flags, method) = (le16(&h, 6)?, le16(&h, 8)?);
        let (packed, plain) = (le32(&h, 18)? as u64, le32(&h, 22)? as u64);
        let (nlen, xlen) = (le16(&h, 26)? as usize, le16(&h, 28)? as usize);
        if le16(&h, 4)? & 0xff > 63 || nlen == 0 || nlen > 4096 || !(method <= 20 || matches!(method, 93..=99)) {
            break;
        }
        let Some(rest) = v.get(at + 30, nlen + xlen).map(<[u8]>::to_vec) else { return Hit::cut(v.len()) };
        let data = at + 30 + (nlen + xlen) as u64;
        let name = String::from_utf8_lossy(&rest[..nlen]).into_owned();
        if entries == 0 && name == "mimetype" && method == 0 {
            kind.mime = String::from_utf8_lossy(v.upto(data, (packed as usize).min(100))).into_owned();
        }
        kind.see(&name);
        entries += 1;
        let mut size = packed;
        if packed == 0xffff_ffff || plain == 0xffff_ffff {
            size = zip64(&rest[nlen..], plain == 0xffff_ffff)?;
        }
        at = if flags & 8 != 0 && size == 0 {
            // The size was not known in advance and follows the data.
            match descriptor(v, data, method) {
                Ok(n) => n,
                Err(n) => return finish(Hit::cut(n).map(|h| h.sure(sure)), &kind),
            }
        } else {
            let end = data.checked_add(size)?;
            match flags & 8 != 0 {
                true => end + if v.has(end, b"PK\x07\x08") { 16 } else { 12 },
                false => end,
            }
        };
        if at >= v.len() {
            return finish(Hit::cut(v.len()).map(|h| h.sure(sure)), &kind);
        }
    }
    if entries == 0 {
        return None;
    }
    // APK files keep their signature between the entries and the directory.
    if !v.has(at, b"PK\x01\x02")
        && let Some(i) = v.find(at, at + (16 << 20), b"APK Sig Block 42")
    {
        at = i + 16;
        kind.apk = true;
    }
    while v.has(at, b"PK\x01\x02") {
        let h = v.get(at, 46)?;
        at += 46 + le16(h, 28)? as u64 + le16(h, 30)? as u64 + le16(h, 32)? as u64;
    }
    if v.has(at, b"PK\x06\x06") {
        at += 12 + v.le64(at + 4)?;
    }
    if v.has(at, b"PK\x06\x07") {
        at += 20;
    }
    if v.has(at, b"PK\x05\x06") {
        let end = at + 22 + v.le16(at + 20)? as u64;
        return finish(sized(v, end), &kind);
    }
    finish(Hit::cut(at.min(v.len())).map(|h| h.sure(sure)), &kind)
}

fn zip64(mut x: &[u8], plain_too: bool) -> Option<u64> {
    while x.len() >= 4 {
        let n = le16(x, 2)? as usize;
        if le16(x, 0)? == 1 {
            return crate::bytes::le64(x, if plain_too { 12 } else { 4 });
        }
        x = x.get(4 + n..)?;
    }
    None
}

/// End of the data descriptor that belongs to the entry at `data`, or how far
/// the data goes without one. Nearly always it is close; for a larger entry
/// the data itself has to show that it goes on.
fn descriptor(v: &mut View, data: u64, method: u16) -> Result<u64, u64> {
    const NEAR: u64 = 32 << 20;
    if let Some(n) = descriptor_in(v, data, data, data + NEAR) {
        return Ok(n);
    }
    let end = match method {
        8 => {
            let end = inflated(v, data)?;
            return descriptor_in(v, data, end, end + 64).ok_or(end);
        }
        // Films and photographs are often put in as they are.
        0 => data + (1 << 30),
        _ => data + 8 * NEAR,
    };
    descriptor_in(v, data, data + NEAR - 64, end).ok_or_else(|| (data + NEAR).min(v.len()))
}

/// Where DEFLATE data ends, or where it breaks.
fn inflated(v: &mut View, mut at: u64) -> Result<u64, u64> {
    let mut d = Decompress::new(false);
    let mut out = vec![0u8; 64 * 1024];
    let mut void = Void::default();
    loop {
        let input = v.upto(at, 64 * 1024);
        let (i0, o0) = (d.total_in(), d.total_out());
        let st = d.decompress(input, &mut out, FlushDecompress::None);
        let used = (d.total_in() - i0) as usize;
        let void = void.sees(&input[..used]);
        let goes_on = !input.is_empty() && !void && (used > 0 || d.total_out() > o0);
        at += used as u64;
        match st {
            Ok(Status::StreamEnd) => return Ok(at),
            Ok(_) if goes_on => {}
            _ => return Err(at),
        }
    }
}

/// Zeros unpack to something without an end, see [`super::view::VOID`].
#[derive(Default)]
struct Void(usize);

impl Void {
    fn sees(&mut self, b: &[u8]) -> bool {
        self.0 = if crate::bytes::is_zero(b) { self.0 + b.len() } else { 0 };
        self.0 >= super::view::VOID
    }
}

fn descriptor_in(v: &mut View, data: u64, mut from: u64, until: u64) -> Option<u64> {
    loop {
        let i = v.find(from, until, b"PK")?;
        let b = v.upto(i, 24);
        if b.starts_with(b"PK\x07\x08") && le32(b, 8) == Some((i - data) as u32) {
            // Sizes are 8 bytes long in ZIP64 archives.
            let wide = le32(b, 12) == Some(0) && b.get(16..18) != Some(b"PK");
            return Some(i + if wide { 24 } else { 16 });
        }
        if (b.starts_with(b"PK\x01\x02") || b.starts_with(b"PK\x03\x04")) && i >= data + 12 && v.le32(i - 8) == Some((i - data - 12) as u32) {
            return Some(i);
        }
        from = i + 2;
    }
}

#[derive(Default)]
struct Kind {
    mime: String,
    ext: Option<&'static str>,
    apk: bool,
    jar: bool,
}

impl Kind {
    fn see(&mut self, n: &str) {
        self.apk |= n == "AndroidManifest.xml";
        self.jar |= n == "META-INF/MANIFEST.MF" || n.ends_with(".class");
        if self.ext.is_none() {
            self.ext = match n {
                _ if n.starts_with("word/") => Some("docx"),
                _ if n.starts_with("xl/") => Some("xlsx"),
                _ if n.starts_with("ppt/") => Some("pptx"),
                _ if n.starts_with("visio/") => Some("vsdx"),
                _ if n.starts_with("Payload/") => Some("ipa"),
                "doc.kml" => Some("kmz"),
                "FixedDocSeq.fdseq" | "FixedDocumentSequence.fdseq" => Some("xps"),
                _ => None,
            };
        }
    }
}

fn finish(h: Option<Hit>, k: &Kind) -> Option<Hit> {
    let mime = match k.mime.as_str() {
        "application/epub+zip" => Some("epub"),
        "application/vnd.oasis.opendocument.text" => Some("odt"),
        "application/vnd.oasis.opendocument.spreadsheet" => Some("ods"),
        "application/vnd.oasis.opendocument.presentation" => Some("odp"),
        "application/vnd.oasis.opendocument.graphics" => Some("odg"),
        "image/openraster" => Some("ora"),
        "application/x-krita" => Some("kra"),
        _ => None,
    };
    let ext = mime.or(k.ext).or(k.apk.then_some("apk")).or(k.jar.then_some("jar"));
    h.map(|h| match ext {
        Some(e) => h.ext(e),
        None => h,
    })
}

pub fn rar(v: &mut View) -> Option<Hit> {
    if v.u8(6)? == 1 {
        return rar5(v);
    }
    let mut at = 7u64;
    let mut blocks = 0;
    while let Some(h) = v.get(at, 7).map(<[u8]>::to_vec) {
        let (kind, flags, size) = (h[2], le16(&h, 3)?, le16(&h, 5)? as u64);
        if !(0x72..=0x7b).contains(&kind) || size < 7 {
            break;
        }
        let mut next = at + size;
        if flags & 0x8000 != 0 || kind == 0x74 {
            next += v.le32(at + 7)? as u64;
            // Large files keep the upper half of the size further on.
            if kind == 0x74 && flags & 0x100 != 0 {
                next += (v.le32(at + 32)? as u64) << 32;
            }
        }
        blocks += 1;
        if kind == 0x7b {
            return sized(v, next);
        }
        at = next;
    }
    if blocks < 2 { None } else { Hit::cut(at.min(v.len())) }
}

fn rar5(v: &mut View) -> Option<Hit> {
    let vint = |v: &mut View, at: &mut u64| -> Option<u64> {
        let mut n = 0u64;
        for i in 0..10 {
            let b = v.u8(*at)?;
            *at += 1;
            n |= ((b & 0x7f) as u64).checked_shl(7 * i)?;
            if b & 0x80 == 0 {
                return Some(n);
            }
        }
        None
    };
    let mut at = 8u64;
    let mut blocks = 0;
    loop {
        let start = at;
        let Some(crc) = v.le32(at) else { return if blocks > 1 { Hit::cut(v.len()) } else { None } };
        let mut p = at + 4;
        let size = vint(v, &mut p)?;
        let body = p;
        if size == 0 || size > 2 << 20 {
            break;
        }
        let head = v.get(start + 4, (body - start - 4 + size) as usize).map(crc32);
        if head != Some(crc) {
            break;
        }
        let kind = vint(v, &mut p)?;
        let flags = vint(v, &mut p)?;
        if flags & 1 != 0 {
            vint(v, &mut p)?;
        }
        let data = if flags & 2 != 0 { vint(v, &mut p)? } else { 0 };
        blocks += 1;
        at = body.checked_add(size)?.checked_add(data)?;
        if kind == 5 {
            return sized(v, at);
        }
    }
    if blocks < 2 { None } else { Hit::cut(at.min(v.len())) }
}

pub fn seven_zip(v: &mut View) -> Option<Hit> {
    let h = v.get(0, 32)?;
    if crc32(&h[12..32]) != le32(h, 8)? {
        return None;
    }
    let n = crate::bytes::le64(h, 12)?.checked_add(crate::bytes::le64(h, 20)?)?.checked_add(32)?;
    sized(v, n)
}

/// The only way to find the end of DEFLATE data is to unpack it, which also
/// proves that the content is whole.
pub fn gzip(v: &mut View) -> Option<Hit> {
    let flags = v.u8(3)?;
    if flags & 0xe0 != 0 || !matches!(v.u8(9)?, 0..=13 | 255) {
        return None;
    }
    let mut at = 10u64;
    if flags & 4 != 0 {
        at += 2 + v.le16(at)? as u64;
    }
    let mut name = None;
    for bit in [8, 16] {
        if flags & bit != 0 {
            let b = v.upto(at, 1024);
            let n = b.iter().position(|&c| c == 0)?;
            if bit == 8 {
                name = Some(cstr(&b[..n])).filter(|s| !s.is_empty() && !s.contains(['/', '\\']));
            }
            at += n as u64 + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    let mut d = Decompress::new(false);
    let mut out = vec![0u8; 64 * 1024];
    let mut crc = Crc::new();
    let mut is_tar = false;
    let mut void = Void::default();
    loop {
        let input = v.upto(at, 64 * 1024);
        let (i0, o0) = (d.total_in(), d.total_out());
        let st = d.decompress(input, &mut out, FlushDecompress::None);
        let (used, made) = ((d.total_in() - i0) as usize, (d.total_out() - o0) as usize);
        let empty = input.is_empty() || void.sees(&input[..used]);
        crc.feed(&out[..made]);
        if o0 == 0 && made > 262 {
            is_tar = out[257..262] == *b"ustar";
        }
        at += used as u64;
        match st {
            Ok(Status::StreamEnd) => break,
            Ok(_) if !empty && used + made > 0 => {}
            // Damaged: keep it only if a good part could be unpacked.
            _ => return if d.total_out() > 4096 && at > 1024 { Hit::cut(at) } else { None },
        }
    }
    let whole = v.le32(at) == Some(crc.value()) && v.le32(at + 4) == Some(d.total_out() as u32);
    let mut h = if whole { Hit::done(at + 8)? } else { Hit::cut((at + 8).min(v.len()))? };
    if is_tar {
        h.ext = Some("tar.gz");
    }
    h.name = name.map(|n| if n.ends_with(".gz") { n } else { format!("{n}.gz") });
    Some(h)
}

struct Crc(flate2::Crc);

impl Crc {
    fn new() -> Self {
        Self(flate2::Crc::new())
    }
    fn feed(&mut self, b: &[u8]) {
        self.0.update(b);
    }
    fn value(&self) -> u32 {
        self.0.sum()
    }
}

/// Blocks are not byte-aligned; their marks are searched at every bit. A block
/// holds up to nine hundred thousand bytes, so the next mark is never far.
pub fn bzip2(v: &mut View) -> Option<Hit> {
    const END: u64 = 0x1772_4538_5090;
    const BLOCK: u64 = 0x3141_5926_5359;
    let h = v.get(0, 4)?;
    if !h.starts_with(b"BZh") || !(b'1'..=b'9').contains(&h[3]) {
        return None;
    }
    let longest = u64::from(h[3] - b'0') * 112_500 + (64 << 10);
    let mut window = 0u64;
    let mut at = 4u64;
    let mut last = at;
    loop {
        let b = v.upto(at, 32 * 1024);
        if b.is_empty() || at - last > longest {
            return Hit::cut(if b.is_empty() { v.len() } else { last });
        }
        for (i, &c) in b.iter().enumerate() {
            window = window << 8 | c as u64;
            for shift in 0..8 {
                let mark = window >> shift & 0xffff_ffff_ffff;
                if mark == BLOCK {
                    last = at + i as u64;
                }
                if mark == END {
                    // `shift` bits of this byte already belong to the checksum.
                    let bits_left = 32 - shift;
                    let end = at + i as u64 + 1 + (bits_left as u64).div_ceil(8);
                    return sized(v, end);
                }
            }
        }
        at += b.len() as u64;
    }
}

/// Blocks of LZMA2 chunks, each with its length, then an index of the blocks.
pub fn xz(v: &mut View) -> Option<Hit> {
    let h = v.get(0, 12)?.to_vec();
    if crc32(&h[6..8]) != le32(&h, 8)? {
        return None;
    }
    let check = match h[7] & 15 {
        0 => 0,
        n => 4u64 << ((n - 1) / 3),
    };
    let mut at = 12u64;
    let mut blocks = 0u64;
    let end = loop {
        let Some(size) = v.u8(at) else { break None };
        if size == 0 {
            break xz_index(v, at, blocks, &h[6..8]);
        }
        let n = (size as usize + 1) * 4;
        let Some(b) = v.get(at, n) else { break None };
        if crc32(&b[..n - 4]) != le32(b, n - 4)? {
            break None;
        }
        at += n as u64;
        let start = at;
        loop {
            let c = v.upto(at, 6);
            at += match c {
                [0, ..] => break,
                [1 | 2, a, b, ..] => 4 + u64::from(u16::from_be_bytes([*a, *b])),
                [k, _, _, a, b, ..] if *k >= 0x80 => 6 + u64::from(*k >= 0xc0) + u64::from(u16::from_be_bytes([*a, *b])),
                _ => return Hit::cut(at.min(v.len())),
            };
        }
        at = start + (at + 1 - start).next_multiple_of(4) + check;
        blocks += 1;
    };
    match end {
        Some(e) => sized(v, e),
        None => Hit::cut(at.min(v.len())),
    }
}

fn xz_index(v: &mut View, start: u64, blocks: u64, flags: &[u8]) -> Option<u64> {
    let mut at = start + 1;
    let mut number = |v: &mut View| -> Option<u64> {
        let mut n = 0u64;
        for i in 0..9 {
            let b = v.u8(at)?;
            at += 1;
            n |= u64::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                return Some(n);
            }
        }
        None
    };
    if number(v)? != blocks {
        return None;
    }
    // Two sizes of each.
    for _ in 0..blocks.checked_mul(2)? {
        number(v)?;
    }
    // Padding and the checksum of the index, then the footer.
    let end = start + (at - start).next_multiple_of(4) + 4;
    let f = v.get(end, 12)?;
    (f[8..10] == *flags && f[10..] == *b"YZ" && le32(f, 0) == Some(crc32(&f[4..10]))).then_some(end + 12)
}

pub fn zstd(v: &mut View) -> Option<Hit> {
    let d = v.u8(4)?;
    let (single, checksum) = (d & 0x20 != 0, d & 4 != 0);
    if d & 8 != 0 {
        return None;
    }
    let dict = [0, 1, 2, 4][(d & 3) as usize];
    let content = match d >> 6 {
        0 => single as u64,
        1 => 2,
        2 => 4,
        _ => 8,
    };
    let mut at = 5 + !single as u64 + dict + content;
    let mut empty = 0;
    loop {
        let Some(b) = v.get(at, 3) else { return Hit::cut(v.len()) };
        let h = u32::from_le_bytes([b[0], b[1], b[2], 0]);
        let (last, ty, size) = (h & 1 != 0, h >> 1 & 3, (h >> 3) as u64);
        // Zeros look like blocks with nothing in them, one after another.
        empty = if h == 0 { empty + 1 } else { 0 };
        if ty == 3 || size > 128 << 10 && ty != 1 || empty > 64 {
            return if at > 1024 { Hit::cut(at) } else { None };
        }
        at += 3 + if ty == 1 { 1 } else { size };
        if last {
            return sized(v, at + if checksum { 4 } else { 0 });
        }
    }
}

pub fn lz4(v: &mut View) -> Option<Hit> {
    let f = v.u8(4)?;
    if f >> 6 != 1 || v.u8(5)? & 0x8f != 0 {
        return None;
    }
    let mut at = 7 + if f & 8 != 0 { 8 } else { 0 } + if f & 1 != 0 { 4 } else { 0 };
    loop {
        let Some(n) = v.le32(at) else { return Hit::cut(v.len()) };
        at += 4;
        if n == 0 {
            return sized(v, at + if f & 4 != 0 { 4 } else { 0 });
        }
        let n = (n & 0x7fff_ffff) as u64;
        if n > 4 << 20 {
            return if at > 1024 { Hit::cut(at) } else { None };
        }
        at += n + if f & 16 != 0 { 4 } else { 0 };
    }
}

fn octal(b: &[u8]) -> Option<u64> {
    if b.first()? & 0x80 != 0 {
        // Binary sizes, for members over 8 GiB.
        return Some(b[b.len() - 8..].iter().fold(0, |a, &c| a << 8 | c as u64));
    }
    let s = cstr(b);
    if s.is_empty() { Some(0) } else { u64::from_str_radix(&s, 8).ok() }
}

pub fn tar(v: &mut View) -> Option<Hit> {
    let mut at = 0u64;
    let mut n = 0;
    loop {
        let Some(h) = v.get(at, 512) else { return if n > 0 { Hit::cut(v.len()) } else { None } };
        if crate::bytes::is_zero(h) {
            // Two empty blocks end the archive; padding to 10 KiB is usual.
            let mut end = at + 512;
            while !end.is_multiple_of(10240) && v.get(end, 512).is_some_and(crate::bytes::is_zero) {
                end += 512;
            }
            return if n > 0 { Hit::done(end) } else { None };
        }
        let sum: u64 = h.iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { 32 } else { b as u64 }).sum();
        if octal(slice(h, 148, 8)?) != Some(sum) {
            return if n > 0 { Hit::cut(at) } else { None };
        }
        // Links and folders have no data even if a size is written.
        let size = if matches!(h[156], b'1'..=b'6') { 0 } else { octal(slice(h, 124, 12)?)? };
        n += 1;
        at = at.checked_add(512)?.checked_add(size.checked_next_multiple_of(512)?)?;
    }
}

pub fn cab(v: &mut View) -> Option<Hit> {
    let n = v.le32(8)? as u64;
    if n < 36 || v.u8(25)? != 1 || v.le16(26)? == 0 {
        return None;
    }
    sized(v, n)
}

pub fn ar(v: &mut View) -> Option<Hit> {
    let mut at = 8u64;
    let deb = v.has(8, b"debian-binary");
    let mut n = 0;
    while let Some(h) = v.get(at, 60) {
        if h[58..60] != *b"`\n" {
            break;
        }
        let size: u64 = cstr(&h[48..58]).parse().ok()?;
        at += 60 + size.next_multiple_of(2);
        n += 1;
    }
    if n == 0 {
        return None;
    }
    sized(v, at).map(|h| if deb { h.ext("deb") } else { h })
}
