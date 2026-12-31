//! The language, chosen once at the start.
//!
//! The page speaks all of them. The terminal speaks English and Russian, and
//! English to everybody else.

use std::sync::OnceLock;

pub use xfdr_core::text::Lang;

static LANG: OnceLock<Lang> = OnceLock::new();

/// `--lang` is looked for before the arguments are parsed, because the help
/// itself is translated.
pub fn init(args: &[String]) {
    let asked = args.iter().enumerate().find_map(|(i, a)| match a.strip_prefix("--lang") {
        Some("") => args.get(i + 1).map(String::as_str),
        Some(v) => v.strip_prefix('='),
        None => None,
    });
    let env = std::env::var("XFDR_LANG").ok();
    let _ = LANG.set(asked.or(env.as_deref()).and_then(Lang::from_code).unwrap_or_else(system));
}

#[cfg(windows)]
fn system() -> Lang {
    // SAFETY: takes no arguments and only returns a number.
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    match id & 0x3ff {
        0x04 => Lang::Zh,
        0x07 => Lang::De,
        0x0a => Lang::Es,
        0x0c => Lang::Fr,
        0x10 => Lang::It,
        0x11 => Lang::Ja,
        0x15 => Lang::Pl,
        0x16 => Lang::Pt,
        0x19 => Lang::Ru,
        0x1f => Lang::Tr,
        0x22 => Lang::Uk,
        _ => Lang::En,
    }
}

#[cfg(not(windows))]
fn system() -> Lang {
    ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty())).and_then(|s| Lang::from_code(&s)).unwrap_or_default()
}

/// For the page.
pub fn chosen() -> Lang {
    LANG.get().copied().unwrap_or_default()
}

/// For the terminal.
pub fn lang() -> Lang {
    if chosen() == Lang::Ru { Lang::Ru } else { Lang::En }
}

pub fn is_ru() -> bool {
    lang() == Lang::Ru
}

pub fn tr(en: &'static str, ru: &'static str) -> &'static str {
    if is_ru() { ru } else { en }
}

/// `trf!("{n} files", "файлов: {n}")`
#[macro_export]
macro_rules! trf {
    ($en:literal, $ru:literal $(, $($arg:tt)*)?) => {
        if $crate::lang::is_ru() { format!($ru $(, $($arg)*)?) } else { format!($en $(, $($arg)*)?) }
    };
}

pub fn size(n: u64) -> String {
    if is_ru() { xfdr_core::bytes::human_size_ru(n) } else { xfdr_core::bytes::human_size(n) }
}

pub fn percent(n: impl Into<u64>) -> String {
    xfdr_core::entry::percent(n.into(), lang())
}

/// 12345678 → "12 345 678"
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push(if is_ru() { '\u{a0}' } else { ',' });
        }
        o.push(c);
    }
    o
}

/// "1:02:03" or "4:05"
pub fn duration(s: u64) -> String {
    if s >= 86400 {
        trf!("{} d {} h", "{} д {} ч", s / 86400, s % 86400 / 3600)
    } else if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn date(ms: Option<i64>) -> String {
    ms.and_then(chrono::DateTime::from_timestamp_millis).map(|d| d.with_timezone(&chrono::Local).format(tr("%Y-%m-%d %H:%M", "%d.%m.%Y %H:%M")).to_string()).unwrap_or_default()
}

/// Names of the engine's values in the language of the interface.
pub mod names {
    use xfdr_core::category::Category;
    use xfdr_core::control::Stage;
    use xfdr_core::entry::State;
    use xfdr_core::health::Verdict;
    use xfdr_core::imaging::Pass;
    use xfdr_core::recover::Outcome;

    use super::tr;

    pub fn state(s: State) -> &'static str {
        match s {
            State::Deleted => tr("deleted", "удалён"),
            State::Recycled => tr("recycle bin", "в корзине"),
            State::Lost => tr("lost volume", "с потерянного тома"),
            State::Carved => tr("by content", "по содержимому"),
            State::Existing => tr("live", "на месте"),
        }
    }

    pub fn category(c: Category) -> &'static str {
        match c {
            Category::Image => tr("images", "изображения"),
            Category::Video => tr("video", "видео"),
            Category::Audio => tr("audio", "аудио"),
            Category::Document => tr("documents", "документы"),
            Category::Archive => tr("archives", "архивы"),
            Category::Code => tr("code", "код"),
            Category::Database => tr("databases and keys", "базы и ключи"),
            Category::Mail => tr("mail", "почта"),
            Category::Executable => tr("programs", "программы"),
            Category::Font => tr("fonts", "шрифты"),
            Category::System => tr("system", "системные"),
            Category::Other => tr("other", "прочее"),
            Category::Folder => tr("folders", "папки"),
        }
    }

    pub fn stage(s: Stage) -> &'static str {
        match s {
            Stage::Starting => tr("Starting", "Запуск"),
            Stage::Partitions => tr("Reading the partition table", "Чтение таблицы разделов"),
            Stage::Metadata => tr("Reading file system records", "Чтение записей файловой системы"),
            Stage::Sweep => tr("Searching free space by content", "Поиск по содержимому в свободном месте"),
            Stage::Checking => tr("Checking the files found", "Проверка найденных файлов"),
            Stage::Done => tr("Done", "Готово"),
        }
    }

    pub fn pass(p: Pass) -> &'static str {
        match p {
            Pass::Copy => tr("Copying healthy areas", "Копирование здоровых областей"),
            Pass::Remains => tr("Copying what was skipped", "Копирование пропущенного"),
            Pass::Trim => tr("Finding the edges of bad areas", "Поиск границ плохих областей"),
            Pass::Scrape => tr("Reading sector by sector", "Чтение по одному сектору"),
            Pass::Retry => tr("Retrying bad sectors", "Повтор плохих секторов"),
            Pass::Done => tr("Done", "Готово"),
        }
    }

    pub fn outcome(o: Outcome) -> &'static str {
        match o {
            Outcome::Saved => tr("saved", "сохранено"),
            Outcome::Damaged => tr("saved with damage", "сохранено с повреждениями"),
            Outcome::Blank => tr("only zeros inside", "внутри только нули"),
            Outcome::Skipped => tr("skipped, nothing left", "пропущено, ничего не осталось"),
            Outcome::Failed => tr("failed", "не удалось"),
        }
    }

    pub fn verdict(v: Verdict) -> &'static str {
        match v {
            Verdict::Good => tr("healthy", "исправен"),
            Verdict::Caution => tr("worn or damaged", "износ или сбои"),
            Verdict::Bad => tr("failing", "умирает"),
        }
    }
}

/// Russian names of the formats known by content; those that are the same in
/// every language are left out.
pub fn format_ru(id: &str) -> Option<&'static str> {
    Some(match id {
        "jpeg" => "Изображение JPEG",
        "png" => "Изображение PNG",
        "gif" => "Изображение GIF",
        "bmp" => "Изображение BMP",
        "tiff" => "TIFF и снимки RAW",
        "raf" => "Снимок RAW Fujifilm",
        "psd" => "Документ Photoshop",
        "ico" => "Значок Windows",
        "jp2" => "Изображение JPEG 2000",
        "flv" => "Видео Flash",
        "mpeg" => "Видео MPEG",
        "ts" => "Видеопоток MPEG",
        "mp3" => "Аудио MP3",
        "aac" => "Аудио AAC",
        "flac" => "Аудио FLAC",
        "iff" => "Аудио AIFF",
        "pdf" => "Документ PDF",
        "rtf" => "Текст RTF",
        "djvu" => "Документ DjVu",
        "dwg" => "Чертёж AutoCAD",
        "html" => "Веб-страница",
        "vcard" => "Контакты",
        "ical" => "Календарь",
        "eml" => "Письмо",
        "rar" => "Архив RAR",
        "7z" => "Архив 7-Zip",
        "gzip" => "Архив GZIP",
        "bzip2" => "Архив BZIP2",
        "xz" => "Архив XZ",
        "zstd" => "Архив Zstandard",
        "lz4" => "Архив LZ4",
        "tar" => "Архив TAR",
        "cab" => "Архив CAB",
        "ar" => "Пакет DEB, статическая библиотека",
        "sqlite" => "База SQLite",
        "kdbx" => "База паролей KeePass",
        "access" => "База Access",
        "pem" => "Ключи и сертификаты",
        "pst" => "Почтовый ящик Outlook",
        "pe" => "Программа Windows",
        "elf" => "Программа Linux",
        "sfnt" => "Шрифт TrueType, OpenType",
        "woff" => "Веб-шрифт",
        "blend" => "Проект Blender",
        "torrent" => "Торрент",
        "regf" => "Куст реестра",
        "evtx" => "Журнал событий Windows",
        _ => return None,
    })
}

/// Why a file got its grade: the flags of the engine in plain words.
pub fn flag(f: &str) -> &'static str {
    match f {
        "resident" => tr("kept inside the file table itself", "хранится прямо в таблице файлов"),
        "allFree" => tr("all its blocks are still free", "все его блоки до сих пор свободны"),
        "partlyReused" => tr("some of its blocks belong to other files now", "часть его блоков уже занята другими файлами"),
        "reused" => tr("all of its blocks belong to other files now", "все его блоки уже заняты другими файлами"),
        "headerOk" => tr("the beginning matches the type", "начало соответствует типу файла"),
        "headerMismatch" => tr("the beginning does not match the type", "начало не соответствует типу файла"),
        "zeroed" => tr("only zeros inside: erased by TRIM or never written", "внутри одни нули: стёрт TRIM или не был записан"),
        "layoutGuessed" => tr("its place on the disk is a guess", "место на диске определено предположительно"),
        "sizeGuessed" => tr("its size is a guess", "размер определён предположительно"),
        "compressed" => tr("stored compressed", "хранится сжатым"),
        "encrypted" => tr("encrypted, the key is needed to open it", "зашифрован, без ключа не открыть"),
        "sparse" => tr("has holes without data", "содержит пустоты без данных"),
        "fromJournal" => tr("found through the file system journal", "найден через журнал файловой системы"),
        "pathLost" => tr("its folder is unknown", "исходная папка неизвестна"),
        "nameLost" => tr("its name is unknown", "исходное имя неизвестно"),
        "shared" => tr("another deleted file claims the same place", "на то же место претендует другой удалённый файл"),
        "badSectors" => tr("lies on unreadable sectors", "лежит на нечитаемых секторах"),
        "unsupported" => tr("stored in a way that cannot be decoded", "хранится способом, который не удаётся разобрать"),
        "fragmented" => tr("was stored in several pieces", "хранился несколькими кусками"),
        "structureOk" => tr("its structure was followed to the end", "структура проверена до конца файла"),
        "endUnknown" => tr("its end was not found", "конец файла не найден"),
        "noContent" => tr("only the name is left", "осталось только имя"),
        "renamedBack" => tr("the name is restored from the recycle bin", "имя восстановлено по данным корзины"),
        _ => "",
    }
}
