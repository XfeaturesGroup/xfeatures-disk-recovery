//! VHDX (Hyper-V, WSL 2 distributions).

use std::io;

use super::{BlockSource, FileSource};
use crate::bytes::{guid_le, has, le16, le32, le64, slice};
use crate::error::{Error, Result};
use crate::text;

const REGION_BAT: &str = "2dc27766-f623-4200-9d64-115e9bfd4a08";
const REGION_META: &str = "8b7ca206-4790-4b9a-b8fe-575f050f886e";
const META_PARAMS: &str = "caa16737-fa36-4d43-b3b6-33f0aa44e76b";
const META_SIZE: &str = "2fa54224-cd1b-4876-b211-5dbed83bf4b8";
const META_SECTOR: &str = "8141bf1d-a96f-4709-ba47-f233a8faab5f";

pub struct VhdxSource {
    file: FileSource,
    len: u64,
    sector: u32,
    block: u64,
    /// One entry per payload block, sector-bitmap entries already dropped.
    bat: Vec<u64>,
}

impl VhdxSource {
    pub fn open(file: FileSource) -> Result<Self> {
        let bad = |what: &str| Error::corrupt(format!("VHDX {what}"));
        let mut regions = None;
        for off in [192 * 1024, 256 * 1024] {
            let mut t = vec![0u8; 64 * 1024];
            if file.read_at(off, &mut t).is_ok() && has(&t, 0, b"regi") {
                regions = Some(t);
                break;
            }
        }
        let t = regions.ok_or_else(|| bad("region table"))?;
        let find = |id: &str| -> Option<(u64, u64)> {
            (0..le32(&t, 8)?.min(2047) as usize).find_map(|i| {
                let e = slice(&t, 16 + i * 32, 32)?;
                (guid_le(e)? == id).then_some((le64(e, 16)?, le32(e, 24)? as u64))
            })
        };
        let (bat_off, bat_len) = find(REGION_BAT).ok_or_else(|| bad("block table"))?;
        let (meta_off, _) = find(REGION_META).ok_or_else(|| bad("metadata"))?;

        let mut m = vec![0u8; 64 * 1024];
        file.read_at(meta_off, &mut m)?;
        if !has(&m, 0, b"metadata") {
            return Err(bad("metadata"));
        }
        let item = |id: &str, len: usize| -> Option<Vec<u8>> {
            (0..le16(&m, 10)?.min(2047) as usize).find_map(|i| {
                let e = slice(&m, 32 + i * 32, 32)?;
                if guid_le(e)? != id {
                    return None;
                }
                let mut v = vec![0u8; len];
                file.read_at(meta_off + le32(e, 16)? as u64, &mut v).ok()?;
                Some(v)
            })
        };
        let params = item(META_PARAMS, 8).ok_or_else(|| bad("parameters"))?;
        let block = le32(&params, 0).unwrap_or(0) as u64;
        if le32(&params, 4).unwrap_or(0) & 2 != 0 {
            return Err(Error::Unsupported(text!(
                "This VHDX holds only changes to another disk. Merge it with that disk first.",
                "В этом VHDX только изменения другого диска. Сначала объедините его с тем диском."
            )));
        }
        let len = item(META_SIZE, 8).and_then(|v| le64(&v, 0)).ok_or_else(|| bad("size"))?;
        let sector = item(META_SECTOR, 4).and_then(|v| le32(&v, 0)).unwrap_or(512);
        if !block.is_power_of_two() || block < 1 << 20 || !matches!(sector, 512 | 4096) || len == 0 {
            return Err(bad("parameters"));
        }
        let ratio = ((1u64 << 23) * sector as u64 / block).max(1);
        let blocks = len.div_ceil(block);
        let entries = blocks + (blocks - 1) / ratio;
        if entries * 8 > bat_len || bat_len > file.len() {
            return Err(bad("block table"));
        }
        let mut raw = vec![0u8; entries as usize * 8];
        file.read_at(bat_off, &mut raw)?;
        let bat = (0..blocks).filter_map(|b| le64(&raw, (b + b / ratio) as usize * 8)).collect();
        Ok(Self { file, len, sector, block, bat })
    }
}

impl BlockSource for VhdxSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn sector_size(&self) -> u32 {
        self.sector
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        super::read_mapped(offset, buf, self.block, |index, within, out| {
            let e = self.bat.get(index as usize).copied().unwrap_or(0);
            // States 6 and 7: the block has data in the file.
            if matches!(e & 7, 6 | 7) {
                self.file.read_at((e >> 20 << 20) + within, out)?
            } else {
                out.fill(0)
            }
            Ok(())
        })
    }
    fn format(&self) -> &'static str {
        "vhdx"
    }
}
