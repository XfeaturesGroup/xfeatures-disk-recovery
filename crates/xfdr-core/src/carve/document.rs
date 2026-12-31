//! Documents, mail and text formats.

use super::view::VOID;
use super::{Hit, View};
use crate::bytes::{is_zero, le16, le32, utf16le};

pub fn pdf(v: &mut View) -> Option<Hit> {
    let head = v.upto(0, 1024);
    // A PDF prepared for the web states its own length.
    if let Some(p) = memchr::memmem::find(head, b"/Linearized") {
        let h = &head[p..];
        if let Some(l) = memchr::memmem::find(h, b"/L ") {
            let n: String = h[l + 3..].iter().skip_while(|c| **c == b' ').take_while(|c| c.is_ascii_digit()).map(|&c| c as char).collect();
            if let Ok(n) = n.parse::<u64>()
                && n > 64
                && n <= v.len()
                && v.find(n.saturating_sub(64), n, b"%%EOF").is_some()
            {
                return Hit::done(n);
            }
        }
    }
    const STEP: usize = 64 * 1024;
    // The longest picture inside is shorter than that.
    const GAP: u64 = 64 << 20;
    let find = memchr::memmem::find;
    let (mut end, mut at, mut void) = (None, 8, 0);
    // Up to here there were objects of a document.
    let mut alive = at;
    let rest = loop {
        let b = v.upto(at, STEP);
        let mark = find(b, b"%%EOF");
        let ours = &b[..mark.unwrap_or(b.len())];
        // Another document begins before this end: it is not ours.
        if let Some(i) = find(ours, b"%PDF-") {
            break at + i as u64;
        }
        if let Some(i) = memchr::memmem::rfind(ours, b"endobj") {
            alive = at + i as u64;
        }
        if let Some(i) = mark {
            let e = at + i as u64;
            let tail = v.upto(e + 5, 64);
            let eol = tail.iter().take_while(|c| matches!(c, b'\r' | b'\n')).count().min(2);
            let next = &tail[eol..];
            end = Some(e + 5 + eol as u64);
            (at, alive, void) = (e + 5, e, 0);
            // Edited documents grow by appending: objects follow the old end.
            let grows = next.first().is_some_and(u8::is_ascii_digit) || next.starts_with(b"xref") || next.starts_with(b"%") || next.starts_with(b"startxref");
            if grows {
                continue;
            }
            break at;
        }
        void = if is_zero(b) { void + b.len() } else { 0 };
        let n = b.len();
        if n < STEP {
            break v.len();
        }
        at += n as u64 - 5;
        if void >= VOID {
            break at.saturating_sub(void as u64);
        }
        if at > alive + GAP {
            break at;
        }
    };
    match end {
        Some(e) => Hit::done(e),
        None => Hit::open(rest),
    }
}

/// The compound file of Office 97–2003, Outlook messages and MSI.
pub fn ole(v: &mut View) -> Option<Hit> {
    let h = v.get(0, 512)?.to_vec();
    let shift = le16(&h, 30)? as u32;
    if !matches!(shift, 9 | 12) || le16(&h, 28)? != 0xfffe {
        return None;
    }
    let ss = 1u64 << shift;
    let fats = le32(&h, 44)?;
    let dir = le32(&h, 48)? as u64;
    if fats == 0 || fats as u64 * ss * ss / 4 > v.len().saturating_mul(4).max(1 << 24) {
        return None;
    }
    // Table sectors: 109 in the header, the rest in a chain.
    let mut list: Vec<u32> = (0..109).filter_map(|i| le32(&h, 76 + i * 4)).filter(|&s| s < 0xffff_fffa).collect();
    let mut next = le32(&h, 68)?;
    while next < 0xffff_fffa && (list.len() as u32) < fats {
        let Some(s) = v.get((next as u64 + 1) * ss, ss as usize) else { break };
        let n = ss as usize / 4;
        list.extend((0..n - 1).filter_map(|i| le32(s, i * 4)).filter(|&s| s < 0xffff_fffa));
        next = le32(s, n * 4 - 4)?;
    }
    let mut last = 0u64;
    let mut missing = false;
    for (i, &s) in list.iter().take(fats as usize).enumerate() {
        let Some(t) = v.get((s as u64 + 1) * ss, ss as usize) else {
            missing = true;
            continue;
        };
        if let Some(k) = t.as_chunks::<4>().0.iter().rposition(|e| *e != [0xff; 4]) {
            last = last.max(i as u64 * ss / 4 + k as u64);
        }
    }
    let size = (last + 2) * ss;
    let mut ext = "ole";
    let names = v.get((dir + 1) * ss, ss as usize).map(<[u8]>::to_vec).unwrap_or_default();
    for e in names.as_chunks::<128>().0 {
        let n = (le16(e, 64)? as usize).saturating_sub(2).min(62);
        ext = match utf16le(&e[..n]).as_str() {
            "WordDocument" => "doc",
            "Workbook" | "Book" => "xls",
            "PowerPoint Document" => "ppt",
            "VisioDocument" => "vsd",
            "__properties_version1.0" | "__nameid_version1.0" => "msg",
            "Root Entry" if e[80..84] == [0x84, 0x10, 0x0c, 0] => "msi",
            _ => continue,
        };
        break;
    }
    let mut hit = if missing || size > v.len() { Hit::cut(size.min(v.len()))? } else { Hit::done(size)? };
    hit.ext = Some(ext);
    Some(hit)
}

pub fn rtf(v: &mut View) -> Option<Hit> {
    let (mut depth, mut at, mut escaped) = (0i32, 0u64, false);
    // Pictures are long rows of hexadecimal digits; other text is never long
    // without a command in it.
    let (mut last, mut plain) = (0u64, 0usize);
    loop {
        let b = v.upto(at, 32 * 1024);
        if b.is_empty() {
            return Hit::cut(at);
        }
        for (i, &c) in b.iter().enumerate() {
            match c {
                _ if escaped => escaped = false,
                b'\\' => (escaped, last, plain) = (true, at + i as u64, 0),
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Hit::done(at + i as u64 + 1);
                    }
                }
                0 => return if at + (i as u64) > 64 { Hit::cut(at + i as u64) } else { None },
                b'\r' | b'\n' => {}
                c => plain += usize::from(!c.is_ascii_hexdigit()),
            }
        }
        if plain > VOID {
            return Hit::cut(last);
        }
        at += b.len() as u64;
    }
}

pub fn djvu(v: &mut View) -> Option<Hit> {
    let n = v.be32(8)? as u64 + 12;
    let kind = v.get(12, 4)?;
    if !matches!(kind, b"DJVU" | b"DJVM" | b"DJVI" | b"THUM") {
        return None;
    }
    if n <= v.len() { Hit::done(n) } else { Hit::cut(v.len()) }
}

pub fn dwg(v: &mut View) -> Option<Hit> {
    // The size is spread over encrypted section maps; only the header is checked.
    let b = v.get(0, 32)?;
    if is_zero(&b[6..32]) { None } else { Hit::open(v.len()) }
}

/// Text formats end where text ends. A closing tag makes it certain.
fn text(v: &mut View, min: u64, closing: &[&[u8]]) -> Option<Hit> {
    let end = v.text_end(0);
    if end < min {
        return None;
    }
    let from = end.saturating_sub(64 * 1024);
    let tail = v.get(from, (end - from) as usize)?;
    for c in closing {
        if let Some(i) = memchr::memmem::rfind(tail, c) {
            let mut e = from + i as u64 + c.len() as u64;
            let rest = &tail[i + c.len()..];
            e += rest.iter().take_while(|c| matches!(c, b'\r' | b'\n')).count().min(2) as u64;
            return Hit::done(e);
        }
    }
    Hit::cut(end)
}

pub fn xml(v: &mut View) -> Option<Hit> {
    let head = String::from_utf8_lossy(v.upto(0, 4096)).into_owned();
    // The root element, whose closing tag ends the document.
    let mut rest = head.as_str();
    let root = loop {
        let i = rest.find('<')?;
        rest = &rest[i + 1..];
        if !rest.starts_with(['?', '!']) {
            break rest.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("");
        }
    };
    if root.is_empty() || root.len() > 100 {
        return None;
    }
    let close = format!("</{root}>");
    let end = v.text_end(0);
    let hit = match v.find(0, end, close.as_bytes()) {
        Some(e) => {
            let e = e + close.len() as u64;
            let eol = v.upto(e, 2).iter().take_while(|c| matches!(c, b'\r' | b'\n')).count() as u64;
            Hit::done(e + eol)
        }
        _ if end > 64 => Hit::cut(end),
        _ => None,
    }?;
    Some(match root {
        "svg" => hit.ext("svg"),
        "FictionBook" => hit.ext("fb2"),
        "plist" => hit.ext("plist"),
        "gpx" => hit.ext("gpx"),
        "kml" => hit.ext("kml"),
        "html" => hit.ext("html"),
        _ => hit,
    })
}

pub fn html(v: &mut View) -> Option<Hit> {
    text(v, 64, &[b"</html>", b"</HTML>"])
}

pub fn vcard(v: &mut View) -> Option<Hit> {
    text(v, 32, &[b"END:VCARD"])
}

pub fn ical(v: &mut View) -> Option<Hit> {
    text(v, 48, &[b"END:VCALENDAR"])
}

pub fn eml(v: &mut View) -> Option<Hit> {
    let head = v.upto(0, 16 * 1024);
    let end = memchr::memmem::find(head, b"\r\n\r\n").or_else(|| memchr::memmem::find(head, b"\n\n"))?;
    let h = head[..end].to_ascii_lowercase();
    // A message has a sender and a date; a fragment of a log does not.
    let line = |k: &[u8]| memchr::memmem::find(&h, k).is_some();
    if !(line(b"\nfrom:") && line(b"\ndate:")) {
        return None;
    }
    Hit::cut(v.text_end(0)).filter(|h| h.size > 100)
}
