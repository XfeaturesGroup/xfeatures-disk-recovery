//! MFT records: fixups, attributes, data runs.

use crate::bytes::{has, le16, le32, le64, slice, u8_at, utf16le};
use crate::entry::{Codec, Layout, Segment, Times};

pub const ATTR_STANDARD: u32 = 0x10;
pub const ATTR_LIST: u32 = 0x20;
pub const ATTR_NAME: u32 = 0x30;
pub const ATTR_VOLUME_NAME: u32 = 0x60;
pub const ATTR_VOLUME_INFO: u32 = 0x70;
pub const ATTR_DATA: u32 = 0x80;
pub const ATTR_REPARSE: u32 = 0xC0;

const FLAG_COMPRESSED: u16 = 0x0001;
const FLAG_ENCRYPTED: u16 = 0x4000;
const FLAG_SPARSE: u16 = 0x8000;

/// 1601 → 1970 in 100 ns ticks.
const EPOCH: u64 = 116_444_736_000_000_000;

/// FILETIME to Unix milliseconds; nonsense dates are dropped.
pub fn filetime(v: u64) -> Option<i64> {
    // Up to the year 2200.
    if !(EPOCH / 100..EPOCH + 72_580_000_000_000_000 * 10).contains(&v) {
        return None;
    }
    Some((v as i64 - EPOCH as i64) / 10_000)
}

/// File reference: record number and the sequence number it had.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Ref {
    pub no: u64,
    pub seq: u16,
}

impl Ref {
    pub fn from_raw(v: u64) -> Self {
        Self { no: v & 0xffff_ffff_ffff, seq: (v >> 48) as u16 }
    }
}

#[derive(Clone, Debug)]
pub struct Name {
    pub parent: Ref,
    /// 0 POSIX, 1 Win32, 2 DOS (8.3), 3 both.
    pub space: u8,
    pub name: String,
    pub times: Times,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    /// `None` — a hole.
    pub lcn: Option<u64>,
    pub len: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Runs {
    pub start_vcn: u64,
    pub runs: Vec<Run>,
    /// Size and initialized size; only the first piece of a stream has them.
    pub size: u64,
    pub valid: u64,
    pub unit: u8,
    /// The run list ended with something impossible.
    pub broken: bool,
}

#[derive(Clone, Debug)]
pub enum Data {
    Resident(Vec<u8>),
    Runs(Runs),
}

#[derive(Clone, Debug)]
pub struct Stream {
    pub name: String,
    pub flags: u16,
    pub data: Data,
}

impl Stream {
    pub fn is_compressed(&self) -> bool {
        self.flags & FLAG_COMPRESSED != 0
    }
    pub fn is_encrypted(&self) -> bool {
        self.flags & FLAG_ENCRYPTED != 0
    }
    pub fn is_sparse(&self) -> bool {
        self.flags & FLAG_SPARSE != 0
    }
}

#[derive(Clone, Debug)]
pub struct Record {
    pub no: u64,
    pub seq: u16,
    pub in_use: bool,
    pub is_dir: bool,
    /// For an extension record: the record it continues.
    pub base: Option<Ref>,
    pub names: Vec<Name>,
    pub std: Times,
    pub streams: Vec<Stream>,
    pub reparse: Option<u32>,
    pub has_list: bool,
}

impl Record {
    /// The name people see: Win32 before POSIX, 8.3 only when alone.
    pub fn best_name(&self) -> Option<&Name> {
        self.names.iter().min_by_key(|n| match n.space {
            1 | 3 => 0,
            0 => 1,
            _ => 2,
        })
    }
}

/// Restores the last two bytes of every 512-byte stride, which NTFS replaces
/// with a counter to detect torn writes. `false` — the record is torn or fake.
pub fn fixup(rec: &mut [u8]) -> bool {
    let (Some(off), Some(count)) = (le16(rec, 4), le16(rec, 6)) else { return false };
    let (off, count) = (off as usize, count as usize);
    if count < 2 || (count - 1) * 512 > rec.len() || off < 0x28 || off + count * 2 > 512 - 2 {
        return false;
    }
    let usn = [rec[off], rec[off + 1]];
    for i in 1..count {
        let end = i * 512 - 2;
        if rec[end..end + 2] != usn {
            return false;
        }
        let (a, b) = (rec[off + i * 2], rec[off + i * 2 + 1]);
        rec[end] = a;
        rec[end + 1] = b;
    }
    true
}

pub struct Attr<'a> {
    pub kind: u32,
    pub name: String,
    pub flags: u16,
    /// Content of a resident attribute.
    pub value: Option<&'a [u8]>,
    /// The whole attribute, for non-resident ones.
    pub raw: &'a [u8],
}

/// Attributes of a fixed-up record.
pub fn attrs(rec: &[u8]) -> impl Iterator<Item = Attr<'_>> {
    let used = le32(rec, 0x18).unwrap_or(0) as usize;
    let end = used.min(rec.len());
    let mut at = le16(rec, 0x14).unwrap_or(0) as usize;
    std::iter::from_fn(move || {
        let kind = le32(rec, at)?;
        let len = le32(rec, at + 4)? as usize;
        if kind == u32::MAX || kind == 0 || len < 24 || !len.is_multiple_of(8) || at + len > end {
            return None;
        }
        let raw = slice(rec, at, len)?;
        at += len;
        let nlen = raw[9] as usize * 2;
        let name = slice(raw, le16(raw, 10)? as usize, nlen).map(utf16le).unwrap_or_default();
        let value = if raw[8] == 0 { Some(slice(raw, le16(raw, 20)? as usize, le32(raw, 16)? as usize).unwrap_or(&[])) } else { None };
        Some(Attr { kind, name, flags: le16(raw, 12)?, value, raw })
    })
}

/// Decodes a mapping-pairs array. `clusters` bounds every address.
pub fn decode_runs(mut b: &[u8], clusters: u64) -> (Vec<Run>, bool) {
    let mut out = Vec::new();
    let mut lcn = 0i64;
    loop {
        let Some(&h) = b.first() else { return (out, true) };
        if h == 0 {
            return (out, false);
        }
        let (ln, on) = ((h & 15) as usize, (h >> 4) as usize);
        if ln == 0 || ln > 8 || on > 8 || b.len() < 1 + ln + on {
            return (out, true);
        }
        let mut raw = [0u8; 8];
        raw[..ln].copy_from_slice(&b[1..1 + ln]);
        let len = u64::from_le_bytes(raw);
        let hole = on == 0;
        if !hole {
            let o = &b[1 + ln..1 + ln + on];
            let mut raw = if o[on - 1] & 0x80 != 0 { [0xffu8; 8] } else { [0u8; 8] };
            raw[..on].copy_from_slice(o);
            lcn = lcn.wrapping_add(i64::from_le_bytes(raw));
        }
        b = &b[1 + ln + on..];
        if len == 0 || len > 1 << 44 || !hole && (lcn < 0 || (lcn as u64).saturating_add(len) > clusters) {
            return (out, true);
        }
        out.push(Run { lcn: (!hole).then_some(lcn as u64), len });
    }
}

fn parse_name(v: &[u8]) -> Option<Name> {
    let n = u8_at(v, 64)? as usize;
    let name = utf16le(slice(v, 66, n * 2)?);
    if name.is_empty() || name.contains(['\0', '/']) {
        return None;
    }
    let t = |o| le64(v, o).and_then(filetime);
    Some(Name { parent: Ref::from_raw(le64(v, 0)?), space: u8_at(v, 65)?, name, times: Times { created: t(8), modified: t(16), accessed: t(32), deleted: None } })
}

/// Parses a record after [`fixup`]. `no` is its place in the MFT when known.
pub fn parse(rec: &[u8], no: Option<u64>, clusters: u64) -> Option<Record> {
    if !has(rec, 0, b"FILE") {
        return None;
    }
    let flags = le16(rec, 0x16)?;
    let base = Ref::from_raw(le64(rec, 0x20)?);
    let mut r = Record {
        no: match no {
            Some(n) => n,
            // NTFS 3.1 and later store the number in the record itself.
            None => le32(rec, 0x2c)? as u64,
        },
        seq: le16(rec, 0x10)?,
        in_use: flags & 1 != 0,
        is_dir: flags & 2 != 0,
        base: (base.no != 0).then_some(base),
        names: Vec::new(),
        std: Times::default(),
        streams: Vec::new(),
        reparse: None,
        has_list: false,
    };
    for a in attrs(rec) {
        match (a.kind, a.value) {
            (ATTR_STANDARD, Some(v)) => {
                let t = |o| le64(v, o).and_then(filetime);
                r.std = Times { created: t(0), modified: t(8), accessed: t(24), deleted: None };
            }
            (ATTR_LIST, _) => r.has_list = true,
            (ATTR_NAME, Some(v)) => r.names.extend(parse_name(v)),
            (ATTR_REPARSE, Some(v)) => r.reparse = le32(v, 0),
            (ATTR_DATA, Some(v)) => r.streams.push(Stream { name: a.name, flags: a.flags, data: Data::Resident(v.to_vec()) }),
            (ATTR_DATA, None) => r.streams.extend(nonresident(&a, clusters)),
            _ => {}
        }
    }
    Some(r)
}

pub fn nonresident(a: &Attr, clusters: u64) -> Option<Stream> {
    let start_vcn = le64(a.raw, 16)?;
    let (runs, broken) = decode_runs(a.raw.get(le16(a.raw, 32)? as usize..)?, clusters);
    let first = start_vcn == 0;
    let size = if first { le64(a.raw, 48)? } else { 0 };
    let valid = if first { le64(a.raw, 56)?.min(size) } else { 0 };
    Some(Stream { name: a.name.clone(), flags: a.flags, data: Data::Runs(Runs { start_vcn, runs, size, valid, unit: u8_at(a.raw, 34)?, broken }) })
}

/// Joins the pieces of one stream, which may be spread over several records.
/// `None` when the first piece, the one with the size, is missing.
pub fn assemble(mut parts: Vec<Runs>) -> Option<Runs> {
    parts.sort_by_key(|p| p.start_vcn);
    let mut it = parts.into_iter();
    let mut all = it.next().filter(|p| p.start_vcn == 0)?;
    let mut vcn: u64 = all.runs.iter().map(|r| r.len).sum();
    for p in it {
        if p.start_vcn < vcn {
            continue; // a stale duplicate
        }
        if p.start_vcn > vcn {
            // A lost piece: keep the rest in place, zeros in between.
            all.runs.push(Run { lcn: None, len: p.start_vcn - vcn });
            all.broken = true;
            vcn = p.start_vcn;
        }
        vcn = vcn.saturating_add(p.runs.iter().map(|r| r.len).sum::<u64>());
        all.broken |= p.broken;
        all.runs.extend(p.runs);
    }
    Some(all)
}

/// Turns runs into media segments.
pub fn layout(r: &Runs, compressed: bool, base: u64, cluster: u64) -> Layout {
    let mut l = Layout::default();
    let raw = |lcn: u64, n: u64| Segment::Raw { off: base + lcn * cluster, len: n * cluster };
    let need = r.valid.div_ceil(cluster);
    let unit = (compressed && (1..=8).contains(&r.unit)).then(|| 1u64 << r.unit);
    let mut vcn = 0u64;
    match unit {
        None => {
            for run in &r.runs {
                if vcn >= need {
                    break;
                }
                let n = run.len.min(need - vcn);
                l.push(match run.lcn {
                    Some(lcn) => raw(lcn, n),
                    None => Segment::Zero { len: n.saturating_mul(cluster) },
                });
                vcn += n;
            }
        }
        Some(unit) => {
            let mut it = r.runs.iter().copied();
            let mut cur = it.next();
            while let Some(run) = cur {
                if vcn >= need {
                    break;
                }
                // Whole units inside one run need no unpacking.
                let whole = run.len / unit * unit;
                if whole > 0 {
                    l.push(match run.lcn {
                        Some(lcn) => raw(lcn, whole),
                        None => Segment::Zero { len: whole.saturating_mul(cluster) },
                    });
                    vcn += whole;
                    cur = if run.len > whole { Some(Run { lcn: run.lcn.map(|x| x + whole), len: run.len - whole }) } else { it.next() };
                    continue;
                }
                // Otherwise the unit is made of several runs: stored blocks first, then a hole.
                let mut left = unit;
                let mut pieces = Vec::new();
                let mut stored = 0;
                while left > 0 {
                    let Some(run) = cur else { break };
                    let n = run.len.min(left);
                    if let Some(lcn) = run.lcn {
                        pieces.push((base + lcn * cluster, n * cluster));
                        stored += n;
                    }
                    left -= n;
                    cur = if run.len > n { Some(Run { lcn: run.lcn.map(|x| x + n), len: run.len - n }) } else { it.next() };
                }
                let bytes = unit * cluster;
                if stored == 0 {
                    l.push(Segment::Zero { len: bytes });
                } else if stored == unit {
                    pieces.into_iter().for_each(|(off, len)| l.push(Segment::Raw { off, len }));
                } else {
                    l.push(Segment::Packed { codec: Codec::Lznt1, pieces, size: bytes, skip: 0, len: bytes, sector: 0 });
                }
                vcn += unit;
            }
        }
    }
    l.truncate(r.valid);
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs() {
        // 24 clusters at 0x5634, a hole of 16, 8 clusters 16 before the first.
        let b = [0x21, 0x18, 0x34, 0x56, 0x01, 0x10, 0x11, 0x08, 0xf0, 0x00];
        let (r, broken) = decode_runs(&b, 1 << 20);
        assert!(!broken);
        assert_eq!(r, [Run { lcn: Some(0x5634), len: 24 }, Run { lcn: None, len: 16 }, Run { lcn: Some(0x5624), len: 8 }]);
        assert!(decode_runs(&b, 100).1);
        assert!(decode_runs(&[0x99], 100).1);
        assert!(decode_runs(&[0x21, 1], 100).1);
    }

    #[test]
    fn compressed_units() {
        let r = Runs {
            runs: vec![Run { lcn: Some(100), len: 32 }, Run { lcn: Some(200), len: 3 }, Run { lcn: None, len: 13 }, Run { lcn: None, len: 32 }],
            size: 80 * 4096 - 5,
            valid: 80 * 4096 - 5,
            unit: 4,
            ..Default::default()
        };
        let l = layout(&r, true, 0, 4096);
        assert_eq!(l.0.len(), 3);
        assert_eq!(l.0[0], Segment::Raw { off: 409600, len: 32 * 4096 });
        assert!(matches!(&l.0[1], Segment::Packed { pieces, .. } if pieces == &[(200 * 4096, 3 * 4096)]));
        assert_eq!(l.len(), r.size);
    }

    #[test]
    fn a_lost_piece_keeps_the_rest_in_place() {
        let p = |start_vcn, lcn, len| Runs { start_vcn, runs: vec![Run { lcn: Some(lcn), len }], size: 100, ..Default::default() };
        let a = assemble(vec![p(20, 500, 5), p(0, 10, 10)]).unwrap();
        assert!(a.broken);
        assert_eq!(a.runs[1], Run { lcn: None, len: 10 });
        assert!(assemble(vec![p(20, 500, 5)]).is_none());
    }

    #[test]
    fn dates() {
        assert_eq!(filetime(EPOCH), Some(0));
        assert_eq!(filetime(0), None);
        assert_eq!(filetime(u64::MAX), None);
    }
}
