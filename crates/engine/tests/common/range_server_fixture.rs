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
