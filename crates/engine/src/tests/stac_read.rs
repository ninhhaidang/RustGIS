//! What `stac.collections` and `stac.addAsset` ask of a STAC server, read on a thread with Cancel (#6402).
use super::*;
use crate::cmd::reads::{read_ahead, read_land};
use rustgis_analysis::control::Control;

/// Each notice, with its loss code.
fn said(s: &Session) -> Vec<(String, Option<rustgis_data::loss::LossCode>)> {
    s.notices.iter().map(|n| (n.text.clone(), n.loss())).collect()
}

/// What `stac.collections` and `stac.addAsset` ask of a STAC server is read on a thread, with Cancel, and
/// not asked again as it lands (#6402): the answers, notices and layers are those of a command run at once.
#[test]
fn stac_collections_and_items_are_read_on_their_thread() {
    let served = |requests: usize| {
        let item = r#"{"type": "Feature", "id": "S2_1", "geometry": null, "properties": {"datetime": "2024-06-02T10:30:00Z"}, "links": [],
            "assets": {"places": {"href": "{base}/data/places.geojson", "type": "application/geo+json", "roles": ["data"]}}}"#;
        let places = r#"{"type": "Feature", "properties": {"n": 1}, "geometry": {"type": "Point", "coordinates": [7.5, 46.5]}}"#;
        let routes = vec![
            ("/v1/collections/s2/items/", item.to_string()),
            ("/v1/collections", r#"{"collections": [{"id": "s2", "title": "Sentinel-2"}]}"#.to_string()),
            ("/c/catalog.json", r#"{"type": "Catalog", "id": "c", "links": [{"rel": "child", "href": "./a/catalog.json", "title": "A"}, {"rel": "child", "href": "ftp://x.example/b.json"}]}"#.to_string()),
            ("/data/places.geojson", places.to_string()),
        ];
        serve_routes(routes, requests)
    };
    // Run at once, an item's file is downloaded too (one request more, one layer); landing, it is left to the
    // app, which downloads it off the frame.
    for (command, path, requests, layers) in [
        ("stac.collections", "/v1", 1, 0),
        ("stac.collections", "/c/catalog.json", 1, 0),
        ("stac.addAsset", "/v1/collections/s2/items/S2_1", 2, 1),
    ] {
        // A server for each, which answers no more than the command asks once.
        let ask = || json!({"url": format!("{}{path}", served(requests)), "anonymous": "maybe"});
        let (mut here, mut s) = (Session::new(Project::default()), Session::new(Project::default()));
        let q = ask();
        let without_port = |v: String, q: &Value| v.replace(q["url"].as_str().unwrap().trim_end_matches(path), "");
        let answer = without_port(here.run(command, &q).unwrap_or_else(|e| panic!("{command} {path}: {e}")).to_string(), &q);
        let q = ask();
        let read = read_ahead(&mut s, command, &q).unwrap();
        assert!(read.reads(), "{command} {path}");
        let read = read.run(&Control::new()).unwrap();
        assert!(s.map().layers.is_empty() && s.notices.is_empty(), "{command} {path}: nothing is said or added before it lands");
        let landed = read_land(&mut s, read).unwrap_or_else(|e| panic!("{command} {path}: {e}"));
        assert_eq!(here.map().layers.len(), layers, "{command} {path}");
        if layers == 0 {
            assert_eq!(without_port(landed.to_string(), &q), answer, "{command} {path}");
        } else {
            assert_eq!(landed["pending"], true, "{landed}");
            assert_eq!(s.take_url_requests().pop().unwrap().params()["name"], "S2_1 places");
        }
        assert!(s.map().layers.is_empty(), "{command} {path}");
        assert_eq!(said(&s), said(&here), "{command} {path}");
        assert!(said(&s).iter().any(|(n, _)| n.contains("anonymous")), "{command} {path}: {:?}", said(&s));

        // Cancelled before it asks, nothing is asked: the server still answers the command after.
        let q = ask();
        let mut s = Session::new(Project::default());
        let why = read_ahead(&mut s, command, &q).unwrap().run(&Control::cancelled_at_look(1)).err().expect("a cancelled read finished");
        assert!(why.contains("cancelled"), "{command} {path}: {why}");
        s.run(command, &q).unwrap_or_else(|e| panic!("{command} {path}: asked though cancelled: {e}"));
    }

    // Without parameters, the default API's collections are listed.
    assert!(read_ahead(&mut Session::new(Project::default()), "stac.collections", &Value::Null).unwrap().reads());
}

/// A long list of collections is parsed on the thread, not as it lands (#6402): Cancel is looked at along the
/// document, and one cancelled at any look, or an answer that can't be read, publishes nothing.
#[test]
fn a_long_stac_listing_is_parsed_on_its_thread_with_cancel() {
    // Cancel is looked at every so many bytes as the document is parsed, and links as they are passed over.
    const PIECE: usize = 64 << 10;
    const LINKS: usize = 1024;
    // Entries past the listing's limits, each with a long field that isn't listed.
    let pad = "x".repeat(100);
    let collections: Vec<_> = (0..2500).map(|i| json!({"id": format!("c{i}"), "title": "T", "description": pad})).collect();
    let links: Vec<_> = (0..2500).map(|i| json!({"rel": "child", "href": format!("./{i}/catalog.json"), "description": pad})).collect();
    let few = json!({"collections": collections[..2000]}).to_string();
    let paged = json!({"collections": collections[..10], "numberMatched": 443}).to_string();
    let next = json!([{"rel": "next", "href": "https://x.org/collections?page=2"}]);
    let uncounted = json!({"collections": collections[..10], "links": next}).to_string();
    let api = json!({"collections": collections}).to_string();
    let catalog = json!({"type": "Catalog", "id": "c", "links": links}).to_string();
    let pieces = (api.len().min(catalog.len()) / PIECE) as u64;
    assert!(pieces >= 4, "{pieces}");
    // One child after many other links, and one before them that is left out with a notice.
    let mut scattered = vec![json!({"rel": "child", "href": "ftp://x.example/catalog.json"})];
    scattered.resize(20 * LINKS, json!({"rel": "item"}));
    scattered.push(json!({"rel": "child", "href": "./a/catalog.json"}));
    let late = json!({"type": "Catalog", "id": "c", "links": scattered}).to_string();
    let scan = (late.len() / PIECE) as u64 + 20;
    let cut = api[..api.len() - 1].to_string();
    let base = serve_routes(
        vec![
            ("/few/collections", few),
            ("/paged/collections", paged),
            ("/uncounted/collections", uncounted),
            ("/v1/collections", api),
            ("/c/catalog.json", catalog),
            ("/late/catalog.json", late),
            ("/cut/collections", cut),
        ],
        100_000,
    );
    for (path, count, notes, looks_for) in [
        ("few", 2000, 0, 4),
        ("paged", 10, 1, 1),
        ("uncounted", 10, 1, 1),
        ("v1", 2000, 1, pieces),
        ("c/catalog.json", 2000, 1, pieces),
        ("late/catalog.json", 1, 1, scan),
    ] {
        let q = json!({"url": format!("{base}/{path}")});
        let mut here = Session::new(Project::default());
        let answer = here.run("stac.collections", &q).unwrap();
        assert_eq!((&answer["count"], here.notices.len()), (&json!(count), notes), "{path}: {:?}", said(&here));
        assert_eq!(answer["truncated"] == true, notes > 0, "{path}");

        let mut s = Session::new(Project::default());
        let all = Control::cancelled_at_look(u64::MAX);
        let read = read_ahead(&mut s, "stac.collections", &q).unwrap().run(&all).unwrap();
        let looks = all.looked();
        assert!(
            looks > looks_for,
            "{path}: Cancel is looked at {looks} times, not over {looks_for}, as the document is read on the thread"
        );
        assert!(s.notices.is_empty(), "{path}: {:?}", said(&s));
        assert_eq!(read_land(&mut s, read).unwrap(), answer, "{path}");
        assert_eq!(said(&s), said(&here), "{path}");
        assert!(said(&s).iter().all(|(_, loss)| loss.is_some()), "{path}: {:?}", said(&s));

        for look in 1..=looks {
            let mut s = Session::new(Project::default());
            let read = read_ahead(&mut s, "stac.collections", &q).unwrap().run(&Control::cancelled_at_look(look));
            let why = read.err().unwrap_or_else(|| panic!("{path}: ran on after a Cancel at look {look}"));
            assert!(why.contains("cancelled"), "{path}, look {look}: {why}");
            assert!(s.notices.is_empty(), "{path}, look {look}: {:?}", said(&s));
        }
    }

    // An answer cut short is an error as it lands, with no part of the list.
    let mut s = Session::new(Project::default());
    let read = read_ahead(&mut s, "stac.collections", &json!({"url": format!("{base}/cut")})).unwrap().run(&Control::new()).unwrap();
    let why = read_land(&mut s, read).unwrap_err();
    assert!(why.contains("isn't JSON"), "{why}");
    assert!(s.map().layers.is_empty() && s.undo_depth() == 0);
}
