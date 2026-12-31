//! Live progress in a plain terminal, and a clean way to interrupt.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use xfdr_core::category::{Category, Family};
use xfdr_core::control::{Control, Level, Stage, cell};
use xfdr_core::entry::{Entry, Kind, Quality, State};
use xfdr_core::error::Result;
use xfdr_core::imaging::ImageJob;
use xfdr_core::recover::Job;
use xfdr_core::scan::Scan;
use xfdr_core::source::Media;
use xfdr_core::summary::Summary;

use crate::lang::{count, duration, lang, names, percent, size, tr};
use crate::term::{self, BAD, BRAND, WARN, bar, bold, dim, rgb};
use crate::{trf, words};

/// How much of the work is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Quiet,
    /// How far it is and what is found.
    Plain,
    /// The map, the speed and the log as well.
    Full,
}

static PRESSED: AtomicU32 = AtomicU32::new(0);
/// How many times Ctrl+C is a request before it is an order.
static PATIENCE: AtomicU32 = AtomicU32::new(0);

/// Ctrl+C ends the program, unless some work has asked for [`patience`].
pub fn catch_interrupt() {
    let _ = ctrlc::set_handler(|| {
        if PRESSED.fetch_add(1, Ordering::SeqCst) >= PATIENCE.load(Ordering::SeqCst) {
            term::restore();
            std::process::exit(130);
        }
    });
}

/// While it lives, the first presses of Ctrl+C only ask the work to stop.
#[must_use]
pub struct Patience(u32);

pub fn patience(presses: u32) -> Patience {
    PRESSED.store(0, Ordering::SeqCst);
    Patience(PATIENCE.swap(presses, Ordering::SeqCst))
}

impl Drop for Patience {
    fn drop(&mut self) {
        PATIENCE.store(self.0, Ordering::SeqCst);
        PRESSED.store(0, Ordering::SeqCst);
    }
}

pub fn interrupted() -> bool {
    PRESSED.load(Ordering::SeqCst) > 0
}

/// Smoothed speed of a growing counter.
pub struct Meter {
    at: Instant,
    last: u64,
    speed: Option<f64>,
}

impl Default for Meter {
    fn default() -> Self {
        Self { at: Instant::now(), last: 0, speed: None }
    }
}

impl Meter {
    /// Units per second.
    pub fn sample(&mut self, now: u64) -> f64 {
        let dt = self.at.elapsed().as_secs_f64();
        if now < self.last {
            // Another stage counts from zero.
            *self = Self { at: Instant::now(), last: now, speed: None };
        } else if dt >= 0.2 {
            let v = (now - self.last) as f64 / dt;
            // Older samples fade within a few seconds.
            let keep = (-dt / 4.0).exp();
            self.speed = Some(self.speed.map_or(v, |s| s * keep + v * (1.0 - keep)));
            self.at = Instant::now();
            self.last = now;
        }
        self.speed.unwrap_or(0.0)
    }
}

/// How long the work will take yet. The speed of the moment is no measure for
/// that: one large file may hold the count for a while. So the last minute
/// says one half and all the time before the other, and a pause says nothing.
#[derive(Default)]
pub struct Forecast {
    stage: Option<Stage>,
    /// Time at work and what was done by then; the oldest is the beginning.
    begun: (f64, u64),
    seen: VecDeque<(f64, u64)>,
}

impl Forecast {
    /// Seconds. Has to be asked again and again while the work goes on.
    pub fn left(&mut self, c: &Control) -> Option<u64> {
        self.after(c.stage(), c.elapsed().as_secs_f64(), c.done.load(Ordering::Relaxed), c.total.load(Ordering::Relaxed))
    }

    fn after(&mut self, stage: Stage, at: f64, done: u64, total: u64) -> Option<u64> {
        const LATELY: f64 = 60.0;
        let last = self.seen.back().copied();
        if self.stage != Some(stage) || last.is_some_and(|l| done < l.1 || at < l.0) {
            *self = Self { stage: Some(stage), begun: (at, done), seen: [(at, done)].into() };
        } else if last.is_none_or(|l| at - l.0 >= 0.5) {
            self.seen.push_back((at, done));
        }
        while self.seen.get(1).is_some_and(|s| at - s.0 >= LATELY) {
            self.seen.pop_front();
        }
        let since = |from: (f64, u64)| (done - from.1) as f64 / (at - from.0).max(0.001);
        if at - self.begun.0 < 2.0 || done == self.begun.1 || total <= done {
            return None;
        }
        let speed = (since(self.begun) + since(self.seen[0])) / 2.0;
        Some(((total - done) as f64 / speed) as u64)
    }
}

/// A block of lines that is redrawn in place.
struct Live {
    lines: usize,
    tty: bool,
    look: Look,
    logged: usize,
    plain_at: Instant,
}

impl Live {
    fn new(look: Look) -> Self {
        let tty = term::can_redraw();
        if tty && look != Look::Quiet {
            eprint!("\x1b[?25l");
        }
        Self { lines: 0, tty, look, logged: 0, plain_at: Instant::now() }
    }

    fn erase(&mut self) {
        if self.lines > 0 {
            eprint!("\x1b[{}A\x1b[0J", self.lines);
            self.lines = 0;
        }
    }

    /// Log lines scroll above the block. Troubles are always told of.
    fn log(&mut self, ctl: &Control) {
        if self.look == Look::Quiet {
            return;
        }
        let all = ctl.log_lines();
        let full = self.look == Look::Full;
        for l in all.iter().skip(self.logged).filter(|l| full || l.level != Level::Info) {
            self.erase();
            let text = term::clean(&l.text.of(lang()));
            eprintln!(
                "  {}",
                match l.level {
                    Level::Info => dim(&text),
                    Level::Warn => rgb(WARN, &text),
                    Level::Error => rgb(BAD, &text),
                }
            );
        }
        self.logged = all.len();
    }

    fn draw(&mut self, lines: &[String]) {
        if self.look == Look::Quiet {
            return;
        }
        if !self.tty {
            // In a file or a pipe: a line now and then.
            if self.plain_at.elapsed() > Duration::from_secs(10) {
                self.plain_at = Instant::now();
                eprintln!("  {}", lines.iter().filter(|l| !l.is_empty()).take(2).map(|l| l.trim()).collect::<Vec<_>>().join("  "));
            }
            return;
        }
        let max = term::width() - 1;
        let mut out = String::new();
        if self.lines > 0 {
            out.push_str(&format!("\x1b[{}A", self.lines));
        }
        for l in lines {
            // A line that wraps would break the redrawing.
            let l = if term::visible(l) > max { cut(l, max) } else { l.clone() };
            out.push_str(&format!("{l}\x1b[0m\x1b[K\n"));
        }
        out.push_str("\x1b[0J");
        self.lines = lines.len();
        eprint!("{out}");
        let _ = std::io::stderr().flush();
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if self.tty && self.look != Look::Quiet {
            self.erase();
            eprint!("\x1b[?25h");
        }
    }
}

fn cut(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut esc = false;
    let mut n = 0;
    for c in s.chars() {
        if c == '\x1b' {
            esc = true;
        }
        if !esc {
            n += unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            if n > max {
                break;
            }
        }
        out.push(c);
        if esc && c == 'm' {
            esc = false;
        }
    }
    out
}

/// The colour of a group of map cells: the most important fact wins.
pub fn cell_color(c: u8) -> (u8, u8, u8) {
    match c {
        c if c & cell::BAD != 0 => BAD,
        c if c & cell::FOUND != 0 => BRAND,
        c if c & cell::DATA != 0 => (120, 120, 128),
        c if c & cell::USED != 0 => (62, 72, 92),
        c if c & (cell::READ | cell::META) != 0 => (72, 72, 76),
        _ => (34, 34, 36),
    }
}

fn map_rows(ctl: &Control, rows: usize) -> Vec<String> {
    let map = ctl.map();
    let w = (term::width() - 6).min(110);
    (0..rows)
        .map(|r| {
            let s: String = (0..w)
                .map(|x| {
                    let (a, b) = ((r * w + x) * map.len() / (w * rows), (r * w + x + 1) * map.len() / (w * rows));
                    rgb(cell_color(map[a..b.max(a + 1)].iter().fold(0, |a, b| a | b)), "■")
                })
                .collect();
            format!("  {s}")
        })
        .collect()
}

fn part(done: u64, total: u64) -> f64 {
    if total == 0 { 0.0 } else { (done as f64 / total as f64).min(1.0) }
}

/// Wide enough to see it move, and no wider.
fn bar_line(part: f64) -> String {
    let w = (term::width() - 10).min(72);
    format!("  {} {}", bar(part, w), bold(&percent((part * 100.0) as u32)))
}

/// What is done, and how long it will take.
fn title(what: &str, left: Option<u64>) -> String {
    let left = left.map(|s| trf!("{} left", "ещё {}", words::lasts(s as f64))).unwrap_or_default();
    format!("  {}  {}", bold(what), dim(&left))
}

fn hint(text: &'static str) -> String {
    format!("  {}", dim(if interrupted() { tr("Stopping…", "Останавливаемся…") } else { text }))
}

/// Runs `work` on another thread and `draw` here until it ends.
fn watch<T: Send + 'static>(look: Look, ctl: &Control, work: impl FnOnce() -> T + Send + 'static, mut draw: impl FnMut() -> Vec<String>) -> T {
    // The first press lets the work put in order what it has, the second does
    // not, and the third is for a program that hangs.
    let _patience = patience(2);
    let mut asked = 0;
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let me = std::thread::current();
    let h = std::thread::spawn(move || {
        let r = work();
        flag.store(true, Ordering::Release);
        me.unpark();
        r
    });
    let mut live = Live::new(look);
    while !done.load(Ordering::Acquire) {
        let pressed = PRESSED.load(Ordering::SeqCst);
        if pressed > asked {
            if pressed == 1 {
                ctl.cancel()
            } else {
                ctl.abort()
            }
            asked = pressed;
        }
        live.log(ctl);
        live.draw(&draw());
        std::thread::park_timeout(Duration::from_millis(120));
    }
    live.log(ctl);
    drop(live);
    match h.join() {
        Ok(r) => r,
        Err(p) => std::panic::resume_unwind(p),
    }
}

/// `name`: what the search is on, as people know it.
pub fn scan(scan: &Arc<Scan>, name: &str, look: Look) -> Result<()> {
    let (s, w) = (scan.clone(), scan.clone());
    let what = trf!("Searching {}", "Ищем на {}", name);
    let (mut meter, mut forecast) = (Meter::default(), Forecast::default());
    let mut tally: (Instant, String) = (Instant::now() - Duration::from_secs(9), String::new());
    watch(
        look,
        &scan.ctl,
        move || w.run(),
        move || {
            let c = &s.ctl;
            let (done, total, stage) = (c.done.load(Ordering::Relaxed), c.total.load(Ordering::Relaxed), c.stage());
            let speed = meter.sample(done);
            if tally.0.elapsed() > Duration::from_millis(700) {
                tally = (Instant::now(), found_line(&s));
            }
            let all = s.progress();
            let left = match stage {
                Stage::Sweep => forecast.left(c),
                _ if all > 0.05 => Some((c.elapsed().as_secs_f64() * (1.0 - all) / all) as u64),
                _ => None,
            };
            let mut v = vec![String::new(), title(&what, left), bar_line(all)];
            if look == Look::Full {
                let mut facts = vec![names::stage(stage).to_string(), duration(c.elapsed().as_secs())];
                if matches!(stage, Stage::Sweep | Stage::Metadata) && total > 1 << 20 {
                    facts.push(trf!("{} of {}", "{} из {}", size(done.min(total)), size(total)));
                    facts.push(format!("{}/{}", size(speed as u64), tr("s", "с")));
                }
                v.push(format!("  {}", dim(&facts.join(", "))));
                v.extend(map_rows(c, 2));
            }
            v.push(tally.1.clone());
            v.push(hint(tr("Ctrl+C stops the search, what was found stays.", "Ctrl+C остановит поиск, найденное останется.")));
            v
        },
    )
}

/// The kinds of what people look for, those with most files first.
pub fn kinds(files: impl Iterator<Item = Category>) -> Vec<(Family, u64)> {
    let mut n = [0u64; Family::ALL.len()];
    files.for_each(|c| n[Family::of(c) as usize] += 1);
    let mut v: Vec<_> = Family::ALL.into_iter().zip(n).filter(|k| k.1 > 0).collect();
    v.sort_by_key(|k| std::cmp::Reverse(k.1));
    v
}

pub fn kinds_line(list: &[(Family, u64)], most: usize) -> String {
    list.iter().take(most).map(|(f, n)| format!("{} {}", words::family(*f).to_lowercase(), count(*n))).collect::<Vec<_>>().join(", ")
}

fn found_line(s: &Scan) -> String {
    let Ok(e) = s.entries.read() else { return String::new() };
    let list = kinds(e.iter().filter(|e| is_wanted(e)).map(|e| e.category));
    let n: u64 = list.iter().map(|k| k.1).sum();
    if n == 0 {
        return format!("  {}", dim(tr("Nothing yet", "Пока ничего")));
    }
    format!("  {} {}", trf!("Found {}:", "Найдено {}:", bold(&count(n))), dim(&kinds_line(&list, 4)))
}

/// What is shown unless something else is asked for: deleted files with
/// something left of them, without those nobody looks for.
pub fn is_wanted(e: &Entry) -> bool {
    e.kind != Kind::Directory && e.state != State::Existing && !e.service && e.quality > Quality::Lost
}

/// Totals over files that are not in their place any more.
pub fn summary(e: &[Entry]) -> Summary {
    use xfdr_core::rayon::prelude::*;
    Summary::of(e.par_iter().filter(|e| e.kind != Kind::Directory && e.state != State::Existing))
}

pub fn recover(job: &Arc<Job>, media: &Media, entries: Vec<Entry>, look: Look) -> Result<()> {
    let (j, w, m) = (job.clone(), job.clone(), media.clone());
    let (mut meter, mut forecast) = (Meter::default(), Forecast::default());
    watch(
        look,
        &job.ctl,
        move || w.run(&m, entries),
        move || {
            let (done, total) = (j.ctl.done.load(Ordering::Relaxed), j.ctl.total.load(Ordering::Relaxed));
            let speed = meter.sample(done);
            let what = trf!("Writing {} of {} files", "Записываем: {} из {}", count(j.files_done.load(Ordering::Relaxed)), count(j.files_total));
            let now = j.current.lock().map(|c| term::clean(&c)).unwrap_or_default();
            let mut v = vec![String::new(), title(&what, forecast.left(&j.ctl)), bar_line(part(done, total))];
            if look == Look::Full {
                v.push(format!("  {}", dim(&format!("{}, {}/{}", size(done), size(speed as u64), tr("s", "с")))));
            }
            v.push(format!("  {}", dim(&term::fit(&now, term::width() - 4))));
            v.push(hint(tr("Ctrl+C stops, what is written stays.", "Ctrl+C остановит запись, записанное останется.")));
            v
        },
    )
}

pub fn image(job: &Arc<ImageJob>, media: &Media, look: Look) -> Result<()> {
    let (j, w, m) = (job.clone(), job.clone(), media.clone());
    let (mut meter, mut forecast) = (Meter::default(), Forecast::default());
    watch(
        look,
        &job.ctl,
        move || w.run(&m),
        move || {
            let (done, total) = (j.ctl.done.load(Ordering::Relaxed), j.ctl.total.load(Ordering::Relaxed));
            let speed = meter.sample(done);
            let mut v = vec![String::new(), title(tr("Making an image", "Снимаем образ"), forecast.left(&j.ctl)), bar_line(part(done, total))];
            v.push(format!("  {}", dim(&format!("{}: {}", names::pass(j.pass()), trf!("{} of {}", "{} из {}", size(done), size(total))))));
            if look == Look::Full {
                v.push(format!("  {}", dim(&format!("{}, {}/{}", duration(j.ctl.elapsed().as_secs()), size(speed as u64), tr("s", "с")))));
                v.extend(map_rows(&j.ctl, 2));
            }
            let errors = j.errors.load(Ordering::Relaxed);
            if errors > 0 {
                v.push(format!("  {}", rgb(WARN, &trf!("Read errors: {}", "Ошибок чтения: {}", count(errors)))));
            }
            v.push(hint(tr("Ctrl+C stops, it can be continued from the same place.", "Ctrl+C остановит, продолжить можно с того же места.")));
            v
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutting_keeps_colours_whole() {
        assert_eq!(cut("\x1b[31mabcdef\x1b[0m", 3), "\x1b[31mabc");
        assert_eq!(cut("abc", 10), "abc");
    }

    #[test]
    fn kinds_come_by_number() {
        let v = kinds([Category::Code, Category::Image, Category::Database, Category::Image, Category::Image].into_iter());
        assert_eq!(v, [(Family::Photo, 3), (Family::Data, 2)]);
        assert_eq!(kinds_line(&v, 1), "photos 3");
    }

    #[test]
    fn meter_restarts_with_a_new_stage() {
        let mut m = Meter { at: Instant::now() - Duration::from_secs(1), last: 0, speed: None };
        assert!(m.sample(1000) > 900.0);
        assert_eq!(m.sample(10), 0.0);
    }

    #[test]
    fn a_forecast_keeps_its_head() {
        let mut f = Forecast::default();
        let total = 1_000_000;
        // A thousand a second, asked twice a second.
        let mut at = 0.0;
        for i in 0..400u64 {
            at = i as f64 / 2.0;
            let left = f.after(Stage::Sweep, at, i * 500, total);
            assert!(if at < 2.0 { left.is_none() } else { left.unwrap().abs_diff(1000 - i / 2) < 3 }, "{at}: {left:?}");
        }
        let done = 399 * 500;
        // One file holds the count for three minutes. That used to make
        // thousands of hours out of a quarter of an hour.
        for i in 1..=360 {
            let left = f.after(Stage::Sweep, at + i as f64 / 2.0, done, total).unwrap();
            assert!((800..3100).contains(&left), "{i}: {left}");
        }
        at += 180.0;
        // In a pause the time at work stands still, and so does the forecast.
        let before = f.after(Stage::Sweep, at, done, total);
        for _ in 0..1000 {
            assert_eq!(f.after(Stage::Sweep, at, done, total), before);
        }
        // Another stage counts from the beginning.
        assert_eq!(f.after(Stage::Checking, at + 1.0, 10, 100), None);
        assert_eq!(f.after(Stage::Checking, at + 11.0, 60, 100), Some(8));
        assert_eq!(f.after(Stage::Checking, at + 12.0, 100, 100), None);
    }
}
