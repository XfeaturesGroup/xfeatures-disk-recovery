//! MFT records met outside the live MFT: what is left of a formatted or
//! deleted NTFS volume.

use std::collections::HashMap;

use super::record::{self, Data, Record};
use super::usn::Journal;
use super::{Geometry, Tables, emit};
use crate::bytes::{has, le16, le32};
use crate::fs::ScanCtx;

/// No address limit: the volume the record belonged to is not known yet.
const ANY: u64 = 1 << 44;

#[derive(Default)]
pub struct LostRecords {
    found: Vec<(u64, Record)>,
}

/// Size of the MFT record that seems to begin here.
pub fn record_size(b: &[u8]) -> Option<usize> {
    if !has(b, 0, b"FILE") {
        return None;
    }
    let (size, used) = (le32(b, 0x1c)? as usize, le32(b, 0x18)? as usize);
    (matches!(size, 1024 | 2048 | 4096) && used <= size && used >= 0x30 && le16(b, 4)? < 0x100).then_some(size)
}

impl LostRecords {
    /// Takes a copy of a possible record found at media offset `at`.
    pub fn offer(&mut self, at: u64, mut rec: Vec<u8>) -> bool {
        if !record::fixup(&mut rec) {
            return false;
        }
        match record::parse(&rec, None, ANY) {
            Some(r) if !r.names.is_empty() || !r.streams.is_empty() || r.base.is_some() => {
                self.found.push((at, r));
                true
            }
            _ => false,
        }
    }

    pub fn len(&self) -> usize {
        self.found.len()
    }

    pub fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    /// Records inside a media range.
    pub fn split_off(&mut self, range: std::ops::Range<u64>) -> Self {
        let (inside, rest) = std::mem::take(&mut self.found).into_iter().partition(|(o, _)| range.contains(o));
        self.found = rest;
        Self { found: inside }
    }

    /// Works out the volume from the MFT's description of itself: record 0
    /// names the cluster it lies at, record 1 the cluster of its copy. Without
    /// the copy, one of `bases` has to be where the volume began.
    pub fn solve(&self, media_len: u64, bases: &[u64]) -> Option<(u64, Geometry)> {
        let first = |r: &Record, name: &str| {
            r.names.iter().any(|n| n.name == name).then(|| {
                r.streams.iter().find_map(|s| match &s.data {
                    Data::Runs(d) if s.name.is_empty() => d.runs.first()?.lcn,
                    _ => None,
                })
            })?
        };
        let mut votes: HashMap<(u64, u64), u32> = HashMap::new();
        let zero: Vec<(u64, u64)> = self.found.iter().filter(|(_, r)| r.no == 0).filter_map(|(o, r)| Some((*o, first(r, "$MFT")?))).collect();
        let mirror: Vec<u64> = self.found.iter().filter(|(_, r)| r.no == 1).filter_map(|(_, r)| first(r, "$MFTMirr")).collect();
        for &(a, lcn) in &zero {
            for &(b, _) in &zero {
                for &m in &mirror {
                    let (Some(d), Some(l)) = (b.checked_sub(a), m.checked_sub(lcn)) else { continue };
                    if l == 0 || !d.is_multiple_of(l) {
                        continue;
                    }
                    let c = d / l;
                    if (512..=65536).contains(&c) && c.is_power_of_two() && lcn * c <= a {
                        *votes.entry((a - lcn * c, c)).or_default() += 1;
                    }
                }
            }
        }
        for &(a, lcn) in &zero {
            for c in (9..=21).map(|p| 1u64 << p) {
                if let Some(b) = lcn.checked_mul(c).and_then(|d| a.checked_sub(d)).filter(|b| lcn > 0 && bases.contains(b)) {
                    *votes.entry((b, c)).or_default() += 1;
                }
            }
        }
        let ((base, cluster), _) = votes.into_iter().max_by_key(|v| v.1)?;
        let (mft, mirror) = (zero.first()?.1, mirror.first().copied().unwrap_or(0));
        Some((base, Geometry { cluster, record: 1024, clusters: (media_len - base) / cluster, mft, mirror, serial: 0, sector: 512 }))
    }

    /// Rebuilds folders and files from the records.
    pub fn emit(self, ctx: &ScanCtx, geo: &Geometry, base: u64) {
        let mut t = Tables::default();
        let mut seen = std::collections::HashSet::new();
        for (_, mut r) in self.found {
            // The same record may survive in several places, such as a dump of memory.
            if !seen.insert((r.no, r.seq, r.base)) {
                continue;
            }
            for s in &mut r.streams {
                if let Data::Runs(d) = &mut s.data {
                    let fits = |x: &record::Run| x.lcn.is_none_or(|l| l.saturating_add(x.len) <= geo.clusters);
                    if let Some(i) = d.runs.iter().position(|x| !fits(x)) {
                        d.runs.truncate(i);
                        d.broken = true;
                    }
                }
            }
            // System files of the old volume are of no use to anyone.
            if r.base.is_none() && r.no < 24 && r.no != 5 {
                continue;
            }
            t.add(r, true);
        }
        emit(ctx, geo, base, t, &Journal::default(), None);
    }
}
