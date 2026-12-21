//! Settings › Zoom › Scale List (#2894): the scales the status bar's scale drop-down offers, kept
//! as a preference outside the project and read at start. Without one the drop-down offers
//! [`DEFAULT`].

use serde_json::{Value, json};

use crate::RustGisApp;

/// The preference the list is kept under: `v1:default`, or `v1:` and the scales' denominators
/// separated by commas. The same as `rustgis_engine::prefs::SCALE_LIST_KEY` and
/// `SCALE_LIST_VERSION`, which the desktop's locked write checks (that module isn't built for the
/// browser).
pub(crate) const PREF: &str = "status_scale_list";
const VERSION: &str = "v1:";

/// The scales the drop-down offers when no list is set.
pub(crate) const DEFAULT: [f64; 10] =
    [5_000.0, 25_000.0, 100_000.0, 500_000.0, 1_000_000.0, 5_000_000.0, 10_000_000.0, 25_000_000.0, 50_000_000.0, 100_000_000.0];

/// The most scales a list holds: a longer one would run off a short window.
pub(crate) const MAX: usize = 40;

/// What a saved value says.
#[derive(Debug, PartialEq)]
enum Saved {
    /// A list, or the default (`None`).
    Read(Option<Vec<f64>>),
    /// This version's own value that doesn't parse, such as one edited by hand: the default, and a
    /// save replaces it.
    Damaged,
    /// Another version's value: kept as it is.
    Newer,
}

/// Whether `scale` is one a list takes: a whole number from 1 to 1,000,000,000. Whole, so the
/// list Settings shows for editing (`typed`, which writes whole denominators) is the list saved.
fn valid(scale: f64) -> bool {
    scale.is_finite()
        && scale.fract() == 0.0
        && (rustgis_engine::map::REFERENCE_SCALES.0..=rustgis_engine::map::REFERENCE_SCALES.1).contains(&scale)
}

/// Sorts `scales` from the largest scale (smallest denominator) and drops repeats; how many it
/// dropped.
fn tidy(scales: &mut Vec<f64>) -> usize {
    let before = scales.len();
    scales.sort_by(f64::total_cmp);
    scales.dedup();
    before - scales.len()
}

fn parse(saved: &str) -> Saved {
    match saved.trim().strip_prefix(VERSION) {
        // As the point scale treats it: what isn't this version's form is another version's.
        None => Saved::Newer,
        Some("default") => Saved::Read(None),
        Some(text) => {
            let scales: Option<Vec<f64>> = text.split(',').map(|s| s.trim().parse::<f64>().ok().filter(|n| valid(*n))).collect();
            match scales {
                Some(mut scales) if !scales.is_empty() && scales.len() <= MAX => {
                    tidy(&mut scales);
                    Saved::Read(Some(scales))
                }
                _ => Saved::Damaged,
            }
        }
    }
}

fn value(scales: Option<&[f64]>) -> String {
    let list = scales.map_or_else(|| "default".to_string(), |s| s.iter().map(f64::to_string).collect::<Vec<_>>().join(","));
    format!("{VERSION}{list}")
}

/// The scales the status bar's drop-down offers: the list set, or [`DEFAULT`].
pub(crate) fn scales(app: &RustGisApp) -> &[f64] {
    app.ui.scale_list.as_deref().unwrap_or(&DEFAULT)
}

/// Reads the preference at start (from [`RustGisApp::with_services`]) and when another copy of
/// RustGIS saved it. A value that isn't a list (edited by hand) or is another version's means the
/// default list, and says so.
pub(crate) fn load(app: &mut RustGisApp) {
    // No saved value (never set, or removed since) is the default.
    let Some(saved) = app.services.load_pref.as_ref().and_then(|load| load(PREF)) else {
        app.ui.scale_list = None;
        return;
    };
    match parse(&saved) {
        Saved::Read(scales) => app.ui.scale_list = scales,
        Saved::Damaged => {
            app.ui.scale_list = None;
            app.session.notify(crate::tl!("The saved scale list couldn't be read. Using the default scales."), true);
        }
        Saved::Newer => {
            app.ui.scale_list = None;
            app.session.notify(crate::tl!("The saved scale list isn't supported by this version. Using the default scales."), true);
        }
    }
}

/// `ui.scaleList`: sets the scales the status bar's drop-down offers (`scales`, a list of 1 to 40
/// whole denominators from 1 to 1,000,000,000, or `null` for the default list) and keeps them for the
/// next start. The list is sorted and a repeated scale is left out, which is said. Answers the
/// list in use and whether it is the default.
pub(crate) fn command(app: &mut RustGisApp, p: &Value) -> Result<Value, String> {
    let wrong = || {
        crate::tl!("scales is a list of numbers, such as [500, 1000, 2500] for 1:500, 1:1,000 and 1:2,500, or null for the default list")
            .to_string()
    };
    let scales = match p.get("scales") {
        None => return Err(wrong()),
        Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            if items.is_empty() {
                return Err(crate::tl!("The scale list needs at least one scale; use null for the default list.").to_string());
            }
            if items.len() > MAX {
                return Err(crate::i18n::fmt(
                    "The scale list holds at most {max} scales; this one has {n}.",
                    &[("max", &MAX.to_string()), ("n", &items.len().to_string())],
                ));
            }
            let mut scales = Vec::with_capacity(items.len());
            for item in items {
                match item.as_f64().filter(|n| valid(*n)) {
                    Some(n) => scales.push(n),
                    None => {
                        return Err(crate::i18n::fmt(
                            "{item} isn't a scale: each is a whole number from 1 to 1,000,000,000, such as 1000 for 1:1,000",
                            &[("item", &item.to_string())],
                        ));
                    }
                }
            }
            let repeated = tidy(&mut scales);
            if repeated > 0 {
                app.session
                    .notify(crate::i18n::fmt("Repeated scales left out of the scale list: {n}", &[("n", &repeated.to_string())]), false);
            }
            Some(scales)
        }
        Some(_) => return Err(wrong()),
    };
    app.ui.scale_list = scales;
    if !app.embedded {
        save(app);
    }
    Ok(json!({"scales": self::scales(app), "default": app.ui.scale_list.is_none()}))
}

fn save(app: &mut RustGisApp) {
    let held = app.services.load_pref.as_ref().and_then(|load| load(PREF));
    if held.is_some_and(|text| parse(&text) == Saved::Newer) {
        app.session
            .notify(crate::tl!("The scale list changed for this run. The saved list is kept because this version can't read it."), true);
    } else if let Some(save) = &app.services.save_pref {
        save(PREF, &value(app.ui.scale_list.as_deref()));
    }
}

/// Reads a list typed in Settings: one scale a line or separated by semicolons, each as the status
/// bar takes it (1:12,345, 12345, 25k). The scales, or the first piece that isn't one.
pub(crate) fn parse_typed(text: &str) -> Result<Vec<f64>, String> {
    text.split(['\n', ';'])
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .map(|piece| crate::chrome::parse_scale(piece).map(whole_if_near).ok_or_else(|| piece.to_string()))
        .collect()
}

/// A typed shorthand such as `2.3k` multiplies to 2299.9999999999995: the whole number it is
/// meant as. A scale further from a whole one is kept, for `ui.scaleList` to refuse.
fn whole_if_near(scale: f64) -> f64 {
    let whole = scale.round();
    // Within floating-point rounding only (about 5e-13 of 2,300 for 2.3k), so a real fraction,
    // however large the scale, still reaches `ui.scaleList` and is refused there.
    if (scale - whole).abs() <= 1e-12 * whole.abs().max(1.0) { whole } else { scale }
}

/// A list as Settings shows it for editing: one scale a line.
pub(crate) fn typed(scales: &[f64]) -> String {
    scales.iter().map(|s| rustgis_engine::map::graphics::scale_ratio(*s)).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_values_are_read_by_version() {
        assert_eq!(parse("v1:default"), Saved::Read(None));
        assert_eq!(parse(" v1:2500, 500 ,1000 "), Saved::Read(Some(vec![500.0, 1000.0, 2500.0])));
        assert_eq!(parse("v1:500,500"), Saved::Read(Some(vec![500.0])));
        for damaged in ["v1:", "v1:0", "v1:500,", "v1:500,-5", "v1:nan", "v1:inf", "v1:1e400", "v1:2e9", "v1:0.5", "v1:lots", "v1:500;1000"]
        {
            assert_eq!(parse(damaged), Saved::Damaged, "{damaged:?}");
        }
        let too_many = format!("v1:{}", (1..=41).map(|n| (n * 100).to_string()).collect::<Vec<_>>().join(","));
        assert_eq!(parse(&too_many), Saved::Damaged);
        for newer in ["v2:500", "v10:default", "", "lots", "500,1000"] {
            assert_eq!(parse(newer), Saved::Newer, "{newer}");
        }
        assert_eq!(parse(&value(Some(&[500.0, 1000.0, 2500.0]))), Saved::Read(Some(vec![500.0, 1000.0, 2500.0])));
        // A fraction isn't one: the editor's text writes whole denominators.
        assert_eq!(parse("v1:500,2500.5"), Saved::Damaged);
        assert_eq!(parse(&value(None)), Saved::Read(None));
    }

    #[test]
    fn typed_lists_are_read_as_the_status_bar_reads_a_scale() {
        assert_eq!(parse_typed("1:500\n1:1,000; 2.5k\n\n  10000 "), Ok(vec![500.0, 1000.0, 2500.0, 10000.0]));
        let list = [1.0, 500.0, 1000.0, 25_000.0, 100_000_001.0, 1e9];
        assert_eq!(parse_typed(&typed(&list)), Ok(list.to_vec()));
        assert_eq!(parse_typed("2.3k; 1:4.1k; 0.29m"), Ok(vec![2300.0, 4100.0, 290_000.0]));
        assert_eq!(parse_typed("1:2500.5"), Ok(vec![2500.5]));
        assert_eq!(parse_typed("1:999999999.5; 1:600000000.4"), Ok(vec![999_999_999.5, 600_000_000.4]));
        assert_eq!(parse_typed("1:500\nlots"), Err("lots".to_string()));
        assert_eq!(parse_typed(""), Ok(vec![]));
    }

    /// Another copy of RustGIS saved the list meanwhile: the window reads it back.
    #[test]
    fn an_overtaken_list_is_read_again() {
        use std::sync::{Arc, Mutex};
        let stored = Arc::new(Mutex::new(Some("v1:500,1000".to_string())));
        let read = stored.clone();
        let services = crate::Services {
            load_pref: Some(Box::new(move |k| (k == PREF).then(|| read.lock().unwrap().clone()).flatten())),
            ..crate::Services::default()
        };
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default())).with_services(services);
        assert_eq!(scales(&app), [500.0, 1000.0]);
        *stored.lock().unwrap() = Some("v1:2500".to_string());
        app.reload_prefs(&[PREF.to_string()]);
        assert_eq!(scales(&app), [2500.0]);
        assert!(rustgis_engine::prefs::DROPPED_WHEN_OVERTAKEN.contains(&PREF));
        assert_eq!((PREF, VERSION), (rustgis_engine::prefs::SCALE_LIST_KEY, rustgis_engine::prefs::SCALE_LIST_VERSION));
        // The key removed meanwhile: the default, not the list the window held.
        *stored.lock().unwrap() = None;
        app.reload_prefs(&[PREF.to_string()]);
        assert_eq!(scales(&app), DEFAULT);
    }
}
