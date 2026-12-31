//! `disks` and `info`

use serde_json::json;
use xfdr_core::device::{self, DeviceKind};
use xfdr_core::error::{Error, Result};
use xfdr_core::fs::FsInfo;
use xfdr_core::health::{Health, Verdict};
use xfdr_core::inspect::{Inspection, inspect};
use xfdr_core::partition::TableKind;
use xfdr_core::source::Media;

use crate::cli::example;
use crate::lang::{count, date, duration, names, percent, size, tr};
use crate::sources::{self, at};
use crate::term::{self, BAD, Cell, Yield, bold, dim, plain, rgb};
use crate::trf;

fn health_text(h: &Health) -> String {
    let verdict = match h.verdict {
        Verdict::Good => names::verdict(h.verdict).to_string(),
        v => rgb(term::verdict_color(v), names::verdict(v)),
    };
    let more = [h.temperature.map(|t| format!("{t} °C")), h.wear.map(|w| trf!("wear {}", "износ {}", percent(w)))];
    [Some(verdict)].into_iter().chain(more).flatten().collect::<Vec<_>>().join(", ")
}

fn list(v: impl IntoIterator<Item = String>) -> String {
    v.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
}

pub fn disks(all: bool, as_json: bool) -> Result<()> {
    let devices = device::list();
    if as_json {
        let v: Vec<_> = devices.iter().map(|d| json!({ "device": d, "health": if d.kind == DeviceKind::Disk { device::health(&d.path) } else { None } })).collect();
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return Ok(());
    }
    let disks = sources::disks(&devices);
    let print = |rows: &[Vec<Cell>], yields: &[Yield]| term::columns(rows, &[], yields).iter().for_each(|l| println!("{l}"));
    let volumes: Vec<Vec<Cell>> = disks
        .iter()
        .flat_map(|d| d.volumes.iter().map(move |v| (d.device, *v)))
        .map(|(d, v)| {
            let on = if d.kind == DeviceKind::Disk { list([sources::disk_name(d), sources::traits(d)]) } else { String::new() };
            vec![Cell(at(v), bold), Cell(v.label.as_deref().map(term::clean).unwrap_or_default(), plain), Cell(sources::about(v), plain), Cell(on, dim)]
        })
        .collect();
    let whole: Vec<(Vec<Cell>, String)> = disks
        .iter()
        .filter(|d| d.device.kind == DeviceKind::Disk)
        .map(|d| {
            let health = device::health(&d.device.path).map(|h| health_text(&h)).unwrap_or_default();
            (vec![Cell(at(d.device), bold), Cell(sources::disk_name(d.device), plain), Cell(list([size(d.device.size), sources::traits(d.device)]), plain)], health)
        })
        .collect();
    term::heading(tr("Disks", "Диски"));
    if volumes.is_empty() && whole.is_empty() {
        term::say(tr("No disks are visible, but disk images can be searched.", "Ни одного диска не видно, но искать можно в образах дисков."));
    }
    print(&volumes, &[Yield::Vanish(3, 16), Yield::Shrink(1, 8)]);
    if !whole.is_empty() {
        println!();
        term::note(tr("If a partition is gone or the disk was formatted, search the whole disk:", "Если пропал раздел или диск отформатирован, ищите на диске целиком:"));
        let (rows, health): (Vec<_>, Vec<_>) = whole.into_iter().unzip();
        // Its own colours keep the health out of the table.
        let lines = term::columns(&rows, &[], &[Yield::Shrink(1, 12)]);
        let w = lines.iter().map(|l| term::visible(l)).max().unwrap_or(0);
        lines.iter().zip(health).for_each(|(l, h)| println!("{}", if h.is_empty() { l.clone() } else { format!("{}  {h}", term::pad(l, w, false)) }));
    }
    if all {
        let shown: Vec<&str> = disks.iter().flat_map(|d| d.volumes.iter().map(|v| v.path.as_str()).chain([d.device.path.as_str()])).collect();
        let rest: Vec<Vec<Cell>> = devices
            .iter()
            .filter(|d| !shown.contains(&d.path.as_str()))
            .map(|d| {
                let what = match d.kind {
                    DeviceKind::Disk => tr("disk", "диск"),
                    DeviceKind::Partition => tr("partition", "раздел"),
                    DeviceKind::Volume => tr("volume", "том"),
                    DeviceKind::ShadowCopy => tr("shadow copy: the volume as it was earlier", "теневая копия: том, каким он был раньше"),
                };
                // The size of a shadow copy is a secret without the rights.
                let room = match d.size {
                    0 if d.kind == DeviceKind::ShadowCopy => String::new(),
                    0 => tr("empty", "пусто").into(),
                    n => size(n),
                };
                let about = list([what.into(), d.fs.clone().unwrap_or_default(), room]);
                vec![Cell(at(d), bold), Cell(d.label.as_deref().map(term::clean).unwrap_or_default(), plain), Cell(about, dim)]
            })
            .collect();
        if !rest.is_empty() {
            println!();
            term::note(tr("Everything else:", "Всё остальное:"));
            print(&rest, &[Yield::Vanish(1, 8), Yield::Shrink(2, 12)]);
        }
    }
    println!();
    let lines: Vec<_> = disks.iter().flat_map(|d| if d.volumes.is_empty() { vec![d.device] } else { d.volumes.clone() }).collect();
    let open: Vec<String> = lines.iter().filter(|v| device::check_access(&v.path).is_ok()).map(|v| at(v)).collect();
    if open.len() < lines.len() {
        term::note(&if open.is_empty() {
            tr("Reading a disk takes administrator rights, a disk image does not.", "Чтобы читать диск, нужны права администратора, для образа диска не нужны.").into()
        } else {
            trf!(
                "Reading a disk takes administrator rights. Without them: {} and disk images.",
                "Чтобы читать диск, нужны права администратора. Без них читаются {} и образы дисков.",
                open.join(", ")
            )
        });
        println!();
    }
    let example = disks.iter().flat_map(|d| d.volumes.iter()).find(|v| !v.system).map_or(example().disk.into(), |v| at(v));
    super::next(&format!("xfdr {example}"));
    Ok(())
}

pub fn fs_facts(f: &FsInfo) -> Vec<(String, String)> {
    let mut v = Vec::new();
    let mut add = |k: &str, x: Option<String>| {
        if let Some(x) = x {
            v.push((k.to_string(), x));
        }
    };
    add(tr("Label", "Метка"), f.label.as_deref().map(term::clean));
    add(tr("Serial number / UUID", "Серийный номер / UUID"), f.id.clone());
    add(tr("Version", "Версия"), f.version.clone());
    add(tr("Block", "Блок"), Some(size(f.block_size)));
    add(tr("Free", "Свободно"), f.free.map(size));
    for (k, x) in &f.details {
        add(detail_name(k), Some(detail_value(k, x)));
    }
    v
}

fn detail_name(k: &str) -> &str {
    match k {
        "mftSize" => tr("File table", "Таблица файлов"),
        "mftRecords" => tr("Records in it", "Записей в ней"),
        "mftFragments" => tr("Its fragments", "Её фрагментов"),
        "recordSize" => tr("Record size", "Размер записи"),
        "journalSize" => tr("Journal", "Журнал"),
        "dirty" => tr("Not closed properly", "Не закрыт как следует"),
        "inodes" => tr("Inodes", "Inode всего"),
        "inodesFree" => tr("Free inodes", "Inode свободно"),
        "inodeSize" => tr("Inode size", "Размер inode"),
        "mounts" => tr("Mounted times", "Раз подключался"),
        "createdAt" => tr("Created", "Создан"),
        "lastMount" => tr("Last mounted", "Последнее подключение"),
        "lastWrite" => tr("Last written", "Последняя запись"),
        "lastMountPoint" => tr("Last mount point", "Последняя точка подключения"),
        "fromBackup" => tr("Known from the backup copy", "Известен по резервной копии"),
        "fatCopies" => tr("Copies of the table", "Копий таблицы"),
        "oem" => tr("Formatted by", "Чем форматирован"),
        "allocationGroups" => tr("Allocation groups", "Групп размещения"),
        "nodeSize" => tr("Tree node", "Узел дерева"),
        "generation" => tr("Generation", "Поколение"),
        "devices" => tr("Devices", "Устройств"),
        "chunks" => tr("Chunks", "Чанков"),
        k => k,
    }
}

fn detail_value(k: &str, v: &str) -> String {
    match k {
        "createdAt" | "lastMount" | "lastWrite" => date(v.parse().ok()),
        "mftSize" | "journalSize" | "recordSize" | "inodeSize" | "nodeSize" => v.parse().map(size).unwrap_or_else(|_| v.into()),
        "dirty" | "fromBackup" => (if v == "true" { tr("yes", "да") } else { tr("no", "нет") }).into(),
        _ => v.parse::<u64>().map(count).unwrap_or_else(|_| term::clean(v)),
    }
}

fn print_health(h: &Health) {
    term::heading(tr("Health", "Здоровье"));
    let n = |v: Option<u64>| v.map(count).unwrap_or_default();
    term::facts(&[
        (tr("In short", "Коротко"), rgb(term::verdict_color(h.verdict), names::verdict(h.verdict))),
        (tr("Temperature", "Температура"), h.temperature.map(|t| format!("{t} °C")).unwrap_or_default()),
        (tr("Worked", "Отработал"), h.power_on_hours.map(|t| duration(t * 3600)).unwrap_or_default()),
        (tr("Switched on", "Включений"), n(h.power_cycles)),
        (tr("Wear", "Износ"), h.wear.map(percent).unwrap_or_default()),
        (tr("Written", "Записано"), h.bytes_written.map(size).unwrap_or_default()),
        (tr("Read", "Прочитано"), h.bytes_read.map(size).unwrap_or_default()),
        (tr("Media errors", "Ошибок носителя"), n(h.media_errors)),
        (tr("Unsafe shutdowns", "Аварийных отключений"), n(h.unsafe_shutdowns)),
        (tr("Reallocated sectors", "Переназначенных секторов"), n(h.reallocated)),
        (tr("Pending sectors", "Секторов под вопросом"), n(h.pending)),
    ]);
    if !h.attributes.is_empty() {
        println!();
        let cell = |v: Option<u8>| v.map(|v| v.to_string()).unwrap_or_default();
        let rows: Vec<_> = h
            .attributes
            .iter()
            .map(|a| {
                let name = if a.alarming { rgb(BAD, &a.name) } else { a.name.clone() };
                vec![dim(&format!("{:02X}", a.id)), name, cell(a.value), cell(a.worst), cell(a.threshold), count(a.raw)]
            })
            .collect();
        term::table(&["ID", tr("Attribute", "Атрибут"), tr("Now", "Сейчас"), tr("Worst", "Худшее"), tr("Limit", "Порог"), tr("Raw", "Сырое")], &rows, 1, &[2, 3, 4, 5]);
    }
}

pub fn info(source: &str, as_json: bool) -> Result<()> {
    let dev = device::find(source);
    let health = dev.as_ref().and_then(|d| {
        let disk = if d.kind == DeviceKind::Disk { Some(d.path.clone()) } else { d.extents.first().map(|e| e.disk.clone()) };
        device::health(&disk?)
    });
    let seen = Media::open(source).and_then(|m| inspect(&m));
    if as_json {
        let seen = seen.as_ref().map(|i| serde_json::to_value(i).unwrap_or_default()).unwrap_or_else(super::failure);
        println!("{}", serde_json::to_string_pretty(&json!({ "device": dev, "health": health, "content": seen })).unwrap_or_default());
        return Ok(());
    }
    if let Some(d) = &dev {
        term::heading(&term::clean(&d.name));
        term::facts(&[
            (tr("Path", "Путь"), d.path.clone()),
            (tr("Size", "Размер"), format!("{}  {}", size(d.size), dim(&trf!("{} bytes", "{} байт", count(d.size))))),
            (tr("Kind", "Вид"), sources::traits(d)),
            (tr("Model", "Модель"), term::clean(d.model.as_deref().unwrap_or(""))),
            (tr("Serial number", "Серийный номер"), term::clean(d.serial.as_deref().unwrap_or(""))),
            (tr("Firmware", "Прошивка"), term::clean(d.firmware.as_deref().unwrap_or(""))),
            (tr("Sectors", "Секторы"), trf!("{} logical, {} physical", "логический {}, физический {}", d.sector_size, d.physical_sector_size)),
            (tr("Mounted at", "Подключён как"), d.mounts.join(", ")),
            (tr("File system", "Файловая система"), d.fs.clone().unwrap_or_default()),
        ]);
    }
    if let Some(h) = &health {
        print_health(h);
    }
    match seen {
        Ok(i) => print_content(&i, dev.is_none()),
        // The facts above need no rights and are useful by themselves.
        Err(e @ Error::AccessDenied(_)) if dev.is_some() => {
            println!();
            term::warning(&super::explain(&e));
        }
        Err(e) => return Err(e),
    }
    println!();
    Ok(())
}

fn print_content(i: &Inspection, image: bool) {
    if image {
        term::heading(&term::clean(&i.source));
        term::facts(&[(tr("Size", "Размер"), size(i.size)), (tr("Format", "Формат"), i.format.to_string())]);
    }
    let kind = match i.table.kind {
        TableKind::Gpt => "GPT",
        TableKind::Mbr => "MBR",
        TableKind::None => tr("no partition table", "без таблицы разделов"),
    };
    term::heading(&format!("{}, {kind}", tr("Partitions", "Разделы")));
    if i.table.damaged {
        term::warning(if i.table.from_backup {
            tr("The main partition table is damaged, this is its backup copy.", "Основная таблица разделов повреждена, это её резервная копия.")
        } else {
            tr("The partition table is damaged.", "Таблица разделов повреждена.")
        });
    }
    let mut rows: Vec<(u64, Vec<String>)> = i
        .parts
        .iter()
        .map(|p| {
            let name = p.partition.as_ref().map(|x| if x.name.is_empty() { x.type_name.clone() } else { x.name.clone() }).unwrap_or_default();
            let fs = p.fs.as_ref().map_or_else(|| dim(tr("unknown", "неизвестно")), |f| f.kind.name().to_string());
            let label = p.fs.as_ref().and_then(|f| f.label.clone()).unwrap_or_default();
            (p.start, vec![p.partition.as_ref().map_or(String::new(), |x| x.number.to_string()), fs, term::clean(&label), size(p.start), size(p.len), term::clean(&name)])
        })
        .collect();
    rows.extend(i.gaps.iter().map(|&(s, l)| (s, vec![String::new(), dim(tr("unallocated", "не размечено")), String::new(), size(s), size(l), String::new()])));
    rows.sort_by_key(|r| r.0);
    let rows: Vec<_> = rows.into_iter().map(|r| r.1).collect();
    term::table(&["№", tr("File system", "Файловая система"), tr("Label", "Метка"), tr("Begins at", "Начало"), tr("Size", "Размер"), tr("Partition", "Раздел")], &rows, 5, &[3, 4]);
    for p in &i.parts {
        if let Some(f) = &p.fs {
            let label = f.label.as_deref().map(|l| trf!(" “{}”", " «{}»", term::clean(l))).unwrap_or_default();
            println!("\n  {}", bold(&format!("{}{label}", f.kind.name())));
            let facts = fs_facts(f);
            term::facts(&facts.iter().map(|(k, v)| (k.as_str(), v.clone())).collect::<Vec<_>>());
            if f.kind.is_encrypted() {
                term::warning(tr(sources::LOCKED.0, sources::LOCKED.1));
            }
        }
    }
}
