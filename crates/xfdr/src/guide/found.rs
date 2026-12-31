//! Step 2: what was found, by what happened to it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use xfdr_core::category::Family;
use xfdr_core::content::ContentReader;
use xfdr_core::control::now_ms;
use xfdr_core::device;
use xfdr_core::entry::{Entry, Kind, Quality};
use xfdr_core::error::{Error, Result};
use xfdr_core::events::{Event, Events, What};
use xfdr_core::filter::{Filter, natural};
use xfdr_core::scan::{Mode, Scan, ScanVolume};
use xfdr_core::{preview, session};

use super::ask::{Answer, parse};
use super::{Next, Talk, amount, run_scan, save};
use crate::lang::{count, flag, is_ru, size, tr};
use crate::progress::{kinds, kinds_line};
use crate::term::{self, Cell, Yield, bold, clean, columns, dim, plain};
use crate::{sources, trf, words};

/// A search that took longer is worth keeping.
const LONG_MS: u64 = 180_000;

/// What is on the desk: the search and what was done with its files.
pub struct Desk {
    pub scan: Arc<Scan>,
    pub name: String,
    events: Events,
    /// Files saved already, by number.
    pub saved: HashSet<u32>,
    /// Show service files as well…
    service: bool,
    /// …and those of which only the name is left.
    lost: bool,
    /// The search is in a file.
    kept: bool,
}

/// What the list shows.
enum Place {
    All,
    Event(usize),
    Kind(Family),
    Find(String),
}

/// Lines of the list, each with its files by their places among the entries.
struct List {
    lines: Vec<Vec<u32>>,
    /// The events the lines stand for, where they do.
    events: Vec<usize>,
    service: usize,
    lost: usize,
}

pub fn talk(t: &mut Talk, scan: Arc<Scan>, name: String, kept: bool) -> Result<Next> {
    let mut d = Desk { events: Events::default(), scan, name, saved: HashSet::new(), service: false, lost: false, kept };
    d.arrange()?;
    let mut place = Place::All;
    let mut from = 0;
    'list: loop {
        let list = d.list(&place)?;
        let page = term::height().saturating_sub(12).clamp(8, 20);
        from = if from < list.lines.len() { from } else { 0 };
        let end = (from + page).min(list.lines.len());
        d.show(t, &place, &list, from, end)?;
        // A file was looked at, and the list has gone up.
        let mut away = false;
        loop {
            let Some(text) = t.answer() else { return Ok(Next::Quit) };
            let answer = parse(&text);
            let next = match answer {
                Answer::Nothing | Answer::More if end < list.lines.len() => {
                    from = end;
                    continue 'list;
                }
                Answer::Nothing if away => continue 'list,
                Answer::More => {
                    t.quiet(tr("That was all.", "Это всё."));
                    continue;
                }
                // Enter alone does nothing where there is nothing more to show.
                Answer::Nothing => continue,
                Answer::All => (0..list.lines.len()).collect(),
                Answer::Lines(v) => {
                    let missing: Vec<_> = v.iter().filter(|n| **n == 0 || **n > list.lines.len()).collect();
                    match missing.as_slice() {
                        [] => v.iter().map(|n| n - 1).collect(),
                        [n] if v.len() == 1 && **n > 999 => {
                            place = Place::Find(n.to_string());
                            from = 0;
                            continue 'list;
                        }
                        [n, ..] => {
                            t.warn(&trf!("There is no number {} in the list. To look for it in names: \"{}\"", "Номера {} в списке нет. Искать его в именах: «{}»", n, n));
                            continue;
                        }
                    }
                }
                Answer::Open(n) => {
                    let line = n.and_then(|n| n.checked_sub(1)).filter(|n| *n < list.lines.len());
                    match line {
                        None => t.warn(tr("Which number should be opened? For example: open 2", "Какой номер открыть? Например: открыть 2")),
                        Some(n) if list.events.is_empty() => {
                            d.about(t, list.lines[n][0])?;
                            t.quiet(&trf!("To recover it: {}. “back” returns to the list.", "Спасти его: {}. «назад» вернёт к списку.", n + 1));
                            t.gap();
                            away = true;
                        }
                        Some(n) => {
                            place = Place::Event(list.events[n]);
                            from = 0;
                            continue 'list;
                        }
                    }
                    continue;
                }
                Answer::Back if away => continue 'list,
                Answer::Back if matches!(place, Place::All) => {
                    if d.may_leave(t)? && t.yes(tr("Choose another disk? What was found here will be forgotten.", "Выбрать другой диск? Найденное здесь забудется."), false)
                    {
                        return Ok(Next::Disks);
                    }
                    continue 'list;
                }
                Answer::Back => {
                    place = Place::All;
                    from = 0;
                    continue 'list;
                }
                Answer::Deeper => {
                    d.deeper(t)?;
                    place = Place::All;
                    from = 0;
                    continue 'list;
                }
                Answer::Service => {
                    d.service = !d.service;
                    from = 0;
                    continue 'list;
                }
                Answer::Names => {
                    d.lost = !d.lost;
                    from = 0;
                    continue 'list;
                }
                Answer::Keep(p) => {
                    d.keep(t, p.as_deref());
                    continue;
                }
                Answer::Help => {
                    help(t);
                    continue;
                }
                Answer::Quit => {
                    if d.may_leave(t)? {
                        return Ok(Next::Quit);
                    }
                    continue 'list;
                }
                Answer::Kind(f) => {
                    place = Place::Kind(f);
                    from = 0;
                    continue 'list;
                }
                Answer::Find(s) => {
                    place = Place::Find(s);
                    from = 0;
                    continue 'list;
                }
            };
            let chosen: Vec<usize> = next;
            let (files, what) = {
                let e = d.entries()?;
                let files: Vec<Entry> = chosen.iter().flat_map(|&n| &list.lines[n]).map(|&i| e[i as usize].clone()).collect();
                let events: Vec<usize> = match (&place, chosen.as_slice()) {
                    (Place::Event(n), _) => vec![*n],
                    (Place::All, v) => v.iter().map(|&n| list.events[n]).collect(),
                    _ => Vec::new(),
                };
                let one = if let [n] = events[..] { words::event(&d.events.list[n], &d.volumes()).short } else { None };
                (files, one)
            };
            if files.is_empty() {
                continue;
            }
            match save::talk(t, &mut d, files, what.as_deref())? {
                Next::Quit if d.may_leave(t)? => return Ok(Next::Quit),
                _ => continue 'list,
            }
        }
    }
}

impl Desk {
    fn entries(&self) -> Result<std::sync::RwLockReadGuard<'_, Vec<Entry>>> {
        self.scan.entries.read().map_err(|_| Error::Internal("lock".into()))
    }

    fn volumes(&self) -> Vec<ScanVolume> {
        self.scan.volumes.read().map(|v| v.clone()).unwrap_or_default()
    }

    fn arrange(&mut self) -> Result<()> {
        let events = Events::new(&self.entries()?, now_ms());
        self.events = events;
        Ok(())
    }

    fn list(&self, place: &Place) -> Result<List> {
        let e = self.entries()?;
        let filter = Filter { text: if let Place::Find(s) = place { s.clone() } else { String::new() }, ..Default::default() };
        let matcher = filter.matcher();
        let mut l = List { lines: Vec::new(), events: Vec::new(), service: 0, lost: 0 };
        let mut files: Vec<u32> = Vec::new();
        let mut groups: Vec<Vec<u32>> = if matches!(place, Place::All) { vec![Vec::new(); self.events.list.len()] } else { Vec::new() };
        for (i, x) in e.iter().enumerate().filter(|(_, x)| x.kind != Kind::Directory) {
            let event = self.events.of[i] as usize;
            let here = match place {
                Place::All => true,
                Place::Event(n) => event == *n,
                Place::Kind(f) => Family::of(x.category) == *f,
                Place::Find(_) => matcher.matches(x),
            };
            if !here {
                continue;
            }
            if x.service && !self.service {
                l.service += 1;
            } else if x.quality == Quality::Lost && !self.lost {
                l.lost += 1;
            } else if let Some(g) = groups.get_mut(event) {
                g.push(i as u32);
            } else {
                files.push(i as u32);
            }
        }
        for (n, g) in groups.into_iter().enumerate().filter(|(_, g)| !g.is_empty()) {
            l.events.push(n);
            l.lines.push(g);
        }
        if !matches!(place, Place::All) {
            filter.sort(&e, &mut files);
            l.lines = files.into_iter().map(|i| vec![i]).collect();
        }
        Ok(l)
    }

    fn show(&self, t: &mut Talk, place: &Place, l: &List, from: usize, end: usize) -> Result<()> {
        let e = self.entries()?;
        let all = || l.lines.iter().flatten().map(|&i| &e[i as usize]);
        let (files, bytes) = (all().count() as u64, all().map(|e| e.size).sum());
        let volumes = self.volumes();
        if from == 0 {
            let damaged = all().filter(|e| e.quality < Quality::Good).count() as u64;
            let mut text = match place {
                Place::All if is_ru() => format!("На {} нашлось {}", self.name, amount(files, bytes)),
                Place::All => format!("Found {} on {}, {}", words::files(files), self.name, size(bytes)),
                Place::Event(n) => {
                    let n = words::event(&self.events.list[*n], &volumes);
                    format!("{}, {}. {}", n.name, n.about, amount(files, bytes))
                }
                Place::Kind(f) => format!("{}. {}", words::family(*f), amount(files, bytes)),
                Place::Find(s) => trf!("“{}”. {}", "«{}». {}", clean(s), amount(files, bytes)),
            };
            if damaged > 0 {
                let n = count(damaged);
                let word = words::form(damaged, ["", ""], ["повреждён", "повреждены", "повреждены"]);
                text.push_str(&if is_ru() { format!(", из них {n} {word}") } else { format!(", {n} damaged") });
            }
            if files == 0 {
                text = match place {
                    Place::All => trf!("Nothing was found on {}.", "На {} ничего не нашлось.", self.name),
                    _ => tr("Nothing like that among what was found.", "Среди найденного такого нет.").into(),
                };
                if matches!(place, Place::All) && volumes.iter().any(|v| v.fs.as_ref().is_some_and(|f| f.kind.is_encrypted())) {
                    text = format!("{text} {}", tr(sources::LOCKED.0, sources::LOCKED.1));
                }
            }
            t.head(&text);
        }
        t.gap();
        let rows: Vec<Vec<Cell>> = (from..end)
            .map(|n| {
                let list = &l.lines[n];
                match l.events.get(n) {
                    Some(&x) => self.event_row(n, &self.events.list[x], list, &e, &volumes),
                    None => self.file_row(n, &e[list[0] as usize], place),
                }
            })
            .collect();
        let yields = if l.events.is_empty() { &[Yield::Vanish(5, 14), Yield::Vanish(4, 12), Yield::Shrink(1, 16)][..] } else { &[Yield::Vanish(5, 14), Yield::Shrink(1, 16)] };
        for line in columns(&rows, if l.events.is_empty() { &[0, 2] } else { &[0, 3, 4] }, yields) {
            t.line(&line);
        }
        self.hints(t, place, l, end);
        Ok(())
    }

    fn event_row(&self, n: usize, event: &Event, files: &[u32], e: &[Entry], volumes: &[ScanVolume]) -> Vec<Cell> {
        let name = words::event(event, volumes);
        let of = || files.iter().map(|&i| &e[i as usize]);
        let saved = of().filter(|e| self.saved.contains(&e.id)).count();
        let damaged = of().filter(|e| e.quality < Quality::Good).count();
        let note = if saved == files.len() {
            tr("recovered", "спасено").into()
        } else if saved > 0 {
            trf!("{} recovered", "спасено {}", count(saved as u64))
        } else {
            let what = if event.what == What::Nameless || of().take(3).any(|e| Family::of(e.category) == Family::Photo) {
                kinds_line(&kinds(of().map(|e| e.category)), 3)
            } else {
                examples(of())
            };
            if damaged > 0 { trf!("{} damaged; {}", "повреждено {}; {}", count(damaged as u64), what) } else { what }
        };
        vec![
            Cell((n + 1).to_string(), bold),
            Cell(name.name, bold),
            Cell(name.about, plain),
            Cell(words::files(files.len() as u64), plain),
            Cell(size(of().map(|e| e.size).sum()), plain),
            Cell(note, dim),
        ]
    }

    fn file_row(&self, n: usize, e: &Entry, place: &Place) -> Vec<Cell> {
        // In a folder, only the way below it is worth telling.
        let top = if let Place::Event(n) = place { &*self.events.list[*n].path } else { "" };
        let dir = e.dir.strip_prefix(top).filter(|_| !top.is_empty()).map(|d| d.trim_start_matches('/')).unwrap_or(&e.dir);
        vec![
            Cell((n + 1).to_string(), bold),
            Cell(clean(&e.name), bold),
            Cell(size(e.size), plain),
            Cell(if self.saved.contains(&e.id) { tr("recovered", "спасён").into() } else { words::state(e) }, plain),
            Cell(e.times.deleted.map(words::when).unwrap_or_default(), dim),
            Cell(words::folder(dir), dim),
        ]
    }

    fn hints(&self, t: &mut Talk, place: &Place, l: &List, end: usize) {
        let mut v: Vec<String> = Vec::new();
        if end < l.lines.len() {
            v.push(trf!("{} of {} shown, Enter for more.", "Показано {} из {}, дальше: Enter.", count(end as u64), count(l.lines.len() as u64)));
        }
        if end == l.lines.len() {
            let of = |n: usize, en, ru, word| (n > 0).then(|| (format!("{} {}", count(n as u64), words::form(n as u64, en, ru)), word));
            let hidden: Vec<(String, &str)> = [
                of(l.service, ["service file", "service files"], ["служебный файл", "служебных файла", "служебных файлов"], tr("“service”", "«служебные»")),
                of(l.lost, ["name without content", "names without content"], ["имя без содержимого", "имени без содержимого", "имён без содержимого"], tr("“names”", "«имена»")),
            ]
            .into_iter()
            .flatten()
            .collect();
            if !hidden.is_empty() {
                let (what, how): (Vec<_>, Vec<_>) = hidden.into_iter().unzip();
                v.push(trf!("Hidden: {}. To see them: {}.", "Спрятано: {}. Показать: {}.", what.join(", "), how.join(", ")));
            }
            if matches!(place, Place::All) && !self.scan.is_complete() {
                v.push(self.how_deeper());
            }
        }
        if !v.is_empty() {
            t.gap();
            v.iter().for_each(|s| t.quiet(s));
        }
        t.gap();
        if l.lines.is_empty() {
            t.say(tr("A part of a name finds files, “back” returns, “exit” closes. All commands: ?", "Часть имени найдёт файлы, «назад» вернёт, «выход» закроет. Все команды: ?"));
            return;
        }
        t.painted(tr("What should be recovered?", "Что спасти?"), bold);
        let open = if l.events.is_empty() {
            tr("“back” returns to everything found.", "«назад» вернёт ко всему найденному.")
        } else {
            tr("“open 1” shows what is inside.", "«открыть 1» покажет, что внутри.")
        };
        t.say(&trf!(
            "Numbers (1, 3-5) or “all”. A part of a name or *.docx finds files. {} All commands: ?",
            "Номера (1, 3-5) или «всё». Часть имени или *.docx найдёт файлы. {} Все команды: ?",
            open
        ));
    }

    fn how_deeper(&self) -> String {
        if self.scan.opts.mode != Mode::Quick {
            return tr("Not all of the disk is read. “deeper” goes on from the same place.", "Диск прочитан не весь. «глубже» продолжит с того же места.").into();
        }
        let all = device::list();
        let label = self.scan.media.label();
        let target = all.iter().find(|d| d.path.eq_ignore_ascii_case(label));
        let time = target.map(|v| {
            let disk = v.extents.first().and_then(|e| all.iter().find(|d| d.path.eq_ignore_ascii_case(&e.disk))).unwrap_or(v);
            trf!(", about {}", ", это примерно {}", words::lasts(sources::expected(disk, v, Mode::Deep)))
        });
        trf!(
            "Not what you need? “deeper” reads all the free space{} and adds what has no name left.",
            "Нужного нет? «глубже» прочитает всё свободное место{} и добавит то, от чего не осталось имени.",
            time.unwrap_or_default()
        )
    }

    fn deeper(&mut self, t: &mut Talk) -> Result<()> {
        if self.scan.is_complete() {
            t.quiet(tr("The whole disk is read already.", "Диск уже прочитан целиком."));
            return Ok(());
        }
        let mut opts = self.scan.opts.clone();
        if opts.mode == Mode::Quick {
            opts.mode = Mode::Deep;
        }
        let next = self.scan.deeper(opts)?;
        let before = self.entries()?.len();
        run_scan(t, &next, &self.name)?;
        self.scan = next;
        self.saved = self.saved.iter().map(|&i| self.scan.heir(i)).collect();
        self.kept = false;
        self.arrange()?;
        if self.entries()?.len() == before {
            t.gap();
            t.quiet(tr("Nothing new was found.", "Нового не нашлось."));
        }
        Ok(())
    }

    /// Everything about one file, and its beginning if it is a text.
    fn about(&self, t: &mut Talk, i: u32) -> Result<()> {
        let e = self.entries()?[i as usize].clone();
        t.head(&clean(&e.name));
        t.gap();
        let time = |v: Option<i64>| v.map(words::when);
        let facts = [
            (tr("Was in", "Лежал в"), Some(words::folder(&e.dir)).filter(|d| !d.is_empty())),
            (tr("Size", "Размер"), Some(size(e.size))),
            (tr("Picture", "Снимок"), (e.dims != [0; 2]).then(|| format!("{} × {}", e.dims[0], e.dims[1]))),
            (tr("Deleted", "Удалён"), time(e.times.deleted)),
            (tr("Changed", "Изменён"), time(e.times.modified)),
            (tr("Created", "Создан"), time(e.times.created)),
            (tr("Found as", "Найден как"), Some(clean(&e.origin))),
        ];
        let rows: Vec<Vec<Cell>> = facts.into_iter().filter_map(|(k, v)| Some(vec![Cell(k.into(), dim), Cell(v?, plain)])).collect();
        for l in columns(&rows, &[], &[Yield::Shrink(1, 20)]) {
            t.line(&l);
        }
        t.gap();
        t.say(&words::verdict(&e));
        let why: Vec<&str> = e.flags.names().into_iter().map(flag).filter(|s| !s.is_empty()).collect();
        if !why.is_empty() {
            t.quiet(&trf!("In detail: {}.", "Подробно: {}.", why.join("; ")));
        }
        if e.quality > Quality::Lost {
            let head = ContentReader::new(&self.scan.media, &e).head(2048);
            if let Some(x) = preview::text(&head) {
                t.gap();
                for l in x.text.lines().take(8) {
                    t.line(&format!("  {}", dim(&term::fit(&clean(&l.replace('\t', "    ")), term::width() - 3))));
                }
            }
        }
        t.gap();
        Ok(())
    }

    /// Before a long search is thrown away it is offered to be kept. `false`:
    /// the person has changed their mind.
    fn may_leave(&mut self, t: &mut Talk) -> Result<bool> {
        if self.kept || self.scan.elapsed_ms() < LONG_MS || self.entries()?.is_empty() {
            return Ok(true);
        }
        let took = words::lasts(self.scan.elapsed_ms() as f64 / 1000.0);
        if t.yes(&trf!("The search took {}. Save it, so as not to search again?", "Поиск занял {}. Сохранить его, чтобы не искать заново?", took), true)
        {
            self.keep(t, None);
        }
        // Asked once, whatever came of it.
        self.kept = true;
        Ok(true)
    }

    fn keep(&mut self, t: &mut Talk, to: Option<&str>) {
        let path = match to {
            Some(p) => PathBuf::from(p.trim_matches('"')),
            None => match save::place(t, &self.scan.media, 0) {
                Some(dir) => {
                    let name = xfdr_core::recover::sanitize(&self.name, true).replace(['.', ':'], "");
                    dir.join(format!("{} {}", name.trim(), words::date(now_ms())))
                }
                None => return,
            },
        };
        let path = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xfdr")) { path } else { PathBuf::from(format!("{}.xfdr", path.display())) };
        match session::save(&self.scan, &path, false) {
            Ok(()) => {
                self.kept = true;
                tell_kept(t, &path);
            }
            Err(e) => t.trouble(&e),
        }
    }
}

pub fn tell_kept(t: &mut Talk, path: &Path) {
    t.gap();
    t.say(&trf!("The search is saved: {}", "Поиск записан: {}", path.display()));
    t.quiet(&trf!("To open it later without a new search: xfdr \"{}\"", "Открыть его потом без нового поиска: xfdr \"{}\"", path.display()));
}

/// The first few names.
fn examples<'a>(files: impl Iterator<Item = &'a Entry>) -> String {
    let mut v: Vec<&Entry> = files.take(5000).collect();
    v.sort_by(|a, b| natural(&a.name, &b.name));
    v.iter().take(3).map(|e| clean(&e.name)).collect::<Vec<_>>().join(", ")
}

fn help(t: &mut Talk) {
    t.gap();
    let rows = [
        (tr("1, 3-5", "1, 3-5"), tr("recover these lines", "спасти эти строки")),
        (tr("all", "всё"), tr("recover everything in the list", "спасти всё, что в списке")),
        (tr("open 2", "открыть 2"), tr("what is inside, or everything about a file", "что внутри, а для файла все сведения о нём")),
        (tr("contract, *.docx", "договор, *.docx"), tr("find files by a part of the name", "найти файлы по части имени")),
        (tr("photos, videos, documents", "фото, видео, документы"), tr("files of one kind; also: sound, mail, archives, code", "файлы одного вида; ещё: звук, почта, архивы, код")),
        (tr("more, or Enter", "ещё, или Enter"), tr("the next lines", "следующие строки")),
        (tr("back", "назад"), tr("to everything found, from there to the disks", "ко всему найденному, оттуда к дискам")),
        (tr("deeper", "глубже"), tr("search on, what was found stays", "искать дальше, найденное останется")),
        (tr("service, names", "служебные, имена"), tr("show or hide service files and names without content", "показать или спрятать служебные файлы и имена без содержимого")),
        (tr("save search", "сохранить поиск"), tr("into a file, to open it later", "в файл, чтобы открыть потом")),
        (tr("exit", "выход"), tr("close the program", "закрыть программу")),
    ];
    let rows: Vec<Vec<Cell>> = rows.into_iter().map(|(a, b)| vec![Cell(a.into(), bold), Cell(b.into(), plain)]).collect();
    for l in columns(&rows, &[], &[Yield::Shrink(1, 20)]) {
        t.line(&l);
    }
    t.gap();
}
