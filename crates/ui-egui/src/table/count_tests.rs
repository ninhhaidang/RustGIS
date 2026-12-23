//! How many rows Filter rows and Selected only leave, and the line for none (#5414).

use egui::accesskit::Role;
use egui::{Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};
use serde_json::json;

use crate::RustGisApp;

fn parcels(names: &[&str]) -> Dataset {
    let mut ds = Dataset::new("Parcels", GeometryType::Point, vec![Field::new("Name", FieldType::Text)]);
    for name in names {
        ds.push(None, vec![V::Text((*name).into())]);
    }
    ds
}

/// An app whose table shows a layer of three parcels.
fn app() -> (RustGisApp, u32) {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let id = app.session.map_mut().add_dataset(parcels(&["Bravo parcel", "Alpha parcel", "Other lot"]));
    app.session.table_layer = Some(id);
    (app, id)
}

/// The table docked in a window `width` wide.
fn table(app: RustGisApp, width: f32) -> Harness<'static, RustGisApp> {
    let mut h = Harness::builder().with_size(vec2(width, 700.0)).with_step_dt(0.25).build_ui_state(
        |ui, app: &mut RustGisApp| {
            app.logic(&ui.ctx().clone());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h
}

/// The box's text area and its ✕: the text area makes room for the ✕ once there is text, so
/// together they keep the width the box had before.
fn filter_box(h: &Harness<'static, RustGisApp>) -> Rect {
    let input = h.get_by_role(Role::TextInput).rect();
    h.query_all_by_label("Clear")
        .map(|n| n.rect())
        .filter(|r| (r.center().y - input.center().y).abs() < 12.0)
        .fold(input, |rect, clear| rect.union(clear))
}

/// Typed into the filter box, which has the focus, in one frame.
fn typed(h: &mut Harness<'static, RustGisApp>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.step();
}

fn shows(h: &Harness<'static, RustGisApp>, text: &str) -> bool {
    h.query_by_label(text).is_some()
}

fn counts(h: &Harness<'static, RustGisApp>) -> bool {
    h.query_by_label_contains("shown").is_some()
}

#[test]
fn the_toolbar_says_how_many_rows_are_shown() {
    let (app, _) = app();
    let mut h = table(app, 1400.0);
    assert!(!counts(&h), "nothing is left out");
    h.get_by_role(Role::TextInput).click();
    h.run_steps(2);
    typed(&mut h, "  ");
    assert!(!counts(&h), "spaces filter nothing");
    let before = filter_box(&h);
    // In the frame that takes the letters, not one behind them.
    typed(&mut h, "parcel");
    assert!(shows(&h, "2 of 3 rows shown"), "counted as typed");
    h.run_steps(2);
    assert_eq!(filter_box(&h), before, "the box stays where it was");
    assert!(h.ctx.egui_wants_keyboard_input(), "and keeps the cursor");
    assert!(h.get_by_label("2 of 3 rows shown").rect().left() >= before.right(), "after the box");
}

fn run(h: &mut Harness<'static, RustGisApp>, id: &str, params: serde_json::Value) {
    let done = h.state_mut().run(id, params);
    assert!(done.is_ok(), "{done:?}");
    h.run_steps(3);
}

fn filtered(h: &mut Harness<'static, RustGisApp>, text: &str) {
    h.state_mut().table.seed_filter_for_tests(text);
    h.run_steps(3);
}

const NONE: &str = "No rows to show";

#[test]
fn a_table_with_no_rows_left_says_so() {
    let (app, id) = app();
    let mut h = table(app, 1400.0);
    filtered(&mut h, "zzz");
    assert!(shows(&h, "0 of 3 rows shown") && shows(&h, NONE));
    assert!(h.get_by_label(NONE).rect().top() >= h.get_by_label("Name").rect().bottom(), "under the column names");
    filtered(&mut h, "");
    assert!(!counts(&h) && !shows(&h, NONE));

    // Selected only, with nothing selected, then with the filter too.
    h.get_by_label("Selected only").click();
    h.run_steps(3);
    assert!(shows(&h, "0 of 3 rows shown") && shows(&h, NONE));
    run(&mut h, "select.rows", json!({"layer": id, "rows": [0, 2], "mode": "new"}));
    assert!(shows(&h, "2 of 3 rows shown") && !shows(&h, NONE));
    assert!(shows(&h, "2 of 3 selected"));
    filtered(&mut h, "parcel");
    assert!(shows(&h, "1 of 3 rows shown"), "the rows that pass both");
    assert!(shows(&h, "2 of 3 selected"), "the whole selection, hidden rows too");
}

#[test]
fn a_table_with_no_rows_to_begin_with_says_neither() {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let id = app.session.map_mut().add_dataset(parcels(&[]));
    app.session.table_layer = Some(id);
    let mut h = table(app, 1400.0);
    filtered(&mut h, "zzz");
    assert!(!counts(&h) && !shows(&h, NONE));
    h.get_by_label("Selected only").click();
    h.run_steps(3);
    assert!(!counts(&h) && !shows(&h, NONE));
}

#[test]
fn one_row_is_counted_in_the_singular() {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let id = app.session.map_mut().add_dataset(parcels(&["Only lot"]));
    app.session.table_layer = Some(id);
    let mut h = table(app, 1400.0);
    filtered(&mut h, "lot");
    assert!(shows(&h, "1 of 1 row shown"));
    filtered(&mut h, "zzz");
    assert!(shows(&h, "0 of 1 row shown") && shows(&h, NONE));
}

#[test]
fn a_standalone_table_counts_its_rows_too() {
    let (mut app, _) = app();
    let added = app.run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nEcho\nFoxtrot\nGolf\n"}));
    let id = added.ok().and_then(|a| a["id"].as_u64()).and_then(|id| u32::try_from(id).ok());
    assert!(id.is_some(), "a table was added");
    app.session.table_layer = None;
    app.session.table_standalone = id;
    let mut h = table(app, 1400.0);
    filtered(&mut h, "golf");
    assert!(shows(&h, "1 of 3 rows shown") && !shows(&h, NONE));
    filtered(&mut h, "zzz");
    assert!(shows(&h, "0 of 3 rows shown") && shows(&h, NONE));
    filtered(&mut h, "");
    h.get_by_label("Selected only").click();
    h.run_steps(3);
    assert!(shows(&h, "0 of 3 rows shown") && shows(&h, NONE));
    h.get_by_label("Selected only").click();
    h.run_steps(3);
    h.get_by_label("Foxtrot").click();
    h.run_steps(3);
    h.get_by_label("Selected only").click();
    h.run_steps(3);
    assert!(shows(&h, "1 of 3 rows shown") && !shows(&h, NONE));
}

/// Where the toolbar's end, which doesn't scroll, begins.
fn end(h: &Harness<'static, RustGisApp>) -> f32 {
    h.get_by_label("×").rect().left()
}

#[test]
fn a_narrow_toolbar_brings_the_count_into_view_only_on_input() {
    let (app, id) = app();
    let mut h = table(app, 480.0);
    h.get_by_role(Role::TextInput).focus();
    h.run_steps(4);
    typed(&mut h, "parcel");
    h.run_steps(8);
    let count = h.get_by_label("2 of 3 rows shown").rect();
    assert!(count.right() <= end(&h), "the count in view: {count:?}");
    assert!(filter_box(&h).left() >= 0.0, "with the box");

    // Scrolled back to the start, a row selected elsewhere changes the count and scrolls nothing.
    h.state_mut().table.seed_selected_only_for_tests(true);
    h.run_steps(3);
    h.get_by_label("0 of 3 selected").scroll_to_me();
    h.run_steps(8);
    // The selected count's left edge moves only when the toolbar scrolls; the filter box after
    // it also moves when the count's new digits are narrower or wider.
    let before = h.get_by_label("0 of 3 selected").rect();
    run(&mut h, "select.rows", json!({"layer": id, "rows": [0], "mode": "new"}));
    assert!(shows(&h, "1 of 3 rows shown"));
    assert_eq!(h.get_by_label("1 of 3 selected").rect().left(), before.left(), "not scrolled");

    // Ticking Selected only brings it back into view.
    h.state_mut().table.seed_selected_only_for_tests(false);
    h.state_mut().table.seed_filter_for_tests("");
    h.run_steps(3);
    h.get_by_label("1 of 3 selected").scroll_to_me();
    h.run_steps(8);
    h.get_by_label("Selected only").click_accesskit();
    h.run_steps(8);
    let count = h.get_by_label("1 of 3 rows shown").rect();
    assert!(count.right() <= end(&h), "ticked: {count:?}");
}

#[test]
fn a_toolbar_too_narrow_for_both_keeps_the_box_in_view() {
    let (app, _) = app();
    let mut h = table(app, 300.0);
    h.get_by_role(Role::TextInput).focus();
    h.run_steps(4);
    typed(&mut h, "parcel");
    h.run_steps(8);
    assert!(shows(&h, "2 of 3 rows shown"));
    let shown = filter_box(&h);
    assert!(shown.left() >= 0.0 && shown.right() <= end(&h), "{shown:?}");
}

#[test]
fn a_filter_that_leaves_nothing_doesnt_shrink_the_panel() {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let names: Vec<String> = (0..200).map(|i| format!("Lot {i}")).collect();
    let id = app.session.map_mut().add_dataset(parcels(&names.iter().map(String::as_str).collect::<Vec<_>>()));
    app.session.table_layer = Some(id);
    let mut h = table(app, 1400.0);
    let before = filter_box(&h);
    for text in ["Lot 19", "zzz", ""] {
        filtered(&mut h, text);
        assert_eq!(filter_box(&h), before, "{text:?}");
    }
    // Selected only, with nothing selected, then off again.
    for left in [true, false] {
        h.get_by_label("Selected only").click();
        h.run_steps(3);
        assert_eq!(shows(&h, NONE), left);
        assert_eq!(filter_box(&h), before, "Selected only {left}");
    }
}
