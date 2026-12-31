//! The same disk inside every container qemu-img can write.

mod common;

use std::io::Read;

use xfdr_core::source::Media;

fn unpack(name: &str) -> Vec<u8> {
    let f = std::fs::File::open(common::fixture("containers").join(format!("{name}.zst"))).unwrap();
    let mut v = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(std::io::BufReader::new(f)).unwrap().read_to_end(&mut v).unwrap();
    v
}

#[test]
fn every_container_shows_the_same_disk() {
    let raw = unpack("disk.raw");
    let dir = std::env::temp_dir().join(format!("xfdr-containers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut problems = Vec::new();
    for (name, format) in [
        ("dynamic.vhd", "vhd"),
        ("fixed.vhd", "vhd"),
        ("dynamic.vhdx", "vhdx"),
        ("fixed.vhdx", "vhdx"),
        ("plain.qcow2", "qcow2"),
        ("small.qcow2", "qcow2"),
        ("compressed.qcow2", "qcow2"),
        ("sparse.vmdk", "vmdk"),
        ("stream.vmdk", "vmdk"),
        ("disk.raw", "raw"),
    ] {
        let p = dir.join(name);
        std::fs::write(&p, unpack(name)).unwrap();
        let m = match Media::open(p.to_str().unwrap()) {
            Ok(m) => m,
            Err(e) => {
                problems.push(format!("{name}: {e}"));
                continue;
            }
        };
        if (m.format(), m.len()) != (format, raw.len() as u64) {
            problems.push(format!("{name}: {} of {} bytes, not {}", m.format(), m.len(), raw.len()));
            continue;
        }
        // Whole, and in odd pieces that cross every border.
        let mut b = vec![0u8; raw.len()];
        m.read_at(0, &mut b).unwrap();
        if let Some(i) = (0..raw.len()).find(|&i| b[i] != raw[i]) {
            problems.push(format!("{name}: differs at {i}"));
        }
        for at in (0..raw.len() - 70_000).step_by(333_333) {
            let mut b = vec![0u8; 69_999];
            m.read_at(at as u64, &mut b).unwrap();
            assert!(b == raw[at..at + 69_999], "{name}: piece at {at}");
        }
        assert!(m.read_at(raw.len() as u64 - 10, &mut [0u8; 20]).is_err());
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// A damaged container is an error or a hole, never a crash.
#[test]
fn damaged_containers() {
    let dir = std::env::temp_dir().join(format!("xfdr-damaged-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut x = 77u64;
    for name in ["dynamic.vhd", "dynamic.vhdx", "plain.qcow2", "compressed.qcow2", "sparse.vmdk", "stream.vmdk"] {
        let clean = unpack(name);
        for round in 0..25 {
            let mut d = clean.clone();
            for _ in 0..40 {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let used = [4096usize, 70_000, d.len()][round % 3].min(d.len());
                d[(x >> 20) as usize % used] = [0xff, 0, 0x80, x as u8][round % 4];
            }
            let p = dir.join(format!("{round}-{name}"));
            std::fs::write(&p, &d).unwrap();
            if let Ok(m) = Media::open(p.to_str().unwrap()) {
                let mut b = vec![0u8; 65536];
                for at in (0..m.len().min(20 << 20)).step_by(1 << 20) {
                    let n = (m.len() - at).min(65536) as usize;
                    let _ = m.read_at(at, &mut b[..n]);
                }
            }
            std::fs::remove_file(&p).unwrap();
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
