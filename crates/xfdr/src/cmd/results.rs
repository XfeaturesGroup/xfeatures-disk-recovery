//! `scan`, `show`, `recover`, `export`

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{BufWriter, IsTerminal, Write};
use std::path::Path;
use std::sync::Arc;

use xfdr_core::category::Category;
use xfdr_core::entry::{Entry, Kind, Quality};
use xfdr_core::error::{Error, Result};
use xfdr_core::filter::Filter;
use xfdr_core::guard::{self, Verdict};
use xfdr_core::rayon::prelude::*;
use xfdr_core::recover::Job;
use xfdr_core::scan::Scan;
use xfdr_core::{report, session, text};

use super::{next, results as open};
use crate::cli::{FilterArgs, QualityArg, RecoverArgs, ScanArgs, example};
use crate::lang::{count, lang, size, tr};
use crate::progress::{self, Look, kinds, kinds_line};
use crate::term::{self, Cell, Yield, bold, dim, plain};
use crate::{guide, trf, words};

fn lock(scan: &Scan) -> Result<std::sync::RwLockReadGuard<'_, Vec<Entry>>> {
    scan.entries.read().map_err(|_| Error::Internal("lock".into()))
}

/// What is left out unless it is asked for.
struct Hidden {
    service: usize,
    lost: usize,
}

fn hidden(e: &[Entry], f: &Filter) -> Hidden {
    let n = |f: Filter| {
        let m = f.matcher();
        e.par_iter().filter(|e| m.matches(e)).count()
    };
    let least = f.min_quality.unwrap_or(Quality::Lost);
    Hidden {
        service: if f.service == Some(false) { n(Filter { service: Some(true), ..f.clone() }) } else { 0 },
        lost: if least > Quality::Lost { n(Filter { min_quality: None, qualities: vec![Quality::Lost], ..f.clone() }) } else { 0 },
    }
}

impl Hidden {
    /// `taken`: the files are saved rather than shown.
    fn tell(&self, taken: bool) {
        if self.service > 0 {
            let n = count(self.service as u64);
            term::note(&match taken {
                true => trf!("Service files are left out: {}. To take them too: --service", "Служебные файлы пропущены: {}. Взять и их: --service", n),
                false => trf!("Service files are not shown: {}. To see them: --service", "Служебные файлы не показаны: {}. Показать и их: --service", n),
            });
        }
        if self.lost > 0 && !taken {
            let n = count(self.lost as u64);
            term::note(&trf!("Only names are left of others: {}. To see them: --quality lost", "От других остались только имена: {}. Показать и их: --quality lost", n));
        }
    }
}

pub fn scan(source: &str, args: &ScanArgs, filter: &FilterArgs, save: Option<&Path>, limit: usize, as_json: bool, look: Look) -> Result<()> {
    let s = open(source, args.options(), None, look)?;
    if let Some(p) = save {
        // Hours of work are kept before anything else can go wrong.
        session::save(&s, p, false)?;
        if !as_json {
            println!();
            term::say(&trf!("The search is saved: {}", "Поиск записан: {}", p.display()));
        }
    }
    let found = print(&s, &filter.filter(), limit, false, as_json)?;
    if !as_json && found {
        let from = save.map_or_else(|| source.to_string(), |p| p.display().to_string());
        next(&format!("xfdr recover {} -o {}", quoted(&from), example().to));
    }
    Ok(())
}

fn quoted(s: &str) -> String {
    if s.contains(' ') { format!("\"{s}\"") } else { s.into() }
}

/// The list of a disk or of a saved search, for a file or another program.
pub fn list(source: &str, as_json: bool, look: Look) -> Result<()> {
    let filter = Filter { min_quality: Some(Quality::Poor), service: Some(false), ..Default::default() };
    print(&open(source, Default::default(), None, look)?, &filter, 40, false, as_json)?;
    Ok(())
}

pub fn show(path: &str, filter: &FilterArgs, limit: usize, tree: bool, as_json: bool) -> Result<()> {
    if !super::is_session(path) {
        return Err(Error::Unsupported(text!("{} is not a saved search.", "{}: это не сохранённый поиск.", path)));
    }
    if print(&session::load(Path::new(path), None)?, &filter.filter(), limit, tree, as_json)? && !as_json {
        next(&format!("xfdr {}", quoted(path)));
    }
    Ok(())
}

/// Whether there was anything to print.
fn print(s: &Arc<Scan>, f: &Filter, limit: usize, tree: bool, as_json: bool) -> Result<bool> {
    let e = lock(s)?;
    if as_json {
        // Another program is told everything, service files are marked.
        let order = Filter { service: None, ..f.clone() }.apply(&e);
        report::scan_json(BufWriter::new(crate::say::Out), s, order.iter().map(|&i| &e[i as usize]))?;
        return Ok(true);
    }
    let order = f.apply(&e);
    let all = || order.iter().map(|&i| &e[i as usize]);
    let hidden = hidden(&e, f);
    if order.is_empty() {
        term::heading(tr("Nothing suits these conditions", "По этим условиям ничего нет"));
        hidden.tell(false);
        if !s.is_complete() {
            term::note(tr("--deep reads all the free space as well.", "--deep прочитает и всё свободное место."));
        }
        println!();
        return Ok(false);
    }
    let bytes = all().map(|e| e.size).sum();
    term::heading(&trf!("Found: {}, {}", "Нашлось: {}, {}", words::files(order.len() as u64), size(bytes)));
    term::note(&kinds_line(&kinds(all().map(|e| e.category)), 9));
    println!();
    if tree {
        print_tree(&e, &order, limit);
    } else {
        let shown = if limit == 0 { order.len() } else { limit.min(order.len()) };
        let rows: Vec<_> = all().take(shown).map(row).collect();
        // A file or another program gets the names whole.
        let max = if std::io::stdout().is_terminal() { term::width() - 3 } else { usize::MAX / 2 };
        for l in term::columns_within(max, &rows, &[1], &[Yield::Vanish(3, 12), Yield::Shrink(0, 24)]) {
            println!("{l}");
        }
        println!();
        if shown < order.len() {
            term::note(&trf!("{} of {} are shown, all of them: --limit 0", "Показано {} из {}, показать все: --limit 0", count(shown as u64), count(order.len() as u64)));
        }
    }
    hidden.tell(false);
    println!();
    Ok(true)
}

fn row(e: &Entry) -> Vec<Cell> {
    vec![
        Cell(term::clean(&e.path()), bold),
        Cell(size(e.size), plain),
        Cell(words::state(e), plain),
        Cell(e.times.deleted.map(|t| trf!("deleted {}", "удалён {}", words::when(t))).unwrap_or_default(), dim),
    ]
}

#[derive(Default)]
struct Node<'a> {
    dirs: BTreeMap<&'a str, Node<'a>>,
    files: Vec<&'a Entry>,
}

fn print_tree(e: &[Entry], order: &[u32], limit: usize) {
    let mut root = Node::default();
    for &i in order {
        let e = &e[i as usize];
        let mut n = &mut root;
        for part in e.dir.split('/').filter(|p| !p.is_empty()) {
            n = n.dirs.entry(part).or_default();
        }
        if e.kind != Kind::Directory {
            n.files.push(e);
        }
    }
    let mut left = if limit == 0 { usize::MAX } else { limit };
    // Depth-first with an explicit stack: a damaged disk may nest thousands deep.
    let mut todo: Vec<(String, &str, &Node)> = vec![(String::new(), "", &root)];
    while let Some((indent, name, n)) = todo.pop() {
        if left == 0 {
            println!();
            term::note(tr("There is more, everything is shown by: --limit 0", "Это не всё, показать всё: --limit 0"));
            return;
        }
        let inner = if name.is_empty() {
            String::new()
        } else {
            println!("  {indent}{}", bold(&words::folder(name)));
            left -= 1;
            format!("{indent}  ")
        };
        for f in &n.files {
            if left == 0 {
                break;
            }
            println!("  {inner}{}  {}", term::clean(&f.name), dim(&format!("{}, {}", size(f.size), words::state(f))));
            left -= 1;
        }
        todo.extend(n.dirs.iter().rev().map(|(k, d)| (inner.clone(), *k, d)));
    }
    println!();
}

#[allow(clippy::too_many_arguments)]
pub fn recover(source: &str, output: &Path, args: &ScanArgs, filter: &FilterArgs, how: &RecoverArgs, yes: bool, other: Option<&str>, as_json: bool, look: Look) -> Result<()> {
    let hopeless = matches!(filter.quality, QualityArg::Lost);
    let opts = how.options(hopeless);
    // The place is checked before a scan that may take hours.
    if !super::is_session(source) {
        guard::require(&xfdr_core::source::Media::open(source)?, output, opts.force)?;
    }
    let s = open(source, args.options(), other, look)?;
    let (picked, hidden): (Vec<Entry>, Hidden) = {
        let (e, f) = (lock(&s)?, filter.filter());
        (f.apply(&e).iter().map(|&i| e[i as usize].clone()).collect(), hidden(&e, &f))
    };
    if picked.is_empty() && !as_json {
        term::heading(tr("Nothing suits these conditions", "По этим условиям ничего нет"));
        hidden.tell(true);
        println!();
        return Ok(());
    }
    let d = guard::check(&s.media, output);
    if opts.force && d.verdict != Verdict::Safe {
        term::warning(tr(
            "The folder is on the very disk the files disappeared from: writing there destroys them.",
            "Папка лежит на том самом диске, с которого пропали файлы: запись туда их сотрёт.",
        ));
    }
    if !as_json {
        let bytes = picked.iter().map(|e| e.size).sum();
        term::heading(&trf!("To recover: {}, {}", "Спасаем: {}, {}", words::files(picked.len() as u64), size(bytes)));
        term::say(&trf!("Into {}", "Куда: {}", output.display()));
        if let Some(f) = d.free {
            term::note(&trf!("There is {} free there.", "Свободно там {}.", size(f)));
        }
        hidden.tell(true);
        println!();
        if !yes && !term::confirm(tr("Save them?", "Сохранить?")) {
            term::note(tr("Nothing was written. With --yes there will be no question.", "Ничего не записано. С --yes вопроса не будет."));
            return Ok(());
        }
    }
    let job = Arc::new(Job::new(&s.media, output, &picked, opts)?);
    let r = progress::recover(&job, &s.media, picked, look);
    if as_json {
        let results = job.results.lock().map_err(|_| Error::Internal("lock".into()))?;
        let v = serde_json::json!({ "folder": display(&job.root), "files": *results, "leftOut": { "service": hidden.service } });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    } else {
        guide::tell(&job, r.as_ref().err());
        println!();
    }
    r
}

/// Without the `\\?\` that Windows puts before resolved paths.
pub fn display(p: &Path) -> String {
    let s = p.display().to_string();
    match s.strip_prefix(r"\\?\UNC\") {
        Some(r) => format!(r"\\{r}"),
        None => s.strip_prefix(r"\\?\").map(String::from).unwrap_or(s),
    }
}

pub fn export(path: &str, output: &Path, filter: &FilterArgs) -> Result<()> {
    let ext = output.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !matches!(ext.as_str(), "csv" | "json" | "html" | "htm") {
        return Err(Error::Unsupported(text!("The report must be a .csv, .json or .html file.", "Отчёт должен быть файлом .csv, .json или .html.")));
    }
    let s = session::load(Path::new(path), None)?;
    guard::folder_for(&s.media, output, false)?;
    let (e, f) = (lock(&s)?, filter.filter());
    let order = f.apply(&e);
    let mut it = order.iter().map(|&i| &e[i as usize]);
    let mut w = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(output)?);
    match ext.as_str() {
        "csv" => report::entries_csv(&mut w, it)?,
        "json" => report::scan_json(&mut w, &s, it)?,
        _ => report::scan_html(&mut w, lang(), &s, &mut it)?,
    }
    w.flush()?;
    println!();
    term::say(&trf!("The report is ready, {} in it: {}", "Отчёт готов, в нём {}: {}", words::files(order.len() as u64), output.display()));
    hidden(&e, &f).tell(false);
    println!();
    Ok(())
}

pub fn formats(as_json: bool) {
    let list = xfdr_core::carve::catalog();
    if as_json {
        println!("{}", serde_json::to_string_pretty(&list).unwrap_or_default());
        return;
    }
    term::heading(&trf!("{} types of files are recognized by their content", "По содержимому узнаём файлы, видов: {}", list.len()));
    for c in Category::ALL {
        let rows: Vec<_> = list
            .iter()
            .filter(|f| f.category == c)
            .map(|f| {
                let name = crate::lang::format_ru(f.id).filter(|_| crate::lang::is_ru()).unwrap_or(f.name);
                vec![Cell(f.id.into(), bold), Cell(name.into(), plain), Cell(f.extensions.join(" "), dim)]
            })
            .collect();
        if !rows.is_empty() {
            term::note(crate::lang::names::category(c));
            term::columns(&rows, &[], &[Yield::Shrink(2, 12), Yield::Shrink(1, 16)]).iter().for_each(|l| println!("{l}"));
            println!();
        }
    }
    term::note(tr("The words on the left go into --types.", "Слова слева подходят для --types."));
    println!();
}
