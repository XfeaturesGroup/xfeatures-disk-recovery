//! Where files may be saved, and what the folder for them is called.

use std::path::{Path, PathBuf};

use xfdr_core::control::now_ms;
use xfdr_core::device::{self, Device, DeviceKind};
use xfdr_core::recover::{owner, sanitize};

use crate::lang::tr;
use crate::words;

/// A disk or folder where files may be saved.
pub struct Spot {
    /// New folders are made in it.
    pub base: PathBuf,
    pub mount: PathBuf,
    pub label: String,
    /// The disk it is on, as its maker calls it.
    pub disk: String,
    pub removable: bool,
}

pub fn spots() -> Vec<Spot> {
    let hidden = |m: &str| ["/boot", "/snap", "/var/lib", "/sys", "/proc", "/run/user", "/mnt/wslg", "[SWAP]"].iter().any(|p| m.starts_with(p));
    let list = device::list();
    let disk_of = |d: &Device| {
        let is = |x: &&Device| x.path == d.path || d.parent.as_ref() == Some(&x.path) || d.extents.first().is_some_and(|e| e.disk.eq_ignore_ascii_case(&x.path));
        list.iter().filter(|x| x.kind == DeviceKind::Disk).find(is)
    };
    let mut v: Vec<Spot> = Vec::new();
    let home = owner::home();
    for d in list.iter().filter(|d| !d.read_only) {
        // One disk may be seen in many folders; the one nearest to the files
        // of the person will do, or else the shortest.
        let near = |m: &&String| (home.as_ref().is_some_and(|h| h.starts_with(m)), std::cmp::Reverse(m.len()));
        if let Some(m) = d.mounts.iter().filter(|m| !hidden(m)).max_by_key(near) {
            let mount = PathBuf::from(m);
            if !v.iter().any(|x| x.mount == mount) {
                let disk = disk_of(d);
                v.push(Spot {
                    base: mount.clone(),
                    mount,
                    label: d.label.clone().unwrap_or_default(),
                    disk: disk.map(|d| d.name.clone()).unwrap_or_default(),
                    removable: d.removable || disk.is_some_and(|d| d.removable),
                });
            }
        }
    }
    if cfg!(unix) && !v.iter().any(|x| x.mount == Path::new("/")) {
        v.push(Spot { base: "/".into(), mount: "/".into(), label: String::new(), disk: String::new(), removable: false });
    }
    // On the disk with the home folder everybody looks for their files there.
    if let Some(h) = home
        && let Some(x) = v.iter_mut().filter(|x| h.starts_with(&x.mount)).max_by_key(|x| x.mount.as_os_str().len())
    {
        x.base = h;
    }
    v
}

/// A folder of its own for one recovery: named after what is saved, or else
/// after the day.
pub fn folder(base: &Path, what: Option<&str>) -> PathBuf {
    let name = what.map(|s| sanitize(s.trim(), true)).filter(|s| s.chars().any(char::is_alphanumeric)).unwrap_or_else(|| words::date(now_ms()));
    base.join(tr("Recovered", "Спасённое")).join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_have_plain_names() {
        let b = Path::new("base");
        assert_eq!(folder(b, Some("Trip to Georgia")), b.join("Recovered").join("Trip to Georgia"));
        assert_eq!(folder(b, Some("a/b: c?")), b.join("Recovered").join("a_b_ c_"));
        assert_eq!(folder(b, Some(" . ")), folder(b, None));
    }

    #[test]
    fn there_is_somewhere_to_save() {
        assert!(spots().iter().all(|s| s.base.is_absolute()), "every place is a full path");
    }
}
