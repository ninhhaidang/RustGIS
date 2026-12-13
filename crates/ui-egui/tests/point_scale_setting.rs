//! Settings › Zoom › Point Scale (#2894) is a kept preference that a start reads back.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rustgis_engine::{Project, Session};
use rustgis_ui_egui::{RustGisApp, Services};
use serde_json::{Value, json};

type Prefs = Arc<Mutex<HashMap<String, String>>>;

const KEY: &str = "point_zoom_scale";

fn start(prefs: &Prefs) -> RustGisApp {
    let (load, save) = (prefs.clone(), prefs.clone());
    let services = Services {
        load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
        save_pref: Some(Box::new(move |k, v| {
            save.lock().unwrap().insert(k.to_string(), v.to_string());
        })),
        ..Services::default()
    };
    RustGisApp::new(Session::new(Project::default())).with_services(services)
}

fn told(app: &RustGisApp, words: &str) -> bool {
    app.session.notices.iter().any(|n| n.text.contains(words))
}

#[test]
fn the_point_scale_is_kept_and_read_at_start() {
    let prefs: Prefs = Arc::new(Mutex::new(HashMap::from([(KEY.to_string(), "v1:1000".to_string())])));
    let mut app = start(&prefs);
    assert_eq!(app.session.point_scale(), Some(1000.0), "read at start");
    assert!(!told(&app, "point scale"));

    assert_eq!(app.run("ui.pointScale", json!({"scale": 2500})).unwrap(), json!({"scale": 2500.0}));
    assert_eq!(prefs.lock().unwrap()[KEY], "v1:2500");
    assert_eq!(start(&prefs).session.point_scale(), Some(2500.0));

    assert_eq!(app.run("ui.pointScale", json!({"scale": null})).unwrap(), json!({"scale": null}));
    assert_eq!(prefs.lock().unwrap()[KEY], "v1:auto");
    assert_eq!(start(&prefs).session.point_scale(), None);
}

#[test]
fn a_scale_that_is_not_one_is_refused_and_changes_nothing() {
    let prefs: Prefs = Arc::new(Mutex::new(HashMap::new()));
    let mut app = start(&prefs);
    app.run("ui.pointScale", json!({"scale": 1000})).unwrap();
    for bad in [
        json!({}),
        json!({"scale": "1000"}),
        json!({"scale": 0}),
        json!({"scale": -1}),
        json!({"scale": 0.5}),
        json!({"scale": 2e9}),
        json!({"scale": true}),
        json!({"scale": []}),
        json!({"scale": {}}),
        json!({"scale": 1e300}),
    ] {
        assert!(app.run("ui.pointScale", bad.clone()).is_err(), "{bad}");
        assert_eq!(app.session.point_scale(), Some(1000.0), "{bad}");
        assert_eq!(prefs.lock().unwrap()[KEY], "v1:1000", "{bad}");
    }
    assert!(app.run("ui.pointScale", Value::Null).is_err());
}

#[test]
fn a_saved_value_edited_by_hand_is_automatic_and_said() {
    for damaged in ["v1:0", "v1:-3", "v1:nan", "v1:inf", "v1:1e400", "v1:3e9", "v1:lots", "v1:"] {
        let prefs: Prefs = Arc::new(Mutex::new(HashMap::from([(KEY.to_string(), damaged.to_string())])));
        let mut app = start(&prefs);
        assert_eq!(app.session.point_scale(), None, "{damaged:?}");
        assert!(told(&app, "couldn't be read"), "{damaged:?}");
        // A save replaces it.
        app.run("ui.pointScale", json!({"scale": 500})).unwrap();
        assert_eq!(prefs.lock().unwrap()[KEY], "v1:500", "{damaged:?}");
    }
}

#[test]
fn a_newer_versions_value_is_kept_as_it_is() {
    // Any form but this version's is another version's, as for the whole-read cap.
    for kept in ["v2:1000;snap", "lots", "1000"] {
        let prefs: Prefs = Arc::new(Mutex::new(HashMap::from([(KEY.to_string(), kept.to_string())])));
        let mut app = start(&prefs);
        assert_eq!(app.session.point_scale(), None, "{kept}");
        assert!(told(&app, "isn't supported by this version"), "{kept}");
        app.run("ui.pointScale", json!({"scale": 500})).unwrap();
        assert_eq!(prefs.lock().unwrap()[KEY], kept, "{kept}");
    }
    let prefs: Prefs = Arc::new(Mutex::new(HashMap::from([(KEY.to_string(), "v2:1000;snap".to_string())])));
    let mut app = start(&prefs);
    assert_eq!(app.session.point_scale(), None);
    assert!(told(&app, "isn't supported by this version"));
    // The choice holds for this run; the file keeps what the newer version wrote.
    app.run("ui.pointScale", json!({"scale": 500})).unwrap();
    assert_eq!(app.session.point_scale(), Some(500.0));
    assert_eq!(prefs.lock().unwrap()[KEY], "v2:1000;snap");
    assert!(told(&app, "saved value is kept"));
}

#[test]
fn a_search_goes_to_the_kept_scale() {
    let prefs: Prefs = Arc::new(Mutex::new(HashMap::from([(KEY.to_string(), "v1:1000".to_string())])));
    let mut app = RustGisApp::new(Session::new(rustgis_engine::sample::world_project()));
    app = {
        let services = Services {
            load_pref: Some(Box::new({
                let p = prefs.clone();
                move |k| p.lock().unwrap().get(k).cloned()
            })),
            ..Services::default()
        };
        app.with_services(services)
    };
    app.session.view_size = (1000.0, 700.0);
    app.run("map.search", json!({"query": "Tokyo", "go": true})).unwrap();
    assert!((app.session.scale() - 1000.0).abs() < 0.5, "1:{}", app.session.scale());
}
