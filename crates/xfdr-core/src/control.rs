//! What a long operation shows of itself, and how it is stopped.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::error::{Error, Result};
use crate::text::Text;

/// Cells of the disk map drawn by the interfaces.
pub const MAP_CELLS: usize = 1200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[repr(u8)]
pub enum Stage {
    Starting = 0,
    Partitions = 1,
    Metadata = 2,
    Sweep = 3,
    Checking = 4,
    Done = 5,
}

impl Stage {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Stage::Partitions,
            2 => Stage::Metadata,
            3 => Stage::Sweep,
            4 => Stage::Checking,
            5 => Stage::Done,
            _ => Stage::Starting,
        }
    }
}

/// Facts about a map cell, combined with OR.
pub mod cell {
    pub const READ: u8 = 1;
    /// Holds blocks of live files.
    pub const USED: u8 = 2;
    /// Something recoverable begins here.
    pub const FOUND: u8 = 4;
    pub const BAD: u8 = 8;
    /// File system structures.
    pub const META: u8 = 16;
    /// Free space with something other than zeros in it.
    pub const DATA: u8 = 32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    Info,
    Warn,
    Error,
}

/// A line of the log.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub at: i64,
    pub level: Level,
    #[serde(flatten)]
    pub text: Text,
}

/// Reasons to wait, and the time spent waiting.
#[derive(Default)]
struct Halt {
    paused: bool,
    /// Others who need the disk to themselves for a while.
    holders: u32,
    since: Option<Instant>,
    idle: Duration,
}

impl Halt {
    fn is_on(&self) -> bool {
        self.paused || self.holders > 0
    }
}

pub struct Control {
    cancel: AtomicBool,
    winding_up: AtomicBool,
    halt: Mutex<Halt>,
    resume: Condvar,
    started: Instant,
    /// How long it took, once it is over; until then `u64::MAX`.
    took_ms: AtomicU64,
    stage: AtomicU8,
    pub done: AtomicU64,
    pub total: AtomicU64,
    /// Media offset being read now.
    pub position: AtomicU64,
    /// Free space looked at by the sweep, and how much of it was zeros.
    pub free_seen: AtomicU64,
    pub free_zero: AtomicU64,
    map: Vec<AtomicU8>,
    map_len: AtomicU64,
    log: Mutex<VecDeque<LogLine>>,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            cancel: AtomicBool::new(false),
            winding_up: AtomicBool::new(false),
            halt: Mutex::new(Halt::default()),
            resume: Condvar::new(),
            started: Instant::now(),
            took_ms: AtomicU64::new(u64::MAX),
            stage: AtomicU8::new(0),
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            position: AtomicU64::new(0),
            free_seen: AtomicU64::new(0),
            free_zero: AtomicU64::new(0),
            map: (0..MAP_CELLS).map(|_| AtomicU8::new(0)).collect(),
            map_len: AtomicU64::new(0),
            log: Mutex::new(VecDeque::new()),
        }
    }
}

/// While it lives, the work it was taken from waits. See [`Control::hold`].
#[must_use]
pub struct Hold<'a>(&'a Control);

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.0.change(|h| h.holders -= 1);
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl Control {
    /// Asks to stop. The work may still put in order what it has; asked once
    /// more, it stops at once.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
        self.resume.notify_all();
    }

    /// Stops at once.
    pub fn abort(&self) {
        self.winding_up.store(true, Ordering::Release);
        self.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Lifts a cancellation, so that what was collected before it can be put
    /// in order. Works only once: the next cancellation is for good.
    pub fn wind_up(&self) -> bool {
        if self.winding_up.swap(true, Ordering::AcqRel) {
            return false;
        }
        self.set_paused(false);
        self.cancel.store(false, Ordering::Release);
        true
    }

    /// Was asked to stop and is putting things in order.
    pub fn is_winding_up(&self) -> bool {
        self.winding_up.load(Ordering::Acquire)
    }

    fn change(&self, f: impl FnOnce(&mut Halt)) {
        if let Ok(mut h) = self.halt.lock() {
            f(&mut h);
            if h.is_on() {
                h.since.get_or_insert_with(Instant::now);
            } else if let Some(t) = h.since.take() {
                h.idle += t.elapsed();
            }
        }
        self.resume.notify_all();
    }

    pub fn set_paused(&self, on: bool) {
        self.change(|h| h.paused = on);
    }

    pub fn is_paused(&self) -> bool {
        self.halt.lock().is_ok_and(|h| h.paused)
    }

    /// Makes the work wait until the guard is dropped, whatever the user does
    /// with the pause. Saving files goes before the search: two readers would
    /// only drag the head of a hard disk back and forth.
    pub fn hold(&self) -> Hold<'_> {
        self.change(|h| h.holders += 1);
        Hold(self)
    }

    pub fn is_held(&self) -> bool {
        self.halt.lock().is_ok_and(|h| h.holders > 0)
    }

    /// Called between units of work: waits while paused or held, fails when
    /// cancelled.
    pub fn checkpoint(&self) -> Result<()> {
        if self.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let Ok(mut h) = self.halt.lock() else { return Ok(()) };
        while h.is_on() && !self.is_cancelled() {
            h = match self.resume.wait_timeout(h, Duration::from_millis(250)) {
                Ok((g, _)) => g,
                Err(_) => return Ok(()),
            };
        }
        drop(h);
        if self.is_cancelled() { Err(Error::Cancelled) } else { Ok(()) }
    }

    /// Time spent on the work, without the time it was made to wait: it never
    /// goes back, and stands still to the nanosecond in a pause.
    pub fn elapsed(&self) -> Duration {
        let took = self.took_ms.load(Ordering::Relaxed);
        if took != u64::MAX {
            return Duration::from_millis(took);
        }
        let Ok(h) = self.halt.lock() else { return self.started.elapsed() };
        // One look at the clock for both: two would differ by a trifle.
        let now = Instant::now();
        let idle = h.idle + h.since.map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        now.saturating_duration_since(self.started).saturating_sub(idle)
    }

    pub fn begin(&self, stage: Stage, total: u64) {
        let took = if stage == Stage::Done { self.elapsed().as_millis() as u64 } else { u64::MAX };
        self.took_ms.store(took, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
        self.stage.store(stage as u8, Ordering::Relaxed);
    }

    pub fn stage(&self) -> Stage {
        Stage::from_u8(self.stage.load(Ordering::Relaxed))
    }

    pub fn advance(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }

    pub fn set_map_len(&self, len: u64) {
        self.map_len.store(len, Ordering::Relaxed);
    }

    /// Marks every cell the range touches.
    pub fn mark(&self, off: u64, len: u64, what: u8) {
        let total = self.map_len.load(Ordering::Relaxed);
        if total == 0 || len == 0 || off >= total {
            return;
        }
        let cell = |x: u64| ((x.min(total - 1) as u128 * MAP_CELLS as u128 / total as u128) as usize).min(MAP_CELLS - 1);
        for c in &self.map[cell(off)..=cell(off.saturating_add(len - 1))] {
            c.fetch_or(what, Ordering::Relaxed);
        }
    }

    pub fn map(&self) -> Vec<u8> {
        self.map.iter().map(|c| c.load(Ordering::Relaxed)).collect()
    }

    pub fn log(&self, level: Level, text: Text) {
        if let Ok(mut l) = self.log.lock() {
            if l.len() >= 500 {
                l.pop_front();
            }
            l.push_back(LogLine { at: now_ms(), level, text });
        }
    }

    /// Goes on with the log of earlier work.
    pub fn adopt_log(&self, lines: Vec<LogLine>) {
        if let Ok(mut l) = self.log.lock() {
            let new = std::mem::replace(&mut *l, lines.into());
            l.extend(new);
        }
    }

    pub fn log_lines(&self) -> Vec<LogLine> {
        self.log.lock().map(|l| l.iter().cloned().collect()).unwrap_or_default()
    }
}

/// Runs `f`, turning a panic into an error: a parser bug met on a damaged disk
/// must cost one volume, not the whole scan.
pub fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(p) => {
            let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            Err(Error::Internal(msg))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_marks_edges() {
        let c = Control::default();
        c.set_map_len(MAP_CELLS as u64 * 10);
        c.mark(0, 1, cell::READ);
        c.mark(u64::MAX, 5, cell::BAD);
        c.mark(MAP_CELLS as u64 * 10 - 1, u64::MAX, cell::FOUND);
        let m = c.map();
        assert_eq!((m[0], m[1], m[MAP_CELLS - 1]), (cell::READ, 0, cell::FOUND));
    }

    #[test]
    fn panics_become_errors() {
        let e = guarded::<()>(|| panic!("boom")).unwrap_err();
        assert_eq!(e.code(), "internal");
    }

    #[test]
    fn a_held_worker_goes_on_after_the_last_guard() {
        let c = std::sync::Arc::new(Control::default());
        let (a, b) = (c.hold(), c.hold());
        let c2 = c.clone();
        let t = std::thread::spawn(move || c2.checkpoint());
        drop(a);
        std::thread::sleep(Duration::from_millis(30));
        assert!(!t.is_finished() && c.is_held());
        drop(b);
        assert!(t.join().unwrap().is_ok() && !c.is_held());
        // Nothing was done while it was held, however many waited.
        assert!(c.elapsed() < Duration::from_millis(30), "{:?}", c.elapsed());
    }

    #[test]
    fn a_cancelled_work_may_wind_up_once() {
        let c = Control::default();
        c.set_paused(true);
        c.cancel();
        assert!(c.checkpoint().is_err() && c.wind_up());
        assert!(c.checkpoint().is_ok() && c.is_winding_up());
        c.cancel();
        assert!(c.checkpoint().is_err() && !c.wind_up() && c.is_cancelled());
        let c = Control::default();
        c.abort();
        assert!(!c.wind_up() && c.checkpoint().is_err());
    }

    #[test]
    fn time_stands_still_in_a_pause() {
        let c = Control::default();
        std::thread::sleep(Duration::from_millis(5));
        c.set_paused(true);
        let t = c.elapsed();
        assert!((0..20_000).all(|_| c.elapsed() == t));
        c.set_paused(false);
        assert!(c.elapsed() >= t);
    }

    #[test]
    fn cancel_wakes_a_paused_worker() {
        let c = std::sync::Arc::new(Control::default());
        c.set_paused(true);
        let c2 = c.clone();
        let t = std::thread::spawn(move || c2.checkpoint());
        std::thread::sleep(Duration::from_millis(20));
        c.cancel();
        assert!(t.join().unwrap().is_err());
    }
}
