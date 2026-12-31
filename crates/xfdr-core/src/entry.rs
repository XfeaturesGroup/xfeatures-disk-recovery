//! What a scan finds, independent of the file system it came from.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::category::Category;
use crate::text::Lang;

/// How an entry relates to the file system now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// Deleted; its record is still there.
    Deleted,
    /// In the recycle bin / trash: not deleted yet, only moved.
    Recycled,
    /// Found outside the live file system: an old format, a lost partition, a stale tree.
    Lost,
    /// Recognized by content alone; the name is gone.
    Carved,
    /// Present in the live file system.
    Existing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    File,
    Directory,
    /// An NTFS alternate data stream.
    Stream,
    Symlink,
}

/// How much of the content can be expected back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Quality {
    /// Nothing left: overwritten, trimmed, or never stored here.
    Lost,
    /// Some pieces survive.
    Poor,
    /// Most of it survives, or its layout is a guess.
    Fair,
    /// Nothing contradicts a complete recovery.
    Good,
    /// Complete, and the content was checked.
    Excellent,
}

pub fn percent(n: u64, lang: Lang) -> String {
    match lang {
        Lang::En | Lang::It | Lang::Pl | Lang::Pt | Lang::Zh | Lang::Ja => format!("{n}%"),
        Lang::Tr => format!("%{n}"),
        _ => format!("{n} %"),
    }
}

impl Quality {
    /// How whole a file of this grade is, in a word. `intact`: the percent of
    /// its content that nobody has overwritten.
    pub fn word(self, intact: u8, lang: Lang) -> String {
        let w = match self {
            Quality::Lost => lang.pick("name only", "только имя"),
            Quality::Excellent | Quality::Good => lang.pick("intact", "цел"),
            _ if intact < 100 => return percent(u64::from(intact), lang),
            Quality::Fair => lang.pick("doubtful", "под вопросом"),
            Quality::Poor => lang.pick("damaged", "повреждён"),
        };
        w.into()
    }
}

macro_rules! flags {
    ($($(#[$doc:meta])* $name:ident = $bit:literal, $text:literal;)*) => {
        /// Facts behind the quality grade; each has a stable name for the UI.
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(from = "Vec<String>", into = "Vec<&'static str>")]
        pub struct Flags(pub u32);

        impl Flags {
            $($(#[$doc])* pub const $name: Flags = Flags(1 << $bit);)*

            pub fn names(self) -> Vec<&'static str> {
                let mut v = Vec::new();
                $(if self.has(Flags::$name) { v.push($text); })*
                v
            }
        }

        impl From<Vec<String>> for Flags {
            fn from(v: Vec<String>) -> Self {
                let mut f = Flags::default();
                for s in &v {
                    $(if s == $text { f |= Flags::$name; })*
                }
                f
            }
        }
    };
}

flags! {
    /// Stored inside the metadata record itself.
    RESIDENT = 0, "resident";
    /// Every block it used is still free.
    ALL_FREE = 1, "allFree";
    /// Some of its blocks belong to other files now.
    PARTLY_REUSED = 2, "partlyReused";
    /// All of its blocks belong to other files now.
    REUSED = 3, "reused";
    /// The first bytes match the type the name promises.
    HEADER_OK = 4, "headerOk";
    HEADER_MISMATCH = 5, "headerMismatch";
    /// Reads as zeros: erased by TRIM or never written.
    ZEROED = 6, "zeroed";
    /// The block list was gone; contiguous storage is assumed.
    LAYOUT_GUESSED = 7, "layoutGuessed";
    /// The exact size was gone; it is taken from the content or the blocks.
    SIZE_GUESSED = 8, "sizeGuessed";
    COMPRESSED = 9, "compressed";
    ENCRYPTED = 10, "encrypted";
    SPARSE = 11, "sparse";
    /// Taken from an older copy of the metadata in the journal.
    FROM_JOURNAL = 12, "fromJournal";
    /// The parent directory is unknown.
    PATH_LOST = 13, "pathLost";
    NAME_LOST = 14, "nameLost";
    /// Another deleted file claims the same blocks.
    SHARED = 15, "shared";
    /// Part of it lies on unreadable sectors.
    BAD_SECTORS = 16, "badSectors";
    /// Stored in a way this program cannot decode.
    UNSUPPORTED = 17, "unsupported";
    FRAGMENTED = 18, "fragmented";
    /// The structure of the file was followed to its end.
    STRUCTURE_OK = 19, "structureOk";
    /// The end of the file was not found; it may be cut or carry extra bytes.
    END_UNKNOWN = 20, "endUnknown";
    /// Only a trace of the name is left, without content.
    NO_CONTENT = 21, "noContent";
    /// Name and folder were restored from the recycle bin's own records.
    RENAMED_BACK = 22, "renamedBack";
    /// Was thrown into the recycle bin first.
    IN_BIN = 23, "inBin";
    /// Its time of deletion is the moment it was thrown there; when the bin
    /// was emptied is not known.
    BIN_TIME = 24, "binTime";
}

impl Flags {
    pub fn has(self, f: Flags) -> bool {
        self.0 & f.0 != 0
    }
}

impl From<Flags> for Vec<&'static str> {
    fn from(f: Flags) -> Self {
        f.names()
    }
}

impl std::ops::BitOr for Flags {
    type Output = Flags;
    fn bitor(self, o: Flags) -> Flags {
        Flags(self.0 | o.0)
    }
}

impl std::ops::BitOrAssign for Flags {
    fn bitor_assign(&mut self, o: Flags) {
        self.0 |= o.0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    /// NTFS compression, one unit.
    Lznt1,
    Zlib,
    Lzo,
    Zstd,
}

/// One piece of a file, in file order. Offsets are absolute on the scanned media.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "t")]
pub enum Segment {
    Raw {
        off: u64,
        len: u64,
    },
    Zero {
        len: u64,
    },
    /// Bytes kept in the metadata.
    Inline {
        data: Arc<[u8]>,
    },
    /// A compressed run: `pieces` are unpacked to `size` bytes, of which
    /// `skip..skip+len` belong to the file.
    Packed {
        codec: Codec,
        pieces: Vec<(u64, u64)>,
        size: u64,
        skip: u64,
        len: u64,
        /// Btrfs LZO: sector size that segment headers may not straddle.
        #[serde(default)]
        sector: u32,
    },
}

impl Segment {
    pub fn len(&self) -> u64 {
        match self {
            Segment::Raw { len, .. } | Segment::Zero { len } | Segment::Packed { len, .. } => *len,
            Segment::Inline { data } => data.len() as u64,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The content of a file as a list of pieces. Anything past the last segment
/// but inside the entry's size reads as zeros.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Layout(pub Vec<Segment>);

impl Layout {
    pub fn inline(data: &[u8]) -> Self {
        if data.is_empty() { Self::default() } else { Self(vec![Segment::Inline { data: data.into() }]) }
    }

    /// Appends, gluing neighbours together.
    pub fn push(&mut self, s: Segment) {
        if s.is_empty() {
            return;
        }
        match (self.0.last_mut(), &s) {
            (Some(Segment::Raw { off, len }), Segment::Raw { off: o, len: l }) if off.checked_add(*len) == Some(*o) => *len += l,
            (Some(Segment::Zero { len }), Segment::Zero { len: l }) => *len = len.saturating_add(*l),
            _ => self.0.push(s),
        }
    }

    pub fn len(&self) -> u64 {
        self.0.iter().fold(0u64, |a, s| a.saturating_add(s.len()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Cuts everything after `size`.
    pub fn truncate(&mut self, size: u64) {
        let mut left = size;
        self.0.retain_mut(|s| {
            if left == 0 {
                return false;
            }
            let n = s.len();
            if n > left {
                match s {
                    Segment::Raw { len, .. } | Segment::Zero { len } | Segment::Packed { len, .. } => *len = left,
                    Segment::Inline { data } => *data = data[..left as usize].into(),
                }
            }
            left -= n.min(left);
            true
        });
    }

    /// Runs on the disk that hold the content, in file order.
    pub fn disk_runs(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.0.iter().flat_map(|s| {
            let v: Vec<(u64, u64)> = match s {
                Segment::Raw { off, len } => vec![(*off, *len)],
                Segment::Packed { pieces, .. } => pieces.clone(),
                _ => Vec::new(),
            };
            v
        })
    }

    pub fn first_offset(&self) -> Option<u64> {
        self.disk_runs().next().map(|r| r.0)
    }

    /// Number of separate runs on the disk.
    pub fn fragments(&self) -> usize {
        let mut n = 0;
        let mut end = None;
        for (o, l) in self.disk_runs() {
            if end != Some(o) {
                n += 1;
            }
            end = o.checked_add(l);
        }
        n
    }
}

/// Drops dates no file can have: before 1970 or after 2200.
pub fn plausible(ms: i64) -> Option<i64> {
    (1..7_258_118_400_000).contains(&ms).then_some(ms)
}

/// Milliseconds since 1970, UTC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Times {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accessed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<i64>,
}

/// The entry lies outside every known volume.
pub const NO_VOLUME: u16 = u16::MAX;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Number of the entry in its scan; see [`crate::scan::Scan::by_id`].
    pub id: u32,
    pub name: String,
    /// Folder, without a leading or trailing slash; "" is the root.
    pub dir: Arc<str>,
    pub kind: Kind,
    pub state: State,
    pub size: u64,
    pub times: Times,
    pub quality: Quality,
    /// Share of the blocks that nobody else has taken, percent.
    pub intact: u8,
    pub flags: Flags,
    pub category: Category,
    /// Index into the scan's volume list, or [`NO_VOLUME`].
    pub volume: u16,
    /// Where the record was found: "MFT 1234", "inode 88", "jpeg @ 0x1f000".
    pub origin: String,
    pub layout: Layout,
    /// The content was looked at, not only the records about it.
    #[serde(default)]
    pub checked: bool,
    /// Width and height of a picture the way it is shown; zeros — unknown.
    #[serde(default, skip_serializing_if = "is_unknown")]
    pub dims: [u16; 2],
    /// Nobody would look for it: a cache, a temporary file, a part of the
    /// system. See [`crate::service`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub service: bool,
}

fn is_unknown(d: &[u16; 2]) -> bool {
    *d == [0; 2]
}

impl Entry {
    pub fn new(name: impl Into<String>, dir: Arc<str>, kind: Kind, state: State) -> Self {
        let name = name.into();
        Self {
            id: 0,
            category: if kind == Kind::Directory { Category::Folder } else { Category::of_name(&name) },
            name,
            dir,
            kind,
            state,
            size: 0,
            times: Times::default(),
            quality: Quality::Good,
            intact: 100,
            flags: Flags::default(),
            volume: NO_VOLUME,
            origin: String::new(),
            layout: Layout::default(),
            checked: false,
            dims: [0; 2],
            service: false,
        }
    }

    pub fn path(&self) -> String {
        if self.dir.is_empty() { self.name.clone() } else { format!("{}/{}", self.dir, self.name) }
    }

    pub fn ext(&self) -> &str {
        crate::category::extension(&self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_glues_and_cuts() {
        let mut l = Layout::default();
        l.push(Segment::Raw { off: 0, len: 10 });
        l.push(Segment::Raw { off: 10, len: 10 });
        l.push(Segment::Zero { len: 5 });
        l.push(Segment::Raw { off: 100, len: 10 });
        assert_eq!((l.0.len(), l.len(), l.fragments()), (3, 35, 2));
        l.truncate(27);
        assert_eq!(l.0.last(), Some(&Segment::Raw { off: 100, len: 2 }));
        l.truncate(20);
        assert_eq!(l.0.len(), 1);
    }

    #[test]
    fn flags_survive_json() {
        let f = Flags::RESIDENT | Flags::ENCRYPTED;
        let s = serde_json::to_string(&f).unwrap();
        assert_eq!(s, r#"["resident","encrypted"]"#);
        assert_eq!(serde_json::from_str::<Flags>(&s).unwrap(), f);
    }
}
