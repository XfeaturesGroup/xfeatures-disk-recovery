use std::io;

use crate::text;
use crate::text::Text;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] io::Error),
    /// The operating system refused raw access: the process is not elevated.
    #[error("Access to {0} is denied: only a program with administrator rights can read a whole disk.")]
    AccessDenied(String),
    #[error("{0} not found")]
    NotFound(String),
    #[error("{0}")]
    Unsupported(Text),
    #[error("Damaged: {0}")]
    Corrupt(String),
    /// Writing here could destroy the very data being recovered.
    #[error("{0}")]
    UnsafeDestination(Text),
    #[error("The disk has disappeared: check the cable.")]
    DeviceLost,
    #[error("Stopped.")]
    Cancelled,
    #[error("An error inside the program: {0}")]
    Internal(String),
}

impl Error {
    pub fn corrupt(msg: impl Into<String>) -> Self {
        Error::Corrupt(msg.into())
    }

    /// Stable machine-readable code for the JSON output and the web API.
    pub fn code(&self) -> &'static str {
        match self {
            Error::Io(_) => "io",
            Error::AccessDenied(_) => "access_denied",
            Error::NotFound(_) => "not_found",
            Error::Unsupported(_) => "unsupported",
            Error::Corrupt(_) => "corrupt",
            Error::UnsafeDestination(_) => "unsafe_destination",
            Error::DeviceLost => "device_lost",
            Error::Cancelled => "cancelled",
            Error::Internal(_) => "internal",
        }
    }

    /// What has happened, for people.
    pub fn text(&self) -> Text {
        match self {
            Error::Unsupported(t) | Error::UnsafeDestination(t) => t.clone(),
            Error::Io(e) => of_system(e),
            Error::AccessDenied(p) => text!(
                "Access to {} is denied: only a program with administrator rights can read a whole disk.",
                "Нет доступа к {}: прочитать диск целиком может только программа с правами администратора.",
                p
            ),
            Error::NotFound(p) => text!("{} not found", "Не найдено: {}", p),
            Error::Corrupt(m) => text!("Damaged: {}", "Повреждено: {}", m),
            Error::DeviceLost => text!("The disk has disappeared: check the cable.", "Диск пропал: проверьте кабель."),
            Error::Cancelled => text!("Stopped.", "Остановлено."),
            Error::Internal(m) => text!("An error inside the program: {}", "Ошибка внутри программы: {}", m),
        }
    }
}

/// The system speaks its own language and often about nothing: the usual
/// troubles are told in plain words.
fn of_system(e: &io::Error) -> Text {
    use io::ErrorKind as K;
    match e.kind() {
        K::NotFound => text!("There is no such file or folder.", "Такого файла или папки нет."),
        K::PermissionDenied => text!("The system gives no access here.", "Система не даёт сюда доступа."),
        K::AlreadyExists => text!("There is a file with this name already.", "Файл с таким именем уже есть."),
        K::StorageFull | K::QuotaExceeded => text!("The disk is full.", "На диске кончилось место."),
        K::ReadOnlyFilesystem => text!("Nothing can be written to this disk: it is read-only.", "На этот диск ничего не записать: он только для чтения."),
        K::FileTooLarge => {
            text!("The file is too large for this disk. FAT32 holds no files over 4 GB.", "Файл слишком большой для этого диска. На FAT32 не бывает файлов больше 4 ГБ.")
        }
        K::NotADirectory => text!("A folder is needed here, and this is a file.", "Здесь нужна папка, а это файл."),
        _ => Text::same(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Lang;

    #[test]
    fn every_error_speaks_both_languages() {
        let all = [
            Error::from(io::Error::from(io::ErrorKind::StorageFull)),
            Error::AccessDenied("x".into()),
            Error::NotFound("x".into()),
            Error::Unsupported(text!("No.", "Нет.")),
            Error::corrupt("x"),
            Error::UnsafeDestination(text!("No.", "Нет.")),
            Error::DeviceLost,
            Error::Cancelled,
            Error::Internal("x".into()),
        ];
        for e in all {
            let t = e.text();
            assert!((matches!(e, Error::Io(_)) || t.of(Lang::En) == e.to_string()) && t.ru.chars().any(|c| ('а'..='я').contains(&c)), "{e:?}: {t:?}");
        }
    }
}
