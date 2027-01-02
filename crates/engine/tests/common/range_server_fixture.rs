#![allow(dead_code, reason = "each test target uses a subset of these HTTP fixtures")]
#![expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]

/// Serves a fixed response, closing the listener after `n` requests. A request under `/missing` gets a 404.
pub fn serve_limited(body: &'static [u8], n: usize) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::Builder::new()
        .spawn(move || {
            for stream in listener.incoming().take(n) {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 4096];
                let read = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..read]);
                let status = if req.contains("/missing") { "404 Not Found" } else { "200 OK" };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(body);
            }
        })
        .unwrap();
    format!("http://{addr}")
}

/// Serves `body` with byte ranges (`Range: bytes=a-b` answered 206) until the test ends; returns
/// the base address and the count of bytes sent.
pub fn serve_ranges(body: Vec<u8>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    serve_file(body, true)
}

/// [`serve_ranges`], or (`ranges` false) a server that ignores `Range` and answers every request
/// with the whole file.
pub fn serve_file(body: Vec<u8>, ranges: bool) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    serve_gated(body, ranges, None)
}

/// [`serve_ranges`] refusing the first `n` requests with a 503 and `Retry-After: 1` (a server
/// busy for a moment), answering the rest.
pub fn serve_refusing_first(body: Vec<u8>, n: usize) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    serve_with(body, true, None, n, 0)
}

/// [`serve_ranges`], answering the first `n - 1` requests (a file's header) and refusing the rest
/// with a 500: a file whose header reads but whose tiles can't be.
pub fn serve_refusing_from(body: Vec<u8>, n: usize) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    serve_with(body, true, None, 0, n)
}

/// [`serve_file`] holding every answer until `gate` is set (a request still under way, for as long
/// as a test needs).
pub fn serve_gated(
    body: Vec<u8>,
    ranges: bool,
    gate: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    serve_with(body, ranges, gate, 0, 0)
}

/// Reads a whole request head (up to the blank line) into `buf` and returns its length. One
/// `read` can return only the first TCP segment, with the `Range` header still on its way, which
/// answered a ranged request with the whole file. `after_read` is told how many bytes each `read`
/// took, so a test can tell when a fragment has been consumed.
pub fn read_request_head(s: &mut impl std::io::Read, buf: &mut [u8], mut after_read: impl FnMut(usize)) -> usize {
    let mut read = 0;
    while read < buf.len() && !buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf[read..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                read += n;
                after_read(read);
            }
        }
    }
    read
}

/// [`serve_gated`], refusing the first `refuse` requests (see [`serve_refusing_first`]), and every
/// request from the `refuse_from`th on (see [`serve_refusing_from`]; 0 for none).
pub fn serve_with(
    body: Vec<u8>,
    ranges: bool,
    gate: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    refuse: usize,
    refuse_from: usize,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    serve_with_revision(body, ranges, gate, refuse, refuse_from, None)
}

// A replacement keeps the same request/Range handling as the other HTTP fixtures.
pub fn serve_with_revision(
    body: Vec<u8>,
    ranges: bool,
    gate: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    refuse: usize,
    refuse_from: usize,
    revision: Option<std::sync::Arc<std::sync::Mutex<(Vec<u8>, String)>>>,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::Write;
    let refusals = std::sync::Arc::new(std::sync::Mutex::new(refuse));
    let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let sent = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = sent.clone();
    let body = std::sync::Arc::new(body);
    std::thread::spawn(move || {
        // Each connection on its own thread: a layer read in place asks for its tiles together,
        // and answering them one by one would hold a fetch worker for each while the others wait
        // (the fetch workers are shared by every test in the process).
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let (body, count, gate, refusals, seen, revision) =
                (body.clone(), count.clone(), gate.clone(), refusals.clone(), seen.clone(), revision.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                let read = read_request_head(&mut s, &mut buf, |_| {});
                // Refused from the `refuse_from`th request on: a file whose tiles can't be read.
                let nth = seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if refuse_from > 0 && nth >= refuse_from {
                    let _ = s.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                // Refused while there are refusals left: busy, ask again in a second.
                let refused = {
                    let mut left = refusals.lock().unwrap();
                    let refused = *left > 0;
                    *left = left.saturating_sub(1);
                    refused
                };
                if refused {
                    let _ = s
                        .write_all(b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                if let Some(g) = &gate {
                    let start = std::time::Instant::now();
                    while !g.load(std::sync::atomic::Ordering::Relaxed) && start.elapsed() < std::time::Duration::from_secs(60) {
                        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: hold fixture replies until the release flag is set
                    }
                }
                let replacement = revision.as_ref().map(|r| r.lock().unwrap().clone());
                let (body, validator) = match &replacement {
                    Some((bytes, validator)) => (bytes.as_slice(), validator.as_str()),
                    None => (body.as_slice(), ""),
                };
                let req = String::from_utf8_lossy(&buf[..read]).to_ascii_lowercase();
                // A HEAD request is answered with the length alone.
                if req.starts_with("head ") {
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    return;
                }
                let range = req.lines().filter(|_| ranges).find_map(|l| l.strip_prefix("range: bytes=")).and_then(|r| {
                    let (a, b) = r.trim().split_once('-')?;
                    // A suffix (`-n`): the last n bytes.
                    if a.is_empty() {
                        let n = b.parse::<usize>().ok()?.min(body.len());
                        return Some((body.len() - n, body.len().saturating_sub(1)));
                    }
                    Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
                });
                let (status, part) = match range {
                    Some((a, b)) if a < body.len() => ("206 Partial Content", &body[a..=b.min(body.len() - 1)]),
                    Some(_) => ("416 Range Not Satisfiable", &body[..0]),
                    None => ("200 OK", body),
                };
                count.fetch_add(part.len(), std::sync::atomic::Ordering::Relaxed);
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{validator}Connection: close\r\n\r\n", part.len());
                let _ = s.write_all(part);
            });
        }
    });
    (format!("http://{addr}"), sent)
}

/// Serves each file by its exact path and query (others are 404) on a local port, keeping the
/// paths asked for; returns the base address and them.
pub fn serve_files(files: Vec<(String, Vec<u8>)>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::Builder::new()
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 4096];
                let read = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..read]);
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                log.lock().unwrap().push(path.clone());
                match files.iter().find(|(p, _)| *p == path) {
                    Some((_, body)) => {
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = s.write_all(body);
                    }
                    // A missing file under `/signed/` or `/s3/` is forbidden, as S3 answers a
                    // signature that doesn't cover it, or a missing object to those who can't list.
                    None if path.starts_with("/signed/") || path.starts_with("/s3/") => {
                        let _ = write!(s, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                    None => {
                        let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        })
        .unwrap();
    (base, asked)
}

/// Serves STAC items `<id>.json` and their assets `<id>.tif` (the id's bytes), as `serve_stac_items`
/// does, but answers 401 to a request without the header `X-Key: <key>` when a key is given. The
/// item `far` points its asset at `far_base` instead. Returns the base address and what was asked,
/// as (path, whether it carried the key).
pub fn serve_stac_items_behind_a_key(
    ids: &[&str],
    key: Option<&str>,
    far_base: &str,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<(String, bool)>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();
    let ids: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
    let (key, far_base) = (key.map(str::to_string), far_base.to_string());
    std::thread::Builder::new()
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                // The whole head: a request may arrive in pieces.
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while head.len() < 16384 && !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(buf.get(..n).unwrap_or_default()),
                    }
                }
                let req = String::from_utf8_lossy(&head).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let received = req.lines().find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    name.trim().eq_ignore_ascii_case("x-key").then(|| value.trim().to_string())
                });
                let sent = received.is_some();
                let authed = key.as_ref().is_some_and(|k| received.as_deref().is_some_and(|r| r.eq_ignore_ascii_case(k)));
                log.lock().unwrap().push((path.clone(), sent));
                let id = path.trim_start_matches('/').split('.').next().unwrap_or_default().to_string();
                if key.is_some() && !authed {
                    let _ = write!(s, "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                } else if !ids.contains(&id) {
                    let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                } else {
                    let body = if path.ends_with(".json") {
                        let href = if id == "far" { format!("{far_base}/far.tif") } else { format!("./{id}.tif") };
                        serde_json::json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null,
                        "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                        "assets": {"data": {"href": href, "type": "image/tiff", "roles": ["data"]}}})
                        .to_string()
                        .into_bytes()
                    } else {
                        id.into_bytes()
                    };
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(&body);
                }
            }
        })
        .unwrap();
    (base, asked)
}

/// A request read whole: its head and as much body as its `Content-Length` says. A server that
/// answers and closes with part of the request unread has its connection reset on Windows and
/// macOS, and the client sees the reset in place of the answer.
pub fn read_request(s: &mut std::net::TcpStream) -> String {
    use std::io::Read;
    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let mut req = Vec::new();
    let mut buf = [0u8; 4096];
    let mut want = None;
    while want.is_none_or(|n| req.len() < n) && req.len() < 1 << 20 {
        let Ok(read) = s.read(&mut buf) else { break };
        if read == 0 {
            break;
        }
        req.extend_from_slice(&buf[..read]);
        if want.is_none()
            && let Some(end) = req.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let head = String::from_utf8_lossy(&req[..end]).to_ascii_lowercase();
            let body = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|n| n.trim().parse::<usize>().ok());
            want = Some(end + 4 + body.unwrap_or(0));
        }
    }
    String::from_utf8_lossy(&req).into_owned()
}

/// Serves each request by the first route its path starts with (`{base}` in a body becomes the
/// server's address; other paths are 404); returns the base address.
pub fn serve_routes(routes: Vec<(&'static str, String)>, n: usize) -> String {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let b = base.clone();
    std::thread::Builder::new()
        .spawn(move || {
            for stream in listener.incoming().take(n) {
                let Ok(mut s) = stream else { continue };
                let req = read_request(&mut s);
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                match routes.iter().find(|(p, _)| path.starts_with(p)) {
                    Some((_, body)) => {
                        let body = body.replace("{base}", &b);
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    }
                    None => {
                        let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        })
        .unwrap();
    base
}

/// A server for `n` requests: a STAC API at `/v1` that finds one scene, and a static catalog at
/// `/c/catalog.json` of two folders with a scene each.
#[cfg(not(target_arch = "wasm32"))]
pub fn stac_catalog(n: usize) -> String {
    let item = |id: &str| {
        format!(
            r#"{{"type": "Feature", "id": "{id}", "collection": "s2", "bbox": [7, 46, 8, 47],
            "geometry": {{"type": "Polygon", "coordinates": [[[7, 46], [8, 46], [8, 47], [7, 47], [7, 46]]]}},
            "properties": {{"datetime": "2024-06-02T10:30:00Z", "eo:cloud_cover": 3.5}}, "assets": {{}}}}"#
        )
    };
    let folder = |rel: &str, links: &[&str]| {
        let links: Vec<_> = links.iter().map(|href| serde_json::json!({"rel": rel, "href": href})).collect();
        serde_json::json!({"type": "Catalog", "id": "c", "stac_version": "1.0.0", "description": "", "links": links}).to_string()
    };
    let found = format!(r#"{{"type": "FeatureCollection", "numberMatched": 9, "features": [{}]}}"#, item("found"));
    serve_routes(
        vec![
            ("/v1/search", found),
            ("/c/catalog.json", folder("child", &["./a/catalog.json", "./b/catalog.json"])),
            ("/c/a/catalog.json", folder("item", &["./one.json"])),
            ("/c/b/catalog.json", folder("item", &["./two.json"])),
            ("/c/a/one.json", item("one")),
            ("/c/b/two.json", item("two")),
        ],
        n,
    )
}

/// Serves a STAC item `<id>.json` for each id, its `data` asset `<id>.tif` beside it holding the
/// id's bytes (none for the id `empty`); returns the base address and the paths asked for.
pub fn serve_stac_items(ids: &[&str]) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let mut files = Vec::new();
    for id in ids {
        let item = serde_json::json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null,
            "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
            "assets": {"data": {"href": format!("./{id}.tif"), "type": "image/tiff", "roles": ["data"]}}});
        files.push((format!("/{id}.json"), item.to_string().into_bytes()));
        let held = if *id == "empty" { Vec::new() } else { id.as_bytes().to_vec() };
        files.push((format!("/{id}.tif"), held));
    }
    serve_files(files)
}
