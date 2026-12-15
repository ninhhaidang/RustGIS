//! The default raster style kept with the app's preferences, past its ranges (#4577).
use std::sync::{Arc, Mutex};

use rustgis_engine::map::{RasterDefaults, Stretch};
use rustgis_engine::{Project, Session};
use rustgis_ui_egui::{RustGisApp, Services};
use serde_json::{Value, json};

/// The app started with `stretch` in its saved default raster style, and what it says of it.
fn started(stretch: &Value) -> (RustGisApp, Vec<String>) {
    let pref = json!({"invert": true, "stretch": stretch}).to_string();
    let app = RustGisApp::new(Session::new(Project::default())).with_services(Services {
        load_pref: Some(Box::new(move |k| (k == "raster_default_style").then(|| pref.clone()))),
        ..Services::default()
    });
    assert!(app.session.raster_defaults.invert, "the preference is read");
    let said = app.session.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("default raster style")).collect();
    (app, said)
}

#[test]
fn a_saved_default_raster_style_past_its_ranges_is_brought_into_them_and_said() {
    for (saved, used, says) in [
        (
            json!({"PercentClip": {"low": 60.0, "high": 2.0}}),
            Stretch::PercentClip { low: 49.0, high: 2.0 },
            Some("The default raster style had its Percent Clip outside 0 to 49, so it was changed: low 60 is now 49"),
        ),
        (
            json!({"StandardDeviation": {"n": -1.0}}),
            Stretch::StandardDeviation { n: 0.1 },
            Some("The default raster style had its Standard Deviation outside 0.1 to 10, so it was changed: -1 is now 0.1"),
        ),
        (
            json!({"Custom": {"min": 0.0, "max": 9.0}}),
            Stretch::default(),
            Some("The default raster style held a custom stretch, in one raster's own units, so it was changed to the built-in stretch"),
        ),
        (json!({"PercentClip": {"low": 0.0, "high": 49.0}}), Stretch::PercentClip { low: 0.0, high: 49.0 }, None),
    ] {
        let (app, said) = started(&saved);
        assert_eq!(app.session.raster_defaults.stretch, used, "{saved}");
        assert_eq!(said, says.into_iter().collect::<Vec<_>>(), "{saved}");
    }
}

/// The preference past its ranges is kept as it was saved until a default is chosen. Then it is
/// written, even when the one chosen is what it was brought to, or the notice would come back at
/// every start.
#[test]
fn choosing_the_default_raster_style_in_use_writes_it_over_one_past_its_ranges() {
    let chosen = json!({"stretch": "percentClip", "low": 49, "high": 49});
    for by_the_app in [true, false] {
        let written = Arc::new(Mutex::new(Vec::new()));
        let writes = written.clone();
        let mut app = RustGisApp::new(Session::new(Project::default())).with_services(Services {
            load_pref: Some(Box::new(|k| {
                (k == "raster_default_style").then(|| json!({"stretch": {"PercentClip": {"low": 60.0, "high": 60.0}}}).to_string())
            })),
            save_pref: Some(Box::new(move |k, v| {
                if k == "raster_default_style" {
                    writes.lock().unwrap().push(v.to_string());
                }
            })),
            ..Services::default()
        });
        // Asked for, not chosen.
        app.run("raster.setDefaultStyle", json!({})).unwrap();
        assert_eq!(*written.lock().unwrap(), Vec::<String>::new());

        if by_the_app {
            app.run("raster.setDefaultStyle", chosen.clone()).unwrap();
        } else {
            // As the AI Assistant runs it, on the session: kept at the app's next turn.
            app.session.run("raster.setDefaultStyle", &chosen).unwrap();
            app.run("raster.setDefaultStyle", json!({})).unwrap();
        }
        let written = written.lock().unwrap();
        assert_eq!(written.len(), 1, "by the app: {by_the_app}");
        let kept: RasterDefaults = serde_json::from_str(&written[0]).unwrap();
        assert_eq!(kept.stretch, Stretch::PercentClip { low: 49.0, high: 49.0 });
    }
}
