//! A file or a raw device, opened for reading only.

use std::fs::{File, OpenOptions};
use std::io;

use super::BlockSource;
use crate::error::{Error, Result};
use crate::text;

/// The largest single request sent to a device. Bigger ones are split: some
/// USB bridges fail or reset on multi-megabyte transfers.
const MAX_IO: usize = 1 << 20;
/// Memory alignment that satisfies any storage driver.
const MEM_ALIGN: usize = 4096;

#[derive(Debug)]
pub struct FileSource {
    file: File,
    len: u64,
    sector: u32,
    device: bool,
}

impl FileSource {
    pub fn open(path: &str) -> Result<Self> {
        let device = crate::device::is_device_path(path);
        let mut opts = OpenOptions::new();
        // The only access right ever requested. Nothing in this program asks
        // for write access to a source.
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Sharing everything lets the system keep using a mounted volume.
            opts.share_mode(0x1 | 0x2 | 0x4);
            if device {
                const FILE_FLAG_RANDOM_ACCESS: u32 = 0x1000_0000;
                opts.custom_flags(FILE_FLAG_RANDOM_ACCESS);
            }
        }
        let folder = || Error::Unsupported(text!("{} is a folder. A disk, a partition or a disk image is needed.", "{}: это папка, а нужен диск, раздел или образ диска.", path));
        let file = opts.open(path).map_err(|e| match e.kind() {
            // Windows does not open folders at all.
            io::ErrorKind::PermissionDenied if !device && std::path::Path::new(path).is_dir() => folder(),
            io::ErrorKind::PermissionDenied => Error::AccessDenied(path.to_string()),
            io::ErrorKind::NotFound => Error::NotFound(path.to_string()),
            _ => Error::Io(e),
        })?;
        if file.metadata().is_ok_and(|m| m.is_dir()) {
            return Err(folder());
        }
        let (len, sector) = if device { crate::device::geometry(&file, path)? } else { (file.metadata()?.len(), 512) };
        let sector = if sector.is_power_of_two() && (512..=65536).contains(&sector) { sector } else { 512 };
        Ok(Self { file, len, sector, device })
    }

    pub fn is_device(&self) -> bool {
        self.device
    }

    #[cfg(windows)]
    fn pread(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        std::os::windows::fs::FileExt::seek_read(&self.file, buf, offset)
    }

    #[cfg(unix)]
    fn pread(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        std::os::unix::fs::FileExt::read_at(&self.file, buf, offset)
    }

    fn read_full(&self, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let want = buf.len().min(MAX_IO);
            match self.pread(offset, &mut buf[..want]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    offset += n as u64;
                    buf = &mut buf[n..];
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

impl BlockSource for FileSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn sector_size(&self) -> u32 {
        self.sector
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if !self.device {
            return self.read_full(offset, buf);
        }
        // Raw devices take whole sectors into aligned memory only.
        let ss = self.sector as u64;
        let aligned = offset.is_multiple_of(ss) && (buf.len() as u64).is_multiple_of(ss) && (buf.as_ptr() as usize).is_multiple_of(MEM_ALIGN);
        if aligned {
            return self.read_full(offset, buf);
        }
        let start = offset / ss * ss;
        let end = (offset + buf.len() as u64).next_multiple_of(ss).min(self.len.next_multiple_of(ss));
        let mut tmp = AlignedBuf::new(((end - start) as usize).min(MAX_IO));
        let mut pos = start;
        let mut done = 0usize;
        while done < buf.len() {
            let n = ((end - pos) as usize).min(MAX_IO);
            let t = &mut tmp.as_mut()[..n];
            self.read_full(pos, t)?;
            let skip = (offset + done as u64 - pos) as usize;
            let take = (n - skip).min(buf.len() - done);
            buf[done..done + take].copy_from_slice(&t[skip..skip + take]);
            done += take;
            pos += n as u64;
        }
        Ok(())
    }
}

/// A heap buffer whose usable part starts on a page boundary.
pub struct AlignedBuf {
    raw: Vec<u8>,
    start: usize,
    len: usize,
}

impl AlignedBuf {
    pub fn new(len: usize) -> Self {
        let raw = vec![0u8; len + MEM_ALIGN];
        let start = (raw.as_ptr() as usize).next_multiple_of(MEM_ALIGN) - raw.as_ptr() as usize;
        Self { raw, start, len }
    }
}

impl AsMut<[u8]> for AlignedBuf {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.raw[self.start..self.start + self.len]
    }
}

impl std::ops::Deref for AlignedBuf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.raw[self.start..self.start + self.len]
    }
}

/// Errors that mean "there is no device any more", not "this sector is bad".
pub fn is_device_gone(e: &io::Error) -> bool {
    #[cfg(windows)]
    const GONE: &[i32] = &[
        21,   // ERROR_NOT_READY
        55,   // ERROR_DEV_NOT_EXIST
        433,  // ERROR_NO_SUCH_DEVICE
        1006, // ERROR_FILE_INVALID: the volume was dismounted
        1110, // ERROR_MEDIA_CHANGED
        1112, // ERROR_NO_MEDIA_IN_DRIVE
        1167, // ERROR_DEVICE_NOT_CONNECTED
        1617, // ERROR_DEVICE_REMOVED
    ];
    #[cfg(not(windows))]
    const GONE: &[i32] = &[
        6,   // ENXIO
        19,  // ENODEV
        108, // ESHUTDOWN
        123, // ENOMEDIUM
    ];
    e.raw_os_error().is_some_and(|c| GONE.contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_buffer_is_aligned() {
        for n in [1, 512, 4096, 100_000] {
            let mut b = AlignedBuf::new(n);
            assert_eq!(b.as_mut().len(), n);
            assert_eq!(b.as_ptr() as usize % MEM_ALIGN, 0);
        }
    }

    #[test]
    fn unaligned_device_reads_go_through_whole_sectors() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.img");
        let data: Vec<u8> = (0..3_000_320u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        let mut s = FileSource::open(p.to_str().unwrap()).unwrap();
        s.device = true;
        s.sector = 4096;
        for (off, len) in [(0, 10), (4095, 2), (1, 2_500_000), (2_999_000, 1000), (4096, 4096)] {
            let mut buf = vec![0u8; len];
            // The last partial sector exists only in this fake device.
            if off as usize + len <= 2_998_272 {
                s.read_at(off, &mut buf).unwrap();
                assert_eq!(buf, &data[off as usize..off as usize + len], "{off}+{len}");
            }
        }
    }
}
