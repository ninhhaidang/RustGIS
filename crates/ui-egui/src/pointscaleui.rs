//! Settings › Zoom › Point Scale (#2894): the scale the map goes to when it goes to one point, kept
//! as a preference outside the project and set at start. The engine holds it
//! ([`rustgis_engine::Session::set_point_scale`]) and the places that go to a point take it.

use serde_json::{Value, json};

use crate::RustGisApp;

/// The preference the setting is kept under: `v1:auto` or `v1:` and the scale's denominator.
/// The same as `rustgis_engine::prefs::POINT_SCALE_KEY` and `POINT_SCALE_VERSION`, which the desktop's
/// locked write checks (that module isn't built for the browser).
pub(crate) const PREF: &str = "point_zoom_scale";
const VERSION: &str = "v1:";

/// What a saved value says.
#[derive(Debug, PartialEq)]
enum Saved {
    /// A scale, or Automatic.
    Read(Option<f64>),
    /// This version's own value that doesn't parse, such as one edited by hand: Automatic, and a
    /// save replaces it.
    Damaged,
    /// Another version's value: kept as it is.
    Newer,
}

fn parse(saved: &str) -> Saved {
    match saved.trim().strip_prefix(VERSION) {
        // As the whole-read cap treats it: what isn't this version's form is another version's.
        None => Saved::Newer,
        Some("auto") => Saved::Read(None),
        Some(text) => match text.parse::<f64>() {
            Ok(n) if rustgis_engine::Session::point_scale_is_valid(n) => Saved::Read(Some(n)),
            _ => Saved::Damaged,
        },
    }
}

fn value(scale: Option<f64>) -> String {
    format!("{VERSION}{}", scale.map_or_else(|| "auto".to_string(), |n| n.to_string()))
}

/// Reads the preference at start (from [`RustGisApp::with_services`]). A value that isn't a
/// setting (edited by hand) or is another version's means Automatic, and says so.
pub(crate) fn load(app: &mut RustGisApp) {
    // No saved value (never set, or removed since) is Automatic.
    let Some(saved) = app.services.load_pref.as_ref().and_then(|load| load(PREF)) else {
        let _ = app.session.set_point_scale(None);
        return;
    };
    match parse(&saved) {
        Saved::Read(scale) => {
            let _ = app.session.set_point_scale(scale);
        }
        Saved::Damaged => {
            let _ = app.session.set_point_scale(None);
            app.session.notify(crate::tl!("The saved point scale couldn't be read. Using Automatic."), true);
        }
        Saved::Newer => {
            let _ = app.session.set_point_scale(None);
            app.session.notify(crate::tl!("The saved point scale isn't supported by this version. Using Automatic."), true);
        }
    }
}

/// `ui.pointScale`: sets the scale a lone point is taken to (`scale`, a denominator from 1 to
/// 1,000,000,000, or `null` for Automatic) and keeps it for the next start; says the setting.
pub(crate) fn command(app: &mut RustGisApp, p: &Value) -> Result<Value, String> {
    let scale = match p.get("scale") {
        None => return Err("scale is a number, such as 1000 for 1:1,000, or null for Automatic".into()),
        Some(Value::Null) => None,
        Some(Value::Number(n)) => Some(n.as_f64().ok_or("scale is a number, such as 1000 for 1:1,000, or null for Automatic")?),
        Some(_) => return Err("scale is a number, such as 1000 for 1:1,000, or null for Automatic".into()),
    };
    app.session.set_point_scale(scale)?;
    if !app.embedded {
        save(app, scale);
    }
    Ok(json!({"scale": app.session.point_scale()}))
}

fn save(app: &mut RustGisApp, scale: Option<f64>) {
    let held = app.services.load_pref.as_ref().and_then(|load| load(PREF));
    if held.is_some_and(|text| parse(&text) == Saved::Newer) {
        app.session
            .notify(crate::tl!("The point scale changed for this run. The saved value is kept because this version can't read it."), true);
    } else if let Some(save) = &app.services.save_pref {
        save(PREF, &value(scale));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_values_are_read_by_version() {
        assert_eq!(parse("v1:auto"), Saved::Read(None));
        assert_eq!(parse(" v1:2500 "), Saved::Read(Some(2500.0)));
        assert_eq!(parse("v1:1"), Saved::Read(Some(1.0)));
        for damaged in ["v1:", "v1:0", "v1:-5", "v1:nan", "v1:inf", "v1:1e400", "v1:2e9", "v1:0.5", "v1:lots"] {
            assert_eq!(parse(damaged), Saved::Damaged, "{damaged:?}");
        }
        for newer in ["v2:500", "v10:auto", "", "lots", "1000"] {
            assert_eq!(parse(newer), Saved::Newer, "{newer}");
        }
        assert_eq!(parse(&value(Some(1000.0))), Saved::Read(Some(1000.0)));
        assert_eq!(parse(&value(None)), Saved::Read(None));
    }

    /// Another copy of RustGIS saved the setting meanwhile: the window reads it back.
    #[test]
    fn an_overtaken_setting_is_read_again() {
        use std::sync::{Arc, Mutex};
        let stored = Arc::new(Mutex::new(Some("v1:500".to_string())));
        let read = stored.clone();
        let services = crate::Services {
            load_pref: Some(Box::new(move |k| (k == PREF).then(|| read.lock().unwrap().clone()).flatten())),
            ..crate::Services::default()
        };
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default())).with_services(services);
        assert_eq!(app.session.point_scale(), Some(500.0));
        *stored.lock().unwrap() = Some("v1:2500".to_string());
        app.reload_prefs(&[PREF.to_string()]);
        assert_eq!(app.session.point_scale(), Some(2500.0));
        assert!(rustgis_engine::prefs::DROPPED_WHEN_OVERTAKEN.contains(&PREF));
        assert_eq!((PREF, VERSION), (rustgis_engine::prefs::POINT_SCALE_KEY, rustgis_engine::prefs::POINT_SCALE_VERSION));
        // The key removed meanwhile: Automatic, not the scale the window held.
        *stored.lock().unwrap() = None;
        app.reload_prefs(&[PREF.to_string()]);
        assert_eq!(app.session.point_scale(), None);
    }
}
