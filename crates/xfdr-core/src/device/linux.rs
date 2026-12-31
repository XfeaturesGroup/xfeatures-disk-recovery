//! Linux: everything comes from sysfs, procfs and udev's database — plain
//! text files that any user may read and that no driver has to be asked for.

use std::collections::HashMap;
use std::fs;
use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Asked, Device, DeviceKind, DiskExtent, Location};
use crate::error::Result;
use crate::health::{self, Health};

fn read(p: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn read_num(p: impl AsRef<Path>) -> Option<u64> {
    read(p)?.parse().ok()
}

fn major_minor(dev: u64) -> (u64, u64) {
    (((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff), (dev & 0xff) | ((dev >> 12) & !0xff))
}

/// `/sys/dev/block/8:1` for a block device node.
fn sysfs_of(path: &str) -> Option<PathBuf> {
    let m = fs::metadata(path).ok()?;
    if !m.file_type().is_block_device() {
        return None;
    }
    let (a, b) = major_minor(m.rdev());
    fs::canonicalize(format!("/sys/dev/block/{a}:{b}")).ok()
}

pub fn geometry(file: &File, path: &str) -> Result<(u64, u32)> {
    let mut f = file;
    let len = f.seek(SeekFrom::End(0))?;
    let sector = sysfs_of(path).and_then(|s| {
        let own = s.join("queue/logical_block_size");
        read_num(own).or_else(|| read_num(s.parent()?.join("queue/logical_block_size")))
    });
    Ok((len, sector.unwrap_or(512) as u32))
}

pub fn is_device_path(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.file_type().is_block_device() || m.file_type().is_char_device())
}

pub fn normalize_path(path: &str) -> String {
    let p = path.trim();
    if !p.contains('/') && !p.is_empty() && !Path::new(p).exists() {
        let dev = format!("/dev/{p}");
        if is_device_path(&dev) {
            return dev;
        }
    }
    // A mount point stands for the device mounted there.
    if Path::new(p).is_dir()
        && let Ok(real) = fs::canonicalize(p)
        && let Some(m) = mounts().into_iter().rev().find(|m| Path::new(&m.point) == real)
        && m.source.starts_with("/dev/")
    {
        return m.source;
    }
    // /dev/disk/by-id/… and other links lead to the real node.
    if p.starts_with("/dev/")
        && let Ok(real) = fs::canonicalize(p)
    {
        return real.to_string_lossy().into_owned();
    }
    p.to_string()
}

struct Mount {
    dev: String,
    point: String,
    fs: String,
    source: String,
}

/// mountinfo escapes spaces and backslashes as octal.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let oct = (b[i] == b'\\').then(|| s.get(i + 1..i + 4)).flatten().and_then(|o| u8::from_str_radix(o, 8).ok());
        match oct {
            Some(c) => {
                out.push(c);
                i += 4;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_mountinfo(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let mut a = left.split(' ').skip(2);
            let dev = a.next()?.to_string();
            let point = unescape(a.nth(1)?);
            let mut b = right.split(' ');
            Some(Mount { dev, point, fs: b.next()?.to_string(), source: unescape(b.next()?) })
        })
        .collect()
}

fn mounts() -> Vec<Mount> {
    parse_mountinfo(&fs::read_to_string("/proc/self/mountinfo").unwrap_or_default())
}

fn udev(dev: &str) -> HashMap<String, String> {
    fs::read_to_string(format!("/run/udev/data/b{dev}"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix("E:")?.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
        .collect()
}

/// The kernel and udev call file systems by names of their own.
fn fs_name(s: &str) -> String {
    match s {
        "vfat" | "msdos" => "FAT",
        "exfat" => "exFAT",
        "ntfs" | "ntfs3" => "NTFS",
        "xfs" => "XFS",
        "btrfs" => "Btrfs",
        "f2fs" => "F2FS",
        "hfsplus" => "HFS+",
        "apfs" => "APFS",
        "crypto_LUKS" => "LUKS",
        "LVM2_member" => "LVM",
        "linux_raid_member" => "Linux RAID",
        s => s,
    }
    .into()
}

fn bus(name: &str, sys: &Path) -> Option<String> {
    let real = fs::canonicalize(sys).ok()?.to_string_lossy().into_owned();
    let b = if name.starts_with("nvme") {
        "NVMe"
    } else if name.starts_with("mmcblk") {
        "SD/MMC"
    } else if real.contains("/usb") {
        "USB"
    } else if real.contains("/ata") {
        "SATA"
    } else if real.contains("/virtio") {
        "VirtIO"
    } else if name.starts_with("loop") {
        "Loop"
    } else if name.starts_with("dm-") {
        "Device mapper"
    } else if name.starts_with("md") {
        "Software RAID"
    } else if real.contains("/host") {
        "SCSI"
    } else {
        return None;
    };
    Some(b.to_string())
}

/// The physical disks under a block device, through partitions, LVM, LUKS and
/// software RAID. A stacked device reports the whole of what lies beneath: the
/// mapping inside is not worked out, and overestimating is the safe side.
fn physical(sys: &Path, depth: u32) -> Vec<DiskExtent> {
    let Some(name) = sys.file_name().map(|n| n.to_string_lossy().replace('!', "/")) else { return Vec::new() };
    let len = read_num(sys.join("size")).unwrap_or(0) * 512;
    if depth < 8
        && let Ok(rd) = fs::read_dir(sys.join("slaves"))
    {
        let below: Vec<_> = rd.flatten().filter_map(|e| fs::canonicalize(e.path()).ok()).flat_map(|p| physical(&p, depth + 1)).collect();
        if !below.is_empty() {
            return below;
        }
    }
    if sys.join("partition").exists() {
        let start = read_num(sys.join("start")).unwrap_or(0) * 512;
        let disk = sys.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().replace('!', "/")).unwrap_or_default();
        return vec![DiskExtent { disk: format!("/dev/{disk}"), offset: start, len }];
    }
    vec![DiskExtent { disk: format!("/dev/{name}"), offset: 0, len }]
}

pub fn extents_of(device: &str) -> Vec<DiskExtent> {
    sysfs_of(device).map(|s| physical(&s, 0)).unwrap_or_default()
}

fn describe(name: &str, sys: &Path, kind: DeviceKind, mounts: &[Mount], disk: Option<&Device>) -> Option<Device> {
    let real = fs::canonicalize(sys).ok()?;
    let node = if let Some(dm) = read(sys.join("dm/name")) { format!("/dev/mapper/{dm}") } else { format!("/dev/{}", name.replace('!', "/")) };
    let mut d = Device::new(node, kind);
    d.size = read_num(sys.join("size"))? * 512;
    if d.size == 0 {
        return None;
    }
    let dev = read(sys.join("dev"))?;
    let u = udev(&dev);
    let q = if disk.is_some() { real.parent()?.join("queue") } else { real.join("queue") };
    d.sector_size = read_num(q.join("logical_block_size")).unwrap_or(512) as u32;
    d.physical_sector_size = read_num(q.join("physical_block_size")).unwrap_or(512) as u32;
    d.rotational = read_num(q.join("rotational")).map(|v| v != 0);
    d.trim = read_num(q.join("discard_max_bytes")).map(|v| v != 0);
    d.read_only = read_num(sys.join("ro")) == Some(1);
    d.extents = physical(&real, 0);
    d.label = u.get("ID_FS_LABEL").or_else(|| u.get("ID_PART_ENTRY_NAME")).cloned();
    d.fs = u.get("ID_FS_TYPE").map(|s| fs_name(s));
    d.fs_uuid = u.get("ID_FS_UUID").cloned();
    for m in mounts.iter().filter(|m| m.dev == dev || m.source == d.path) {
        d.fs.get_or_insert_with(|| fs_name(&m.fs));
        if !d.mounts.contains(&m.point) {
            d.mounts.push(m.point.clone());
        }
    }
    d.free = d.mounts.first().and_then(|m| space(Path::new(m))).map(|s| s.0);
    d.system = d.mounts.iter().any(|m| m == "/");
    match disk {
        Some(p) => {
            d.removable = p.removable;
            d.bus = p.bus.clone();
            d.parent = Some(p.path.clone());
            d.name = d.label.clone().unwrap_or_else(|| name.to_string());
        }
        None => {
            d.removable = read_num(sys.join("removable")) == Some(1);
            d.bus = bus(name, sys);
            let vendor = read(sys.join("device/vendor")).filter(|v| v != "ATA" && !v.starts_with("0x"));
            d.model = match (vendor, read(sys.join("device/model"))) {
                (Some(v), Some(m)) => Some(format!("{v} {m}")),
                (v, m) => m.or(v),
            };
            d.serial = read(sys.join("device/serial")).or_else(|| u.get("ID_SERIAL_SHORT").cloned());
            d.firmware = read(sys.join("device/firmware_rev")).or_else(|| read(sys.join("device/rev")));
            d.name = d.model.clone().or_else(|| d.label.clone()).or_else(|| read(sys.join("dm/name"))).unwrap_or_else(|| name.to_string());
        }
    }
    Some(d)
}

pub fn list() -> Vec<Device> {
    let mounts = mounts();
    let mut names: Vec<String> = fs::read_dir("/sys/block").into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        if name.starts_with("ram") || name.starts_with("zram") {
            continue;
        }
        let sys = PathBuf::from("/sys/block").join(&name);
        let kind = if name.starts_with("dm-") { DeviceKind::Volume } else { DeviceKind::Disk };
        let Some(disk) = describe(&name, &sys, kind, &mounts, None) else { continue };
        let mut parts: Vec<(u64, String)> = fs::read_dir(&sys)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((read_num(e.path().join("partition"))?, e.file_name().to_string_lossy().into_owned())))
            .collect();
        parts.sort();
        let at = out.len();
        out.push(disk);
        for (_, p) in parts {
            let part = describe(&p, &sys.join(&p), DeviceKind::Partition, &mounts, out.get(at));
            out.extend(part);
        }
        let system = out[at..].iter().any(|d| d.system);
        out[at].system = system;
    }
    // A root on LVM or LUKS makes the disk beneath it the system disk.
    let below: Vec<String> = out.iter().filter(|d| d.system).flat_map(|d| d.extents.iter().map(|e| e.disk.clone())).collect();
    for d in &mut out {
        d.system |= below.contains(&d.path);
    }
    out
}

/// SMART needs vendor-specific commands. They are left to smartmontools, which
/// knows the quirks of thousands of drives, when it is installed.
pub fn health(disk: &str) -> Option<Health> {
    let out = Command::new("smartctl").args(["--json", "--all", "--nocheck=standby"]).arg(disk).output().ok()?;
    health::from_smartctl(&serde_json::from_slice(&out.stdout).ok()?)
}

pub fn host_name() -> Option<String> {
    read("/proc/sys/kernel/hostname")
}

/// The server in `host:/path`, `user@host:/path` and `//host/share`.
fn server(source: &str) -> Option<&str> {
    let host = match source.strip_prefix("//") {
        Some(s) => s.split('/').next(),
        None => source.split_once(":/").map(|s| s.0),
    }?;
    Some(host.rsplit('@').next().unwrap_or(host)).filter(|s| !s.is_empty())
}

pub fn locate(path: &Path) -> Location {
    beneath(place(path), 0)
}

/// A loop device is a file on another disk: what is written to the one is
/// written to the other.
fn beneath(l: Location, depth: u32) -> Location {
    let Location::Extents(mut all) = l else { return l };
    let files: Vec<_> = all.iter().filter_map(|e| read(format!("/sys/block/{}/loop/backing_file", e.disk.strip_prefix("/dev/")?))).collect();
    for f in files {
        match beneath(if depth < 8 { place(Path::new(&f)) } else { Location::Unknown }, depth + 1) {
            Location::Extents(e) => all.extend(e),
            Location::Elsewhere(_) => {}
            Location::Unknown => return Location::Unknown,
        }
    }
    Location::Extents(all)
}

fn place(path: &Path) -> Location {
    let Ok(m) = fs::metadata(path) else { return Location::Unknown };
    let (a, b) = major_minor(m.dev());
    if let Ok(sys) = fs::canonicalize(format!("/sys/dev/block/{a}:{b}")) {
        return Location::Extents(physical(&sys, 0));
    }
    // Btrfs, network and virtual file systems have an anonymous device number.
    let mounts = mounts();
    let Some(m) = mounts.iter().filter(|m| path.starts_with(&m.point)).max_by_key(|m| m.point.len()) else { return Location::Unknown };
    if m.source.starts_with("/dev/") {
        let mut e = extents_of(&fs::canonicalize(&m.source).unwrap_or_default().to_string_lossy());
        if m.fs == "btrfs" {
            // A multi-device Btrfs: every member counts.
            e.extend(btrfs_members(&m.source));
        }
        return if e.is_empty() { Location::Unknown } else { Location::Extents(e) };
    }
    const REMOTE: &[&str] =
        &["nfs", "nfs4", "cifs", "smb3", "smbfs", "9p", "virtiofs", "tmpfs", "ramfs", "ceph", "glusterfs", "fuse.sshfs", "fuse.rclone", "vboxsf", "vmhgfs", "fuse.vmhgfs-fuse"];
    if REMOTE.contains(&m.fs.as_str()) && !server(&m.source).is_some_and(super::is_this_computer) {
        return Location::Elsewhere(m.fs.clone());
    }
    Location::Unknown
}

fn btrfs_members(source: &str) -> Vec<DiskExtent> {
    let Some(name) = fs::canonicalize(source).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())) else { return Vec::new() };
    let Ok(rd) = fs::read_dir("/sys/fs/btrfs") else { return Vec::new() };
    for e in rd.flatten() {
        let devices: Vec<PathBuf> = fs::read_dir(e.path().join("devices")).into_iter().flatten().flatten().map(|d| d.path()).collect();
        if devices.iter().any(|d| d.file_name().is_some_and(|n| n.to_string_lossy() == name)) {
            return devices.iter().filter_map(|d| fs::canonicalize(d).ok()).flat_map(|d| physical(&d, 0)).collect();
        }
    }
    Vec::new()
}

pub fn space(path: &Path) -> Option<(u64, u64)> {
    let s = rustix::fs::statvfs(path).ok()?;
    Some((s.f_bavail * s.f_frsize, s.f_blocks * s.f_frsize))
}

/// Skipped parts are holes already.
pub fn set_sparse(_: &fs::File) {}

pub fn is_elevated() -> bool {
    rustix::process::geteuid().is_root()
}

fn pkexec() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("pkexec")).find(|p| p.is_file())
}

/// PolicyKit asks in a window, so there must be a desktop to show it on.
pub fn can_ask() -> bool {
    ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty())) && pkexec().is_some()
}

pub fn relaunch_elevated(args: &[String], _: bool) -> io::Result<Asked> {
    let ask = pkexec().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    Command::new(ask).arg(std::env::current_exe()?).args(args).stdin(Stdio::piped()).spawn().map(Asked::Asking)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountinfo_is_parsed() {
        let m = parse_mountinfo("36 35 98:0 /mnt1 /mnt/my\\040disk rw,noatime master:1 - ext3 /dev/root rw\n");
        assert_eq!((m[0].dev.as_str(), m[0].point.as_str(), m[0].fs.as_str(), m[0].source.as_str()), ("98:0", "/mnt/my disk", "ext3", "/dev/root"));
        assert_eq!(unescape("a\\134b\\"), "a\\b\\");
    }

    #[test]
    fn servers_in_mounts() {
        for (s, host) in [("nas:/photos", "nas"), ("//nas/photos", "nas"), ("me@nas:/home/me", "nas"), ("[::1]:/x", "[::1]")] {
            assert_eq!(server(s), Some(host), "{s}");
        }
        for s in ["tmpfs", "C:\\", "none", "//"] {
            assert_eq!(server(s), None, "{s}");
        }
    }

    #[test]
    fn device_numbers() {
        assert_eq!(major_minor(0x801), (8, 1));
        assert_eq!(major_minor(0x10300), (259, 0));
        assert_eq!(major_minor((1 << 20) | 0x0805), (8, 261));
    }
}
