//! What things are called when people are spoken to. The words are the same as
//! in the web interface, see `web/src/words`.

use chrono::{DateTime, Datelike, Local, Timelike};
use xfdr_core::category::Family;
use xfdr_core::entry::{Entry, NO_VOLUME, Quality};
use xfdr_core::events::{Event, What};
use xfdr_core::fs::ORPHANS;
use xfdr_core::scan::{Origin, ScanVolume};

use crate::lang::{count, is_ru, lang, size, tr};
use crate::term::clean;
use crate::trf;

/// The form of a word that goes with a number.
pub fn form(n: u64, en: [&'static str; 2], ru: [&'static str; 3]) -> &'static str {
    lang().form(n, en, ru)
}

/// `224 files`
pub fn files(n: u64) -> String {
    format!("{} {}", count(n), form(n, ["file", "files"], ["файл", "файла", "файлов"]))
}

// ---- time ------------------------------------------------------------------

const MONTHS: [(&str, &str, &str); 12] = [
    ("January", "январь", "января"),
    ("February", "февраль", "февраля"),
    ("March", "март", "марта"),
    ("April", "апрель", "апреля"),
    ("May", "май", "мая"),
    ("June", "июнь", "июня"),
    ("July", "июль", "июля"),
    ("August", "август", "августа"),
    ("September", "сентябрь", "сентября"),
    ("October", "октябрь", "октября"),
    ("November", "ноябрь", "ноября"),
    ("December", "декабрь", "декабря"),
];

fn local(ms: i64) -> DateTime<Local> {
    DateTime::from_timestamp_millis(ms).unwrap_or_default().with_timezone(&Local)
}

fn month(t: &DateTime<Local>) -> &'static str {
    let m = MONTHS[t.month0() as usize];
    tr(m.0, m.1)
}

/// `29 December`; the year only if it is another.
pub fn date(ms: i64) -> String {
    let t = local(ms);
    let (d, m, y) = (t.day(), MONTHS[t.month0() as usize], t.year());
    match (is_ru(), y == Local::now().year()) {
        (true, true) => format!("{d} {}", m.2),
        (true, false) => format!("{d} {} {y}", m.2),
        (false, true) => format!("{} {d}", m.0),
        (false, false) => format!("{} {d}, {y}", m.0),
    }
}

fn day(ms: i64) -> String {
    match (Local::now().date_naive() - local(ms).date_naive()).num_days() {
        0 => tr("today", "сегодня").into(),
        1 => tr("yesterday", "вчера").into(),
        _ => date(ms),
    }
}

/// `yesterday, 9:14`
pub fn when(ms: i64) -> String {
    let t = local(ms);
    format!("{}, {}:{:02}", day(ms), t.hour(), t.minute())
}

/// The shortest name for a stretch of time: a day, a month, a year.
pub fn span(from: i64, to: i64) -> String {
    let (a, b) = (local(from), local(to));
    let now = a.year() == Local::now().year();
    if a.date_naive() == b.date_naive() {
        day(from)
    } else if a.year() != b.year() {
        format!("{}–{}", a.year(), b.year())
    } else if a.month() != b.month() {
        if now { format!("{}–{}", month(&a), month(&b)) } else { a.year().to_string() }
    } else if now {
        month(&a).into()
    } else {
        format!("{} {}", month(&a), a.year())
    }
}

/// Rounded the way people say it: `2 hours`, `40 seconds`.
pub fn lasts(s: f64) -> String {
    let say = |n: f64, en, ru| format!("{} {}", count(n as u64), form(n as u64, en, ru));
    if s >= 5400.0 {
        say((s / 3600.0).round(), ["hour", "hours"], ["час", "часа", "часов"])
    } else if s >= 50.0 {
        say((s / 60.0).round().max(1.0), ["minute", "minutes"], ["минута", "минуты", "минут"])
    } else {
        say((s / 5.0).round().max(1.0) * 5.0, ["second", "seconds"], ["секунда", "секунды", "секунд"])
    }
}

// ---- files -----------------------------------------------------------------

pub fn family(f: Family) -> &'static str {
    f.name(lang())
}

/// How whole a file is, in a word.
pub fn state(e: &Entry) -> String {
    e.quality.word(e.intact, lang())
}

/// The same with what follows from it.
pub fn verdict(e: &Entry) -> String {
    let text = match e.quality {
        Quality::Excellent => tr("Intact. Nobody has taken its place on the disk, and the content was checked.", "Цел. Его место на диске никто не занял, содержимое проверено."),
        Quality::Good => tr("Intact. Nobody has taken its place on the disk.", "Цел. Его место на диске никто не занял."),
        Quality::Fair | Quality::Poor if e.intact < 100 => {
            return trf!(
                "{}% has survived. Other files have taken the rest of its place, and that part cannot be returned.",
                "Уцелело {} %. Остальное место уже заняли другие файлы, эту часть не вернуть.",
                e.intact
            );
        }
        Quality::Fair => tr(
            "Probably intact, but its place on the disk is only a guess. Look at it after it is recovered.",
            "Скорее всего цел, но место на диске угадано. Проверьте его после спасения.",
        ),
        Quality::Poor => tr("Damaged. It will not open, or not all of it will.", "Повреждён. Откроется не весь или не откроется совсем."),
        Quality::Lost => tr("Only the name is left. The place of the content is taken or erased.", "Осталось только имя. Место содержимого занято или стёрто."),
    };
    text.into()
}

/// Folders the program makes up itself get human names.
pub fn folder(dir: &str) -> String {
    let (first, rest) = dir.split_once('/').map_or((dir, None), |x| (x.0, Some(x.1)));
    let first = match first {
        "$Carved" => tr("Without a name", "Без имени"),
        f if f == ORPHANS => tr("Without a folder", "Без папки"),
        f => f,
    };
    clean(&rest.map_or_else(|| first.into(), |r| format!("{first}/{r}")))
}

fn volume(v: Option<&ScanVolume>) -> String {
    let Some(v) = v else { return tr("disk", "диск").into() };
    let label = v.fs.as_ref().and_then(|f| f.label.as_ref()).map(|l| trf!("“{}”", "«{}»", clean(l)));
    [label, v.fs.as_ref().map(|f| f.kind.name().into()), Some(size(v.len))].into_iter().flatten().collect::<Vec<_>>().join(", ")
}

pub struct Name {
    pub name: String,
    /// The bare name of the folder, where there is one.
    pub short: Option<String>,
    /// When, or what about it.
    pub about: String,
}

pub fn event(e: &Event, volumes: &[ScanVolume]) -> Name {
    let last = clean(e.path.rsplit('/').next().unwrap_or(""));
    let nameless = e.path.starts_with(ORPHANS);
    let time = || match (e.from, e.to) {
        (Some(a), Some(b)) if b - a < 86_400_000 => when(a),
        (Some(a), Some(b)) => span(a, b),
        _ => tr("time unknown", "время неизвестно").into(),
    };
    let days = || e.from.zip(e.to).map(|(a, b)| span(a, b));
    let plain = |s: &str, about: String| Name { name: s.into(), short: None, about };
    let binned = || days().map_or_else(time, |t| trf!("thrown away: {}", "выброшены: {}", t));
    match e.what {
        What::Emptied => plain(tr("The Recycle Bin was emptied", "Очищена Корзина"), time()),
        What::InBin => plain(tr("In the Recycle Bin now", "Сейчас в Корзине"), binned()),
        What::FromBin => plain(tr("Was in the Recycle Bin", "Из Корзины"), binned()),
        What::Folder | What::Part if nameless => plain(tr("Folder without a name", "Папка без имени"), time()),
        What::Folder => Name { name: trf!("Folder “{}”", "Папка «{}»", last), short: Some(last), about: time() },
        What::Part if last.is_empty() => plain(tr("From the top of the disk", "Из корня диска"), time()),
        What::Part => Name { name: trf!("From the folder “{}”", "Из папки «{}»", last), short: Some(last), about: time() },
        What::Loose => plain(tr("Single files", "Отдельные файлы"), days().unwrap_or_else(time)),
        What::Volume => {
            let v = volumes.iter().find(|v| v.index == e.volume && e.volume != NO_VOLUME);
            let what = volume(v);
            let name = if v.is_some_and(|v| v.origin == Origin::Previous) {
                trf!("Before formatting: {}", "До форматирования: {}", what)
            } else {
                trf!("Lost partition {}", "Пропавший раздел {}", what)
            };
            plain(&name, String::new())
        }
        What::Nameless => plain(tr("Without a name", "Без имени"), tr("recognized by content", "узнаны по содержимому").into()),
        What::Living => plain(tr("Not deleted", "Не удалены"), tr("files in their places", "файлы на своих местах").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32) -> i64 {
        Local.with_ymd_and_hms(y, m, d, 9, 5, 0).unwrap().timestamp_millis()
    }

    // The language of the tests is English: nobody has chosen another.
    #[test]
    fn times_are_told_in_the_shortest_way() {
        assert_eq!(date(at(2019, 2, 3)), "February 3, 2019");
        assert_eq!(when(at(2019, 2, 3)), "February 3, 2019, 9:05");
        assert_eq!(span(at(2019, 2, 3), at(2019, 2, 3) + 3_600_000), "February 3, 2019");
        assert_eq!(span(at(2019, 2, 3), at(2019, 2, 9)), "February 2019");
        assert_eq!(span(at(2019, 2, 3), at(2019, 7, 9)), "2019");
        assert_eq!(span(at(2018, 2, 3), at(2019, 7, 9)), "2018–2019");
        let now = xfdr_core::control::now_ms();
        assert!(when(now).starts_with("today, "));
        for (s, t) in [(0.0, "5 seconds"), (43.0, "45 seconds"), (55.0, "1 minute"), (89.0, "1 minute"), (100.0, "2 minutes"), (5400.0, "2 hours")] {
            assert_eq!(lasts(s), t);
        }
    }

    #[test]
    fn numbers_agree_with_words() {
        assert_eq!((files(1), files(2), files(1200)), ("1 file".into(), "2 files".into(), "1,200 files".into()));
    }
}
