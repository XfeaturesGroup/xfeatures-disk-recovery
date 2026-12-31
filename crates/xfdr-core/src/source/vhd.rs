//! VHD (Virtual PC, Hyper-V generation 1, Azure): fixed and dynamic.

use std::io;

use super::{BlockSource, FileSource};
use crate::bytes::{be32, be64, has};
use crate::error::{Error, Result};
use crate::text;

/// A fixed VHD is the raw disk followed by one footer sector.
struct FixedVhd {
    file: FileSource,
    len: u64,
}

impl BlockSource for FixedVhd {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.file.read_at(offset, buf)
    }
    fn format(&self) -> &'static str {
        "vhd"
    }
}

struct DynamicVhd {
    file: FileSource,
    len: u64,
    block: u64,
    bitmap: u64,
    bat: Vec<u32>,
}

impl BlockSource for DynamicVhd {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        super::read_mapped(offset, buf, self.block, |index, within, out| {
            match self.bat.get(index as usize) {
                None | Some(&u32::MAX) => out.fill(0),
                Some(&sector) => self.file.read_at(sector as u64 * 512 + self.bitmap + within, out)?,
            }
            Ok(())
        })
    }
    fn format(&self) -> &'static str {
        "vhd"
    }
}

pub fn open(file: FileSource, footer: &[u8; 512]) -> Result<Box<dyn BlockSource>> {
    let bad = || Error::corrupt("VHD header");
    let data_off = be64(footer, 16).ok_or_else(bad)?;
    let size = be64(footer, 48).ok_or_else(bad)?;
    match be32(footer, 60).ok_or_else(bad)? {
        2 => {
            let len = size.min(file.len() - 512);
            Ok(Box::new(FixedVhd { file, len }))
        }
        3 => {
            let mut h = [0u8; 1024];
            file.read_at(data_off, &mut h)?;
            if !has(&h, 0, b"cxsparse") {
                return Err(bad());
            }
            let table = be64(&h, 16).ok_or_else(bad)?;
            let entries = be32(&h, 28).ok_or_else(bad)? as u64;
            let block = be32(&h, 32).ok_or_else(bad)? as u64;
            if !block.is_power_of_two() || block < 4096 || entries * 4 > file.len() {
                return Err(bad());
            }
            let mut raw = vec![0u8; entries as usize * 4];
            file.read_at(table, &mut raw)?;
            let bat = raw.as_chunks().0.iter().map(|c| u32::from_be_bytes(*c)).collect();
            let bitmap = (block / 512).div_ceil(8).next_multiple_of(512);
            Ok(Box::new(DynamicVhd { file, len: size, block, bitmap, bat }))
        }
        4 => Err(Error::Unsupported(text!(
            "This VHD holds only changes to another disk. Merge it with that disk first.",
            "В этом VHD только изменения другого диска. Сначала объедините его с тем диском."
        ))),
        t => Err(Error::Unsupported(text!("A VHD of type {} is not supported.", "VHD типа {} не поддерживается.", t))),
    }
}
