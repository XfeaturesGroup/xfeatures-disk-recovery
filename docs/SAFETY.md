# Safety

A recovery program can do the damage it is meant to undo: one file saved to the wrong place overwrites the files still waiting. These are the rules it is built on, and where to find them in the code.

## Reading

- **No way to write.** `BlockSource` ([source/mod.rs](../crates/xfdr-core/src/source/mod.rs)) is the only way to a disk, and it has no write method. Devices are opened with read access only.
- **Nothing is locked, unmounted or repaired.** The program does not run `chkdsk` or `fsck` and does not change partition tables.
- **Bad sectors** are read around. After repeated errors the step grows, so that a dying disk is not worn out. The unread places are shown in the results.
- **Damaged structures** end in an error, never in a crash of the search: sizes and links read from a disk are checked, loops end, and a fault in one parser does not stop the others.

## Writing

- **Only to another disk.** Before anything is saved, [guard.rs](../crates/xfdr-core/src/guard.rs) asks the system which physical disk and which bytes of it hold the folder, and compares them with the searched area. Another partition of the same disk is allowed with a remark: it is safe for the deleted files, but both copies then depend on one disk.
- **Other names of the same disk are seen through:** links, mount points, `\\.\C:\`, and on Linux disks that are files (loop devices), LVM, LUKS and RAID.
- **If the place cannot be determined, the answer is no.** This also concerns network shares of this very computer, folders of WSL and mounted VHD files: they lie on a local disk, but the system does not say on which one.
- **Only new files.** Every recovery makes a new folder. An existing file is never replaced.
- **Everything is read again.** After writing, each file is read back and compared; the checksums go into the report.
- **No settings file.** The program writes only what you ask it to. The language, the colours and the paths of saved searches are kept by the browser, or by the window in `%LOCALAPPDATA%\Xfeatures Disk Recovery` (about 3 MB, on the system disk). To leave nothing on that disk, search it from another computer.
- **A device is never a destination** for an image, and neither is anything in `/dev`, `/proc` or `/sys`.
- `--i-know-this-overwrites-deleted-files` switches the comparison of disks off for `recover` and `image`. It exists for the rare case of a single disk whose lost files no longer matter. The window does not offer it.

## The window and the page

The window shows a page that a small server inside the program gives out; `--browser` shows the same page in a browser.

- The program asks the system for administrator rights itself. The part that gets them reads the disks; the window stays with the part without them, unless you start the whole program as administrator.
- The window opens nothing but this page: other addresses are blocked.
- Windows loads libraries for the program from its system folder only, so a file planted beside `xfdr.exe` in Downloads does not get its rights.
- If WebView2 crashes, the search goes on and the window comes back by itself. The crash report is not sent to Microsoft, and the copy of memory it leaves on the disk is deleted.
- The server listens on `127.0.0.1` only. There is no option to open it to a network.
- The link in the terminal works once. The key it gives goes with every request in a header, so other sites open in the browser cannot use it.
- Requests with a foreign `Host` or `Origin` are refused, which stops DNS rebinding.
- Found files are shown as pictures, sound or text. A recovered web page never runs its scripts.
- It has the rights of the program. While it runs as administrator, anybody who sits at this account can read the disks through it. Close it when you are done.

## The network

The program makes no connections to other computers: no updates, no statistics, no crash reports. The page talks to the program on the same computer and to nothing else.

- **In the code.** The HTTP library is built with its server half only. The one outgoing connection goes to `127.0.0.1`, from the part without administrator rights to the part with them ([rights.rs](../crates/xfdr/src/web/rights.rs)).
- **In the window on Windows.** WebView2 gets no names resolved except `127.0.0.1`, uses no proxy, and its background requests, updates, SmartScreen and crash reports are off ([window.rs](../crates/xfdr/src/web/window.rs)).
- **In the page.** Its content security policy allows only addresses of the program itself.
- **Tested.** On Windows 11 the program and all processes of its window had connections to `127.0.0.1` only. On Linux the search and the page work in a network namespace without a network.

What is outside the program: an ordinary browser that shows the page may use the internet for its own purposes, files saved to a network folder travel over that network, and Windows may check a downloaded program with SmartScreen before its first start.

## What this does not protect from

- **The system itself.** Windows and Linux keep writing to the disk they run from. Search a system disk from another computer or a bootable USB stick.
- **Mounting.** Some systems write to a disk as soon as it is connected. For evidence or irreplaceable data use a hardware write blocker, or make an image first.
- **Reading is not free for a dying disk.** Copy it with `xfdr image` and search the copy.
