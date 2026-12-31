//! What people type, understood generously: in either language, whichever is
//! on the screen, with the verb or without.

use xfdr_core::category::Family;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Nothing,
    /// Lines of the list, counted from one.
    Lines(Vec<usize>),
    All,
    More,
    /// What is in this line?
    Open(Option<usize>),
    Back,
    Deeper,
    Service,
    Names,
    /// Put the whole search into a file, maybe a named one.
    Keep(Option<String>),
    Help,
    Quit,
    Kind(Family),
    /// Look for this in names.
    Find(String),
}

/// Words that say what is meant by choosing anyway.
const VERBS: &[&str] = &["спасти", "сохранить", "восстановить", "записать", "recover", "save", "restore", "rescue"];
const OPEN: &[&str] = &["открыть", "открой", "посмотреть", "показать", "open", "show", "look"];

pub fn parse(text: &str) -> Answer {
    let text = text.trim();
    if text.is_empty() {
        return Answer::Nothing;
    }
    for (a, b) in [('"', '"'), ('«', '»'), ('“', '”'), ('\'', '\'')] {
        if let Some(inner) = text.strip_prefix(a).and_then(|t| t.strip_suffix(b)).filter(|t| !t.trim().is_empty()) {
            return Answer::Find(inner.trim().into());
        }
    }
    let low = text.to_lowercase();
    if let Some(a) = word(&low) {
        return a;
    }
    let (first, rest) = low.split_once(char::is_whitespace).map_or((low.as_str(), ""), |(a, b)| (a, b.trim()));
    if OPEN.contains(&first) {
        return match rest.trim_start_matches('№').parse() {
            Ok(n) => Answer::Open(Some(n)),
            Err(_) if rest.is_empty() => Answer::Open(None),
            Err(_) => parse(rest),
        };
    }
    if let Some(n) = low.strip_suffix('?').and_then(|n| n.trim().parse().ok()) {
        return Answer::Open(Some(n));
    }
    if VERBS.contains(&first) {
        if ["поиск", "search"].contains(&rest.split_whitespace().next().unwrap_or("")) {
            // As it was typed: a path may care for the case.
            let after = |s: &str| s.trim_start().split_once(char::is_whitespace).map(|x| x.1.trim().to_string());
            return Answer::Keep(after(text).and_then(|s| after(&s)).filter(|p| !p.is_empty()));
        }
        return if rest.is_empty() { Answer::Help } else { parse(rest) };
    }
    numbers(&low).map_or_else(|| Answer::Find(text.into()), Answer::Lines)
}

fn word(s: &str) -> Option<Answer> {
    Some(match s {
        "всё" | "все" | "all" | "*" | "everything" => Answer::All,
        "ещё" | "еще" | "дальше" | "more" | "next" => Answer::More,
        "назад" | "back" | ".." => Answer::Back,
        "глубже" | "глубокий поиск" | "deeper" | "deep" => Answer::Deeper,
        "служебные" | "служебные файлы" | "service" | "service files" => Answer::Service,
        "имена" | "только имена" | "names" | "only names" => Answer::Names,
        "?" | "справка" | "помощь" | "help" | "h" => Answer::Help,
        // The last one is what the key Q types on a Russian keyboard.
        "выход" | "выйти" | "закрыть" | "quit" | "exit" | "q" | "й" => Answer::Quit,
        "фото" | "фотографии" | "картинки" | "photo" | "photos" | "pictures" | "images" => Answer::Kind(Family::Photo),
        "видео" | "video" | "videos" => Answer::Kind(Family::Video),
        "документы" | "documents" | "docs" => Answer::Kind(Family::Document),
        "звук" | "музыка" | "аудио" | "sound" | "music" | "audio" => Answer::Kind(Family::Sound),
        "почта" | "письма" | "mail" | "email" => Answer::Kind(Family::Mail),
        "архивы" | "archives" | "backups" => Answer::Kind(Family::Archive),
        "код" | "код и данные" | "code" => Answer::Kind(Family::Data),
        "программы" | "programs" => Answer::Kind(Family::Program),
        _ => return None,
    })
}

/// `1, 3-5 8`
fn numbers(s: &str) -> Option<Vec<usize>> {
    // Spaces around a dash belong to the range.
    let mut t = s.replace(['–', '—'], "-").replace("..", "-");
    for (a, b) in [(" -", "-"), ("- ", "-")] {
        while t.contains(a) {
            t = t.replace(a, b);
        }
    }
    let mut v = Vec::new();
    for p in t.split([',', ';', ' ']).map(|p| p.trim_matches(['№', '.'])).filter(|p| !p.is_empty()) {
        match p.split_once('-') {
            None => v.push(p.parse().ok()?),
            Some((a, b)) => {
                let (a, b): (usize, usize) = (a.parse().ok()?, b.parse().ok()?);
                // Longer than any list a person reads: a mistake or a name.
                if a.abs_diff(b) > 100_000 {
                    return None;
                }
                v.extend(a.min(b)..=a.max(b));
            }
        }
    }
    v.sort_unstable();
    v.dedup();
    (!v.is_empty()).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_in_any_shape() {
        for (s, v) in [
            ("3", vec![3]),
            ("1,3", vec![1, 3]),
            ("5 1", vec![1, 5]),
            ("1-3", vec![1, 2, 3]),
            ("3 – 1; 7", vec![1, 2, 3, 7]),
            ("№2", vec![2]),
            ("1..3", vec![1, 2, 3]),
            ("2.", vec![2]),
        ] {
            assert_eq!(parse(s), Answer::Lines(v), "{s}");
        }
        for s in ["1-", "IMG 1", "2024-12-31", "1-9999999999", "3a"] {
            assert_eq!(parse(s), Answer::Find(s.into()), "{s}");
        }
    }

    #[test]
    fn words_in_both_languages() {
        for (s, a) in [
            ("", Answer::Nothing),
            (" ВСЁ ", Answer::All),
            ("спасти всё", Answer::All),
            ("save 2, 4", Answer::Lines(vec![2, 4])),
            ("спасти", Answer::Help),
            ("спасти договор", Answer::Find("договор".into())),
            ("открыть 12", Answer::Open(Some(12))),
            ("открыть", Answer::Open(None)),
            ("12?", Answer::Open(Some(12))),
            ("показать фото", Answer::Kind(Family::Photo)),
            ("Сохранить поиск", Answer::Keep(None)),
            (r"save search E:\Мои Поиски\D.xfdr", Answer::Keep(Some(r"E:\Мои Поиски\D.xfdr".into()))),
            ("«всё»", Answer::Find("всё".into())),
            ("\"2024\"", Answer::Find("2024".into())),
            ("*.DOCX", Answer::Find("*.DOCX".into())),
            ("Договор Заря", Answer::Find("Договор Заря".into())),
            ("Й", Answer::Quit),
        ] {
            assert_eq!(parse(s), a, "{s}");
        }
    }
}
