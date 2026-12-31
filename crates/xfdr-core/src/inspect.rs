//! What is on a disk at first sight: the partition table and file systems.

use serde::Serialize;

use crate::error::{Error, Result};
use crate::fs::{self, FsInfo};
use crate::partition::{self, Partition, Table, TableKind};
use crate::source::{Media, Volume};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    /// Absent for a disk formatted without a table.
    pub partition: Option<Partition>,
    pub start: u64,
    pub len: u64,
    pub fs: Option<FsInfo>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    pub source: String,
    pub size: u64,
    pub sector: u32,
    /// "raw", "vhdx"… for image files.
    pub format: &'static str,
    pub table: Table,
    pub parts: Vec<Part>,
    /// Space outside partitions: `(start, length)`.
    pub gaps: Vec<(u64, u64)>,
}

/// Reads a few hundred kilobytes and nothing more.
pub fn inspect(media: &Media) -> Result<Inspection> {
    let mut b = vec![0u8; media.len().min(4096) as usize];
    if let Err(e) = media.read_at(0, &mut b) {
        if media.is_lost() {
            return Err(Error::DeviceLost);
        }
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(Error::AccessDenied(media.label().into()));
        }
    }
    let table = partition::read(media);
    let whole = Volume::whole(media);
    let one = if table.kind == TableKind::Gpt { None } else { fs::detect(&whole) };
    let parts = if one.is_some() || table.partitions.is_empty() {
        vec![Part { partition: None, start: 0, len: media.len(), fs: one }]
    } else {
        let part = |p: &Partition| Part { partition: Some(p.clone()), start: p.start, len: p.len, fs: fs::detect(&Volume::new(media, p.start, p.len)) };
        table.partitions.iter().map(part).collect()
    };
    let gaps = if parts[0].partition.is_some() { table.gaps(media.len()).into_iter().map(|r| (r.start, r.end - r.start)).collect() } else { Vec::new() };
    Ok(Inspection { source: media.label().into(), size: media.len(), sector: media.sector_size(), format: media.format(), table, parts, gaps })
}
