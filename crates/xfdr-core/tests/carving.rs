//! Every sample must be measured to its exact last byte, whatever follows it.

mod common;

use xfdr_core::carve::{self, View};
use xfdr_core::entry::{Layout, Segment};
use xfdr_core::source::{BlockSource, Media};

fn samples() -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<_> = std::fs::read_dir(common::fixture("samples"))
        .unwrap()
        .map(|e| {
            let p = e.unwrap().path();
            (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap())
        })
        .collect();
    v.sort();
    v
}

fn noise(n: usize) -> Vec<u8> {
    let mut x = 0x2545_F491u32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

#[test]
fn sizes_are_exact() {
    let mut problems = Vec::new();
    for (name, data) in samples() {
        for (what, tail) in [("zeros", vec![0u8; 70_000]), ("noise", noise(70_000)), ("nothing", vec![])] {
            let mut d = data.clone();
            // Files begin on sector boundaries, so the slack is zeros first.
            if what == "noise" {
                d.resize(d.len().next_multiple_of(512), 0);
            }
            d.extend(tail);
            let media = Media::from_bytes(d.clone());
            let l = Layout(vec![Segment::Raw { off: 0, len: d.len() as u64 }]);
            let ext = name.rsplit('.').next().unwrap();
            match carve::measure(&media, &l) {
                Some((f, h)) => {
                    let got = h.ext.unwrap_or(f.ext);
                    let same = got == ext || matches!((got, ext), ("crt", "pem") | ("tar.gz", "gz"));
                    if h.size != data.len() as u64 || !h.complete || !same {
                        problems.push(format!("{name} + {what}: {} as {got}, size {} of {}, complete {}", f.id, h.size, data.len(), h.complete));
                    }
                }
                None => problems.push(format!("{name} + {what}: not recognized")),
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn a_damaged_file_is_not_called_complete() {
    for (name, data) in samples() {
        // Formats without checksums or structure in the middle cannot notice.
        if !["image.png", "data.gz", "photo.jpg", "clip.mp4", "archive.zip"].contains(&name.as_str()) {
            continue;
        }
        let cut = data.len() / 2;
        let mut d = data[..cut].to_vec();
        d.extend(noise(50_000));
        let media = Media::from_bytes(d.clone());
        let l = Layout(vec![Segment::Raw { off: 0, len: d.len() as u64 }]);
        if let Some((_, h)) = carve::measure(&media, &l) {
            assert!(!h.complete || name == "clip.mp4", "{name} cut in half is reported complete");
        }
    }
}

#[test]
fn flipped_bytes_never_panic() {
    for (name, data) in samples() {
        let f = carve::FORMATS.iter().find(|f| f.matches(&data[..data.len().min(512)])).unwrap_or_else(|| panic!("{name}"));
        let mut x = 7u32;
        for round in 0..150 {
            let mut d = data.clone();
            for _ in 0..1 + round % 5 {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let i = (x >> 8) as usize % if round % 2 == 0 { d.len() } else { d.len().min(256) };
                d[i] = [0, 0xff, 0x7f, 0x80, x as u8][round % 5];
            }
            let n = d.len() as u64;
            let media = Media::from_bytes(d);
            if let Some(h) = f.measure(&mut View::new(&media, vec![0..n])) {
                assert!(h.size <= n);
            }
        }
    }
}

/// The beginning of a file on a disk of gigabytes; what follows repeats.
struct Endless {
    head: Vec<u8>,
    then: Vec<u8>,
    len: u64,
}

impl BlockSource for Endless {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let at = offset + done as u64;
            let from = if at < self.head.len() as u64 { &self.head[at as usize..] } else { &self.then[(at % self.then.len() as u64) as usize..] };
            let n = from.len().min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&from[..n]);
            done += n;
        }
        Ok(())
    }
}

/// Deleted files are often written over in the middle. Looking for the end of
/// one through all the free space of a disk took hours.
#[test]
fn a_broken_file_does_not_hold_the_search() {
    const DISK: u64 = 128 << 20;
    const MOST: u64 = 100 << 20;
    let letters: Vec<u8> = b"The quick brown fox jumps over the lazy dog PK and YZ, 0123456789.\r\n".iter().copied().cycle().take(1 << 20).collect();
    let tails = [("zeros", vec![0u8; 1 << 20]), ("noise", noise(1 << 20)), ("letters", letters)];
    let look = |(name, data): &(String, Vec<u8>)| {
        let mut slow = Vec::new();
        for part in [10, 50, 90, 99] {
            for (what, then) in &tails {
                let cut = (data.len() * part / 100).max(64);
                let media = Media::from_source(Endless { head: data[..cut].to_vec(), then: then.clone(), len: DISK }, "endless");
                let hit = carve::measure(&media, &Layout(vec![Segment::Raw { off: 0, len: DISK }]));
                let read = media.stats().bytes.load(std::sync::atomic::Ordering::Relaxed);
                // Text belongs to a text file, and unpacks to something as long
                // as it lasts. A film put into an archive as it is may be long.
                let lasts = *what == "letters" && ["data.gz", "in-one-go.zip", "list.xml"].contains(&name.as_str()) || name == "as-they-are.zip";
                if read > if lasts { 5 * DISK / 2 } else { MOST } {
                    slow.push(format!("{name}, {part} % and {what}: {} MB read for {:?}", read >> 20, hit.map(|(f, h)| (f.id, h.size, h.complete, h.open))));
                }
            }
        }
        slow
    };
    let mut samples = samples();
    samples.extend(made());
    let slow: Vec<String> = std::thread::scope(|s| {
        let all: Vec<_> = samples.iter().map(|x| s.spawn(|| look(x))).collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert!(slow.is_empty(), "{}", slow.join("\n"));
}

/// Kinds that are not among the samples, but whose end is looked for too.
fn made() -> Vec<(String, Vec<u8>)> {
    // An archive written in one go: the sizes follow the data.
    let zip = |method: u16| {
        let mut d = b"PK\x03\x04\x14\0\x08\0".to_vec();
        d.extend(method.to_le_bytes());
        d.extend([0; 16]);
        d.extend(b"\x05\0\0\0a.txt");
        d.extend(match method {
            8 => {
                let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
                std::io::Write::write_all(&mut z, &noise(60_000)).unwrap();
                z.finish().unwrap()
            }
            _ => noise(60_000),
        });
        d
    };
    let mut zst = b"\x28\xb5\x2f\xfd\0\x58".to_vec();
    for _ in 0..4 {
        zst.extend((60_000u32 << 3).to_le_bytes()[..3].iter());
        zst.extend(noise(60_000));
    }
    // The number of pages was not kept up to date.
    let mut db = b"SQLite format 3\0\x10\0\x01\x01\0\x40\x20\x20\0\0\0\x01".to_vec();
    db.resize(4096, 0);
    for _ in 0..20 {
        db.push(13);
        db.resize(db.len().next_multiple_of(4096), 7);
    }
    let xml = format!("<?xml version=\"1.0\"?><list>{}", "<item>text</item>".repeat(5000)).into_bytes();
    [("in-one-go.zip", zip(8)), ("as-they-are.zip", zip(0)), ("data.zst", zst), ("stale.sqlite", db), ("list.xml", xml)].map(|(n, d)| (n.to_string(), d)).into()
}

/// Every packet of a film looks like the beginning of one. Each used to be
/// followed to the end, so a gigabyte was read half a million times.
#[test]
fn pieces_of_films_are_read_once() {
    // A disc film without its last bytes, and a broadcast without its first.
    let mut vob = Vec::new();
    for _ in 0..4000 {
        vob.extend(b"\0\0\x01\xba\x44\0\x04\0\x04\x01\0\0\x03\xf8\0\0\x01\xe0\x07\xec");
        vob.resize(vob.len().next_multiple_of(2048), 0x55);
    }
    let mut ts = Vec::new();
    for _ in 0..40_000 {
        ts.extend(b"\x47\x01\0\x10");
        ts.resize(ts.len() + 184, 0x55);
    }
    for (name, film) in [("vob", vob), ("ts", ts)] {
        let mut d = film.clone();
        d.extend(noise(1 << 20));
        d.resize(d.len().next_multiple_of(4096), 0);
        let len = d.len() as u64;
        let media = Media::from_bytes(d);
        let scan = xfdr_core::scan::Scan::new(media.clone(), xfdr_core::scan::ScanOptions { mode: xfdr_core::scan::Mode::Carve, ..Default::default() });
        scan.run().unwrap();
        let read = media.stats().bytes.load(std::sync::atomic::Ordering::Relaxed);
        assert!(read < 4 * len, "{name}: {read} bytes read of {len}");
        let found = scan.entries.read().unwrap().iter().filter(|e| e.ext() == "mpg").map(|e| e.size).collect::<Vec<_>>();
        assert_eq!(found, if name == "vob" { vec![film.len() as u64] } else { vec![] });
    }
}

/// A pause and a stop do not wait for the end of a file, and what was not
/// searched because of them is searched when the search goes on.
#[test]
fn a_long_file_does_not_hold_a_pause() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    // A film of eight gigabytes: following it takes a while.
    let mut pack = b"\0\0\x01\xba\x44\0\x04\0\x04\x01\0\0\x03\xf8\0\0\x01\xe0\x07\xec".to_vec();
    pack.resize(2048, 0x55);
    let media = Media::from_source(Endless { head: vec![0; 2048], then: pack, len: 8 << 30 }, "film");
    let scan = xfdr_core::scan::Scan::new(media.clone(), xfdr_core::scan::ScanOptions { mode: xfdr_core::scan::Mode::Carve, ..Default::default() });
    let read = || media.stats().bytes.load(Ordering::Relaxed);
    // If something below fails, the paused search must not keep the test alive.
    struct Stop<'a>(&'a xfdr_core::control::Control);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    std::thread::scope(|s| {
        let _stop = Stop(&scan.ctl);
        let work = s.spawn(|| scan.run());
        let until = |f: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !f() {
                assert!(t.elapsed() < Duration::from_secs(20), "nothing happens");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until(&|| read() > 200 << 20);
        scan.ctl.set_paused(true);
        std::thread::sleep(Duration::from_millis(300));
        let (before, active) = (read(), scan.ctl.elapsed());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(read(), before, "goes on in a pause");
        assert_eq!(scan.ctl.elapsed(), active, "a pause is counted as work");
        assert!(before < 4 << 30, "had ended before the pause");
        scan.ctl.cancel();
        until(&|| work.is_finished());
        assert!(work.join().unwrap().is_err());
    });
    assert!(scan.swept() < 64 << 20, "{} is called searched", scan.swept());
    assert_eq!(scan.entries.read().unwrap().len(), 0);
}
