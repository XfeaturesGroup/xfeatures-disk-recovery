//! Windows: device control codes that need no rights and change nothing.
//!
//! Devices are queried through handles opened with **zero** access rights —
//! enough for the "get" control codes used here and for nothing else.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetVolumeInformationW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, GetVolumePathNamesForVolumeNameW, OPEN_EXISTING, QueryDosDeviceW,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use super::{Asked, Device, DeviceKind, DiskExtent, Location};
use crate::bytes::{cstr, guid_le, le16, le32, le64, slice, u8_at};
use crate::error::{Error, Result};
use crate::health::{self, Health};
use crate::text;

const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const IOCTL_STORAGE_PREDICT_FAILURE: u32 = 0x002D_1100;
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
/// Lets a volume handle read the last sectors, which lie past the end of the
/// file system (the backup boot sector is there). Affects this handle only.
const FSCTL_ALLOW_EXTENDED_DASD_IO: u32 = 0x0009_0083;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

fn from_wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

struct Query(HANDLE);

impl Query {
    /// Zero access rights: attributes only, neither reading nor writing.
    fn open(path: &str) -> Option<Self> {
        let w = wide(path.trim_end_matches('\\'));
        // SAFETY: `w` is a NUL-terminated string that outlives the call; the
        // optional pointers are null, which the API documents as valid.
        let h = unsafe { CreateFileW(w.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, null(), OPEN_EXISTING, 0, null_mut()) };
        (h != INVALID_HANDLE_VALUE).then_some(Self(h))
    }

    fn get(&self, code: u32, input: &[u8], cap: usize) -> Option<Vec<u8>> {
        ioctl(self.0, code, input, cap).ok()
    }

    fn property(&self, id: u32, cap: usize) -> Option<Vec<u8>> {
        let mut q = [0u8; 12];
        q[..4].copy_from_slice(&id.to_le_bytes());
        self.get(IOCTL_STORAGE_QUERY_PROPERTY, &q, cap)
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful CreateFileW and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Runs a "get" control code and returns the bytes it produced.
fn ioctl(h: HANDLE, code: u32, input: &[u8], cap: usize) -> io::Result<Vec<u8>> {
    // u64 elements: the structures returned need 8-byte alignment.
    let mut out = vec![0u64; cap.div_ceil(8)];
    let mut got = 0u32;
    // SAFETY: both buffers are valid for the lengths passed, `got` outlives
    // the call, and no OVERLAPPED is given because the handle is synchronous.
    let ok = unsafe {
        DeviceIoControl(
            h,
            code,
            if input.is_empty() { null() } else { input.as_ptr().cast() },
            input.len() as u32,
            if cap == 0 { null_mut() } else { out.as_mut_ptr().cast() },
            (out.len() * 8) as u32,
            &mut got,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut v: Vec<u8> = out.iter().flat_map(|x| x.to_ne_bytes()).collect();
    v.truncate(got as usize);
    Ok(v)
}

pub fn geometry(file: &File, path: &str) -> Result<(u64, u32)> {
    let h = file.as_raw_handle() as HANDLE;
    let _ = ioctl(h, FSCTL_ALLOW_EXTENDED_DASD_IO, &[], 0);
    let geo = ioctl(h, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256).ok();
    let sector = geo.as_ref().and_then(|g| le32(g, 20)).unwrap_or(512);
    // A volume's own length; the geometry call would report the whole disk.
    let len = ioctl(h, IOCTL_DISK_GET_LENGTH_INFO, &[], 8).ok().and_then(|b| le64(&b, 0));
    let len = len.or_else(|| {
        let disk = path.to_ascii_lowercase().contains("physicaldrive");
        if disk { geo.as_ref().and_then(|g| le64(g, 24)) } else { volume_extents(path).map(|e| e.iter().map(|x| x.len).sum()) }
    });
    match len {
        Some(l) if l > 0 => Ok((l, sector)),
        _ => Err(Error::Unsupported(text!(
            "The system does not tell the size of {}. Is there a disk in the drive?",
            "Система не сообщает размер {}. Вставлен ли в привод диск?",
            path
        ))),
    }
}

pub fn is_device_path(path: &str) -> bool {
    let l = path.to_ascii_lowercase();
    if let Some(rest) = l.strip_prefix(r"\\.\") {
        return !rest.is_empty();
    }
    match l.strip_prefix(r"\\?\") {
        Some(r) => r.strip_prefix("volume{").is_some_and(|v| !v.trim_end_matches('\\').contains('\\')) || r.starts_with(r"globalroot\device\"),
        None => false,
    }
}

pub fn normalize_path(path: &str) -> String {
    let p = path.trim();
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && p[2..].chars().all(|c| c == '\\' || c == '/') {
        return format!(r"\\.\{}:", (b[0] as char).to_ascii_uppercase());
    }
    let l = p.to_ascii_lowercase();
    for prefix in ["physicaldrive", "disk"] {
        if let Some(n) = l.strip_prefix(prefix).and_then(|n| n.parse::<u32>().ok()) {
            return format!(r"\\.\PhysicalDrive{n}");
        }
    }
    if is_device_path(p) { p.trim_end_matches('\\').to_string() } else { p.to_string() }
}

fn bus_name(b: u32) -> &'static str {
    match b {
        1 => "SCSI",
        2 => "ATAPI",
        3 => "ATA",
        4 => "FireWire",
        6 => "Fibre Channel",
        7 => "USB",
        8 => "RAID",
        9 => "iSCSI",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        14 | 15 => "Virtual",
        16 => "Storage Spaces",
        17 => "NVMe",
        19 => "UFS",
        _ => "Unknown",
    }
}

fn disk(n: u32) -> Option<Device> {
    let path = format!(r"\\.\PhysicalDrive{n}");
    let q = Query::open(&path)?;
    let geo = q.get(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256)?;
    let mut d = Device::new(path.clone(), DeviceKind::Disk);
    d.sector_size = le32(&geo, 20).filter(|s| s.is_power_of_two()).unwrap_or(512);
    d.size = le64(&geo, 24)?;
    if let Some(p) = q.property(0, 4096) {
        let text = |field: usize| {
            let o = le32(&p, field).unwrap_or(0) as usize;
            Some(cstr(p.get(o..)?)).filter(|s| o > 0 && !s.is_empty())
        };
        let product = text(16);
        d.model = match (text(12), product) {
            (Some(v), Some(p)) if !p.starts_with(&v) => Some(format!("{v} {p}")),
            (v, p) => p.or(v),
        };
        d.firmware = text(20);
        d.serial = text(24);
        d.removable = u8_at(&p, 10) == Some(1);
        d.bus = le32(&p, 28).map(|b| bus_name(b).to_string());
    }
    d.physical_sector_size = q.property(6, 64).and_then(|p| le32(&p, 20)).filter(|&s| s >= 512).unwrap_or(d.sector_size);
    d.rotational = q.property(7, 64).and_then(|p| u8_at(&p, 8)).map(|v| v != 0);
    d.trim = q.property(8, 64).and_then(|p| u8_at(&p, 8)).map(|v| v != 0);
    d.name = d.model.clone().unwrap_or_else(|| format!("Disk {n}"));
    d.extents = vec![DiskExtent { disk: path, offset: 0, len: d.size }];
    Some(d)
}

fn volume_extents(path: &str) -> Option<Vec<DiskExtent>> {
    let q = Query::open(path)?;
    let b = q.get(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], 8 + 24 * 128)?;
    let n = le32(&b, 0)? as usize;
    (0..n)
        .map(|i| {
            let e = slice(&b, 8 + i * 24, 24)?;
            Some(DiskExtent { disk: format!(r"\\.\PhysicalDrive{}", le32(e, 0)?), offset: le64(e, 8)?, len: le64(e, 16)? })
        })
        .collect()
}

pub fn extents_of(device: &str) -> Vec<DiskExtent> {
    if device.to_ascii_lowercase().contains("physicaldrive") {
        let size = Query::open(device).and_then(|q| q.get(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256)).and_then(|g| le64(&g, 24));
        return vec![DiskExtent { disk: canonical_disk(device), offset: 0, len: size.unwrap_or(u64::MAX) }];
    }
    if let Some(e) = volume_extents(device) {
        return e;
    }
    // A shadow copy has no extents of its own: its data lives on the volume
    // it was taken from, which Windows does not name here. Every fixed disk
    // is treated as the source, so no unsafe destination slips through.
    if device.to_ascii_lowercase().contains("shadowcopy") {
        return volumes().into_iter().filter(|v| !v.removable).flat_map(|v| v.extents).collect();
    }
    Vec::new()
}

fn canonical_disk(path: &str) -> String {
    let n: String = path.chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
    format!(r"\\.\PhysicalDrive{n}")
}

fn volumes() -> Vec<Device> {
    let mut out = Vec::new();
    let mut name = [0u16; 260];
    // SAFETY: the buffer is valid for the length passed.
    let find = unsafe { FindFirstVolumeW(name.as_mut_ptr(), name.len() as u32) };
    if find == INVALID_HANDLE_VALUE {
        return out;
    }
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()).to_ascii_uppercase();
    loop {
        if let Some(v) = volume(&from_wide(&name), &system) {
            out.push(v);
        }
        // SAFETY: `find` is a live search handle and the buffer is valid.
        if unsafe { FindNextVolumeW(find, name.as_mut_ptr(), name.len() as u32) } == 0 {
            break;
        }
    }
    // SAFETY: `find` came from FindFirstVolumeW and is closed once.
    unsafe { FindVolumeClose(find) };
    out
}

fn mount_points(guid_path: &str) -> Vec<String> {
    let w = wide(guid_path);
    let mut buf = vec![0u16; 4096];
    let mut n = 0u32;
    // SAFETY: `w` is NUL-terminated, `buf` is valid for the length passed.
    if unsafe { GetVolumePathNamesForVolumeNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, &mut n) } == 0 {
        return Vec::new();
    }
    buf.split(|&c| c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

fn volume(guid_path: &str, system: &str) -> Option<Device> {
    let w = wide(guid_path);
    // SAFETY: `w` is NUL-terminated.
    let ty = unsafe { GetDriveTypeW(w.as_ptr()) };
    if !matches!(ty, DRIVE_REMOVABLE | DRIVE_FIXED | DRIVE_RAMDISK) {
        return None;
    }
    let mounts = mount_points(guid_path);
    let letter = mounts.iter().find(|m| m.len() == 3).map(|m| m[..2].to_ascii_uppercase());
    let path = match &letter {
        Some(l) => format!(r"\\.\{l}"),
        None => guid_path.trim_end_matches('\\').to_string(),
    };
    let mut d = Device::new(path, DeviceKind::Volume);
    d.removable = ty == DRIVE_REMOVABLE;
    d.system = letter.as_deref() == Some(system);
    d.extents = volume_extents(guid_path).unwrap_or_default();
    d.size = d.extents.iter().map(|e| e.len).sum();

    let (mut label, mut fs) = ([0u16; 261], [0u16; 261]);
    let (mut serial, mut max, mut flags) = (0u32, 0u32, 0u32);
    // SAFETY: every pointer is valid for the length passed alongside it.
    let ok = unsafe { GetVolumeInformationW(w.as_ptr(), label.as_mut_ptr(), label.len() as u32, &mut serial, &mut max, &mut flags, fs.as_mut_ptr(), fs.len() as u32) };
    if ok != 0 {
        d.label = Some(from_wide(&label)).filter(|s| !s.is_empty());
        d.fs = Some(from_wide(&fs)).filter(|s| !s.is_empty());
        d.fs_uuid = Some(format!("{:04X}-{:04X}", serial >> 16, serial & 0xffff));
        d.read_only = flags & 0x0008_0000 != 0;
        if let Some((free, total)) = space(Path::new(guid_path)) {
            d.free = Some(free);
            if d.size == 0 {
                d.size = total;
            }
        }
    }
    if let Some(q) = Query::open(guid_path) {
        d.sector_size = q.get(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256).and_then(|g| le32(&g, 20)).filter(|s| s.is_power_of_two()).unwrap_or(512);
        d.trim = q.property(8, 64).and_then(|p| u8_at(&p, 8)).map(|v| v != 0);
        d.rotational = q.property(7, 64).and_then(|p| u8_at(&p, 8)).map(|v| v != 0);
    }
    d.parent = d.extents.first().map(|e| e.disk.clone());
    d.name = d.label.clone().or(letter).unwrap_or_else(|| "Volume".into());
    d.mounts = mounts;
    Some(d)
}

/// Shadow copies appear among the DOS device names.
fn shadow_copies() -> Vec<Device> {
    let mut buf = vec![0u16; 1 << 18];
    // SAFETY: a null name asks for all names; the buffer is valid for its length.
    let n = unsafe { QueryDosDeviceW(null(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let mut v: Vec<(u32, Device)> = buf[..n.min(buf.len())]
        .split(|&c| c == 0)
        .map(String::from_utf16_lossy)
        .filter_map(|name| {
            let id: u32 = name.strip_prefix("HarddiskVolumeShadowCopy")?.parse().ok()?;
            let mut d = Device::new(format!(r"\\?\GLOBALROOT\Device\{name}"), DeviceKind::ShadowCopy);
            d.name = format!("Shadow copy {id}");
            d.read_only = true;
            let q = Query::open(&d.path)?;
            d.size = q.get(IOCTL_DISK_GET_LENGTH_INFO, &[], 8).and_then(|b| le64(&b, 0)).unwrap_or(0);
            Some((id, d))
        })
        .collect();
    v.sort_by_key(|x| x.0);
    v.into_iter().map(|x| x.1).collect()
}

pub fn list() -> Vec<Device> {
    let mut out: Vec<Device> = (0..64).filter_map(disk).collect();
    let vols = volumes();
    for d in &mut out {
        d.system = vols.iter().any(|v| v.system && v.extents.iter().any(|e| e.disk == d.path));
    }
    let mut vols = vols;
    vols.sort_by(|a, b| {
        let key = |d: &Device| (d.parent.clone(), d.extents.first().map(|e| e.offset));
        key(a).cmp(&key(b))
    });
    out.extend(vols);
    out.extend(shadow_copies());
    out
}

pub fn health(disk: &str) -> Option<Health> {
    let q = Query::open(disk)?;
    nvme_health(&q).or_else(|| {
        let b = q.get(IOCTL_STORAGE_PREDICT_FAILURE, &[], 516)?;
        health::from_ata(slice(&b, 4, 512)?, None, le32(&b, 0)? != 0)
    })
}

fn nvme_health(q: &Query) -> Option<Health> {
    const HEADER: usize = 8;
    const SPECIFIC: usize = 40;
    const LOG: usize = 512;
    let mut b = vec![0u8; HEADER + SPECIFIC + LOG];
    let mut put = |i: usize, v: u32| b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    put(0, 50); // StorageDeviceProtocolSpecificProperty
    put(2, 3); // ProtocolTypeNvme
    put(3, 2); // NVMeDataTypeLogPage
    put(4, 2); // SMART / Health Information
    put(6, SPECIFIC as u32);
    put(7, LOG as u32);
    let out = q.get(IOCTL_STORAGE_QUERY_PROPERTY, &b, b.len())?;
    let off = HEADER + le32(&out, HEADER + 16)? as usize;
    health::from_nvme(slice(&out, off, LOG)?)
}

pub fn host_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

/// The server in `\\server\share`. Names of devices begin with the same two
/// strokes, and behind `\\.\D:\` there is a local disk.
fn server(root: &str) -> Option<&str> {
    let device = [r"\\?\", r"\\.\"].iter().any(|p| root.starts_with(p));
    let rest = root.strip_prefix(r"\\?\UNC\").or_else(|| root.strip_prefix(r"\\").filter(|_| !device))?;
    rest.split('\\').next().filter(|s| !s.is_empty())
}

/// A disk that is really a file (VHD, VHDX): where that file lies is not said.
fn is_file_backed(disk: &str) -> bool {
    Query::open(disk).and_then(|q| q.property(0, 4096)).and_then(|p| le32(&p, 28)) == Some(15)
}

pub fn locate(path: &Path) -> Location {
    let w = wide(path);
    let mut root = [0u16; 1024];
    // SAFETY: `w` is NUL-terminated and `root` is valid for its length.
    if unsafe { GetVolumePathNameW(w.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return Location::Unknown;
    }
    let share = || match server(&from_wide(&root)) {
        Some(s) if !super::is_this_computer(s) => Location::Elsewhere("network".into()),
        _ => Location::Unknown,
    };
    // SAFETY: `root` was filled with a NUL-terminated string above.
    match unsafe { GetDriveTypeW(root.as_ptr()) } {
        DRIVE_REMOTE => return share(),
        DRIVE_RAMDISK => return Location::Elsewhere("ram".into()),
        DRIVE_CDROM => return Location::Unknown,
        _ => {}
    }
    let mut name = [0u16; 64];
    // SAFETY: `root` ends with a backslash and NUL, `name` holds a volume GUID path.
    if unsafe { GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32) } == 0 {
        // A redirected or virtual file system without a volume behind it.
        return share();
    }
    match volume_extents(&from_wide(&name)) {
        Some(e) if !e.is_empty() && !e.iter().any(|x| is_file_backed(&x.disk)) => Location::Extents(e),
        _ => Location::Unknown,
    }
}

pub fn space(path: &Path) -> Option<(u64, u64)> {
    let w = wide(path);
    let (mut avail, mut total) = (0u64, 0u64);
    // SAFETY: `w` is NUL-terminated and the out pointers are valid.
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, null_mut()) };
    (ok != 0).then_some((avail, total))
}

/// Applied to files this program has just created, never to the source.
pub fn set_sparse(f: &File) {
    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
    let mut n = 0u32;
    // SAFETY: the handle is owned by `f`, and this code takes no buffers.
    unsafe { DeviceIoControl(f.as_raw_handle() as HANDLE, FSCTL_SET_SPARSE, null(), 0, null_mut(), 0, &mut n, null_mut()) };
}

pub fn is_elevated() -> bool {
    let mut token: HANDLE = null_mut();
    // SAFETY: the pseudo-handle of this process is always valid; `token` is written on success.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut n = 0u32;
    // SAFETY: `e` is valid for its size; the token is open for queries and closed once.
    let ok = unsafe {
        let ok = GetTokenInformation(token, TokenElevation, (&raw mut e).cast(), size_of::<TOKEN_ELEVATION>() as u32, &mut n);
        CloseHandle(token);
        ok
    };
    ok != 0 && e.TokenIsElevated != 0
}

pub fn can_ask() -> bool {
    true
}

/// Starts this program again through the UAC prompt and waits for the answer.
/// `quiet`: without a console on the screen.
pub fn relaunch_elevated(args: &[String], quiet: bool) -> io::Result<Asked> {
    let exe = std::env::current_exe()?;
    let quoted: Vec<String> = args.iter().map(|a| quote_arg(a)).collect();
    let (verb, file, params) = (wide("runas"), wide(&exe), wide(quoted.join(" ")));
    // SW_HIDE and SW_SHOWNORMAL.
    let show = if quiet { 0 } else { 1 };
    // With the window in front as the owner the question comes up over it, and
    // not as a blinking button of the taskbar.
    // SAFETY: all strings are NUL-terminated and outlive the call.
    let r = unsafe { ShellExecuteW(GetForegroundWindow(), verb.as_ptr(), file.as_ptr(), params.as_ptr(), null(), show) };
    if r as isize > 32 {
        return Ok(Asked::Started);
    }
    // SAFETY: reads the calling thread's last error.
    match unsafe { GetLastError() } {
        1223 => Ok(Asked::Declined), // ERROR_CANCELLED
        e => Err(io::Error::from_raw_os_error(e as i32)),
    }
}

/// Quoting as CommandLineToArgvW undoes it.
fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from('"');
    let mut slashes = 0;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                slashes = 0;
                out.push('"');
                continue;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', slashes));
                slashes = 0;
            }
        }
        if c != '\\' {
            out.push(c);
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// Partition names Windows knows without raw access (GPT only).
#[allow(dead_code)]
pub fn layout(disk: &str) -> Option<Vec<(u64, u64, String)>> {
    let b = Query::open(disk)?.get(0x0007_0050, &[], 48 + 144 * 128)?;
    let gpt = le32(&b, 0)? == 1;
    (0..le32(&b, 4)? as usize)
        .map(|i| {
            let e = slice(&b, 48 + i * 144, 144)?;
            let name = if gpt { from_wide(&(0..36).filter_map(|c| le16(e, 72 + c * 2)).collect::<Vec<_>>()) } else { String::new() };
            let _ = guid_le(&e[32..48]);
            Some((le64(e, 8)?, le64(e, 16)?, name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_told_from_devices() {
        assert_eq!(server(r"\\nas\photos\"), Some("nas"));
        assert_eq!(server(r"\\?\UNC\nas\photos\"), Some("nas"));
        for p in [r"\\.\C:\", r"\\?\C:\", r"C:\", r"\\?\Volume{0}\", r"\\"] {
            assert_eq!(server(p), None, "{p}");
        }
    }

    #[test]
    fn arguments_are_quoted() {
        assert_eq!(quote_arg("ui"), "ui");
        assert_eq!(quote_arg(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote_arg(""), r#""""#);
    }

    #[test]
    fn devices_cannot_be_written_through_a_query_handle() {
        // The system volume exists on every Windows machine.
        let q = Query::open(r"\\.\C:").unwrap();
        assert!(q.get(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], 256).is_some());
        // Reading the length already needs read access: proof the handle has none.
        assert!(q.get(IOCTL_DISK_GET_LENGTH_INFO, &[], 8).is_none());
    }
}
