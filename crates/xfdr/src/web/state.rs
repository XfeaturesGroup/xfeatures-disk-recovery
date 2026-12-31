//! What the server remembers while it runs. Nothing of it touches a disk.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use xfdr_core::control::now_ms;
use xfdr_core::error::{Error, Result};
use xfdr_core::events::Events;
use xfdr_core::imaging::ImageJob;
use xfdr_core::recover::Job;
use xfdr_core::scan::{Scan, Status};
use xfdr_core::source::Media;
use xfdr_core::text::Text;

use super::rights::{self, Pass};
use super::view::{Desk, Listing};
use crate::cli::UiArgs;
use crate::progress::{Forecast, Meter};

pub struct Fail(pub Error);

impl<E: Into<Error>> From<E> for Fail {
    fn from(e: E) -> Self {
        Fail(e.into())
    }
}

/// Files worth a look, and those left out of sight.
#[derive(Clone, Copy, Default)]
pub struct Found {
    pub files: u64,
    pub bytes: u64,
    pub service: u64,
    pub lost: u64,
}

pub struct ScanSlot {
    pub id: u32,
    /// A longer search takes the place of the one it goes on from.
    scan: RwLock<Arc<Scan>>,
    /// As the user named it.
    pub source: String,
    /// Bytes read per second now, and seconds left.
    pub pace: Mutex<(u64, Option<u64>)>,
    pub saved_as: Mutex<Option<String>>,
    /// Speed over time for the chart: `(second, bytes per second)`.
    pub history: Mutex<Vec<(u32, u64)>>,
    pub desk: Mutex<Desk>,
    /// With the shape of the list they were made from.
    pub events: Mutex<(Option<u64>, Events)>,
    /// Lists asked for lately: scrolling through one must not sort it again.
    pub views: Mutex<Vec<Arc<Listing>>>,
    pub found: Mutex<Option<(u64, Instant, Duration, Found)>>,
    serials: AtomicU64,
    /// Rescues that write now. The search waits for them.
    writers: AtomicU32,
}

impl ScanSlot {
    pub fn new(id: u32, source: String, scan: Arc<Scan>) -> Self {
        Self {
            id,
            scan: RwLock::new(scan),
            source,
            pace: Mutex::new((0, None)),
            saved_as: Mutex::new(None),
            history: Mutex::new(Vec::new()),
            desk: Mutex::default(),
            events: Mutex::default(),
            views: Mutex::default(),
            found: Mutex::new(None),
            serials: AtomicU64::new(1),
            writers: AtomicU32::new(0),
        }
    }

    pub fn scan(&self) -> Arc<Scan> {
        self.scan.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn next_serial(&self) -> u64 {
        self.serials.fetch_add(1, Ordering::Relaxed)
    }

    pub fn is_writing(&self) -> bool {
        self.writers.load(Ordering::Acquire) > 0
    }

    /// Runs `write` while the search holds still: saving goes first.
    pub fn write<T>(&self, write: impl FnOnce() -> T) -> T {
        struct Turn<'a>(&'a AtomicU32);
        impl Drop for Turn<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
            }
        }
        self.writers.fetch_add(1, Ordering::AcqRel);
        let _turn = Turn(&self.writers);
        let scan = self.scan();
        let _hold = scan.ctl.hold();
        write()
    }

    /// Runs a scan in the background; how it ended is kept in the scan itself.
    pub fn run(self: &Arc<Self>) {
        let (slot, scan) = (self.clone(), self.scan());
        std::thread::spawn(move || {
            while slot.is_writing() && !scan.ctl.is_cancelled() {
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = scan.run();
        });
        let slot = self.clone();
        std::thread::spawn(move || slot.watch_speed());
    }

    /// Puts a scan that goes on from the present one in its place.
    pub fn go_on(self: &Arc<Self>, next: Arc<Scan>) {
        *self.scan.write().unwrap_or_else(|e| e.into_inner()) = next;
        if let Ok(mut h) = self.history.lock() {
            h.clear();
        }
        self.run();
    }

    /// Follows the pace until the scan ends, whether or not a page is open.
    fn watch_speed(&self) {
        let scan = self.scan();
        let c = &scan.ctl;
        let (mut read, mut forecast) = (Meter::default(), Forecast::default());
        let started = Instant::now();
        let mut step = 1;
        for tick in 1.. {
            std::thread::sleep(Duration::from_millis(500));
            if scan.status() != Status::Running {
                break;
            }
            let speed = read.sample(scan.media.stats().bytes.load(Ordering::Relaxed)) as u64;
            if let Ok(mut p) = self.pace.lock() {
                *p = (speed, forecast.left(c));
            }
            if tick % (2 * step) == 0
                && !c.is_paused()
                && !c.is_held()
                && let Ok(mut h) = self.history.lock()
            {
                h.push((started.elapsed().as_secs() as u32, speed));
                // A day of seconds is thinned out: every other point goes, and
                // new ones come half as often.
                if h.len() >= 600 {
                    let mut i = 0;
                    h.retain(|_| {
                        i += 1;
                        i % 2 == 0
                    });
                    step *= 2;
                }
            }
        }
    }
}

pub enum Work {
    Recover(Arc<Job>),
    Image(Arc<ImageJob>),
}

pub struct JobSlot {
    pub id: u32,
    pub scan: Option<u32>,
    pub source: String,
    pub work: Work,
    pub started_at: i64,
    pub meter: Mutex<(Meter, Forecast)>,
    /// `None` while it runs.
    pub result: Mutex<Option<std::result::Result<(), (&'static str, Text)>>>,
    pub finished_at: Mutex<Option<i64>>,
}

impl JobSlot {
    pub fn control(&self) -> &xfdr_core::control::Control {
        match &self.work {
            Work::Recover(j) => &j.ctl,
            Work::Image(j) => &j.ctl,
        }
    }

    pub fn is_running(&self) -> bool {
        self.result.lock().map(|r| r.is_none()).unwrap_or(false)
    }
}

pub struct App {
    pub args: UiArgs,
    pub port: u16,
    pub key: String,
    /// Opens the content of found files and nothing else.
    pub view_key: String,
    links: Mutex<Vec<(String, Instant)>>,
    /// SHA-256 of a code another copy of this program gave out.
    promised: Mutex<Option<String>>,
    /// The copy with administrator rights that is asked for…
    pub pass: Mutex<Option<Pass>>,
    /// …and that took over, where it is a child of this process.
    pub heir: Mutex<Option<std::process::Child>>,
    /// The page is shown by this process and not by a browser.
    pub in_window: AtomicBool,
    /// The page has gone over to the copy with the rights.
    pub has_moved: AtomicBool,
    /// The person was asked for the rights and refused.
    pub declined: AtomicBool,
    next: AtomicU32,
    pub scans: RwLock<BTreeMap<u32, Arc<ScanSlot>>>,
    pub jobs: RwLock<BTreeMap<u32, Arc<JobSlot>>>,
    /// Sources opened for the hex viewer.
    media: Mutex<Vec<(String, Media)>>,
    closing: AtomicBool,
}

pub fn random() -> Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| Error::Internal(format!("no random numbers: {e}")))?;
    Ok(xfdr_core::bytes::hex(&b))
}

impl App {
    pub fn new(args: UiArgs, port: u16) -> Result<Self> {
        Ok(Self {
            args,
            port,
            key: random()?,
            view_key: random()?,
            links: Mutex::new(Vec::new()),
            promised: Mutex::new(None),
            pass: Mutex::new(None),
            heir: Mutex::new(None),
            in_window: AtomicBool::new(false),
            has_moved: AtomicBool::new(false),
            declined: AtomicBool::new(false),
            next: AtomicU32::new(1),
            scans: RwLock::new(BTreeMap::new()),
            jobs: RwLock::new(BTreeMap::new()),
            media: Mutex::new(Vec::new()),
            closing: AtomicBool::new(false),
        })
    }

    pub fn new_link(&self) -> String {
        let code = random().unwrap_or_default();
        if let Ok(mut l) = self.links.lock() {
            l.push((code.clone(), Instant::now()));
        }
        format!("http://127.0.0.1:{}/open?key={code}", self.port)
    }

    /// Lets in, once, whoever knows what gives this SHA-256.
    pub fn promise(&self, hash: String) {
        if let Ok(mut p) = self.promised.lock() {
            *p = Some(hash);
        }
    }

    /// Takes a link's code; it works once and not after a day.
    pub fn redeem(&self, code: &str) -> bool {
        if let Ok(mut p) = self.promised.lock()
            && p.as_ref().is_some_and(|h| super::same(h, &rights::digest(code)))
        {
            *p = None;
            return true;
        }
        let Ok(mut l) = self.links.lock() else { return false };
        l.retain(|c| c.1.elapsed() < Duration::from_secs(86400));
        match l.iter().position(|c| !code.is_empty() && super::same(&c.0, code)) {
            Some(i) => {
                l.swap_remove(i);
                true
            }
            None => false,
        }
    }

    pub fn number(&self) -> u32 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    pub fn close(&self) {
        self.closing.store(true, Ordering::Relaxed);
    }

    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Relaxed)
    }

    pub fn scan(&self, id: u32) -> Result<Arc<ScanSlot>> {
        self.scans.read().ok().and_then(|s| s.get(&id).cloned()).ok_or_else(|| Error::NotFound(format!("scan {id}")))
    }

    pub fn job(&self, id: u32) -> Result<Arc<JobSlot>> {
        self.jobs.read().ok().and_then(|s| s.get(&id).cloned()).ok_or_else(|| Error::NotFound(format!("job {id}")))
    }

    pub fn add_scan(&self, source: String, scan: Arc<Scan>) -> Arc<ScanSlot> {
        let slot = Arc::new(ScanSlot::new(self.number(), source, scan));
        if let Ok(mut s) = self.scans.write() {
            s.insert(slot.id, slot.clone());
        }
        slot
    }

    /// Starts `run` on its own thread and remembers how it ended.
    pub fn add_job(&self, scan: Option<u32>, source: String, work: Work, run: impl FnOnce() -> Result<()> + Send + 'static) -> Arc<JobSlot> {
        let slot =
            Arc::new(JobSlot { id: self.number(), scan, source, work, started_at: now_ms(), meter: Mutex::default(), result: Mutex::new(None), finished_at: Mutex::new(None) });
        if let Ok(mut j) = self.jobs.write() {
            j.insert(slot.id, slot.clone());
        }
        let s = slot.clone();
        std::thread::spawn(move || {
            let r = xfdr_core::control::guarded(run).map_err(|e| (e.code(), e.text()));
            if let Ok(mut f) = s.finished_at.lock() {
                *f = Some(now_ms());
            }
            if let Ok(mut x) = s.result.lock() {
                *x = Some(r);
            }
        });
        slot
    }

    /// An opened source for looking at its bytes.
    pub fn media(&self, source: &str) -> Result<Media> {
        let mut m = self.media.lock().map_err(|_| Error::Internal("lock".into()))?;
        if let Some((_, x)) = m.iter().find(|x| x.0 == source).filter(|x| !x.1.is_lost()) {
            return Ok(x.clone());
        }
        let x = Media::open(source)?;
        m.retain(|x| x.0 != source);
        // A handle keeps a USB stick from being ejected, so few are kept.
        if m.len() >= 3 {
            m.remove(0);
        }
        m.push((source.to_string(), x.clone()));
        Ok(x)
    }

    pub fn forget_media(&self) {
        if let Ok(mut m) = self.media.lock() {
            m.clear();
        }
    }

    pub fn is_busy(&self) -> bool {
        self.scans.read().is_ok_and(|s| s.values().any(|s| s.scan().status() == Status::Running)) || self.jobs.read().is_ok_and(|j| j.values().any(|j| j.is_running()))
    }

    /// Asks everything to stop and gives files being written time to close.
    pub fn stop_all(&self) {
        if let Ok(s) = self.scans.read() {
            s.values().for_each(|s| s.scan().ctl.abort());
        }
        if let Ok(j) = self.jobs.read() {
            j.values().for_each(|j| j.control().abort());
        }
        let t = Instant::now();
        while self.is_busy() && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
