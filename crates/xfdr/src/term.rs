//! Colours, tables and bars for a plain terminal.

use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use xfdr_core::entry::Quality;
use xfdr_core::health::Verdict;

static COLOR: AtomicBool = AtomicBool::new(false);
/// The terminal obeys escape sequences, whether or not colours are wanted.
static OBEYS: AtomicBool = AtomicBool::new(false);

/// The brand orange of Xfeatures.
pub const BRAND: (u8, u8, u8) = (244, 152, 59);
pub const OK: (u8, u8, u8) = (52, 211, 153);
pub const WARN: (u8, u8, u8) = (251, 191, 36);
pub const PARTIAL: (u8, u8, u8) = (251, 146, 60);
pub const BAD: (u8, u8, u8) = (244, 63, 94);

pub fn init(no_color: bool) {
    let dumb = std::env::var("TERM").is_ok_and(|t| t == "dumb");
    let obeys = (std::io::stdout().is_terminal() || std::io::stderr().is_terminal()) && ansi() && !dumb;
    OBEYS.store(obeys, Ordering::Relaxed);
    let wanted = !no_color && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) && std::io::stdout().is_terminal();
    COLOR.store(wanted && obeys, Ordering::Relaxed);
}

/// Lines can be drawn over: a person looks at a screen, not at a file.
pub fn can_redraw() -> bool {
    OBEYS.load(Ordering::Relaxed) && std::io::stderr().is_terminal() && std::io::stdout().is_terminal()
}

/// There is a person to talk to.
pub fn can_talk() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// The cursor and the colours as they were before.
pub fn restore() {
    if can_redraw() {
        eprint!("\x1b[0m\x1b[?25h");
    }
}

#[cfg(windows)]
fn ansi() -> bool {
    use windows_sys::Win32::System::Console::SetConsoleOutputCP;
    // SAFETY: changes the code page of this console to UTF-8, nothing else.
    unsafe { SetConsoleOutputCP(65001) };
    crossterm::ansi_support::supports_ansi()
}

#[cfg(not(windows))]
fn ansi() -> bool {
    true
}

fn wrap(code: &str, s: &str) -> String {
    if COLOR.load(Ordering::Relaxed) && !s.is_empty() { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
}

pub fn rgb(c: (u8, u8, u8), s: &str) -> String {
    wrap(&format!("38;2;{};{};{}", c.0, c.1, c.2), s)
}

pub fn brand(s: &str) -> String {
    rgb(BRAND, s)
}

pub fn bold(s: &str) -> String {
    wrap("1", s)
}

pub fn dim(s: &str) -> String {
    wrap("38;5;245", s)
}

pub fn quality_color(q: Quality) -> (u8, u8, u8) {
    match q {
        Quality::Excellent | Quality::Good => OK,
        Quality::Fair => WARN,
        Quality::Poor => PARTIAL,
        Quality::Lost => BAD,
    }
}

pub fn verdict_color(v: Verdict) -> (u8, u8, u8) {
    match v {
        Verdict::Good => OK,
        Verdict::Caution => WARN,
        Verdict::Bad => BAD,
    }
}

pub fn heading(s: &str) {
    println!("\n  {}\n", bold(s));
}

/// Something worth knowing before going on.
pub fn warning(s: &str) {
    eprintln!("{}", wrapped(s, 2).lines().map(|l| rgb(WARN, l)).collect::<Vec<_>>().join("\n"));
}

/// Less important than what is around it.
pub fn note(s: &str) {
    println!("{}", dimmed(s));
}

/// The same beside the results: they may go into a file.
pub fn aside(s: &str) {
    eprintln!("{}", dimmed(s));
}

fn dimmed(s: &str) -> String {
    wrapped(s, 2).lines().map(dim).collect::<Vec<_>>().join("\n")
}

pub fn say(s: &str) {
    println!("{}", wrapped(s, 2));
}

/// A serial console does not know its size and says 0, some others say 1.
/// Those are taken for 80 by 24.
fn sized(told: Option<u16>, none: usize, unknown: usize) -> usize {
    match told {
        Some(n) if n > 5 => n.into(),
        Some(_) => none,
        None => unknown,
    }
}

pub fn width() -> usize {
    sized(crossterm::terminal::size().ok().map(|s| s.0), 80, 100).clamp(40, 220)
}

pub fn height() -> usize {
    sized(crossterm::terminal::size().ok().map(|s| s.1), 24, 30).clamp(12, 200)
}

/// Text of a table and how it is painted once it has been cut to fit.
pub struct Cell(pub String, pub fn(&str) -> String);

/// Columns that give way when the terminal is narrow, the first one first.
#[derive(Clone, Copy)]
pub enum Yield {
    /// Not narrower than this.
    Shrink(usize, usize),
    /// Narrower than this it is left out.
    Vanish(usize, usize),
}

/// Aligned lines no wider than the terminal; columns in `right` are aligned
/// to the right.
pub fn columns(rows: &[Vec<Cell>], right: &[usize], yields: &[Yield]) -> Vec<String> {
    columns_within(width() - 3, rows, right, yields)
}

pub fn columns_within(max: usize, rows: &[Vec<Cell>], right: &[usize], yields: &[Yield]) -> Vec<String> {
    let n = rows.first().map_or(0, Vec::len);
    let mut w: Vec<usize> = (0..n).map(|i| rows.iter().map(|r| r[i].0.width()).max().unwrap_or(0)).collect();
    for y in yields {
        let total: usize = w.iter().filter(|w| **w > 0).map(|w| w + 2).sum();
        let over = total.saturating_sub(max + 2);
        if over == 0 {
            break;
        }
        match *y {
            Yield::Shrink(i, least) => w[i] = w[i].saturating_sub(over).max(least.min(w[i])),
            Yield::Vanish(i, least) => w[i] = Some(w[i].saturating_sub(over)).filter(|x| *x >= least).unwrap_or(0),
        }
    }
    rows.iter()
        .map(|r| {
            let cells = r.iter().enumerate().filter(|(i, _)| w[*i] > 0).map(|(i, c)| {
                // A note is read from its beginning, a name has its end as well.
                let text = if yields.iter().any(|y| matches!(y, Yield::Vanish(v, _) if *v == i)) { begin(&c.0, w[i]) } else { fit(&c.0, w[i]) };
                let fill = " ".repeat(w[i].saturating_sub(text.width()));
                if right.contains(&i) { format!("{fill}{}", c.1(&text)) } else { format!("{}{fill}", c.1(&text)) }
            });
            format!("  {}", cells.collect::<Vec<_>>().join("  ").trim_end())
        })
        .collect()
}

pub fn plain(s: &str) -> String {
    s.into()
}

/// What is typed next has the colour of what a person has chosen.
pub fn begin_input() -> &'static str {
    if COLOR.load(Ordering::Relaxed) { "\x1b[38;2;244;152;59m" } else { "" }
}

pub fn end_input() -> &'static str {
    if COLOR.load(Ordering::Relaxed) { "\x1b[0m" } else { "" }
}

/// Splits a long text between words, every line `indent` from the edge.
/// Paths and commands stay whole.
pub fn wrapped(s: &str, indent: usize) -> String {
    let (max, edge) = (width().min(100) - 1, " ".repeat(indent));
    let mut out = String::new();
    for (n, line) in s.lines().enumerate() {
        if n > 0 {
            out.push('\n');
        }
        out.push_str(&edge);
        let mut at = indent;
        for (i, word) in line.split(' ').enumerate() {
            let w = visible(word);
            if i > 0 && at + 1 + w > max && at > indent {
                out.push('\n');
                out.push_str(&edge);
                at = indent;
            } else if i > 0 {
                out.push(' ');
                at += 1;
            }
            out.push_str(word);
            at += w;
        }
    }
    out
}

/// Visible width: escape sequences take no space.
pub fn visible(s: &str) -> usize {
    let mut n = 0;
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            for c in it.by_ref() {
                if c == 'm' {
                    break;
                }
            }
        } else {
            n += c.width().unwrap_or(0);
        }
    }
    n
}

/// Names come from a disk and may hold anything; a terminal obeys control
/// characters, so none of them gets through.
pub fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '\u{fffd}' } else { c }).collect()
}

/// Cuts in the middle, so that both the beginning and the extension stay.
pub fn fit(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.into();
    }
    let tail_max = max.saturating_sub(1) * 2 / 5;
    let head_max = max.saturating_sub(1) - tail_max;
    let take = |it: &mut dyn Iterator<Item = char>, max: usize| {
        let mut w = 0;
        let mut v = Vec::new();
        for c in it {
            w += c.width().unwrap_or(0);
            if w > max {
                break;
            }
            v.push(c);
        }
        v
    };
    let head: String = take(&mut s.chars(), head_max).into_iter().collect();
    let tail: String = take(&mut s.chars().rev(), tail_max).into_iter().rev().collect();
    format!("{head}…{tail}")
}

fn begin(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.into();
    }
    let mut w = 1;
    let head: String = s.chars().take_while(|c| (w += c.width().unwrap_or(0), w <= max).1).collect();
    format!("{}…", head.trim_end_matches([' ', ',']))
}

pub fn pad(s: &str, w: usize, right: bool) -> String {
    let fill = " ".repeat(w.saturating_sub(visible(s)));
    if right { format!("{fill}{s}") } else { format!("{s}{fill}") }
}

/// Rows with aligned columns. The column `flex` gives way when the terminal
/// is narrow; columns in `right` are aligned to the right.
pub fn table(head: &[&str], rows: &[Vec<String>], flex: usize, right: &[usize]) {
    let n = head.len();
    let mut w: Vec<usize> = (0..n).map(|i| rows.iter().map(|r| visible(&r[i])).chain([head[i].width()]).max().unwrap_or(0)).collect();
    let total: usize = w.iter().sum::<usize>() + 2 * n + 2;
    let max = width();
    if total > max {
        w[flex] = w[flex].saturating_sub(total - max).max(12);
    }
    let line = |cells: Vec<String>| {
        let s: Vec<String> = cells.iter().enumerate().map(|(i, c)| pad(c, w[i], right.contains(&i))).collect();
        println!("  {}", s.join("  ").trim_end());
    };
    if head.iter().any(|h| !h.is_empty()) {
        line(head.iter().map(|h| dim(h)).collect());
    }
    for r in rows {
        // Only an uncoloured cell can be cut without breaking its colours.
        line(r.iter().enumerate().map(|(i, c)| if i == flex && visible(c) > w[i] && !c.contains('\x1b') { fit(c, w[i]) } else { c.clone() }).collect());
    }
}

/// Pairs of name and value under one heading.
pub fn facts(rows: &[(&str, String)]) {
    let w = rows.iter().filter(|r| !r.1.is_empty()).map(|r| r.0.width()).max().unwrap_or(0);
    for (k, v) in rows.iter().filter(|r| !r.1.is_empty()) {
        println!("  {}  {v}", dim(&pad(k, w, false)));
    }
}

pub fn bar(share: f64, width: usize) -> String {
    let n = ((share.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    format!("{}{}", "━".repeat(n), dim(&"─".repeat(width - n)))
}

/// Asks before something that matters. Without a terminal the answer is no.
pub fn confirm(question: &str) -> bool {
    use std::io::Write;
    if !std::io::stdin().is_terminal() {
        return false;
    }
    print!("  {question} [{}] ", crate::lang::tr("y/N", "д/Н"));
    let _ = crate::say::Out.flush();
    let mut s = String::new();
    std::io::stdin().read_line(&mut s).is_ok() && matches!(s.trim().to_lowercase().as_str(), "y" | "yes" | "д" | "да")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        assert_eq!(visible("\x1b[38;2;1;2;3mабв\x1b[0m"), 3);
        assert_eq!(visible("日本"), 4);
        assert_eq!(fit("a very long name.jpeg", 12), "a very …jpeg");
        assert_eq!(fit("short", 12), "short");
        assert!(visible(&fit("日本語日本語日本語", 9)) <= 9);
        assert_eq!(begin("one, two, three", 10), "one, two…");
        assert!(visible(&begin("日本語日本語日本語", 8)) <= 8);
        assert_eq!(clean("a\x1b[2Jb\u{202e}c"), "a\u{fffd}[2Jb\u{fffd}c");
    }

    #[test]
    fn narrow_tables_lose_what_matters_least() {
        let row = |name: usize, note: usize| vec![Cell("1".into(), plain), Cell("n".repeat(name), bold), Cell("7 KB".into(), dim), Cell("x".repeat(note), dim)];
        let yields = [Yield::Vanish(3, 14), Yield::Shrink(1, 12)];
        let max = 97;
        let columns = |rows: &[Vec<Cell>], right: &[usize]| columns_within(max, rows, right, &yields);
        let lines = columns(&[row(20, 5), row(8, 9)], &[0, 2]);
        assert_eq!(lines, [format!("  1  {}  7 KB  xxxxx", "n".repeat(20)), format!("  1  {}{}  7 KB  xxxxxxxxx", "n".repeat(8), " ".repeat(12))]);
        // No room for the notes, then not even for the name.
        assert_eq!(columns(&[row(max - 16, 40)], &[]), [format!("  1  {}  7 KB", "n".repeat(max - 16))]);
        assert_eq!(visible(&columns(&[row(max * 2, 0)], &[])[0]), max + 2);
    }

    #[test]
    fn long_texts_break_between_words() {
        let max = width().min(100) - 1;
        let word = "x".repeat(max / 2 - 2);
        assert_eq!(wrapped(&format!("{word} {word} {word}"), 2), format!("  {word} {word}\n  {word}"));
        let path = "y".repeat(max * 2);
        assert_eq!(wrapped(&format!("a {path}"), 2), format!("  a\n  {path}"));
        assert_eq!(wrapped("a\n\nb", 1), " a\n \n b");
    }
}
