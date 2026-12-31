//! Sentences for people, in every language of the program.
//!
//! English and Russian stand in the code itself. The other languages are in
//! `phrases.txt`, under the English sentence they translate.

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::bytes::{human_size, human_size_ru, size_in};

macro_rules! langs {
    ($($name:ident = $code:literal,)*) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub enum Lang {
            #[default]
            $($name,)*
        }

        impl Lang {
            pub const ALL: &[Lang] = &[$(Lang::$name),*];

            pub fn code(self) -> &'static str {
                match self {
                    $(Lang::$name => $code,)*
                }
            }
        }
    };
}

langs! {
    En = "en",
    De = "de",
    Es = "es",
    Fr = "fr",
    It = "it",
    Pl = "pl",
    Pt = "pt",
    Tr = "tr",
    Uk = "uk",
    Ru = "ru",
    Zh = "zh",
    Ja = "ja",
}

type Phrases = HashMap<&'static str, &'static str>;

/// A line is an English sentence; the lines under it begin with two spaces and
/// a code of a language.
fn parse(text: &'static str) -> HashMap<Lang, Phrases> {
    let mut all: HashMap<Lang, Phrases> = HashMap::new();
    let mut key = "";
    for l in text.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        match l.strip_prefix("  ").and_then(|l| l.split_once(' ')) {
            Some((code, said)) => {
                if let Some(lang) = Lang::from_code(code) {
                    all.entry(lang).or_default().insert(key, said);
                }
            }
            None => key = l,
        }
    }
    all
}

/// The sentences of the engine in another language, by their English patterns.
pub fn phrases(lang: Lang) -> &'static Phrases {
    static ALL: OnceLock<HashMap<Lang, Phrases>> = OnceLock::new();
    static NONE: OnceLock<Phrases> = OnceLock::new();
    ALL.get_or_init(|| parse(include_str!("phrases.txt"))).get(&lang).unwrap_or_else(|| NONE.get_or_init(HashMap::new))
}

impl Lang {
    /// `de`, `de-AT`, `de_AT.UTF-8`.
    pub fn from_code(s: &str) -> Option<Self> {
        let short = s.split(['-', '_', '.', '@']).next()?.to_ascii_lowercase();
        Self::ALL.iter().copied().find(|l| l.code() == short)
    }

    pub fn pick(self, en: &'static str, ru: &'static str) -> &'static str {
        match self {
            Lang::En => en,
            Lang::Ru => ru,
            l => phrases(l).get(en).copied().unwrap_or(en),
        }
    }

    /// The form of a word that goes with a number. In `phrases.txt` the forms
    /// stand in one line, as in `file|files`.
    pub fn form(self, n: u64, en: [&'static str; 2], ru: [&'static str; 3]) -> &'static str {
        let (ones, tens) = (n % 10, n % 100);
        let few = (2..=4).contains(&ones) && !(12..=14).contains(&tens);
        let slavic = if ones == 1 && tens != 11 {
            0
        } else if few {
            1
        } else {
            2
        };
        let i = match self {
            Lang::Ru => return ru[slavic],
            Lang::En => return en[(n != 1) as usize],
            Lang::Uk => slavic,
            Lang::Pl => {
                if n == 1 {
                    0
                } else if few {
                    1
                } else {
                    2
                }
            }
            Lang::Fr => (n > 1) as usize,
            _ => (n != 1) as usize,
        };
        let forms = || phrases(self).iter().find_map(|(k, v)| (k.split_once('|')? == (en[0], en[1])).then_some(*v));
        // A language with fewer forms uses its last one.
        forms().and_then(|f| f.split('|').take(i + 1).last()).unwrap_or(en[(n != 1) as usize])
    }

    pub fn size(self, n: u64) -> String {
        match self {
            Lang::En | Lang::Zh | Lang::Ja => human_size(n),
            Lang::Ru | Lang::Uk => human_size_ru(n),
            Lang::Fr => size_in(n, &["o", "Ko", "Mo", "Go", "To", "Po"], ','),
            _ => size_in(n, &["B", "KB", "MB", "GB", "TB", "PB"], ','),
        }
    }

    /// Day and time for `chrono`.
    pub fn date_format(self) -> &'static str {
        match self {
            Lang::En | Lang::Zh => "%Y-%m-%d %H:%M",
            Lang::Ja => "%Y/%m/%d %H:%M",
            Lang::Es | Lang::Fr | Lang::It | Lang::Pt => "%d/%m/%Y %H:%M",
            _ => "%d.%m.%Y %H:%M",
        }
    }
}

/// What is put into a sentence. A size is written differently in every
/// language, so it stays a number till the end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Arg {
    Size(u64),
    Text(String),
}

/// A number of bytes inside `text!`.
pub struct Size(pub u64);

impl From<Size> for Arg {
    fn from(s: Size) -> Self {
        Arg::Size(s.0)
    }
}

impl<T: fmt::Display> From<T> for Arg {
    fn from(v: T) -> Self {
        Arg::Text(v.to_string())
    }
}

/// What the engine has to say is said in all languages at once: it does not
/// know who listens, and what it says is saved and sent on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    pub en: String,
    pub ru: String,
    /// The English sentence before it was filled, and what fills it: enough to
    /// find and fill its translation.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pattern: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<Arg>,
}

/// Puts `args` in the places marked with `{}`.
fn fill(pattern: &str, args: &[Arg], lang: Lang) -> String {
    let mut out = String::with_capacity(pattern.len() + 32);
    let mut args = args.iter();
    for (i, part) in pattern.split("{}").enumerate() {
        if i > 0 {
            match args.next() {
                Some(Arg::Text(s)) => out.push_str(s),
                Some(Arg::Size(n)) => out.push_str(&lang.size(*n)),
                None => out.push_str("{}"),
            }
        }
        out.push_str(part);
    }
    out
}

impl Text {
    pub fn new(en: &'static str, ru: &'static str, args: Vec<Arg>) -> Self {
        debug_assert!(en.matches("{}").count() == args.len() && ru.matches("{}").count() == args.len(), "{en}");
        Self { en: fill(en, &args, Lang::En), ru: fill(ru, &args, Lang::Ru), pattern: en.into(), args }
    }

    /// The same with a name in front: `NTFS: the volume is encrypted.`
    pub fn about(self, name: &str) -> Self {
        let args = std::iter::once(Arg::Text(name.into())).chain(self.args).collect();
        Self { en: format!("{name}: {}", self.en), ru: format!("{name}: {}", self.ru), pattern: format!("{{}}: {}", self.pattern), args }
    }

    /// Names, numbers and messages of the system.
    pub fn same(s: impl Into<String>) -> Self {
        let s = s.into();
        Self { en: s.clone(), ru: s, pattern: String::new(), args: Vec::new() }
    }

    pub fn of(&self, lang: Lang) -> String {
        match lang {
            Lang::En => self.en.clone(),
            Lang::Ru => self.ru.clone(),
            l => {
                let said = |p: &str| phrases(l).get(p).copied();
                // See `about`; the page does the same in `web/src/words/index.ts`.
                let named = || self.pattern.strip_prefix("{}: ").and_then(said).map(|p| format!("{{}}: {p}"));
                said(&self.pattern).map(String::from).or_else(named).map_or_else(|| self.en.clone(), |p| fill(&p, &self.args, l))
            }
        }
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.en)
    }
}

/// `text!("{} is empty.", "{} пуст.", name)`. Only plain `{}` are filled.
#[macro_export]
macro_rules! text {
    ($en:literal, $ru:literal $(, $arg:expr)* $(,)?) => {
        $crate::text::Text::new($en, $ru, vec![$($crate::text::Arg::from($arg)),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_follow_numbers() {
        let say = |l: Lang, n| l.form(n, ["file", "files"], ["файл", "файла", "файлов"]);
        assert_eq!([1, 2, 5, 11, 21, 112, 122].map(|n| say(Lang::Ru, n)), ["файл", "файла", "файлов", "файлов", "файл", "файлов", "файла"]);
        assert_eq!([0, 1, 21].map(|n| say(Lang::En, n)), ["files", "file", "files"]);
        assert_eq!([1, 2, 5, 12, 21, 22].map(|n| say(Lang::Pl, n)), ["plik", "pliki", "plików", "plików", "plików", "pliki"]);
        assert_eq!([0, 1, 2].map(|n| say(Lang::Fr, n)), ["fichier", "fichier", "fichiers"]);
        assert_eq!([1, 2].map(|n| say(Lang::Ja, n)), ["件のファイル"; 2]);
    }

    #[test]
    fn a_sentence_is_told_in_every_language() {
        let t = text!("{} is a device, not a file.", "{}: это устройство, а не файл.", "disk0");
        assert_eq!(
            (t.en.as_str(), t.ru.as_str(), t.to_string().as_str()),
            ("disk0 is a device, not a file.", "disk0: это устройство, а не файл.", "disk0 is a device, not a file.")
        );
        assert_eq!(t.of(Lang::De), "disk0 ist ein Gerät und keine Datei.");
        // One that nobody has translated is told in English.
        let t = text!("{} of {}", "{} из {}", Size(1536), 5);
        assert_eq!((t.of(Lang::En), t.of(Lang::Ru), t.of(Lang::Fr)), ("1.5 KB of 5".into(), "1,5 КБ из 5".into(), "1.5 KB of 5".into()));
        assert_eq!(serde_json::to_value(&t).unwrap()["args"], serde_json::json!([1536, "5"]));
    }

    #[test]
    fn codes_of_systems_are_understood() {
        for (s, l) in [("de", Lang::De), ("pt-BR", Lang::Pt), ("zh_CN.UTF-8", Lang::Zh), ("RU", Lang::Ru), ("ja@x", Lang::Ja)] {
            assert_eq!(Lang::from_code(s), Some(l), "{s}");
        }
        assert_eq!((Lang::from_code("C"), Lang::from_code("")), (None, None));
    }

    /// Every phrase is there in every language, with the same places to fill.
    #[test]
    fn nothing_is_left_untranslated() {
        let all = include_str!("phrases.txt");
        let keys: Vec<&str> = all.lines().filter(|l| !l.is_empty() && !l.starts_with([' ', '#'])).collect();
        assert!(keys.len() > 60);
        for &l in Lang::ALL.iter().filter(|l| !matches!(l, Lang::En | Lang::Ru)) {
            for k in &keys {
                let said = phrases(l).get(k).unwrap_or_else(|| panic!("{l:?} has no “{k}”"));
                assert_eq!(said.matches("{}").count(), k.matches("{}").count(), "{l:?}: {said}");
            }
            assert_eq!(phrases(l).len(), keys.len(), "{l:?}");
        }
    }

    /// Every sentence of the engine and of the window is in the list. What only
    /// the terminal says is told in English and Russian.
    #[test]
    fn every_sentence_is_listed() {
        fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|e| e == "rs") && !p.ends_with("text.rs") {
                    out.push(std::fs::read_to_string(p).unwrap().split("#[cfg(test)]").next().unwrap().into());
                }
            }
        }
        let root = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
        let mut files = Vec::new();
        for src in ["src", "../xfdr/src/web"].map(|d| std::path::Path::new(&root).join(d)) {
            if src.is_dir() {
                walk(&src, &mut files);
            }
        }
        for f in &files {
            for mark in ["text!(", "lang.pick("] {
                for after in f.split(mark).skip(1) {
                    let Some(lit) = after.trim_start().strip_prefix('"').and_then(|a| a.split_once('"')) else { continue };
                    assert!(lit.0.is_empty() || phrases(Lang::De).contains_key(lit.0), "not in phrases.txt: {}", lit.0);
                }
            }
        }
    }
}
