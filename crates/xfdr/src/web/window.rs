//! The page in a window of the program itself, for those who start it with a
//! double click and expect a program and not a tab of a browser.
//!
//! What draws the page is WebView2, a part of Windows. The window belongs to
//! the copy without administrator rights: when a copy with them takes over,
//! only the address changes, and the code that draws pages never gets the
//! rights. It reaches this computer and nothing else.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::JoinHandle;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{COLORREF, E_FAIL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, GetMonitorInfoW, HDC, InvalidateRect, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, Result, w};

const TITLE: PCWSTR = w!("Xfeatures Disk Recovery");
/// The program ends: nothing is asked any more.
const LEAVE: u32 = WM_APP + 1;
/// What draws the page has fallen and has to be started again.
const REVIVE: u32 = WM_APP + 2;

/// Only this program is reached from the window. Whatever the engine of the
/// page would like to tell its maker finds no address to go to.
const FLAGS: &str = "--host-resolver-rules=\"MAP * ~NOTFOUND , EXCLUDE 127.0.0.1\" --no-proxy-server --disable-background-networking --disable-component-update \
     --disable-domain-reliability --disable-sync --no-pings --disk-cache-size=1 --disable-gpu-shader-disk-cache \
     --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

pub struct Window {
    /// A number and not a handle, so that other threads may keep it.
    hwnd: isize,
    thread: JoinHandle<()>,
}

struct State {
    controller: Option<ICoreWebView2Controller>,
    light: bool,
    /// What to ask before closing: the page knows what is still running.
    ask: Option<String>,
    /// Where the page can be opened again, with its key.
    home: String,
    falls: u32,
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State { controller: None, light: false, ask: None, home: String::new(), falls: 0 }) };
}

/// Whether this Windows has what the window is made of. Nearly all have.
pub fn is_available() -> bool {
    let mut v = PWSTR::null();
    // SAFETY: `v` is written on success and freed by `take_pwstr`.
    unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut v).is_ok() && !take_pwstr(v).is_empty() }
}

impl Window {
    /// Shows the page. `closed` is called once the person closes the window.
    pub fn open(link: String, closed: impl FnOnce() + Send + 'static) -> std::result::Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            STATE.with_borrow_mut(|s| s.home = link.clone());
            match create(&link) {
                Ok(hwnd) => {
                    let _ = tx.send(Ok(hwnd.0 as isize));
                    turn();
                    closed();
                }
                Err(e) => {
                    let _ = tx.send(Err(e.message()));
                }
            }
            STATE.with_borrow_mut(|s| s.controller.take());
            forget_crashes();
        });
        let hwnd = rx.recv().map_err(|e| e.to_string())??;
        Ok(Self { hwnd, thread })
    }

    /// Closes without questions.
    pub fn close(&self) {
        // SAFETY: a message to a window that is gone is only refused.
        let _ = unsafe { PostMessageW(Some(HWND(self.hwnd as _)), LEAVE, WPARAM(0), LPARAM(0)) };
    }

    /// Until the window is closed.
    pub fn wait(self) {
        let _ = self.thread.join();
    }
}

/// Until the process with this number ends.
pub fn wait_for(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    // SAFETY: the handle is waited for and closed once.
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, INFINITE);
            CloseHandle(h);
        }
    }
}

/// WebView2 keeps a folder of its own and would make it next to the program,
/// perhaps on the very disk that is being recovered.
fn folder() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(std::env::temp_dir);
    // Copies with different rights cannot share one.
    base.join("Xfeatures Disk Recovery").join(if xfdr_core::device::is_elevated() { "Window with rights" } else { "Window" })
}

/// A crash of WebView2 leaves megabytes of its memory in that folder, with
/// what was on the page. Nobody will read them.
fn forget_crashes() {
    let Ok(dir) = std::fs::read_dir(folder().join(r"EBWebView\Crashpad\reports")) else { return };
    for f in dir.flatten() {
        let _ = std::fs::remove_file(f.path());
    }
}

fn system_is_light() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let (mut v, mut n) = (0u32, 4u32);
    // SAFETY: `v` holds the four bytes that `n` promises.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut v).cast()),
            Some(&mut n),
        )
    };
    r.is_ok() && v != 0
}

/// The frame in the colours of the page.
fn paint(hwnd: HWND, light: bool) {
    STATE.with_borrow_mut(|s| s.light = light);
    let (dark, caption) = (BOOL::from(!light), COLORREF(if light { 0xff_ffff } else { 0 }));
    // SAFETY: both values live through the calls and have the sizes given.
    // Older systems do not know these attributes and only refuse.
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&raw const caption).cast(), 4);
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
    if let Some(c) = controller().and_then(|c| c.cast::<ICoreWebView2Controller2>().ok()) {
        let v = if light { 255 } else { 0 };
        // SAFETY: a call on the thread that owns the object.
        let _ = unsafe { c.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: v, G: v, B: v }) };
    }
}

/// A copy of the reference: calls into the page may come back to `on_message`.
fn controller() -> Option<ICoreWebView2Controller> {
    STATE.with_borrow(|s| s.controller.clone())
}

/// In the middle of the main screen, as large as it allows.
fn place() -> (i32, i32, i32, i32) {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut y) = (96, 96);
    // SAFETY: the out pointers are valid; on failure they keep what they had.
    unsafe {
        let m = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let _ = GetMonitorInfoW(m, &mut info);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dpi, &mut y);
    }
    let r = info.rcWork;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return (CW_USEDEFAULT, CW_USEDEFAULT, 1240, 820);
    }
    let fit = |want: i32, room: i32| (want * dpi as i32 / 96).min(room * 94 / 100);
    let (ww, hh) = (fit(1280, w), fit(840, h));
    (r.left + (w - ww) / 2, r.top + (h - hh) / 2, ww, hh)
}

fn create(link: &str) -> Result<HWND> {
    // SAFETY: the usual making of a window: the class, its strings and the
    // procedure live as long as the process, and everything is done on this
    // one thread, which then runs the messages.
    let hwnd = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let module = GetModuleHandleW(None)?.into();
        let icon = |size| LoadImageW(Some(module), PCWSTR(1 as _), IMAGE_ICON, GetSystemMetrics(size), GetSystemMetrics(size), LR_SHARED).map(|h| HICON(h.0)).unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(on_message),
            hInstance: module,
            hIcon: icon(SM_CXICON),
            hIconSm: icon(SM_CXSMICON),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("XfeaturesDiskRecovery"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let (x, y, w, h) = place();
        CreateWindowExW(WINDOW_EX_STYLE(0), class.lpszClassName, TITLE, WS_OVERLAPPEDWINDOW, x, y, w, h, None, None, Some(module), None)?
    };
    paint(hwnd, system_is_light());
    // SAFETY: the window was made above on this thread.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
    }
    fill(hwnd, link).inspect_err(|_| {
        // SAFETY: as above.
        let _ = unsafe { DestroyWindow(hwnd) };
    })?;
    Ok(hwnd)
}

/// WebView2 has fallen as a whole. The search has not: it lives in this
/// program, and the page only has to be shown again.
fn revive(hwnd: HWND) {
    let (home, falls) = STATE.with_borrow_mut(|s| {
        s.controller.take();
        s.falls += 1;
        (s.home.clone(), s.falls)
    });
    // Not for ever: a browser may do better where WebView2 keeps falling.
    if falls > 5 || fill(hwnd, &home).is_err() {
        super::show(&home);
    }
}

/// Puts the page into the window.
fn fill(hwnd: HWND, link: &str) -> Result<()> {
    forget_crashes();
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: nobody else has the options yet.
    unsafe {
        options.set_additional_browser_arguments(FLAGS.into());
        // Otherwise reports about a crash go to Microsoft.
        options.set_is_custom_crash_reporting_enabled(true);
    }
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let dir = HSTRING::from(folder().as_os_str());

    let (tx, rx) = mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        // SAFETY: the strings and the options outlive the call.
        Box::new(move |h| unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &dir, &options, &h) }.map_err(webview2_com::Error::WindowsError)),
        Box::new(move |r, env| {
            let _ = tx.send(r.map(|()| env));
            Ok(())
        }),
    )
    .map_err(plain)?;
    let env = rx.recv().ok().transpose()?.flatten().ok_or(E_FAIL)?;

    let (tx, rx) = mpsc::channel();
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        // SAFETY: the window lives, and the call is made on its thread.
        Box::new(move |h| unsafe { env.CreateCoreWebView2Controller(hwnd, &h) }.map_err(webview2_com::Error::WindowsError)),
        Box::new(move |r, c| {
            let _ = tx.send(r.map(|()| c));
            Ok(())
        }),
    )
    .map_err(plain)?;
    let c = rx.recv().ok().transpose()?.flatten().ok_or(E_FAIL)?;
    // SAFETY: calls on the thread that owns the objects.
    let page = unsafe { c.CoreWebView2()? };
    settings(&page)?;
    events(hwnd, &page)?;
    STATE.with_borrow_mut(|s| s.controller = Some(c.clone()));
    let light = STATE.with_borrow(|s| s.light);
    paint(hwnd, light);
    fit(hwnd);
    // SAFETY: as above; the string outlives the call.
    unsafe {
        page.Navigate(&HSTRING::from(link))?;
        c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
    }
}

fn plain(e: webview2_com::Error) -> windows::core::Error {
    match e {
        webview2_com::Error::WindowsError(e) => e,
        e => windows::core::Error::new(E_FAIL, format!("{e:?}")),
    }
}

/// A program and not a browser: without its keys, bars and memory of passwords.
fn settings(page: &ICoreWebView2) -> Result<()> {
    // SAFETY: calls on the thread that owns the object.
    unsafe {
        let s = page.Settings()?;
        s.SetAreDevToolsEnabled(cfg!(debug_assertions))?;
        s.SetIsStatusBarEnabled(false)?;
        s.SetAreDefaultContextMenusEnabled(cfg!(debug_assertions))?;
        s.SetIsBuiltInErrorPageEnabled(false)?;
        if let Ok(s) = s.cast::<ICoreWebView2Settings3>() {
            s.SetAreBrowserAcceleratorKeysEnabled(cfg!(debug_assertions))?;
        }
        if let Ok(s) = s.cast::<ICoreWebView2Settings4>() {
            s.SetIsPasswordAutosaveEnabled(false)?;
            s.SetIsGeneralAutofillEnabled(false)?;
        }
        if let Ok(s) = s.cast::<ICoreWebView2Settings6>() {
            s.SetIsSwipeNavigationEnabled(false)?;
        }
        if let Ok(s) = s.cast::<ICoreWebView2Settings8>() {
            s.SetIsReputationCheckingRequired(false)?;
        }
    }
    Ok(())
}

fn is_ours(address: &str) -> bool {
    address.starts_with("http://127.0.0.1:")
}

fn events(hwnd: HWND, page: &ICoreWebView2) -> Result<()> {
    let mut token = 0;
    // SAFETY: calls on the thread that owns the objects. The strings that the
    // events give out are taken over and freed by `take_pwstr`.
    unsafe {
        page.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, e| {
                let Some(e) = e else { return Ok(()) };
                let mut uri = PWSTR::null();
                e.Uri(&mut uri)?;
                e.SetCancel(!is_ours(&take_pwstr(uri)))
            })),
            &mut token,
        )?;
        page.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(|_, e| e.map_or(Ok(()), |e| e.SetHandled(true)))), &mut token)?;
        page.add_PermissionRequested(&PermissionRequestedEventHandler::create(Box::new(|_, e| e.map_or(Ok(()), |e| e.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)))), &mut token)?;
        // The search lives in the program: a page that has fallen is drawn anew.
        page.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |page, e| {
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                if let (Some(page), Some(e)) = (page, e) {
                    e.ProcessFailedKind(&mut kind)?;
                    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                        page.Reload()?;
                    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                        // Not from inside the object that has to go.
                        PostMessageW(Some(hwnd), REVIVE, WPARAM(0), LPARAM(0))?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        page.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, e| {
                let Some(e) = e else { return Ok(()) };
                let (mut from, mut text) = (PWSTR::null(), PWSTR::null());
                e.Source(&mut from)?;
                if is_ours(&take_pwstr(from)) && e.TryGetWebMessageAsString(&mut text).is_ok() {
                    hear(hwnd, &take_pwstr(text));
                }
                Ok(())
            })),
            &mut token,
        )
    }
}

/// What the page tells the window, see `web/src/core/shell.ts`.
#[derive(serde::Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
struct News {
    light: Option<bool>,
    /// The question before closing; an empty one: nothing to ask about.
    ask: Option<String>,
    home: Option<String>,
    close: bool,
}

fn hear(hwnd: HWND, text: &str) {
    let Ok(n) = serde_json::from_str::<News>(text) else { return };
    if let Some(l) = n.light {
        paint(hwnd, l);
    }
    if let Some(a) = n.ask {
        STATE.with_borrow_mut(|s| s.ask = Some(a).filter(|a| !a.is_empty()));
    }
    if let Some(h) = n.home.filter(|h| is_ours(h)) {
        STATE.with_borrow_mut(|s| s.home = h);
    }
    if n.close {
        // Not at once: the page is still waiting for this call to return.
        // SAFETY: the window lives as long as its page.
        let _ = unsafe { PostMessageW(Some(hwnd), LEAVE, WPARAM(0), LPARAM(0)) };
    }
}

fn fit(hwnd: HWND) {
    let Some(c) = controller() else { return };
    let mut r = RECT::default();
    // SAFETY: calls on the thread of the window; `r` is written.
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
        let _ = c.SetBounds(r);
        let _ = c.SetIsVisible(!IsIconic(hwnd).as_bool());
    }
}

/// Messages of the window until it is gone.
fn turn() {
    let mut m = MSG::default();
    // SAFETY: `m` is valid; the loop ends with WM_QUIT or an error.
    unsafe {
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

extern "system" fn on_message(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let leave = || {
        if let Some(c) = STATE.with_borrow_mut(|s| s.controller.take()) {
            // SAFETY: the page goes before the window it is in.
            let _ = unsafe { c.Close() };
        }
        // SAFETY: called on the thread that made the window.
        let _ = unsafe { DestroyWindow(hwnd) };
    };
    // SAFETY: the system calls this on the thread of the window; pointers in
    // `w` and `l` are those the documentation of each message promises.
    unsafe {
        match msg {
            WM_SIZE => fit(hwnd),
            WM_MOVE | WM_MOVING => {
                if let Some(c) = controller() {
                    let _ = c.NotifyParentWindowPositionChanged();
                }
            }
            WM_SETFOCUS => {
                if let Some(c) = controller() {
                    let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
            }
            WM_DPICHANGED => {
                let r = *(l.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_GETMINMAXINFO => {
                let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 400 * dpi / 96, y: 480 * dpi / 96 };
            }
            WM_ERASEBKGND => {
                let light = STATE.with_borrow(|s| s.light);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let b = CreateSolidBrush(COLORREF(if light { 0xff_ffff } else { 0 }));
                FillRect(HDC(w.0 as _), &r, b);
                let _ = DeleteObject(b.into());
                return LRESULT(1);
            }
            WM_CLOSE => {
                let ask = STATE.with_borrow(|s| s.ask.clone());
                if ask.is_none_or(|a| MessageBoxW(Some(hwnd), &HSTRING::from(a), TITLE, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES) {
                    leave();
                }
            }
            LEAVE => leave(),
            REVIVE => revive(hwnd),
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_program_is_shown() {
        assert!(is_ours("http://127.0.0.1:7878/open?key=1"));
        for a in ["https://127.0.0.1:7878/", "http://127.0.0.1.evil.example/", "http://evil.example/http://127.0.0.1:1", "file:///C:/x.html", "about:blank", ""] {
            assert!(!is_ours(a), "{a}");
        }
    }

    #[test]
    fn news_from_the_page() {
        let n = |s| serde_json::from_str::<News>(s).ok();
        assert_eq!(n(r#"{"light":true}"#), Some(News { light: Some(true), ..Default::default() }));
        assert_eq!(n(r#"{"ask":"Close?"}"#), Some(News { ask: Some("Close?".into()), ..Default::default() }));
        assert_eq!(n(r#"{"home":"http://127.0.0.1:1/#k=2"}"#), Some(News { home: Some("http://127.0.0.1:1/#k=2".into()), ..Default::default() }));
        assert_eq!(n(r#"{"close":true}"#), Some(News { close: true, ..Default::default() }));
        assert_eq!(n("[1]"), None);
    }
}
