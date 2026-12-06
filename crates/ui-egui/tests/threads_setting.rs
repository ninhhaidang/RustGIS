//! Settings in Performance are held by the process, and a start reads them back.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rustgis_engine::data::{source::read_budget, threads};
use rustgis_engine::{Project, Session};
use rustgis_ui_egui::{PrefUpdate, RustGisApp, Services};
use serde_json::{Value, json};

type Prefs = Arc<Mutex<HashMap<String, String>>>;

fn start(prefs: &Prefs, desktop: bool) -> RustGisApp {
    let (load, save, update) = (prefs.clone(), prefs.clone(), prefs.clone());
    let services = Services {
        load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
        save_pref: Some(Box::new(move |k, v| {
            save.lock().unwrap().insert(k.to_string(), v.to_string());
        })),
        update_pref: if desktop {
            Some(Box::new(move |key, update_value| {
                let mut prefs = update.lock().unwrap();
                if let Some(value) = update_value(prefs.get(key).map(String::as_str)) {
                    prefs.insert(key.to_string(), value);
                    PrefUpdate::Saved
                } else {
                    PrefUpdate::Unchanged
                }
            }))
        } else {
            None
        },
        ..Services::default()
    };
    RustGisApp::new(Session::new(Project::default())).with_services(services)
}

#[test]
fn the_thread_setting_is_kept_and_read_at_start() {
    let cores = threads::cores();
    let prefs: Prefs = Arc::new(Mutex::new(HashMap::from([("max_threads".to_string(), "3".to_string())])));
    let mut app = start(&prefs, false);
    assert_eq!(threads::setting(), Some(3), "read at start");

    let r = app.run("ui.threads", json!({"threads": 2})).unwrap();
    let default = cores.min(threads::DEFAULT_MAX);
    assert_eq!(r, json!({"threads": 2, "max": cores.min(2), "default": default, "cores": cores}));
    assert_eq!(prefs.lock().unwrap()["max_threads"], "2");
    // `gp.threads` says the same.
    assert_eq!(app.run("gp.threads", json!({})).unwrap()["threads"], json!(2));

    for bad in [json!(0), json!(2000), json!("8")] {
        assert!(app.run("ui.threads", json!({"threads": bad})).is_err(), "{bad}");
        assert_eq!(threads::setting(), Some(2), "a refused value changes nothing");
        assert_eq!(prefs.lock().unwrap()["max_threads"], "2");
    }

    let r = app.run("ui.threads", json!({"threads": null})).unwrap();
    assert_eq!(r["threads"], Value::Null);
    assert_eq!(prefs.lock().unwrap()["max_threads"], "auto");

    // A start with the default kept leaves it, quietly; a value edited by hand leaves it too,
    // and says so.
    for (kept, said) in [("auto", false), ("lots", true), ("0", true), ("2000", true)] {
        // Whatever an earlier start in this process set: "auto" leaves it, a bad value resets it.
        threads::set_max(Some(5)).unwrap();
        prefs.lock().unwrap().insert("max_threads".into(), kept.into());
        let app = start(&prefs, false);
        assert_eq!(threads::setting(), if said { None } else { Some(5) }, "{kept}");
        let told = app.session.notices.iter().any(|n| n.text.contains("thread setting"));
        assert_eq!(told, said, "{kept}");
    }
}

#[test]
fn read_budget_restores_known_preferences_and_preserves_newer_ones() {
    const KEY: &str = "whole_read_budget";
    for desktop in [true, false] {
        let prefs = Arc::new(Mutex::new(HashMap::from([("language".into(), "en".into())])));
        let mut app = start(&prefs, desktop);
        app.run("ui.readBudget", json!({"mib": 512})).unwrap();
        assert_eq!(prefs.lock().unwrap()[KEY], "v1:512");
        read_budget::set(None).unwrap();
        let mut reopened = start(&prefs, desktop);
        assert_eq!(reopened.run("ui.readBudget", Value::Null).unwrap()["mib"], 512);

        prefs.lock().unwrap().insert(KEY.into(), "v2:adaptive".into());
        let mut older = start(&prefs, desktop);
        assert_eq!(older.run("ui.readBudget", Value::Null).unwrap()["mib"], Value::Null);
        assert!(older.session.notices.iter().any(|n| n.text.contains("Using Automatic")));
        older.run("ui.readBudget", json!({"mib": 512})).unwrap();
        assert_eq!(prefs.lock().unwrap()[KEY], "v2:adaptive");
        assert!(older.session.notices.iter().any(|n| n.text.contains("changed for this run")));
        read_budget::set(None).unwrap();

        // A value of this version that doesn't parse is damaged, not newer: Automatic, and a save replaces it.
        for damaged in ["v1:0", "v1:abc", "v1:-5"] {
            prefs.lock().unwrap().insert(KEY.into(), damaged.into());
            let mut app = start(&prefs, desktop);
            assert_eq!(app.run("ui.readBudget", Value::Null).unwrap()["mib"], Value::Null, "{damaged}");
            assert!(app.session.notices.iter().any(|n| n.text.contains("couldn't be read")), "{damaged}");
            app.run("ui.readBudget", json!({"mib": 512})).unwrap();
            assert_eq!(prefs.lock().unwrap()[KEY], "v1:512", "{damaged}");
            read_budget::set(None).unwrap();
        }
    }
}
