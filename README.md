<h1 align="center"><img src="docs/images/logo.svg" width="44" align="absmiddle" alt=""> Xfeatures Disk Recovery</h1>

<p align="center">
  <b>Finds deleted files on Windows and Linux disks and saves them to another disk.</b><br>
  One file written in Rust, no installation, no internet. The disk it searches is only read.
</p>

<p align="center">
  <img alt="license" src="https://img.shields.io/badge/license-MIT%2FApache--2.0-f4983b?labelColor=0a0a0a">
  <img alt="rust" src="https://img.shields.io/badge/rust-1.93%2B-f4983b?labelColor=0a0a0a">
  <img alt="platform" src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20x86--64-f4983b?labelColor=0a0a0a">
  <img alt="internet" src="https://img.shields.io/badge/internet-not%20used-f4983b?labelColor=0a0a0a">
  <img alt="version" src="https://img.shields.io/badge/version-0.1.0-f4983b?labelColor=0a0a0a">
</p>

<p align="center"><a href="README.ru.md">Русский</a> · <a href="#download">Download</a> · <a href="#safety">Safety</a> · <a href="#no-internet">No internet</a> · <a href="#roadmap">Roadmap</a></p>

---

Xfeatures Disk Recovery searches in two ways: by the records of the file system, where names, folders and dates still exist, and by the content of free space, when the records are gone. What it finds can be viewed before it is saved, and every file says at once whether it is intact. The program opens in a window of its own in 12 languages, works in a terminal and in scripts.

> **The first version.** The tests recover files from images written and emptied by the real drivers of each file system and compare every file by SHA-256. The program has not worked with many different physical disks yet, so for irreplaceable data [make an image](#a-failing-disk) first and search the image. More: [what is tested and what is not](#status).

![What was found, by the time it was deleted](docs/images/files.jpg)

## If you have just lost files

1. **Stop using that disk.** Every new file, download or update may land on the deleted ones. If it is the system disk, shut the computer down and search it from another one.
2. **Do not install or save anything on it**, this program included.
3. If the disk clicks, disappears or reads slowly, [make an image first](#a-failing-disk) and search the image.
4. Search it, mark what you need, save it **to another disk**.

## Highlights

- **By name:** NTFS, FAT12/16/32, exFAT, ext2/3/4, XFS and Btrfs, with folders and dates where the file system still has them.
- **By content:** 56 formats in free space, when no names are left. The end of a file is found by walking its structure, not by cutting it at a fixed size.
- **After a quick format or a lost partition:** old volumes are found by their own structures.
- **From images:** raw, VHD, VHDX, VMDK and QCOW2, read in place.
- **Shows what happened:** files are grouped by when and how they were deleted, so an emptied Recycle Bin or a deleted folder is one line. Caches and other service files are kept out of sight until you ask.
- **Shows files before saving:** photos, video, sound and text open right from the disk.
- **Honest about damage:** for every file it checks who owns its place on the disk now and whether its content makes sense, before you save it.
- **Does not make you wait:** files can be marked and saved while the search is still running, and a longer search keeps the marks.
- **Reports:** SHA-256 of every saved file, a report in HTML and JSON, the list in CSV.
- **12 languages:** English, German, Spanish, French, Italian, Polish, Portuguese, Turkish, Russian, Ukrainian, Chinese and Japanese, in the window, the errors and the reports. The terminal speaks English and Russian so far. The translations have not been read by native speakers yet, corrections are welcome: [how to make one](CONTRIBUTING.md#texts).

## How it works

```mermaid
flowchart LR
    D[(Disk,<br/>read only)] --> N[Records of the file system:<br/>names, folders, dates]
    D --> C[Free space:<br/>56 formats by content]
    N --> Q[Check:<br/>whose place is it now,<br/>does the content<br/>make sense]
    C --> Q
    Q --> L[You mark<br/>what you need]
    L --> G{Where is the folder<br/>for the files?}
    G -->|same place or unclear| X[Refused]
    G -->|another place| W[Written to<br/>a new folder]
    W --> V[Read again,<br/>SHA-256]
```

A search by records takes seconds to minutes. Content is searched in a deep search: it reads all free space and takes as long as reading the disk does. It can be paused or stopped, and what was found stays.

## Download

| File | System | Size | At 100 Mbit/s |
|---|---|---|---|
| `xfdr.exe` | Windows 10 and 11 | about 9 MB | about a second |
| `xfdr` | Linux, no system libraries needed | about 8 MB | about a second |

Both files are in the [releases](https://github.com/XfeaturesGroup/xfeatures-disk-recovery/releases), together with their checksums in `SHA256SUMS`. Do not save them to the disk that lost the data.

**There is nothing to install**, and the program downloads nothing by itself. It needs an ordinary 64-bit processor, Intel or AMD. There are no builds for ARM and macOS yet, but [they will come](#roadmap). Optional on Linux: with `smartmontools` installed the program also shows the health of SATA disks.

## Quickstart

**Windows:** double-click `xfdr.exe`. A window opens and leads through three steps: choose a disk, mark files, recover them. Windows will ask for administrator rights, because only a program with these rights can read a whole disk. The publisher is shown as unknown: the program has no paid signature. For the same reason Windows may first say that it does not know the program (“More info”, then “Run anyway”); compare the file with `SHA256SUMS` of the release if in doubt. USB sticks, memory cards and disk images can be searched without the rights.

The window is drawn by WebView2, a part of Windows 11 and of an updated Windows 10. Without it the program opens in the browser; `xfdr ui --browser` does the same by choice.

**Linux:** the same, after the file is made executable. A window without tabs needs Chrome, Chromium, Edge, Brave or Vivaldi; with another browser the program opens in it as an ordinary page. From a file manager a double click is enough, in a terminal type:

```sh
chmod +x xfdr
./xfdr ui
```

![The first step: which disk did the files disappear from?](docs/images/disks.jpg)

## In a terminal

`xfdr` without anything else asks the same three questions right in the terminal, and answers are numbers, a part of a name or `*.docx`:

```
> xfdr F:

  Found 295 files on F: Holiday, 38.2 MB, 1 damaged

  1  Folder “Contracts”        yesterday, 0:15     23 files   212 KB  Contract Alpha.docx, Contract…
  2  Folder “Trip to Georgia”  December 29, 6:05  224 files  21.9 MB  1 damaged; photos 224
  3  Folder “website”          December 26, 3:02   47 files   367 KB  part0.html, part1.html, part2.…
  4  Single files              November 2           1 file   15.7 MB  backup.zip

  What should be recovered?
  Numbers (1, 3-5) or “all”. A part of a name or *.docx finds files. “open 1” shows what is inside.
  › 1-2

  To recover: 247 files, 22.1 MB. Where to write?

  1  E:\Recovered\December 31  505 GB free  Archive HDD
```

Single commands do one thing and are good for scripts:

```sh
xfdr disks                              # which disks there are and how healthy they are
xfdr scan E:                            # records about files: seconds to minutes
xfdr scan E: --deep --save night.xfdr   # all free space too: as long as reading the disk takes
xfdr show night.xfdr --type image --after 7d
xfdr recover night.xfdr -o F:\rescued --type image
xfdr verify "F:\rescued\Recovered 2026-12-31 14-04-21"
```

On Linux a disk is `/dev/sdb`, a volume is `/dev/sdb1`. `xfdr --help` lists everything, `xfdr tui` opens a full-screen browser of files. The terminal speaks English and Russian (`--lang en`).

| Option | Without it | Purpose |
|---|---|---|
| `--deep` | records only | read all free space too: lost volumes, files without names |
| `--type image,video` | all kinds | only files like these |
| `--after 7d` | any time | deleted or changed within the last week; a date works too: `2026-12-01` |
| `--quality good` | `poor` | not worse than this grade: `excellent`, `good`, `fair`, `poor`, `lost` |
| `--save search.xfdr` | not saved | open this search later without reading the disk again |
| `--arrange type` | `tree` | sort saved files by kind instead of their old folders |
| `--json` | plain text | an answer for other programs |

## A failing disk

```sh
xfdr image /dev/sdb /mnt/big/disk.img            # healthy areas first, bad ones later
xfdr image /dev/sdb /mnt/big/disk.img --resume   # continue after an interruption
xfdr scan /mnt/big/disk.img --deep
```

The window can do it too: “Other ways” next to the disk. Progress is kept in a map file in the format of GNU ddrescue, so either program can continue the copy.

## Safety

**The disk that is searched**

- **Read only.** The disk is opened with read access, and the part of the program that works with it has no function for writing.
- **Repairs nothing.** It does not run `chkdsk` or `fsck`, change partitions, unmount or lock the disk.
- **Does not wear out bad areas.** After several errors it skips the stretch and goes on, and the results show what could not be read.
- **Easy on hard disks.** The files found there are checked one at a time and in order, so that the head moves less.

**The place files are saved to**

- **Never where they come from.** Physical locations are compared, not drive letters. If the folder lies where the search is running, or its place cannot be determined, the program refuses. In a terminal only `--i-know-this-overwrites-deleted-files` lifts this; the window does not have it.
- **Only new files.** Every recovery makes a new folder, and existing files are never replaced.
- **Everything is read again.** Each written file is read back and compared, and the checksums go into the report.

**Good to know**

- **The system writes to its own disk.** Windows and Linux do so all the time, and on Windows the window keeps about 3 MB of its own data there. So a system disk is better searched from another computer.
- **There is no speed limit.** A deep search reads as fast as the disk can. A healthy disk does not mind; [copy a failing one to an image](#a-failing-disk) first.

Details and places in the code: [Safety](docs/SAFETY.md).

## No internet

The program does not need the internet and does not use it. There are no updates, no statistics, no crash reports and no account. The names and the contents of your files stay on your computer.

- **The window shows a page of the program itself** at `127.0.0.1`, an address only this computer can see. It cannot be opened to a network: there is no such option.
- **Other sites cannot reach it.** The link that lets you in works once, and requests from other pages are refused.
- **On Windows all other addresses are closed to the window,** and crash reports of WebView2 do not go to Microsoft.

This was tested: on Windows 11 the program and all processes of its window had connections to `127.0.0.1` only, and on Linux it searches and opens its page where there is no network at all. It is easy to see for yourself: turn the internet off and start it.

In three cases something else uses a network:

- **An ordinary browser.** On Linux the page opens in your browser, on Windows only without WebView2 or with `--browser`. The page loads nothing from outside, but the browser itself lives by its own rules.
- **A network folder.** If you save to one, the files travel over your network.
- **SmartScreen.** Windows may check the downloaded file by itself before the first start.

## What it cannot do

- **SSD with TRIM:** the drive erases deleted blocks by itself, often within minutes. Names may still be found, the content is usually gone. No program can bring it back.
- **Overwritten data** is gone on every kind of disk.
- **BitLocker and LUKS:** unlock the volume in the system first, then search it by its letter or mapper name.
- **ReFS, APFS, HFS+ and F2FS** are recognized, but searched by content only.

More in [What can be recovered](docs/RECOVERY.md).

## Documentation

- [What can be recovered](docs/RECOVERY.md): file systems, formats and grades of files.
- [Safety](docs/SAFETY.md): the rules of reading and writing, the window, the network, and the limits.
- [Scripts and servers](docs/AUTOMATION.md): JSON, exit codes, running without questions.
- [Contributing](CONTRIBUTING.md): building, tests and translations.
- [The name and the logo](TRADEMARKS.md): who is behind the program, and what forks have to change.
- [Changelog](CHANGELOG.md).

## Roadmap

We promise to make:

- **Builds for ARM64:** Linux, including Raspberry Pi with a 64-bit system, and Windows.
- **A build for macOS.**

There are no dates: a build comes out when it passes the same tests as the present ones.

## Status

Version 0.1.0, the first one.

| Tested | Not yet |
|---|---|
| All tests on Windows 11 and Debian 13 | Windows 10 |
| Images of every file system, each file by SHA-256 | Many different physical disks |
| A block device on Debian | The window on a real Linux desktop |
| The window on Windows 11 | The translations, read by native speakers |

## Build

Rust 1.93 or newer. No C compiler is needed.

```sh
cargo build --release
```

The interface is already built into the repository. To change it, see [CONTRIBUTING](CONTRIBUTING.md).

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your choice. The Xfeatures name and logo are not covered by them: [what is allowed](TRADEMARKS.md). Licenses of the libraries inside the program: [THIRD-PARTY.txt](THIRD-PARTY.txt).

---

<p align="center"><sub>Check what you have saved right away: open a few files while the old disk is still at hand.<br>Made by <a href="https://xfeatures.net">XfeaturesGroup</a>.</sub></p>
