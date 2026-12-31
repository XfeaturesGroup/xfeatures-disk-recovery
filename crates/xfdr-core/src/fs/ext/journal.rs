//! The ext3/ext4 journal as a source of older versions of metadata blocks.
//!
//! Deleting a file on ext4 wipes the block list in its inode. The journal is a
//! ring of recently written metadata blocks and is not cleaned, so a copy of
//! the inode from before the deletion is often still in it.

use std::collections::HashMap;

use super::Ext;
use crate::bytes::{be16, be32};
use crate::entry::{Layout, Segment};

const MAGIC: u32 = 0xC03B_3998;
const DESCRIPTOR: u32 = 1;
const TAG_ESCAPE: u32 = 1;
const TAG_SAME_UUID: u32 = 2;
const TAG_LAST: u32 = 8;

#[derive(Clone, Copy, Debug)]
pub struct Version {
    pub seq: u32,
    /// Block of the volume that holds the copy.
    at: u64,
    escaped: bool,
}

#[derive(Default)]
pub struct Journal {
    /// Older copies of each block, newest first.
    pub versions: HashMap<u64, Vec<Version>>,
    pub transactions: u32,
    pub blocks: u64,
}

impl Journal {
    pub fn read(fs: &Ext, layout: &Layout) -> Option<Self> {
        let bs = fs.block;
        // Logical journal block → volume block.
        let mut map = Vec::new();
        for s in &layout.0 {
            if let Segment::Raw { off, len } = s {
                map.extend((0..len / bs).map(|i| (off - fs.vol.base) / bs + i));
            }
        }
        let sb = fs.block_at(*map.first()?)?;
        if be32(&sb, 0)? != MAGIC || !matches!(be32(&sb, 4)?, 3 | 4) || be32(&sb, 12)? as u64 != bs {
            return None;
        }
        let len = (be32(&sb, 16)? as usize).min(map.len());
        let first = be32(&sb, 20)?.max(1) as usize;
        let incompat = if be32(&sb, 4)? == 4 { be32(&sb, 40)? } else { 0 };
        let (wide, v2, v3) = (incompat & 2 != 0, incompat & 8 != 0, incompat & 16 != 0);
        let tag_len = if v3 { 16 } else { 8 + if wide { 4 } else { 0 } + if v2 { 2 } else { 0 } };

        let mut j = Journal { blocks: len as u64, ..Default::default() };
        let mut seqs = std::collections::HashSet::new();
        // The whole ring is read, not only its live part: finished
        // transactions are exactly the interesting ones.
        for pos in 1..len {
            let Some(b) = fs.block_at(map[pos]) else { continue };
            if be32(&b, 0) != Some(MAGIC) || be32(&b, 4) != Some(DESCRIPTOR) {
                continue;
            }
            let seq = be32(&b, 8)?;
            seqs.insert(seq);
            let mut at = 12;
            let mut data = pos;
            while at + tag_len <= b.len() {
                let lo = be32(&b, at)? as u64;
                let (flags, hi) = if v3 {
                    (be32(&b, at + 4)?, if wide { be32(&b, at + 8)? as u64 } else { 0 })
                } else {
                    (be16(&b, at + 6)? as u32, if wide { be32(&b, at + 8)? as u64 } else { 0 })
                };
                at += tag_len + if flags & TAG_SAME_UUID == 0 { 16 } else { 0 };
                data = if data + 1 >= len { first } else { data + 1 };
                let block = hi << 32 | lo;
                if block >= fs.blocks || block == 0 && lo == 0 && flags == 0 {
                    break;
                }
                j.versions.entry(block).or_default().push(Version { seq, at: map[data], escaped: flags & TAG_ESCAPE != 0 });
                if flags & TAG_LAST != 0 {
                    break;
                }
            }
        }
        for v in j.versions.values_mut() {
            v.sort_by_key(|v| std::cmp::Reverse(v.seq));
        }
        j.transactions = seqs.len() as u32;
        Some(j)
    }

    pub fn load(&self, fs: &Ext, v: Version) -> Option<Vec<u8>> {
        let mut b = fs.block_at(v.at)?;
        if v.escaped {
            b[..4].copy_from_slice(&MAGIC.to_be_bytes());
        } else if be32(&b, 0) == Some(MAGIC) && matches!(be32(&b, 4), Some(1..=5)) {
            // The place was reused by the journal's own records.
            return None;
        }
        Some(b)
    }
}
