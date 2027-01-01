//! Shared, test-only: an OGC API Features server of three pages of one feature, which refuses the
//! pages it is told to, as a busy server does.
#![cfg(test)]

use std::io::{Read, Write};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

use serde_json::json;

/// Serves the three pages. `refusal` gives the answer's status line and `Retry-After` for a page
/// and how often it was asked for before; an empty status never answers. With the address, how
/// often each page was asked for. Its thread serves until the test process ends.
pub fn serve(refusal: impl Fn(usize, usize) -> Option<(&'static str, &'static str)> + Send + 'static) -> (String, Arc<[AtomicUsize; 3]>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let root = format!("http://{}/collections/a/items", listener.local_addr().unwrap());
    let (asked, base) = (Arc::new([const { AtomicUsize::new(0) }; 3]), root.clone());
    let hits = asked.clone();
    let run = move || {
        let mut unanswered = Vec::new();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // All of the request's head, which may come in more than one read.
            let mut head = Vec::new();
            let mut buf = [0u8; 4096];
            while !head.ends_with(b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                head.extend_from_slice(&buf[..n]);
            }
            let head = String::from_utf8_lossy(&head).to_string();
            let target = head.split_whitespace().nth(1).unwrap_or_default();
            let page = target.split_once("page=").and_then(|(_, n)| n.parse::<usize>().ok()).unwrap_or(0);
            let before = hits[page].fetch_add(1, SeqCst);
            let answer = match refusal(page, before) {
                Some(("", _)) => {
                    unanswered.push(stream);
                    continue;
                }
                Some((status, wait)) => {
                    format!("HTTP/1.1 {status}\r\nRetry-After: {wait}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                }
                None => {
                    let next = (page < 2).then(|| json!({"rel": "next", "href": format!("{base}?page={}", page + 1)}));
                    let body = json!({"type": "FeatureCollection", "links": next.into_iter().collect::<Vec<_>>(), "features": [
                        {"type": "Feature", "id": page, "geometry": {"type": "Point", "coordinates": [page, 0]}, "properties": {"n": page}}]})
                    .to_string();
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                }
            };
            let _ = stream.write_all(answer.as_bytes());
        }
    };
    std::thread::Builder::new().spawn(run).unwrap();
    (root, asked)
}

pub fn counts(asked: &[AtomicUsize; 3]) -> [usize; 3] {
    [0, 1, 2].map(|page| asked[page].load(SeqCst))
}
