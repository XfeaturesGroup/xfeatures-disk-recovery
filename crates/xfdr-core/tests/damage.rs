//! A recovery tool meets damaged disks every day. Whatever the bytes are, a
//! scan must end, in reasonable time, without a single caught panic.

mod common;

use std::time::{Duration, Instant};

use common::{image, reformatted, run_scan};
use xfdr_core::content::ContentReader;
use xfdr_core::control::Level;
use xfdr_core::scan::{Mode, ScanOptions};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 8) as usize % n.max(1)
    }
}

/// Damages only blocks that hold something: zeros teach nothing.
fn damage(d: &mut Vec<u8>, r: &mut Rng) {
    let used: Vec<usize> = (0..d.len() / 512).filter(|i| d[i * 512..(i + 1) * 512].iter().any(|&b| b != 0)).collect();
    match r.below(4) {
        // Single bytes in many places.
        0 => {
            for _ in 0..used.len() / 4 + 1 {
                let at = used[r.below(used.len())] * 512 + r.below(512);
                d[at] = [0, 0xff, 0x7f, 0x80, r.next() as u8][r.below(5)];
            }
        }
        // Whole sectors of noise, zeros or another place's content.
        1 => {
            for _ in 0..used.len() / 20 + 1 {
                let at = used[r.below(used.len())] * 512;
                match r.below(3) {
                    0 => d[at..at + 512].fill(0),
                    1 => d[at..at + 512].iter_mut().for_each(|b| *b = r.next() as u8),
                    _ => {
                        let from = used[r.below(used.len())] * 512;
                        d.copy_within(from..from + 512, at);
                    }
                }
            }
        }
        // Integers replaced by extremes, where counts and offsets live.
        2 => {
            for _ in 0..used.len() / 2 + 1 {
                let at = used[r.below(used.len())] * 512 + r.below(127) * 4;
                let v = [u32::MAX, 0x8000_0000, 0x7fff_ffff, 1, 0, r.next() as u32][r.below(6)];
                d[at..at + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        // A disk that ends too early.
        _ => {
            let n = d.len();
            d.truncate(r.below(n));
        }
    }
}

fn torture(name: &str, clean: Vec<u8>, rounds: u64) {
    for round in 0..rounds {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ (round + 1).wrapping_mul(name.len() as u64 * 7919 + 1));
        let mut d = clean.clone();
        damage(&mut d, &mut r);
        if d.is_empty() {
            continue;
        }
        let t = Instant::now();
        let mode = if round % 2 == 0 { Mode::Deep } else { Mode::Quick };
        let s = run_scan(d, ScanOptions { mode, existing: round % 3 == 0, traces: true, ..Default::default() });
        for l in s.ctl.log_lines() {
            assert!(l.level != Level::Error || !l.text.en.contains("internal error"), "{name}, round {round}: {}", l.text.en);
        }
        assert!(t.elapsed() < Duration::from_secs(30), "{name}, round {round}: took {:?}", t.elapsed());
        // What is offered must also be readable without surprises.
        let mut buf = [0u8; 4096];
        for e in s.entries.read().unwrap().iter() {
            let mut c = ContentReader::new(&s.media, e);
            c.read(0, &mut buf);
            c.read(e.size.saturating_sub(100), &mut buf);
        }
    }
}

fn rounds() -> u64 {
    std::env::var("XFDR_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(12)
}

macro_rules! torture {
    ($($test:ident $name:literal;)*) => {
        $(#[test]
        fn $test() {
            let d = if $name.contains("-as-") { reformatted($name) } else { image($name) };
            torture($name, d, rounds());
        })*
    };
}

torture! {
    ntfs "ntfs";
    fat16 "fat16";
    fat32 "fat32";
    exfat "exfat";
    ext2 "ext2";
    ext3 "ext3";
    ext4 "ext4";
    xfs "xfs";
    btrfs "btrfs";
    btrfs_zstd "btrfs-zstd";
    btrfs_lzo "btrfs-lzo";
    btrfs_zlib "btrfs-zlib";
    reformatted_ntfs "ntfs-as-ntfs";
    reformatted_fat "fat32-as-fat32";
    reformatted_exfat "exfat-as-exfat";
}
