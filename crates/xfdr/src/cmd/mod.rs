pub mod disks;
pub mod results;
pub mod tools;

use std::path::Path;
use std::sync::Arc;

use xfdr_core::error::{Error, Result};
use xfdr_core::scan::{Scan, ScanOptions};
use xfdr_core::source::Media;
use xfdr_core::text::Text;
use xfdr_core::{device, session};

use crate::lang::{lang, tr};
use crate::progress::Look;
use crate::{progress, sources, term};

/// A saved scan rather than a disk or an image.
pub fn is_session(path: &str) -> bool {
    !device::is_device_path(&device::normalize_path(path)) && Path::new(path).is_file() && session::header(Path::new(path)).is_ok()
}

/// Results of a saved scan, or of a new one.
pub fn results(source: &str, options: ScanOptions, other: Option<&str>, look: Look) -> Result<Arc<Scan>> {
    if is_session(source) {
        return session::load(Path::new(source), other);
    }
    let media = Media::open(source)?;
    if let Some(a) = sources::advice(&media) {
        if a.failing {
            term::warning(a.text);
        } else if look != Look::Quiet {
            term::aside(a.text);
        }
        if a.system && look != Look::Quiet {
            term::aside(tr(sources::SYSTEM.0, sources::SYSTEM.1));
        }
    }
    let name = device::find(media.label()).map_or_else(|| term::clean(source), |d| sources::name(&d));
    let scan = Scan::new(media, options);
    match progress::scan(&scan, &name, look) {
        // What was found before the interruption is still worth showing.
        Err(Error::Cancelled) => term::warning(tr("The search was stopped, what was found is here.", "Поиск остановлен, найденное здесь.")),
        r => r?,
    }
    // The log was not shown, but what could not be read is news.
    if look == Look::Quiet
        && let Ok(v) = scan.volumes.read()
    {
        v.iter().filter_map(|v| v.error.as_ref()).for_each(|e| term::warning(&term::clean(&e.of(lang()))));
    }
    Ok(scan)
}

/// The command to go on with.
pub fn next(command: &str) {
    println!("  {} {}\n", term::dim(tr("Next:", "Дальше:")), term::bold(command));
}

/// An error for another program: its code never changes, the words may.
pub fn failure(e: &Error) -> serde_json::Value {
    failed(e.code(), &e.text())
}

pub fn failed(code: &str, t: &Text) -> serde_json::Value {
    let mut v = serde_json::json!({ "error": code, "message": t.en, "ru": t.ru });
    if !t.pattern.is_empty() {
        (v["pattern"], v["args"]) = (t.pattern.clone().into(), serde_json::json!(t.args));
    }
    v
}

/// An error in the language of the user, with what to do about it.
pub fn explain(e: &Error) -> String {
    let text = term::clean(&e.text().of(lang()));
    match e {
        Error::AccessDenied(_) => format!("{text} {}", rights_hint()),
        _ => text,
    }
}

fn rights_hint() -> &'static str {
    if cfg!(windows) {
        tr("Open the terminal as administrator, or run xfdr ui.", "Откройте терминал от имени администратора или запустите xfdr ui.")
    } else {
        tr("Run the same with sudo.", "Запустите то же самое через sudo.")
    }
}

pub fn exit_code(e: &Error) -> i32 {
    match e {
        Error::AccessDenied(_) => 3,
        Error::UnsafeDestination(_) => 4,
        Error::Cancelled => 130,
        _ => 1,
    }
}
