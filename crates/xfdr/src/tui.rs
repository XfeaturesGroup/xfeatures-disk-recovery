//! The terminal interface: disks → scan → files → recovery.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};
use xfdr_core::category::Category;
use xfdr_core::content::ContentReader;
use xfdr_core::control::{Level, Stage};
use xfdr_core::device::{self, Device, DeviceKind};
use xfdr_core::entry::{Entry, Kind, Quality, State};
use xfdr_core::error::{Error, Result};
use xfdr_core::filter::{Filter, SortKey};
use xfdr_core::guard::{self, Destination, Verdict};
use xfdr_core::health::Health;
use xfdr_core::recover::{Job, Outcome, RecoverOptions};
use xfdr_core::scan::{Mode, Scan, ScanOptions, Status};
use xfdr_core::source::Media;
use xfdr_core::summary::Summary;
use xfdr_core::{preview, session};

use crate::cmd::{self, explain};
use crate::lang::{count, date, duration, flag, lang, names, percent, size, tr};
use crate::progress::{Forecast, Meter, cell_color, summary};
use crate::{places, sources, term, trf, words};

const BRAND: Color = Color::Rgb(term::BRAND.0, term::BRAND.1, term::BRAND.2);
const DIM: Color = Color::Rgb(140, 140, 146);
const LINE: Color = Color::Rgb(58, 58, 62);

fn color(c: (u8, u8, u8)) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

struct DiskRow {
    dev: Device,
    health: Option<Health>,
    depth: u8,
}

enum Page {
    Disks,
    Scan,
    Files,
    Recover,
}

/// A line of text being typed.
#[derive(Default)]
struct Input {
    text: String,
    at: usize,
}

impl Input {
    fn new(s: &str) -> Self {
        Self { text: s.into(), at: s.chars().count() }
    }

    fn byte(&self) -> usize {
        self.text.char_indices().nth(self.at).map_or(self.text.len(), |c| c.0)
    }

    fn key(&mut self, k: KeyCode) {
        match k {
            KeyCode::Char(c) => {
                self.text.insert(self.byte(), c);
                self.at += 1;
            }
            KeyCode::Backspace if self.at > 0 => {
                self.at -= 1;
                self.text.remove(self.byte());
            }
            KeyCode::Delete if self.at < self.text.chars().count() => {
                self.text.remove(self.byte());
            }
            KeyCode::Left => self.at = self.at.saturating_sub(1),
            KeyCode::Right => self.at = (self.at + 1).min(self.text.chars().count()),
            KeyCode::Home => self.at = 0,
            KeyCode::End => self.at = self.text.chars().count(),
            _ => {}
        }
    }

    fn line(&self) -> Line<'static> {
        let i = self.byte();
        let (a, b) = self.text.split_at(i);
        let mut rest = b.chars();
        let under = rest.next().map(String::from).unwrap_or(" ".into());
        Line::from(vec![Span::raw(a.to_string()), Span::styled(under, Style::new().bg(BRAND).fg(Color::Black)), Span::raw(rest.collect::<String>())])
    }
}

enum Ask {
    /// Path of an image or saved results to open.
    Open(Input),
    Search(Input),
    SaveTo(Input),
    Help,
    Message(String),
    Quit,
}

struct Recovery {
    dest: Input,
    check: Option<Destination>,
    checked: String,
    job: Option<Arc<Job>>,
    thread: Option<JoinHandle<Result<()>>>,
    meter: Meter,
    files: Vec<u32>,
    bytes: u64,
    error: Option<String>,
}

pub struct App {
    page: Page,
    ask: Option<Ask>,
    disks: Vec<DiskRow>,
    disk: usize,
    scan: Option<Arc<Scan>>,
    thread: Option<JoinHandle<()>>,
    meter: Meter,
    forecast: Forecast,
    tally: Option<(Instant, Summary)>,
    filter: Filter,
    category: usize,
    order: Vec<u32>,
    ordered_at: Option<(Instant, usize)>,
    row: TableState,
    marked: HashSet<u32>,
    peek: Option<(u32, Vec<String>)>,
    recovery: Option<Recovery>,
    quit: bool,
}

/// Volumes and partitions that live on a disk.
fn children<'a>(all: &'a [Device], disk: &Device) -> Vec<&'a Device> {
    let mut v: Vec<&Device> = all
        .iter()
        .filter(|d| d.kind != DeviceKind::Disk && d.kind != DeviceKind::ShadowCopy)
        .filter(|d| d.parent.as_deref() == Some(&disk.path) || d.extents.iter().any(|e| e.disk == disk.path))
        .collect();
    v.sort_by_key(|d| d.extents.first().map_or(0, |e| e.offset));
    v
}

fn disks() -> Vec<DiskRow> {
    let list = device::list();
    let mut out = Vec::new();
    for d in list.iter().filter(|d| d.kind == DeviceKind::Disk && d.size > 0) {
        out.push(DiskRow { dev: d.clone(), health: device::health(&d.path), depth: 0 });
        out.extend(children(&list, d).into_iter().map(|v| DiskRow { dev: v.clone(), health: None, depth: 1 }));
    }
    let seen: HashSet<String> = out.iter().map(|r| r.dev.path.clone()).collect();
    out.extend(list.into_iter().filter(|d| d.kind != DeviceKind::ShadowCopy && d.size > 0 && !seen.contains(&d.path)).map(|dev| DiskRow { dev, health: None, depth: 0 }));
    out
}

pub fn run(source: Option<&str>) -> Result<()> {
    let mut app = App {
        page: Page::Disks,
        ask: None,
        disks: disks(),
        disk: 0,
        scan: None,
        thread: None,
        meter: Meter::default(),
        forecast: Forecast::default(),
        tally: None,
        filter: Filter { min_quality: Some(Quality::Poor), service: Some(false), ..Default::default() },
        category: 0,
        order: Vec::new(),
        ordered_at: None,
        row: TableState::default(),
        marked: HashSet::new(),
        peek: None,
        recovery: None,
        quit: false,
    };
    // The first volume is a better start than the whole disk.
    app.disk = app.disks.iter().position(|d| d.dev.kind != DeviceKind::Disk && !d.dev.mounts.is_empty() && !d.dev.system).unwrap_or(0);
    if let Some(s) = source {
        app.open(s, Mode::Quick)?;
    }
    let mut t = ratatui::init();
    let r = (|| -> Result<()> {
        while !app.quit {
            app.tick();
            t.draw(|f| app.draw(f))?;
            if event::poll(Duration::from_millis(100))? {
                match event::read()? {
                    // Windows reports releases too.
                    Event::Key(k) if k.kind != KeyEventKind::Release => app.key(k),
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    ratatui::restore();
    if let Some(s) = &app.scan {
        s.ctl.abort();
    }
    if let Some(j) = app.recovery.as_ref().and_then(|r| r.job.as_ref()) {
        j.ctl.abort();
    }
    app.join();
    r
}

const CATEGORIES: [Option<Category>; 9] = [
    None,
    Some(Category::Image),
    Some(Category::Video),
    Some(Category::Audio),
    Some(Category::Document),
    Some(Category::Archive),
    Some(Category::Code),
    Some(Category::Database),
    Some(Category::Other),
];
const SORTS: [(SortKey, bool); 5] = [(SortKey::Path, false), (SortKey::Size, true), (SortKey::Modified, true), (SortKey::Deleted, true), (SortKey::Quality, true)];

impl App {
    fn join(&mut self) {
        if let Some(h) = self.recovery.as_mut().and_then(|r| r.thread.take()) {
            let _ = h.join();
        }
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }

    fn open(&mut self, source: &str, mode: Mode) -> Result<()> {
        let scan = if cmd::is_session(source) {
            session::load(std::path::Path::new(source), None)?
        } else {
            let s = Scan::new(Media::open(source)?, ScanOptions { mode, ..Default::default() });
            let w = s.clone();
            self.thread = Some(std::thread::spawn(move || {
                let _ = w.run();
            }));
            s
        };
        self.page = if scan.status() == Status::Running { Page::Scan } else { Page::Files };
        self.scan = Some(scan);
        (self.meter, self.forecast) = Default::default();
        self.tally = None;
        self.ordered_at = None;
        self.order.clear();
        self.marked.clear();
        self.peek = None;
        self.recovery = None;
        self.row = TableState::default().with_selected(0);
        Ok(())
    }

    fn try_open(&mut self, source: &str, mode: Mode) {
        if let Err(e) = self.open(source, mode) {
            self.ask = Some(Ask::Message(explain(&e)));
        }
    }

    fn running(&self) -> bool {
        self.scan.as_ref().is_some_and(|s| s.status() == Status::Running)
    }

    fn tick(&mut self) {
        let Some(s) = self.scan.clone() else { return };
        let running = s.status() == Status::Running;
        let old = |t: &Option<(Instant, Summary)>| t.as_ref().is_none_or(|t| t.0.elapsed() > Duration::from_millis(800));
        if old(&self.tally)
            && let Ok(e) = s.entries.read()
        {
            self.tally = Some((Instant::now(), summary(&e)));
        }
        if matches!(self.page, Page::Files) {
            let n = s.entries.read().map(|e| e.len()).unwrap_or(0);
            // While the scan goes on, the list follows it at an easy pace.
            let stale = match self.ordered_at {
                None => true,
                Some((t, k)) => running && k != n && t.elapsed() > Duration::from_secs(2),
            };
            if stale {
                self.reorder();
            }
        }
        if let Some(r) = &mut self.recovery {
            if r.job.is_none() && r.checked != r.dest.text {
                r.checked = r.dest.text.clone();
                r.check = (!r.checked.trim().is_empty()).then(|| guard::check(&s.media, std::path::Path::new(r.checked.trim())));
            }
            if r.thread.as_ref().is_some_and(JoinHandle::is_finished)
                && let Some(Ok(Err(e))) = r.thread.take().map(JoinHandle::join)
            {
                r.error = Some(explain(&e));
            }
        }
    }

    fn reorder(&mut self) {
        let Some(s) = &self.scan else { return };
        let Ok(e) = s.entries.read() else { return };
        self.filter.categories = match CATEGORIES[self.category] {
            Some(Category::Other) => vec![Category::Other, Category::System, Category::Font, Category::Executable, Category::Mail],
            Some(c) => vec![c],
            None => Vec::new(),
        };
        // Numbers of entries, not positions: they stay valid.
        self.order = self.filter.apply(&e).into_iter().map(|i| e[i as usize].id).collect();
        self.ordered_at = Some((Instant::now(), e.len()));
        let max = self.order.len().saturating_sub(1);
        self.row.select(Some(self.row.selected().unwrap_or(0).min(max)));
    }

    fn current(&self) -> Option<Entry> {
        let id = *self.order.get(self.row.selected()?)?;
        let s = self.scan.as_ref()?;
        let e = s.entries.read().ok()?;
        Scan::by_id(&e, id).cloned()
    }

    // ---- keys ---------------------------------------------------------------

    fn key(&mut self, k: KeyEvent) {
        if k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c')) {
            self.leave();
            return;
        }
        if let Some(a) = self.ask.take() {
            self.ask = self.answer(a, k.code);
            return;
        }
        let typing = matches!(self.page, Page::Recover) && self.recovery.as_ref().is_some_and(|r| r.job.is_none());
        match k.code {
            KeyCode::Char('?') | KeyCode::F(1) if !typing => self.ask = Some(Ask::Help),
            KeyCode::Char('q') if !typing => self.leave(),
            c => match self.page {
                Page::Disks => self.key_disks(c),
                Page::Scan => self.key_scan(c),
                Page::Files => self.key_files(c),
                Page::Recover => self.key_recover(c),
            },
        }
    }

    /// Asks before throwing away work.
    fn leave(&mut self) {
        let busy = self.running() || self.recovery.as_ref().is_some_and(|r| r.thread.is_some());
        if busy || self.scan.is_some() { self.ask = Some(Ask::Quit) } else { self.quit = true }
    }

    fn answer(&mut self, a: Ask, k: KeyCode) -> Option<Ask> {
        match (a, k) {
            (Ask::Quit, KeyCode::Char('y' | 'д' | 'Y' | 'Д') | KeyCode::Enter) => {
                self.quit = true;
                None
            }
            (Ask::Quit | Ask::Help | Ask::Message(_), _) | (_, KeyCode::Esc) => None,
            (Ask::Open(i), KeyCode::Enter) => {
                self.try_open(i.text.trim().trim_matches('"'), Mode::Quick);
                self.ask.take()
            }
            (Ask::Search(i), KeyCode::Enter) => {
                self.filter.text = i.text;
                self.ordered_at = None;
                None
            }
            (Ask::SaveTo(i), KeyCode::Enter) => {
                let p = PathBuf::from(i.text.trim().trim_matches('"'));
                let s = self.scan.as_ref()?;
                Some(Ask::Message(match session::save(s, &p, false) {
                    Ok(()) => trf!("Saved. Open it later: xfdr tui {}", "Сохранено. Открыть позже: xfdr tui {}", p.display()),
                    Err(e) => explain(&e),
                }))
            }
            (Ask::Open(mut i), k) => {
                i.key(k);
                Some(Ask::Open(i))
            }
            (Ask::Search(mut i), k) => {
                i.key(k);
                // The list answers while the words are typed.
                self.filter.text = i.text.clone();
                self.ordered_at = None;
                Some(Ask::Search(i))
            }
            (Ask::SaveTo(mut i), k) => {
                i.key(k);
                Some(Ask::SaveTo(i))
            }
        }
    }

    fn key_disks(&mut self, k: KeyCode) {
        let last = self.disks.len().saturating_sub(1);
        let mode = match k {
            KeyCode::Up | KeyCode::Char('k') => {
                self.disk = self.disk.saturating_sub(1);
                return;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.disk = (self.disk + 1).min(last);
                return;
            }
            KeyCode::Char('r') => {
                self.disks = disks();
                self.disk = self.disk.min(self.disks.len().saturating_sub(1));
                return;
            }
            KeyCode::Char('o') => {
                self.ask = Some(Ask::Open(Input::default()));
                return;
            }
            KeyCode::Tab if self.scan.is_some() => {
                self.page = if self.running() { Page::Scan } else { Page::Files };
                return;
            }
            KeyCode::Enter => Mode::Quick,
            KeyCode::Char('d') => Mode::Deep,
            KeyCode::Char('c') => Mode::Carve,
            _ => return,
        };
        if self.running() {
            self.ask = Some(Ask::Message(tr("A scan is already running: Tab shows it", "Сканирование уже идёт: Tab покажет его").into()));
        } else if let Some(d) = self.disks.get(self.disk) {
            // By letter where there is one: people know it better.
            let p = d.dev.path.clone();
            self.try_open(&p, mode);
        }
    }

    fn key_scan(&mut self, k: KeyCode) {
        let Some(s) = &self.scan else { return };
        match k {
            KeyCode::Char('p' | ' ') => s.ctl.set_paused(!s.ctl.is_paused()),
            KeyCode::Char('s') if s.status() == Status::Running => s.ctl.cancel(),
            KeyCode::Enter | KeyCode::Tab => self.page = Page::Files,
            KeyCode::Esc => self.page = Page::Disks,
            _ => {}
        }
    }

    fn key_files(&mut self, k: KeyCode) {
        let n = self.order.len();
        let at = self.row.selected().unwrap_or(0);
        let mut go = |to: usize| self.row.select(Some(to.min(n.saturating_sub(1))));
        match k {
            KeyCode::Esc if self.peek.is_some() => self.peek = None,
            KeyCode::Esc => self.page = if self.running() { Page::Scan } else { Page::Disks },
            KeyCode::Up | KeyCode::Char('k') => go(at.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => go(at + 1),
            KeyCode::PageUp => go(at.saturating_sub(20)),
            KeyCode::PageDown => go(at + 20),
            KeyCode::Home => go(0),
            KeyCode::End => go(n),
            KeyCode::Char(' ') => {
                if let Some(id) = self.order.get(at).copied()
                    && !self.marked.remove(&id)
                {
                    self.marked.insert(id);
                }
                self.row.select(Some((at + 1).min(n.saturating_sub(1))));
            }
            KeyCode::Char('a') => {
                if self.order.iter().all(|i| self.marked.contains(i)) {
                    self.order.iter().for_each(|i| {
                        self.marked.remove(i);
                    });
                } else {
                    self.marked.extend(self.order.iter());
                }
            }
            KeyCode::Char('/') => self.ask = Some(Ask::Search(Input::new(&self.filter.text))),
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => self.turn(1),
            KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => self.turn(CATEGORIES.len() - 1),
            KeyCode::Char('o') => {
                let i = SORTS.iter().position(|s| s.0 == self.filter.sort).unwrap_or(0);
                (self.filter.sort, self.filter.desc) = SORTS[(i + 1) % SORTS.len()];
                self.ordered_at = None;
            }
            KeyCode::Char('g') => {
                (self.filter.min_quality, self.filter.service) = match self.filter.min_quality {
                    Some(Quality::Poor) => (Some(Quality::Good), Some(false)),
                    Some(Quality::Good) => (Some(Quality::Lost), None),
                    _ => (Some(Quality::Poor), Some(false)),
                };
                self.ordered_at = None;
            }
            KeyCode::Enter => self.look(),
            KeyCode::Char('s') if !self.running() => self.ask = Some(Ask::SaveTo(Input::new(&format!("scan-{}.xfdr", chrono::Local::now().format("%Y-%m-%d"))))),
            KeyCode::Char('r') => self.prepare(),
            _ => {}
        }
    }

    fn turn(&mut self, by: usize) {
        self.category = (self.category + by) % CATEGORIES.len();
        self.row.select(Some(0));
        self.ordered_at = None;
    }

    fn look(&mut self) {
        let (Some(e), Some(s)) = (self.current(), &self.scan) else { return };
        if self.peek.as_ref().is_some_and(|p| p.0 == e.id) {
            self.peek = None;
            return;
        }
        let head = ContentReader::new(&s.media, &e).head(4096);
        let lines = match preview::text(&head) {
            Some(t) => t.text.lines().take(60).map(|l| term::clean(&l.replace('\t', "    "))).collect(),
            None => head
                .chunks(16)
                .take(40)
                .map(|r| {
                    let h: String = r.iter().map(|b| format!("{b:02x} ")).collect();
                    let t: String = r.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '·' }).collect();
                    format!("{h:<49}{t}")
                })
                .collect(),
        };
        self.peek = Some((e.id, lines));
    }

    fn prepare(&mut self) {
        let files: Vec<u32> = if self.marked.is_empty() { self.order.clone() } else { self.marked.iter().copied().collect() };
        let Some(s) = &self.scan else { return };
        let bytes = s.entries.read().map(|e| files.iter().filter_map(|&i| Scan::by_id(&e, i)).map(|e| e.size).sum()).unwrap_or(0);
        if files.is_empty() {
            return;
        }
        let dest = Input::new(&suggest(&s.media));
        self.recovery = Some(Recovery { dest, check: None, checked: String::new(), job: None, thread: None, meter: Meter::default(), files, bytes, error: None });
        self.page = Page::Recover;
    }

    fn key_recover(&mut self, k: KeyCode) {
        let Some(r) = &mut self.recovery else { return };
        if r.job.is_some() {
            match k {
                KeyCode::Char('s') => r.job.iter().for_each(|j| j.ctl.cancel()),
                KeyCode::Char('p' | ' ') => r.job.iter().for_each(|j| j.ctl.set_paused(!j.ctl.is_paused())),
                KeyCode::Esc | KeyCode::Enter if r.thread.is_none() => self.page = Page::Files,
                _ => {}
            }
            return;
        }
        match k {
            KeyCode::Esc => self.page = Page::Files,
            KeyCode::Enter => {
                let Some(s) = self.scan.clone() else { return };
                let list: Vec<Entry> = s.entries.read().map(|e| r.files.iter().filter_map(|&i| Scan::by_id(&e, s.heir(i)).cloned()).collect()).unwrap_or_default();
                match Job::new(&s.media, std::path::Path::new(r.dest.text.trim()), &list, RecoverOptions { exact: true, lang: lang(), ..Default::default() }) {
                    Ok(j) => {
                        let j = Arc::new(j);
                        r.job = Some(j.clone());
                        r.error = None;
                        r.thread = Some(std::thread::spawn(move || {
                            // A search that still goes on waits: saving goes first.
                            let _hold = s.ctl.hold();
                            j.run(&s.media, list)
                        }));
                    }
                    Err(e) => r.error = Some(explain(&e)),
                }
            }
            k => {
                r.error = None;
                r.dest.key(k)
            }
        }
    }

    // ---- drawing ------------------------------------------------------------

    fn draw(&mut self, f: &mut Frame) {
        let [top, body, bottom] = Layout::vertical([Constraint::Length(2), Constraint::Min(5), Constraint::Length(1)]).areas(f.area());
        self.header(f, top);
        match self.page {
            Page::Disks => self.draw_disks(f, body),
            Page::Scan => self.draw_scan(f, body),
            Page::Files => self.draw_files(f, body),
            Page::Recover => self.draw_recover(f, body),
        }
        let keys: &[(&str, &str)] = match self.page {
            Page::Disks => &[
                ("Enter", tr("search", "искать")),
                ("D", tr("search deep", "искать глубоко")),
                ("C", tr("by content", "по содержимому")),
                ("O", tr("open a file", "открыть файл")),
                ("R", tr("refresh", "обновить")),
            ],
            Page::Scan => &[("Enter", tr("files", "файлы")), ("P", tr("pause", "пауза")), ("S", tr("stop", "стоп")), ("Esc", tr("disks", "диски"))],
            Page::Files => &[
                (tr("Space", "Пробел"), tr("mark", "отметить")),
                ("A", tr("all", "все")),
                ("/", tr("search", "поиск")),
                ("Tab", tr("kind", "вид")),
                ("G", tr("what to show", "что показывать")),
                ("O", tr("order", "порядок")),
                ("Enter", tr("look inside", "заглянуть")),
                ("R", tr("recover", "спасти")),
                ("S", tr("save the search", "сохранить поиск")),
            ],
            Page::Recover if self.recovery.as_ref().is_some_and(|r| r.job.is_none()) => &[("Enter", tr("start", "начать")), ("Esc", tr("back", "назад"))],
            Page::Recover => &[("P", tr("pause", "пауза")), ("S", tr("stop", "стоп")), ("Esc", tr("back", "назад"))],
        };
        let mut l = vec![Span::raw(" ")];
        for (k, t) in keys {
            l.push(Span::styled(k.to_string(), Style::new().fg(BRAND).add_modifier(Modifier::BOLD)));
            l.push(Span::styled(format!(" {t}   "), Style::new().fg(DIM)));
        }
        f.render_widget(Paragraph::new(Line::from(l)), bottom);
        f.render_widget(
            Paragraph::new(Line::from(vec![Span::styled("? ", Style::new().fg(BRAND)), Span::styled(tr("help ", "помощь "), Style::new().fg(DIM))])).alignment(Alignment::Right),
            bottom,
        );
        if let Some(a) = &self.ask {
            draw_ask(f, a);
        }
    }

    fn header(&self, f: &mut Frame, r: Rect) {
        let mut l = vec![" xfeatures-disk-recovery".bold()];
        if let Some(s) = &self.scan {
            l.push(Span::raw("   "));
            l.push(Span::raw(term::clean(s.media.label())));
            l.push(Span::styled(format!("   {}", size(s.media.len())), Style::new().fg(DIM)));
        }
        f.render_widget(Paragraph::new(Line::from(l)), r);
        let right = if device::is_elevated() {
            Span::styled(tr("read-only ", "только чтение "), Style::new().fg(color(term::OK)))
        } else {
            Span::styled(tr("without administrator rights not every disk can be read ", "без прав администратора читаются не все диски "), Style::new().fg(color(term::WARN)))
        };
        f.render_widget(Paragraph::new(right).alignment(Alignment::Right), r);
    }

    fn draw_disks(&self, f: &mut Frame, area: Rect) {
        let [left, right] = Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)]).areas(area);
        let rows = self.disks.iter().map(|d| {
            let v = &d.dev;
            let name = if d.depth == 0 { term::clean(&v.name) } else { format!("  └ {}", v.mounts.first().map_or("", |m| m.trim_end_matches('\\'))) };
            let label = if d.depth == 0 { sources::at(v) } else { term::clean(v.label.as_deref().unwrap_or("")) };
            let state = match (&d.health, v.system) {
                (Some(h), _) => Span::styled(names::verdict(h.verdict), Style::new().fg(color(term::verdict_color(h.verdict)))),
                (_, true) => Span::styled(tr("system", "системный"), Style::new().fg(color(term::WARN))),
                _ => Span::raw(""),
            };
            let style = if d.depth == 0 { Style::new().bold() } else { Style::new() };
            Row::new(vec![
                Cell::from(name).style(style),
                Cell::from(label).fg(DIM),
                Cell::from(v.fs.clone().unwrap_or_default()).fg(DIM),
                Cell::from(Line::from(size(v.size)).alignment(Alignment::Right)),
                Cell::from(state),
            ])
        });
        let t = Table::new(rows, [Constraint::Fill(3), Constraint::Fill(2), Constraint::Length(8), Constraint::Length(9), Constraint::Length(16)])
            .row_highlight_style(Style::new().bg(Color::Rgb(44, 34, 24)))
            .block(panel(tr("Disks and volumes", "Диски и тома")));
        let mut st = TableState::default().with_selected(self.disk);
        f.render_stateful_widget(t, left, &mut st);

        let Some(d) = self.disks.get(self.disk) else {
            f.render_widget(
                Paragraph::new(tr("No disks. Press O to open an image file.", "Дисков нет. Нажмите O, чтобы открыть файл образа.")).wrap(Wrap { trim: true }).block(panel("")),
                right,
            );
            return;
        };
        let v = &d.dev;
        let yes = |b: Option<bool>| b.map(|b| tr(if b { "yes" } else { "no" }, if b { "да" } else { "нет" }).to_string());
        let mut facts: Vec<(&str, Option<String>)> = vec![
            (tr("Size", "Размер"), Some(size(v.size))),
            (tr("Free", "Свободно"), v.free.map(size)),
            (tr("Bus", "Шина"), v.bus.clone()),
            (tr("Spinning", "Вращается"), yes(v.rotational)),
            ("TRIM", yes(v.trim)),
            (tr("Sector", "Сектор"), Some(format!("{} / {}", v.sector_size, v.physical_sector_size))),
        ];
        if let Some(h) = &d.health {
            facts.extend([
                (tr("Temperature", "Температура"), h.temperature.map(|t| format!("{t} °C"))),
                (tr("Worked", "Отработал"), h.power_on_hours.map(|t| duration(t * 3600))),
                (tr("Wear", "Износ"), h.wear.map(percent)),
                (tr("Written", "Записано"), h.bytes_written.map(size)),
                (tr("Media errors", "Ошибок носителя"), h.media_errors.map(count)),
                (tr("Bad sectors", "Плохих секторов"), h.reallocated.map(count)),
            ]);
        }
        let mut lines: Vec<Line> = facts.into_iter().filter_map(|(k, x)| Some(fact(k, x?))).collect();
        let mut hint = |t: &'static str, c| {
            lines.push(Line::raw(""));
            lines.push(Line::styled(t, Style::new().fg(c)));
        };
        if v.system {
            hint(tr(sources::SYSTEM.0, sources::SYSTEM.1), color(term::WARN));
        }
        if v.trim == Some(true) && v.rotational == Some(false) {
            hint(tr("An SSD erases deleted files by itself, usually within minutes.", "SSD сам стирает удалённое, обычно за минуты."), color(term::WARN));
        }
        if d.health.as_ref().is_some_and(|h| h.verdict != xfdr_core::health::Verdict::Good) {
            hint(tr("Copy this disk into an image first: xfdr image", "Сначала снимите с этого диска образ: xfdr image"), color(term::BAD));
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(panel(&term::clean(&v.name))), right);
    }

    fn draw_scan(&mut self, f: &mut Frame, area: Rect) {
        let Some(s) = self.scan.clone() else { return };
        let c = &s.ctl;
        let [a, b, d] = Layout::vertical([Constraint::Length(6), Constraint::Length(8), Constraint::Min(4)]).areas(area);
        let (done, total, stage) = (c.done.load(Ordering::Relaxed), c.total.load(Ordering::Relaxed), c.stage());
        let speed = self.meter.sample(done);
        let share = if stage == Stage::Done {
            1.0
        } else if total == 0 {
            0.0
        } else {
            (done as f64 / total as f64).min(1.0)
        };
        let title = match s.status() {
            Status::Running if c.is_paused() => tr("Paused", "Пауза").to_string(),
            Status::Running => names::stage(stage).to_string(),
            Status::Finished => tr("Finished", "Готово").to_string(),
            Status::Cancelled => tr("Stopped, the files found are kept", "Остановлено, найденное сохранено").to_string(),
            Status::Failed => s.error().map(|e| e.1.of(lang())).unwrap_or_default(),
        };
        let mut facts = vec![duration(s.elapsed_ms() / 1000)];
        if matches!(stage, Stage::Metadata | Stage::Sweep) && total > 1 << 20 {
            facts.push(trf!("{} of {}", "{} из {}", size(done.min(total)), size(total)));
            facts.push(format!("{}/{}", size(speed as u64), tr("s", "с")));
            facts.extend(self.forecast.left(c).map(|l| trf!("{} left", "осталось {}", duration(l))));
        }
        let w = a.width.saturating_sub(12) as usize;
        let n = (share * w as f64).round() as usize;
        let lines = vec![
            Line::from(title.bold()),
            Line::styled(facts.join(", "), Style::new().fg(DIM)),
            Line::raw(""),
            Line::from(vec![
                Span::styled("━".repeat(n), Style::new().fg(BRAND)),
                Span::styled("─".repeat(w - n), Style::new().fg(LINE)),
                Span::raw(format!(" {:>5}", percent((share * 100.0) as u64))),
            ]),
        ];
        f.render_widget(Paragraph::new(lines).block(panel(tr("Search", "Поиск"))), a);

        let inner = panel("").inner(b);
        let map = c.map();
        let (w, h) = (inner.width as usize, inner.height.saturating_sub(1) as usize);
        let mut lines: Vec<Line> = (0..h)
            .map(|r| {
                Line::from(
                    (0..w)
                        .map(|x| {
                            let i = r * w + x;
                            let (p, q) = (i * map.len() / (w * h), (i + 1) * map.len() / (w * h));
                            Span::styled("■", Style::new().fg(color(cell_color(map[p..q.max(p + 1)].iter().fold(0, |a, b| a | b)))))
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        use xfdr_core::control::cell;
        let legend = [
            (cell::FOUND, tr("found", "найдено")),
            (cell::DATA, tr("old data", "старые данные")),
            (cell::USED, tr("live files", "живые файлы")),
            (cell::READ, tr("read", "прочитано")),
            (cell::BAD, tr("unreadable", "не читается")),
        ];
        lines.push(Line::from(
            legend
                .into_iter()
                .flat_map(|(c, t)| [Span::styled("■ ", Style::new().fg(color(cell_color(c)))), Span::styled(format!("{t}   "), Style::new().fg(DIM))])
                .collect::<Vec<_>>(),
        ));
        f.render_widget(Paragraph::new(lines).block(panel(tr("Map of the disk", "Карта диска"))), b);

        let [l, r] = Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(d);
        let empty = Summary::default();
        let sum = self.tally.as_ref().map_or(&empty, |t| &t.1);
        let mut cats: Vec<_> = sum.categories.iter().filter(|c| *c.0 != Category::Folder).collect();
        cats.sort_by(|a, b| b.1.count.cmp(&a.1.count).then(a.0.cmp(b.0)));
        let lines: Vec<Line> = cats.iter().map(|(c, t)| fact(names::category(**c), format!("{}  {}", count(t.count), size(t.bytes)))).collect();
        f.render_widget(Paragraph::new(lines).block(panel(&trf!("Found: {}", "Найдено: {}", count(sum.recoverable.count)))), l);
        let log = c.log_lines();
        let room = panel("").inner(r).height as usize;
        let lines: Vec<Line> = log
            .iter()
            .skip(log.len().saturating_sub(room))
            .map(|l| {
                let col = match l.level {
                    Level::Info => DIM,
                    Level::Warn => color(term::WARN),
                    Level::Error => color(term::BAD),
                };
                Line::styled(term::clean(&l.text.of(lang())), Style::new().fg(col))
            })
            .collect();
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(panel(tr("Log", "Журнал"))), r);
    }

    fn draw_files(&mut self, f: &mut Frame, area: Rect) {
        let [bar, main] = Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);
        let mut l = vec![Span::raw(" ")];
        for (i, c) in CATEGORIES.iter().enumerate() {
            let t = c.map_or(tr("all", "все"), names::category);
            let st = if i == self.category { Style::new().fg(Color::Black).bg(BRAND) } else { Style::new().fg(DIM) };
            l.extend([Span::styled(format!(" {t} "), st), Span::raw(" ")]);
        }
        f.render_widget(Paragraph::new(Line::from(l)), bar);
        let Some(s) = self.scan.clone() else { return };
        let Ok(entries) = s.entries.read() else { return };
        let [left, right] = Layout::horizontal([Constraint::Percentage(66), Constraint::Percentage(34)]).areas(main);

        // Only the visible rows are made: there may be millions.
        let room = panel("").inner(left).height.saturating_sub(1) as usize;
        let at = self.row.selected().unwrap_or(0);
        let mut first = self.row.offset();
        if at < first {
            first = at;
        } else if at >= first + room.max(1) {
            first = at + 1 - room.max(1);
        }
        *self.row.offset_mut() = first;
        let rows: Vec<Row> = self
            .order
            .iter()
            .skip(first)
            .take(room)
            .filter_map(|&id| Scan::by_id(&entries, id))
            .map(|e| {
                let q = Style::new().fg(color(term::quality_color(e.quality)));
                let mark = if self.marked.contains(&e.id) { Span::styled("◉", Style::new().fg(BRAND)) } else { Span::styled("○", Style::new().fg(LINE)) };
                let dir = if e.dir.is_empty() { String::new() } else { format!("{}/", term::clean(&e.dir)) };
                let wide = left.width.saturating_sub(46) as usize;
                let name = term::clean(&e.name);
                let room = wide.saturating_sub(term::visible(&name));
                let path = Line::from(vec![Span::styled(term::fit(&dir, room), Style::new().fg(DIM)), Span::raw(term::fit(&name, wide))]);
                Row::new(vec![
                    Cell::from(mark),
                    Cell::from(Span::styled("●", q)),
                    Cell::from(path),
                    Cell::from(Line::from(size(e.size)).alignment(Alignment::Right)),
                    Cell::from(date(e.times.modified.or(e.times.created))).fg(DIM),
                ])
            })
            .collect();
        let head = Row::new(vec!["", "", tr("FILE", "ФАЙЛ"), tr("     SIZE", "   РАЗМЕР"), tr("CHANGED", "ИЗМЕНЁН")]).fg(DIM);
        let mut title = trf!("{} files", "Файлов: {}", count(self.order.len() as u64));
        if !self.filter.text.is_empty() {
            title.push_str(&trf!(", “{}”", ", «{}»", term::clean(&self.filter.text)));
        }
        if !self.marked.is_empty() {
            title.push_str(&trf!(", {} marked", ", отмечено: {}", count(self.marked.len() as u64)));
        }
        title.push_str(match self.filter.min_quality {
            Some(Quality::Good) => tr(", intact only", ", только целые"),
            Some(Quality::Lost) => tr(", service files and bare names too", ", со служебными и с именами без содержимого"),
            _ => "",
        });
        let t = Table::new(rows, [Constraint::Length(1), Constraint::Length(1), Constraint::Fill(1), Constraint::Length(9), Constraint::Length(16)])
            .header(head)
            .row_highlight_style(Style::new().bg(Color::Rgb(44, 34, 24)))
            .block(panel(&title));
        let mut st = TableState::default().with_selected(at - first.min(at));
        f.render_stateful_widget(t, left, &mut st);

        let Some(e) = self.order.get(at).and_then(|&id| Scan::by_id(&entries, id)) else {
            let t = if self.running() {
                tr("Nothing yet, the search goes on.", "Пока ничего, поиск продолжается.")
            } else {
                tr("Nothing suits these conditions.", "По этим условиям ничего нет.")
            };
            f.render_widget(Paragraph::new(t).wrap(Wrap { trim: true }).block(panel("")), right);
            return;
        };
        let mut lines = vec![
            Line::from(term::clean(&e.name).bold()),
            Line::styled(format!("{}, {}", words::state(e), names::state(e.state)), Style::new().fg(color(term::quality_color(e.quality)))),
            Line::raw(""),
            fact(tr("Size", "Размер"), size(e.size)),
            fact(tr("Was in", "Лежал в"), if e.dir.is_empty() { "/".into() } else { words::folder(&e.dir) }),
        ];
        for (k, t) in [(tr("Created", "Создан"), e.times.created), (tr("Changed", "Изменён"), e.times.modified), (tr("Deleted", "Удалён"), e.times.deleted)] {
            if t.is_some() {
                lines.push(fact(k, date(t)));
            }
        }
        if e.state != State::Existing && e.kind != Kind::Directory {
            lines.push(fact(tr("Survived", "Уцелело"), percent(e.intact)));
        }
        lines.push(fact(tr("Pieces", "Кусков"), e.layout.fragments().to_string()));
        lines.push(fact(tr("Found as", "Найден как"), term::clean(&e.origin)));
        lines.push(Line::raw(""));
        lines.extend(e.flags.names().into_iter().map(|n| Line::styled(flag(n), Style::new().fg(DIM))));
        match &self.peek {
            Some((id, text)) if *id == e.id => {
                let [top, low] = Layout::vertical([Constraint::Length((lines.len() as u16 + 2).min(right.height / 2)), Constraint::Min(3)]).areas(right);
                f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(panel("")), top);
                f.render_widget(Paragraph::new(text.iter().map(|l| Line::raw(l.clone())).collect::<Vec<_>>()).block(panel(tr("Inside", "Внутри"))), low);
            }
            _ => f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(panel("")), right),
        }
    }

    fn draw_recover(&mut self, f: &mut Frame, area: Rect) {
        let Some(r) = &mut self.recovery else { return };
        let mut lines = vec![Line::from(format!("{}, {}", words::files(r.files.len() as u64), size(r.bytes)).bold()), Line::raw("")];
        match &r.job {
            None => {
                lines.push(Line::styled(tr("Folder on ANOTHER disk:", "Папка на ДРУГОМ диске:"), Style::new().fg(DIM)));
                lines.push(r.dest.line());
                lines.push(Line::raw(""));
                if let Some(c) = &r.check {
                    let image = self.scan.as_ref().is_some_and(|s| !s.media.is_device());
                    let (t, col) = match c.verdict {
                        Verdict::Safe if image => (tr("Fine: the search runs in an image.", "Подходит: поиск идёт в образе."), term::OK),
                        Verdict::Safe if c.same_disk => (tr("Fine: another partition, though on the same disk.", "Подходит: другой раздел, хотя и на том же диске."), term::OK),
                        Verdict::Safe => (tr("Fine: another disk.", "Подходит: другой диск."), term::OK),
                        Verdict::SameSource => (
                            tr(
                                "Impossible: the files disappeared from this very disk, writing would destroy them.",
                                "Нельзя: файлы пропали именно с этого диска, запись их сотрёт.",
                            ),
                            term::BAD,
                        ),
                        Verdict::Unknown => (tr("Impossible: it is not clear which disk this is on.", "Нельзя: непонятно, на каком это диске."), term::BAD),
                    };
                    lines.push(Line::styled(t, Style::new().fg(color(col))));
                    if let Some(free) = c.free {
                        let enough = free > r.bytes;
                        lines.push(Line::styled(trf!("{} free", "Свободно {}", size(free)), Style::new().fg(if enough { DIM } else { color(term::BAD) })));
                    }
                }
            }
            Some(j) => {
                let (done, total) = (j.ctl.done.load(Ordering::Relaxed), j.ctl.total.load(Ordering::Relaxed));
                let speed = r.meter.sample(done);
                let over = r.thread.is_none();
                let share = if over { 1.0 } else { done as f64 / total.max(1) as f64 }.min(1.0);
                let w = area.width.saturating_sub(14) as usize;
                let n = (share * w as f64).round() as usize;
                lines.push(Line::from(vec![
                    Span::styled("━".repeat(n), Style::new().fg(BRAND)),
                    Span::styled("─".repeat(w - n), Style::new().fg(LINE)),
                    Span::raw(format!(" {:>5}", percent((share * 100.0) as u64))),
                ]));
                let files = trf!("{} of {} files", "Файлов: {} из {}", count(j.files_done.load(Ordering::Relaxed)), count(j.files_total));
                lines.push(Line::styled(if over { files } else { format!("{files}, {}/{}", size(speed as u64), tr("s", "с")) }, Style::new().fg(DIM)));
                lines.push(Line::raw(""));
                if over {
                    for o in [Outcome::Saved, Outcome::Damaged, Outcome::Blank, Outcome::Skipped, Outcome::Failed] {
                        let n = j.count(o);
                        if n > 0 {
                            lines.push(fact(names::outcome(o), count(n as u64)));
                        }
                    }
                    lines.push(Line::raw(""));
                    lines.push(fact(tr("Folder", "Папка"), cmd::results::display(&j.root)));
                } else {
                    lines.push(Line::styled(j.current.lock().map(|c| term::clean(&c)).unwrap_or_default(), Style::new().fg(DIM)));
                }
            }
        }
        if let Some(e) = &r.error {
            lines.push(Line::raw(""));
            lines.push(Line::styled(e.clone(), Style::new().fg(color(term::BAD))));
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(panel(tr("Recovery", "Спасение"))), area);
    }
}

/// A new folder on another disk, if there is one.
fn suggest(media: &Media) -> String {
    let safe = |p: &PathBuf| guard::check(media, p).is_safe();
    places::spots().iter().map(|s| places::folder(&s.base, None)).find(safe).map(|p| p.display().to_string()).unwrap_or_default()
}

fn panel(title: &str) -> Block<'static> {
    let b = Block::bordered().border_type(BorderType::Rounded).border_style(Style::new().fg(LINE)).padding(ratatui::widgets::Padding::horizontal(1));
    if title.is_empty() { b } else { b.title(Span::styled(format!(" {title} "), Style::new().bold())) }
}

fn fact(k: &str, v: String) -> Line<'static> {
    Line::from(vec![Span::styled(term::pad(k, 16, false), Style::new().fg(DIM)), Span::raw(" "), Span::raw(v)])
}

fn draw_ask(f: &mut Frame, a: &Ask) {
    let (title, lines): (&str, Vec<Line>) = match a {
        Ask::Open(i) => (tr("A disk image or a saved search", "Образ диска или сохранённый поиск"), vec![i.line()]),
        Ask::Search(i) => (tr("A part of a name, or *.jpg", "Часть имени или *.jpg"), vec![i.line()]),
        Ask::SaveTo(i) => (tr("Save the search as", "Сохранить поиск как"), vec![i.line()]),
        Ask::Message(m) => ("", m.lines().map(|l| Line::raw(l.trim().to_string())).collect()),
        Ask::Quit => (
            tr("Leave?", "Выйти?"),
            vec![Line::raw(tr("The search is not saved and will be forgotten. Enter: leave, Esc: stay.", "Поиск не сохранён и забудется. Enter: выйти, Esc: остаться."))],
        ),
        Ask::Help => (
            tr("How to get files back", "Как вернуть файлы"),
            [
                tr("1. Write nothing new to the disk: it may destroy what you look for.", "1. Не записывайте на диск ничего нового: это может стереть пропавшее."),
                tr("2. Choose a volume and press Enter. The search takes about a minute.", "2. Выберите том и нажмите Enter. Поиск займёт около минуты."),
                tr("3. Not found? D reads all the free space as well.", "3. Не нашлось? D прочитает и всё свободное место."),
                tr("4. Mark files with Space and press R.", "4. Отметьте файлы пробелом и нажмите R."),
                tr("5. Save them to another disk.", "5. Сохраните их на другой диск."),
                "",
                tr("Does the disk make noises or read slowly? Make an image of it first: xfdr image", "Диск шумит или читается медленно? Сначала снимите образ: xfdr image"),
                tr("The disk it searches is only read.", "Диск, на котором ищет, программа только читает."),
            ]
            .into_iter()
            .map(Line::raw)
            .collect(),
        ),
    };
    let area = f.area();
    let w = area.width.saturating_sub(8).min(84);
    // Long messages wrap, so the box grows with them.
    let h = lines.iter().map(|l| (l.width() as u16 / w.saturating_sub(4).max(1)) + 1).sum::<u16>() + 2;
    let r = Rect::new((area.width - w) / 2, area.height.saturating_sub(h) / 2, w, h.min(area.height));
    f.render_widget(Clear, r);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(panel(title).border_style(Style::new().fg(BRAND))), r);
}

impl From<Error> for Ask {
    fn from(e: Error) -> Self {
        Ask::Message(explain(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn image() -> Vec<u8> {
        // Enough of a volume to be scanned: photographs in empty space.
        let jpg = std::fs::read(crate::web::tests::sample_path("photo.jpg")).unwrap();
        let mut d = vec![0u8; 1 << 20];
        for i in 0..5 {
            d[(i + 1) * 65536..][..jpg.len()].copy_from_slice(&jpg);
        }
        d
    }

    fn app() -> App {
        App {
            page: Page::Disks,
            ask: None,
            disks: disks(),
            disk: 0,
            scan: None,
            thread: None,
            meter: Meter::default(),
            forecast: Forecast::default(),
            tally: None,
            filter: Filter::default(),
            category: 0,
            order: Vec::new(),
            ordered_at: None,
            row: TableState::default(),
            marked: HashSet::new(),
            peek: None,
            recovery: None,
            quit: false,
        }
    }

    fn screen(a: &mut App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        a.tick();
        t.draw(|f| a.draw(f)).unwrap();
        let s = t.backend().to_string();
        // XFDR_SHOW=1 cargo test tui -- --nocapture
        if std::env::var_os("XFDR_SHOW").is_some() && w == 130 {
            println!("{s}");
        }
        s
    }

    fn press(a: &mut App, keys: &[KeyCode]) {
        keys.iter().for_each(|k| a.key(KeyEvent::new(*k, KeyModifiers::NONE)));
    }

    /// The whole way of a user, on screens from tiny to wide.
    #[test]
    fn from_an_image_to_recovered_files() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("card.img");
        std::fs::write(&img, image()).unwrap();
        for (w, h) in [(20, 6), (80, 24), (130, 34), (200, 60)] {
            let mut a = app();
            screen(&mut a, w, h);
            press(&mut a, &[KeyCode::Char('?')]);
            screen(&mut a, w, h);
            press(&mut a, &[KeyCode::Esc, KeyCode::Char('o')]);
            img.to_str().unwrap().chars().for_each(|c| press(&mut a, &[KeyCode::Char(c)]));
            screen(&mut a, w, h);
            press(&mut a, &[KeyCode::Enter]);
            assert!(a.scan.is_some());
            screen(&mut a, w, h);
            a.thread.take().unwrap().join().unwrap();
            screen(&mut a, w, h);
            // A quick scan finds nothing in a volume without a file system.
            press(&mut a, &[KeyCode::Enter]);
            screen(&mut a, w, h);
            a.open(img.to_str().unwrap(), Mode::Deep).unwrap();
            a.thread.take().unwrap().join().unwrap();
            press(&mut a, &[KeyCode::Enter]);
            let s = screen(&mut a, w, h);
            assert_eq!(a.order.len(), 5);
            if w >= 80 {
                assert!(s.contains("jpg"), "{s}");
            }
            press(&mut a, &[KeyCode::Char(' '), KeyCode::Char(' '), KeyCode::Enter, KeyCode::Tab, KeyCode::Char('o'), KeyCode::Char('g'), KeyCode::End, KeyCode::PageUp]);
            screen(&mut a, w, h);
            assert_eq!(a.marked.len(), 2);
            press(&mut a, &[KeyCode::Char('r')]);
            screen(&mut a, w, h);
            let r = a.recovery.as_mut().unwrap();
            r.dest = Input::new(dir.path().join(format!("out{w}")).to_str().unwrap());
            screen(&mut a, w, h);
            press(&mut a, &[KeyCode::Enter]);
            let r = a.recovery.as_mut().unwrap();
            r.thread.take().unwrap().join().unwrap().unwrap();
            assert_eq!(r.job.as_ref().unwrap().count(Outcome::Saved), 2);
            screen(&mut a, w, h);
            press(&mut a, &[KeyCode::Esc, KeyCode::Char('q'), KeyCode::Enter]);
            assert!(a.quit);
        }
    }

    #[test]
    fn typing() {
        let mut i = Input::new("абв");
        for k in [KeyCode::Left, KeyCode::Backspace, KeyCode::Char('x'), KeyCode::End, KeyCode::Char('!'), KeyCode::Home, KeyCode::Delete] {
            i.key(k);
        }
        assert_eq!(i.text, "xв!");
    }
}
