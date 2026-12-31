//! One set of conditions for the command line, the terminal and the web.

use std::cmp::Ordering;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::category::Category;
use crate::entry::{Entry, Kind, Quality, State};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortKey {
    #[default]
    Path,
    Name,
    Size,
    Modified,
    Deleted,
    Quality,
    Category,
    Offset,
}

/// Empty lists and absent bounds do not restrict anything.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Filter {
    /// Words that must all occur in the path; with `*` or `?`, a pattern for the name.
    pub text: String,
    pub categories: Vec<Category>,
    /// Extensions without the dot.
    pub exts: Vec<String>,
    pub states: Vec<State>,
    pub min_quality: Option<Quality>,
    pub qualities: Vec<Quality>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// Bounds for the time of change, or of deletion when that is known.
    pub after: Option<i64>,
    pub before: Option<i64>,
    /// A folder and everything below it.
    pub dir: Option<String>,
    pub volume: Option<u16>,
    /// Folders are shown only when asked for.
    pub folders: bool,
    /// Leave out service files, or show nothing else; see [`crate::service`].
    pub service: Option<bool>,
    pub sort: SortKey,
    pub desc: bool,
}

/// `*` — any run of characters, `?` — any one.
pub fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < t.len() {
        if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if let Some((s, k)) = star {
            (i, j) = (s + 1, k + 1);
            star = Some((s, k + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

/// A filter prepared for many entries.
pub struct Matcher<'a> {
    f: &'a Filter,
    words: Vec<String>,
    patterns: Vec<String>,
}

impl Filter {
    pub fn matcher(&self) -> Matcher<'_> {
        let (patterns, words) = self.text.to_lowercase().split_whitespace().map(String::from).partition(|w: &String| w.contains(['*', '?']));
        Matcher { f: self, words, patterns }
    }

    /// Indices of the matching entries, sorted.
    pub fn apply(&self, entries: &[Entry]) -> Vec<u32> {
        let m = self.matcher();
        let mut v: Vec<u32> = entries.par_iter().enumerate().filter(|(_, e)| m.matches(e)).map(|(i, _)| i as u32).collect();
        self.sort(entries, &mut v);
        v
    }

    pub fn sort(&self, entries: &[Entry], v: &mut [u32]) {
        let path = |a: &Entry, b: &Entry| natural(&a.dir, &b.dir).then_with(|| natural(&a.name, &b.name));
        v.par_sort_by(|&a, &b| {
            let (x, y) = (&entries[a as usize], &entries[b as usize]);
            let o = match self.sort {
                SortKey::Path => path(x, y),
                SortKey::Name => natural(&x.name, &y.name),
                SortKey::Size => x.size.cmp(&y.size),
                SortKey::Modified => x.times.modified.cmp(&y.times.modified),
                SortKey::Deleted => x.times.deleted.cmp(&y.times.deleted),
                SortKey::Quality => (x.quality, x.intact).cmp(&(y.quality, y.intact)),
                SortKey::Category => x.category.cmp(&y.category).then_with(|| x.ext().cmp(y.ext())),
                SortKey::Offset => x.layout.first_offset().cmp(&y.layout.first_offset()),
            };
            let o = if self.desc { o.reverse() } else { o };
            o.then_with(|| path(x, y)).then(a.cmp(&b))
        });
    }
}

impl Matcher<'_> {
    pub fn matches(&self, e: &Entry) -> bool {
        self.matches_but_category(e) && (self.f.categories.is_empty() || self.f.categories.contains(&e.category))
    }

    /// For the counters beside each category, which must not depend on the
    /// category chosen now.
    pub fn matches_but_category(&self, e: &Entry) -> bool {
        let f = self.f;
        let within = |v: Option<i64>| match v {
            Some(t) => f.after.is_none_or(|a| t >= a) && f.before.is_none_or(|b| t <= b),
            None => f.after.is_none() && f.before.is_none(),
        };
        if e.kind == Kind::Directory && !f.folders && !f.categories.contains(&Category::Folder) {
            return false;
        }
        f.service.is_none_or(|s| s == e.service)
            && (f.states.is_empty() || f.states.contains(&e.state))
            && f.min_quality.is_none_or(|q| e.quality >= q)
            && (f.qualities.is_empty() || f.qualities.contains(&e.quality))
            && f.min_size.is_none_or(|n| e.size >= n)
            && f.max_size.is_none_or(|n| e.size <= n)
            && f.volume.is_none_or(|v| e.volume == v)
            && within(e.times.deleted.or(e.times.modified).or(e.times.created))
            && (f.exts.is_empty() || f.exts.iter().any(|x| x.trim_start_matches('.').eq_ignore_ascii_case(e.ext())))
            && f.dir.as_ref().is_none_or(|d| under(&e.dir, d))
            && self.text(e)
    }

    fn text(&self, e: &Entry) -> bool {
        if self.words.is_empty() && self.patterns.is_empty() {
            return true;
        }
        let name = e.name.to_lowercase();
        if !self.patterns.iter().all(|p| glob(p, &name)) {
            return false;
        }
        let rest: Vec<_> = self.words.iter().filter(|w| !name.contains(w.as_str())).collect();
        rest.is_empty() || {
            let path = e.path().to_lowercase();
            rest.iter().all(|w| path.contains(w.as_str()))
        }
    }
}

/// `dir` is `top` or lies below it.
pub fn under(dir: &str, top: &str) -> bool {
    top.is_empty() || dir.strip_prefix(top).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

/// "img2" before "img10", letters without regard to case.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let number = |i: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(d) = i.next_if(char::is_ascii_digit) {
                        s.push(d);
                    }
                    let t = s.trim_start_matches('0').to_string();
                    (t.len(), t)
                };
                let o = number(&mut x).cmp(&number(&mut y));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(p), Some(q)) => {
                let o = p.to_lowercase().cmp(q.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(path: &str, size: u64) -> Entry {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut e = Entry::new(name, dir.into(), Kind::File, State::Deleted);
        e.size = size;
        e
    }

    #[test]
    fn globs() {
        for (p, t, ok) in [
            ("*.jpg", "a.jpg", true),
            ("*.jpg", "a.jpeg", false),
            ("img_????.*", "img_0001.cr2", true),
            ("*a*b*", "xxaxxbxx", true),
            ("a*", "ba", false),
            ("*", "", true),
            ("отч?т*", "отчёт.doc", true),
        ] {
            assert_eq!(glob(p, t), ok, "{p} {t}");
        }
    }

    #[test]
    fn conditions_combine() {
        let v = vec![e("Users/me/Photos/IMG_10.JPG", 10), e("Users/me/Photos/img_2.jpg", 2000), e("Users/me/Docs/plan.docx", 5), e("Users/meadow/x.jpg", 1)];
        let run = |f: Filter| f.apply(&v);
        assert_eq!(run(Filter::default()), [2, 1, 0, 3]);
        assert_eq!(run(Filter { text: "photos IMG".into(), ..Default::default() }), [1, 0]);
        assert_eq!(run(Filter { text: "*.jpg".into(), min_size: Some(5), ..Default::default() }), [1, 0]);
        assert_eq!(run(Filter { dir: Some("Users/me".into()), categories: vec![Category::Image], ..Default::default() }), [1, 0]);
        assert_eq!(run(Filter { sort: SortKey::Size, desc: true, ..Default::default() }), [1, 0, 2, 3]);
        assert_eq!(run(Filter { exts: vec![".DOCX".into()], ..Default::default() }), [2]);
    }

    #[test]
    fn numbers_sort_by_value() {
        let mut v = ["b10", "B2", "a", "b2x", "b002"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["a", "B2", "b002", "b2x", "b10"]);
    }
}
