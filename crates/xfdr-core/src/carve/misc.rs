//! Databases, keys, programs, fonts, system files.

use super::{Hit, View};
use crate::bytes::{be16, be32, crc32, le16, le32};

fn sized(v: &View, n: u64) -> Option<Hit> {
    if n <= v.len() { Hit::done(n) } else { Hit::cut(v.len()) }
}

pub fn sqlite(v: &mut View) -> Option<Hit> {
    let h = v.get(0, 100)?.to_vec();
    let page = match be16(&h, 16)? {
        1 => 65536,
        n if n >= 512 && n.is_power_of_two() => n as u64,
        _ => return None,
    };
    if h[21..24] != [64, 32, 32] || !(1..=2).contains(&h[18]) {
        return None;
    }
    let pages = be32(&h, 28)? as u64;
    // The page count is trusted only when the last writer kept it up to date.
    if pages > 0 && be32(&h, 24) == be32(&h, 92) {
        return sized(v, pages * page);
    }
    let n = pages_of(v, page, |b| matches!(b[0], 0 | 2 | 5 | 10 | 13));
    Hit::cut((n * page).min(v.len()))
}

/// Pages in a row that begin as they should. A page may be empty, but not
/// megabytes of them.
fn pages_of(v: &mut View, page: u64, ok: impl Fn(&[u8]) -> bool) -> u64 {
    let mut n = 1;
    let mut last = 1;
    while let Some(b) = v.get(n * page, 64) {
        if !ok(b) {
            break;
        }
        n += 1;
        if !crate::bytes::is_zero(b) {
            last = n;
        } else if (n - last) * page > 4 << 20 {
            return last;
        }
    }
    n
}

pub fn kdbx(v: &mut View) -> Option<Hit> {
    let major = v.le16(10)?;
    if !(3..=4).contains(&major) {
        return None;
    }
    let mut at = 12u64;
    loop {
        let id = v.u8(at)?;
        let (n, head) = if major == 4 { (v.le32(at + 1)? as u64, 5) } else { (v.le16(at + 1)? as u64, 3) };
        if id > 13 || n > 1 << 20 {
            return None;
        }
        at += head + n;
        if id == 0 {
            break;
        }
    }
    if major == 3 {
        // One encrypted stream without a length. Everything up to the next
        // file is kept: KeePass ignores nothing, so the end may need trimming.
        return Hit::open(v.len().min(16 << 20));
    }
    at += 64;
    while let Some(n) = v.le32(at + 32) {
        at += 36 + n as u64;
        if n == 0 {
            return Hit::done(at);
        }
    }
    Hit::cut(v.len())
}

pub fn access(v: &mut View) -> Option<Hit> {
    let page = if v.u8(0x14)? == 0 { 2048 } else { 4096 };
    let n = pages_of(v, page, |b| b[1] == 1 && matches!(b[0], 1..=5) || b[..2] == [0, 0] || b[..2] == [1, 0]);
    if n < 3 { None } else { Hit::cut((n * page).min(v.len())) }
}

pub fn pem(v: &mut View) -> Option<Hit> {
    let end = v.text_end(0);
    let b = v.get(0, end.min(1 << 16) as usize)?;
    let label_end = memchr::memmem::find(b.get(11..)?, b"-----")? + 11;
    let label = String::from_utf8_lossy(&b[11..label_end]).into_owned();
    if label.is_empty() || label.len() > 64 || !label.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' ') {
        return None;
    }
    // Chains hold several blocks one after another.
    let mut e = 0;
    while let Some(i) = memchr::memmem::find(&b[e..], b"-----END ") {
        let close = memchr::memmem::find(&b[e + i + 9..], b"-----")?;
        e += i + 9 + close + 5;
        e += b[e..].iter().take_while(|c| matches!(c, b'\r' | b'\n')).count().min(2);
        if !b[e..].starts_with(b"-----BEGIN ") {
            break;
        }
    }
    if e == 0 {
        return None;
    }
    let ext = if label.contains("PRIVATE KEY") {
        "key"
    } else if label.starts_with("PGP") {
        "asc"
    } else if label.contains("CERTIFICATE") {
        "crt"
    } else {
        "pem"
    };
    Hit::done(e as u64).map(|h| h.ext(ext))
}

pub fn pst(v: &mut View) -> Option<Hit> {
    let n = match v.le16(10)? {
        14 | 15 => v.le32(0xa8)? as u64,
        23..=40 => v.le64(0xb8)?,
        _ => return None,
    };
    if v.get(8, 2)? != b"SM" && v.get(8, 2)? != b"SO" || n < 1024 {
        return None;
    }
    let ost = v.get(8, 2)? == b"SO";
    sized(v, n).map(|h| if ost { h.ext("ost") } else { h })
}

pub fn pe(v: &mut View) -> Option<Hit> {
    let pe = v.le32(60)? as u64;
    if !(64..=4096).contains(&pe) || !v.has(pe, b"PE\0\0") {
        return None;
    }
    let sections = v.le16(pe + 6)? as u64;
    let opt = v.le16(pe + 20)? as u64;
    let flags = v.le16(pe + 22)?;
    if sections == 0 || sections > 96 {
        return None;
    }
    let mut end = 0u64;
    for i in 0..sections {
        let s = pe + 24 + opt + i * 40;
        end = end.max(v.le32(s + 20)? as u64 + v.le32(s + 16)? as u64);
    }
    // The digital signature is stored after the last section.
    let dirs = match v.le16(pe + 24)? {
        0x10b => 96,
        0x20b => 112,
        _ => return None,
    };
    if opt >= dirs + 40 {
        let (at, n) = (v.le32(pe + 24 + dirs + 32)? as u64, v.le32(pe + 24 + dirs + 36)? as u64);
        if at >= end && n < 1 << 26 {
            end = at + n;
        }
    }
    if end < pe + 24 {
        return None;
    }
    sized(v, end).map(|h| if flags & 0x2000 != 0 { h.ext("dll") } else { h })
}

pub fn elf(v: &mut View) -> Option<Hit> {
    let h = v.get(0, 64)?.to_vec();
    let (wide, little) = (h[4] == 2, h[5] == 1);
    if !matches!(h[4], 1 | 2) || !matches!(h[5], 1 | 2) || h[6] != 1 {
        return None;
    }
    let n16 = |v: &mut View, o| if little { v.le16(o) } else { v.be16(o) };
    let word = |v: &mut View, o| match (wide, little) {
        (true, true) => v.le64(o),
        (true, false) => v.be64(o),
        (false, true) => v.le32(o).map(u64::from),
        (false, false) => v.be32(o).map(u64::from),
    };
    let ty = n16(v, 16)?;
    let (ph, sh) = if wide { (word(v, 32)?, word(v, 40)?) } else { (word(v, 28)?, word(v, 32)?) };
    let t = if wide { 54 } else { 42 };
    let (phsize, phnum, shsize, shnum) = (n16(v, t)? as u64, n16(v, t + 2)? as u64, n16(v, t + 4)? as u64, n16(v, t + 6)? as u64);
    let mut end = sh.checked_add(shsize * shnum)?;
    for i in 0..phnum.min(256) {
        let p = ph.checked_add(i * phsize)?;
        let (off, len) = if wide { (word(v, p + 8)?, word(v, p + 32)?) } else { (word(v, p + 4)?, word(v, p + 16)?) };
        end = end.max(off.checked_add(len)?);
    }
    if end < 52 || !matches!(ty, 1..=4) {
        return None;
    }
    sized(v, end).map(|h| match ty {
        1 => h.ext("o"),
        _ => h,
    })
}

pub fn sfnt(v: &mut View) -> Option<Hit> {
    let one = |v: &mut View, at: u64| -> Option<u64> {
        let n = v.be16(at + 4)? as u64;
        if !(4..=64).contains(&n) {
            return None;
        }
        let mut end = 0;
        for i in 0..n {
            let r = v.get(at + 12 + i * 16, 16)?;
            if !r[..4].iter().all(|c| (0x20..0x7f).contains(c)) {
                return None;
            }
            end = end.max(be32(r, 8)? as u64 + be32(r, 12)? as u64);
        }
        Some(end.next_multiple_of(4))
    };
    let magic = v.get(0, 4)?.to_vec();
    if magic == b"ttcf" {
        let n = v.be32(8)?;
        if !(1..=256).contains(&n) {
            return None;
        }
        let mut end = 0;
        for i in 0..n as u64 {
            let at = v.be32(12 + i * 4)? as u64;
            end = end.max(one(v, at)?);
        }
        return sized(v, end).map(|h| h.ext("ttc"));
    }
    let end = one(v, 0)?;
    sized(v, end).map(|h| if magic == b"OTTO" { h.ext("otf") } else { h })
}

pub fn woff(v: &mut View) -> Option<Hit> {
    let n = v.be32(8)? as u64;
    if n < 48 || v.be16(12)? == 0 || v.be16(14)? != 0 {
        return None;
    }
    let two = v.has(0, b"wOF2");
    sized(v, n).map(|h| if two { h.ext("woff2") } else { h })
}

pub fn blend(v: &mut View) -> Option<Hit> {
    let ptr = match v.u8(7)? {
        b'_' => 4,
        b'-' => 8,
        _ => return None,
    };
    let little = v.u8(8)? == b'v';
    let mut at = 12u64;
    while let Some(h) = v.get(at, 8) {
        if &h[..4] == b"ENDB" {
            return Hit::done(at + 16 + ptr);
        }
        let n = if little { le32(h, 4)? } else { be32(h, 4)? } as u64;
        if !h[..2].iter().all(u8::is_ascii_alphanumeric) {
            break;
        }
        at += 16 + ptr + n;
    }
    if at > 1024 { Hit::cut(at.min(v.len())) } else { None }
}

pub fn torrent(v: &mut View) -> Option<Hit> {
    let (mut at, mut depth) = (0u64, 0u32);
    loop {
        match v.u8(at)? {
            b'd' | b'l' => {
                depth += 1;
                at += 1;
            }
            b'e' => {
                depth = depth.checked_sub(1)?;
                at += 1;
                if depth == 0 {
                    return Hit::done(at);
                }
            }
            b'i' => at = v.find(at, at + 24, b"e")? + 1,
            b'0'..=b'9' => {
                let b = v.upto(at, 12);
                let colon = b.iter().position(|&c| c == b':')?;
                let n: u64 = std::str::from_utf8(&b[..colon]).ok()?.parse().ok()?;
                at += colon as u64 + 1 + n;
            }
            _ => return None,
        }
    }
}

pub fn regf(v: &mut View) -> Option<Hit> {
    let h = v.get(0, 512)?;
    let n = le32(h, 40)? as u64;
    if le32(h, 20)? != 1 || n == 0 || !n.is_multiple_of(4096) {
        return None;
    }
    if !v.has(4096, b"hbin") {
        return None;
    }
    sized(v, n + 4096)
}

pub fn evtx(v: &mut View) -> Option<Hit> {
    let h = v.get(0, 128)?;
    if crc32(&h[..120]) != le32(h, 124)? {
        return None;
    }
    let mut n = le16(h, 42)? as u64;
    // The counter lags behind while the log is open.
    while v.has(4096 + n * 65536, b"ElfChnk\0") {
        n += 1;
    }
    sized(v, 4096 + n * 65536)
}
