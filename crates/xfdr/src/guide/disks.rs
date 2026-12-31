//! Step 1: which disk did the files disappear from?

use std::path::Path;

use xfdr_core::device::{self, DeviceKind};

use super::Talk;
use crate::lang::{size, tr};
use crate::sources::{self, about, at, disk_name, is_locked, traits, volume_name};
use crate::term::{Cell, Yield, bold, clean, columns, dim, plain};
use crate::trf;

/// How a disk or a file is called once it was chosen.
pub fn name_of(label: &str) -> String {
    match device::find(label) {
        Some(d) => sources::name(&d),
        None => clean(Path::new(label).file_name().map_or(label.into(), |n| n.to_string_lossy()).as_ref()),
    }
}

/// `None`: the person has gone.
pub fn choose(t: &mut Talk) -> Option<String> {
    t.head(tr("Which disk did the files disappear from?", "С какого диска пропали файлы?"));
    t.quiet(tr(
        "The search only reads. Until the files are recovered, write nothing new to that disk.",
        "Поиск только читает. Пока файлы не спасены, не записывайте на этот диск ничего нового.",
    ));
    loop {
        let paths = list(t);
        t.gap();
        t.say(tr(
            "A number, or the path of a disk image or of a saved search. Enter looks for disks again, “exit” closes.",
            "Номер, путь к образу диска или к сохранённому поиску. Enter обновит список, «выход» закроет.",
        ));
        loop {
            let text = t.answer()?;
            let text = text.trim_matches('"');
            if text.is_empty() {
                break;
            }
            if let Ok(n) = text.parse::<usize>() {
                match n.checked_sub(1).and_then(|n| paths.get(n)) {
                    Some(p) => return Some(p.clone()),
                    None => t.warn(&trf!("There is no number {} in the list.", "Номера {} в списке нет.", n)),
                }
                continue;
            }
            if matches!(super::ask::parse(text), super::ask::Answer::Quit) {
                return None;
            }
            if Path::new(text).is_file() || device::is_device_path(&device::normalize_path(text)) {
                return Some(text.into());
            }
            t.warn(&trf!("There is no such disk or file: {}", "Такого диска или файла нет: {}", clean(text)));
        }
    }
}

/// Prints what can be chosen; returns the paths in the order of the numbers.
fn list(t: &mut Talk) -> Vec<String> {
    let all = device::list();
    let disks = sources::disks(&all);
    let mut paths = Vec::new();
    let mut number = |p: &str| {
        paths.push(p.to_string());
        Cell(paths.len().to_string(), bold)
    };
    let volumes: Vec<Vec<Cell>> = disks
        .iter()
        .flat_map(|d| d.volumes.iter().map(move |v| (d.device, *v)))
        .map(|(d, v)| {
            let on = if d.kind == DeviceKind::Disk { [disk_name(d), traits(d)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ") } else { String::new() };
            let about = if is_locked(v) { format!("{}, {}", about(v), tr("locked", "закрыт")) } else { about(v) };
            vec![number(&v.path), Cell(volume_name(v), bold), Cell(about, plain), Cell(on, dim)]
        })
        .collect();
    let whole: Vec<Vec<Cell>> = disks
        .iter()
        .filter(|d| d.device.kind == DeviceKind::Disk)
        .map(|d| {
            let about = [size(d.device.size), traits(d.device)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
            vec![number(&d.device.path), Cell(disk_name(d.device), bold), Cell(about, plain), Cell(at(d.device), dim)]
        })
        .collect();
    let yields = [Yield::Vanish(3, 16), Yield::Shrink(1, 16)];
    t.gap();
    for l in columns(&volumes, &[0], &yields) {
        t.line(&l);
    }
    if !whole.is_empty() {
        if !volumes.is_empty() {
            t.gap();
            t.quiet(tr("If a partition is gone or the disk was formatted, search the whole disk:", "Если пропал раздел или диск отформатирован, ищите на диске целиком:"));
        }
        for l in columns(&whole, &[0], &yields) {
            t.line(&l);
        }
    }
    if volumes.is_empty() && whole.is_empty() {
        t.say(tr("No disks are visible, but disk images can be searched.", "Ни одного диска не видно, но искать можно в образах дисков."));
    }
    paths
}
