//! `image`, `hex`, `verify`, `doctor`

use std::path::Path;
use std::sync::Arc;

use xfdr_core::error::Result;
use xfdr_core::imaging::{ImageJob, ImageOptions, Status};
use xfdr_core::source::Media;
use xfdr_core::{device, recover};

use super::results::display;
use crate::lang::{size, tr};
use crate::progress::{self, Look};
use crate::term::{self, BAD, WARN, brand, dim, rgb};
use crate::{sources, trf, words};

pub fn image(source: &str, file: &Path, opts: ImageOptions, as_json: bool, look: Look) -> Result<()> {
    let media = Media::open(source)?;
    let job = Arc::new(ImageJob::new(&media, file, opts)?);
    let r = progress::image(&job, &media, look);
    let (copied, bad) = job.map.lock().map(|m| (m.total(Status::Copied), m.len() - m.total(Status::Copied))).unwrap_or_default();
    if as_json {
        println!("{}", serde_json::json!({ "file": job.path, "map": job.map_path, "size": media.len(), "copied": copied, "unread": bad }));
        return r;
    }
    let ready = r.is_ok();
    term::heading(if ready { tr("The image is ready", "Образ снят") } else { tr("The image is not finished", "Образ снят не до конца") });
    term::say(&display(&job.path));
    if !ready {
        term::say(&trf!("Copied: {} of {}", "Скопировано: {} из {}", size(copied), size(media.len())));
    } else if bad > 0 {
        term::warning(&trf!("{} could not be read. The rest is in the image.", "Не прочиталось {}. Остальное в образе есть.", size(bad)));
    }
    println!();
    let file = if file.display().to_string().contains(' ') { format!("\"{}\"", file.display()) } else { file.display().to_string() };
    super::next(&if ready { format!("xfdr {file}") } else { format!("xfdr image {source} {file} --resume") });
    r
}

pub fn hex(source: &str, offset: u64, length: u64) -> Result<()> {
    use std::io::Write;
    let media = Media::open(source)?;
    let end = offset.saturating_add(length).min(media.len());
    let mut out = std::io::BufWriter::new(crate::say::Out);
    let mut at = offset;
    let mut last: Option<[u8; 16]> = None;
    let mut starred = false;
    while at < end && !crate::say::is_unheard() {
        let mut buf = vec![0u8; (end - at).min(1 << 16) as usize];
        let bad = media.read_lossy(at, &mut buf);
        if media.is_lost() {
            return Err(xfdr_core::error::Error::DeviceLost);
        }
        for (i, row) in buf.chunks(16).enumerate() {
            let o = at + i as u64 * 16;
            // Repeated rows are folded, as hexdump does.
            if last.as_ref().is_some_and(|l| l[..] == *row) {
                if !starred {
                    let _ = writeln!(out, "  {}", dim("*"));
                    starred = true;
                }
                continue;
            }
            starred = false;
            last = row.try_into().ok();
            let hex: String = (0..16)
                .map(|k| format!("{}{}", if k == 8 { " " } else { "" }, row.get(k).map_or("   ".into(), |b| if *b == 0 { dim("00 ") } else { format!("{b:02x} ") })))
                .collect();
            let text: String = row.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '·' }).collect();
            let _ = writeln!(out, "  {}  {hex} {}", brand(&format!("{o:012x}")), dim(&text));
        }
        if bad > 0 {
            term::warning(&trf!("{} could not be read and is shown as zeros", "Не прочитано {}, показано нулями", size(bad)));
        }
        at += buf.len() as u64;
    }
    Ok(())
}

pub fn verify(dir: &Path) -> Result<bool> {
    println!();
    let (good, bad) = recover::verify_folder(dir, |name, ok| {
        if !ok {
            println!("  {}", rgb(BAD, &term::clean(name)));
        }
    })?;
    let n = |n: usize| words::files(n as u64);
    if bad == 0 {
        term::say(&trf!("Everything matches: {}.", "Всё совпадает: {}.", n(good)));
    } else {
        println!();
        term::warning(&trf!("Changed or missing: {}. The rest matches: {}.", "Изменились или пропали: {}. Остальное совпадает: {}.", n(bad), n(good)));
    }
    println!();
    Ok(bad == 0)
}

pub fn doctor() {
    let (yes, no) = (tr("yes", "да"), tr("no", "нет"));
    let trouble = |s: String| rgb(WARN, &s);
    let admin = device::is_elevated();
    let disks: Vec<_> = device::list().into_iter().filter(|d| d.kind == device::DeviceKind::Disk && d.size > 0).collect();
    let healthy = disks.iter().filter(|d| device::health(&d.path).is_some()).count();
    let rights = match (admin, cfg!(windows)) {
        (true, _) => yes.into(),
        (_, true) => trouble(trf!("{}: open the terminal as administrator", "{}: откройте терминал от имени администратора", no)),
        _ => trouble(trf!("{}: use sudo", "{}: запускайте через sudo", no)),
    };
    let health = match healthy {
        0 if cfg!(target_os = "linux") && !disks.is_empty() => trouble(trf!("{}: install smartmontools and use sudo", "{}: установите smartmontools и запускайте через sudo", no)),
        n => trf!("{} of {}", "{} из {}", n, disks.len()),
    };
    let mut rows = vec![
        (tr("Version", "Версия").to_string(), format!("{}, {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS)),
        (tr("Can read whole disks", "Может читать диски целиком").into(), rights),
        (tr("Disks seen", "Видно дисков").into(), if disks.is_empty() { trouble(no.into()) } else { disks.len().to_string() }),
        (tr("Health is known of", "Известно здоровье").into(), health),
    ];
    if admin {
        rows.extend(disks.iter().map(|d| {
            let r = device::check_access(&d.path);
            (trf!("{} can be read", "{} читается", sources::at(d)), r.err().map_or(yes.into(), |e| trouble(super::explain(&e))))
        }));
    }
    rows.extend([
        (tr("Threads", "Потоков").into(), std::thread::available_parallelism().map(|n| n.to_string()).unwrap_or_default()),
        (tr("Writes to the disk it searches", "Пишет на диск, где ищет").into(), tr("never", "никогда").into()),
        (tr("Uses the network", "Ходит в сеть").into(), tr("no; xfdr ui answers to this computer only", "нет; xfdr ui отвечает только этому компьютеру").into()),
    ]);
    term::heading(tr("Is everything in place?", "Всё ли на месте?"));
    term::facts(&rows.iter().map(|(k, v)| (k.as_str(), v.clone())).collect::<Vec<_>>());
    println!();
    if !admin {
        term::note(tr("Disk images can be searched without any rights.", "В образах дисков можно искать без всяких прав."));
        println!();
    }
}
