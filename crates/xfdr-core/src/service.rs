//! Files nobody comes looking for: caches, temporary files, parts of the
//! system and of programs.
//!
//! A system disk loses thousands of them a day. Listed together with the rest
//! they would bury the one photograph that matters, so the interfaces leave
//! them out and say how many there are. A rule here may only be as bold as
//! that allows: what a person could miss stays in sight, a wallet or a saved
//! game among the files of programs included.

use std::collections::HashMap;

use crate::category::{Category, extension};
use crate::entry::{Entry, Flags, Kind, State};

/// What the folder says about everything inside it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Place {
    /// Of no interest as a whole.
    service: bool,
    /// Where programs are installed.
    programs: bool,
    /// Data of programs, with things of the user here and there.
    apps: bool,
    /// Keeps something of value in spite of its place.
    dear: bool,
    orphan: bool,
    trash: bool,
}

/// Folders of the system, at the root of a volume only: a copy of `Windows`
/// inside somebody's backup is a part of that backup. Names that people give
/// to their own folders too, such as `Temp`, `dev` or `Recovery`, are not here.
const ROOTS: &[&str] = &[
    // Windows
    "/windows/",
    "/$extend/",
    "/system volume information/",
    "/recovery/windowsre/",
    "/boot/",
    "/efi/",
    "/msocache/",
    "/perflogs/",
    "/$windows.~bt/",
    "/$windows.~ws/",
    "/$winreagent/",
    "/$sysreset/",
    "/config.msi/",
    "/windows.old/windows/",
    "/inetpub/logs/",
    // Linux
    "/usr/",
    "/lib/modules/",
    "/lib/firmware/",
    "/lib/x86_64-linux-gnu/",
    "/lib64/",
    "/snap/",
    "/var/cache/",
    "/var/tmp/",
    "/var/log/",
    "/var/run/",
    "/var/spool/",
    "/var/lib/apt/",
    "/var/lib/dpkg/",
    "/var/lib/dnf/",
    "/var/lib/rpm/",
    "/var/lib/pacman/",
    "/var/lib/snapd/",
    "/var/lib/flatpak/",
    "/var/lib/systemd/",
    "/var/lib/containerd/",
    "/var/lib/docker/overlay2/",
];

/// Exceptions from [`ROOTS`]: put there by people.
const OWN: &[&str] = &["/usr/local/", "/usr/home/"];

const PROGRAMS: &[&str] =
    &["/program files/", "/program files (x86)/", "/programdata/", "/windows.old/program files/", "/windows.old/program files (x86)/", "/windows.old/programdata/"];

/// Folders of no interest wherever they are.
const ANYWHERE: &[&str] = &[
    "/appdata/local/temp/",
    "/temporary internet files/",
    "/.thumbnails/",
    "/service worker/",
    "/blob_storage/",
    "/session storage/",
    "/node_modules/",
    "/site-packages/",
    "/__pycache__/",
    "/.cache/",
    "/.npm/",
    "/.gradle/",
    "/.vs/",
    "/.next/",
    "/.nuxt/",
    "/.tox/",
    "/cmakefiles/",
    "/target/debug/",
    "/target/release/",
    "/.cargo/registry/",
    "/.spotlight-v100/",
    "/.fseventsd/",
    "/.temporaryitems/",
    "/.local/share/baloo/",
    "/.local/share/gvfs-metadata/",
    "/trash/info/",
];

/// Folders that programs keep their caches in, by their exact names.
const CACHES: &[&str] = &["cache", "caches", "cache2", "cache_data", "gpucache", "shadercache", "code cache"];

/// Words in a path among the files of programs that mean something was made
/// or kept by the person.
const DEAR: &[&str] = &["save", "wallet", "sticky", "bookmarks", "signatures", "thunderbird", "electrum", "exodus", "bitcoin"];

const TRASHES: &[&str] = &["/$recycle.bin/", "/recycler/", "/recycled/", "/.local/share/trash/", "/.trash/", "/.trash-", "/.trashes/"];

const EXTENSIONS: &[&str] = &[
    "tmp",
    "temp",
    "crdownload",
    "partial",
    "part",
    "opdownload",
    "etl",
    "pf",
    "lck",
    "laccdb",
    "pid",
    "swp",
    "swo",
    "cache",
    "mdmp",
    "hdmp",
    "blf",
    "regtrans-ms",
    "log1",
    "log2",
    "trashinfo",
];

/// Of the system by their kind, yet parts of somebody's project or work.
const KEPT: &[&str] = &["lock", "reg", "torrent", "manifest", "evtx", "evt", "dmp"];

const NAMES: &[&str] =
    &["thumbs.db", "ehthumbs.db", "ehthumbs_vista.db", "desktop.ini", ".ds_store", "pagefile.sys", "hiberfil.sys", "swapfile.sys", "indexervolumeguid", "wpsettings.dat"];

const PREFIXES: &[&str] = &["~$", "._", ".~lock.", "ntuser.dat", "usrclass.dat", "thumbcache_", "iconcache"];

/// Documents that office programs and editors did not save in time.
const UNSAVED: &[&str] = &["asd", "wbk", "xar", "svd", "sv$"];

fn place(dir: &str) -> Place {
    let p = format!("/{}/", dir.to_lowercase());
    let starts = |l: &[&str]| l.iter().any(|r| p.starts_with(r));
    let has = |l: &[&str]| l.iter().any(|r| p.contains(r));
    let apps = p.contains("/appdata/");
    let cache = p.split('/').any(|c| CACHES.contains(&c) || apps && c.contains("cache"));
    Place {
        service: starts(ROOTS) && !starts(OWN) || has(ANYWHERE) || cache,
        programs: starts(PROGRAMS),
        apps,
        dear: has(DEAR),
        orphan: p.starts_with("/$orphans/"),
        trash: has(TRASHES),
    }
}

fn is_service(e: &Entry, at: Place) -> bool {
    // Nothing to give back: links, notes beside a file, empty files.
    if matches!(e.kind, Kind::Symlink | Kind::Stream) || e.kind == Kind::File && e.size == 0 {
        return true;
    }
    let name = e.name.to_lowercase();
    let ext = extension(&name);
    if e.state == State::Carved {
        // The content is all that is known. Of pictures this small there are
        // thousands in every browser cache, and no photographs among them.
        return e.size < 1024
            || e.category == Category::Image && (e.size < 10 * 1024 || ext == "ico")
            || matches!(e.category, Category::Executable | Category::Font | Category::System)
            || matches!(ext, "html" | "htm" | "xml");
    }
    if UNSAVED.contains(&ext) {
        return false;
    }
    if at.service
        || EXTENSIONS.contains(&ext)
        || NAMES.contains(&name.as_str())
        || PREFIXES.iter().any(|p| name.starts_with(p))
        || at.trash && name.starts_with("$i")
        || e.category == Category::System && !KEPT.contains(&ext)
    {
        return true;
    }
    let dear = at.dear || DEAR.iter().any(|w| name.contains(w));
    if at.programs {
        return !dear;
    }
    if at.apps {
        return !(dear
            || e.category == Category::Mail
            || e.category == Category::Document && !matches!(ext, "txt" | "log" | "md" | "csv" | "tsv")
            || matches!(e.category, Category::Image | Category::Video | Category::Audio) && e.size >= 100 * 1024);
    }
    at.orphan && matches!(e.category, Category::Executable | Category::Font)
}

/// Notes on every entry what follows from its name and place.
pub fn mark(entries: &mut [Entry]) {
    // Files of one folder share its name in memory.
    let mut places: HashMap<*const u8, Place> = HashMap::new();
    for e in entries {
        let at = *places.entry(e.dir.as_ptr()).or_insert_with(|| place(&e.dir));
        if at.trash {
            e.flags |= Flags::IN_BIN;
        }
        e.service = is_service(e, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is(path: &str, size: u64, state: State) -> bool {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut v = [Entry::new(name, dir.into(), Kind::File, state)];
        v[0].size = size;
        mark(&mut v);
        v[0].service
    }

    #[test]
    fn what_people_miss_stays_in_sight() {
        for p in [
            "Users/Анна/Desktop/Смета.xlsx",
            "Users/me/Pictures/IMG_4811.jpg",
            "Users/me/Downloads/setup.exe",
            "Users/me/AppData/Roaming/.minecraft/saves/World/level.dat",
            "Users/me/AppData/Roaming/Bitcoin/wallet.dat",
            "Users/me/AppData/Local/Microsoft/Office/UnsavedFiles/Диплом.asd",
            "Users/me/AppData/Local/Microsoft/Outlook/me@example.com.ost",
            "Users/me/AppData/Roaming/Thunderbird/Profiles/x.default/Mail/Local Folders/Inbox",
            "Users/me/AppData/Local/Google/Chrome/User Data/Default/Bookmarks",
            "Users/me/AppData/Local/Packages/WhatsApp/LocalState/shared/transfers/IMG-2026.jpg",
            "Backup/Windows/notes.txt",
            "Temp/photo.jpg",
            "dev/site/logo.png",
            "Recovery/IMG_0001.jpg",
            "FOUND.000/FILE0000.CHK",
            "Program Files (x86)/Old Game/Save/slot1.dat",
            "projects/tool/Cargo.lock",
            "projects/cache.rs",
            "Geocache/map.gpx",
            "Windows.old/Users/me/Documents/plan.docx",
            "projects/shop/.git/objects/ab/cdef",
            "projects/shop/src/target.rs",
            "home/anna/.config/app/settings.json",
            "usr/local/bin/backup.sh",
            "var/lib/mysql/shop/orders.ibd",
            "var/www/site/index.php",
            "$Orphans/folder-12-3/DSC02210.JPG",
            "archive.part01.rar",
        ] {
            assert!(!is(p, 200_000, State::Deleted), "{p}");
        }
    }

    #[test]
    fn litter_is_left_out() {
        for p in [
            "Windows/System32/config/SOFTWARE",
            "Program Files/App/app.dll",
            "Program Files/App/banner.png",
            "ProgramData/Package Cache/x/setup.msi",
            "Users/me/AppData/Local/Temp/~DF12.docx",
            "Users/me/AppData/Local/Google/Chrome/User Data/Default/Cache/Cache_Data/f_0012ab",
            "Users/me/AppData/Local/Google/Chrome/User Data/Default/History-journal",
            "Users/me/AppData/Roaming/Code/logs/20261231/main.log",
            "Users/me/Documents/~$Отчёт.docx",
            "Users/me/Documents/~WRL0003.tmp",
            "Users/me/Pictures/Thumbs.db",
            "Users/me/NTUSER.DAT.LOG1",
            "Users/me/Downloads/film.mkv.crdownload",
            "$RECYCLE.BIN/S-1-5-21-1/$IABC123.jpg",
            "projects/shop/node_modules/react/index.js",
            "projects/tool/target/debug/deps/tool.pdb",
            "home/anna/.cache/thumbnails/large/1.png",
            "usr/share/doc/bash/README",
            "var/log/syslog.2",
            "$Orphans/folder-12-3/kernel32.dll",
        ] {
            assert!(is(p, 200_000, State::Deleted), "{p}");
        }
        assert!(is("Users/me/Documents/empty.txt", 0, State::Deleted));
    }

    #[test]
    fn nameless_files_are_judged_by_kind_and_size() {
        assert!(is("$Carved/gif/gif-2048.gif", 1800, State::Carved));
        assert!(is("$Carved/exe/exe-9.exe", 900_000, State::Carved));
        assert!(!is("$Carved/jpg/2026-12-19 07-12-00.jpg", 2_800_000, State::Carved));
        assert!(!is("$Carved/pdf/Invoice.pdf", 40_000, State::Carved));
    }

    #[test]
    fn a_trash_folder_is_a_bin() {
        let mut v = [
            Entry::new("a.jpg", "home/anna/.local/share/Trash/files".into(), Kind::File, State::Deleted),
            Entry::new("a.jpg", ".Trash-1000/files".into(), Kind::File, State::Deleted),
            Entry::new("a.jpg", "home/anna".into(), Kind::File, State::Deleted),
        ];
        mark(&mut v);
        assert_eq!([0, 1, 2].map(|i| v[i].flags.has(Flags::IN_BIN)), [true, true, false]);
    }
}
