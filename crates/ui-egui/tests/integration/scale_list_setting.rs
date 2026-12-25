//! Settings › Zoom › Scale List (#2894): the status bar's scales are a kept preference that a
//! start reads back.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rustgis_engine::{Project, Session};
use rustgis_ui_egui::{RustGisApp, Services};
use serde_json::json;

type Prefs = Arc<Mutex<HashMap<String, String>>>;

const KEY: &str = "status_scale_list";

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

/// The list set, empty for the default.
fn list(app: &RustGisApp) -> Vec<f64> {
    app.ui.scale_list.clone().unwrap_or_default()
}

#[test]
fn the_scale_list_is_kept_and_read_at_start() {
    let prefs: Prefs = Arc::new(Mutex::new(HashMap::from([(KEY.to_string(), "v1:500,1000".to_string())])));
    let mut app = start(&prefs);
    assert_eq!(list(&app), [500.0, 1000.0], "read at start");
    assert!(!told(&app, "scale list"));

    let got = app.run("ui.scaleList", json!({"scales": [2500, 500, 1000, 500]})).unwrap();
    assert_eq!(got, json!({"scales": [500.0, 1000.0, 2500.0], "default": false}));
    assert!(told(&app, "Repeated scales left out of the scale list: 1"));
    assert_eq!(prefs.lock().unwrap()[KEY], "v1:500,1000,2500");
    assert_eq!(list(&start(&prefs)), [500.0, 1000.0, 2500.0]);

    let got = app.run("ui.scaleList", json!({"scales": null})).unwrap();
    assert_eq!(got["default"], json!(true));
    assert_eq!(got["scales"].as_array().map(Vec::len), Some(10));
    assert_eq!(prefs.lock().unwrap()[KEY], "v1:default");
    assert_eq!(start(&prefs).ui.scale_list, None);
}

#[test]
fn a_list_that_is_not_one_is_refused_and_changes_nothing() {
    let prefs: Prefs = Arc::new(Mutex::new(HashMap::new()));
    let mut app = start(&prefs);
    app.run("ui.scaleList", json!({"scales": [1000]})).unwrap();
    let too_many: Vec<u32> = (1..=41).map(|n| n * 100).collect();
    for bad in [
        json!({}),
        json!({"scales": "1000"}),
        json!({"scales": 1000}),
        json!({"scales": []}),
        json!({"scales": [0]}),
        json!({"scales": [500, -1]}),
        json!({"scales": [0.5]}),
        json!({"scales": [500, 2500.5]}),
        json!({"scales": [2e9]}),
        json!({"scales": [1e300]}),
        json!({"scales": ["500"]}),
        json!({"scales": [null]}),
        json!({"scales": [[500]]}),
        json!({"scales": true}),
        json!({"scales": {}}),
        json!({"scales": too_many}),
        json!(null),
    ] {
        assert!(app.run("ui.scaleList", bad.clone()).is_err(), "{bad}");
        assert_eq!(list(&app), [1000.0], "{bad}");
        assert_eq!(prefs.lock().unwrap()[KEY], "v1:1000", "{bad}");
    }
}

#[test]
fn a_saved_list_edited_by_hand_is_the_default_and_said() {
    for damaged in ["v1:0", "v1:500,", "v1:nan", "v1:3e9", "v1:lots", "v1:"] {
        let prefs: Prefs = Arc::new(Mutex::new(HashMap::from([(KEY.to_string(), damaged.to_string())])));
        let mut app = start(&prefs);
        assert_eq!(app.ui.scale_list, None, "{damaged:?}");
        assert!(told(&app, "couldn't be read"), "{damaged:?}");
        // A save replaces it.
        app.run("ui.scaleList", json!({"scales": [500]})).unwrap();
        assert_eq!(prefs.lock().unwrap()[KEY], "v1:500", "{damaged:?}");
    }
}

#[test]
fn a_newer_versions_list_is_kept_as_it_is() {
    for kept in ["v2:500,1000;named", "lots", "500,1000"] {
        let prefs: Prefs = Arc::new(Mutex::new(HashMap::from([(KEY.to_string(), kept.to_string())])));
        let mut app = start(&prefs);
        assert_eq!(app.ui.scale_list, None, "{kept}");
        assert!(told(&app, "isn't supported by this version"), "{kept}");
        // The choice holds for this run; the file keeps what the newer version wrote.
        app.run("ui.scaleList", json!({"scales": [500]})).unwrap();
        assert_eq!(list(&app), [500.0], "{kept}");
        assert_eq!(prefs.lock().unwrap()[KEY], kept, "{kept}");
        assert!(told(&app, "saved list is kept"), "{kept}");
    }
}
