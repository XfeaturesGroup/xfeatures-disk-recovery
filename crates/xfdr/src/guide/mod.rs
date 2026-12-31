//! A talk in plain lines: which disk, which files, where to. The same three
//! steps as in the web interface, for any terminal, a slow line or a screen
//! reader.

mod ask;
mod disks;
mod found;
mod save;

use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::Arc;

use xfdr_core::device::{self, Asked};
use xfdr_core::error::{Error, Result};
use xfdr_core::recover::Job;
use xfdr_core::scan::{Scan, ScanOptions};
use xfdr_core::session;
use xfdr_core::source::Media;

use crate::cmd::{explain, is_session};
use crate::lang::tr;
use crate::progress::{self, Look};
use crate::term::{self, WARN, bold, dim, rgb};
use crate::{sources, words};

pub struct Talk {
    input: Box<dyn BufRead>,
    out: Box<dyn Write>,
    pub look: Look,
}

impl Talk {
    pub fn new(look: Look) -> Self {
        Self { input: Box::new(std::io::BufReader::new(std::io::stdin())), out: Box::new(std::io::stdout()), look }
    }

    /// A line as it is.
    fn line(&mut self, s: &str) {
        let _ = writeln!(self.out, "{s}");
    }

    fn gap(&mut self) {
        self.line("");
    }

    /// A text of any length.
    fn say(&mut self, s: &str) {
        self.line(&term::wrapped(s, 2));
    }

    fn painted(&mut self, s: &str, paint: impl Fn(&str) -> String) {
        for l in term::wrapped(s, 2).lines() {
            self.line(&paint(l));
        }
    }

    fn head(&mut self, s: &str) {
        self.gap();
        self.painted(s, bold);
    }

    fn quiet(&mut self, s: &str) {
        self.painted(s, dim);
    }

    fn warn(&mut self, s: &str) {
        self.painted(s, |l| rgb(WARN, l));
    }

    fn trouble(&mut self, e: &Error) {
        self.painted(&explain(e), |l| rgb(term::BAD, l));
    }

    /// `None` when nobody answers any more.
    fn answer(&mut self) -> Option<String> {
        let _ = write!(self.out, "  {} {}", bold("›"), term::begin_input());
        let _ = self.out.flush();
        let mut s = String::new();
        let n = self.input.read_line(&mut s);
        let _ = write!(self.out, "{}", term::end_input());
        match n {
            Ok(n) if n > 0 => Some(s.trim().trim_start_matches('\u{feff}').into()),
            _ => {
                self.gap();
                None
            }
        }
    }

    /// Enter means `usual`.
    fn yes(&mut self, question: &str, usual: bool) -> bool {
        self.say(&format!("{question} [{}]", if usual { tr("Y/n", "Д/н") } else { tr("y/N", "д/Н") }));
        match self.answer().as_deref().map(str::to_lowercase).as_deref() {
            None => false,
            Some("") => usual,
            Some(s) => ["y", "yes", "д", "да", "1"].contains(&s),
        }
    }
}

/// What was asked for on the command line.
#[derive(Default)]
pub struct Order<'a> {
    pub source: Option<&'a str>,
    pub options: ScanOptions,
    /// Keep the search in this file.
    pub save: Option<&'a Path>,
    /// The disk of a saved search has another name now.
    pub device: Option<&'a str>,
}

enum Next {
    Disks,
    Quit,
}

pub fn run(order: Order, look: Look) -> Result<()> {
    talk(&mut Talk::new(look), order)
}

fn talk(t: &mut Talk, order: Order) -> Result<()> {
    t.head("xfeatures-disk-recovery");
    let mut asked = order.source.map(String::from);
    loop {
        // What was asked for on the command line ends with its error, for the
        // sake of scripts; a choice made here can be made again.
        let named = asked.is_some();
        let Some(source) = (match asked.take() {
            Some(s) => Some(s),
            None => disks::choose(t),
        }) else {
            return Ok(());
        };
        match search(t, &source, named, &order) {
            Ok(Next::Disks) => {}
            Ok(Next::Quit) => return Ok(()),
            Err(e) if named => return Err(e),
            Err(e) => t.trouble(&e),
        }
    }
}

fn search(t: &mut Talk, source: &str, named: bool, order: &Order) -> Result<Next> {
    if is_session(source) {
        let scan = session::load(Path::new(source), order.device)?;
        let name = disks::name_of(scan.media.label());
        return found::talk(t, scan, name, true);
    }
    let media = match Media::open(source) {
        Err(Error::AccessDenied(p)) => return rights(t, source, named, Error::AccessDenied(p)),
        m => m?,
    };
    let name = disks::name_of(media.label());
    if let Some(a) = sources::advice(&media) {
        t.gap();
        if a.failing {
            t.warn(a.text);
            drop(media);
            return failing(t, source, named, order);
        }
        t.quiet(a.text);
        if a.system {
            t.quiet(tr(sources::SYSTEM.0, sources::SYSTEM.1));
        }
    }
    begin(t, media, name, order)
}

fn begin(t: &mut Talk, media: Media, name: String, order: &Order) -> Result<Next> {
    let scan = Scan::new(media, order.options.clone());
    run_scan(t, &scan, &name)?;
    if let Some(p) = order.save {
        // Hours of work are kept before anything else can go wrong.
        session::save(&scan, p, false)?;
        found::tell_kept(t, p);
    }
    found::talk(t, scan, name, order.save.is_some())
}

/// Runs a search to its end or to the first Ctrl+C. After a failure, what was
/// found before it is still worth showing.
fn run_scan(t: &mut Talk, scan: &Arc<Scan>, name: &str) -> Result<()> {
    match progress::scan(scan, name, t.look) {
        Ok(()) => {}
        Err(Error::Cancelled) => {
            t.gap();
            t.quiet(tr("The search was stopped, what was found is here.", "Поиск остановлен, найденное здесь."));
        }
        Err(e) if scan.entries.read().is_ok_and(|e| e.iter().any(progress::is_wanted)) => {
            t.gap();
            t.trouble(&e);
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

/// A failing disk is copied first: the copy can be searched as long as needed.
fn failing(t: &mut Talk, source: &str, named: bool, order: &Order) -> Result<Next> {
    t.gap();
    t.line(&format!("  1  {}", tr("Make an image and search in it", "Снять образ и искать в нём")));
    t.line(&format!("  2  {}", tr("Search on the disk anyway", "Всё равно искать на диске")));
    t.gap();
    match t.answer().as_deref() {
        Some("1" | "") => match save::image(t, source)? {
            Some(p) => begin(t, Media::open(&p.display().to_string())?, disks::name_of(&p.display().to_string()), order),
            None if named => Ok(Next::Quit),
            None => Ok(Next::Disks),
        },
        Some("2") => begin(t, Media::open(source)?, disks::name_of(source), order),
        None => Ok(Next::Quit),
        Some(_) => Ok(Next::Disks),
    }
}

/// Without the rights the only way on is to ask for them, and it is a copy of
/// the program that gets them.
fn rights(t: &mut Talk, source: &str, named: bool, denied: Error) -> Result<Next> {
    if device::is_elevated() {
        // They are given already: something else holds the disk.
        return Err(denied);
    }
    t.gap();
    t.say(tr("Only a program with administrator rights can read a whole disk.", "Прочитать диск целиком может только программа с правами администратора."));
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if !named {
        args.push(source.into());
    }
    if !args.iter().any(|a| a.starts_with("--lang")) {
        args.extend(["--lang".into(), crate::lang::chosen().code().into()]);
    }
    let back = if named { Next::Quit } else { Next::Disks };
    let without = |t: &mut Talk| {
        t.quiet(if cfg!(windows) {
            tr(
                "Without these rights only USB sticks, memory cards and disk images can be searched.",
                "Без этих прав искать можно только на флешках, картах памяти и в образах дисков.",
            )
        } else {
            tr("Without these rights only disk images can be searched.", "Без этих прав искать можно только в образах дисков.")
        })
    };
    if cfg!(windows) {
        let ask = tr("Windows will ask for permission, and the search will go on in a new window. Go on?", "Windows спросит разрешение, и поиск пойдёт в новом окне. Продолжить?");
        if t.yes(ask, true) {
            // The new window begins in a folder of its own.
            if let Ok(d) = std::env::current_dir() {
                args.extend(["--cwd".into(), d.display().to_string()]);
            }
            match device::relaunch_elevated(&args, false)? {
                Asked::Declined => {}
                _ => {
                    t.say(tr("The search goes on in the new window.", "Поиск идёт в новом окне."));
                    return Ok(Next::Quit);
                }
            }
        }
        without(t);
        return Ok(back);
    }
    let me = std::env::current_exe()?;
    if !t.yes(tr("The system will ask for your password. Go on?", "Система спросит пароль. Продолжить?"), true) {
        without(t);
        return Ok(back);
    }
    // Ctrl+C is for the program in the foreground now.
    let _patience = progress::patience(u32::MAX);
    match std::process::Command::new("sudo").arg(&me).args(&args).status() {
        // It has said everything itself.
        Ok(s) => std::process::exit(s.code().unwrap_or(130)),
        Err(_) => {
            t.say(tr("There is no sudo here. Run this as root:", "Программы sudo здесь нет. Запустите от имени root:"));
            t.line(&format!("  su -c '{} {}'", me.display(), args.join(" ")));
            Ok(back)
        }
    }
}

/// An image of a disk, when only the disk was named.
pub fn image(source: &str, look: Look) -> Result<()> {
    let mut t = Talk::new(look);
    match save::image(&mut t, source) {
        Ok(Some(p)) => t.say(&crate::trf!("To search in it: xfdr \"{}\"", "Искать в нём: xfdr \"{}\"", p.display())),
        Ok(None) => {}
        Err(Error::AccessDenied(p)) => {
            rights(&mut t, source, true, Error::AccessDenied(p))?;
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

/// How a recovery went, for a command. Why it has stopped is told when the
/// program ends.
pub fn tell(job: &Job, error: Option<&Error>) {
    save::tell(&mut Talk::new(Look::Plain), job, error);
}

/// `329 files, 52 MB`
fn amount(files: u64, bytes: u64) -> String {
    format!("{}, {}", words::files(files), crate::lang::size(bytes))
}

#[cfg(test)]
mod tests;
