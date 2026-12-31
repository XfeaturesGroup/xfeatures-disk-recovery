//! Finding files by content, when nothing is left of the file system.
//!
//! A signature only says where a file may begin. Its end is found by walking
//! the structure of the format — markers, chunks, tables — which also throws
//! out false matches. Nothing is cut off at an arbitrary "maximum size"
//! unless the format truly does not tell where it ends.

mod archive;
mod document;
mod media;
mod misc;
mod view;

use std::ops::Range;

use serde::Serialize;

use crate::category::Category;
use crate::entry::Layout;
use crate::source::Media;
pub use view::View;

/// The end of a carved file as its parser sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub size: u64,
    /// The structure was followed to a proper end.
    pub complete: bool,
    /// The format does not tell its size: it may last up to the next file.
    pub open: bool,
    /// A more exact extension than the format's own.
    pub ext: Option<&'static str>,
    /// The original name, when the file carries it.
    pub name: Option<String>,
    /// Of a broken file: up to here its parts were followed one by one, so a
    /// beginning of the same kind among them is a part and not another file.
    pub sure: u64,
}

impl Hit {
    pub fn done(size: u64) -> Option<Self> {
        Some(Self { size, complete: true, open: false, ext: None, name: None, sure: size })
    }
    /// Structure broke at `size`: what precedes may still be useful.
    pub fn cut(size: u64) -> Option<Self> {
        Some(Self { size, complete: false, open: false, ext: None, name: None, sure: 0 })
    }
    pub fn open(size: u64) -> Option<Self> {
        Some(Self { size, complete: false, open: true, ext: None, name: None, sure: 0 })
    }
    pub fn sure(mut self, to: u64) -> Self {
        self.sure = to;
        self
    }
    pub fn ext(mut self, e: &'static str) -> Self {
        self.ext = Some(e);
        self
    }
}

pub struct Format {
    pub id: &'static str,
    pub name: &'static str,
    /// The extension given to carved files.
    pub ext: &'static str,
    /// Extensions whose files must begin with this signature.
    pub exts: &'static [&'static str],
    pub category: Category,
    /// Any of these, at the given offset.
    magic: &'static [(usize, &'static [u8])],
    max: u64,
    parse: fn(&mut View) -> Option<Hit>,
}

const KB: u64 = 1 << 10;
const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

macro_rules! formats {
    ($($id:literal, $name:literal, $ext:literal, $exts:expr, $cat:ident, $magic:expr, $max:expr, $parse:path;)*) => {
        pub static FORMATS: &[Format] = &[
            $(Format { id: $id, name: $name, ext: $ext, exts: &$exts, category: Category::$cat, magic: &$magic, max: $max, parse: $parse },)*
        ];
    };
}

formats! {
    "jpeg", "JPEG image", "jpg", ["jpg", "jpeg", "jpe", "jfif"], Image, [(0, b"\xff\xd8\xff")], 200 * MB, media::jpeg;
    "png", "PNG image", "png", ["png"], Image, [(0, b"\x89PNG\r\n\x1a\n")], GB, media::png;
    "gif", "GIF image", "gif", ["gif"], Image, [(0, b"GIF87a"), (0, b"GIF89a")], 500 * MB, media::gif;
    "bmp", "BMP image", "bmp", ["bmp"], Image, [(0, b"BM")], GB, media::bmp;
    "tiff", "TIFF and camera raw", "tif", ["tif", "tiff", "cr2", "nef", "nrw", "arw", "dng", "pef", "srw", "orf", "rw2"], Image, [(0, b"II*\0"), (0, b"MM\0*"), (0, b"IIRO"), (0, b"IIU\0")], 4 * GB, media::tiff;
    "raf", "Fujifilm raw", "raf", ["raf"], Image, [(0, b"FUJIFILMCCD-RAW")], GB, media::raf;
    "psd", "Photoshop document", "psd", ["psd", "psb"], Image, [(0, b"8BPS")], 8 * GB, media::psd;
    "ico", "Windows icon", "ico", ["ico"], Image, [(0, b"\0\0\x01\0")], 16 * MB, media::ico;
    "riff", "WAV, AVI, WebP", "riff", ["wav", "avi", "webp", "ani"], Video, [(0, b"RIFF"), (0, b"RF64")], 64 * GB, media::riff;
    "isobmff", "MP4, MOV, HEIC, AVIF", "mp4", ["mp4", "m4v", "mov", "m4a", "3gp", "3g2", "heic", "heif", "avif", "cr3", "insv", "lrv"], Video, [(4, b"ftyp"), (4, b"moov"), (4, b"wide"), (4, b"mdat")], 512 * GB, media::isobmff;
    "jp2", "JPEG 2000 image", "jp2", ["jp2", "jpx"], Image, [(0, b"\0\0\0\x0cjP  \r\n\x87\n")], GB, media::jp2;
    "matroska", "MKV, WebM", "mkv", ["mkv", "webm", "mka"], Video, [(0, b"\x1a\x45\xdf\xa3")], 512 * GB, media::matroska;
    "flv", "Flash video", "flv", ["flv"], Video, [(0, b"FLV\x01")], 16 * GB, media::flv;
    "asf", "WMV, WMA", "wmv", ["wmv", "wma", "asf"], Video, [(0, b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\x00\xaa\x00\x62\xce\x6c")], 64 * GB, media::asf;
    "mpeg", "MPEG program stream", "mpg", ["mpg", "mpeg", "vob"], Video, [(0, b"\x00\x00\x01\xba")], 64 * GB, media::mpeg_ps;
    "ts", "MPEG transport stream", "ts", ["m2ts", "mts"], Video, [(0, b"\x47"), (4, b"\x47")], 64 * GB, media::mpeg_ts;
    "mp3", "MP3 audio", "mp3", ["mp3"], Audio, [(0, b"ID3"), (0, b"\xff\xfb"), (0, b"\xff\xfa"), (0, b"\xff\xf3"), (0, b"\xff\xf2")], 2 * GB, media::mp3;
    "aac", "AAC audio", "aac", ["aac"], Audio, [(0, b"\xff\xf1"), (0, b"\xff\xf9")], GB, media::adts;
    "flac", "FLAC audio", "flac", ["flac"], Audio, [(0, b"fLaC")], 4 * GB, media::flac;
    "ogg", "OGG, Opus", "ogg", ["ogg", "oga", "ogv", "opus"], Audio, [(0, b"OggS\0\x02")], 4 * GB, media::ogg;
    "iff", "AIFF audio", "aiff", ["aif", "aiff", "aifc"], Audio, [(0, b"FORM")], 4 * GB, media::iff;
    "midi", "MIDI", "mid", ["mid", "midi"], Audio, [(0, b"MThd\0\0\0\x06")], 64 * MB, media::midi;
    "pdf", "PDF document", "pdf", ["pdf"], Document, [(0, b"%PDF-")], 4 * GB, document::pdf;
    "ole", "Word, Excel, PowerPoint 97–2003", "ole", ["doc", "xls", "ppt", "msg", "vsd", "msi", "pub"], Document, [(0, b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1")], 4 * GB, document::ole;
    "rtf", "Rich text", "rtf", ["rtf"], Document, [(0, b"{\\rtf")], 512 * MB, document::rtf;
    "djvu", "DjVu document", "djvu", ["djvu", "djv"], Document, [(0, b"AT&TFORM")], 2 * GB, document::djvu;
    "dwg", "AutoCAD drawing", "dwg", ["dwg"], Document, [(0, b"AC1012"), (0, b"AC1014"), (0, b"AC1015"), (0, b"AC1018"), (0, b"AC1021"), (0, b"AC1024"), (0, b"AC1027"), (0, b"AC1032")], 64 * MB, document::dwg;
    "xml", "XML, SVG", "xml", ["svg", "fb2"], Code, [(0, b"<?xml "), (0, b"\xef\xbb\xbf<?xml "), (0, b"<svg ")], 256 * MB, document::xml;
    "html", "Web page", "html", [], Code, [(0, b"<!DOCTYPE html"), (0, b"<!doctype html"), (0, b"<html")], 32 * MB, document::html;
    "vcard", "Contacts", "vcf", ["vcf"], Mail, [(0, b"BEGIN:VCARD")], 256 * MB, document::vcard;
    "ical", "Calendar", "ics", ["ics"], Mail, [(0, b"BEGIN:VCALENDAR")], 64 * MB, document::ical;
    "eml", "E-mail message", "eml", ["eml"], Mail, [(0, b"Return-Path: "), (0, b"Received: "), (0, b"Delivered-To: "), (0, b"MIME-Version: 1.0"), (0, b"Message-ID: ")], 128 * MB, document::eml;
    "zip", "ZIP, DOCX, XLSX, PPTX, ODT, EPUB, APK", "zip", ["zip", "docx", "docm", "xlsx", "xlsm", "pptx", "ppsx", "odt", "ods", "odp", "odg", "epub", "jar", "apk", "ipa", "cbz", "vsdx"], Archive, [(0, b"PK\x03\x04")], 256 * GB, archive::zip;
    "rar", "RAR archive", "rar", ["rar", "cbr"], Archive, [(0, b"Rar!\x1a\x07\x00"), (0, b"Rar!\x1a\x07\x01\x00")], 256 * GB, archive::rar;
    "7z", "7-Zip archive", "7z", ["7z"], Archive, [(0, b"7z\xbc\xaf\x27\x1c")], 256 * GB, archive::seven_zip;
    "gzip", "GZIP archive", "gz", ["gz", "tgz"], Archive, [(0, b"\x1f\x8b\x08")], 16 * GB, archive::gzip;
    "bzip2", "BZIP2 archive", "bz2", ["bz2", "tbz2"], Archive, [(4, b"1AY&SY")], 4 * GB, archive::bzip2;
    "xz", "XZ archive", "xz", ["xz", "txz"], Archive, [(0, b"\xfd7zXZ\0")], 16 * GB, archive::xz;
    "zstd", "Zstandard archive", "zst", ["zst"], Archive, [(0, b"\x28\xb5\x2f\xfd")], 64 * GB, archive::zstd;
    "lz4", "LZ4 archive", "lz4", ["lz4"], Archive, [(0, b"\x04\x22\x4d\x18")], 64 * GB, archive::lz4;
    "tar", "TAR archive", "tar", ["tar"], Archive, [(257, b"ustar")], 256 * GB, archive::tar;
    "cab", "Windows cabinet", "cab", ["cab"], Archive, [(0, b"MSCF\0\0\0\0")], 2 * GB, archive::cab;
    "ar", "DEB package, static library", "a", ["deb"], Executable, [(0, b"!<arch>\n")], 4 * GB, archive::ar;
    "sqlite", "SQLite database", "sqlite", ["sqlite", "sqlite3", "db3"], Database, [(0, b"SQLite format 3\0")], 256 * GB, misc::sqlite;
    "kdbx", "KeePass password database", "kdbx", ["kdbx"], Database, [(0, b"\x03\xd9\xa2\x9a\x67\xfb\x4b\xb5")], 256 * MB, misc::kdbx;
    "access", "Access database", "mdb", ["mdb", "accdb"], Database, [(0, b"\0\x01\0\0Standard Jet DB\0"), (0, b"\0\x01\0\0Standard ACE DB\0")], 2 * GB, misc::access;
    "pem", "Keys and certificates", "pem", ["pem"], Database, [(0, b"-----BEGIN ")], MB, misc::pem;
    "pst", "Outlook mailbox", "pst", ["pst", "ost"], Mail, [(0, b"!BDN")], 64 * GB, misc::pst;
    "pe", "Windows program", "exe", ["exe", "dll", "sys", "scr"], Executable, [(0, b"MZ")], 4 * GB, misc::pe;
    "elf", "Linux program", "elf", ["so"], Executable, [(0, b"\x7fELF")], 4 * GB, misc::elf;
    "sfnt", "TrueType, OpenType font", "ttf", ["ttf", "otf", "ttc"], Font, [(0, b"\0\x01\0\0\0"), (0, b"OTTO\0"), (0, b"ttcf\0")], 256 * MB, misc::sfnt;
    "woff", "Web font", "woff", ["woff", "woff2"], Font, [(0, b"wOFF"), (0, b"wOF2")], 64 * MB, misc::woff;
    "blend", "Blender project", "blend", [], Code, [(0, b"BLENDER")], 16 * GB, misc::blend;
    "torrent", "Torrent", "torrent", ["torrent"], System, [(0, b"d8:announce"), (0, b"d13:announce-list")], 64 * MB, misc::torrent;
    "regf", "Registry hive", "hive", [], System, [(0, b"regf")], 2 * GB, misc::regf;
    "evtx", "Windows event log", "evtx", ["evtx"], System, [(0, b"ElfFile\0")], 4 * GB, misc::evtx;
}

/// Longest signature including its offset.
pub const HEAD: usize = 512;

impl Format {
    pub fn matches(&self, head: &[u8]) -> bool {
        self.magic.iter().any(|(o, m)| crate::bytes::has(head, *o, m))
    }

    /// Does the file at the beginning of `view` make sense, and how long is it?
    pub fn measure(&self, view: &mut View) -> Option<Hit> {
        view.limit(self.max);
        let h = (self.parse)(view)?;
        (h.size > 0 && h.size <= view.len()).then_some(h)
    }
}

/// Formats by the first byte of the signature, plus those that match elsewhere.
pub struct Index {
    first: Vec<Vec<&'static Format>>,
    inner: Vec<&'static Format>,
}

impl Index {
    pub fn new(want: impl Fn(&Format) -> bool) -> Self {
        let mut i = Self { first: (0..256).map(|_| Vec::new()).collect(), inner: Vec::new() };
        for f in FORMATS.iter().filter(|f| want(f)) {
            for (o, m) in f.magic {
                let list = if *o == 0 { &mut i.first[m[0] as usize] } else { &mut i.inner };
                if !list.iter().any(|x| x.id == f.id) {
                    list.push(f);
                }
            }
        }
        i
    }

    #[inline]
    pub fn candidates<'a>(&'a self, head: &'a [u8]) -> impl Iterator<Item = &'static Format> + 'a {
        let by_first = head.first().map(|b| self.first[*b as usize].as_slice()).unwrap_or(&[]);
        by_first.iter().chain(&self.inner).copied().filter(|f| f.matches(head))
    }
}

/// The format a file with this extension must have.
pub fn expected(ext: &str) -> Option<&'static Format> {
    let e = ext.to_ascii_lowercase();
    FORMATS.iter().find(|f| f.exts.contains(&e.as_str()))
}

pub fn matches_ext(head: &[u8], want: Option<&'static Format>) -> bool {
    want.is_some_and(|f| f.matches(head))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Yes,
    /// Nothing to compare with, or a format people and programs do give this
    /// name to: a password makes DOCX another container, a browser saves WebP
    /// as JPG, a bank sends a web page as XLS.
    Unsure,
    No,
}

/// Whether a file that begins with `head` can have this extension.
pub fn fits(ext: &str, head: &[u8]) -> Fit {
    let Some(want) = expected(ext) else { return Fit::Unsure };
    let at = |o: usize, m: &[u8]| crate::bytes::has(head, o, m);
    if want.matches(head) {
        return Fit::Yes;
    }
    let is_media = |f: &Format| matches!(f.category, Category::Image | Category::Video | Category::Audio);
    let found = sniff(head);
    let is = |ids: &[&str]| found.is_some_and(|f| ids.contains(&f.id));
    let known = match want.id {
        // An empty archive, and rarer first boxes of a movie.
        "zip" if at(0, b"PK\x05\x06") => return Fit::Yes,
        "isobmff" if [&b"free"[..], b"skip", b"pnot"].iter().any(|m| at(4, m)) => return Fit::Yes,
        "zip" => is(&["ole"]),
        "ole" => is(&["rtf", "xml", "html", "zip"]) || crate::bytes::is_plain(head),
        "eml" | "xml" | "vcard" | "ical" | "pem" => crate::bytes::is_plain(head),
        "torrent" => head.first() == Some(&b'd') && head.get(1).is_some_and(u8::is_ascii_digit),
        _ => is_media(want) && found.is_some_and(is_media),
    };
    if known { Fit::Unsure } else { Fit::No }
}

/// Recognizes a file by its first bytes; weak two-byte signatures do not count.
pub fn sniff(head: &[u8]) -> Option<&'static Format> {
    FORMATS.iter().find(|f| f.magic.iter().any(|(o, m)| m.len() >= 3 && *m != b"\0\0\x01\0" && crate::bytes::has(head, *o, m)))
}

/// Runs the parsers over a file whose place is already known.
pub fn measure(media: &Media, layout: &Layout) -> Option<(&'static Format, Hit)> {
    let ranges: Vec<Range<u64>> = layout.disk_runs().map(|(o, l)| o..o.saturating_add(l)).collect();
    let head = View::new(media, ranges.clone()).upto(0, HEAD).to_vec();
    // Weak signatures are fine here: the parser confirms them.
    FORMATS.iter().filter(|f| f.matches(&head)).find_map(|f| Some((f, f.measure(&mut View::new(media, ranges.clone()))?)))
}

/// What the content says about itself: a name and a date.
pub fn describe(id: &str, v: &mut View) -> (Option<String>, Option<i64>) {
    match id {
        "jpeg" | "tiff" => (None, media::exif_time(v)),
        "isobmff" => (None, media::movie_time(v)),
        "mp3" => (media::song_name(v), None),
        _ => (None, None),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub ext: &'static str,
    pub extensions: &'static [&'static str],
    pub category: Category,
}

pub fn catalog() -> Vec<FormatInfo> {
    FORMATS.iter().map(|f| FormatInfo { id: f.id, name: f.name, ext: f.ext, extensions: f.exts, category: f.category }).collect()
}

const _: () = assert!(KB == 1024);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_consistent() {
        let mut ids: Vec<_> = FORMATS.iter().map(|f| f.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), FORMATS.len());
        for f in FORMATS {
            assert!(!f.magic.is_empty() && f.max > 0);
            assert!(f.magic.iter().all(|(o, m)| o + m.len() <= HEAD));
            for e in f.exts {
                assert_eq!(expected(e).unwrap().id, f.id, "{e} is claimed twice");
            }
        }
    }

    #[test]
    fn names_that_do_not_match_the_content() {
        let fit = |ext, head: &[u8]| fits(ext, head);
        assert_eq!([fit("jpg", b"\xff\xd8\xff\xe0"), fit("jpg", b"\x89PNG\r\n\x1a\n"), fit("jpg", b"PK\x03\x04"), fit("jpg", b"hello")], [Fit::Yes, Fit::Unsure, Fit::No, Fit::No]);
        assert_eq!([fit("docx", b"PK\x05\x06\0\0"), fit("docx", b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"), fit("docx", b"text")], [Fit::Yes, Fit::Unsure, Fit::No]);
        assert_eq!([fit("xls", b"<html><table>"), fit("pub", b"ssh-ed25519 AAAA"), fit("doc", b"\x01\x02\x03\x04")], [Fit::Unsure, Fit::Unsure, Fit::No]);
        assert_eq!(
            [fit("eml", b"Subject: \xd0\xd2\xc9\r\nFrom: a"), fit("eml", b"\0\x01\x02"), fit("mov", b"\0\0\0\x08skip"), fit("txt", b"\0")],
            [Fit::Unsure, Fit::No, Fit::Yes, Fit::Unsure]
        );
    }

    /// Every parser is fed noise behind a valid signature: it must end, not
    /// panic, and never report more than there is.
    #[test]
    fn noise_after_a_signature() {
        let mut x = 0x9E37_79B9u32;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        for f in FORMATS {
            for round in 0..60 {
                let mut d: Vec<u8> = match round % 3 {
                    0 => (0..20_000).map(|_| rnd() as u8).collect(),
                    1 => vec![0; 20_000],
                    _ => (0..20_000).map(|_| if rnd() % 4 == 0 { rnd() as u8 } else { 0 }).collect(),
                };
                let (o, m) = f.magic[round % f.magic.len()];
                d[o..o + m.len()].copy_from_slice(m);
                let n = 1 + rnd() as usize % d.len();
                d.truncate(n.max(o + m.len()));
                let media = Media::from_bytes(d.clone());
                if let Some(h) = f.measure(&mut View::new(&media, vec![0..d.len() as u64])) {
                    assert!(h.size <= d.len() as u64, "{}", f.id);
                }
            }
        }
    }
}
