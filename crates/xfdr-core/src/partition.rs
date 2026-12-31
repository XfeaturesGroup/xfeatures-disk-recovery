//! Partition tables: MBR with logical partitions, GPT with its backup copy.

use serde::{Deserialize, Serialize};

use crate::bytes::{crc32, guid_le, has, le16, le32, le64, slice, u8_at, utf16le};
use crate::source::Media;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TableKind {
    Gpt,
    Mbr,
    /// The file system starts at the first sector, without a partition table.
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Partition {
    pub number: u32,
    pub start: u64,
    pub len: u64,
    /// "07" for MBR, a GUID for GPT.
    pub type_id: String,
    pub type_name: String,
    pub name: String,
    pub guid: Option<String>,
    pub bootable: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Table {
    pub kind: TableKind,
    pub sector: u32,
    pub guid: Option<String>,
    pub partitions: Vec<Partition>,
    /// The primary GPT is damaged; the copy at the end of the disk was used.
    pub from_backup: bool,
    pub damaged: bool,
}

impl Table {
    fn empty(kind: TableKind, sector: u32) -> Self {
        Self { kind, sector, guid: None, partitions: Vec::new(), from_backup: false, damaged: false }
    }

    /// Ranges that belong to no partition, 1 MiB and larger.
    pub fn gaps(&self, disk_len: u64) -> Vec<std::ops::Range<u64>> {
        let mut parts: Vec<_> = self.partitions.iter().map(|p| (p.start, p.start.saturating_add(p.len))).collect();
        parts.sort();
        let mut at = 0;
        let mut out = Vec::new();
        for (s, e) in parts.into_iter().chain([(disk_len, disk_len)]) {
            if s.saturating_sub(at) >= 1 << 20 {
                out.push(at..s);
            }
            at = at.max(e);
        }
        out
    }
}

pub fn read(media: &Media) -> Table {
    let mut sizes = vec![media.sector_size() as u64];
    for s in [512, 4096] {
        if !sizes.contains(&s) {
            sizes.push(s);
        }
    }
    // An image of a 4K disk does not say what its sector size was, so both are tried.
    let mut damaged = false;
    for &ss in &sizes {
        match gpt(media, ss, ss) {
            Some(t) => return t,
            None => damaged |= media.cached(ss, 8).is_some_and(|b| b == b"EFI PART"),
        }
    }
    let end = media.len();
    for &ss in &sizes {
        if end >= ss * 34
            && let Some(mut t) = gpt(media, ss, end / ss * ss - ss)
        {
            t.from_backup = true;
            t.damaged = true;
            return t;
        }
    }
    let ss = media.sector_size() as u64;
    if let Some(t) = mbr(media, ss) {
        return Table { damaged, ..t };
    }
    Table { damaged, ..Table::empty(TableKind::None, ss as u32) }
}

fn gpt(media: &Media, ss: u64, at: u64) -> Option<Table> {
    let h = media.cached(at, 512)?;
    if !has(&h, 0, b"EFI PART") {
        return None;
    }
    let size = le32(&h, 12)? as usize;
    let mut check = slice(&h, 0, size.clamp(92, 512))?.to_vec();
    check[16..20].fill(0);
    if crc32(&check) != le32(&h, 16)? {
        return None;
    }
    let entries_lba = le64(&h, 72)?;
    let count = le32(&h, 80)?.min(1024) as usize;
    let esize = le32(&h, 84)? as usize;
    if !(128..=4096).contains(&esize) {
        return None;
    }
    let raw = media.cached(entries_lba.checked_mul(ss)?, count * esize)?;
    let mut t = Table::empty(TableKind::Gpt, ss as u32);
    t.guid = guid_le(slice(&h, 56, 16)?);
    t.damaged = crc32(&raw) != le32(&h, 88)?;
    for (i, e) in raw.chunks_exact(esize).enumerate() {
        let ty = guid_le(e)?;
        if ty == "00000000-0000-0000-0000-000000000000" {
            continue;
        }
        let (first, last) = (le64(e, 32)?, le64(e, 40)?);
        if last < first || first.checked_mul(ss).is_none_or(|s| s >= media.len()) {
            continue;
        }
        let name = utf16le(&e[56..128]);
        t.partitions.push(Partition {
            number: i as u32 + 1,
            start: first * ss,
            len: (last - first + 1).saturating_mul(ss).min(media.len() - first * ss),
            type_name: gpt_type(&ty).to_string(),
            type_id: ty,
            name: name.trim_end_matches('\0').to_string(),
            guid: guid_le(&e[16..32]),
            bootable: le64(e, 48)? & 4 != 0,
        });
    }
    Some(t)
}

fn mbr(media: &Media, ss: u64) -> Option<Table> {
    let b = media.cached(0, 512)?;
    if le16(&b, 510)? != 0xaa55 {
        return None;
    }
    let mut t = Table::empty(TableKind::Mbr, ss as u32);
    let mut extended = None;
    for i in 0..4 {
        let e = slice(&b, 446 + i * 16, 16)?;
        // A boot sector of a file system also ends with 55 AA, but has code
        // where the table would be: its flags are not 0 or 80.
        if !matches!(e[0], 0 | 0x80) {
            return None;
        }
        let (ty, start, len) = (e[4], le32(e, 8)? as u64 * ss, le32(e, 12)? as u64 * ss);
        if ty == 0 || len == 0 {
            continue;
        }
        if start == 0 || start >= media.len() {
            return None;
        }
        if matches!(ty, 0x05 | 0x0f | 0x85) {
            extended = Some(start);
            continue;
        }
        t.partitions.push(mbr_partition(i as u32 + 1, ty, e[0] == 0x80, start, len, media.len()));
    }
    if let Some(base) = extended {
        let mut at = base;
        // A damaged chain may loop; no real disk has this many logical drives.
        for number in 5..133 {
            let Some(b) = media.cached(at, 512) else { break };
            if le16(&b, 510) != Some(0xaa55) {
                t.damaged = true;
                break;
            }
            let (ty, start, len) = (u8_at(&b, 450)?, le32(&b, 454)? as u64 * ss, le32(&b, 458)? as u64 * ss);
            if ty != 0 && len != 0 && at + start < media.len() {
                t.partitions.push(mbr_partition(number, ty, false, at + start, len, media.len()));
            }
            let next = le32(&b, 470)? as u64 * ss;
            if u8_at(&b, 466)? == 0 || next == 0 {
                break;
            }
            at = base + next;
        }
    }
    if t.partitions.is_empty() && extended.is_none() {
        return None;
    }
    Some(t)
}

fn mbr_partition(number: u32, ty: u8, bootable: bool, start: u64, len: u64, disk: u64) -> Partition {
    Partition { number, start, len: len.min(disk - start), type_id: format!("{ty:02x}"), type_name: mbr_type(ty).to_string(), name: String::new(), guid: None, bootable }
}

fn mbr_type(t: u8) -> &'static str {
    match t {
        0x01 => "FAT12",
        0x04 | 0x06 | 0x0e => "FAT16",
        0x07 => "NTFS / exFAT",
        0x0b | 0x0c => "FAT32",
        0x11 | 0x14 | 0x16 | 0x17 | 0x1b | 0x1c | 0x1e => "Hidden Windows",
        0x27 => "Windows recovery",
        0x42 => "Windows dynamic disk",
        0x82 => "Linux swap",
        0x83 => "Linux",
        0x8e => "Linux LVM",
        0xa5 => "FreeBSD",
        0xa8 | 0xaf => "Apple",
        0xee => "GPT protective",
        0xef => "EFI system",
        0xfd => "Linux RAID",
        _ => "Unknown",
    }
}

fn gpt_type(g: &str) -> &'static str {
    match g {
        "c12a7328-f81f-11d2-ba4b-00a0c93ec93b" => "EFI system",
        "e3c9e316-0b5c-4db8-817d-f92df00215ae" => "Microsoft reserved",
        "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7" => "Windows data",
        "de94bba4-06d1-4d40-a16a-bfd50179d6ac" => "Windows recovery",
        "5808c8aa-7e8f-42e0-85d2-e1e90434cfb3" => "Windows dynamic disk metadata",
        "af9b60a0-1431-4f62-bc68-3311714a69ad" => "Windows dynamic disk data",
        "e75caf8f-f680-4cee-afa3-b001e56efc2d" => "Storage Spaces",
        "0fc63daf-8483-4772-8e79-3d69d8477de4" => "Linux",
        "4f68bce3-e8cd-4db1-96e7-fbcaf984b709" => "Linux root",
        "933ac7e1-2eb4-4f13-b844-0e14e2aef915" => "Linux home",
        "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f" => "Linux swap",
        "e6d6d379-f507-44c2-a23c-238f2a3df928" => "Linux LVM",
        "a19d880f-05fc-4d3b-a006-743f0f84911e" => "Linux RAID",
        "ca7d7ccb-63ed-4c53-861c-1742536059cc" => "Linux LUKS",
        "bc13c2ff-59e6-4262-a352-b275fd6f7172" => "Linux extended boot",
        "21686148-6449-6e6f-744e-656564454649" => "BIOS boot",
        "48465300-0000-11aa-aa11-00306543ecac" => "Apple HFS+",
        "7c3457ef-0000-11aa-aa11-00306543ecac" => "Apple APFS",
        "516e7cb4-6ecf-11d6-8ff8-00022d09712b" => "FreeBSD",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(b: &mut [u8], off: usize, d: &[u8]) {
        b[off..off + d.len()].copy_from_slice(d);
    }

    fn mbr_entry(ty: u8, start: u32, len: u32) -> [u8; 16] {
        let mut e = [0u8; 16];
        e[4] = ty;
        put(&mut e, 8, &start.to_le_bytes());
        put(&mut e, 12, &len.to_le_bytes());
        e
    }

    #[test]
    fn logical_partitions_and_loops() {
        let mut d = vec![0u8; 512 * 400];
        put(&mut d, 446, &mbr_entry(0x83, 10, 50));
        put(&mut d, 462, &mbr_entry(0x05, 100, 200));
        put(&mut d, 510, &[0x55, 0xaa]);
        let ebr = 512 * 100;
        put(&mut d, ebr + 446, &mbr_entry(0x07, 1, 20));
        put(&mut d, ebr + 462, &mbr_entry(0x05, 50, 60));
        put(&mut d, ebr + 510, &[0x55, 0xaa]);
        let ebr2 = 512 * 150;
        put(&mut d, ebr2 + 446, &mbr_entry(0x0c, 2, 1000));
        put(&mut d, ebr2 + 510, &[0x55, 0xaa]);
        let t = read(&Media::from_bytes(d.clone()));
        let got: Vec<_> = t.partitions.iter().map(|p| (p.number, p.start / 512, p.len / 512)).collect();
        // The last one is cut at the end of the disk.
        assert_eq!(got, [(1, 10, 50), (5, 101, 20), (6, 152, 248)]);

        // The second record points back to itself.
        put(&mut d, ebr2 + 462, &mbr_entry(0x05, 50, 60));
        assert!(read(&Media::from_bytes(d)).partitions.len() < 200);
    }

    #[test]
    fn gpt_backup_is_used() {
        let sectors = 300usize;
        let mut d = vec![0u8; 512 * sectors];
        let mut entries = vec![0u8; 128 * 128];
        let ty = [0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4];
        put(&mut entries, 0, &ty);
        put(&mut entries, 32, &40u64.to_le_bytes());
        put(&mut entries, 40, &139u64.to_le_bytes());
        put(&mut entries, 56, &"data".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        let header = |entries_lba: u64| {
            let mut h = vec![0u8; 512];
            put(&mut h, 0, b"EFI PART");
            put(&mut h, 12, &92u32.to_le_bytes());
            put(&mut h, 72, &entries_lba.to_le_bytes());
            put(&mut h, 80, &128u32.to_le_bytes());
            put(&mut h, 84, &128u32.to_le_bytes());
            put(&mut h, 88, &crc32(&entries).to_le_bytes());
            let c = crc32(&h[..92]);
            put(&mut h, 16, &c.to_le_bytes());
            h
        };
        put(&mut d, 512, &header(2));
        put(&mut d, 1024, &entries);
        put(&mut d, 512 * (sectors - 33), &entries);
        put(&mut d, 512 * (sectors - 1), &header(sectors as u64 - 33));
        let t = read(&Media::from_bytes(d.clone()));
        assert_eq!((t.kind, t.from_backup, t.damaged), (TableKind::Gpt, false, false));
        assert_eq!((t.partitions[0].start, t.partitions[0].len, t.partitions[0].name.as_str()), (40 * 512, 100 * 512, "data"));
        assert_eq!(t.partitions[0].type_name, "Linux");
        d[..512 * 34].fill(0);
        let t = read(&Media::from_bytes(d));
        assert!(t.from_backup && t.partitions.len() == 1);
    }

    #[test]
    fn a_boot_sector_is_not_a_table() {
        let mut d = vec![0u8; 512 * 100];
        d[..510].fill(0xeb);
        put(&mut d, 510, &[0x55, 0xaa]);
        assert_eq!(read(&Media::from_bytes(d)).kind, TableKind::None);
    }
}
