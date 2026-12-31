# Scripts and servers

## On a server

The web interface is never open to the network. Forward its port over SSH and open the printed link on your own computer:

```sh
ssh -t -L 7878:127.0.0.1:7878 user@server sudo xfdr ui --no-open --port 7878
```

If 7878 is taken on the server, the program takes the next free port and prints it; forward that one instead.

The Linux build is one static file and needs no libraries. Health data of SATA disks comes from `smartctl`, if smartmontools is installed.

## A search by schedule or over night

```sh
sudo xfdr scan /dev/sdb --deep --quiet --save /mnt/big/sdb.xfdr
xfdr export /mnt/big/sdb.xfdr -o /mnt/big/sdb.csv
sudo xfdr recover /mnt/big/sdb.xfdr -o /mnt/big/rescued --type document,image --yes --quiet
```

`Ctrl+C` stops a search and keeps what was found, in the session file too.

A command asks questions only in a terminal. Into a pipe or a file, with `--json`, `--quiet` or `--limit`, `scan` just prints its list; `recover` asks before saving unless `--yes` is given.

A reader may leave early: `xfdr recover … | head` still saves every file. If the output itself cannot be written, because the disk under `> list.json` is full, the code is 1.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | done |
| 1 | error, or `verify` found a difference |
| 2 | wrong arguments |
| 3 | no rights to read the disk |
| 4 | unsafe destination |
| 130 | interrupted; a stopped `scan` still prints what it found and ends with 0 |

## JSON

`--json` prints one document. An error is printed the same way: `{"error":"not_found","message":"…","ru":"…"}`. The code never changes, `message` is in English and `ru` in Russian. `pattern` is the English sentence with `{}` in place of `args`, for those who translate it; a number among `args` is a size in bytes.

```sh
xfdr scan disk.img --json | jq -r '.entries[] | select(.quality=="excellent") | .dir + "/" + .name'
```

A search has `source`, `size`, `status`, `volumes`, `badRanges`, `log` and `entries`. An entry:

| Field | Meaning |
|---|---|
| `id` | number within this search |
| `dir`, `name` | original path; `dir` is empty for the root |
| `kind`, `state` | `file`, `directory`, `symlink` or `stream` (an NTFS alternate data stream); `deleted`, `recycled`, `lost`, `carved` or `existing` |
| `size` | bytes |
| `times` | `created`, `modified`, `accessed`, `deleted`: milliseconds since 1970 in UTC, absent if unknown |
| `quality`, `intact` | the grade, and the share of the content expected to be whole, in percent |
| `flags` | reasons for the grade |
| `service` | `true` for caches, thumbnails and temporary files of programs |
| `volume` | index in `volumes`; 65535 for files outside of any volume |
| `layout` | where the content lies on the disk |

Lists for people leave service files out and say how many there are; `--service` brings them back. `--json` always has all of them, with the mark. `recover` leaves them out too unless `--service` is given, and tells their number in `leftOut`.

## A session file

`.xfdr` is gzip over JSON lines: a header, then one entry per line. It holds names and places, not the content, so the searched disk or its image is still needed to save files. If the disk has another name now: `xfdr recover night.xfdr --device /dev/sdc -o …`.

## Completions

```sh
xfdr completions bash | sudo tee /etc/bash_completion.d/xfdr
```
