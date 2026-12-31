//! Printing that never stops the work.
//!
//! The macros of the standard library panic when nobody reads any more, and
//! `xfdr recover … | head` would leave the files half saved. Here a reader who
//! has gone is not an error, and a full disk under `> list.json` is one that
//! `main` tells at the end.

use std::fmt::Arguments;
use std::io::{ErrorKind, Result, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static GONE: AtomicBool = AtomicBool::new(false);
static FAULT: Mutex<Option<std::io::Error>> = Mutex::new(None);

/// Standard output that takes everything, also when nobody listens.
pub struct Out;

impl Out {
    fn after(r: Result<()>) {
        let Err(e) = r else { return };
        GONE.store(true, Ordering::Relaxed);
        if e.kind() != ErrorKind::BrokenPipe
            && let Ok(mut f) = FAULT.lock()
        {
            f.get_or_insert(e);
        }
    }
}

impl Write for Out {
    fn write(&mut self, b: &[u8]) -> Result<usize> {
        if !GONE.load(Ordering::Relaxed) {
            Self::after(std::io::stdout().write_all(b));
        }
        Ok(b.len())
    }

    fn flush(&mut self) -> Result<()> {
        if !GONE.load(Ordering::Relaxed) {
            Self::after(std::io::stdout().flush());
        }
        Ok(())
    }
}

pub fn out(a: Arguments, end: &str) {
    // In one piece, so that lines of two threads do not mix.
    let _ = Out.write_all(format!("{a}{end}").as_bytes());
}

pub fn err(a: Arguments, end: &str) {
    let _ = std::io::stderr().write_all(format!("{a}{end}").as_bytes());
}

/// Nobody reads any more, so what is only shown need not be read from the disk.
pub fn is_unheard() -> bool {
    GONE.load(Ordering::Relaxed)
}

/// What kept the output from being written, if anything did.
pub fn fault() -> Option<std::io::Error> {
    let _ = Out.flush();
    FAULT.lock().ok()?.take()
}

macro_rules! print { ($($a:tt)*) => { $crate::say::out(format_args!($($a)*), "") } }
macro_rules! println { () => { $crate::say::out(format_args!(""), "\n") }; ($($a:tt)*) => { $crate::say::out(format_args!($($a)*), "\n") } }
macro_rules! eprint { ($($a:tt)*) => { $crate::say::err(format_args!($($a)*), "") } }
macro_rules! eprintln { () => { $crate::say::err(format_args!(""), "\n") }; ($($a:tt)*) => { $crate::say::err(format_args!($($a)*), "\n") } }
