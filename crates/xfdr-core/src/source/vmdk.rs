//! VMDK sparse extents (VMware, VirtualBox): monolithicSparse and streamOptimized.

use std::io::{self, Read};
use std::sync::Mutex;

use super::{BlockSource, FileSource};
use crate::bytes::{has, le16, le32, le64};
use crate::error::{Error, Result};

pub struct VmdkSource {
    file: FileSource,
    len: u64,
    grain: u64,
    compressed: bool,
    /// Sector of every grain in the file; 0 and 1 mean "zeros".
    table: Vec<u32>,
    unpacked: Mutex<Option<(u32, Vec<u8>)>>,
}

impl VmdkSource {
    pub fn open(file: FileSource) -> Result<Self> {
        let bad = || Error::corrupt("VMDK header");
        let mut h = [0u8; 512];
        file.read_at(0, &mut h)?;
        if le64(&h, 56) == Some(u64::MAX) {
            // Stream-optimized: the real header is the footer near the end.
            file.read_at(file.len().checked_sub(1024).ok_or_else(bad)?, &mut h)?;
            if !has(&h, 0, b"KDMV") {
                return Err(bad());
            }
        }
        let capacity = le64(&h, 12).ok_or_else(bad)?;
        let grain = le64(&h, 20).ok_or_else(bad)?;
        let per_gt = le32(&h, 44).ok_or_else(bad)? as u64;
        let gd_off = le64(&h, 56).ok_or_else(bad)?;
        let compressed = le16(&h, 77) == Some(1);
        if !grain.is_power_of_two() || !(8..=1 << 16).contains(&grain) || per_gt == 0 || per_gt > 1 << 16 {
            return Err(bad());
        }
        let grains = capacity.div_ceil(grain);
        let tables = grains.div_ceil(per_gt);
        if tables * 4 > file.len() || capacity > u64::MAX / 512 {
            return Err(bad());
        }
        let mut gd = vec![0u8; tables as usize * 4];
        file.read_at(gd_off.checked_mul(512).ok_or_else(bad)?, &mut gd)?;
        let mut table = Vec::new();
        let mut gt = vec![0u8; per_gt as usize * 4];
        for i in 0..tables as usize {
            match le32(&gd, i * 4).unwrap_or(0) {
                0 | 1 => gt.fill(0),
                s => file.read_at(s as u64 * 512, &mut gt)?,
            }
            table.extend(gt.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)));
        }
        Ok(Self { file, len: capacity * 512, grain: grain * 512, compressed, table, unpacked: Mutex::new(None) })
    }

    fn unpack(&self, sector: u32, within: usize, out: &mut [u8]) -> io::Result<()> {
        let mut cache = self.unpacked.lock().map_err(|_| io::Error::other("lock"))?;
        if cache.as_ref().is_none_or(|(s, _)| *s != sector) {
            let off = sector as u64 * 512;
            let mut marker = [0u8; 12];
            self.file.read_at(off, &mut marker)?;
            let n = le32(&marker, 8).unwrap_or(0) as u64;
            if n > self.grain * 2 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut packed = vec![0u8; n as usize];
            self.file.read_at(off + 12, &mut packed)?;
            let mut plain = Vec::with_capacity(self.grain as usize);
            flate2::read::ZlibDecoder::new(&packed[..]).take(self.grain).read_to_end(&mut plain)?;
            plain.resize(self.grain as usize, 0);
            *cache = Some((sector, plain));
        }
        match cache.as_ref().and_then(|(_, p)| p.get(within..within + out.len())) {
            Some(s) => out.copy_from_slice(s),
            None => return Err(io::ErrorKind::InvalidData.into()),
        }
        Ok(())
    }
}

impl BlockSource for VmdkSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        super::read_mapped(offset, buf, self.grain, |index, within, out| {
            match self.table.get(index as usize).copied().unwrap_or(0) {
                0 | 1 => out.fill(0),
                s if self.compressed => self.unpack(s, within as usize, out)?,
                s => self.file.read_at(s as u64 * 512 + within, out)?,
            }
            Ok(())
        })
    }
    fn format(&self) -> &'static str {
        "vmdk"
    }
}
