//! A finished scan as a file, so that a night's work survives a reboot.
//!
//! The format is gzip over JSON lines: a header, what an interrupted search
//! has to come back to, then one entry per line.

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};

use crate::entry::Entry;
use crate::error::{Error, Result};
use crate::scan::{Origin, Scan, ScanOptions, ScanVolume};
use crate::source::{Media, Volume};
use crate::text;
use crate::{fs, guard};

const FORMAT: &str = "xfdr-session";
const VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Header {
    format: String,
    version: u32,
    program: String,
    /// Device or image that was scanned.
    pub source: String,
    pub len: u64,
    pub started_at: i64,
    pub options: ScanOptions,
    pub volumes: Vec<ScanVolume>,
    pub entries: usize,
    /// How far the search by content had got.
    #[serde(default)]
    pub swept: u64,
}

/// Saves the results. The place is checked like any other destination.
pub fn save(scan: &Scan, path: &Path, force: bool) -> Result<()> {
    guard::folder_for(&scan.media, path, force)?;
    let entries = scan.entries.read().map_err(|_| Error::Internal("lock".into()))?;
    let head = Header {
        format: FORMAT.into(),
        version: VERSION,
        program: env!("CARGO_PKG_VERSION").into(),
        source: scan.media.label().into(),
        len: scan.media.len(),
        started_at: scan.started_at,
        options: scan.opts.clone(),
        volumes: scan.volumes.read().map(|v| v.clone()).unwrap_or_default(),
        entries: entries.len(),
        swept: scan.swept(),
    };
    let f = OpenOptions::new().write(true).create_new(true).open(path)?;
    crate::recover::owner::give_file(&f);
    let mut w = BufWriter::new(GzEncoder::new(f, Compression::new(5)));
    let json = |e: serde_json::Error| Error::Io(e.into());
    serde_json::to_writer(&mut w, &head).map_err(json)?;
    w.write_all(b"\n")?;
    serde_json::to_writer(&mut w, &scan.leads()).map_err(json)?;
    w.write_all(b"\n")?;
    for e in entries.iter() {
        serde_json::to_writer(&mut w, e).map_err(json)?;
        w.write_all(b"\n")?;
    }
    w.into_inner().map_err(|e| Error::Io(e.into_error()))?.finish()?.sync_all()?;
    Ok(())
}

fn lines(path: &Path) -> Result<impl Iterator<Item = std::io::Result<String>>> {
    let f = std::fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(path.display().to_string()),
        _ => e.into(),
    })?;
    // A line holds one entry; a layout of a million pieces still fits.
    Ok(BufReader::new(GzDecoder::new(f)).take(64 << 30).lines())
}

fn parse_header(line: Option<std::io::Result<String>>) -> Result<Header> {
    let bad = || Error::Unsupported(text!("This is not a saved search of Xfeatures Disk Recovery.", "Это не сохранённый поиск Xfeatures Disk Recovery."));
    let h: Header = serde_json::from_str(&line.ok_or_else(bad)?.map_err(|_| bad())?).map_err(|_| bad())?;
    if h.format != FORMAT {
        return Err(bad());
    }
    if h.version > VERSION {
        return Err(Error::Unsupported(text!("This search was saved by a newer version of the program.", "Этот поиск сохранён более новой версией программы.")));
    }
    Ok(h)
}

pub fn header(path: &Path) -> Result<Header> {
    parse_header(lines(path)?.next())
}

/// Opens the source of a session. An image that was moved together with the
/// session is found beside it.
fn reopen(path: &Path, h: &Header, other: Option<&str>) -> Result<Media> {
    if let Some(o) = other {
        return Media::open(o);
    }
    match Media::open(&h.source) {
        Err(e @ Error::NotFound(_)) => {
            let name = h.source.rsplit(['/', '\\']).next().unwrap_or("");
            let near = path.with_file_name(name);
            if name.is_empty() || !near.is_file() {
                return Err(e);
            }
            Media::open(&near.to_string_lossy())
        }
        r => r,
    }
}

/// Another disk may get the name the scanned one had: every volume with a
/// serial number must be where it was, unless the disk was formatted since.
fn is_same(media: &Media, volumes: &[ScanVolume]) -> bool {
    let known: Vec<_> = volumes.iter().filter(|v| matches!(v.origin, Origin::Whole | Origin::Partition)).filter_map(|v| Some((v, v.fs.as_ref()?.id.as_ref()?))).collect();
    known.is_empty() || known.iter().any(|(v, id)| fs::detect(&Volume::new(media, v.start, v.len)).and_then(|f| f.id).as_ref() == Some(id))
}

/// Loads a session and opens its source, or `other` when the disk has another
/// name now. A source of another size is refused: offsets would be wrong.
pub fn load(path: &Path, other: Option<&str>) -> Result<Arc<Scan>> {
    let mut it = lines(path)?;
    let h = parse_header(it.next())?;
    let media = reopen(path, &h, other)?;
    if media.len() != h.len {
        return Err(Error::Unsupported(text!("{} is not the disk of this search: the size differs.", "{}: искали не на этом диске, размер не совпадает.", media.label())));
    }
    if other.is_none() && !is_same(&media, &h.volumes) {
        return Err(Error::Unsupported(text!(
            "{} is not the disk of this search: other volumes are on it now.",
            "{}: искали не на этом диске, тома на нём другие.",
            media.label()
        )));
    }
    let broken = |e: serde_json::Error| Error::corrupt(format!("session: {e}"));
    let leads: Vec<u64> = it.next().transpose()?.map_or(Ok(Vec::new()), |l| serde_json::from_str(&l)).map_err(broken)?;
    let mut entries: Vec<Entry> = Vec::with_capacity(h.entries.min(1 << 20));
    for l in it {
        let mut e: Entry = serde_json::from_str(&l?).map_err(broken)?;
        e.id = entries.len() as u32;
        entries.push(e);
    }
    Ok(Scan::restored(media, h.options, h.started_at, entries, h.volumes, h.swept, leads))
}
