//! The rule that matters most: nothing is written where files are being
//! recovered from.
//!
//! Every byte this program writes goes through [`check`] first. Recovering a
//! file onto the disk it was deleted from overwrites other deleted files,
//! often the very ones still in the queue.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::device::{self, DiskExtent, Location};
use crate::error::{Error, Result};
use crate::source::Media;
use crate::text;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    /// Another disk, a network folder, or a part of the disk that is not scanned.
    Safe,
    /// The folder lies on the scanned disk or volume.
    SameSource,
    /// The system does not say where the folder is, so the worst is assumed.
    Unknown,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Destination {
    pub path: PathBuf,
    pub verdict: Verdict,
    /// On the same physical disk, though in another partition: safe, but the
    /// disk is one and may fail as one.
    pub same_disk: bool,
    pub free: Option<u64>,
    pub total: Option<u64>,
}

impl Destination {
    pub fn is_safe(&self) -> bool {
        self.verdict == Verdict::Safe
    }
}

fn overlap(a: &[DiskExtent], b: &[DiskExtent]) -> bool {
    a.iter().any(|x| b.iter().any(|y| x.disk.eq_ignore_ascii_case(&y.disk) && x.offset < y.offset.saturating_add(y.len) && y.offset < x.offset.saturating_add(x.len)))
}

/// Judges a folder as the place for files recovered from `media`. The folder
/// need not exist yet: then its nearest existing parent decides.
pub fn check(media: &Media, path: &Path) -> Destination {
    let source = if media.is_device() { Some(device::extents_of(media.label())) } else { None };
    judge(source.as_deref(), path)
}

/// `source`: physical extents of the scanned device; `None` for an image file,
/// which nothing that is created anew can damage.
fn judge(source: Option<&[DiskExtent]>, path: &Path) -> Destination {
    let space = device::space(path);
    let (verdict, same_disk) = match source {
        _ if is_system_place(path) => (Verdict::Unknown, false),
        None => (Verdict::Safe, false),
        // A device whose own place is unknown cannot be compared with anything
        // on a local disk.
        Some(s) => match device::locate(path) {
            Location::Elsewhere(_) => (Verdict::Safe, false),
            Location::Unknown => (Verdict::Unknown, false),
            Location::Extents(_) if s.is_empty() => (Verdict::Unknown, false),
            Location::Extents(d) if d.is_empty() => (Verdict::Unknown, false),
            Location::Extents(d) if overlap(s, &d) => (Verdict::SameSource, true),
            Location::Extents(d) => (Verdict::Safe, d.iter().any(|x| s.iter().any(|y| x.disk.eq_ignore_ascii_case(&y.disk)))),
        },
    };
    Destination { path: std::path::absolute(path).unwrap_or_else(|_| path.into()), verdict, same_disk, free: space.map(|s| s.0), total: space.map(|s| s.1) }
}

/// [`check`] as a gate. `force` is the user's explicit "I know": it is offered
/// on the command line only, never by the web interface.
pub fn require(media: &Media, path: &Path, force: bool) -> Result<Destination> {
    if is_system_place(path) {
        return Err(Error::UnsafeDestination(text!(
            "{} belongs to the system: devices are kept there, not files. Choose an ordinary folder.",
            "{} принадлежит системе: там устройства, а не файлы. Выберите обычную папку.",
            path.display()
        )));
    }
    let d = check(media, path);
    match d.verdict {
        Verdict::Safe => Ok(d),
        _ if force => Ok(d),
        Verdict::SameSource => Err(Error::UnsafeDestination(text!(
            "{} is on the very disk the files disappeared from. Writing there would destroy them for good. Choose a folder on another disk.",
            "{} лежит на том самом диске, с которого пропали файлы. Запись туда сотрёт их навсегда. Выберите папку на другом диске.",
            path.display()
        ))),
        Verdict::Unknown => Err(Error::UnsafeDestination(text!(
            "It is not clear which disk {} is on: writing there may destroy deleted files. Choose a folder on another disk.",
            "Непонятно, на каком диске {}: запись туда может стереть удалённые файлы. Выберите папку на другом диске.",
            path.display()
        ))),
    }
}

/// Where Linux keeps devices and its own state. A mistyped disk name there
/// would quietly become a file in memory.
fn is_system_place(path: &Path) -> bool {
    if cfg!(windows) {
        return false;
    }
    // The nearest existing folder, with links resolved.
    let full = std::path::absolute(path).unwrap_or_else(|_| path.into());
    let real = full.ancestors().find_map(|p| p.canonicalize().ok()).unwrap_or_else(|| full.clone());
    [&full, &real].iter().any(|p| ["/dev", "/proc", "/sys"].iter().any(|d| p.starts_with(d)) && !p.starts_with("/dev/shm"))
}

/// The folder a new file goes to: checked, made if missing, and checked again
/// now that its real place is certain.
pub fn folder_for(media: &Media, file: &Path, force: bool) -> Result<Destination> {
    let dir = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let d = require(media, dir, force)?;
    if dir.exists() {
        return Ok(d);
    }
    std::fs::create_dir_all(dir)?;
    crate::recover::owner::give(dir);
    require(media, dir, force).inspect_err(|_| {
        let _ = std::fs::remove_dir(dir);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn system_places_are_refused_even_by_force() {
        let m = Media::from_bytes(vec![1; 512]);
        for p in ["/dev", "/dev/sdz", "/dev/new/folder", "/proc/1", "/sys", "/tmp/../dev"] {
            assert!(matches!(require(&m, Path::new(p), true), Err(Error::UnsafeDestination(_))), "{p}");
            assert!(!check(&m, Path::new(p)).is_safe(), "{p}");
        }
        for p in ["/tmp", "/device", "/dev/shm"] {
            assert!(check(&m, Path::new(p)).is_safe(), "{p}");
        }
    }

    /// One folder may be written in many ways; none of them may look like
    /// another disk.
    #[cfg(windows)]
    #[test]
    fn a_device_path_does_not_deceive() {
        let dir = std::env::temp_dir();
        let Location::Extents(own) = device::locate(&dir) else { return };
        let plain = dir.display().to_string();
        for p in [format!(r"\\.\{plain}"), format!(r"\\?\{plain}"), format!("//./{}", plain.replace('\\', "/")), plain.replace('\\', "/"), plain.to_uppercase()] {
            for p in [p.clone(), format!("{p}/not/there/yet")] {
                let d = judge(Some(&own), Path::new(&p));
                assert!(!d.is_safe(), "{p}: {d:?}");
            }
        }
    }

    fn x(disk: &str, offset: u64, len: u64) -> DiskExtent {
        DiskExtent { disk: disk.into(), offset, len }
    }

    #[test]
    fn overlap_is_by_place_not_by_name() {
        let disk0 = [x("disk0", 0, 1000)];
        assert!(overlap(&disk0, &[x("DISK0", 100, 10)]));
        assert!(!overlap(&disk0, &[x("disk1", 100, 10)]));
        assert!(!overlap(&[x("disk0", 0, 100)], &[x("disk0", 100, 10)]));
        assert!(overlap(&[x("a", 0, 10), x("b", 0, u64::MAX)], &[x("b", 5, u64::MAX)]));
    }

    #[test]
    fn the_folder_of_a_scanned_volume_is_refused() {
        let dir = std::env::temp_dir();
        let Location::Extents(own) = device::locate(&dir) else { return };
        assert_eq!(judge(Some(&own), &dir).verdict, Verdict::SameSource);
        assert_eq!(judge(Some(&own), &dir.join("not/there/yet")).verdict, Verdict::SameSource);
        // The whole disk under that volume counts just as well.
        let disk = [x(&own[0].disk, 0, u64::MAX)];
        assert_eq!(judge(Some(&disk), &dir).verdict, Verdict::SameSource);
        // Another place is fine, a source without a place is not.
        assert_eq!(judge(Some(&[x("another disk", 0, u64::MAX)]), &dir).verdict, Verdict::Safe);
        assert_eq!(judge(Some(&[]), &dir).verdict, Verdict::Unknown);
        assert_eq!(judge(None, &dir).verdict, Verdict::Safe);
    }
}
