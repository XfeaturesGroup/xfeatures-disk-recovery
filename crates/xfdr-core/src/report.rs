//! Results as files: JSON and CSV for programs, HTML for people.
//!
//! Names come from a damaged disk and may hold anything, so every format
//! escapes them.

use std::io::{self, Write};

use serde::Serialize;
use serde_json::json;

use crate::entry::{Entry, Quality, percent};
use crate::filter::natural;
use crate::recover::{FileResult, Outcome};
use crate::scan::Scan;
use crate::text::Lang;

fn iso(ms: Option<i64>) -> String {
    ms.and_then(chrono::DateTime::from_timestamp_millis).map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
}

/// Local time for people.
fn local(ms: Option<i64>, lang: Lang) -> String {
    ms.and_then(chrono::DateTime::from_timestamp_millis).map(|d| d.with_timezone(&chrono::Local).format(lang.date_format()).to_string()).unwrap_or_default()
}

fn size(n: u64, lang: Lang) -> String {
    lang.size(n)
}

/// `15 files, 291 KB`
fn amount<'a>(sizes: impl Iterator<Item = &'a u64>, lang: Lang) -> String {
    let (n, sum) = sizes.fold((0, 0), |(n, s), x| (n + 1, s + x));
    format!("{n} {}, {}", lang.form(n, ["file", "files"], ["файл", "файла", "файлов"]), size(sum, lang))
}

fn html(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            // Direction marks would let one name disguise as another.
            c if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') => o.push('\u{fffd}'),
            c => o.push(c),
        }
    }
    o
}

fn csv(s: &str) -> String {
    // A spreadsheet would run a name that begins like a formula.
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r', ';']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn name_of<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

/// The found files as CSV.
pub fn entries_csv<'a>(mut w: impl Write, entries: impl Iterator<Item = &'a Entry>) -> io::Result<()> {
    // The mark makes Excel read UTF-8.
    write!(w, "\u{feff}path,size,kind,state,quality,intact,category,created,modified,deleted,origin,offset,fragments,flags\r\n")?;
    for e in entries {
        write!(
            w,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{}\r\n",
            csv(&e.path()),
            e.size,
            name_of(&e.kind),
            name_of(&e.state),
            name_of(&e.quality),
            e.intact,
            e.category.name(),
            iso(e.times.created),
            iso(e.times.modified),
            iso(e.times.deleted),
            csv(&e.origin),
            e.layout.first_offset().map(|o| o.to_string()).unwrap_or_default(),
            e.layout.fragments(),
            e.flags.names().join(" "),
        )?;
    }
    w.flush()
}

/// The whole scan as one JSON document.
pub fn scan_json<'a>(mut w: impl Write, scan: &Scan, entries: impl Iterator<Item = &'a Entry>) -> io::Result<()> {
    let head = json!({
        "program": "Xfeatures Disk Recovery",
        "version": env!("CARGO_PKG_VERSION"),
        "source": scan.media.label(),
        "size": scan.media.len(),
        "startedAt": scan.started_at,
        "elapsedMs": scan.elapsed_ms(),
        "status": scan.status(),
        "options": scan.opts,
        "volumes": scan.volumes.read().map(|v| v.clone()).unwrap_or_default(),
        "badRanges": scan.media.bad_ranges().iter().map(|r| [r.start, r.end]).collect::<Vec<_>>(),
        "log": scan.ctl.log_lines(),
    });
    let head = head.to_string();
    // Entries are streamed: there may be millions.
    write!(w, "{},\"entries\":[", &head[..head.len() - 1])?;
    for (i, e) in entries.enumerate() {
        w.write_all(if i == 0 { b"\n" } else { b",\n" })?;
        serde_json::to_writer(&mut w, e)?;
    }
    w.write_all(b"\n]}\n")?;
    w.flush()
}

const STYLE: &str = include_str!("report.css");

struct Table<'a> {
    title: &'a str,
    about: &'a str,
    head: Vec<&'a str>,
    /// Cells are HTML already.
    rows: Box<dyn Iterator<Item = Vec<String>> + 'a>,
}

fn page(w: &mut impl Write, lang: Lang, title: &str, facts: &[(&str, String)], tables: Vec<Table>, note: &str) -> io::Result<()> {
    write!(
        w,
        "<!doctype html><html lang=\"{}\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\"><title>{1}</title><style>{STYLE}</style><main><header>xfeatures-disk-recovery</header><h1>{1}</h1><dl>",
        lang.code(),
        html(title)
    )?;
    for (k, v) in facts {
        write!(w, "<dt>{}<dd>{}", html(k), html(v))?;
    }
    w.write_all(b"</dl>")?;
    for t in tables {
        if !t.title.is_empty() {
            write!(w, "<h2>{}</h2>", html(t.title))?;
        }
        if !t.about.is_empty() {
            write!(w, "<p>{}</p>", html(t.about))?;
        }
        w.write_all(b"<div><table><thead><tr>")?;
        for h in t.head {
            write!(w, "<th>{}", html(h))?;
        }
        w.write_all(b"<tbody>")?;
        for r in t.rows {
            w.write_all(b"\n<tr>")?;
            for c in r {
                write!(w, "<td>{c}")?;
            }
        }
        w.write_all(b"</table></div>")?;
    }
    write!(
        w,
        "<footer>{}Xfeatures Disk Recovery {}</footer></main></html>",
        if note.is_empty() { String::new() } else { format!("{}<br>", html(note)) },
        env!("CARGO_PKG_VERSION")
    )?;
    w.flush()
}

/// The name stands out from the way to it.
fn path(p: &str) -> String {
    match p.rsplit_once('/') {
        Some((d, n)) => format!("<span>{}/</span>{}", html(d), html(n)),
        None => html(p),
    }
}

/// A link to a saved file. The name is not trusted: everything that means
/// something in an address is written as a code.
fn link(p: &str) -> String {
    let mut to = String::from("./");
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            to.push(b as char);
        } else {
            to.push_str(&format!("%{b:02X}"));
        }
    }
    format!("<a href=\"{to}\">{}</a>", html(p))
}

fn short(s: &str) -> String {
    format!("<span class=n>{}</span>", html(s))
}

pub fn scan_html(w: impl Write, lang: Lang, scan: &Scan, entries: &mut dyn Iterator<Item = &Entry>) -> io::Result<()> {
    let list: Vec<&Entry> = entries.collect();
    let facts =
        [(lang.pick("Disk", "Диск"), format!("{}, {}", scan.media.label(), size(scan.media.len(), lang))), (lang.pick("Searched", "Искали"), local(Some(scan.started_at), lang))];
    let table = Table {
        title: "",
        about: "",
        head: vec![
            lang.pick("File", "Файл"),
            lang.pick("Size", "Размер"),
            lang.pick("State", "Состояние"),
            lang.pick("Deleted", "Удалён"),
            lang.pick("Changed", "Изменён"),
            lang.pick("Found as", "Найден как"),
        ],
        rows: Box::new(list.iter().map(|e| {
            let (deleted, changed) = (local(e.times.deleted, lang), local(e.times.modified, lang));
            vec![path(&e.path()), short(&size(e.size, lang)), short(&e.quality.word(e.intact, lang)), short(&deleted), short(&changed), html(&e.origin)]
        })),
    };
    let title = format!("{} {}", lang.pick("Found:", "Нашлось:"), amount(list.iter().map(|e| &e.size), lang));
    page(&mut io::BufWriter::new(w), lang, &title, &facts, vec![table], "")
}

pub fn recovery_json(mut w: impl Write, source: &str, started: i64, r: &[FileResult]) -> io::Result<()> {
    let v = json!({
        "program": "Xfeatures Disk Recovery",
        "version": env!("CARGO_PKG_VERSION"),
        "source": source,
        "startedAt": started,
        "finishedAt": crate::control::now_ms(),
        "files": r,
    });
    serde_json::to_writer_pretty(&mut w, &v)?;
    w.flush()
}

/// What is wrong with a saved file, or with one that could not be saved.
fn trouble(r: &FileResult, lang: Lang) -> String {
    match r.outcome {
        Outcome::Saved if r.intact < 100 => format!("{} {}", lang.pick("survived:", "уцелело"), percent(u64::from(r.intact), lang)),
        Outcome::Saved => r.quality.word(r.intact, lang),
        Outcome::Damaged => format!("{} {}", lang.pick("could not be read:", "не прочиталось"), size(r.missing, lang)),
        Outcome::Blank => lang.pick("only zeros inside", "внутри одни нули").into(),
        Outcome::Skipped => lang.pick("not recovered: nothing is left of it", "не спасён: от него ничего не осталось").into(),
        Outcome::Failed => format!("{} {}", lang.pick("not recovered.", "не спасён."), r.error.as_ref().map(|t| t.of(lang)).unwrap_or_default()),
    }
}

/// `verified`: every file was read again after writing and compared.
pub fn recovery_html(w: impl Write, lang: Lang, source: &str, started: i64, verified: bool, r: &[FileResult]) -> io::Result<()> {
    let mut list: Vec<&FileResult> = r.iter().collect();
    list.sort_by(|a, b| natural(&a.path, &b.path));
    let written = |r: &&&FileResult| matches!(r.outcome, Outcome::Saved | Outcome::Damaged);
    let (whole, part): (Vec<&FileResult>, Vec<&FileResult>) = list.iter().partition(|r| r.outcome == Outcome::Saved && r.quality >= Quality::Good);
    let title = format!("{} {}", lang.pick("Recovered:", "Спасено:"), amount(list.iter().filter(written).map(|r| &r.size), lang));
    let facts = [(lang.pick("From", "Откуда"), source.to_string()), (lang.pick("When", "Когда"), local(Some(started), lang))];
    let saved = |r: &FileResult| r.saved_as.as_deref().map(link).unwrap_or_default();
    let mut tables = Vec::new();
    if !part.is_empty() {
        tables.push(Table {
            title: lang.pick("Look at these yourself", "Проверьте сами"),
            about: lang.pick(
                "Other files had taken a part of their place on the disk, or something could not be read.",
                "Часть их места на диске успели занять другие файлы, или что-то не прочиталось.",
            ),
            head: vec![lang.pick("Where it was", "Где лежал"), lang.pick("Saved as", "Записан как"), lang.pick("Size", "Размер"), lang.pick("What is wrong", "Что не так")],
            rows: Box::new(part.iter().map(|r| vec![path(&r.path), saved(r), short(&size(r.size, lang)), html(&trouble(r, lang))])),
        });
    }
    if !whole.is_empty() {
        tables.push(Table {
            title: lang.pick("Whole", "Целы"),
            about: "",
            head: vec![lang.pick("Where it was", "Где лежал"), lang.pick("Saved as", "Записан как"), lang.pick("Size", "Размер"), "SHA-256"],
            rows: Box::new(whole.iter().map(|r| {
                let sum = r.sha256.as_deref().map(|s| format!("<code>{}</code>", html(s))).unwrap_or_default();
                vec![path(&r.path), saved(r), short(&size(r.size, lang)), sum]
            })),
        });
    }
    let note = if verified {
        lang.pick("Every file was read again after writing and compared: they match to the byte.", "После записи каждый файл прочитан заново и сверен: совпало до байта.")
    } else {
        ""
    };
    page(&mut io::BufWriter::new(w), lang, &title, &facts, tables, note)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_break_out() {
        assert_eq!(html("<img src=x onerror=\"a('b')\">"), "&lt;img src=x onerror=&quot;a(&#39;b&#39;)&quot;&gt;");
        assert_eq!(csv("=cmd|' /C calc'!A0"), "'=cmd|' /C calc'!A0");
        assert_eq!(csv("a,\"b\"\n"), "\"a,\"\"b\"\"\n\"");
        assert_eq!(link("a b/\"x\".js?#"), "<a href=\"./a%20b/%22x%22.js%3F%23\">a b/&quot;x&quot;.js?#</a>");
        assert_eq!(link("javascript:alert(1)"), "<a href=\"./javascript%3Aalert%281%29\">javascript:alert(1)</a>");
    }
}
