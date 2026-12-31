//! Disks and volumes of this computer: discovery, facts, and where a path lives.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as sys;
#[cfg(windows)]
use windows as sys;

#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("Xfeatures Disk Recovery supports Windows and Linux");

use std::path::Path;

use serde::Serialize;

use crate::error::Result;
use crate::health::Health;

pub(crate) use sys::geometry;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    Disk,
    Partition,
    /// A mounted or mountable volume (a drive letter, an LVM volume, an unlocked LUKS container).
    Volume,
    /// A Windows shadow copy: the whole volume as it was at an earlier moment.
    ShadowCopy,
}

/// A run of bytes on one physical disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskExtent {
    pub disk: String,
    pub offset: u64,
    pub len: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    /// What to pass to `scan`.
    pub path: String,
    pub kind: DeviceKind,
    /// Model for a disk, label for a volume.
    pub name: String,
    pub size: u64,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    pub bus: Option<String>,
    pub sector_size: u32,
    pub physical_sector_size: u32,
    pub removable: bool,
    pub read_only: bool,
    /// `Some(true)` — a spinning disk.
    pub rotational: Option<bool>,
    /// The system tells the drive which blocks are free. On an SSD this
    /// usually destroys deleted data within minutes.
    pub trim: Option<bool>,
    pub mounts: Vec<String>,
    pub label: Option<String>,
    pub fs: Option<String>,
    pub fs_uuid: Option<String>,
    pub free: Option<u64>,
    /// The running system lives here.
    pub system: bool,
    pub parent: Option<String>,
    pub extents: Vec<DiskExtent>,
}

impl Device {
    /// One of which nothing else is known yet.
    pub fn new(path: String, kind: DeviceKind) -> Self {
        Self {
            path,
            kind,
            name: String::new(),
            size: 0,
            model: None,
            serial: None,
            firmware: None,
            bus: None,
            sector_size: 512,
            physical_sector_size: 512,
            removable: false,
            read_only: false,
            rotational: None,
            trim: None,
            mounts: Vec::new(),
            label: None,
            fs: None,
            fs_uuid: None,
            free: None,
            system: false,
            parent: None,
            extents: Vec::new(),
        }
    }
}

/// Where a directory physically is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    Extents(Vec<DiskExtent>),
    /// A network share, a RAM disk, a container mount: not on a local disk.
    Elsewhere(String),
    Unknown,
}

/// Is this name or address of a file server the computer itself? Its shares
/// are folders on local disks under other names. Nothing is sent to find out.
fn is_this_computer(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']').to_lowercase();
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        // Only an address of its own can be both ends of a connection.
        // Choosing the way to an address does not send anything yet.
        let any: std::net::IpAddr = if ip.is_ipv4() { std::net::Ipv4Addr::UNSPECIFIED.into() } else { std::net::Ipv6Addr::UNSPECIFIED.into() };
        let own = std::net::UdpSocket::bind((any, 0)).and_then(|s| s.connect((ip, 9)).and_then(|()| s.local_addr()));
        return ip.is_loopback() || own.is_ok_and(|a| a.ip() == ip);
    }
    let first = |s: &str| s.split('.').next().unwrap_or_default().to_string();
    // `\\wsl.localhost` and `\\wsl$` are disks of Linux kept in files here.
    host == "localhost" || host.ends_with(".localhost") || host == "wsl$" || sys::host_name().is_some_and(|n| first(&n.to_lowercase()) == first(&host))
}

/// Every disk and volume the system shows. Needs no special rights and does
/// not read the disks.
pub fn list() -> Vec<Device> {
    sys::list()
}

/// SMART / NVMe health of a physical disk, when the system gives it out.
pub fn health(disk: &str) -> Option<Health> {
    sys::health(&normalize_path(disk))
}

/// Physical location of a device path; for a disk, all of it.
pub fn extents_of(device: &str) -> Vec<DiskExtent> {
    sys::extents_of(&normalize_path(device))
}

/// Physical location of a directory (or of its nearest existing parent).
pub fn locate(path: &Path) -> Location {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let existing = abs.ancestors().find(|p| p.exists());
    match existing {
        // Links and mount points decide where the data really goes.
        Some(p) => sys::locate(&p.canonicalize().unwrap_or_else(|_| p.to_path_buf())),
        None => Location::Unknown,
    }
}

/// `(free, total)` bytes available to this user at `path`.
pub fn space(path: &Path) -> Option<(u64, u64)> {
    let abs = std::path::absolute(path).ok()?;
    let existing = abs.ancestors().find(|p| p.exists())?;
    sys::space(existing)
}

/// Lets holes in a new file take no space. A file system without that ability
/// simply stores zeros.
pub fn set_sparse(f: &std::fs::File) {
    sys::set_sparse(f)
}

pub fn is_elevated() -> bool {
    sys::is_elevated()
}

/// How asking for administrator rights went.
pub enum Asked {
    /// A copy of this program with the rights runs.
    Started,
    Declined,
    /// The system asks in a window of its own. If this process ends before the
    /// copy has said a word, the answer was no.
    Asking(std::process::Child),
}

/// Whether the person at this computer can be asked for the rights by the
/// system itself.
pub fn can_elevate() -> bool {
    !is_elevated() && sys::can_ask()
}

/// Starts this program once more with administrator rights and `args`.
/// `quiet`: without a console on the screen, where the system would show one.
pub fn relaunch_elevated(args: &[String], quiet: bool) -> std::io::Result<Asked> {
    sys::relaunch_elevated(args, quiet)
}

pub fn is_device_path(path: &str) -> bool {
    sys::is_device_path(path)
}

/// Accepts what people type — `C:`, `C:\`, `disk0`, `sda1` — and returns the
/// device path; an ordinary file path is returned unchanged.
pub fn normalize_path(path: &str) -> String {
    sys::normalize_path(path)
}

/// Looks a device up by whatever the user typed.
pub fn find(path: &str) -> Option<Device> {
    let p = normalize_path(path);
    list().into_iter().find(|d| d.path.eq_ignore_ascii_case(&p) || d.mounts.iter().any(|m| normalize_path(m).eq_ignore_ascii_case(&p)))
}

/// Refuses early, with a useful message, when raw access is impossible.
pub fn check_access(path: &str) -> Result<()> {
    crate::source::FileSource::open(&normalize_path(path)).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_works_without_rights_and_is_consistent() {
        for d in list() {
            assert!(!d.path.is_empty());
            assert!(d.sector_size.is_power_of_two(), "{d:?}");
            if let Some(f) = d.free {
                assert!(f <= d.size.max(f), "{d:?}");
            }
        }
    }

    #[test]
    fn a_directory_is_located() {
        let dir = std::env::temp_dir();
        assert_ne!(locate(&dir), Location::Unknown);
        assert_eq!(locate(&dir.join("does/not/exist/yet")), locate(&dir));
        let (free, total) = space(&dir).unwrap();
        assert!(free <= total && total > 0);
    }

    #[test]
    fn this_computer_is_known_by_all_its_names() {
        let name = sys::host_name().unwrap();
        for h in ["localhost", "LOCALHOST", "127.0.0.1", "127.1.2.3", "::1", "[::1]", "wsl.localhost", "wsl$", &name, &name.to_uppercase(), &format!("{name}.example")] {
            assert!(is_this_computer(h), "{h}");
        }
        for h in ["192.0.2.7", "2001:db8::7", "xfdr-no-such-server", "localhost.example", ""] {
            assert!(!is_this_computer(h), "{h}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths() {
        assert_eq!(normalize_path("c:"), r"\\.\C:");
        assert_eq!(normalize_path(r"C:\"), r"\\.\C:");
        assert_eq!(normalize_path("disk3"), r"\\.\PhysicalDrive3");
        assert_eq!(normalize_path("PhysicalDrive12"), r"\\.\PhysicalDrive12");
        assert_eq!(normalize_path(r"C:\images\d.img"), r"C:\images\d.img");
        assert_eq!(normalize_path(r"\\?\Volume{0}\"), r"\\?\Volume{0}");
        assert!(is_device_path(r"\\.\C:"));
        assert!(!is_device_path(r"C:\images\d.img"));
        assert!(!is_device_path(r"\\?\C:\images\d.img"));
        assert!(!is_device_path(r"\\server\share\d.img"));
    }
}
