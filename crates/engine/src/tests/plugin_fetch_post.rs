//! `host.fetch`'s POST: a request body of one of a few content types, never answered from the
//! cache but by the command run that sent it (#3885).

use super::*;

use crate::cmd::plugins::fetch::{MAX_BODY, MAX_BYTES};

/// One request the test server got: its method, path, `Content-Type`, `Accept` and body.
#[derive(Clone, Debug)]
struct Got {
    method: String,
    path: String,
    content_type: String,
    accept: String,
    body: String,
}

type Log = std::sync::Arc<std::sync::Mutex<Vec<Got>>>;

/// A server on this computer recording each request: `/echo` answers a JSON document naming the
/// request it got and how many came before, `/moved` redirects to `/echo` (302), `/fails` answers
/// 500 and `/big` a 3 MB JSON document.
fn serve_posts() -> (String, Log) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Log = Log::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            // The head, then the body its `Content-Length` announces, however they arrive.
            let (mut req, mut buf) = (Vec::new(), [0u8; 4096]);
            let mut body_at = None;
            loop {
                if body_at.is_none() {
                    body_at = req.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4);
                }
                let head = String::from_utf8_lossy(req.get(..body_at.unwrap_or(0)).unwrap_or_default()).to_string();
                let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ")?.trim().parse().ok());
                if body_at.is_some_and(|at| req.len() >= at + len.unwrap_or(0)) || req.len() > 4 << 20 {
                    break;
                }
                match s.read(&mut buf) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Ok(0) | Err(_) => break,
                    Ok(n) => req.extend_from_slice(buf.get(..n).unwrap_or_default()),
                }
            }
            let at = body_at.unwrap_or(req.len());
            let head = String::from_utf8_lossy(req.get(..at).unwrap_or_default()).to_string();
            let header = |name: &str| {
                head.lines()
                    .find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
            };
            let mut words = head.split_whitespace();
            let got = Got {
                method: words.next().unwrap_or_default().to_string(),
                path: words.next().unwrap_or("/").to_string(),
                content_type: header("content-type").unwrap_or_default(),
                accept: header("accept").unwrap_or_default(),
                body: String::from_utf8_lossy(req.get(at..).unwrap_or_default()).to_string(),
            };
            let before = {
                let mut l = log.lock().unwrap();
                l.push(got.clone());
                l.len() - 1
            };
            let (status, extra, body) = match got.path.as_str() {
                "/echo" => ("200 OK", "", json!({"before": before, "got": got.body, "type": got.content_type}).to_string()),
                "/moved" => ("302 Found", "Location: /echo\r\n", String::new()),
                "/fails" => ("500 Internal Server Error", "", "no".to_string()),
                "/big" => ("200 OK", "", format!("{{\"v\":\"{}\"}}", "x".repeat(3_000_000))),
                _ => ("404 Not Found", "", "no".to_string()),
            };
            let _ = write!(s, "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    (format!("http://{addr}"), seen)
}

/// A POST sends its body as its content type and answers like a GET, `json` parsed; each one is
/// sent, never answered from the cache; a redirect, an error status or a larger answer than the
/// fetch's limit is refused, and its error isn't kept either.
#[test]
fn plugins_fetch_post_request_bodies() {
    let mut s = world();
    plugin("eng-fetch-post", &["network"]);
    let (base, seen) = serve_posts();
    fetch_mode(true, true);
    let url = format!("{base}/echo");
    let post = json!({"url": url, "method": "POST", "body": "{\"q\":1}"});
    let a = forward(&mut s, "eng-fetch-post", "host.fetch", post.clone()).unwrap();
    assert_eq!(a["json"], json!({"before": 0, "got": "{\"q\":1}", "type": "application/json"}));
    assert_eq!(a["url"], url.as_str());
    let again = forward(&mut s, "eng-fetch-post", "host.fetch", post).unwrap();
    assert_eq!(again["json"]["before"], 1, "sent again, not answered from the cache");
    let xml = "<wps:Execute service=\"WPS\"/>";
    let x = forward(&mut s, "eng-fetch-post", "host.fetch", json!({"url": url, "method": "POST", "body": xml, "contentType": "text/xml"}))
        .unwrap();
    assert_eq!(x["json"]["type"], "text/xml");
    let form = json!({"url": url, "method": "POST", "body": "a=1&b=2", "contentType": "application/x-www-form-urlencoded", "json": false});
    let f = forward(&mut s, "eng-fetch-post", "host.fetch", form).unwrap();
    assert!(f.get("json").is_none() && f["text"].as_str().unwrap().contains("a=1&b=2"), "{f}");
    let b =
        forward(&mut s, "eng-fetch-post", "host.fetch", json!({"url": url, "method": "POST", "body": "", "encoding": "base64"})).unwrap();
    assert!(b["bytes"].as_str().is_some_and(|b| !b.is_empty()) && b.get("text").is_none(), "{b}");
    // An explicit GET is the GET it always was.
    let get = forward(&mut s, "eng-fetch-post", "host.fetch", json!({"url": url, "method": "GET"})).unwrap();
    assert_eq!(get["json"]["got"], "");
    {
        let got = seen.lock().unwrap();
        let shown: Vec<(&str, &str, &str, &str)> =
            got.iter().map(|g| (g.method.as_str(), g.content_type.as_str(), g.accept.as_str(), g.body.as_str())).collect();
        assert_eq!(
            shown,
            [
                ("POST", "application/json", "application/json", "{\"q\":1}"),
                ("POST", "application/json", "application/json", "{\"q\":1}"),
                ("POST", "text/xml", "*/*", xml),
                ("POST", "application/x-www-form-urlencoded", "*/*", "a=1&b=2"),
                ("POST", "application/json", "application/json", ""),
                ("GET", "", "*/*", ""),
            ]
        );
    }

    // A redirect isn't followed: the body never reaches where it points.
    let e = forward(&mut s, "eng-fetch-post", "host.fetch", json!({"url": format!("{base}/moved"), "method": "POST", "body": "{}"}))
        .unwrap_err();
    assert!(e.contains("302") && e.matches("/moved").count() == 1 && !e.contains("rustgis-"), "{e}");
    // An error isn't kept: each POST is sent.
    for _ in 0..2 {
        let e = forward(&mut s, "eng-fetch-post", "host.fetch", json!({"url": format!("{base}/fails"), "method": "POST", "body": "{}"}))
            .unwrap_err();
        assert!(e.contains("500"), "{e}");
    }
    let paths: Vec<String> = seen.lock().unwrap().iter().skip(6).map(|g| g.path.clone()).collect();
    assert_eq!(paths, ["/moved", "/fails", "/fails"]);

    // The fetch's limit holds for the answer, and `maxBytes` raises it.
    let big = json!({"url": format!("{base}/big"), "method": "POST", "body": "{}"});
    let e = forward(&mut s, "eng-fetch-post", "host.fetch", big.clone()).unwrap_err();
    assert!(e.contains(&format!("larger than {MAX_BYTES} bytes: maxBytes raises it")), "{e}");
    let mut larger = big;
    larger["maxBytes"] = json!(4_000_000);
    let l = forward(&mut s, "eng-fetch-post", "host.fetch", larger).unwrap();
    assert_eq!(l["json"]["v"].as_str().map(str::len), Some(3_000_000));
    fetch_mode(false, true);
    rustgis_plugins::unload("eng-fetch-post");
}

/// A POST's parameters out of bounds or of the wrong type are errors, before anything is sent.
#[test]
fn plugins_fetch_post_parameters_are_refused() {
    let mut s = world();
    plugin("eng-fetch-post-junk", &["network"]);
    let (base, seen) = serve_posts();
    fetch_mode(true, true);
    let types = "contentType must be one of application/json, application/xml, text/xml, application/x-www-form-urlencoded";
    for (junk, why) in [
        (json!({"method": "PUT", "body": "{}"}), "method must be \"GET\" or \"POST\""),
        (json!({"method": "post", "body": "{}"}), "method must be"),
        (json!({"method": null}), "method must be"),
        (json!({"body": "{}"}), "body and contentType are for a POST: give them with method \"POST\""),
        (json!({"method": "GET", "contentType": "text/xml"}), "body and contentType are for a POST"),
        (json!({"method": "POST"}), "a POST needs body: the request it sends, as a string"),
        (json!({"method": "POST", "body": {"q": 1}}), "a POST needs body"),
        (json!({"method": "POST", "body": "x".repeat(MAX_BODY + 1)}), "body is 1048577 bytes, more than a POST's 1048576"),
        (json!({"method": "POST", "body": "{}", "contentType": "text/plain"}), types),
        (json!({"method": "POST", "body": "{}", "contentType": "Application/JSON"}), types),
        (json!({"method": "POST", "body": "{}", "contentType": null}), types),
        (json!({"method": "POST", "body": "{}", "range": [0, 9]}), "range and tail are for a GET: a POST's answer is read whole"),
        (json!({"method": "POST", "body": "{}", "tail": 9}), "range and tail are for a GET"),
        (
            json!({"method": "POST", "body": "<a/>", "content_type": "application/xml"}),
            "a POST takes url, json, maxBytes, encoding, method, body, contentType, wait; not content_type",
        ),
        (json!({"method": "POST", "body": "{}", "headers": {"X": "1"}}), "not headers"),
    ] {
        let mut p = junk.clone();
        p["url"] = json!(format!("{base}/echo"));
        let e = forward(&mut s, "eng-fetch-post-junk", "host.fetch", p).unwrap_err();
        assert!(e.contains(why), "{junk}: {e}");
    }
    // Only the internet: this computer, as any address a plugin gives, is refused.
    fetch_mode(false, true);
    let e = forward(&mut s, "eng-fetch-post-junk", "host.fetch", json!({"url": format!("{base}/echo"), "method": "POST", "body": "{}"}))
        .unwrap_err();
    assert!(e.contains("plugins fetch only from the internet"), "{e}");
    fetch_mode(true, true);
    assert!(seen.lock().unwrap().is_empty(), "nothing sent");
    // A body of the most bytes allowed is sent.
    let full = json!({"url": format!("{base}/echo"), "method": "POST", "body": "x".repeat(MAX_BODY), "json": false});
    forward(&mut s, "eng-fetch-post-junk", "host.fetch", full).unwrap();
    assert_eq!(seen.lock().unwrap().first().map(|g| g.body.len()), Some(MAX_BODY));
    fetch_mode(false, true);
    rustgis_plugins::unload("eng-fetch-post-junk");
}

/// In the browser a POST answers pending, is sent off the frame once, and the command's next run
/// gets its answer without sending it again; the same POST run again afresh is sent again.
#[test]
fn plugins_fetch_post_in_the_browser() {
    let mut s = world();
    plugin("eng-fetch-post-web", &["network"]);
    let (base, seen) = serve_posts();
    fetch_mode(true, false);
    let url = format!("{base}/echo");
    let post = json!({"url": url, "method": "POST", "body": "{\"q\":2}"});
    for sent in 1..=2 {
        let r = forward(&mut s, "eng-fetch-post-web", "host.fetch", post.clone()).unwrap();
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
        assert_eq!(answer["json"], json!({"before": sent - 1, "got": "{\"q\":2}", "type": "application/json"}));
        assert_eq!(seen.lock().unwrap().len(), sent, "sent once for each command run");
    }
    fetch_mode(false, true);
    rustgis_plugins::unload("eng-fetch-post-web");
}
