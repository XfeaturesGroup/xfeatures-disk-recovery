//! The web interface: a small server for this computer only.
//!
//! It runs with administrator rights and can read whole disks, so it trusts
//! nobody by default:
//! - it listens on the loopback address and nothing else;
//! - every command needs a random key in a header. Cookies are not used: they
//!   are shared by all servers of this computer, whatever their ports;
//! - names in `Host` other than this computer are refused, which stops other
//!   sites from reaching it by re-pointing their own domain;
//! - content of recovered files is shown only as pictures, sound, video or
//!   text, never as a page.

mod api;
mod files;
pub mod rights;
mod state;
mod view;
#[cfg(windows)]
mod window;
/// Linux has no part for this that every system would have, and one file for
/// all of them cannot bring its own: `show_page` borrows a window there.
#[cfg(not(windows))]
mod window {
    pub enum Window {}
    impl Window {
        pub fn close(&self) {
            match *self {}
        }
        pub fn wait(self) {
            match self {}
        }
    }
    pub fn wait_for(_: u32) {}
}

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path as FsPath;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::{Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
#[cfg(not(windows))]
use xfdr_core::device;
use xfdr_core::error::{Error, Result};

use crate::cli::UiArgs;
use crate::lang::tr;
use crate::{console, progress, term, trf};
use state::App;

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; media-src 'self'; font-src 'self'; connect-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

pub fn run(args: &UiArgs) -> Result<()> {
    // The first Ctrl+C lets everything that runs end properly.
    let _patience = progress::patience(1);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?;
    let (app, window) = rt.block_on(serve(args))?;
    if let Some(w) = window {
        // The page may have gone over to a copy with administrator rights. That
        // copy ends when this process does.
        if !app.has_moved.load(Ordering::Relaxed) {
            w.close();
        }
        w.wait();
        return Ok(());
    }
    // A copy with administrator rights may live in this same terminal: it
    // stays taken until that one ends.
    let heir = app.heir.lock().ok().and_then(|mut h| h.take());
    if let Some(mut c) = heir {
        let mut input = c.stdin.take();
        std::thread::spawn(move || {
            let mut s = String::new();
            while std::io::stdin().read_line(&mut s).is_ok_and(|n| n > 0) {
                let _ = input.as_mut().map(|i| std::io::Write::write_all(i, b"\n"));
                s.clear();
            }
        });
        c.wait()?;
    }
    Ok(())
}

async fn listen(port: u16) -> std::io::Result<tokio::net::TcpListener> {
    let mut last = None;
    for p in (port..=port.saturating_add(20)).chain([0]) {
        match tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, p))).await {
            Ok(l) => return Ok(l),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free port")))
}

/// Shows the page in a window of this program, if the system can.
#[cfg(windows)]
fn open_window(app: &Arc<App>) -> Option<window::Window> {
    if !window::is_available() {
        return None;
    }
    console::drop_own();
    let a = app.clone();
    let w = window::Window::open(app.new_link(), move || a.close()).ok()?;
    app.in_window.store(true, Ordering::Relaxed);
    Some(w)
}

#[cfg(not(windows))]
fn open_window(_: &Arc<App>) -> Option<window::Window> {
    None
}

/// Ends together with the process that shows the page.
fn follow(app: &Arc<App>, pid: u32) {
    let app = app.clone();
    std::thread::spawn(move || {
        window::wait_for(pid);
        app.close();
    });
}

async fn serve(args: &UiArgs) -> Result<(Arc<App>, Option<window::Window>)> {
    let listener = listen(args.port).await?;
    let port = listener.local_addr()?.port();
    let app = Arc::new(App::new(args.clone(), port)?);
    let server = axum::serve(listener, router(app.clone()));

    let mut has_page = false;
    if let Some(e) = &args.errand {
        app.promise(e.hash.clone());
        has_page = rights::report(e, port);
    }
    let far = std::env::var_os("SSH_CONNECTION").is_some();
    let mut window = None;
    if let Some(pid) = args.window {
        follow(&app, pid);
    } else {
        if !(has_page || args.no_open || args.browser || far) {
            window = open_window(&app);
        }
        if window.is_none() {
            console::need();
        }
        let link = app.new_link();
        let has_page = has_page || window.is_none() && !args.no_open && !far && show_page(&link, args.browser);
        greet(&link, port, has_page, window.is_some(), far || args.no_open);
    }

    let a = app.clone();
    std::thread::spawn(move || {
        let mut s = String::new();
        while !a.is_closing() && std::io::stdin().read_line(&mut s).is_ok_and(|n| n > 0) {
            if !a.is_closing() {
                println!("  {}", a.new_link());
            }
            s.clear();
        }
    });
    let stop = app.clone();
    let shutdown = async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            if progress::interrupted() || stop.is_closing() {
                break;
            }
        }
        // Whatever still runs keeps its files consistent before the end.
        stop.close();
        stop.stop_all();
    };
    server.with_graceful_shutdown(shutdown).await?;
    Ok((app, window))
}

/// What the terminal says meanwhile.
fn greet(link: &str, port: u16, has_page: bool, has_window: bool, far: bool) {
    println!("\n  {}\n", term::bold("xfeatures-disk-recovery"));
    if has_window {
        println!("  {}", tr("The program is open in a window of its own. It ends when you close that window.", "Программа открыта в своём окне. Она закроется вместе с ним."));
        println!("  {}", term::dim(tr("In the browser instead: xfdr ui --browser", "В браузере вместо окна: xfdr ui --browser")));
        println!();
        return;
    }
    if has_page {
        println!("  {}", tr("The program is open in your browser.", "Программа открыта в браузере."));
        println!("  {}\n", tr("Keep this window: closing it closes the program too.", "Это окно не закрывайте: вместе с ним закроется и программа."));
        println!("  {}", term::dim(tr("If no page has appeared, open this link. It works once:", "Если страница не появилась, откройте эту ссылку. Она сработает один раз:")));
    } else {
        println!("  {}", tr("Open this link in a browser on this computer. It works once:", "Откройте эту ссылку в браузере на этом компьютере. Она сработает один раз:"));
    }
    println!("  {link}\n");
    if far {
        println!(
            "  {}",
            term::dim(&trf!(
                "From another computer, first: ssh -L {p}:127.0.0.1:{p} user@this-host",
                "С другого компьютера сначала: ssh -L {p}:127.0.0.1:{p} user@этот-компьютер",
                p = port
            ))
        );
    }
    println!("  {}\n", term::dim(tr("Enter: a new link. Ctrl+C: close the program.", "Enter: новая ссылка. Ctrl+C: закрыть программу.")));
}

fn router(app: Arc<App>) -> Router {
    Router::new()
        .merge(api::routes())
        .route("/arrived", axum::routing::post(rights::arrived))
        .fallback(assets)
        .layer(middleware::from_fn_with_state(app.clone(), gate))
        .with_state(app)
}

/// Shows a folder in the file manager; `false` where there is no screen.
fn open_folder(path: &str) -> bool {
    FsPath::new(path).is_dir() && show(path)
}

#[cfg(windows)]
fn show_page(link: &str, _: bool) -> bool {
    show(link)
}

/// Browsers of the Chromium family can show a page in a window without tabs
/// and the address, like a program. Others open it as usual.
#[cfg(not(windows))]
fn show_page(link: &str, in_browser: bool) -> bool {
    const KNOWN: &[(&str, &str)] = &[
        ("google-chrome", "com.google.Chrome"),
        ("google-chrome-stable", "com.google.Chrome"),
        ("chromium", "org.chromium.Chromium"),
        ("chromium-browser", "org.chromium.Chromium"),
        ("microsoft-edge", "com.microsoft.Edge"),
        ("microsoft-edge-stable", "com.microsoft.Edge"),
        ("brave-browser", "com.brave.Browser"),
        ("brave", "com.brave.Browser"),
        ("vivaldi", "com.vivaldi.Vivaldi"),
        ("vivaldi-stable", "com.vivaldi.Vivaldi"),
    ];
    // These browsers refuse to run as root, the person of a rescue disk.
    if in_browser || !can_show() || device::is_elevated() && asker().is_none() {
        return show(link);
    }
    let dirs: Vec<_> = std::env::var_os("PATH").iter().flat_map(std::env::split_paths).chain(["/var/lib/flatpak/exports/bin".into()]).collect();
    let find = |name: &str| dirs.iter().map(|d| d.join(name)).find(|p| p.is_file());
    // The browser the person has chosen goes first.
    let chosen =
        std::process::Command::new("xdg-settings").args(["get", "default-web-browser"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let is_chosen = |k: &&(&str, &str)| !chosen.is_empty() && [k.0, k.1].contains(&chosen.trim().trim_end_matches(".desktop"));
    let found = KNOWN.iter().filter(is_chosen).chain(KNOWN).find_map(|k| find(k.0).or_else(|| find(k.1)));
    found.is_some_and(|b| hand(&b.to_string_lossy(), &format!("--app={link}"))) || show(link)
}

/// By its full name: a short one is looked for beside this program first, and
/// a stranger's `explorer.exe` in Downloads would get administrator rights.
#[cfg(windows)]
fn explorer() -> std::path::PathBuf {
    let mut dir = [0u16; 260];
    // SAFETY: the buffer is as long as is said.
    let n = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    std::path::PathBuf::from(String::from_utf16_lossy(dir.get(..n).unwrap_or_default())).join("explorer.exe")
}

/// Hands an address or a folder to the desktop of the person at the computer.
pub fn show(what: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Through Explorer, so that the browser does not inherit the rights of
        // an administrator. It splits what it gets at commas unless quoted;
        // neither an address nor a path can hold a quote.
        !what.contains('"') && std::process::Command::new(explorer()).raw_arg(format!("\"{what}\"")).spawn().is_ok()
    }
    #[cfg(not(windows))]
    {
        can_show() && hand("xdg-open", what)
    }
}

/// Starts a program of the desktop as the person who sits there.
#[cfg(not(windows))]
fn hand(program: &str, what: &str) -> bool {
    let mut c = match asker() {
        Some(u) => {
            let mut c = std::process::Command::new("sudo");
            c.args(["-u", &u, "--preserve-env=DISPLAY,WAYLAND_DISPLAY,XAUTHORITY,XDG_RUNTIME_DIR,DBUS_SESSION_BUS_ADDRESS", program]);
            c
        }
        None => std::process::Command::new(program),
    };
    c.arg(what).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().is_ok()
}

/// Under sudo the desktop of the person is meant, not root's.
#[cfg(not(windows))]
fn asker() -> Option<String> {
    std::env::var("SUDO_USER").ok().filter(|u| u != "root" && device::is_elevated())
}

/// Whether there is a desktop to show anything on.
pub fn can_show() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(not(windows))]
    {
        // Rights lent by pkexec come without the desktop. On a rescue disk root
        // is the person at the computer.
        let lent = asker().is_none() && std::env::var_os("PKEXEC_UID").is_some();
        ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty())) && !lent
    }
}

/// Compares without telling by the time taken how much was right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// The host is this computer, whatever the port: a tunnel may change it.
fn is_local(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(r) => r.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    matches!(name, "127.0.0.1" | "localhost" | "::1")
}

fn refuse(code: StatusCode, id: &str, text: &str) -> Response {
    (code, axum::Json(serde_json::json!({ "error": id, "message": text }))).into_response()
}

/// Every request passes here first.
async fn gate(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let r = check(&app, &req);
    let mut res = match r {
        Some(r) => r,
        None => next.run(req).await,
    };
    let h = res.headers_mut();
    let mut set = |k: header::HeaderName, v: &'static str| {
        if !h.contains_key(&k) {
            h.insert(k, HeaderValue::from_static(v));
        }
    };
    set(header::CONTENT_SECURITY_POLICY, POLICY);
    // Nothing is left in the browser's cache: it may lie on the very disk
    // that is being recovered.
    set(header::CACHE_CONTROL, "no-store");
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(header::REFERRER_POLICY, "no-referrer");
    set(header::X_FRAME_OPTIONS, "DENY");
    set(header::HeaderName::from_static("cross-origin-resource-policy"), "same-origin");
    set(header::HeaderName::from_static("cross-origin-opener-policy"), "same-origin");
    res
}

fn check(app: &App, req: &Request) -> Option<Response> {
    let h = req.headers();
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    if !is_local(host) {
        return Some(refuse(StatusCode::MISDIRECTED_REQUEST, "bad_host", "this server answers only to this computer"));
    }
    if let Some(o) = h.get(header::ORIGIN) {
        let o = o.to_str().unwrap_or("").strip_prefix("http://").unwrap_or("");
        if o != host {
            return Some(refuse(StatusCode::FORBIDDEN, "bad_origin", "requests from other sites are refused"));
        }
    }
    let path = req.uri().path();
    if path == "/open" {
        // A link that works once is exchanged for the key. It travels behind
        // the "#", which browsers do not send to any server.
        let code = query(req, "key").unwrap_or("");
        return Some(if app.redeem(code) { (StatusCode::SEE_OTHER, [(header::LOCATION, format!("/#k={}", app.key))]).into_response() } else { expired() });
    }
    // The interface itself is public; everything it asks for is not.
    if !path.starts_with("/api/") {
        return None;
    }
    let by_header = h.get("x-xfdr").and_then(|v| v.to_str().ok()).is_some_and(|k| same(k, &app.key));
    // Pictures and players cannot send headers. Their own key opens only the
    // content of found files.
    let by_link = req.method() == Method::GET && files::is_content(path) && query(req, "k").is_some_and(|k| same(k, &app.view_key));
    if by_header || by_link { None } else { Some(refuse(StatusCode::UNAUTHORIZED, "no_key", "open the link printed in the terminal")) }
}

/// A value from the query; keys need no unescaping.
fn query<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.uri().query()?.split('&').find_map(|p| p.strip_prefix(name)?.strip_prefix('='))
}

fn expired() -> Response {
    let (t, d) = (
        tr("This link has been used already", "Эта ссылка уже использована"),
        tr(
            "If the program is open in another tab, go back to it. For a new link press Enter in the window of xfdr.",
            "Если программа уже открыта в другой вкладке, вернитесь в неё. Новая ссылка появится в окне xfdr, если нажать там Enter.",
        ),
    );
    let page = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>Xfeatures Disk Recovery</title><style>:root{{color-scheme:light dark}}body{{margin:0;padding:25px 28px;background:light-dark(#fff,#000);color:light-dark(#000,#fff);font:15px/1.45 system-ui,sans-serif}}h1{{margin:0 0 8px;font-size:26px;font-weight:600}}p{{max-width:62ch;margin:0}}</style><h1>{t}</h1><p>{d}"
    );
    (StatusCode::UNAUTHORIZED, [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'")], page)
        .into_response()
}

fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "json" | "webmanifest" => "application/json",
        "png" => "image/png",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

/// The built interface; unknown paths belong to its own router.
async fn assets(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return refuse(StatusCode::NOT_FOUND, "not_found", "no such command");
    }
    let find = |n: &str| FILES.iter().find(|f| f.0 == n);
    match find(path).or_else(|| if path.contains('.') { None } else { find("index.html") }) {
        Some((name, body)) => {
            Response::builder().header(header::CONTENT_TYPE, mime(name)).body(Body::from(*body)).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        None if FILES.is_empty() => (StatusCode::NOT_FOUND, "The web interface was not built: run `npm run build` in web/ and build xfdr again.").into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Errors of the engine as answers of the API.
impl IntoResponse for state::Fail {
    fn into_response(self) -> Response {
        let code = match &self.0 {
            Error::AccessDenied(_) | Error::UnsafeDestination(_) => StatusCode::FORBIDDEN,
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::DeviceLost => StatusCode::GONE,
            _ => StatusCode::UNPROCESSABLE_ENTITY,
        };
        (code, axum::Json(crate::cmd::failure(&self.0))).into_response()
    }
}

#[cfg(test)]
pub mod tests;
