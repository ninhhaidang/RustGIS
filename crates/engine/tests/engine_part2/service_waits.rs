//! A service's page refused by a busy server that says when to come back.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use std::time::{Duration, Instant};

use rustgis_engine::{Project, Session, data::loss::LossCode};
use serde_json::json;

use crate::{
    busy_server::{counts, serve},
    common::new_session,
};

/// Adds the service at `url` as layer `a`, and gives how many features it has.
fn add(s: &mut Session, url: &str) -> Result<usize, String> {
    s.run("layer.addUrl", &json!({"url": url, "name": "a", "service": true}))?;
    Ok(s.map().layer_by_name("a").map_or(0, |l| l.dataset.features.len()))
}

/// The layer's losses, as said.
fn losses(s: &Session) -> Vec<(String, LossCode)> {
    s.notices_since(0).iter().filter_map(|n| n.loss().map(|code| (n.text.clone(), code))).collect()
}

/// A first page refused once with a date and a later one refused once with seconds are both asked
/// for again: the layer is whole, and nothing is said.
#[test]
fn a_page_refused_once_is_asked_for_again_when_its_server_says() {
    let (url, asked) = serve(|page, before| match (page, before) {
        // A date gone by is a wait of a second, the shortest.
        (0, 0) => Some(("503 Service Unavailable", "Sun, 06 Nov 1994 08:49:37 GMT")),
        (1, 0) => Some(("429 Too Many Requests", "1")),
        _ => None,
    });
    let mut s = new_session(Project::default());
    assert_eq!(add(&mut s, &url), Ok(3), "{:?}", losses(&s));
    assert_eq!(counts(&asked), [2, 2, 1]);
    assert_eq!(losses(&s), []);
}

/// Cancelled once the page was refused.
struct CancelOnce(Arc<[AtomicUsize; 3]>);

impl rustgis_engine::data::progress::Probe for CancelOnce {
    fn cancelled(&self) -> bool {
        self.0[1].load(SeqCst) > 0
    }
    fn begin(&self, _: u64) {}
    fn advance(&self, _: u64) {}
}

/// Cancel ends the wait, and the features read before it aren't added as a layer.
#[test]
fn cancel_ends_the_wait_and_adds_nothing() {
    let (url, asked) = serve(|page, _| (page == 1).then_some(("429 Too Many Requests", "25")));
    let mut s = new_session(Project::default());
    let started = Instant::now();
    let probe = rustgis_engine::data::progress::install(Some(Arc::new(CancelOnce(asked.clone()))));
    let added = add(&mut s, &url);
    drop(probe);
    assert!(added.as_ref().is_err_and(|e| e.ends_with("cancelled")), "{added:?}");
    assert!(s.map().layers.is_empty());
    assert_eq!(counts(&asked), [1, 1, 0]);
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}
