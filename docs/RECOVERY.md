# What can be recovered

Deleting a file rarely erases it. The file system marks its space as free and forgets some of the facts about it. What is left depends on the file system and on what has been written since.

## By file system

| File system | Names and folders | Dates | Content | Limits |
|---|---|---|---|---|
| NTFS | yes | yes, the time of deletion too if the change journal has it | exact, compressed files too | a record of the file table is reused by a new file sooner or later |
| exFAT | yes | yes | exact | |
| FAT12/16/32 | yes; the first letter of a short name may be lost | yes | the chain of clusters is erased, so the rest is taken from the free clusters that follow | a fragmented file may come out wrong and is graded lower |
| ext3, ext4 | while the journal remembers them | yes | exact from the journal | the journal is small: on a busy disk it holds minutes to hours |
| ext2 | no | yes | yes | there is no journal, so nothing is left of the names |
| XFS | from the log and freed directory entries | from the log | exact | |
| Btrfs | from old trees that are not overwritten yet | yes | exact, zlib, LZO and zstd too | |

The Recycle Bin of Windows is read as well: files come back under their old names and folders, also after the bin was emptied.

## When and how files were deleted

What is found is laid out by events: a folder that was deleted, a bin that was emptied, files that went one after another. The time comes from the file system, so it is there on NTFS, ext3, ext4, XFS and Btrfs as far as their records reach. FAT and exFAT do not keep it; there everything is laid out by folders.

Caches, thumbnails and temporary files of programs are found too, but stay out of sight until asked for: on a system disk there are often more of them than of everything else.

## Quick and deep search

- **Quick** reads the structures of the file systems. It takes seconds to minutes and finds what still has a name.
- **Deep** (`--deep`) also reads all free space: lost volumes, structures of a file system that was formatted over, and files without names by their content. It takes as long as reading the disk.
- **By content only** (`--carve`) ignores file systems. Use it when they are damaged beyond use.

A file found by content has no name of its own. It gets the title or the date taken from inside, if there is one, or its type and offset on the disk. A fragmented file cannot be put together this way.

`xfdr formats` lists the 56 formats.

## Grades

| Grade | Meaning |
|---|---|
| excellent | the content was checked and makes sense, or the file is kept in the metadata |
| good | nobody uses its blocks, but the format cannot be checked |
| fair | most of it survives, or its layout is a guess |
| poor | only some pieces survive |
| lost | nothing is left but the name; shown only with `--quality lost` |

The window and the terminal say it in plain words: intact, doubtful, or how many percent are left, and why. The names above are for `--quality` and JSON. A grade is an estimate: open the saved files that matter and look at them.

## When there is little hope

- **SSD and NVMe with TRIM.** The drive erases deleted blocks on its own. `xfdr disks` shows whether TRIM is on. USB adapters and some RAID controllers do not pass TRIM through, so a search there still makes sense.
- **A full format in Windows** writes zeros over the whole volume.
- **Encrypted volumes** look like noise until they are unlocked.
- **Disks with physical damage.** Stop, and give irreplaceable data to a laboratory: every hour of work makes a scratched disk worse.
