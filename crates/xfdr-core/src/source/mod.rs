//! Where bytes come from: disks, volumes and disk images.
//!
//! **There is no way to write through this module.** [`BlockSource`] has no
//! write method, devices are opened with read access only, and nothing else in
//! the crate opens the scanned device. That is the safety property the whole
//! program rests on, so it is enforced by the shape of the API rather than by
//! care at each call site.

mod cache;
mod file;
mod qcow2;
mod vhd;
mod vhdx;
mod vmdk;

use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::error::{Error, Result};
use crate::text;
use cache::BlockCache;
pub use file::FileSource;

/// Random access to a run of bytes, for reading only.
pub trait BlockSource: Send + Sync {
    /// Size in bytes.
    fn len(&self) -> u64;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Logical sector size: the smallest unit the device can read.
    fn sector_size(&self) -> u32 {
        512
    }

    /// Fills `buf` from `offset`, or fails. The range is inside `len()`.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;

    /// "raw", "vhdx", … — shown to the user.
    fn format(&self) -> &'static str {
        "raw"
    }
}

/// Bad areas are recorded and skipped at this granularity.
const BAD_GRANULE: usize = 4096;
/// After this many unreadable granules in one request the rest of it is given
/// up. A dying disk may spend seconds on each bad sector, and hammering it is
/// how a recoverable disk becomes an unrecoverable one.
const BAD_BUDGET: u32 = 8;
const META_CACHE_BLOCK: usize = 64 * 1024;
const META_CACHE_BLOCKS: usize = 512;

#[derive(Default)]
pub struct IoStats {
    pub bytes: AtomicU64,
    pub reads: AtomicU64,
    pub errors: AtomicU64,
}

struct Inner {
    src: Box<dyn BlockSource>,
    label: String,
    is_device: bool,
    cache: BlockCache,
    stats: IoStats,
    bad: Mutex<Vec<Range<u64>>>,
    lost: AtomicBool,
}

/// A source plus everything reading it robustly needs: a cache for metadata,
/// a list of bad areas, counters. Cheap to clone.
#[derive(Clone)]
pub struct Media {
    inner: Arc<Inner>,
}

impl Media {
    /// Opens a device (`\\.\PhysicalDrive0`, `C:`, `/dev/sda1`) or a disk image.
    pub fn open(path: &str) -> Result<Self> {
        let normalized = crate::device::normalize_path(path);
        let file = FileSource::open(&normalized)?;
        let is_device = file.is_device();
        let src: Box<dyn BlockSource> = if is_device { Box::new(file) } else { open_image(file, Path::new(&normalized))? };
        Ok(Self::build(src, normalized, is_device))
    }

    pub fn from_source(src: impl BlockSource + 'static, label: impl Into<String>) -> Self {
        Self::build(Box::new(src), label.into(), false)
    }

    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self::from_source(MemSource(data), "memory")
    }

    fn build(src: Box<dyn BlockSource>, label: String, is_device: bool) -> Self {
        Self {
            inner: Arc::new(Inner {
                src,
                label,
                is_device,
                cache: BlockCache::new(META_CACHE_BLOCK, META_CACHE_BLOCKS),
                stats: IoStats::default(),
                bad: Mutex::new(Vec::new()),
                lost: AtomicBool::new(false),
            }),
        }
    }

    pub fn len(&self) -> u64 {
        self.inner.src.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn sector_size(&self) -> u32 {
        self.inner.src.sector_size()
    }

    /// The path it was opened by.
    pub fn label(&self) -> &str {
        &self.inner.label
    }

    pub fn is_device(&self) -> bool {
        self.inner.is_device
    }

    pub fn format(&self) -> &'static str {
        self.inner.src.format()
    }

    pub fn stats(&self) -> &IoStats {
        &self.inner.stats
    }

    /// The device disappeared: every further read would fail.
    pub fn is_lost(&self) -> bool {
        self.inner.lost.load(Ordering::Relaxed)
    }

    /// Drops the cached metadata: a disk in use may have changed since.
    pub fn forget(&self) {
        self.inner.cache.clear();
    }

    /// Unreadable areas met so far, sorted and merged.
    pub fn bad_ranges(&self) -> Vec<Range<u64>> {
        self.inner.bad.lock().map(|b| b.clone()).unwrap_or_default()
    }

    /// Reads exactly `buf.len()` bytes or fails. Not cached.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let end = offset.checked_add(buf.len() as u64).ok_or(io::ErrorKind::UnexpectedEof)?;
        if end > self.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if self.is_lost() {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "device lost"));
        }
        let s = &self.inner.stats;
        s.reads.fetch_add(1, Ordering::Relaxed);
        match self.inner.src.read_at(offset, buf) {
            Ok(()) => {
                s.bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
                Ok(())
            }
            Err(e) => {
                s.errors.fetch_add(1, Ordering::Relaxed);
                if file::is_device_gone(&e) {
                    self.inner.lost.store(true, Ordering::Relaxed);
                }
                Err(e)
            }
        }
    }

    /// Fills `buf` whatever happens: unreadable parts and everything past the
    /// end become zeros. Returns how many bytes could not be read.
    pub fn read_lossy(&self, offset: u64, buf: &mut [u8]) -> u64 {
        let avail = self.len().saturating_sub(offset).min(buf.len() as u64) as usize;
        let (inside, outside) = buf.split_at_mut(avail);
        outside.fill(0);
        let mut missing = outside.len() as u64;
        if !inside.is_empty() && self.read_at(offset, inside).is_err() {
            let mut budget = BAD_BUDGET;
            missing += self.salvage(offset, inside, &mut budget);
        }
        missing
    }

    /// Halves a failed request until the bad granules are isolated.
    fn salvage(&self, offset: u64, buf: &mut [u8], budget: &mut u32) -> u64 {
        if *budget == 0 || self.is_lost() || buf.len() <= BAD_GRANULE {
            *budget = budget.saturating_sub(1);
            buf.fill(0);
            self.mark_bad(offset..offset + buf.len() as u64);
            return buf.len() as u64;
        }
        // Split on a granule boundary so both halves stay sector-aligned.
        let mid = (buf.len() / 2).next_multiple_of(BAD_GRANULE).min(buf.len() - 1) / BAD_GRANULE * BAD_GRANULE;
        let mid = if mid == 0 { BAD_GRANULE.min(buf.len()) } else { mid };
        let (a, b) = buf.split_at_mut(mid);
        let mut bad = 0;
        if self.read_at(offset, a).is_err() {
            bad += self.salvage(offset, a, budget);
        }
        let off_b = offset + mid as u64;
        if !b.is_empty() && (*budget == 0 || self.read_at(off_b, b).is_err()) {
            bad += self.salvage(off_b, b, budget);
        }
        bad
    }

    pub fn mark_bad(&self, r: Range<u64>) {
        let Ok(mut bad) = self.inner.bad.lock() else { return };
        let i = bad.partition_point(|x| x.end < r.start);
        let mut merged = r;
        let mut j = i;
        while j < bad.len() && bad[j].start <= merged.end {
            merged.start = merged.start.min(bad[j].start);
            merged.end = merged.end.max(bad[j].end);
            j += 1;
        }
        bad.splice(i..j, [merged]);
    }

    /// Small metadata read through the cache. `None` if any part is unreadable.
    pub fn cached(&self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let mut out = vec![0u8; len];
        self.cached_into(offset, &mut out).then_some(out)
    }

    pub fn cached_into(&self, offset: u64, out: &mut [u8]) -> bool {
        let Some(end) = offset.checked_add(out.len() as u64) else { return false };
        if end > self.len() {
            return false;
        }
        let bs = META_CACHE_BLOCK as u64;
        let mut done = 0usize;
        while done < out.len() {
            let pos = offset + done as u64;
            let block = pos / bs;
            let within = (pos % bs) as usize;
            let Some(data) = self.block(block) else {
                // One bad sector must not hide its 64 KiB neighbourhood.
                return self.read_direct(pos, &mut out[done..]);
            };
            let n = (data.len() - within).min(out.len() - done);
            out[done..done + n].copy_from_slice(&data[within..within + n]);
            done += n;
        }
        true
    }

    /// An uncached read of an arbitrary range, widened to whole sectors.
    fn read_direct(&self, offset: u64, out: &mut [u8]) -> bool {
        self.read_at(offset, out).is_ok()
    }

    fn block(&self, index: u64) -> Option<Arc<[u8]>> {
        if let Some(b) = self.inner.cache.get(index) {
            return Some(b);
        }
        let off = index * META_CACHE_BLOCK as u64;
        let n = (self.len() - off).min(META_CACHE_BLOCK as u64) as usize;
        let mut buf = vec![0u8; n];
        self.read_at(off, &mut buf).ok()?;
        let b: Arc<[u8]> = buf.into();
        self.inner.cache.put(index, b.clone());
        Some(b)
    }
}

impl std::fmt::Debug for Media {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Media({}, {} bytes)", self.inner.label, self.len())
    }
}

/// A part of a [`Media`] with its own zero: a partition or the whole disk.
#[derive(Clone, Debug)]
pub struct Volume {
    pub media: Media,
    pub base: u64,
    pub len: u64,
}

impl Volume {
    pub fn whole(media: &Media) -> Self {
        Self { media: media.clone(), base: 0, len: media.len() }
    }

    /// Clamped to the media: a partition table may promise more than there is.
    pub fn new(media: &Media, base: u64, len: u64) -> Self {
        let base = base.min(media.len());
        Self { media: media.clone(), base, len: len.min(media.len() - base) }
    }

    /// Volume offset → media offset, if the range lies inside the volume.
    pub fn abs(&self, off: u64, len: u64) -> Option<u64> {
        (off.checked_add(len)? <= self.len).then(|| self.base + off)
    }

    pub fn cached(&self, off: u64, len: usize) -> Option<Vec<u8>> {
        self.media.cached(self.abs(off, len as u64)?, len)
    }

    pub fn read(&self, off: u64, len: usize) -> Option<Vec<u8>> {
        let abs = self.abs(off, len as u64)?;
        let mut buf = vec![0u8; len];
        self.media.read_at(abs, &mut buf).ok()?;
        Some(buf)
    }

    /// Never fails; unreadable parts are zeros.
    pub fn read_lossy(&self, off: u64, buf: &mut [u8]) -> u64 {
        let n = self.len.saturating_sub(off).min(buf.len() as u64) as usize;
        let (inside, outside) = buf.split_at_mut(n);
        outside.fill(0);
        outside.len() as u64 + if inside.is_empty() { 0 } else { self.media.read_lossy(self.base + off, inside) }
    }
}

struct MemSource(Vec<u8>);

impl BlockSource for MemSource {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let s = crate::bytes::slice(&self.0, offset as usize, buf.len()).ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(s);
        Ok(())
    }
}

/// Splits a read at block boundaries for containers that map blocks:
/// `f(block index, offset within the block, output)`.
fn read_mapped(offset: u64, buf: &mut [u8], block: u64, mut f: impl FnMut(u64, u64, &mut [u8]) -> io::Result<()>) -> io::Result<()> {
    let mut done = 0usize;
    while done < buf.len() {
        let pos = offset + done as u64;
        let within = pos % block;
        let n = ((block - within) as usize).min(buf.len() - done);
        f(pos / block, within, &mut buf[done..done + n])?;
        done += n;
    }
    Ok(())
}

/// Recognizes virtual-disk containers by content; anything else is a raw image.
fn open_image(file: FileSource, path: &Path) -> Result<Box<dyn BlockSource>> {
    let mut head = [0u8; 512];
    let n = file.len().min(512) as usize;
    file.read_at(0, &mut head[..n])?;
    if head.starts_with(b"vhdxfile") {
        return Ok(Box::new(vhdx::VhdxSource::open(file)?));
    }
    if head.starts_with(b"QFI\xfb") {
        return Ok(Box::new(qcow2::Qcow2Source::open(file)?));
    }
    if head.starts_with(b"KDMV") {
        return Ok(Box::new(vmdk::VmdkSource::open(file)?));
    }
    if head.starts_with(b"# Disk DescriptorFile") {
        return Err(Error::Unsupported(text!(
            "{} only describes a VMDK disk. Open the file with the data beside it: …-flat.vmdk or …-s001.vmdk.",
            "{} только описывает диск VMDK. Откройте файл с данными рядом с ним: …-flat.vmdk или …-s001.vmdk.",
            path.display()
        )));
    }
    if head.starts_with(b"EVF\x09\x0d\x0a\xff\x00") {
        return Err(Error::Unsupported(text!(
            "EnCase images (E01) are not supported yet. Convert it into a raw image with ewfexport.",
            "Образы EnCase (E01) пока не поддерживаются. Переведите его в обычный образ программой ewfexport."
        )));
    }
    if file.len() > 512 {
        let mut foot = [0u8; 512];
        file.read_at(file.len() - 512, &mut foot)?;
        if foot.starts_with(b"conectix") {
            return vhd::open(file, &foot);
        }
    }
    Ok(Box::new(file))
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A source with unreadable areas, to test behaviour on a failing disk.
    pub struct Flaky {
        pub data: Vec<u8>,
        pub bad: Vec<Range<u64>>,
    }

    impl BlockSource for Flaky {
        fn len(&self) -> u64 {
            self.data.len() as u64
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            let end = offset + buf.len() as u64;
            if self.bad.iter().any(|r| r.start < end && offset < r.end) {
                return Err(io::Error::other("bad sector"));
            }
            buf.copy_from_slice(&self.data[offset as usize..end as usize]);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i / 512 % 251 + 1) as u8).collect()
    }

    #[test]
    fn lossy_read_isolates_bad_sectors() {
        let data = pattern(1 << 20);
        let bad = vec![8192..12288u64, 524288..528384];
        let m = Media::from_source(testing::Flaky { data: data.clone(), bad: bad.clone() }, "t");
        let mut buf = vec![0xAA; 1 << 20];
        assert_eq!(m.read_lossy(0, &mut buf), 8192);
        assert_eq!(m.bad_ranges(), bad);
        for (i, (&a, &b)) in buf.iter().zip(&data).enumerate() {
            let in_bad = bad.iter().any(|r| r.contains(&(i as u64)));
            assert_eq!(a, if in_bad { 0 } else { b }, "byte {i}");
        }
    }

    #[test]
    fn a_fully_bad_area_does_not_cost_a_read_per_sector() {
        let m = Media::from_source(testing::Flaky { data: pattern(1 << 20), bad: vec![0..1 << 20] }, "t");
        let mut buf = vec![1; 1 << 20];
        assert_eq!(m.read_lossy(0, &mut buf), 1 << 20);
        assert!(buf.iter().all(|&b| b == 0));
        assert!(m.stats().errors.load(Ordering::Relaxed) < 64);
    }

    #[test]
    fn reads_past_the_end_are_zeros() {
        let m = Media::from_bytes(vec![7; 1000]);
        let mut buf = [1u8; 100];
        assert_eq!(m.read_lossy(950, &mut buf), 50);
        assert_eq!(buf[49], 7);
        assert_eq!(buf[50], 0);
        assert!(m.read_at(950, &mut buf).is_err());
        assert!(m.read_at(u64::MAX, &mut buf).is_err());
    }

    #[test]
    fn cached_reads_cross_blocks() {
        let data = pattern(300_000);
        let m = Media::from_bytes(data.clone());
        assert_eq!(m.cached(65_000, 140_000).unwrap(), &data[65_000..205_000]);
        assert!(m.cached(299_999, 2).is_none());
    }

    #[test]
    fn bad_ranges_merge() {
        let m = Media::from_bytes(vec![]);
        m.mark_bad(10..20);
        m.mark_bad(30..40);
        m.mark_bad(20..30);
        m.mark_bad(50..60);
        assert_eq!(m.bad_ranges(), vec![10..40, 50..60]);
    }
}
