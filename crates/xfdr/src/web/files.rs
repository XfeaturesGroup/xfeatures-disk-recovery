//! Content of found files for the browser.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use xfdr_core::content::ContentReader;
use xfdr_core::entry::{Entry, Quality};
use xfdr_core::error::{Error, Result};
use xfdr_core::preview;
use xfdr_core::scan::Scan;
use xfdr_core::text;

use super::api::{Answer, blocking};
use super::state::{App, Fail, ScanSlot};

/// Paths a view key opens.
pub fn is_content(path: &str) -> bool {
    let mut p = path.trim_start_matches("/api/scans/").split('/');
    p.next().is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())) && matches!(p.next(), Some("content" | "thumb")) && p.next().is_some() && p.next().is_none()
}

pub fn entry(slot: &ScanSlot, id: u32) -> Result<Entry> {
    let scan = slot.scan();
    let e = scan.entries.read().map_err(|_| Error::Internal("lock".into()))?;
    Scan::by_id(&e, scan.heir(id)).cloned().ok_or_else(|| Error::NotFound(format!("file {id}")))
}

/// Largest answer to one request; players ask for the rest themselves.
const PIECE: u64 = 4 << 20;
const PICTURE: u64 = 64 << 20;

/// The range a browser asks for: `bytes=a-b`, `bytes=a-`, `bytes=-n`.
fn range(h: &HeaderMap, size: u64) -> Option<(u64, u64)> {
    let r = h.get(header::RANGE)?.to_str().ok()?.strip_prefix("bytes=")?;
    let (a, b) = r.split(',').next()?.trim().split_once('-')?;
    let (a, b) = match (a.parse::<u64>().ok(), b.parse::<u64>().ok()) {
        (Some(a), Some(b)) => (a, b.min(size.checked_sub(1)?)),
        (Some(a), None) => (a, size.checked_sub(1)?),
        (None, Some(n)) => (size.saturating_sub(n), size.checked_sub(1)?),
        _ => return None,
    };
    (a <= b).then_some((a, b))
}

fn respond(status: StatusCode, mime: &'static str, body: Vec<u8>, content_range: Option<String>) -> Response {
    let mut r = (status, body).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    // Even opened by itself it stays an image, not a page of this site.
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; sandbox"));
    if let Some(v) = content_range.and_then(|c| HeaderValue::from_str(&c).ok()) {
        h.insert(header::CONTENT_RANGE, v);
    }
    r
}

pub async fn content(State(app): State<Arc<App>>, Path((id, eid)): Path<(u32, u32)>, h: HeaderMap) -> std::result::Result<Response, Fail> {
    let slot = app.scan(id)?;
    blocking(move || {
        let (e, media) = (entry(&slot, eid)?, slot.scan().media.clone());
        let mut r = ContentReader::new(&media, &e);
        let head = r.head(64);
        let picture = preview::image_mime(&head);
        // The type comes from the content; anything else is not served at all.
        let Some(mime) = picture.or_else(|| preview::media_mime(&head)) else {
            return Err(Error::Unsupported(text!("Files of this type are not shown here.", "Такие файлы здесь не показать.")));
        };
        if picture.is_some() {
            if e.size > PICTURE {
                return Err(Error::Unsupported(text!("The picture is too large to be shown.", "Снимок слишком большой, чтобы его показать.")));
            }
            return Ok(respond(StatusCode::OK, mime, r.head(e.size as usize), None));
        }
        let (a, b) = match range(&h, e.size) {
            Some(r) => r,
            None if h.contains_key(header::RANGE) => return Ok(respond(StatusCode::RANGE_NOT_SATISFIABLE, mime, Vec::new(), Some(format!("bytes */{}", e.size)))),
            None => (0, e.size.saturating_sub(1)),
        };
        let b = b.min(a + PIECE - 1);
        let mut buf = vec![0u8; (b - a + 1) as usize];
        let n = r.read(a, &mut buf).0;
        buf.truncate(n);
        Ok(respond(StatusCode::PARTIAL_CONTENT, mime, buf, Some(format!("bytes {a}-{}/{}", a + n.max(1) as u64 - 1, e.size))))
    })
    .await
}

/// A small picture for the grid: the one cameras put inside, or the file
/// itself when it is not large.
pub async fn thumb(State(app): State<Arc<App>>, Path((id, eid)): Path<(u32, u32)>) -> std::result::Result<Response, Fail> {
    let slot = app.scan(id)?;
    blocking(move || {
        let (e, media) = (entry(&slot, eid)?, slot.scan().media.clone());
        let mut r = ContentReader::new(&media, &e);
        let head = r.head(256 * 1024);
        if let Some((t, turn)) = preview::small_picture(&head, e.intact == 100 && e.quality >= Quality::Good) {
            // It lies as the camera held it, and only the block around it says
            // how it should be turned.
            let mut r = respond(StatusCode::OK, "image/jpeg", t.to_vec(), None);
            r.headers_mut().insert("x-turn", HeaderValue::from(turn));
            return Ok(r);
        }
        let Some(mime) = preview::image_mime(&head).filter(|_| e.size <= 12 << 20) else {
            return Err(Error::Unsupported(text!("There is no small picture of it.", "Уменьшенного снимка нет.")));
        };
        Ok(respond(StatusCode::OK, mime, r.head(e.size as usize), None))
    })
    .await
}

#[derive(Deserialize)]
pub struct Window {
    #[serde(default)]
    offset: u64,
}

/// A look inside for the details panel: text, or raw bytes.
pub async fn peek(State(app): State<Arc<App>>, Path((id, eid)): Path<(u32, u32)>, Query(w): Query<Window>) -> Answer {
    let slot = app.scan(id)?;
    blocking(move || {
        let (e, media) = (entry(&slot, eid)?, slot.scan().media.clone());
        let mut r = ContentReader::new(&media, &e);
        let head = r.head(64);
        let mut buf = vec![0u8; if w.offset == 0 { 64 * 1024 } else { 4096 }];
        let (n, dmg) = r.read(w.offset, &mut buf);
        buf.truncate(n);
        let text = if w.offset == 0 { preview::text(&buf) } else { None };
        let kind = if preview::image_mime(&head).is_some() {
            if e.size <= PICTURE { "image" } else { "binary" }
        } else if let Some(m) = preview::media_mime(&head) {
            if m.starts_with("audio") { "audio" } else { "video" }
        } else if text.is_some() {
            "text"
        } else {
            "binary"
        };
        buf.truncate(4096);
        Ok(axum::Json(json!({
            "kind": kind,
            "text": text,
            "offset": w.offset,
            "size": e.size,
            "hex": xfdr_core::bytes::hex(&buf),
            "unreadable": dmg.unreadable,
            "undecoded": dmg.undecoded,
        })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_keys_open_only_content() {
        assert!(is_content("/api/scans/1/content/5") && is_content("/api/scans/12/thumb/7"));
        for p in ["/api/scans/1/recover", "/api/devices", "/api/scans/1/content/5/x", "/api/scans/x/content/5", "/api/scans/1/content"] {
            assert!(!is_content(p), "{p}");
        }
    }

    #[test]
    fn ranges() {
        let get = |s: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::RANGE, HeaderValue::from_str(s).unwrap());
            range(&h, 1000)
        };
        assert_eq!(get("bytes=0-99"), Some((0, 99)));
        assert_eq!(get("bytes=900-5000"), Some((900, 999)));
        assert_eq!(get("bytes=500-"), Some((500, 999)));
        assert_eq!(get("bytes=-10"), Some((990, 999)));
        assert_eq!(get("bytes=1000-"), None);
        assert_eq!(get("lines=1-2"), None);
        assert_eq!(range(&HeaderMap::new(), 0), None);
    }
}
