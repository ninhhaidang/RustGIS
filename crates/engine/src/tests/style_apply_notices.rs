//! What `style.apply` says of the labels and areas a saved style brings (#4381, #4382).

use rustgis_data::loss::LossCode;
use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
use serde_json::json;

use crate::Session;

fn coded(s: &Session, mark: u64, code: LossCode) -> Vec<String> {
    s.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).map(|n| n.text.clone()).collect()
}

fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

/// A style whose label classes name fields the layer doesn't have labels other fields, and says
/// which classes moved and to what, with a code; one put back on its own layer says nothing.
#[test]
fn a_style_whose_label_fields_are_missing_says_which_classes_label_another() {
    let mut s = super::world();
    s.run("style.new", &json!({"layer": "Countries", "name": "own"})).unwrap();
    // Applied to the layer it was made from: every field is there.
    let mark = s.notice_mark();
    s.run("style.apply", &json!({"layer": "Countries", "name": "own"})).unwrap();
    assert!(coded(&s, mark, LossCode::ChangedLabelField).is_empty(), "{:?}", said(&s, mark));

    let field = s.map().layer_by_name("Countries").unwrap().labels.default.field.clone();
    assert!(!field.is_empty());
    let mut style = s.project.styles[0].clone();
    style.name = "foreign".into();
    style.labels.default.field = "NAME_EN".into();
    let class = |name: &str, field: &str| {
        let mut c = style.labels.default.clone();
        (c.name, c.field) = (name.into(), field.into());
        c
    };
    let mut by_text = class("Shouted", "gone");
    by_text.by.text = Some(format!("upper({field})"));
    style.labels.classes = vec![class("Big", "POP_RANK"), class("Kept", &field), by_text];
    s.project.styles.push(style);

    let mark = s.notice_mark();
    s.run("style.apply", &json!({"layer": "Countries", "name": "foreign"})).unwrap();
    let l = s.map().layer_by_name("Countries").unwrap();
    assert_eq!(l.labels.default.field, field, "Default keeps the layer's own field");
    assert_eq!(l.labels.classes[0].field, field, "Big labels Default's field");
    let notes = coded(&s, mark, LossCode::ChangedLabelField);
    assert_eq!(notes.len(), 1, "{:?}", said(&s, mark));
    let note = &notes[0];
    assert!(note.contains("style foreign"), "{note}");
    assert!(note.contains(&format!("Default labels '{field}' in place of 'NAME_EN'")), "{note}");
    assert!(note.contains(&format!("Big labels '{field}' in place of 'POP_RANK'")), "{note}");
    // A class on a field the layer has, or labelling by an expression that reads, shows the
    // style's text.
    assert!(note.starts_with("2 label class(es)") && !note.contains("Kept") && !note.contains("Shouted"), "{note}");
}

/// A layer whose own label field is gone too keeps a field it doesn't have: the notice says that
/// class labels no field, and a class named like markup is said whole, not cut by the redactor
/// (#4220).
#[test]
fn a_style_on_a_layer_without_its_label_field_says_the_class_labels_none() {
    let mut s = super::world();
    s.run("style.new", &json!({"layer": "Countries", "name": "own"})).unwrap();
    let mut style = s.project.styles[0].clone();
    style.name = "foreign".into();
    style.labels.default.field = "NAME_EN".into();
    let mut odd = style.labels.default.clone();
    (odd.name, odd.field) = ("<Null>".into(), "POP_RANK".into());
    let mut json_like = odd.clone();
    (json_like.name, json_like.field) = (r#"{"x":1}"#.into(), "POP_RANK2".into());
    style.labels.classes = vec![json_like, odd];
    s.project.styles.push(style);
    // The layer's own label field names a field it doesn't have (one deleted under it).
    let id = s.map().layer_by_name("Countries").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().labels.default.field = "deleted".into();

    let mark = s.notice_mark();
    s.run("style.apply", &json!({"layer": "Countries", "name": "foreign"})).unwrap();
    let notes = coded(&s, mark, LossCode::ChangedLabelField);
    assert_eq!(notes.len(), 1, "{:?}", said(&s, mark));
    let note = &notes[0];
    assert!(note.contains("Default labels no field in place of 'NAME_EN'"), "{note}");
    assert!(note.contains("\u{ff5b}\"x\":1\u{ff5d} labels '"), "{note}");
    // Another class takes the first field that looks like a name.
    assert!(note.contains("\u{2039}Null\u{203a} labels '") && note.ends_with("' in place of 'POP_RANK'"), "{note}");
}

/// A layer with a ring through both poles, its area ambiguous.
fn polar() -> Dataset {
    let ring = [(-180.0, 90.0), (180.0, 90.0), (-90.0, -90.0), (90.0, -80.0), (-180.0, 90.0)];
    let mut ds = Dataset::new("Polar", GeometryType::Polygon, vec![]);
    ds.push(Some(Geometry::Polygon(vec![vec![ring.iter().map(|&(x, y)| Coord::new(x, y)).collect()]])), vec![]);
    ds
}

/// A style labelling by `$area` still says when the layer has a ring whose area is ambiguous, from
/// its counts kept, and says nothing of a layer that has none (#4381).
#[test]
fn a_style_reading_area_says_ambiguous_areas_from_the_kept_counts() {
    let mut s = super::world();
    s.run("style.new", &json!({"layer": "Countries", "name": "by area"})).unwrap();
    s.project.styles[0].labels.default.by.text = Some("$area".into());
    let mark = s.notice_mark();
    s.run("style.apply", &json!({"layer": "Countries", "name": "by area"})).unwrap();
    assert!(!said(&s, mark).iter().any(|t| t.contains("area is ambiguous")), "{:?}", said(&s, mark));

    s.map_mut().add_dataset(polar());
    for _ in 0..2 {
        let mark = s.notice_mark();
        s.run("style.apply", &json!({"layer": "Polar", "name": "by area"})).unwrap();
        let notes: Vec<String> = said(&s, mark).into_iter().filter(|t| t.contains("area is ambiguous")).collect();
        assert_eq!(notes.len(), 1, "{:?}", said(&s, mark));
        assert!(notes[0].contains("for 1 ring(s) in 1 feature(s)"), "{notes:?}");
    }
}

/// On a layer whose ambiguous-area cache is cold (and not already ruled out by a cached extent that
/// neither reaches both poles nor spans more than 180° of longitude), `style.apply` and
/// `layer.pasteSymbology` prepare a background read-ahead with progress and Cancel, warm the cache
/// on landing, and skip background work once cached or when such an extent rules it out (#4381,
/// #5280).
#[test]
fn polar_area_symbology_measures_off_window_thread_and_respects_cancel() {
    let mut s = super::world();
    let mut cold_ds = Dataset::new("ColdBox", GeometryType::Polygon, vec![]);
    cold_ds.push(
        Some(Geometry::Polygon(vec![vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)]]])),
        vec![],
    );
    let cold_id = s.map_mut().add_dataset(cold_ds);
    s.run("style.new", &json!({"layer": cold_id, "name": "by area"})).unwrap();
    s.project.styles[0].labels.default.by.text = Some("$area".into());

    // A layer spanning more than 180° of longitude may hold a loop around a pole with no side to
    // read (#5280), so even with a warm extent cache it is scanned, in the background. A layer
    // with a cold extent cache does not walk its rows on the UI thread and schedules the scan in
    // the background; once its extent is warm and rules both out, it needs none.
    let _ = s.map().layer_by_name("Countries").unwrap().extent();
    assert!(crate::cmd::design::measures_ambiguous_areas(&s, "style.apply", &json!({"layer": "Countries", "name": "by area"})));

    assert!(
        crate::cmd::design::measures_ambiguous_areas(&s, "style.apply", &json!({"layer": cold_id, "name": "by area"})),
        "cold extent cache must defer scanning to the background worker"
    );
    let _ = s.map().layer(cold_id).unwrap().extent();
    assert!(
        !crate::cmd::design::measures_ambiguous_areas(&s, "style.apply", &json!({"layer": cold_id, "name": "by area"})),
        "a warm extent that rules out an ambiguous ring skips background scan"
    );

    let polar_id = s.map_mut().add_dataset(polar());
    let apply_params = json!({"layer": polar_id, "name": "by area"});
    assert!(crate::cmd::design::measures_ambiguous_areas(&s, "style.apply", &apply_params));

    // Cancelling the background scan stops `ahead.run` and leaves the layer and cache untouched.
    let ahead = crate::cmd::reads::read_ahead(&mut s, "style.apply", &apply_params).unwrap();
    assert!(ahead.reads());
    let stop = rustgis_analysis::control::Control::stoppable();
    stop.cancel();
    let err = ahead.run(&stop).err().expect("cancelled scan must return Err");
    assert!(err.to_lowercase().contains("cancel"), "{err}");
    assert!(crate::cmd::design::measures_ambiguous_areas(&s, "style.apply", &apply_params), "cancelled scan must not populate the cache");

    // Running to completion populates the cache and emits the ambiguous-area notice.
    let mark = s.notice_mark();
    let ahead = crate::cmd::reads::read_ahead(&mut s, "style.apply", &apply_params).unwrap();
    let done = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
    crate::cmd::reads::read_land(&mut s, done).unwrap();
    let notes: Vec<String> = said(&s, mark).into_iter().filter(|t| t.contains("area is ambiguous")).collect();
    assert_eq!(notes.len(), 1, "{:?}", said(&s, mark));
    assert!(
        !crate::cmd::design::measures_ambiguous_areas(&s, "style.apply", &apply_params),
        "warm cache skips background scan on subsequent applies"
    );

    // `layer.pasteSymbology` also measures an uncached pole-reaching layer off the window thread.
    let polar2 = s.map_mut().add_dataset(polar());
    s.run("layer.copySymbology", &json!({"layer": polar_id})).unwrap();
    let paste_params = json!({"layer": polar2});
    assert!(crate::cmd::design::measures_ambiguous_areas(&s, "layer.pasteSymbology", &paste_params));
    let mark = s.notice_mark();
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.pasteSymbology", &paste_params).unwrap();
    assert!(ahead.reads());
    let done = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
    crate::cmd::reads::read_land(&mut s, done).unwrap();
    let notes: Vec<String> = said(&s, mark).into_iter().filter(|t| t.contains("area is ambiguous")).collect();
    assert_eq!(notes.len(), 1, "{:?}", said(&s, mark));
    assert!(!crate::cmd::design::measures_ambiguous_areas(&s, "layer.pasteSymbology", &paste_params));
}

/// While a background area scan is in flight, changing the active layer, layer selection,
/// symbology clipboard, or layer geometry neither redirects the edit nor falls back to scanning on
/// the window thread; parameterless (`null`) `layer.pasteSymbology` also runs via read-ahead (#4381).
#[test]
fn area_read_ahead_freezes_selectors_clipboard_and_rejects_stale_geometry() {
    let mut s = super::world();
    // 1. Selector freezing for `style.apply` (active layer changes mid-scan).
    let polar_a = s.map_mut().add_dataset(polar());
    let polar_b = s.map_mut().add_dataset(polar());
    s.run("style.new", &json!({"layer": polar_a, "name": "by area"})).unwrap();
    s.project.styles[0].labels.default.by.text = Some("$area".into());
    s.active_layer = Some(polar_a);
    let ahead = crate::cmd::reads::read_ahead(&mut s, "style.apply", &json!({"name": "by area"})).unwrap();
    assert!(ahead.reads());
    s.active_layer = Some(polar_b);
    let done = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
    crate::cmd::reads::read_land(&mut s, done).unwrap();
    assert_eq!(s.map().layer(polar_a).unwrap().labels.default.by.text.as_deref(), Some("$area"));
    assert_eq!(s.map().layer(polar_b).unwrap().labels.default.by.text.as_deref(), None);

    // 2. Stale geometry guard: editing geometry mid-scan refuses landing without mutating symbology.
    let polar_stale = s.map_mut().add_dataset(polar());
    let stale_params = json!({"layer": polar_stale, "name": "by area"});
    let ahead = crate::cmd::reads::read_ahead(&mut s, "style.apply", &stale_params).unwrap();
    let done = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
    s.map_mut().layer_mut(polar_stale).unwrap().geometry_rev += 1;
    let err = crate::cmd::reads::read_land(&mut s, done).unwrap_err();
    assert!(err.contains("changed while checking polygon areas"), "{err}");
    assert_eq!(s.map().layer(polar_stale).unwrap().labels.default.by.text.as_deref(), None);

    // 3. Parameterless (`Value::Null`) `layer.pasteSymbology` freezes selection and ask-time clipboard.
    let polar_target = s.map_mut().add_dataset(polar());
    let polar_other = s.map_mut().add_dataset(polar());
    s.run("layer.copySymbology", &json!({"layer": polar_a})).unwrap();
    s.set_layer_selection(vec![polar_target], Some(polar_target));
    assert!(crate::cmd::design::measures_ambiguous_areas(&s, "layer.pasteSymbology", &serde_json::Value::Null));
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.pasteSymbology", &serde_json::Value::Null).unwrap();
    assert!(ahead.reads());
    // Change selection and overwrite clipboard with a non-area layer before landing.
    s.set_layer_selection(vec![polar_other], Some(polar_other));
    s.run("layer.copySymbology", &json!({"layer": polar_b})).unwrap();
    let done = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
    crate::cmd::reads::read_land(&mut s, done).unwrap();
    assert_eq!(
        s.map().layer(polar_target).unwrap().labels.default.by.text.as_deref(),
        Some("$area"),
        "pending paste must apply the ask-time clipboard to the ask-time selection"
    );
    assert_eq!(s.map().layer(polar_other).unwrap().labels.default.by.text.as_deref(), None);

    // 4. Multi-target paste landing guard checks the copied `look.symbol_by`, not the target's old `symbol_by`.
    let polar_src = s.map_mut().add_dataset(polar());
    s.map_mut().layer_mut(polar_src).unwrap().symbol_by.fill = Some("if($area > 0, '#ff0000', '#00ff00')".into());
    s.run("layer.copySymbology", &json!({"layer": polar_src})).unwrap();
    let polar_cold = s.map_mut().add_dataset(polar());
    let polar_warm = s.map_mut().add_dataset(polar());
    let _ = s.map().layer(polar_warm).unwrap().ambiguous_areas();
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.pasteSymbology", &json!({"layer": [polar_cold, polar_warm]})).unwrap();
    assert!(ahead.reads());
    let done = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
    // Invalidate `polar_warm`'s area cache mid-scan: landing must reject instead of scanning on the UI thread.
    s.map_mut().layer_mut(polar_warm).unwrap().geometry_rev += 1;
    let err = crate::cmd::reads::read_land(&mut s, done).unwrap_err();
    assert!(err.contains("changed while checking polygon areas"), "{err}");
    assert_eq!(s.map().layer(polar_cold).unwrap().symbol_by.fill, None);
    assert_eq!(s.map().layer(polar_warm).unwrap().symbol_by.fill, None);
}

/// A service refresh moving a label class off a field the service no longer gives says so, with
/// the same code; a refresh that moves none says nothing (#4382).
#[test]
fn a_service_refresh_says_which_label_classes_moved_off_a_dropped_field() {
    let server = super::ogc_server::Server::group_fixture();
    let mut s = Session::new(crate::Project::default());
    s.run("service.import", &json!({"url": server.root()})).unwrap();
    let id = s.map().layer_by_name("Places").unwrap().id;
    s.run("labels.class.add", &json!({"layer": id, "name": "Named"})).unwrap();
    let mark = s.notice_mark();
    s.run("service.refresh", &json!({"layer": id})).unwrap();
    assert!(coded(&s, mark, LossCode::ChangedLabelField).is_empty(), "{:?}", said(&s, mark));

    // A field the service no longer gives.
    s.map_mut().layer_mut(id).unwrap().labels.classes[0].field = "dropped".into();
    let mark = s.notice_mark();
    s.run("service.refresh", &json!({"layer": id})).unwrap();
    let notes = coded(&s, mark, LossCode::ChangedLabelField);
    assert_eq!(notes.len(), 1, "{:?}", said(&s, mark));
    assert!(notes[0].contains("the refreshed service layers") && notes[0].contains("Places \u{203a} Named labels"), "{notes:?}");
    assert!(notes[0].ends_with("in place of 'dropped'"), "{notes:?}");
}

/// A service refresh that leaves a class's callout line fields without their columns keeps the
/// setting (the columns may come back) and says its labels are drawn without a line; a class whose
/// fields are still there says nothing (#4558).
#[test]
fn a_service_refresh_keeps_callout_lines_whose_fields_the_service_dropped_and_says_so() {
    let server = super::ogc_server::Server::group_fixture();
    let mut s = Session::new(crate::Project::default());
    s.run("service.import", &json!({"url": server.root()})).unwrap();
    let id = s.map().layer_by_name("Places").unwrap().id;
    let line = |names: [&str; 2]| Some(names.map(String::from));
    // (The fixture has no numeric field, so a refresh that keeps a readable setting can't be shown here.)
    s.map_mut().layer_mut(id).unwrap().labels.enabled = true;
    s.map_mut().layer_mut(id).unwrap().labels.default.callout = Some(60.0);
    s.map_mut().layer_mut(id).unwrap().labels.default.callout_from = line(["dropped_x", "dropped_y"]);
    let mark = s.notice_mark();
    s.run("service.refresh", &json!({"layer": id})).unwrap();
    let notes = coded(&s, mark, LossCode::DroppedCalloutLine);
    assert_eq!(notes.len(), 1, "{:?}", said(&s, mark));
    assert!(notes[0].starts_with("1 label class(es) in the refreshed service layers"), "{notes:?}");
    assert!(notes[0].contains("drawn without a line until the fields return"), "{notes:?}");
    assert!(s.map().layer(id).unwrap().labels.default.callout_from.is_some(), "kept: the fields may come back");
    // Labels that are off draw nothing, so no line is lost and nothing is said.
    s.map_mut().layer_mut(id).unwrap().labels.enabled = false;
    let mark = s.notice_mark();
    s.run("service.refresh", &json!({"layer": id})).unwrap();
    assert!(coded(&s, mark, LossCode::DroppedCalloutLine).is_empty(), "{:?}", said(&s, mark));
}

/// Many classes on missing fields, with long names, are said in a notice of bounded size that the
/// redactor keeps whole: the first five named, the rest counted. A class that named no field says
/// so rather than quoting a blank name.
#[test]
fn a_style_moving_many_label_classes_says_them_in_a_bounded_notice() {
    let mut s = super::world();
    s.run("style.new", &json!({"layer": "Countries", "name": "own"})).unwrap();
    let mut style = s.project.styles[0].clone();
    style.name = "many".into();
    // Default named no field: it labels the layer's own now.
    style.labels.default.field = String::new();
    let mut blank = style.labels.default.clone();
    (blank.name, blank.field) = ("Blank".into(), String::new());
    style.labels.classes = vec![blank];
    for i in 0..60 {
        let mut c = style.labels.default.clone();
        (c.name, c.field) = (format!("{i:02}{}", "\u{754c}".repeat(98)), format!("gone{i}"));
        style.labels.classes.push(c);
    }
    s.project.styles.push(style);
    let mark = s.notice_mark();
    s.run("style.apply", &json!({"layer": "Countries", "name": "many"})).unwrap();
    let notes = coded(&s, mark, LossCode::ChangedLabelField);
    assert_eq!(notes.len(), 1, "{:?}", said(&s, mark));
    let note = &notes[0];
    assert!(note.starts_with("62 label class(es)") && note.ends_with("; and 58 more"), "{note}");
    assert!(note.contains("Blank labels '") && note.contains("in place of no field"), "{note}");
    assert!(note.starts_with("62 label class(es) in style many name a field the layer doesn't have, or none: Default labels '"), "{note}");
    assert!(note.len() < 4096, "{}", note.len());
}
