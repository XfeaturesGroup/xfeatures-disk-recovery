//! From a program without administrator rights to one with them, in the same
//! window or tab of the browser.
//!
//! The first copy starts a second one, and the system asks the person whether
//! it may. The second opens a port of its own and tells the first which one.
//! The first sends the tab there and ends. The code that lets the tab in never
//! gets into the command line of the second copy, where others might see it:
//! only its SHA-256 does.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use xfdr_core::device::{self, Asked};
use xfdr_core::error::{Error, Result};

use super::same;
use super::state::{App, random};

/// The second copy is expected.
pub struct Pass {
    token: String,
    port: Option<u16>,
}

/// What the second copy is told: `port.token.hash`.
#[derive(Clone, Debug, PartialEq)]
pub struct Errand {
    port: u16,
    token: String,
    /// Of the code the tab will come with.
    pub hash: String,
}

impl std::str::FromStr for Errand {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, String> {
        let is_key = |k: &&str| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit());
        let mut p = s.split('.');
        let port = p.next().and_then(|p| p.parse().ok());
        match (port, p.next().filter(is_key), p.next().filter(is_key), p.next()) {
            (Some(port), Some(token), Some(hash), None) => Ok(Self { port, token: token.into(), hash: hash.into() }),
            _ => Err("not an errand".into()),
        }
    }
}

pub fn digest(code: &str) -> String {
    xfdr_core::bytes::hex(&Sha256::digest(code.as_bytes()))
}

/// Prepares for a second copy: what it should be told, and the code for the tab.
fn expect(app: &App) -> Result<(String, String)> {
    let (token, code) = (random()?, random()?);
    let errand = format!("{}.{token}.{}", app.port, digest(&code));
    *app.pass.lock().map_err(|_| Error::Internal("lock".into()))? = Some(Pass { token, port: None });
    Ok((errand, code))
}

/// Asks for the rights. Returns the address for the tab, or `None` when the
/// person refused.
pub fn ask(app: &App) -> Result<Option<String>> {
    if !can_ask(app) {
        return Ok(None);
    }
    let (errand, code) = expect(app)?;
    let mut args: Vec<String> = ["ui", "--port", &app.port.saturating_add(1).to_string(), "--lang", crate::lang::chosen().code(), "--errand", &errand].map(String::from).to_vec();
    if app.in_window.load(Ordering::Relaxed) {
        args.extend(["--window".into(), std::process::id().to_string()]);
    }
    let mut asked = start(&args)?;
    let started = Instant::now();
    loop {
        if let Some(port) = app.pass.lock().ok().and_then(|p| p.as_ref()?.port) {
            if let Asked::Asking(c) = asked
                && let Ok(mut heir) = app.heir.lock()
            {
                *heir = Some(c);
            }
            app.has_moved.store(true, Ordering::Relaxed);
            return Ok(Some(format!("http://127.0.0.1:{port}/open?key={code}")));
        }
        let refused = match &mut asked {
            Asked::Declined => true,
            // The password may take its time; the end means there will be none.
            Asked::Asking(c) => c.try_wait()?.is_some(),
            Asked::Started => false,
        };
        if refused || app.is_closing() {
            return Ok(None);
        }
        if matches!(asked, Asked::Started) && started.elapsed() > Duration::from_secs(30) {
            return Err(Error::Internal("the copy with the rights does not answer".into()));
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn start(args: &[String]) -> std::io::Result<Asked> {
    // Nobody can press the button of Windows for a test.
    #[cfg(debug_assertions)]
    match std::env::var("XFDR_TEST_RIGHTS").as_deref() {
        Ok("yes") => return std::process::Command::new(std::env::current_exe()?).args(args).stdin(std::process::Stdio::piped()).spawn().map(Asked::Asking),
        Ok(_) => return Ok(Asked::Declined),
        Err(_) => {}
    }
    device::relaunch_elevated(args, args.iter().any(|a| a == "--window"))
}

fn is_test(answer: Option<&str>) -> bool {
    cfg!(debug_assertions) && std::env::var("XFDR_TEST_RIGHTS").is_ok_and(|v| answer.is_none_or(|a| v == a))
}

/// Whether this copy may open disks.
pub fn granted(app: &App) -> bool {
    device::is_elevated() || app.args.errand.is_some() && is_test(Some("yes"))
}

/// Whether the person can be asked. A copy that came for the rights and did
/// not get them never asks again: the questions would follow one another
/// without end.
pub fn can_ask(app: &App) -> bool {
    !granted(app) && !app.args.no_elevate && app.args.errand.is_none() && (device::can_elevate() || is_test(None))
}

#[derive(Deserialize)]
pub struct Hello {
    token: String,
    port: u16,
}

/// The second copy says where it is.
pub async fn arrived(State(app): State<Arc<App>>, Json(q): Json<Hello>) -> StatusCode {
    match app.pass.lock().ok().as_mut().and_then(|p| p.as_mut()) {
        Some(p) if p.port.is_none() && same(&p.token, &q.token) => {
            p.port = Some(q.port);
            StatusCode::NO_CONTENT
        }
        _ => StatusCode::FORBIDDEN,
    }
}

/// Tells the first copy that this one listens on `port`.
pub fn report(e: &Errand, port: u16) -> bool {
    let body = serde_json::json!({ "token": e.token, "port": port }).to_string();
    let head = format!("POST /arrived HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", e.port, body.len());
    let send = || -> std::io::Result<bool> {
        let limit = Duration::from_secs(5);
        let mut s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, e.port)), limit)?;
        s.set_read_timeout(Some(limit))?;
        s.write_all(format!("{head}{body}").as_bytes())?;
        let mut answer = [0u8; 12];
        s.read_exact(&mut answer)?;
        Ok(&answer == b"HTTP/1.1 204")
    };
    send().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::UiArgs;

    fn app(port: u16) -> Arc<App> {
        Arc::new(App::new(UiArgs { port, no_open: true, no_elevate: true, ..Default::default() }, port).unwrap())
    }

    #[test]
    fn errands_are_checked() {
        let k = "0123456789abcdef".repeat(4);
        let e: Errand = format!("7878.{k}.{k}").parse().unwrap();
        assert_eq!((e.port, &e.token, &e.hash), (7878, &k, &k));
        for s in [String::new(), "7878".into(), format!("7878.{k}"), format!("70000.{k}.{k}"), format!("1.{k}.{k}.{k}"), format!("1.{k}.{}", &k[1..])] {
            assert!(s.parse::<Errand>().is_err(), "{s}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_tab_goes_over_to_the_copy_with_rights() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let first = app(l.local_addr().unwrap().port());
        tokio::spawn(axum::serve(l, super::super::router(first.clone())).into_future());
        let (errand, code) = expect(&first).unwrap();
        assert!(!errand.contains(&code));

        // The second copy, as if just started.
        let errand: Errand = errand.parse().unwrap();
        let second = app(1);
        second.promise(errand.hash.clone());
        let stranger = Errand { token: "0".repeat(64), ..errand.clone() };
        let answers = tokio::task::spawn_blocking(move || [report(&stranger, 5), report(&errand, 4321), report(&errand, 6)]).await.unwrap();
        assert_eq!(answers, [false, true, false]);
        assert_eq!(first.pass.lock().unwrap().as_ref().unwrap().port, Some(4321));
        // The code opens the second copy, once, and is of no use to the first.
        assert!(!first.redeem(&code) && !second.redeem(&digest(&code)));
        assert!(second.redeem(&code) && !second.redeem(&code));
        // And it never starts a third.
        let mut args = second.args.clone();
        (args.no_elevate, args.errand) = (false, Some(Errand { port: 1, token: "0".repeat(64), hash: digest("") }));
        let second = App::new(args, 1).unwrap();
        assert!(!can_ask(&second) && ask(&second).unwrap().is_none());
    }
}
