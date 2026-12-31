//! Commands of the web interface, as JSON.

use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use xfdr_core::control::Control;
use xfdr_core::device::{self, DeviceKind};
use xfdr_core::entry::{Entry, Kind, Quality, State as Fate};
use xfdr_core::error::{Error, Result};
use xfdr_core::imaging::{ImageJob, ImageOptions, Status as Rescue};
use xfdr_core::rayon::prelude::*;
use xfdr_core::recover::{Job, Outcome, RecoverOptions, owner};
use xfdr_core::scan::{Scan, ScanOptions, ScanVolume, Status};
use xfdr_core::source::Media;
use xfdr_core::text::Lang;
use xfdr_core::{guard, inspect, report, session, text};

use super::state::{App, Fail, Found, JobSlot, ScanSlot, Work};
use super::{files, rights, view};
use crate::cmd::failed;
use crate::places::{Spot, spots};

pub type Answer = std::result::Result<Json<Value>, Fail>;
type S = State<Arc<App>>;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/boot", get(boot))
        .route("/api/pulse", get(pulse))
        .route("/api/devices", get(devices))
        .route("/api/inspect", get(inspect_source))
        .route("/api/formats", get(formats))
        .route("/api/phrases/{lang}", get(phrases))
        .route("/api/browse", get(browse))
        .route("/api/places", get(destinations))
        .route("/api/elevate", post(elevate))
        .route("/api/quit", post(quit))
        .route("/api/hex", get(hex))
        .route("/api/hex/find", post(hex_find))
        .route("/api/scans", get(scans).post(start))
        .route("/api/scans/{id}", get(status))
        .route("/api/scans/{id}/deeper", post(deeper))
        .route("/api/scans/{id}/view", post(view::view))
        .route("/api/scans/{id}/wall", post(view::wall))
        .route("/api/scans/{id}/rows", post(view::rows))
        .route("/api/scans/{id}/marks", post(view::marks))
        .route("/api/scans/{id}/basket", post(view::basket))
        .route("/api/scans/{id}/entry/{eid}", get(entry))
        .route("/api/scans/{id}/peek/{eid}", get(files::peek))
        .route("/api/scans/{id}/content/{eid}", get(files::content))
        .route("/api/scans/{id}/thumb/{eid}", get(files::thumb))
        .route("/api/scans/{id}/recover", post(recover))
        .route("/api/scans/{id}/save", post(save))
        .route("/api/scans/{id}/export", post(export))
        .route("/api/scans/{id}/{action}", post(scan_action))
        .route("/api/sessions", post(open_session))
        .route("/api/images", post(start_image))
        .route("/api/jobs", get(jobs))
        .route("/api/jobs/{id}", get(job))
        .route("/api/jobs/{id}/{action}", post(job_action))
        .layer(DefaultBodyLimit::max(16 << 20))
}

/// Reading a disk may take long; it must not hold the server.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> std::result::Result<T, Fail> {
    match tokio::task::spawn_blocking(move || xfdr_core::control::guarded(f)).await {
        Ok(r) => r.map_err(Fail),
        Err(e) => Err(Fail(Error::Internal(e.to_string()))),
    }
}

/// Lists are counted on threads of their own: a running search keeps the
/// common ones busy.
pub fn compute<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    static POOL: std::sync::OnceLock<Option<xfdr_core::rayon::ThreadPool>> = std::sync::OnceLock::new();
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    match POOL.get_or_init(|| xfdr_core::rayon::ThreadPoolBuilder::new().num_threads(n.div_ceil(4).max(2)).build().ok()) {
        Some(p) => p.install(f),
        None => f(),
    }
}

async fn boot(State(app): S) -> Json<Value> {
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "elevated": rights::granted(&app),
        // The system can ask the person for the rights by itself…
        "canElevate": rights::can_ask(&app),
        "declined": app.declined.load(Ordering::Relaxed),
        // …or this is to be typed.
        "command": (cfg!(unix) && !device::is_elevated()).then(|| format!("sudo {} ui", std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "xfdr".into()))),
        "canShow": super::can_show(),
        "lang": crate::lang::chosen().code(),
        "threads": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        "formats": xfdr_core::carve::FORMATS.len(),
        "viewKey": app.view_key,
        "separator": std::path::MAIN_SEPARATOR.to_string(),
    }))
}

#[derive(Deserialize)]
struct Devices {
    /// Asking a drive for its health takes time and may wake it, so a page that
    /// only watches for new disks does without.
    #[serde(default)]
    brief: bool,
}

async fn devices(State(app): S, Query(q): Query<Devices>) -> Answer {
    blocking(move || {
        let list = device::list();
        let rights = rights::granted(&app);
        let v: Vec<_> = list
            .par_iter()
            .map(|d| {
                let mut v = serde_json::to_value(d).unwrap_or_default();
                v["health"] = json!(if d.kind == DeviceKind::Disk && !q.brief { device::health(&d.path) } else { None });
                // Windows lets everybody read USB sticks and memory cards.
                v["open"] = json!(rights || d.kind != DeviceKind::ShadowCopy && d.size > 0 && device::check_access(&d.path).is_ok());
                v
            })
            .collect();
        Ok(Json(Value::Array(v)))
    })
    .await
}

#[derive(Deserialize)]
struct Source {
    source: String,
}

async fn inspect_source(State(app): S, Query(q): Query<Source>) -> Answer {
    blocking(move || Ok(Json(json!(inspect::inspect(&app.media(&q.source)?)?)))).await
}

/// What the engine says, in a language of the page: by English sentences.
async fn phrases(Path(lang): Path<String>) -> Json<Value> {
    Json(json!(xfdr_core::text::Lang::from_code(&lang).map(xfdr_core::text::phrases)))
}

async fn formats() -> Json<Value> {
    let list = xfdr_core::carve::catalog();
    let named = list.iter().map(|f| {
        let mut v = serde_json::to_value(f).unwrap_or_default();
        v["nameRu"] = json!(crate::lang::format_ru(f.id).unwrap_or(f.name));
        v
    });
    Json(named.collect())
}

// ---- scans -------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    source: String,
    #[serde(flatten)]
    options: ScanOptions,
}

async fn start(State(app): S, Json(q): Json<Start>) -> Answer {
    blocking(move || {
        app.forget_media();
        let scan = Scan::new(Media::open(q.source.trim())?, q.options);
        let slot = app.add_scan(q.source, scan);
        slot.run();
        Ok(Json(json!({ "id": slot.id })))
    })
    .await
}

/// Goes on with another, longer search. Everything found and marked stays.
async fn deeper(State(app): S, Path(id): Path<u32>, Json(options): Json<ScanOptions>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        app.forget_media();
        slot.go_on(slot.scan().deeper(options)?);
        Ok(Json(json!({ "id": slot.id })))
    })
    .await
}

fn found(slot: &ScanSlot, scan: &Scan) -> Found {
    let revision = scan.revision();
    let Ok(mut known) = slot.found.lock() else { return Found::default() };
    if let Some((r, made, cost, f)) = *known
        // The first files should be seen at once.
        && (r == revision || f.files > 0 && view::is_fresh(made, cost, scan.status() == Status::Running))
    {
        return f;
    }
    let started = Instant::now();
    let mut f = Found::default();
    for e in scan.entries.read().iter().flat_map(|e| e.iter()).filter(|e| e.kind != Kind::Directory && e.state != Fate::Existing) {
        if e.service {
            f.service += 1;
        } else if e.quality == Quality::Lost {
            f.lost += 1;
        } else {
            f.files += 1;
            f.bytes += e.size;
        }
    }
    *known = Some((revision, started, started.elapsed(), f));
    f
}

fn brief(slot: &ScanSlot) -> Value {
    let s = &*slot.scan();
    let f = found(slot, s);
    let sums = slot.desk.lock().map(|mut d| d.sums(s)).unwrap_or_default();
    let running = s.status() == Status::Running;
    json!({
        "id": slot.id,
        "source": slot.source,
        "label": s.media.label(),
        "size": s.media.len(),
        "isDevice": s.media.is_device(),
        "mode": s.opts.mode,
        "status": s.status(),
        "stage": s.ctl.stage(),
        "paused": s.ctl.is_paused(),
        // The search gives way to a rescue.
        "waiting": running && slot.is_writing(),
        "stopping": running && (s.ctl.is_winding_up() || s.ctl.is_cancelled()),
        "progress": s.progress(),
        "left": if running { slot.pace.lock().ok().and_then(|p| p.1) } else { None },
        "startedAt": s.started_at,
        "elapsedMs": s.elapsed_ms(),
        "found": f.files,
        "bytes": f.bytes,
        "service": f.service,
        "lost": f.lost,
        "marked": sums.marked,
        "markedBytes": sums.bytes,
        "rescued": sums.rescued,
        "revision": s.revision(),
        // Everything was searched, by content too.
        "complete": s.is_complete(),
        "swept": s.swept(),
        "savedAs": slot.saved_as.lock().ok().and_then(|p| p.clone()),
        "volumes": s.volumes.read().map(|v| v.iter().map(volume_brief).collect::<Vec<_>>()).unwrap_or_default(),
    })
}

/// Enough to call a volume by its name.
fn volume_brief(v: &ScanVolume) -> Value {
    json!({
        "index": v.index,
        "origin": v.origin,
        "len": v.len,
        "fs": v.fs.as_ref().map(|f| f.kind),
        "label": v.fs.as_ref().and_then(|f| f.label.clone()).or_else(|| v.partition.as_ref().map(|p| p.name.clone())).filter(|l| !l.is_empty()),
        "error": v.error,
    })
}

async fn scans(State(app): S) -> Answer {
    blocking(move || {
        let list: Vec<_> = app.scans.read().map(|s| s.values().cloned().collect()).unwrap_or_default();
        Ok(Json(Value::Array(list.iter().map(|s| brief(s)).collect())))
    })
    .await
}

/// Everything that may change by itself, for a page to keep up with.
async fn pulse(State(app): S) -> Answer {
    blocking(move || {
        let scans: Vec<_> = app.scans.read().map(|s| s.values().cloned().collect()).unwrap_or_default();
        let jobs: Vec<_> = app.jobs.read().map(|j| j.values().rev().cloned().collect()).unwrap_or_default();
        Ok(Json(json!({
            "scans": scans.iter().map(|s| brief(s)).collect::<Vec<_>>(),
            "jobs": jobs.iter().map(|j| job_json(j, false)).collect::<Vec<_>>(),
        })))
    })
    .await
}

/// Cells of the disk map as one string: a character for each.
fn map_text(c: &Control) -> String {
    c.map().into_iter().map(|b| (b'0' + (b & 63)) as char).collect()
}

async fn status(State(app): S, Path(id): Path<u32>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        let s = &*slot.scan();
        let c = &s.ctl;
        let mut v = brief(&slot);
        let running = s.status() == Status::Running;
        let speed = slot.pace.lock().map(|p| p.0).unwrap_or_default();
        let stats = s.media.stats();
        let read = stats.bytes.load(Ordering::Relaxed);
        let extra = json!({
            "speed": if running { speed } else { 0 },
            "done": c.done.load(Ordering::Relaxed),
            "total": c.total.load(Ordering::Relaxed),
            "position": c.position.load(Ordering::Relaxed),
            "map": map_text(c),
            "bytesRead": read,
            "reads": stats.reads.load(Ordering::Relaxed),
            "readErrors": stats.errors.load(Ordering::Relaxed),
            "badBytes": s.media.bad_ranges().iter().map(|r| r.end - r.start).sum::<u64>(),
            "freeSeen": c.free_seen.load(Ordering::Relaxed),
            "freeZero": c.free_zero.load(Ordering::Relaxed),
            "sector": s.media.sector_size(),
            "format": s.media.format(),
            "options": s.opts,
            "volumes": s.volumes.read().map(|v| json!(*v)).unwrap_or_default(),
            "table": s.table.read().map(|t| json!(*t)).unwrap_or_default(),
            "error": s.error().map(|(code, text)| failed(code, &text)),
            "history": slot.history.lock().map(|h| h.clone()).unwrap_or_default(),
            "log": c.log_lines(),
        });
        if let (Value::Object(a), Value::Object(b)) = (&mut v, extra) {
            a.extend(b);
        }
        Ok(Json(v))
    })
    .await
}

async fn scan_action(State(app): S, Path((id, action)): Path<(u32, String)>) -> Answer {
    let slot = app.scan(id)?;
    let ctl = &slot.scan().ctl;
    match action.as_str() {
        "pause" => ctl.set_paused(true),
        "resume" => ctl.set_paused(false),
        "cancel" => ctl.cancel(),
        "close" => {
            ctl.abort();
            if let Ok(mut s) = app.scans.write() {
                s.remove(&id);
            }
            // Millions of entries are freed away from the server's threads.
            std::thread::spawn(move || drop(slot));
        }
        _ => return Err(Error::NotFound(action).into()),
    }
    Ok(Json(json!({ "ok": true })))
}

async fn entry(State(app): S, Path((id, eid)): Path<(u32, u32)>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        let e = files::entry(&slot, eid)?;
        let mut v = view::row(&e);
        v["path"] = json!(e.path());
        v["sector"] = json!(slot.scan().media.sector_size());
        if let Ok(d) = slot.desk.lock() {
            v["marked"] = json!(d.marked.has(e.id));
            v["rescued"] = json!(d.rescued.has(e.id));
        }
        Ok(Json(v))
    })
    .await
}

// ---- recovery ------------------------------------------------------------------

#[derive(Deserialize)]
struct Recover {
    /// Without them, everything that is marked.
    ids: Option<Vec<u32>>,
    dest: PathBuf,
    #[serde(default)]
    options: RecoverOptions,
}

async fn recover(State(app): S, Path(id): Path<u32>, Json(mut q): Json<Recover>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        // The web never overrides the rule, whatever a request says.
        q.options.force = false;
        if !q.dest.is_absolute() {
            return Err(Error::Unsupported(text!("A full path is needed.", "Нужен полный путь.")));
        }
        let scan = slot.scan();
        let list: Vec<Entry> = {
            let mut desk = slot.desk.lock().map_err(|_| Error::Internal("lock".into()))?;
            desk.sums(&scan);
            let e = scan.entries.read().map_err(|_| Error::Internal("lock".into()))?;
            match &q.ids {
                Some(ids) => ids.iter().filter_map(|&i| Scan::by_id(&e, scan.heir(i)).cloned()).collect(),
                None => {
                    desk.fill_basket();
                    e.iter().filter(|e| desk.marked.has(e.id)).cloned().collect()
                }
            }
        };
        if list.is_empty() {
            return Err(Error::Unsupported(text!("No files are chosen.", "Файлы не выбраны.")));
        }
        let job = Arc::new(Job::new(&scan.media, &q.dest, &list, q.options)?);
        let (j, own) = (job.clone(), slot.clone());
        let run = move || {
            own.write(|| {
                let r = j.run(&scan.media, list);
                if let (Ok(done), Ok(mut d)) = (j.results.lock(), own.desk.lock()) {
                    d.saved(&own.scan(), &done);
                }
                r
            })
        };
        let s = app.add_job(Some(slot.id), slot.source.clone(), Work::Recover(job), run);
        Ok(Json(json!({ "id": s.id })))
    })
    .await
}

#[derive(Deserialize)]
struct SaveAs {
    path: PathBuf,
}

async fn save(State(app): S, Path(id): Path<u32>, Json(q): Json<SaveAs>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        let path = full_path(&q.path, "xfdr")?;
        session::save(&slot.scan(), &path, false)?;
        let p = path.display().to_string();
        if let Ok(mut s) = slot.saved_as.lock() {
            *s = Some(p.clone());
        }
        Ok(Json(json!({ "path": p })))
    })
    .await
}

fn full_path(p: &FsPath, ext: &str) -> Result<PathBuf> {
    if !p.is_absolute() {
        return Err(Error::Unsupported(text!("A full path is needed.", "Нужен полный путь.")));
    }
    if device::is_device_path(&p.to_string_lossy()) {
        return Err(Error::UnsafeDestination(text!("{} is a device, not a file.", "{}: это устройство, а не файл.", p.display())));
    }
    Ok(if p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) { p.into() } else { PathBuf::from(format!("{}.{ext}", p.display())) })
}

#[derive(Deserialize)]
struct Export {
    path: PathBuf,
    format: String,
    /// What is listed; without it, everything found.
    query: Option<view::Query>,
    #[serde(default)]
    lang: Lang,
}

async fn export(State(app): S, Path(id): Path<u32>, Json(q): Json<Export>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        if !matches!(q.format.as_str(), "csv" | "json" | "html") {
            return Err(Error::Unsupported(text!("There is no such format.", "Такого вида отчёта нет.")));
        }
        let path = full_path(&q.path, &q.format)?;
        let scan = slot.scan();
        guard::folder_for(&scan.media, &path, false)?;
        let chosen = q.query.map(|x| view::listing(&slot, &x, None)).transpose()?;
        let e = scan.entries.read().map_err(|_| Error::Internal("lock".into()))?;
        let count = chosen.as_ref().map_or(e.len(), |l| l.all.len());
        let mut it: Box<dyn Iterator<Item = &Entry>> = match &chosen {
            Some(l) => Box::new(l.all.iter().filter_map(|&i| Scan::by_id(&e, scan.heir(i)))),
            None => Box::new(e.iter()),
        };
        let f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        owner::give_file(&f);
        let mut w = std::io::BufWriter::new(f);
        match q.format.as_str() {
            "csv" => report::entries_csv(&mut w, it)?,
            "json" => report::scan_json(&mut w, &scan, it)?,
            _ => report::scan_html(&mut w, q.lang, &scan, &mut it)?,
        }
        std::io::Write::flush(&mut w)?;
        Ok(Json(json!({ "path": path.display().to_string(), "count": count })))
    })
    .await
}

#[derive(Deserialize)]
struct Open {
    path: String,
    device: Option<String>,
}

async fn open_session(State(app): S, Json(q): Json<Open>) -> Answer {
    blocking(move || {
        let path = FsPath::new(q.path.trim());
        let scan = match session::load(path, q.device.as_deref()) {
            Ok(s) => s,
            // The file is in order, but its disk is not where it was: the page
            // asks for the disk.
            Err(e @ (Error::NotFound(_) | Error::Unsupported(_))) if session::header(path).is_ok() => return Ok(Json(json!({ "elsewhere": crate::cmd::failure(&e) }))),
            Err(e) => return Err(e),
        };
        let slot = app.add_scan(scan.media.label().to_string(), scan);
        if let Ok(mut s) = slot.saved_as.lock() {
            *s = Some(q.path);
        }
        Ok(Json(json!({ "id": slot.id })))
    })
    .await
}

// ---- jobs ----------------------------------------------------------------------

#[derive(Deserialize)]
struct Image {
    source: String,
    path: PathBuf,
    #[serde(default)]
    options: ImageOptions,
}

async fn start_image(State(app): S, Json(mut q): Json<Image>) -> Answer {
    blocking(move || {
        q.options.force = false;
        if !q.path.is_absolute() {
            return Err(Error::Unsupported(text!("A full path is needed.", "Нужен полный путь.")));
        }
        let media = Media::open(q.source.trim())?;
        let job = Arc::new(ImageJob::new(&media, &q.path, q.options)?);
        let j = job.clone();
        let s = app.add_job(None, q.source, Work::Image(job), move || j.run(&media));
        Ok(Json(json!({ "id": s.id })))
    })
    .await
}

fn job_json(s: &JobSlot, full: bool) -> Value {
    let c = s.control();
    let (done, total) = (c.done.load(Ordering::Relaxed), c.total.load(Ordering::Relaxed));
    let running = s.is_running();
    let (speed, left) = s.meter.lock().map(|mut m| (m.0.sample(done), m.1.left(c))).unwrap_or_default();
    let error = s.result.lock().ok().and_then(|r| r.clone()).and_then(|r| r.err()).map(|(code, text)| failed(code, &text));
    let mut v = json!({
        "id": s.id,
        "scan": s.scan,
        "source": s.source,
        "running": running,
        "paused": c.is_paused(),
        "startedAt": s.started_at,
        "finishedAt": s.finished_at.lock().ok().and_then(|f| *f),
        "elapsedMs": c.elapsed().as_millis() as u64,
        "done": done,
        "total": total,
        "speed": if running { speed as u64 } else { 0 },
        "left": if running { left } else { None },
        "error": error,
    });
    let extra = match &s.work {
        Work::Recover(j) => {
            let count = |o| j.count(o);
            json!({
                "kind": "recover",
                "folder": crate::cmd::results::display(&j.root),
                "files": j.files_total,
                "filesDone": j.files_done.load(Ordering::Relaxed),
                "bytesWritten": j.bytes_written.load(Ordering::Relaxed),
                "current": j.current.lock().map(|c| c.clone()).unwrap_or_default(),
                "saved": count(Outcome::Saved),
                "damaged": count(Outcome::Damaged),
                "blank": count(Outcome::Blank),
                "skipped": count(Outcome::Skipped),
                "failed": count(Outcome::Failed),
                "report": j.has_report(),
                // Saved, but others had taken a part of them long before.
                "partial": j.results.lock().map(|r| r.iter().filter(|x| x.outcome == Outcome::Saved && x.quality < Quality::Good).count()).unwrap_or(0),
                // Those with something to say come first.
                "results": if full {
                    j.results.lock().map(|r| {
                        let mut v: Vec<_> = r.iter().collect();
                        v.sort_by_key(|x| match x.outcome {
                            Outcome::Failed => 0,
                            Outcome::Damaged => 1,
                            Outcome::Blank => 2,
                            Outcome::Skipped => 3,
                            Outcome::Saved if x.quality < Quality::Good => 4,
                            Outcome::Saved => 5,
                        });
                        json!(v.into_iter().take(1000).collect::<Vec<_>>())
                    }).unwrap_or_default()
                } else { Value::Null },
            })
        }
        Work::Image(j) => {
            let (total, copied, bad, rest) =
                j.map.lock().map(|m| (m.len(), m.total(Rescue::Copied), m.total(Rescue::Bad), m.total(Rescue::Untrimmed) + m.total(Rescue::Unscraped))).unwrap_or_default();
            json!({
                "kind": "image",
                "path": j.path.display().to_string(),
                "pass": j.pass(),
                "total": total,
                "copied": copied,
                "bad": bad,
                "unfinished": rest,
                "errors": j.errors.load(Ordering::Relaxed),
                "map": if full { Value::String(map_text(&j.ctl)) } else { Value::Null },
            })
        }
    };
    if let (Value::Object(a), Value::Object(b)) = (&mut v, extra) {
        a.extend(b);
    }
    v
}

async fn jobs(State(app): S) -> Json<Value> {
    let list: Vec<_> = app.jobs.read().map(|j| j.values().rev().cloned().collect()).unwrap_or_default();
    Json(Value::Array(list.iter().map(|j| job_json(j, false)).collect()))
}

async fn job(State(app): S, Path(id): Path<u32>) -> Answer {
    let slot = app.job(id)?;
    blocking(move || Ok(Json(job_json(&slot, true)))).await
}

async fn job_action(State(app): S, Path((id, action)): Path<(u32, String)>) -> Answer {
    let slot = app.job(id)?;
    match action.as_str() {
        "pause" => slot.control().set_paused(true),
        "resume" => slot.control().set_paused(false),
        "cancel" => slot.control().cancel(),
        // Only the folder this very job has made.
        "open" => {
            if let Work::Recover(j) = &slot.work {
                let path = crate::cmd::results::display(&j.root);
                return Ok(Json(json!({ "ok": super::open_folder(&path) })));
            }
        }
        _ => return Err(Error::NotFound(action).into()),
    }
    Ok(Json(json!({ "ok": true })))
}

// ---- folders -------------------------------------------------------------------

#[derive(Deserialize)]
struct Browse {
    #[serde(default)]
    path: String,
    /// The place is judged against this scan…
    scan: Option<u32>,
    /// …or against this source.
    source: Option<String>,
    #[serde(default)]
    files: bool,
}

/// Folders of this computer, each place with a verdict: may files be saved here?
async fn browse(State(app): S, Query(q): Query<Browse>) -> Answer {
    let scan = q.scan.map(|i| app.scan(i)).transpose()?;
    blocking(move || {
        let media = match (&scan, &q.source) {
            (Some(s), _) => Some(s.scan().media.clone()),
            (None, Some(s)) => Some(app.media(s)?),
            _ => None,
        };
        let judge = |p: &FsPath| match &media {
            Some(m) => json!(guard::check(m, p)),
            None => {
                let s = device::space(p);
                json!({ "verdict": "safe", "sameDisk": false, "free": s.map(|s| s.0), "total": s.map(|s| s.1) })
            }
        };
        // The home folder first: the walk usually begins there.
        let home = owner::home().map(|h| (h, "~".to_string()));
        let roots: Vec<Value> = home
            .into_iter()
            .chain(spots().into_iter().map(|s| (s.mount, s.label)))
            .map(|(p, name)| {
                let mut v = judge(&p);
                v["path"] = json!(p.display().to_string());
                v["name"] = json!(name);
                v
            })
            .collect();
        if q.path.trim().is_empty() {
            return Ok(Json(json!({ "path": "", "roots": roots, "dirs": [], "files": [] })));
        }
        let path = PathBuf::from(q.path.trim());
        if !path.is_absolute() {
            return Err(Error::Unsupported(text!("A full path is needed.", "Нужен полный путь.")));
        }
        let (mut dirs, mut list) = (Vec::new(), Vec::new());
        let exists = path.is_dir();
        if exists {
            for e in std::fs::read_dir(&path)?.flatten().take(5000) {
                let name = e.file_name().to_string_lossy().into_owned();
                let p = e.path().display().to_string();
                if e.path().is_dir() {
                    if !name.starts_with(['.', '$']) {
                        dirs.push(json!({ "name": name, "path": p }));
                    }
                } else if q.files && is_image_name(&name) {
                    list.push(json!({ "name": name, "path": p, "size": e.metadata().map(|m| m.len()).unwrap_or(0) }));
                }
            }
        }
        for v in [&mut dirs, &mut list] {
            v.sort_by(|a, b| xfdr_core::filter::natural(a["name"].as_str().unwrap_or(""), b["name"].as_str().unwrap_or("")));
        }
        Ok(Json(json!({
            "path": path.display().to_string(),
            "exists": exists,
            "parent": path.parent().map(|p| p.display().to_string()),
            "destination": judge(&path),
            "roots": roots,
            "dirs": dirs,
            "files": list,
        })))
    })
    .await
}

fn is_image_name(n: &str) -> bool {
    let e = xfdr_core::category::extension(n).to_ascii_lowercase();
    matches!(e.as_str(), "img" | "dd" | "raw" | "bin" | "iso" | "vhd" | "vhdx" | "vmdk" | "qcow2" | "001" | "dsk" | "xfdr")
}

#[derive(Deserialize)]
struct Whither {
    scan: Option<u32>,
    source: Option<String>,
    /// A folder typed by hand, to be judged alone.
    path: Option<String>,
}

/// Disks for saving to, each with a verdict and the room on it.
async fn destinations(State(app): S, Query(q): Query<Whither>) -> Answer {
    let scan = q.scan.map(|i| app.scan(i)).transpose()?;
    blocking(move || {
        let media = match (&scan, &q.source) {
            (Some(s), _) => s.scan().media.clone(),
            (None, Some(s)) => app.media(s)?,
            _ => return Err(Error::Unsupported(text!("There is nothing to compare with.", "Сравнивать не с чем."))),
        };
        if let Some(p) = q.path {
            let p = PathBuf::from(p.trim());
            let mut v = json!(guard::check(&media, &p));
            v["absolute"] = json!(p.is_absolute());
            v["exists"] = json!(p.is_dir());
            return Ok(Json(v));
        }
        let list = spots();
        let judge = |s: &Spot| {
            let mut v = json!(guard::check(&media, &s.base));
            v["path"] = json!(s.base.display().to_string());
            v["mount"] = json!(s.mount.display().to_string());
            v["label"] = json!(s.label);
            v["disk"] = json!(s.disk);
            v["removable"] = json!(s.removable);
            v
        };
        Ok(Json(list.iter().map(judge).collect()))
    })
    .await
}

// ---- bytes ---------------------------------------------------------------------

#[derive(Deserialize)]
struct Bytes {
    source: String,
    #[serde(default)]
    offset: u64,
    length: Option<usize>,
}

async fn hex(State(app): S, Query(q): Query<Bytes>) -> Answer {
    blocking(move || {
        let m = app.media(&q.source)?;
        let at = q.offset.min(m.len());
        let mut b = vec![0u8; q.length.unwrap_or(4096).min(65536).min((m.len() - at) as usize)];
        let bad = m.read_lossy(at, &mut b);
        if m.is_lost() {
            return Err(Error::DeviceLost);
        }
        Ok(Json(json!({ "size": m.len(), "sector": m.sector_size(), "offset": at, "hex": xfdr_core::bytes::hex(&b), "unreadable": bad })))
    })
    .await
}

#[derive(Deserialize)]
struct Find {
    source: String,
    offset: u64,
    /// Hexadecimal digits, or else `text`.
    hex: Option<String>,
    text: Option<String>,
}

/// Looks for bytes for a few seconds and says how far it got; the page asks
/// again until something is found or the disk ends.
async fn hex_find(State(app): S, Json(q): Json<Find>) -> Answer {
    blocking(move || {
        let bad = || Error::Unsupported(text!("There is nothing to look for.", "Искать нечего."));
        let needles: Vec<Vec<u8>> = match (&q.hex, &q.text) {
            (Some(h), _) => {
                let d: Vec<char> = h.chars().filter(|c| !c.is_whitespace()).collect();
                if d.is_empty() || !d.len().is_multiple_of(2) {
                    return Err(bad());
                }
                vec![d.chunks(2).map(|c| u8::from_str_radix(&c.iter().collect::<String>(), 16)).collect::<std::result::Result<_, _>>().map_err(|_| bad())?]
            }
            // Windows keeps text in UTF-16, everyone else in UTF-8.
            (None, Some(t)) if !t.is_empty() => vec![t.as_bytes().to_vec(), t.encode_utf16().flat_map(u16::to_le_bytes).collect()],
            _ => return Err(bad()),
        };
        let longest = needles.iter().map(Vec::len).max().unwrap_or(1);
        if longest > 1024 {
            return Err(bad());
        }
        let m = app.media(&q.source)?;
        let started = Instant::now();
        let mut at = q.offset.min(m.len());
        let mut buf = vec![0u8; 8 << 20];
        while at < m.len() && started.elapsed() < Duration::from_secs(3) {
            let n = buf.len().min((m.len() - at) as usize);
            m.read_lossy(at, &mut buf[..n]);
            if m.is_lost() {
                return Err(Error::DeviceLost);
            }
            if let Some(i) = needles.iter().filter_map(|x| memchr::memmem::find(&buf[..n], x)).min() {
                return Ok(Json(json!({ "found": at + i as u64, "at": at + i as u64, "end": false })));
            }
            // A match may lie across the border of two pieces.
            at += (n - (longest - 1).min(n - 1)) as u64;
            if n < buf.len() {
                at = m.len();
            }
        }
        Ok(Json(json!({ "found": null, "at": at, "end": at >= m.len() })))
    })
    .await
}

// ---- the program itself ----------------------------------------------------------

async fn elevate(State(app): S) -> Answer {
    if app.is_busy() {
        return Err(Error::Unsupported(text!("A search or a recovery is still running.", "Ещё идёт поиск или запись.")).into());
    }
    blocking(move || {
        let to = rights::ask(&app)?;
        if to.is_some() {
            app.close();
        } else {
            app.declined.store(true, Ordering::Relaxed);
        }
        Ok(Json(json!({ "to": to })))
    })
    .await
}

async fn quit(State(app): S) -> Json<Value> {
    app.close();
    Json(json!({ "ok": true }))
}
