//! A service's page refused by a busy server that says when to come back, where the command's own
//! wait or the window's thread counts. The rest is in `tests/engine_part2/service_waits.rs`.

use std::time::{Duration, Instant};

use rustgis_data::loss::LossCode;
use serde_json::json;

use super::TEST_WAIT;
use crate::Session;
use busy_server::{counts, serve};

#[path = "../../../../tests/support/busy_server.rs"]
mod busy_server;

/// Adds the service at `url` as layer `a`, and gives how many features it has.
fn add(s: &mut Session, url: &str) -> Result<usize, String> {
    s.run("layer.addUrl", &json!({"url": url, "name": "a", "service": true}))?;
    Ok(s.map().layer_by_name("a").map_or(0, |l| l.dataset.features.len()))
}

/// The layer's losses, as said.
fn losses(s: &Session) -> Vec<(String, LossCode)> {
    s.notices_since(0).iter().filter_map(|n| n.loss().map(|code| (n.text.clone(), code))).collect()
}

/// What was read is kept, with the notice, when the page is refused again, when the server names
/// too long a wait, when the wait doesn't fit in the command's own, and on the window's thread,
/// which never waits.
#[test]
fn a_page_still_refused_or_not_worth_the_wait_keeps_what_was_read() {
    for (case, wait, second, command, window, tries) in [
        ("refused again", "1", "429 Too Many Requests", None, false, 2),
        ("too long a wait", "31", "", None, false, 1),
        ("past the command's wait", "20", "", Some(10), false, 1),
        ("on the window's thread", "1", "", None, true, 1),
    ] {
        let (url, asked) =
            serve(move |page, before| (page == 1).then_some((if before == 0 { "429 Too Many Requests" } else { second }, wait)));
        let mut s = Session::new(crate::Project::default());
        s.on_window_thread = window;
        TEST_WAIT.with(|w| w.set(command.map(Duration::from_secs)));
        let started = Instant::now();
        let added = add(&mut s, &url);
        TEST_WAIT.with(|w| w.set(None));
        assert_eq!(added, Ok(1), "{case}");
        assert_eq!(counts(&asked), [1, tries, 0], "{case}");
        let text = format!("a: the page after feature 1 couldn't be read (http status: 429 (retry after {wait} s)); the rest aren't read");
        assert_eq!(losses(&s), [(text, LossCode::DroppedFeature)], "{case}");
        assert!(started.elapsed() < Duration::from_secs(10), "{case}: {:?}", started.elapsed());
    }
}

/// A command that waited for a busy server and then runs out of its own wait keeps what was read,
/// with the notice, as one that stopped at the refusal did: at the page asked for again, and at a
/// later one.
#[test]
fn a_command_that_waited_keeps_what_was_read_when_its_time_runs_out() {
    for refused in [0, 1] {
        let (url, asked) = serve(move |page, before| match (page, before) {
            (page, 0) if page == refused => Some(("429 Too Many Requests", "1")),
            (1, _) => Some(("", "")),
            _ => None,
        });
        let mut s = Session::new(crate::Project::default());
        TEST_WAIT.with(|w| w.set(Some(Duration::from_secs(3))));
        let added = add(&mut s, &url);
        TEST_WAIT.with(|w| w.set(None));
        assert_eq!(added, Ok(1), "page {refused} refused");
        assert_eq!(counts(&asked)[refused], 2, "page {refused} refused");
        let losses = losses(&s);
        assert!(
            matches!(&losses[..], [(text, LossCode::DroppedFeature)] if text.starts_with("a: the page after feature 1 couldn't be read (") && text.contains("time")),
            "page {refused} refused: {losses:?}"
        );
    }
}

/// A page whose server sends it on to another origin, which is busy: the second try starts at the
/// page's own address again, and the login goes there only, never to the host it was sent on to.
#[test]
fn asking_again_past_a_redirect_sends_the_login_to_its_own_origin_only() {
    use crate::render::rustgis_tiles::logins;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Arc, Mutex};

    const KEY: &str = "synthetic-wait-key";
    // Serves `answer` by the page asked for and how often it was; gives its address and whether each
    // request carried the key.
    fn origin(answer: impl Fn(&str, usize) -> String + Send + 'static) -> (String, Arc<Mutex<Vec<(String, bool)>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let log = asked.clone();
        let run = move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let head: Vec<String> = BufReader::new(&stream).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let target = head.first().and_then(|l| l.split_whitespace().nth(1)).unwrap_or_default().to_string();
                let mut log = log.lock().unwrap();
                let before = log.iter().filter(|(t, _)| *t == target).count();
                log.push((target.clone(), head.iter().any(|l| l.contains(KEY))));
                let _ = stream.write_all(answer(&target, before).as_bytes());
            }
        };
        std::thread::Builder::new().spawn(run).unwrap();
        (root, asked)
    }
    fn page(n: usize, next: Option<&str>) -> String {
        let links: Vec<_> = next.map(|href| json!({"rel": "next", "href": href})).into_iter().collect();
        let body = json!({"type": "FeatureCollection", "links": links, "features": [
            {"type": "Feature", "id": n, "geometry": {"type": "Point", "coordinates": [n, 0]}, "properties": {"n": n}}]})
        .to_string();
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    let (other, at_other) = origin(|_, before| match before {
        0 => "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
        _ => page(1, None),
    });
    let (own, at_own) = origin(move |target, _| match target.contains("page=1") {
        true => format!("HTTP/1.1 302 Found\r\nLocation: {other}/moved\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        false => page(0, Some("?page=1")),
    });
    let binding = logins::activate(&own, "synthetic-wait", logins::Method::Header("X-Key".into()), KEY, true).unwrap();
    let url = logins::bind(&binding, &format!("{own}/collections/a/items")).unwrap();
    let mut s = Session::new(crate::Project::default());
    let read = super::download_layer(&mut s, "a", &url, 1 << 20, false, false);
    assert!(logins::deactivate(&binding));
    let Ok((super::Downloaded::Bytes(bytes), _)) = read else { panic!("{:?}", read.err()) };
    let joined: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(joined["features"].as_array().map(Vec::len), Some(2), "{joined}");
    let first = "/collections/a/items".to_string();
    let second = format!("{first}?page=1");
    assert_eq!(*at_own.lock().unwrap(), [(first, true), (second.clone(), true), (second, true)]);
    assert_eq!(*at_other.lock().unwrap(), [("/moved".to_string(), false), ("/moved".to_string(), false)]);
}
