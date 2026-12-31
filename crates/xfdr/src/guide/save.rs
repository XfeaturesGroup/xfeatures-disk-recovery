//! Step 3: where to, and how it went. Making an image asks the same question.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use xfdr_core::entry::{Entry, Quality};
use xfdr_core::error::{Error, Result};
use xfdr_core::guard::{self, Destination, Verdict};
use xfdr_core::imaging::{ImageJob, ImageOptions, Status, map_path};
use xfdr_core::recover::{FileResult, Job, Outcome, RecoverOptions, owner, sanitize};
use xfdr_core::source::Media;

use super::ask::{Answer, parse};
use super::found::Desk;
use super::{Next, Talk, amount};
use crate::cmd::results::display;
use crate::lang::{count, is_ru, lang, names, percent, size, tr};
use crate::places::{self, Spot};
use crate::sources;
use crate::term::{Cell, Yield, bold, clean, columns, dim, plain};
use crate::{progress, trf, web, words};

/// Why files cannot go there, or what is worth knowing if they can.
fn judge(d: &Destination, need: u64) -> std::result::Result<String, String> {
    let free = d.free.map(size).unwrap_or_default();
    match d.verdict {
        Verdict::SameSource => Err(tr(
            "impossible: what is being recovered lies here, and writing would destroy what is not found yet",
            "нельзя: на нём лежит то, что спасаем, запись сотрёт ещё не найденное",
        )
        .into()),
        Verdict::Unknown => {
            Err(tr("it is not clear which disk this folder is on, so nothing will be written here", "непонятно, на каком диске эта папка, поэтому писать сюда не станем").into())
        }
        Verdict::Safe if d.free.is_some_and(|f| f <= need) => Err(trf!("will not fit: {} free", "не поместится: {} свободно", free)),
        Verdict::Safe if free.is_empty() => Ok(String::new()),
        Verdict::Safe if d.same_disk => Ok(trf!("{} free, the same disk though another partition", "{} свободно, тот же диск, хотя и другой раздел", free)),
        Verdict::Safe => Ok(trf!("{} free", "{} свободно", free)),
    }
}

/// `~/x` and `rescued` are as good here as a full path.
fn full(text: &str) -> Option<PathBuf> {
    let text = text.trim_matches('"');
    if let Some(rest) = text.strip_prefix('~') {
        return Some(owner::home()?.join(rest.trim_start_matches(['/', '\\'])));
    }
    // A bare word is more likely an answer to another question.
    text.contains(['/', '\\', ':']).then(|| std::path::absolute(text).ok()).flatten()
}

/// Asks for a place with `need` bytes of room. `make` names what will be
/// created in the place. `None`: the person went back or away.
fn ask(t: &mut Talk, media: &Media, need: u64, make: impl Fn(&Path) -> PathBuf) -> Option<PathBuf> {
    loop {
        let mut spots: Vec<(Spot, Destination)> = places::spots()
            .into_iter()
            .map(|s| {
                let d = guard::check(media, &s.base);
                (s, d)
            })
            .collect();
        spots.sort_by_key(|(_, d)| (judge(d, need).is_err(), d.same_disk));
        let good = spots.iter().filter(|(_, d)| judge(d, need).is_ok()).count();
        let mut n = 0;
        let rows: Vec<Vec<Cell>> = spots
            .iter()
            .map(|(s, d)| {
                let mount = sources::trim_mount(&s.mount.display().to_string());
                let name = [mount, clean(&s.label)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
                match judge(d, need) {
                    Ok(room) => {
                        n += 1;
                        vec![Cell(n.to_string(), bold), Cell(display(&make(&s.base)), bold), Cell(room, plain), Cell(clean(&s.disk), dim)]
                    }
                    Err(why) => vec![Cell(String::new(), plain), Cell(name, dim), Cell(why, dim), Cell(String::new(), dim)],
                }
            })
            .collect();
        t.gap();
        for l in columns(&rows, &[0], &[Yield::Vanish(3, 12), Yield::Shrink(2, 24), Yield::Shrink(1, 24)]) {
            t.line(&l);
        }
        t.gap();
        if good == 0 {
            t.say(tr(
                "There is no other disk with enough room. Connect a USB stick or an external disk and press Enter, or type the path of a network folder.",
                "Другого диска, где хватит места, здесь нет. Подключите флешку или внешний диск и нажмите Enter или введите путь к сетевой папке.",
            ));
        } else {
            t.say(tr("A number, or the path of a folder on another disk. “back” returns.", "Номер или путь к папке на другом диске. «назад» вернёт."));
        }
        loop {
            let text = t.answer()?;
            if text.is_empty() {
                // Something may have been plugged in since.
                break;
            }
            if let Ok(n) = text.parse::<usize>() {
                match n.checked_sub(1).filter(|n| *n < good) {
                    Some(n) => return Some(make(&spots[n].0.base)),
                    None => t.warn(&trf!("There is no number {} in the list.", "Номера {} в списке нет.", n)),
                }
                continue;
            }
            if matches!(parse(&text), Answer::Back | Answer::Quit) {
                return None;
            }
            let Some(p) = full(&text) else {
                t.warn(tr("Type a number from the list or the path of a folder.", "Нужен номер из списка или путь к папке."));
                continue;
            };
            match judge(&guard::check(media, &p), need) {
                // A folder that is there already gets a new one inside.
                Ok(_) => return Some(if p.is_dir() { make_in(&p, &make) } else { p }),
                Err(why) => t.warn(&format!("{}: {why}", p.display())),
            }
        }
    }
}

fn make_in(dir: &Path, make: impl Fn(&Path) -> PathBuf) -> PathBuf {
    make(dir).file_name().map_or_else(|| dir.into(), |n| dir.join(n))
}

/// A folder for one small file, such as a saved search.
pub fn place(t: &mut Talk, media: &Media, need: u64) -> Option<PathBuf> {
    t.head(tr("Where to write it?", "Куда записать?"));
    ask(t, media, need, Path::to_path_buf)
}

/// `what`: the name of the only thing that is saved, for its folder.
pub fn talk(t: &mut Talk, d: &mut Desk, files: Vec<Entry>, what: Option<&str>) -> Result<Next> {
    let bytes: u64 = files.iter().map(|e| e.size).sum();
    t.head(&trf!("To recover: {}. Where to write?", "Спасаем {}. Куда записать?", amount(files.len() as u64, bytes)));
    let media = d.scan.media.clone();
    let Some(dest) = ask(t, &media, bytes, |base| places::folder(base, what)) else { return Ok(Next::Disks) };
    let job = match Job::new(&media, &dest, &files, RecoverOptions { exact: true, lang: lang(), ..Default::default() }) {
        Ok(j) => Arc::new(j),
        Err(e) => {
            t.trouble(&e);
            return Ok(Next::Disks);
        }
    };
    let r = progress::recover(&job, &media, files, t.look);
    let results = job.results.lock().map(|r| r.clone()).unwrap_or_default();
    d.saved.extend(results.iter().filter(|r| matches!(r.outcome, Outcome::Saved | Outcome::Damaged)).map(|r| r.id));
    tell(t, &job, r.as_ref().err());
    if let Err(e) = r
        && !matches!(e, Error::Cancelled)
    {
        t.trouble(&e);
    }
    t.gap();
    let can_show = web::can_show();
    t.say(if can_show {
        tr("Enter returns to what was found, “open” shows the folder, “exit” closes the program.", "Enter вернёт к найденному, «открыть» покажет папку, «выход» закроет программу.")
    } else {
        tr("Enter returns to what was found, “exit” closes the program.", "Enter вернёт к найденному, «выход» закроет программу.")
    });
    loop {
        match t.answer().as_deref().map(parse) {
            None | Some(Answer::Quit) => return Ok(Next::Quit),
            Some(Answer::Open(None)) if can_show => {
                web::show(&display(&job.root));
            }
            Some(_) => return Ok(Next::Disks),
        }
    }
}

fn names_of(list: &[&FileResult], say: impl Fn(&FileResult) -> String) -> String {
    let mut s = list.iter().take(5).map(|r| format!("{} {}", clean(r.path.rsplit('/').next().unwrap_or(&r.path)), say(r))).collect::<Vec<_>>().join(", ");
    if list.len() > 5 {
        s.push_str(&trf!(" and {} more, the full list is in the report", " и ещё {}, полный список в отчёте", count(list.len() as u64 - 5)));
    }
    s
}

/// How a recovery went, in a few lines.
pub fn tell(t: &mut Talk, job: &Job, error: Option<&Error>) {
    let results = job.results.lock().map(|r| r.clone()).unwrap_or_default();
    let written: Vec<_> = results.iter().filter(|r| matches!(r.outcome, Outcome::Saved | Outcome::Damaged)).collect();
    let part: Vec<_> = results.iter().filter(|r| r.outcome == Outcome::Saved && r.quality < Quality::Good).collect();
    let bad: Vec<_> = results.iter().filter(|r| r.outcome != Outcome::Saved).collect();
    let bytes = written.iter().map(|r| r.size).sum();
    let title = match error {
        None => tr("Done", "Готово"),
        Some(Error::Cancelled) => tr("Stopped", "Остановлено"),
        Some(_) => tr("Writing has stopped", "Запись прервалась"),
    };
    t.head(&trf!("{}. Recovered: {}.", "{}. Спасено: {}.", title, amount(written.len() as u64, bytes)));
    t.gap();
    t.line(&format!("  {}", display(&job.root)));
    t.gap();
    if !part.is_empty() {
        let n = part.len() as u64;
        let text = if is_ru() {
            format!("От {} {} осталась только часть, проверьте {} сами: ", count(n), words::form(n, ["", ""], ["файла", "файлов", "файлов"]), if n == 1 { "его" } else { "их" })
        } else {
            format!("Only a part of {} had survived, look at {} yourself: ", words::files(n), if n == 1 { "it" } else { "them" })
        };
        t.say(
            &(text
                + &names_of(&part, |r| match r.intact {
                    i if i < 100 => percent(i),
                    _ if r.quality == Quality::Fair => tr("(doubtful)", "(под вопросом)").into(),
                    _ => tr("(damaged)", "(повреждён)").into(),
                })
                + "."),
        );
    }
    if !bad.is_empty() {
        let text = trf!("Could not be recovered whole: ", "Целиком не удалось спасти: ");
        t.warn(&(text + &names_of(&bad, |r| format!("({})", names::outcome(r.outcome))) + "."));
    }
    if written.len() > part.len() {
        t.quiet(tr("Every file was read again after writing and compared: they match to the byte.", "После записи каждый файл прочитан заново и сверен: совпало до байта."));
    }
    if job.has_report() && !results.is_empty() {
        t.quiet(tr("The report with checksums is in the same folder.", "Отчёт с контрольными суммами лежит в той же папке."));
    }
}

/// Copies a disk into a file. Returns the file when it is complete enough to
/// search in.
pub fn image(t: &mut Talk, source: &str) -> Result<Option<PathBuf>> {
    let media = Media::open(source)?;
    let name = sanitize(&super::disks::name_of(media.label()).replace(':', ""), true);
    t.head(&trf!("An image of {} takes {}. Where to write it?", "Образ {} займёт {}. Куда записать?", name, size(media.len())));
    let make = |base: &Path| base.join(format!("{name}.img"));
    let Some(file) = ask(t, &media, media.len(), make) else { return Ok(None) };
    let file = if file.extension().is_none() { make(&file) } else { file };
    // What was begun is not begun again.
    let resume = file.is_file() && map_path(&file).is_file();
    if resume && !t.yes(&trf!("{} is begun already. Go on with it?", "{} уже начат. Продолжить его?", file.display()), true) {
        return Ok(None);
    }
    let job = Arc::new(ImageJob::new(&media, &file, ImageOptions { resume, ..Default::default() })?);
    let r = progress::image(&job, &media, t.look);
    let bad = job.map.lock().map(|m| m.len() - m.total(Status::Copied)).unwrap_or(0);
    match r {
        Ok(()) => {
            t.head(tr("The image is ready", "Образ снят"));
            t.line(&format!("  {}", display(&job.path)));
            if bad > 0 {
                t.warn(&trf!("{} could not be read. The rest is in the image.", "Не прочиталось {}. Остальное в образе есть.", size(bad)));
            }
            t.quiet(tr("The disk can be disconnected.", "Диск можно отключить."));
            Ok(Some(job.path.clone()))
        }
        Err(e) => {
            if !matches!(e, Error::Cancelled) {
                t.trouble(&e);
            }
            t.head(tr("The image is not finished", "Образ снят не до конца"));
            t.say(tr("It can be continued from the same place: choose the same disk and the same file.", "Продолжить можно с того же места: выберите тот же диск и тот же файл."));
            Ok(None)
        }
    }
}
