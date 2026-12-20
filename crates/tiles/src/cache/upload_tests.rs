//! [`super::post_named_blocking`]: a JSON document or a file sent in pieces, against servers on
//! this computer.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sha2::Digest;

use super::{Body, native, post_named_blocking};

const WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

/// What a server on this computer was sent: the request's head, its body's length and SHA-256, and
/// its body's first megabyte.
struct Asked {
    head: String,
    length: u64,
    sha256: [u8; 32],
    start: Vec<u8>,
}

/// A server answering one request with `answer`, after reading its whole body (hashed, never held
/// whole), and handing over what it was sent.
fn serve_one(answer: String) -> (String, std::sync::mpsc::Receiver<Asked>) {
    serve(vec![answer])
}

/// A server answering a request with each of `answers` in turn, on one port, as [`serve_one`]; an
/// empty answer is none, the connection held open.
fn serve(answers: Vec<String>) -> (String, std::sync::mpsc::Receiver<Asked>) {
    serve_holding(answers, false)
}

/// [`serve`], holding the connection open after each answer too: an answer shorter than its
/// `Content-Length` then stalls.
fn serve_holding(answers: Vec<String>, hold: bool) -> (String, std::sync::mpsc::Receiver<Asked>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for answer in answers {
            if !answer_one(&listener, &answer, hold, &tx) {
                return;
            }
        }
    });
    (base, rx)
}

/// Answers the next request `listener` takes, holding the connection after it when `hold`;
/// whether it read one.
fn answer_one(listener: &std::net::TcpListener, answer: &str, hold: bool, tx: &std::sync::mpsc::Sender<Asked>) -> bool {
    let Ok((mut stream, _)) = listener.accept() else { return false };
    let _ = stream.set_read_timeout(Some(WITHIN));
    let mut got = Vec::new();
    let mut buf = vec![0u8; 64 << 10];
    let head_end = loop {
        if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break end;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return false,
            Ok(n) => got.extend_from_slice(&buf[..n]),
        }
    };
    let head = String::from_utf8_lossy(&got[..head_end]).into_owned();
    let length: u64 = head
        .to_ascii_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
        .unwrap_or(0);
    let mut hash = sha2::Sha256::new();
    let mut start = Vec::new();
    let mut seen = 0u64;
    let mut take = |bytes: &[u8], seen: &mut u64| {
        hash.update(bytes);
        let room = (1usize << 20).saturating_sub(start.len());
        start.extend_from_slice(&bytes[..bytes.len().min(room)]);
        *seen += bytes.len() as u64;
    };
    take(&got[head_end + 4..], &mut seen);
    while seen < length {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => take(&buf[..n], &mut seen),
        }
    }
    let asked = Asked { head, length: seen, sha256: hash.finalize().into(), start };
    if answer.is_empty() {
        // No answer: what was sent is handed over at once, and the connection held until the client
        // gives up on it.
        let _ = tx.send(asked);
        while stream.read(&mut buf).is_ok_and(|n| n > 0) {}
        return true;
    }
    let _ = stream.write_all(answer.as_bytes());
    let _ = tx.send(asked);
    while hold && stream.read(&mut buf).is_ok_and(|n| n > 0) {}
    true
}

fn ok(body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

/// A file in a folder of its own, removed with it.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rustgis-upload-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
    fn file(&self, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_file_is_framed_as_one_multipart_field() {
    let (head, tail) = native::multipart_frame("rustgis-b", "file", "Parks \"east\"\r\n.fgb");
    assert_eq!(
        String::from_utf8(head).unwrap(),
        "--rustgis-b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"Parks _east___.fgb\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    );
    assert_eq!(tail, b"\r\n--rustgis-b--\r\n");

    let _turn = super::turn();
    let dir = Scratch::new("framed");
    let content = b"fgb\x00bytes";
    let path = dir.file("Parks.fgb", content);
    let (base, asked) = serve_one(ok(r#"{"job_id": "j1"}"#));
    let posted =
        post_named_blocking(&format!("{base}/api/ingest/upload"), Body::File { field: "file", name: "Parks.fgb", path: &path }, WITHIN)
            .unwrap();
    assert_eq!(posted.bytes, br#"{"job_id": "j1"}"#);
    assert_eq!(posted.sha256, Some(sha2::Sha256::digest(content).into()));
    let asked = asked.recv_timeout(WITHIN).unwrap();
    let lower = asked.head.to_ascii_lowercase();
    assert!(lower.starts_with("post /api/ingest/upload http/1.1"), "{}", asked.head);
    assert!(!lower.contains("transfer-encoding"), "{}", asked.head);
    let boundary = lower.lines().find_map(|l| l.strip_prefix("content-type: multipart/form-data; boundary=")).unwrap().to_string();
    let (head, tail) = native::multipart_frame(&boundary, "file", "Parks.fgb");
    let whole = [head, content.to_vec(), tail].concat();
    assert_eq!(asked.start, whole);
    assert_eq!(asked.length, whole.len() as u64);
}

/// A file larger than anything read at once goes whole, its digest that of the file.
#[test]
fn a_large_file_goes_in_pieces_with_its_digest() {
    let _turn = super::turn();
    let dir = Scratch::new("large");
    let path = dir.0.join("big.fgb");
    let size = 48u64 << 20;
    // Sparse: nothing is written but a byte at its end.
    let mut f = std::fs::File::create(&path).unwrap();
    f.set_len(size - 1).unwrap();
    std::io::Seek::seek(&mut f, std::io::SeekFrom::End(0)).unwrap();
    f.write_all(b"!").unwrap();
    drop(f);
    let mut expected = sha2::Sha256::new();
    let mut file = std::fs::File::open(&path).unwrap();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        expected.update(&buf[..n]);
    }
    let expected: [u8; 32] = expected.finalize().into();
    let (base, asked) = serve_one(ok("{}"));
    let posted = post_named_blocking(&format!("{base}/up"), Body::File { field: "file", name: "big.fgb", path: &path }, WITHIN).unwrap();
    assert_eq!(posted.sha256, Some(expected));
    let asked = asked.recv_timeout(WITHIN).unwrap();
    let boundary = asked
        .head
        .to_ascii_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-type: multipart/form-data; boundary=").map(str::to_string))
        .unwrap();
    let (head, tail) = native::multipart_frame(&boundary, "file", "big.fgb");
    assert_eq!(asked.length, head.len() as u64 + size + tail.len() as u64);
    let mut body = sha2::Sha256::new();
    body.update(&head);
    let mut file = std::fs::File::open(&path).unwrap();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        body.update(&buf[..n]);
    }
    body.update(&tail);
    assert_eq!(asked.sha256, <[u8; 32]>::from(body.finalize()));
}

/// Counts what a run's progress is told, and cancels it once `after` bytes are counted.
struct Probe {
    total: AtomicU64,
    done: AtomicU64,
    after: u64,
    cancelled: AtomicBool,
}

impl rustgis_data::progress::Probe for Probe {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
    fn begin(&self, total: u64) {
        self.total.store(total, Ordering::Relaxed);
    }
    fn advance(&self, n: u64) {
        if self.done.fetch_add(n, Ordering::Relaxed) + n >= self.after {
            self.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

#[test]
fn an_upload_counts_its_progress_and_stops_at_cancel() {
    let _turn = super::turn();
    let dir = Scratch::new("cancel");
    let path = dir.file("layer.fgb", &vec![7u8; 4 << 20]);
    // Complete: every byte of the file counted, against the request's whole length.
    let probe = Arc::new(Probe { total: AtomicU64::new(0), done: AtomicU64::new(0), after: u64::MAX, cancelled: AtomicBool::new(false) });
    let (base, _asked) = serve_one(ok("{}"));
    {
        let _installed = rustgis_data::progress::install(Some(probe.clone()));
        post_named_blocking(&format!("{base}/up"), Body::File { field: "file", name: "layer.fgb", path: &path }, WITHIN).unwrap();
    }
    assert_eq!(probe.done.load(Ordering::Relaxed), 4 << 20);
    assert!(probe.total.load(Ordering::Relaxed) > 4 << 20);

    // Cancelled after the first megabyte: stopped there, said as a cancel.
    let probe = Arc::new(Probe { total: AtomicU64::new(0), done: AtomicU64::new(0), after: 1 << 20, cancelled: AtomicBool::new(false) });
    let (base, asked) = serve_one(ok("{}"));
    let error = {
        let _installed = rustgis_data::progress::install(Some(probe.clone()));
        post_named_blocking(&format!("{base}/up"), Body::File { field: "file", name: "layer.fgb", path: &path }, WITHIN).unwrap_err()
    };
    assert_eq!(error, "cancelled");
    let done = probe.done.load(Ordering::Relaxed);
    assert!((1 << 20..2 << 20).contains(&done), "{done}");
    // The server saw the request end short, if it saw it at all.
    if let Ok(asked) = asked.recv_timeout(WITHIN) {
        assert!(asked.length < 4 << 20, "{}", asked.length);
    }
}

/// A server that takes the connection and then reads nothing: the write that waits on it gives up
/// at the upload's per-write limit, not when the request's time runs out.
#[test]
fn an_upload_the_server_stopped_reading_ends_at_the_write_limit() {
    let _turn = super::turn();
    let dir = Scratch::new("stalled-write");
    let path = dir.file("layer.fgb", &vec![7u8; 48 << 20]);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let held = std::thread::spawn(move || listener.accept().map(|(stream, _)| stream));
    let file = Body::File { field: "file", name: "layer.fgb", path: &path };
    let error = post_named_blocking(&format!("{base}/up"), file, std::time::Duration::from_secs(20)).unwrap_err();
    assert!(error.contains("per write"), "{error}");
    drop(held.join().unwrap());
}

/// The same stalled server with Cancel pressed while the write waits: said as Cancel.
#[test]
fn cancel_ends_an_upload_the_server_stopped_reading() {
    let _turn = super::turn();
    let dir = Scratch::new("stalled");
    let size = 48u64 << 20;
    let path = dir.file("layer.fgb", &vec![7u8; usize::try_from(size).unwrap()]);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let held = std::thread::spawn(move || listener.accept().map(|(stream, _)| stream));
    let probe = Arc::new(Probe { total: AtomicU64::new(0), done: AtomicU64::new(0), after: u64::MAX, cancelled: AtomicBool::new(false) });
    // Cancel once the upload has sent something and then stopped counting: blocked in a write.
    let canceller = {
        let probe = probe.clone();
        std::thread::spawn(move || {
            let (mut last, mut still) = (0, 0);
            let start = std::time::Instant::now();
            while still < 5 && start.elapsed() < WITHIN {
                std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: a blocked write signals nothing; the count standing still shows it
                let done = probe.done.load(Ordering::Relaxed);
                still = if done > 0 && done == last { still + 1 } else { 0 };
                last = done;
            }
            probe.cancelled.store(true, Ordering::Relaxed);
        })
    };
    let error = {
        let _installed = rustgis_data::progress::install(Some(probe.clone()));
        let file = Body::File { field: "file", name: "layer.fgb", path: &path };
        post_named_blocking(&format!("{base}/up"), file, std::time::Duration::from_secs(60)).unwrap_err()
    };
    canceller.join().unwrap();
    assert_eq!(error, "cancelled");
    assert!(probe.done.load(Ordering::Relaxed) < size, "the server took the whole file");
    drop(held.join().unwrap());
}

/// A server that takes the whole file and never answers: the wait gives up at the upload's answer
/// limit, not when the request's time runs out, and with Cancel pressed meanwhile is said as Cancel.
#[test]
fn an_upload_the_server_never_answers_ends_at_the_answer_limit() {
    let _turn = super::turn();
    let dir = Scratch::new("held-answer");
    let path = dir.file("layer.fgb", &vec![7u8; 1 << 20]);
    let (base, asked) = serve(vec![String::new()]);
    let file = Body::File { field: "file", name: "layer.fgb", path: &path };
    let error = post_named_blocking(&format!("{base}/up"), file, std::time::Duration::from_secs(20)).unwrap_err();
    assert!(error.contains("receive response"), "{error}");
    assert!(asked.recv_timeout(WITHIN).unwrap().length > 1 << 20, "the server had the whole file");

    let (base, asked) = serve(vec![String::new()]);
    let probe = Arc::new(Probe { total: AtomicU64::new(0), done: AtomicU64::new(0), after: u64::MAX, cancelled: AtomicBool::new(false) });
    let canceller = {
        let probe = probe.clone();
        std::thread::spawn(move || {
            // The server has the whole file, so the upload is waiting for its answer.
            assert!(asked.recv_timeout(WITHIN).is_ok());
            probe.cancelled.store(true, Ordering::Relaxed);
        })
    };
    let error = {
        let _installed = rustgis_data::progress::install(Some(probe.clone()));
        let file = Body::File { field: "file", name: "layer.fgb", path: &path };
        post_named_blocking(&format!("{base}/up"), file, std::time::Duration::from_secs(20)).unwrap_err()
    };
    canceller.join().unwrap();
    assert_eq!(error, "cancelled");
}

/// A server that takes the whole file and sends its answer's head but not all of its body: the read
/// gives up at the upload's body limit, not when the request's time runs out, and with Cancel
/// pressed meanwhile is said as Cancel.
#[test]
fn an_upload_whose_answer_stalls_ends_at_the_body_limit() {
    let _turn = super::turn();
    let dir = Scratch::new("held-body");
    let path = dir.file("layer.fgb", &vec![7u8; 1 << 20]);
    let stalled = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"job_id\"".to_string();
    let (base, asked) = serve_holding(vec![stalled.clone()], true);
    let file = Body::File { field: "file", name: "layer.fgb", path: &path };
    let error = post_named_blocking(&format!("{base}/up"), file, std::time::Duration::from_secs(20)).unwrap_err();
    assert!(error.contains("receive body"), "{error}");
    assert!(asked.recv_timeout(WITHIN).unwrap().length > 1 << 20, "the server had the whole file");

    let (base, asked) = serve_holding(vec![stalled], true);
    let probe = Arc::new(Probe { total: AtomicU64::new(0), done: AtomicU64::new(0), after: u64::MAX, cancelled: AtomicBool::new(false) });
    let canceller = {
        let probe = probe.clone();
        std::thread::spawn(move || {
            // The server has the whole file and has sent the answer's head, so the upload is
            // reading its body.
            assert!(asked.recv_timeout(WITHIN).is_ok());
            probe.cancelled.store(true, Ordering::Relaxed);
        })
    };
    let error = {
        let _installed = rustgis_data::progress::install(Some(probe.clone()));
        let file = Body::File { field: "file", name: "layer.fgb", path: &path };
        post_named_blocking(&format!("{base}/up"), file, std::time::Duration::from_secs(20)).unwrap_err()
    };
    canceller.join().unwrap();
    assert_eq!(error, "cancelled");
}

/// A login goes only with requests to its connection's origin; a redirect is answered as a
/// refusal, never followed; a refusal keeps the start of what the server said.
#[test]
fn a_login_goes_only_to_its_origin_and_a_redirect_isnt_followed() {
    use crate::logins::{self, Method};
    let _turn = super::turn();
    let (other, other_asked) = serve_one(ok("{}"));
    let (base, base_asked) = serve(vec![
        format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: {other}/api/ingest/manifest/apply\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        ok("{}"),
    ]);
    let binding = logins::activate(&base, "upload/geolens", Method::Header("X-Api-Key".into()), "publish-key-secret", true).unwrap();
    let url = logins::bind(&binding, &format!("{base}/api/ingest/manifest/apply")).unwrap();
    let error = post_named_blocking(&url, Body::Json("{}"), WITHIN).unwrap_err();
    assert!(error.starts_with("http status: 307"), "{error}");
    assert!(!error.contains("publish-key-secret"), "{error}");
    let asked = base_asked.recv_timeout(WITHIN).unwrap();
    assert!(asked.head.to_ascii_lowercase().contains("\r\nx-api-key: publish-key-secret"), "{}", asked.head);
    assert!(other_asked.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "the redirect was followed");
    // Lets the redirect's target, which waits for a request, end.
    drop(std::net::TcpStream::connect(other.trim_start_matches("http://")));

    // Another origin's address never carries the login: binding it is refused.
    assert!(logins::bind(&binding, &format!("{other}/api/ingest/upload")).is_err());
    // An unbound address at the login's origin goes without it.
    post_named_blocking(&format!("{base}/api/capabilities"), Body::Json("{}"), WITHIN).unwrap();
    let unbound = base_asked.recv_timeout(WITHIN).unwrap();
    assert!(unbound.head.starts_with("POST /api/capabilities "), "{}", unbound.head);
    assert!(!unbound.head.to_ascii_lowercase().contains("x-api-key"), "{}", unbound.head);
    assert!(logins::deactivate(&binding));

    let detail = r#"{"detail": "Upload refused: the file is larger than this server takes"}"#;
    let (refusing, _) = serve_one(format!(
        "HTTP/1.1 413 Content Too Large\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{detail}",
        detail.len()
    ));
    let error = post_named_blocking(&format!("{refusing}/api/ingest/upload"), Body::Json("{}"), WITHIN).unwrap_err();
    assert!(error.starts_with("http status: 413: "), "{error}");
    assert!(error.contains("Upload refused: the file is larger than this server takes"), "{error}");
}

/// An `Interrupted` file read is retried so the upload delivers every byte with the right digest;
/// any other file read error stops the upload with its own uncoded reason (#4972).
#[test]
fn upload_retries_interrupted_reads_and_stops_on_file_read_error() {
    struct Scripted {
        data: &'static [u8],
        pos: usize,
        interrupted_once: bool,
        fail_with: Option<&'static str>,
    }
    impl Read for Scripted {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.interrupted_once {
                self.interrupted_once = false;
                return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
            }
            if let Some(msg) = self.fail_with {
                return Err(std::io::Error::other(msg));
            }
            let rest = &self.data[self.pos..];
            let n = rest.len().min(buf.len());
            buf[..n].copy_from_slice(&rest[..n]);
            self.pos += n;
            Ok(n)
        }
    }

    let content = b"geospatial upload bytes";
    let (head, tail) = native::multipart_frame("rustgis-b", "file", "a.fgb");
    let expected_whole = [head.clone(), content.to_vec(), tail.clone()].concat();
    let mut upload = native::Upload::new(
        head.clone(),
        Scripted { data: content, pos: 0, interrupted_once: true, fail_with: None },
        content.len() as u64,
        tail.clone(),
    );
    let mut out = Vec::new();
    upload.read_to_end(&mut out).unwrap();
    assert_eq!(out, expected_whole);
    assert_eq!(upload.stopped(), None);
    assert_eq!(upload.digest(), <[u8; 32]>::from(sha2::Sha256::digest(content)));

    let mut failing = native::Upload::new(
        head,
        Scripted { data: content, pos: 0, interrupted_once: false, fail_with: Some("disk I/O failed") },
        content.len() as u64,
        tail,
    );
    let mut sink = Vec::new();
    let err = failing.read_to_end(&mut sink).unwrap_err();
    assert!(err.to_string().contains("the file couldn't be read while it was sent: disk I/O failed"), "{err}");
    let stopped = failing.stopped().expect("stopped reason recorded");
    assert_eq!(stopped, "the file couldn't be read while it was sent: disk I/O failed");
    assert_eq!(rustgis_data::error::ErrorCode::from_message(stopped), None);
}

/// On Unix a folder opens as a file and fails when read: the upload reports the local file read
/// failure without a network error code (#4972).
#[cfg(unix)]
#[test]
fn a_file_that_cant_be_read_stops_the_upload_uncoded() {
    let _turn = super::turn();
    let dir = Scratch::new("unreadable");
    let (base, _asked) = serve_one(ok("{}"));
    let error = post_named_blocking(&format!("{base}/up"), Body::File { field: "file", name: "folder", path: &dir.0 }, WITHIN).unwrap_err();
    assert!(error.starts_with("the file couldn't be read while it was sent: "), "{error}");
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), None, "{error}");
}
