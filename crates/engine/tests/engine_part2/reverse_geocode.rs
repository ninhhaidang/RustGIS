//! `map.reverseGeocode`: the address at a point, from a local stand-in for Nominatim or Photon.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use rustgis_analysis::control::Control;
use rustgis_engine::Project;
use rustgis_engine::cmd::reads::{read_ahead, read_land};
use serde_json::json;

use crate::common::new_session;

/// Answers each path containing a key with its body, others with 404; returns the base address and
/// the paths asked for.
fn serve(answers: &'static [(&'static str, &'static str)]) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 4096];
            let read = s.read(&mut buf).unwrap_or(0);
            let path = String::from_utf8_lossy(&buf[..read]).split_whitespace().nth(1).unwrap_or("/").to_string();
            log.lock().unwrap().push(path.clone());
            let (status, body) = match answers.iter().find(|(key, _)| path.contains(key)) {
                Some((_, body)) => ("200 OK", *body),
                None => ("404 Not Found", ""),
            };
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    (base, asked)
}

#[test]
fn reverse_geocoding_a_point() {
    let (base, asked) = serve(&[
        ("lat=48.858400", r#"{"lat":"48.8584","lon":"2.2945","display_name":"Tour Eiffel, Paris"}"#),
        ("lat=0.000000", r#"{"error":"Unable to geocode"}"#),
        (
            "lat=47.000000",
            r#"{"type":"FeatureCollection","features":[{"geometry":{"type":"Point","coordinates":[8.0,47.0]},"properties":{"name":"Hof","country":"Switzerland"}}]}"#,
        ),
    ]);
    let mut s = new_session(Project::default());
    let r = s.run("map.reverseGeocode", &json!({"lon": 2.2945, "lat": 48.8584, "url": base})).unwrap();
    assert_eq!(r["found"], true, "{r}");
    assert_eq!(r["place"]["name"], "Tour Eiffel, Paris");
    assert_eq!(r["distanceMeters"], 0.0);
    // Nothing there is an answer, not a failure.
    let r = s.run("map.reverseGeocode", &json!({"lon": 0, "lat": 0, "url": base})).unwrap();
    assert_eq!(r, json!({"found": false}));
    // Photon, and how far what it found is from the point asked about.
    let r = s.run("map.reverseGeocode", &json!({"lon": 8.01, "lat": 47, "provider": "photon", "url": base})).unwrap();
    assert_eq!(r["place"]["name"], "Hof, Switzerland", "{r}");
    let d = r["distanceMeters"].as_f64().unwrap();
    assert!((700.0..800.0).contains(&d), "{d}");
    assert_eq!(
        *asked.lock().unwrap(),
        [
            "/reverse?format=jsonv2&lat=48.858400&lon=2.294500",
            "/reverse?format=jsonv2&lat=0.000000&lon=0.000000",
            "/reverse?lon=8.010000&lat=47.000000&limit=1",
        ]
    );
    for bad in [
        json!({"url": base}),
        json!({"lon": 2, "lat": 95, "url": base}),
        json!({"lon": "1e400", "lat": 0, "url": base}),
        json!({"lon": 2, "lat": 48, "provider": "census"}),
        json!({"lon": 2, "lat": 48, "provider": "locatieserver"}),
        // The server refuses: a failure, not "nothing there".
        json!({"lon": 2, "lat": 48, "url": base}),
    ] {
        assert!(s.run("map.reverseGeocode", &bad).is_err(), "{bad}");
    }
}

#[test]
fn reverse_geocoding_leaves_undo_and_redo_alone() {
    let (base, _) = serve(&[("lat=0.000000", r#"{"error":"Unable to geocode"}"#)]);
    let mut s = new_session(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "sites.csv", "text": "x,y\n1,2\n"})).unwrap();
    s.run("edit.undo", &json!(null)).unwrap();
    s.run("map.reverseGeocode", &json!({"lon": 0, "lat": 0, "url": base})).unwrap();
    s.run("edit.redo", &json!(null)).unwrap();
    assert!(s.map().layer_by_name("sites").is_some());
}

#[test]
fn a_script_looks_addresses_up_off_the_window() {
    let (base, asked) = serve(&[
        ("/reverse?", r#"{"error":"Unable to geocode"}"#),
        ("/search?", r#"[{"lat":"48.8584","lon":"2.2945","display_name":"Tour Eiffel, Paris"}]"#),
    ]);
    let script = format!(
        "map.reverseGeocode {{\"lon\": 0, \"lat\": 0, \"url\": \"{base}\"}}\nmap.findPlace {{\"query\": \"tower\", \"url\": \"{base}\"}}"
    );
    let mut s = new_session(Project::default());
    let ahead = read_ahead(&mut s, "script.run", &json!({"script": script})).unwrap();
    assert!(ahead.reads(), "the lookups go to a worker");
    let read = ahead.run(&Control::new()).unwrap();
    assert_eq!(asked.lock().unwrap().len(), 2);
    let out = read_land(&mut s, read).unwrap().to_string();
    assert!(out.contains(r#""found":false"#) && out.contains("Tour Eiffel, Paris"), "{out}");
    assert_eq!(asked.lock().unwrap().len(), 2, "the run that lands asks nothing again");
}
