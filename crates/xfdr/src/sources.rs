//! Disks and volumes as people think of them. The same rules as in the web
//! interface, see `web/src/core/disks.ts`.

use xfdr_core::device::{self, Device, DeviceKind};
use xfdr_core::health::Verdict;
use xfdr_core::scan::Mode;
use xfdr_core::source::Media;

use crate::lang::{size, tr};
use crate::term::clean;
use crate::trf;

pub struct Disk<'a> {
    pub device: &'a Device,
    /// Those files disappear from.
    pub volumes: Vec<&'a Device>,
}

const GB: u64 = 1 << 30;

fn begins(v: &Device) -> u64 {
    v.extents.first().map_or(0, |e| e.offset)
}

/// Discs, floppies and packages of programs that look like disks to the system.
fn is_no_disk(d: &Device) -> bool {
    let numbered = |p: &str| d.path.strip_prefix(p).is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()));
    numbered("/dev/sr") || numbered("/dev/fd") || d.bus.as_deref() == Some("Loop") && d.read_only
}

/// What is plugged in, with its volumes: sticks first, the system disk last.
pub fn disks(all: &[Device]) -> Vec<Disk<'_>> {
    let live: Vec<&Device> = all.iter().filter(|d| d.kind != DeviceKind::ShadowCopy && d.size > 0 && !is_no_disk(d)).collect();
    let volumes = || live.iter().copied().filter(|v| v.kind != DeviceKind::Disk);
    let is_on = |disk: &Device, v: &Device| v.parent.as_ref() == Some(&disk.path) || v.extents.iter().any(|e| e.disk.eq_ignore_ascii_case(&disk.path));
    let mut list: Vec<Disk> = Vec::new();
    for device in live.iter().copied().filter(|d| d.kind == DeviceKind::Disk) {
        let mut inside: Vec<&Device> = volumes().filter(|v| is_on(device, v)).collect();
        inside.sort_by_key(|v| begins(v));
        // Linux tells of a partition and of the volume in it.
        inside.dedup_by(|b, a| begins(a) == begins(b) && a.size == b.size);
        inside.retain(|v| {
            let own = !v.mounts.is_empty() || v.fs.is_some() && v.size > 4 * GB;
            let boot = v.mounts.iter().all(|m| m.starts_with("/boot") || m.starts_with("/efi"));
            own && !(boot && (!v.mounts.is_empty() || v.size < 2 * GB))
        });
        list.push(Disk { device, volumes: inside });
    }
    // A volume of several disks, or of none that is seen.
    let alone: Vec<Disk> =
        volumes().filter(|v| !v.mounts.is_empty() && !live.iter().any(|d| d.kind == DeviceKind::Disk && is_on(d, v))).map(|v| Disk { device: v, volumes: vec![v] }).collect();
    list.extend(alone);
    list.sort_by_key(|d| (!d.device.removable, d.device.system));
    list
}

/// `F:\` → `F:`, `\\.\PhysicalDrive1` → `disk1`
pub fn trim_mount(p: &str) -> String {
    let p = p.trim_start_matches(r"\\.\");
    match p.strip_prefix("PhysicalDrive") {
        Some(n) => format!("disk{n}"),
        None => clean(p.trim_end_matches('\\')),
    }
}

/// `F:`, `/home`: also what to type to choose it.
pub fn at(v: &Device) -> String {
    trim_mount(v.mounts.first().unwrap_or(&v.path))
}

/// `F: Archive`
pub fn volume_name(v: &Device) -> String {
    [Some(at(v)), v.label.as_deref().map(clean)].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

pub fn disk_name(d: &Device) -> String {
    let n = d.name.to_lowercase();
    if !n.is_empty() && !["disk", "physicaldrive", "usb device", "generic"].iter().any(|p| n.starts_with(p)) {
        return clean(&d.name);
    }
    (if d.removable { tr("USB stick or card", "Флешка или карта") } else { tr("Disk", "Диск") }).into()
}

/// How the search calls what it searches on.
pub fn name(d: &Device) -> String {
    if d.kind == DeviceKind::Disk { disk_name(d) } else { volume_name(d) }
}

pub fn traits(d: &Device) -> String {
    let kind = match d.rotational {
        Some(true) if !d.removable => Some("HDD"),
        Some(false) if !d.removable => Some("SSD"),
        _ => None,
    };
    let bus = d.bus.as_deref().filter(|b| *b != "Unknown");
    [kind, bus, d.read_only.then(|| tr("read-only", "только чтение"))].into_iter().flatten().collect::<Vec<_>>().join(", ")
}

/// `NTFS, 412 GB of 931 GB used`
pub fn about(v: &Device) -> String {
    let fs = v.fs.clone().unwrap_or_else(|| tr("no file system is seen", "файловой системы не видно").into());
    let room = match v.free {
        Some(f) if v.size > 0 => trf!("{} of {} used", "занято {} из {}", size(v.size.saturating_sub(f)), size(v.size)),
        _ => size(v.size),
    };
    format!("{fs}, {room}")
}

pub fn is_locked(v: &Device) -> bool {
    v.fs.as_deref().is_some_and(|f| ["bitlocker", "luks"].iter().any(|x| f.to_lowercase().contains(x)))
}

pub const LOCKED: (&str, &str) =
    ("It is encrypted and locked. Unlock it in the system first, then search.", "Он зашифрован и закрыт. Сначала откройте его в системе, потом ищите.");

/// What hope there is, in one sentence.
pub fn chances(disk: &Device, volumes: &[&Device], health: Option<Verdict>) -> &'static str {
    if health == Some(Verdict::Bad) {
        return tr(
            "The disk is failing. Make an image of it first and search in the image: every extra reading may be the last one.",
            "Диск умирает. Сначала снимите с него образ и ищите уже в образе: каждое лишнее чтение может стать последним.",
        );
    }
    if !volumes.is_empty() && volumes.iter().all(|v| is_locked(v)) {
        return tr(LOCKED.0, LOCKED.1);
    }
    if volumes.is_empty() {
        return tr("No file system is seen here, so files will be recognized by their content.", "Файловой системы здесь не видно, поэтому файлы будем узнавать по содержимому.");
    }
    if disk.trim.unwrap_or_else(|| volumes.iter().any(|v| v.trim == Some(true))) && disk.rotational != Some(true) {
        return if cfg!(windows) {
            tr(
                "An SSD erases deleted files by itself, usually within minutes. The Recycle Bin and shadow copies remain.",
                "SSD сам стирает удалённое, обычно за минуты. Надежда есть на Корзину и теневые копии.",
            )
        } else {
            tr(
                "An SSD erases deleted files when the system tells it to, at once or once a week. The sooner you search, the better.",
                "SSD стирает удалённое по команде системы: сразу или раз в неделю. Чем раньше искать, тем лучше.",
            )
        };
    }
    if volumes.iter().all(|v| v.fs.as_deref().is_some_and(|f| f.to_lowercase().contains("fat"))) {
        return tr("This disk does not remember when files were deleted. It does keep names and folders.", "Когда удаляли, этот диск не помнит. Имена и папки сохраняет.");
    }
    tr("Deleted files stay in place until something new is written over them.", "Удалённое лежит на месте, пока сверху не запишут новое.")
}

/// What is worth knowing before a disk is read for long.
pub struct Advice {
    pub text: &'static str,
    /// Every reading may be the last one.
    pub failing: bool,
    pub system: bool,
}

pub const SYSTEM: (&str, &str) =
    ("This is the system disk: close the programs you do not need, each of them writes to it.", "Это системный диск: закройте лишние программы, каждая из них на него пишет.");

pub fn advice(media: &Media) -> Option<Advice> {
    if !media.is_device() {
        return None;
    }
    let all = device::list();
    let extents = device::extents_of(media.label());
    let disks = disks(&all);
    let d = disks.iter().find(|d| extents.iter().any(|e| e.disk.eq_ignore_ascii_case(&d.device.path)))?;
    let health = device::health(&d.device.path).map(|h| h.verdict);
    let chosen: Vec<_> = d.volumes.iter().copied().filter(|v| extents.iter().any(|e| v.extents.contains(e)) || d.device.path == media.label()).collect();
    Some(Advice { text: chances(d.device, &chosen, health), failing: health == Some(Verdict::Bad), system: d.device.system })
}

/// Bytes a second this disk is likely to give out.
fn speed(d: &Device) -> f64 {
    let bus = d.bus.as_deref().unwrap_or("");
    let mb = match bus {
        "NVMe" => 1200,
        b if b.starts_with("SD") || b.contains("MMC") => 60,
        _ if d.rotational == Some(true) => 110,
        b if d.removable || b == "USB" => {
            if d.size > 300 * GB {
                250
            } else {
                60
            }
        }
        _ => 400,
    };
    f64::from(mb << 20)
}

/// Seconds a search will take, roughly: before it nobody knows better.
pub fn expected(disk: &Device, target: &Device, mode: Mode) -> f64 {
    let whole = target.size as f64 / speed(disk);
    if mode == Mode::Quick {
        let most = if disk.rotational == Some(true) {
            150.0
        } else if disk.removable {
            60.0
        } else {
            45.0
        };
        return whole.clamp(5.0, most);
    }
    // Only free space is read by content.
    let free = target.free.filter(|_| target.kind != DeviceKind::Disk).unwrap_or(target.size) as f64;
    (free / speed(disk) + if mode == Mode::Deep { 45.0 } else { 0.0 }).max(10.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xfdr_core::device::DiskExtent;

    fn dev(path: &str, kind: DeviceKind, size: u64, at: u64) -> Device {
        let mut d = Device::new(path.into(), kind);
        d.size = size;
        d.extents = vec![DiskExtent { disk: if kind == DeviceKind::Disk { path } else { "/dev/sda" }.into(), offset: at, len: size }];
        d
    }

    #[test]
    fn only_what_files_disappear_from_is_offered() {
        let mut system = dev("/dev/sda", DeviceKind::Disk, 1000 * GB, 0);
        system.system = true;
        let mut boot = dev("/dev/sda1", DeviceKind::Partition, GB, 1 << 20);
        boot.mounts = vec!["/boot/efi".into()];
        let mut home = dev("/dev/sda2", DeviceKind::Partition, 900 * GB, 2 * GB);
        (home.mounts, home.label) = (vec!["/home".into()], Some("Дом\u{1b}[2J".into()));
        // The same partition once more, as a mapped volume.
        let mapped = dev("/dev/mapper/home", DeviceKind::Volume, 900 * GB, 2 * GB);
        let mut snap = dev("/dev/loop3", DeviceKind::Disk, GB, 0);
        (snap.bus, snap.read_only) = (Some("Loop".into()), true);
        let mut stick = dev("/dev/sdb", DeviceKind::Disk, 32 * GB, 0);
        stick.removable = true;
        let all = [system, boot, home, mapped, snap, stick, dev("/dev/sr0", DeviceKind::Disk, GB, 0)];
        let v = disks(&all);
        let told: Vec<_> = v.iter().map(|d| (d.device.path.as_str(), d.volumes.iter().map(|v| volume_name(v)).collect::<Vec<_>>())).collect();
        assert_eq!(told, [("/dev/sdb", vec![]), ("/dev/sda", vec!["/home Дом\u{fffd}[2J".to_string()])]);
    }

    #[test]
    fn names_are_those_people_know() {
        let mut v = dev(r"\\.\F:", DeviceKind::Volume, GB, 0);
        assert_eq!(at(&v), "F:");
        (v.mounts, v.label) = (vec![r"F:\".into()], Some("Archive".into()));
        assert_eq!(volume_name(&v), "F: Archive");
        assert_eq!(trim_mount(r"\\.\PhysicalDrive12"), "disk12");
        assert_eq!(trim_mount("/"), "/");
        v.removable = true;
        for (n, is) in [("Generic Flash Disk", "USB stick or card"), ("", "USB stick or card"), ("SanDisk Ultra", "SanDisk Ultra")] {
            v.name = n.into();
            assert_eq!(disk_name(&v), is);
        }
    }
}
