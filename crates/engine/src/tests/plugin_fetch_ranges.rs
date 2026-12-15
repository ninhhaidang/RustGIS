//! `host.fetch`'s larger limit asked for per call, byte ranges and base64 answers (#3885).

use super::*;

use crate::cmd::plugins::fetch::{MAX_ASKED, MAX_BYTES};

/// The octets of the test file: each its place modulo 251, so a range shows where it was cut.
fn octets(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

const FILE: usize = 4096;

/// A server on this computer: `/file` and `/utf8` ("aé") answer `Range` headers (206,
/// `Content-Range`), `/first` answers the last octets with the first ones and `/long` adds 64
/// octets to what it names, `/ignores` answers every request whole (200), `/small` is 50 octets whole,
/// `/json3` a 3 MB JSON document and `/huge` one octet past [`MAX_ASKED`]. Each request's `Range`
/// header (or `-` without one) is recorded.
fn serve_ranges() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            // The whole head, however the request arrives: a `Range` header in a later packet counts.
            let (mut head, mut buf) = (Vec::new(), [0u8; 1024]);
            while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 * 1024 {
                match s.read(&mut buf) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(buf.get(..n).unwrap_or_default()),
                }
            }
            let req = String::from_utf8_lossy(&head).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
            let range = req.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string));
            log.lock().unwrap().push(range.clone().unwrap_or_else(|| "-".into()));
            let whole = |body: Vec<u8>| ("200 OK", String::new(), body);
            let (status, extra, body) = match path.as_str() {
                "/file" | "/utf8" | "/first" | "/long" => {
                    let file = if path == "/utf8" { "aé".as_bytes().to_vec() } else { octets(FILE) };
                    let len = file.len();
                    let span = range.as_deref().and_then(|r| match r.split_once('-')? {
                        ("", n) if path == "/first" => Some((0, n.parse::<usize>().ok()?.min(len) - 1)),
                        ("", n) => Some((len - n.parse::<usize>().ok()?.min(len), len - 1)),
                        (a, b) => Some((a.parse().ok()?, b.parse::<usize>().ok()?.min(len - 1))),
                    });
                    match span {
                        Some((a, b)) => (
                            "206 Partial Content",
                            format!("Content-Range: bytes {a}-{b}/{len}\r\n"),
                            [file.get(a..=b).unwrap_or_default(), if path == "/long" { &[b'X'; 64] } else { &[] }].concat(),
                        ),
                        None => whole(file),
                    }
                }
                "/ignores" => whole(octets(FILE)),
                "/small" => whole(octets(50)),
                "/json3" => whole(format!("{{\"v\":\"{}\"}}", "x".repeat(3_000_000)).into_bytes()),
                "/huge" => whole(vec![b'x'; MAX_ASKED + 1]),
                _ => ("404 Not Found", String::new(), b"no".to_vec()),
            };
            let _ = write!(s, "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(&body);
        }
    });
    (format!("http://{addr}"), seen)
}

fn decoded(answer: &Value) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(answer["bytes"].as_str().unwrap()).unwrap()
}

/// `maxBytes` raises one fetch's limit up to [`MAX_ASKED`], and a larger answer is refused saying
/// what the plugin can do; a large answer isn't kept on the desktop.
#[test]
fn plugins_fetch_more_than_the_default_when_they_ask() {
    let mut s = world();
    plugin("eng-fetch-max", &["network"]);
    let (base, seen) = serve_ranges();
    fetch_mode(true, true);
    let url = format!("{base}/json3");
    let e = forward(&mut s, "eng-fetch-max", "host.fetch", json!({"url": url})).unwrap_err();
    assert!(e.contains(&format!("larger than {MAX_BYTES} bytes: maxBytes raises it, up to {MAX_ASKED}")), "{e}");
    for _ in 0..2 {
        let a = forward(&mut s, "eng-fetch-max", "host.fetch", json!({"url": url, "maxBytes": 4_000_000, "json": false})).unwrap();
        assert_eq!(a["text"].as_str().map(str::len), Some(3_000_008));
    }
    // Parsed for the call that wants it.
    let parsed = forward(&mut s, "eng-fetch-max", "host.fetch", json!({"url": url, "maxBytes": 4_000_000})).unwrap();
    assert_eq!(parsed["json"]["v"].as_str().map(str::len), Some(3_000_000));
    // Fetched four times: the refusal, then each large answer (not kept on the desktop).
    assert_eq!(seen.lock().unwrap().len(), 4);
    let e = forward(&mut s, "eng-fetch-max", "host.fetch", json!({"url": format!("{base}/huge"), "maxBytes": MAX_ASKED})).unwrap_err();
    assert!(e.contains(&format!("larger than {MAX_ASKED} bytes: {MAX_ASKED} bytes is the most a plugin's fetch may read")), "{e}");
    // A smaller limit than the default is the plugin's to set.
    let e = forward(&mut s, "eng-fetch-max", "host.fetch", json!({"url": format!("{base}/small"), "maxBytes": 10})).unwrap_err();
    assert!(e.contains("larger than 10 bytes: maxBytes raises it"), "{e}");
    fetch_mode(false, true);
    rustgis_plugins::unload("eng-fetch-max");
}

/// `range` and `tail` send a `Range` header and answer those octets; `encoding: "base64"` gives
/// them as `bytes`; each range is kept on its own; a server ignoring a range is refused unless its
/// whole file fits a range from the start.
#[test]
fn plugins_fetch_byte_ranges() {
    let mut s = world();
    plugin("eng-fetch-range", &["network"]);
    let (base, seen) = serve_ranges();
    fetch_mode(true, true);
    let file = octets(FILE);
    let url = format!("{base}/file");
    let a = forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": url, "range": [1000, 1009], "encoding": "base64"})).unwrap();
    assert_eq!(decoded(&a), file.get(1000..=1009).unwrap());
    assert_eq!(a["url"], url.as_str());
    assert!(a.get("text").is_none() && a.get("json").is_none(), "{a}");
    let b = forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": url, "range": [2000, 2009], "encoding": "base64"})).unwrap();
    assert_eq!(decoded(&b), file.get(2000..=2009).unwrap());
    let t = forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": url, "tail": 16, "encoding": "base64"})).unwrap();
    assert_eq!(decoded(&t), file.get(FILE - 16..).unwrap());
    // A range past the file's end answers what is there.
    let end = forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": url, "range": [4090, 5000], "encoding": "base64"})).unwrap();
    assert_eq!(decoded(&end), file.get(4090..).unwrap());
    assert_eq!(*seen.lock().unwrap(), ["1000-1009", "2000-2009", "-16", "4090-5000"]);
    // Asked again, each range answers from what was kept; the whole file is another fetch.
    let again = forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": url, "range": [1000, 1009], "encoding": "base64"})).unwrap();
    assert_eq!(again, a);
    assert_eq!(seen.lock().unwrap().len(), 4, "answered from the cache");
    let whole = forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": url, "encoding": "base64"})).unwrap();
    assert_eq!(decoded(&whole), file);
    assert_eq!(seen.lock().unwrap().last().map(String::as_str), Some("-"));

    // A range cut inside a UTF-8 character is an error as text, and its octets as base64.
    let utf8 = format!("{base}/utf8");
    let e = forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": utf8, "range": [0, 1]})).unwrap_err();
    assert!(e.contains("the answer isn't UTF-8 text"), "{e}");
    let cut = forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": utf8, "range": [0, 1], "encoding": "base64"})).unwrap();
    assert_eq!(cut["bytes"], "YcM=");
    // As text, a range answers `text` (and `json` when it is a JSON document).
    let text = forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": utf8, "range": [0, 2], "encoding": "text"})).unwrap();
    assert_eq!(text, json!({"url": utf8, "text": "aé"}));

    // A server answering the whole file to a range: refused unless it fits a range from the start.
    let ignores = format!("{base}/ignores?year=2024");
    for asked in
        [json!({"url": ignores, "range": [10, 19]}), json!({"url": ignores, "range": [0, 99]}), json!({"url": ignores, "tail": 16})]
    {
        let e = forward(&mut s, "eng-fetch-range", "host.fetch", asked.clone()).unwrap_err();
        assert!(e.contains(crate::render::rustgis_tiles::cache::NO_RANGES), "{asked}: {e}");
        // Named once, as the plugin gave it.
        assert!(e.matches("/ignores").count() == 1 && !e.contains("rustgis-"), "{asked}: {e}");
    }
    let small =
        forward(&mut s, "eng-fetch-range", "host.fetch", json!({"url": format!("{base}/small"), "range": [0, 99], "encoding": "base64"}))
            .unwrap();
    assert_eq!(decoded(&small), octets(50));
    fetch_mode(false, true);
    rustgis_plugins::unload("eng-fetch-range");
}

/// A server answering other octets than a plugin asked for, the file's first for its last or more
/// than the range, is an error naming them, never the plugin's answer (#4590).
#[test]
fn plugins_never_fetch_other_octets_than_they_asked_for() {
    let mut s = world();
    plugin("eng-fetch-other", &["network"]);
    let (base, _) = serve_ranges();
    fetch_mode(true, true);
    for (path, part, said) in [
        ("first", json!({"tail": 16}), "the server answered octets 0-15, not the last 16 asked for"),
        ("long", json!({"tail": 16}), "the server answered more octets than the last 16 asked for"),
        ("long", json!({"range": [1000, 1009]}), "the server answered more octets than the 1000-1009 asked for"),
    ] {
        let url = format!("{base}/{path}");
        let mut asked = part.clone();
        asked["url"] = json!(url);
        asked["encoding"] = json!("base64");
        let e = forward(&mut s, "eng-fetch-other", "host.fetch", asked).unwrap_err();
        assert_eq!(e, format!("Forward: {url}: {said}"), "{part}");
    }
    fetch_mode(false, true);
    rustgis_plugins::unload("eng-fetch-other");
}

/// Every new parameter out of bounds or of the wrong type is an error, before anything is fetched.
#[test]
fn plugins_fetch_parameters_are_refused_not_clamped() {
    let mut s = world();
    plugin("eng-fetch-junk", &["network"]);
    let (base, seen) = serve_ranges();
    fetch_mode(true, true);
    let url = format!("{base}/file");
    let max = MAX_ASKED as u64;
    for (junk, why) in [
        (json!({"maxBytes": 0}), "maxBytes must be a whole number of bytes from 1 to"),
        (json!({"maxBytes": -1}), "maxBytes must be"),
        (json!({"maxBytes": 1.5}), "maxBytes must be"),
        (json!({"maxBytes": "4000000"}), "maxBytes must be"),
        (json!({"maxBytes": null}), "maxBytes must be"),
        (json!({"maxBytes": max + 1}), "maxBytes must be"),
        (json!({"maxBytes": 1e20}), "maxBytes must be"),
        (json!({"range": [5, 4]}), "range [5, 4] ends before it starts"),
        (json!({"range": [1]}), "range must be [first, last]"),
        (json!({"range": [-1, 3]}), "range must be [first, last]"),
        (json!({"range": [0.5, 3]}), "range must be [first, last]"),
        (json!({"range": "0-9"}), "range must be [first, last]"),
        (json!({"range": null}), "range must be [first, last]"),
        (json!({"range": [0, u64::MAX]}), "is 18446744073709551615 bytes, more than this fetch's 2097152"),
        (json!({"range": [0, MAX_BYTES]}), "is 2097153 bytes, more than this fetch's 2097152: maxBytes raises it"),
        (json!({"tail": 0}), "tail must be a whole number of bytes from 1 to this fetch's 2097152"),
        (json!({"tail": -3}), "tail must be"),
        (json!({"tail": MAX_BYTES + 1}), "tail must be"),
        (json!({"range": [0, 9], "tail": 4}), "give range or tail, not both"),
        (json!({"encoding": "hex"}), "encoding must be \"text\" or \"base64\""),
        (json!({"encoding": null}), "encoding must be"),
        (json!({"encoding": "base64", "json": false}), "json is for text answers"),
    ] {
        let mut p = junk.clone();
        p["url"] = json!(url);
        let e = forward(&mut s, "eng-fetch-junk", "host.fetch", p).unwrap_err();
        assert!(e.contains(why), "{junk}: {e}");
    }
    assert!(seen.lock().unwrap().is_empty(), "nothing fetched");
    // The limit a fetch asks for bounds its range: a larger range is fine with a larger limit.
    let a = forward(
        &mut s,
        "eng-fetch-junk",
        "host.fetch",
        json!({"url": url, "range": [0, MAX_BYTES], "maxBytes": MAX_BYTES + 1, "encoding": "base64"}),
    )
    .unwrap();
    assert_eq!(decoded(&a), octets(FILE));
    fetch_mode(false, true);
    rustgis_plugins::unload("eng-fetch-junk");
}

/// In the browser a range with a larger limit is fetched off the frame and kept until the
/// command's next run reads it; the pending answer names the address, not what was asked of it.
#[test]
fn plugins_fetch_ranges_in_the_browser() {
    let mut s = world();
    plugin("eng-fetch-range-web", &["network"]);
    let (base, _) = serve_ranges();
    fetch_mode(true, false);
    let url = format!("{base}/file");
    let asked = json!({"url": url, "range": [100, 109], "maxBytes": MAX_BYTES + 1, "encoding": "base64"});
    let r = forward(&mut s, "eng-fetch-range-web", "host.fetch", asked).unwrap();
    assert_eq!(r["pending"], true);
    assert_eq!(r["fetching"], json!([url]));
    let t0 = std::time::Instant::now();
    let ran = loop {
        let ran = s.poll_plugin_retries();
        if !ran.is_empty() || t0.elapsed() > std::time::Duration::from_secs(10) {
            break ran;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: polling for the resumed plugin command
    };
    assert_eq!(ran.len(), 1);
    let answer = ran.first().unwrap().1.as_ref().unwrap();
    assert_eq!(decoded(answer), octets(FILE).get(100..=109).unwrap());
    fetch_mode(false, true);
    rustgis_plugins::unload("eng-fetch-range-web");
}

/// In the desktop app (downloads left to the app) a fetch over the default limit doesn't hold the
/// window: it answers pending, is made off the frame, and the command runs again with it. One
/// within the default still waits for its answer, as before.
#[test]
fn plugins_fetch_large_documents_off_the_frame_in_the_desktop_app() {
    let mut s = world();
    s.leave_downloads = true;
    plugin("eng-fetch-app", &["network"]);
    let (base, seen) = serve_ranges();
    fetch_mode(true, true);
    let small = forward(&mut s, "eng-fetch-app", "host.fetch", json!({"url": format!("{base}/small"), "encoding": "base64"})).unwrap();
    assert_eq!(decoded(&small), octets(50), "waited for");
    let url = format!("{base}/json3");
    let r = forward(&mut s, "eng-fetch-app", "host.fetch", json!({"url": url, "maxBytes": 4_000_000})).unwrap();
    assert_eq!(r["pending"], true, "{r}");
    assert_eq!(r["fetching"], json!([url]));
    let t0 = std::time::Instant::now();
    let ran = loop {
        let ran = s.poll_plugin_retries();
        if !ran.is_empty() || t0.elapsed() > std::time::Duration::from_secs(10) {
            break ran;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: polling for the resumed plugin command
    };
    assert_eq!(ran.len(), 1);
    let answer = ran.first().unwrap().1.as_ref().unwrap();
    assert_eq!(answer["json"]["v"].as_str().map(str::len), Some(3_000_000));
    assert_eq!(seen.lock().unwrap().len(), 2, "each fetched once");
    fetch_mode(false, true);
    rustgis_plugins::unload("eng-fetch-app");
}
