//! The server as a browser, and as an attacker, sees it.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

struct Server {
    app: Arc<App>,
    port: u16,
}

async fn server() -> Server {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let app = Arc::new(App::new(UiArgs { port, no_open: true, no_elevate: true, ..Default::default() }, port).unwrap());
    let r = router(app.clone());
    tokio::spawn(async move { axum::serve(l, r).await });
    Server { app, port }
}

impl Server {
    /// One request, spelled out: no library to add or fix headers.
    async fn raw(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String, Vec<u8>) {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let mut q = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
        if !headers.iter().any(|h| h.0 == "Host") {
            q.push_str(&format!("Host: 127.0.0.1:{}\r\n", self.port));
        }
        headers.iter().for_each(|(k, v)| q.push_str(&format!("{k}: {v}\r\n")));
        s.write_all(format!("{q}\r\n{body}").as_bytes()).await.unwrap();
        let mut b = Vec::new();
        s.read_to_end(&mut b).await.unwrap();
        let i = b.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&b[..i]).to_lowercase();
        let mut body = b[i + 4..].to_vec();
        if head.contains("transfer-encoding: chunked") {
            let (mut out, mut r) = (Vec::new(), &body[..]);
            while let Some(n) = r.windows(2).position(|w| w == b"\r\n") {
                let len = usize::from_str_radix(std::str::from_utf8(&r[..n]).unwrap(), 16).unwrap();
                out.extend(&r[n + 2..n + 2 + len]);
                r = &r[n + 4 + len..];
            }
            body = out;
        }
        (head[9..12].parse().unwrap(), head, body)
    }

    async fn api(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let b = if body.is_null() { String::new() } else { body.to_string() };
        let (c, _, b) = self.raw(method, path, &[("X-Xfdr", &self.app.key), ("Content-Type", "application/json")], &b).await;
        (c, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    async fn wait(&self, path: &str, busy: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..1000 {
            let v = self.api("GET", path, Value::Null).await.1;
            if !busy(&v) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{path} does not end");
    }

    async fn wait_scan(&self, id: u64) -> Value {
        let v = self.wait(&format!("/api/scans/{id}"), |v| v["status"] == "running").await;
        assert_eq!(v["status"], "finished", "{v}");
        v
    }

    async fn wait_job(&self, id: u64) -> Value {
        self.wait(&format!("/api/jobs/{id}"), |v| v["running"] == true).await
    }

    /// A whole scan: its number and how it ended.
    async fn scan(&self, q: Value) -> (u64, Value) {
        let (c, v) = self.api("POST", "/api/scans", q).await;
        assert_eq!(c, 200, "{v}");
        let id = v["id"].as_u64().unwrap();
        (id, self.wait_scan(id).await)
    }
}

#[tokio::test]
async fn strangers_are_refused() {
    let s = server().await;
    let key = s.app.key.clone();
    let k = ("X-Xfdr", key.as_str());
    // No key, a wrong key, the key in a place where other servers could see it.
    assert_eq!(s.raw("GET", "/api/devices", &[], "").await.0, 401);
    assert_eq!(s.raw("GET", "/api/devices", &[("X-Xfdr", "0")], "").await.0, 401);
    assert_eq!(s.raw("GET", &format!("/api/devices?k={key}"), &[], "").await.0, 401);
    assert_eq!(s.raw("GET", "/api/devices", &[("Cookie", &format!("xfdr={key}"))], "").await.0, 401);
    assert_eq!(s.raw("GET", "/api/boot", &[k], "").await.0, 200);
    // Another name for this address, as in DNS rebinding.
    for h in ["evil.example", "127.0.0.1.evil.example:80", "localhost.evil.example", ""] {
        assert_eq!(s.raw("GET", "/api/boot", &[k, ("Host", h)], "").await.0, 421, "{h}");
    }
    // A tunnel may give another port.
    assert_eq!(s.raw("GET", "/api/boot", &[k, ("Host", "localhost:9000")], "").await.0, 200);
    // A page of another site.
    assert_eq!(s.raw("POST", "/api/quit", &[k, ("Origin", "https://evil.example")], "").await.0, 403);
    assert_eq!(s.raw("POST", "/api/quit", &[k, ("Origin", "null")], "").await.0, 403);
    assert!(!s.app.is_closing());
    // The view key opens content only.
    let v = s.app.view_key.clone();
    assert_eq!(s.raw("GET", &format!("/api/boot?k={v}"), &[], "").await.0, 401);
    assert_eq!(s.raw("POST", &format!("/api/scans/1/content/1?k={v}"), &[], "").await.0, 401);
    assert_eq!(s.raw("GET", &format!("/api/scans/1/content/1?k={v}"), &[], "").await.0, 404);
    let (_, head, _) = s.raw("GET", "/api/boot", &[k], "").await;
    assert!(head.contains("cache-control: no-store") && head.contains("x-content-type-options: nosniff") && !head.contains("access-control-allow"));
}

#[tokio::test]
async fn a_link_works_once() {
    let s = server().await;
    let link = s.app.new_link();
    let path = &link[link.find("/open").unwrap()..];
    let (c, head, _) = s.raw("GET", path, &[], "").await;
    assert_eq!(c, 303);
    assert!(head.contains(&format!("location: /#k={}", s.app.key)));
    assert_eq!(s.raw("GET", path, &[], "").await.0, 401);
    assert_eq!(s.raw("GET", "/open?key=", &[], "").await.0, 401);
    assert_eq!(s.raw("GET", "/open", &[], "").await.0, 401);
}

/// Found at run time too: tests built on one system are run on another.
pub fn sample_path(name: &str) -> std::path::PathBuf {
    let root = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    std::path::PathBuf::from(root).join("../xfdr-core/tests/fixtures/samples").join(name)
}

/// A disk image of the engine's own tests.
fn image(name: &str) -> Vec<u8> {
    let f = std::fs::File::open(sample_path("..").join(format!("{name}.img.zst"))).unwrap();
    let mut v = Vec::new();
    std::io::Read::read_to_end(&mut ruzstd::decoding::StreamingDecoder::new(std::io::BufReader::new(f)).unwrap(), &mut v).unwrap();
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn a_longer_search_keeps_the_marks() {
    let s = server().await;
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("disk.img");
    // Behind the volume lies a photograph nobody knows of.
    let mut d = image("ntfs-bin");
    let end = d.len();
    d.resize(end + (1 << 20), 0);
    let photo = std::fs::read(sample_path("photo.jpg")).unwrap();
    d[end + 65536..][..photo.len()].copy_from_slice(&photo);
    std::fs::write(&img, d).unwrap();

    let (id, st) = s.scan(json!({ "source": img })).await;
    assert_eq!((st["complete"].as_bool(), st["swept"].as_u64()), (Some(false), Some(0)));
    let view = format!("/api/scans/{id}/view");
    let look = |q: Value| json!({ "query": q, "limit": 100 });
    let (_, v) = s.api("POST", &view, look(json!({}))).await;
    let groups = v["groups"].as_array().unwrap().clone();
    // What happened is found again by its key, and marked as a whole.
    let g = groups.iter().find(|g| g["count"].as_u64() > Some(1)).unwrap();
    let place = json!({ "event": g["event"] });
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/marks"), json!({ "on": true, "query": place })).await;
    assert_eq!(v["marked"], g["count"]);
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/rows"), look(place.clone())).await;
    let rows = v["rows"].as_array().unwrap().clone();
    assert!(rows.len() > 1 && rows.iter().all(|r| r["marked"] == true));
    // From one file to another, as with Shift.
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/marks"), json!({ "on": false, "query": place, "range": [rows[1]["id"], rows[0]["id"]] })).await;
    assert_eq!(v["marked"].as_u64().unwrap() as usize, rows.len() - 2);
    s.api("POST", &format!("/api/scans/{id}/marks"), json!({ "on": true, "ids": [rows[0]["id"]] })).await;

    let (c, v) = s.api("POST", &format!("/api/scans/{id}/deeper"), json!({ "mode": "deep" })).await;
    assert_eq!(c, 200, "{v}");
    let st = s.wait_scan(id).await;
    assert_eq!((st["complete"].as_bool(), st["marked"].as_u64().unwrap() as usize), (Some(true), rows.len() - 1));
    let (_, v) = s.api("POST", &view, look(json!({ "kind": "photo", "text": "jpg" }))).await;
    assert!(v["count"].as_u64() > Some(0), "{v}");
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/rows"), look(place)).await;
    let marked: Vec<_> = v["rows"].as_array().unwrap().iter().filter(|r| r["marked"] == true).map(|r| r["name"].clone()).collect();
    let want: Vec<_> = rows.iter().enumerate().filter(|(i, _)| *i != 1).map(|(_, r)| r["name"].clone()).collect();
    assert_eq!(marked, want);
}

/// Files are saved at once, and the search goes on by itself afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_rescue_does_not_wait_for_the_search() {
    let s = server().await;
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("disk.img");
    std::fs::write(&img, image("ntfs")).unwrap();
    // Enough free space behind it for the search to last a while. Nothing is
    // written there: a file made longer reads as zeros.
    std::fs::OpenOptions::new().write(true).open(&img).unwrap().set_len(3 << 30).unwrap();
    let (_, v) = s.api("POST", "/api/scans", json!({ "source": img, "mode": "deep" })).await;
    let id = v["id"].as_u64().unwrap();
    let path = format!("/api/scans/{id}");
    s.wait(&path, |v| v["found"] == 0).await;
    s.api("POST", &format!("{path}/pause"), Value::Null).await;
    s.api("POST", &format!("{path}/marks"), json!({ "on": true, "query": {} })).await;
    let (c, v) = s.api("POST", &format!("{path}/recover"), json!({ "dest": dir.path().join("out") })).await;
    assert_eq!(c, 200, "{v}");
    let st = s.wait_job(v["id"].as_u64().unwrap()).await;
    assert!(st["saved"].as_u64() > Some(10) && st["error"].is_null(), "{st}");
    let v = s.api("GET", &path, Value::Null).await.1;
    assert_eq!((v["status"].as_str(), v["paused"].as_bool(), v["marked"].as_u64()), (Some("running"), Some(true), Some(0)), "{v}");
    assert!(v["progress"].as_f64().unwrap() < 1.0 && v["rescued"] == st["saved"]);
    s.api("POST", &format!("{path}/resume"), Value::Null).await;
    let v = s.wait_scan(id).await;
    assert_eq!((v["rescued"].clone(), v["progress"].as_f64()), (st["saved"].clone(), Some(1.0)));
}

/// A memory card with photographs, a sound and a page with a script.
fn card() -> Vec<u8> {
    let sample = |n: &str| match n {
        "page.html" => b"<!DOCTYPE html>\n<html><head><title>x</title></head><body><script>alert(1)</script></body></html>\n".to_vec(),
        n => {
            let mut b = std::fs::read(sample_path(n)).unwrap();
            // Pictures this small would be taken for parts of a page, so a
            // long comment makes them the size of real ones.
            let text = vec![b' '; 20_000];
            if n.ends_with(".jpg") {
                b.splice(2..2, [&[0xff, 0xfe][..], &20_002u16.to_be_bytes(), &text].concat());
            } else if n.ends_with(".png") {
                let chunk = [&b"tEXt"[..], &text].concat();
                b.splice(33..33, [&20_000u32.to_be_bytes()[..], &chunk, &xfdr_core::bytes::crc32(&chunk).to_be_bytes()].concat());
            }
            b
        }
    };
    let mut d = vec![0u8; 2 << 20];
    for (i, n) in ["photo.jpg", "image.png", "sound.wav", "page.html", "photo.jpg"].iter().enumerate() {
        let b = sample(n);
        d[(i + 1) * 131_072..][..b.len()].copy_from_slice(&b);
    }
    d
}

#[tokio::test(flavor = "multi_thread")]
async fn from_scan_to_files() {
    let s = server().await;
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("card.img");
    std::fs::write(&img, card()).unwrap();

    let (id, st) = s.scan(json!({ "source": img, "mode": "deep" })).await;
    assert_eq!(st["map"].as_str().unwrap().len(), 1200);
    assert!(!st["log"].as_array().unwrap().is_empty());

    // The page with a script is of no interest and left out, but counted.
    let look = |q: Value| json!({ "query": q, "limit": 100 });
    let (c, v) = s.api("POST", &format!("/api/scans/{id}/view"), look(json!({}))).await;
    assert_eq!((c, v["count"].as_u64(), v["hidden"]["service"].as_u64(), v["timed"].as_bool()), (200, Some(4), Some(1), Some(false)), "{v}");
    assert_eq!((v["groups"][0]["what"].as_str(), v["groups"][0]["count"].as_u64(), v["groups"][0]["faces"].as_array().unwrap().len()), (Some("nameless"), Some(4), 4));
    assert_eq!((st["found"].as_u64(), st["service"].as_u64(), st["complete"].as_bool()), (Some(4), Some(1), Some(true)), "{st}");
    let all = json!({ "service": true, "by": "folder", "dir": "" });
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/view"), look(all.clone())).await;
    assert_eq!((v["count"].as_u64(), v["files"].as_u64()), (Some(5), Some(0)), "{v}");
    // Folders with nothing else in them are one step.
    assert_eq!((v["groups"].as_array().unwrap().len(), v["groups"][0]["dir"].as_str()), (1, Some("$Carved")));
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/view"), look(json!({ "service": true, "by": "folder", "dir": "$Carved" }))).await;
    assert_eq!(v["groups"].as_array().unwrap().iter().map(|g| g["dir"].as_str().unwrap()).collect::<Vec<_>>(), ["$Carved/html", "$Carved/jpg", "$Carved/png", "$Carved/wav"]);
    assert_eq!(v["place"], json!({ "volume": null, "dir": "$Carved", "up": null }));
    let photos = json!({ "kind": "photo", "order": "size" });
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/rows"), look(photos.clone())).await;
    assert_eq!(v["rows"].as_array().unwrap().len(), 3, "{v}");
    let photo = v["rows"][0]["id"].as_u64().unwrap();
    assert!(v["rows"][0]["dims"][0].as_u64() > Some(0) && v["rows"][0]["picture"] == true);
    let (_, w) = s.api("POST", &format!("/api/scans/{id}/wall"), json!({ "query": photos, "serial": v["serial"] })).await;
    assert_eq!((w["shapes"].as_str().unwrap().len(), &w["serial"]), (6, &v["serial"]));

    // Content: a picture is served, a page with scripts is not.
    let view = &s.app.view_key;
    let (c, head, b) = s.raw("GET", &format!("/api/scans/{id}/content/{photo}?k={view}"), &[], "").await;
    assert_eq!((c, b.starts_with(b"\xff\xd8")), (200, true));
    assert!(head.contains("content-type: image/jpeg") && head.contains("sandbox"));
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/rows"), look(json!({ "text": "*.html", "service": true }))).await;
    let page = v["rows"][0]["id"].as_u64().unwrap();
    assert_eq!(s.raw("GET", &format!("/api/scans/{id}/content/{page}?k={view}"), &[], "").await.0, 422);
    let (_, p) = s.api("GET", &format!("/api/scans/{id}/peek/{page}"), Value::Null).await;
    assert_eq!(p["kind"], "text");
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/rows"), look(json!({ "text": "*.wav" }))).await;
    let wav = v["rows"][0]["id"].as_u64().unwrap();
    let (c, head, b) = s.raw("GET", &format!("/api/scans/{id}/content/{wav}?k={view}"), &[("Range", "bytes=0-3")], "").await;
    assert_eq!((c, &b[..]), (206, &b"RIFF"[..]));
    assert!(head.contains("content-range: bytes 0-3/12044"));

    // Marks: one file, everything found, everything but one group.
    let marks = format!("/api/scans/{id}/marks");
    let (_, v) = s.api("POST", &marks, json!({ "on": true, "ids": [photo, 4_000_000_000u32] })).await;
    assert_eq!((v["marked"].as_u64(), v["rescued"].as_u64()), (Some(1), Some(0)), "{v}");
    let (_, v) = s.api("POST", &marks, json!({ "on": true, "query": all })).await;
    assert_eq!(v["marked"], 5);
    let (_, v) = s.api("POST", &marks, json!({ "on": false, "query": { "service": true, "volume": 0, "dir": "$Carved/html" } })).await;
    assert_eq!(v["marked"], 4);
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/view"), look(json!({ "service": true, "by": "folder", "dir": "$Carved" }))).await;
    assert_eq!((v["marked"].as_u64(), v["groups"][0]["marked"].as_u64(), v["groups"][1]["marked"].as_u64()), (Some(4), Some(0), Some(2)), "{v}");
    let (_, v) = s.api("POST", &marks, json!({ "on": true, "clear": true })).await;
    assert_eq!((v["marked"].as_u64(), v["bytes"].as_u64()), (Some(0), Some(0)));

    // Recovery of one file, and of what is marked.
    let out = dir.path().join("out");
    let to = format!("/api/scans/{id}/recover");
    assert_eq!(s.api("POST", &to, json!({ "ids": [photo], "dest": "relative/path" })).await.0, 422);
    assert_eq!(s.api("POST", &to, json!({ "dest": out })).await.0, 422, "nothing is marked");
    for (q, n, name) in [(json!({ "ids": [photo], "dest": out }), 1, None), (json!({ "dest": dir.path().join("Спасённое"), "options": { "exact": true } }), 4, Some("Спасённое"))]
    {
        s.api("POST", &marks, json!({ "on": true, "query": {} })).await;
        let (c, v) = s.api("POST", &to, q).await;
        assert_eq!(c, 200, "{v}");
        let st = s.wait_job(v["id"].as_u64().unwrap()).await;
        assert_eq!((st["saved"].as_u64(), st["error"].is_null()), (Some(n), true), "{st}");
        let folder = FsPath::new(st["folder"].as_str().unwrap()).to_path_buf();
        assert!(folder.join("SHA256SUMS").exists());
        assert!(name.is_none_or(|n| folder.file_name().unwrap() == n));
        // What was saved is not marked any more.
        let (_, v) = s.api("GET", &format!("/api/scans/{id}"), Value::Null).await;
        assert_eq!((v["marked"].as_u64(), v["rescued"].as_u64()), (Some(4 - n), Some(n)));
    }
    let (_, v) = s.api("POST", &format!("/api/scans/{id}/view"), look(json!({ "set": "basket" }))).await;
    assert_eq!((v["count"].as_u64(), v["rescued"].as_u64(), v["marked"].as_u64()), (Some(4), Some(4), Some(0)), "{v}");

    // The session goes to a file and comes back.
    let (c, v) = s.api("POST", &format!("/api/scans/{id}/save"), json!({ "path": dir.path().join("card") })).await;
    assert_eq!(c, 200, "{v}");
    let session = v["path"].clone();
    let (c, v) = s.api("POST", "/api/sessions", json!({ "path": session })).await;
    assert_eq!(c, 200, "{v}");
    let again = v["id"].as_u64().unwrap();
    // On another disk it is not opened, and the page can ask where its own is.
    let other = dir.path().join("other.img");
    std::fs::write(&other, vec![0u8; 1 << 20]).unwrap();
    for device in [&other, &dir.path().join("away.img")] {
        let (c, v) = s.api("POST", "/api/sessions", json!({ "path": session, "device": device })).await;
        assert_eq!((c, v["id"].is_null(), v["elsewhere"]["ru"].is_string()), (200, true, true), "{v}");
    }
    std::fs::remove_file(other).unwrap();
    let (c, v) = s.api("POST", "/api/sessions", json!({ "path": dir.path().join("gone.xfdr") })).await;
    assert_eq!((c, v["error"].as_str()), (404, Some("not_found")), "{v}");
    let (_, v) = s.api("POST", &format!("/api/scans/{again}/view"), look(json!({}))).await;
    assert_eq!((v["count"].as_u64(), v["hidden"]["service"].as_u64()), (Some(4), Some(1)));
    for (f, q, n) in [("csv", json!(null), 5), ("json", json!({}), 4), ("html", json!({ "kind": "sound" }), 1)] {
        let (c, v) = s.api("POST", &format!("/api/scans/{id}/export"), json!({ "path": dir.path().join("list"), "format": f, "query": q })).await;
        assert_eq!((c, v["count"].as_u64()), (200, Some(n)), "{v}");
    }
    let (_, v) = s.api("GET", &format!("/api/places?scan={id}"), Value::Null).await;
    assert!(v.as_array().unwrap().iter().all(|p| p["verdict"] == "safe" && !p["path"].as_str().unwrap().is_empty()), "{v}");
    for (p, exists) in [("out", true), ("not-yet", false)] {
        let p = dir.path().join(p).display().to_string().replace('\\', "%5C");
        let (_, v) = s.api("GET", &format!("/api/places?scan={id}&path={p}"), Value::Null).await;
        assert_eq!((v["exists"].as_bool(), v["verdict"].as_str()), (Some(exists), Some("safe")), "{v}");
    }

    // An image of the card, byte for byte.
    let copy = dir.path().join("copy.img");
    let (c, v) = s.api("POST", "/api/images", json!({ "source": img, "path": copy })).await;
    assert_eq!(c, 200, "{v}");
    let j = v["id"].as_u64().unwrap();
    while s.api("GET", &format!("/api/jobs/{j}"), Value::Null).await.1["running"] == true {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(std::fs::read(&copy).unwrap() == card());
    // Once finished, the numbers stand still.
    let (_, a) = s.api("GET", &format!("/api/jobs/{j}"), Value::Null).await;
    assert_eq!((&a["copied"], &a["total"]), (&json!(card().len()), &json!(card().len())));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(s.api("GET", &format!("/api/jobs/{j}"), Value::Null).await.1["elapsedMs"], a["elapsedMs"]);

    // Bytes and a search in them.
    let src = img.to_str().unwrap().replace('\\', "%5C").replace(':', "%3A");
    let (c, v) = s.api("GET", &format!("/api/hex?source={src}&offset=131072&length=4"), Value::Null).await;
    assert_eq!((c, v["hex"].as_str()), (200, Some("ffd8fffe")), "{v}");
    let (_, v) = s.api("POST", "/api/hex/find", json!({ "source": img, "offset": 0, "hex": "89 50 4e 47" })).await;
    assert_eq!(v["found"], 262_144);
    let (_, v) = s.api("GET", &format!("/api/browse?path={}&scan={id}&files=true", dir.path().to_str().unwrap().replace('\\', "%5C").replace(':', "%3A")), Value::Null).await;
    assert_eq!((v["destination"]["verdict"].as_str(), v["files"].as_array().unwrap().len()), (Some("safe"), 3), "{v}");

    assert_eq!(s.api("POST", &format!("/api/scans/{id}/close"), Value::Null).await.0, 200);
    assert_eq!(s.api("GET", &format!("/api/scans/{id}"), Value::Null).await.0, 404);
    assert_eq!(s.api("GET", "/api/scans", Value::Null).await.1.as_array().unwrap().len(), 1);
}

#[cfg(windows)]
#[test]
fn explorer_is_that_of_the_system() {
    let p = super::explorer();
    assert!(p.is_absolute() && p.is_file(), "{}", p.display());
}
