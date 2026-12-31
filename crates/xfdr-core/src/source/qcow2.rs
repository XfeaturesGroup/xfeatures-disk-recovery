//! QCOW2 (QEMU, KVM, Proxmox), versions 2 and 3.

use std::io::{self, Read};
use std::sync::Mutex;

use super::{BlockSource, FileSource};
use crate::bytes::{be32, be64};
use crate::error::{Error, Result};
use crate::text;

const OFFSET_MASK: u64 = 0x00ff_ffff_ffff_fe00;
const COMPRESSED: u64 = 1 << 62;

pub struct Qcow2Source {
    file: FileSource,
    len: u64,
    bits: u32,
    zstd: bool,
    l1: Vec<u64>,
    /// The last L2 table and the last unpacked cluster: reads are mostly sequential.
    l2: Mutex<Option<(u64, Vec<u8>)>>,
    unpacked: Mutex<Option<(u64, Vec<u8>)>>,
}

impl Qcow2Source {
    pub fn open(file: FileSource) -> Result<Self> {
        let bad = || Error::corrupt("QCOW2 header");
        let mut h = [0u8; 512];
        file.read_at(0, &mut h)?;
        let version = be32(&h, 4).ok_or_else(bad)?;
        let bits = be32(&h, 20).ok_or_else(bad)?;
        let len = be64(&h, 24).ok_or_else(bad)?;
        if !(2..=3).contains(&version) || !(9..=21).contains(&bits) {
            return Err(bad());
        }
        if be64(&h, 8) != Some(0) {
            return Err(Error::Unsupported(text!(
                "This QCOW2 image leans on another file. Merge them first: qemu-img convert.",
                "Этот образ QCOW2 опирается на другой файл. Сначала объедините их: qemu-img convert."
            )));
        }
        if be32(&h, 32) != Some(0) {
            return Err(Error::Unsupported(text!("This QCOW2 image is encrypted.", "Этот образ QCOW2 зашифрован.")));
        }
        let incompatible = if version == 3 { be64(&h, 72).ok_or_else(bad)? } else { 0 };
        if incompatible & !0b1011 != 0 {
            return Err(Error::Unsupported(text!(
                "QCOW2 images with a separate data file or extended L2 entries are not supported.",
                "Образы QCOW2 с отдельным файлом данных или расширенными записями L2 не поддерживаются."
            )));
        }
        let zstd = incompatible & 8 != 0 && h[104] == 1;
        let l1_size = be32(&h, 36).ok_or_else(bad)? as u64;
        let l1_off = be64(&h, 40).ok_or_else(bad)?;
        if l1_size * 8 > file.len() {
            return Err(bad());
        }
        let mut raw = vec![0u8; l1_size as usize * 8];
        file.read_at(l1_off, &mut raw)?;
        let l1 = raw.as_chunks::<8>().0.iter().map(|c| u64::from_be_bytes(*c)).collect();
        Ok(Self { file, len, bits, zstd, l1, l2: Mutex::new(None), unpacked: Mutex::new(None) })
    }

    fn l2_entry(&self, cluster: u64) -> io::Result<u64> {
        let per = 1u64 << (self.bits - 3);
        let table = self.l1.get((cluster / per) as usize).copied().unwrap_or(0) & OFFSET_MASK;
        if table == 0 {
            return Ok(0);
        }
        let mut l2 = self.l2.lock().map_err(|_| io::Error::other("lock"))?;
        if l2.as_ref().is_none_or(|(t, _)| *t != table) {
            let mut b = vec![0u8; 1 << self.bits];
            self.file.read_at(table, &mut b)?;
            *l2 = Some((table, b));
        }
        Ok(l2.as_ref().and_then(|(_, b)| be64(b, (cluster % per) as usize * 8)).unwrap_or(0))
    }

    fn unpack(&self, entry: u64, within: usize, out: &mut [u8]) -> io::Result<()> {
        let mut cache = self.unpacked.lock().map_err(|_| io::Error::other("lock"))?;
        if cache.as_ref().is_none_or(|(e, _)| *e != entry) {
            let split = 62 - (self.bits - 8);
            let off = entry & ((1 << split) - 1);
            let sectors = ((entry & (COMPRESSED - 1)) >> split) + 1;
            let n = (sectors * 512 - off % 512).min(self.file.len().saturating_sub(off));
            let mut packed = vec![0u8; n as usize];
            self.file.read_at(off, &mut packed)?;
            let size = 1usize << self.bits;
            let mut plain = Vec::with_capacity(size);
            if self.zstd {
                let mut d = ruzstd::decoding::StreamingDecoder::new(&packed[..]).map_err(io::Error::other)?;
                d.by_ref().take(size as u64).read_to_end(&mut plain)?;
            } else {
                flate2::read::DeflateDecoder::new(&packed[..]).take(size as u64).read_to_end(&mut plain)?;
            }
            plain.resize(size, 0);
            *cache = Some((entry, plain));
        }
        match cache.as_ref().and_then(|(_, p)| p.get(within..within + out.len())) {
            Some(s) => out.copy_from_slice(s),
            None => return Err(io::ErrorKind::InvalidData.into()),
        }
        Ok(())
    }
}

impl BlockSource for Qcow2Source {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        super::read_mapped(offset, buf, 1 << self.bits, |cluster, within, out| {
            let e = self.l2_entry(cluster)?;
            if e & COMPRESSED != 0 {
                return self.unpack(e, within as usize, out);
            }
            let host = e & OFFSET_MASK;
            if host == 0 || e & 1 != 0 {
                out.fill(0)
            } else {
                self.file.read_at(host + within, out)?
            }
            Ok(())
        })
    }
    fn format(&self) -> &'static str {
        "qcow2"
    }
}
