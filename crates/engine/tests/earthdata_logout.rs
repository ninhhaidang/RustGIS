//! Forgetting the Earthdata Login token, or signing in with another, forgets what was read with
//! the sign-in before: the cache keeps answers by address, and an answer read with one account
//! would otherwise still be served after it is gone.
//!
//! Its own test binary: it replaces the process's fetcher and empties the shared cache.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rustgis_engine::render::rustgis_tiles::cache::{self, State, Want};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// A file on an Earthdata data host, which the token goes to, and a document elsewhere.
const DATA: &str = "https://data.lpdaac.earthdatacloud.nasa.gov/lp-prod-protected/granule/meta.json";
const ELSEWHERE: &str = "https://tiles.example.org/style.json";

/// The cache, its fetcher and the sign-ins are the process's: the tests take turns.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> std::sync::MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Waits for the reads under way to land.
fn settle() {
    let start = Instant::now();
    while cache::in_flight() > 0 && start.elapsed() < Duration::from_secs(30) {
        cache::wait(Duration::from_millis(50));
    }
    assert_eq!(cache::in_flight(), 0);
}

/// Asks the cache for `url` until it settles.
fn read(url: &str) -> State {
    let start = Instant::now();
    loop {
        match cache::get(url, Want::Json) {
            State::Pending if start.elapsed() < Duration::from_secs(30) => std::thread::sleep(Duration::from_millis(2)), // test-wait: legacy polling for the Earthdata response
            other => return other,
        }
    }
}

#[test]
fn earthdata_logout_forgets_what_was_read_with_the_token() {
    let _turn = turn();
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = asked.clone();
    cache::set_fetcher(move |url, done| {
        seen.lock().unwrap_or_else(|e| e.into_inner()).push(url);
        done(Ok(br#"{"granule": "read with the token"}"#.to_vec()))
    });
    let mut s = Session::new(Project::default());
    let fetched = || asked.lock().unwrap_or_else(|e| e.into_inner()).len();

    // A token kept until the logout, and one forgotten on expiry before it (its JWT says it
    // expired in 1970): what either read goes at the logout.
    // An unsigned placeholder with an explicit expiry claim, never a usable credential.
    let expired = format!("unsigned.{}.unsigned", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"exp":0}"#));
    for (round, token) in ["placeholder", expired.as_str()].into_iter().enumerate() {
        let status = s.run("earthdata.login", &json!({"token": token})).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(status["token"], Value::Bool(true));
        // Addresses of the round's own, so nothing read before it answers from the cache.
        let (data, elsewhere) = (format!("{DATA}?round={round}"), format!("{ELSEWHERE}?round={round}"));
        for url in [&data, &elsewhere] {
            assert!(matches!(read(url), State::Ready(_)), "{url}");
            assert!(cache::peek(url).is_some(), "{url}");
        }
        assert_eq!(fetched(), 2 + 3 * round);
        if round == 1 {
            let status = s.run("earthdata.status", &Value::Null).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!((&status["token"], &status["expired"]), (&Value::Bool(false), &Value::Bool(true)));
        }

        let status = s.run("earthdata.logout", &Value::Null).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(status["token"], Value::Bool(false));
        // Gone with the token: asked for again, they are fetched again.
        for url in [&data, &elsewhere] {
            assert!(cache::peek(url).is_none(), "{token}: {url} was kept after the logout");
        }
        assert!(matches!(read(&data), State::Ready(_)));
        assert_eq!(fetched(), 3 + 3 * round);
    }
    cache::clear_fetcher();
}

#[test]
fn another_earthdata_token_forgets_what_the_one_before_read() {
    let _turn = turn();
    cache::set_fetcher(|_, done| done(Ok(br#"{"granule": "read with a token"}"#.to_vec())));
    let mut s = Session::new(Project::default());
    let login = |s: &mut Session, token: &str| {
        s.run("earthdata.login", &json!({"token": token})).unwrap_or_else(|e| panic!("{e}"));
    };
    let url = format!("{DATA}?account=first");
    login(&mut s, "first-placeholder");
    assert!(matches!(read(&url), State::Ready(_)), "{url}");
    login(&mut s, "first-placeholder");
    assert!(cache::peek(&url).is_some(), "the same token emptied the cache");
    login(&mut s, "second-placeholder");
    assert!(cache::peek(&url).is_none(), "what the first token read was kept");
    s.run("earthdata.logout", &Value::Null).unwrap_or_else(|e| panic!("{e}"));
    cache::clear_fetcher();
}

#[test]
fn a_read_under_way_at_a_new_sign_in_is_not_kept() {
    const SERVICES: &str = "https://gis.example.org/server/rest/services";
    let _turn = turn();
    let (held, answers) = std::sync::mpsc::channel();
    cache::set_fetcher(move |_, done| {
        let _ = held.send(done);
    });
    let mut s = Session::new(Project::default());
    for (command, params, url) in [
        ("arcgis.token", json!({"url": SERVICES}), format!("{SERVICES}/under-way?f=json")),
        ("earthdata.login", json!({}), format!("{DATA}?under-way")),
    ] {
        let sign_in = |s: &mut Session, token: &str| {
            let mut p = params.clone();
            p["token"] = json!(token);
            s.run(command, &p).unwrap_or_else(|e| panic!("{command}: {e}"));
        };
        sign_in(&mut s, "first-placeholder");
        assert!(matches!(cache::get(&url, Want::Json), State::Pending), "{url}");
        let answer = answers.recv_timeout(Duration::from_secs(30)).unwrap_or_else(|e| panic!("{url}: {e}"));
        sign_in(&mut s, "second-placeholder");
        answer(Ok(br#"{"read": "with the first"}"#.to_vec()));
        settle();
        assert!(cache::peek(&url).is_none(), "{command}: the first sign-in's late answer was kept");
    }
    for command in ["arcgis.signOut", "earthdata.logout"] {
        s.run(command, &Value::Null).unwrap_or_else(|e| panic!("{e}"));
    }
    cache::clear_fetcher();
}
