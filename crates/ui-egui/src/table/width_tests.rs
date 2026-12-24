//! The columns' widths (#5412): each column's own as columns move, hide, come and go, each table's
//! own, and kept until another project is opened.

use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};
use serde_json::{Value, json};

use crate::RustGisApp;

type Table = Harness<'static, RustGisApp>;

/// What is between two columns' widths: a margin on each side of the line that is dragged.
const GAP: f32 = 9.0;

/// 40 rows, more than the table has room for, each cell its field's name and its row's number.
fn dataset(name: &str, fields: &[&str]) -> Dataset {
    let schema = fields.iter().map(|f| Field::new(*f, FieldType::Text)).collect();
    let mut ds = Dataset::new(name, GeometryType::Point, schema);
    for row in 0..40 {
        ds.push(None, fields.iter().map(|f| V::Text(format!("{f} {row}"))).collect());
    }
    ds
}

/// An app whose table shows a layer of lakes, with fields Name, Catchment and Depth.
fn app() -> (RustGisApp, u32) {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let id = app.session.map_mut().add_dataset(dataset("Lakes", &["Name", "Catchment", "Depth"]));
    app.session.table_layer = Some(id);
    (app, id)
}

/// The table docked in a window wide enough for all its columns.
fn docked(app: RustGisApp) -> Table {
    let mut h = Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            app.logic(&ui.ctx().clone());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

/// The widths of columns side by side whose headers start at `lefts`, all but the last one's.
pub(super) fn between(lefts: &[f32]) -> Vec<i32> {
    lefts.windows(2).map(|pair| (pair[1] - pair[0] - GAP).round() as i32).collect()
}

/// The widths of the columns headed `names`, as they stand side by side, all but the last one's.
pub(super) fn widths(h: &Table, names: &[&str]) -> Vec<i32> {
    let lefts: Vec<f32> = names.iter().map(|name| h.get_by_label(name).rect().left()).collect();
    between(&lefts)
}

/// The mouse pressed at `from`, moved and let go at `to`, a frame for each.
pub(super) fn drag(h: &mut Table, from: Pos2, to: Pos2) {
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.hover_at(from);
    h.event(button(from, true));
    h.hover_at(from.lerp(to, 0.5));
    h.hover_at(to);
    h.event(button(to, false));
    h.run_steps(4);
}

/// The right edge of the column headed `name`, `width` wide.
fn edge(h: &Table, name: &str, width: f32) -> Pos2 {
    let header = h.get_by_label(name).rect();
    pos2(header.left() + width + GAP / 2.0, header.center().y)
}

/// Drags the right edge of the column headed `name`, `from` wide, to make it `to` wide.
pub(super) fn drag_column(h: &mut Table, name: &str, from: f32, to: f32) {
    let (from, to) = (edge(h, name, from), edge(h, name, to));
    drag(h, from, to);
}

/// Picks `action` in the menu of the column headed `name`.
fn pick(h: &mut Table, name: &str, action: &str) {
    h.get_by_label(name).click_secondary();
    h.run_steps(2);
    h.get_by_label(action).click();
    h.run_steps(4);
}

fn run(h: &mut Table, id: &str, params: Value) {
    let done = h.state_mut().run(id, params);
    assert!(done.is_ok(), "{done:?}");
    h.run_steps(3);
}

#[test]
fn a_column_moved_takes_its_width_along() {
    let mut h = docked(app().0);
    assert_eq!(widths(&h, &["Feature ID", "Name", "Catchment", "Depth"]), [90, 120, 120], "the starting widths");
    drag_column(&mut h, "Name", 120.0, 200.0);
    assert_eq!(widths(&h, &["Feature ID", "Name", "Catchment", "Depth"]), [90, 200, 120], "Name was widened");

    pick(&mut h, "Name", "Move Right");
    assert_eq!(widths(&h, &["Feature ID", "Catchment", "Name", "Depth"]), [90, 120, 200], "Name moved right");
    // The edges are dragged where they are now.
    drag_column(&mut h, "Catchment", 120.0, 70.0);
    assert_eq!(widths(&h, &["Feature ID", "Catchment", "Name", "Depth"]), [90, 70, 200], "Catchment was narrowed");
    pick(&mut h, "Name", "Move Left");
    assert_eq!(widths(&h, &["Feature ID", "Name", "Catchment", "Depth"]), [90, 200, 70], "Name moved back");
}

#[test]
fn a_column_hidden_keeps_its_width_and_leaves_the_others_theirs() {
    let mut h = docked(app().0);
    drag_column(&mut h, "Feature ID", 90.0, 140.0);
    drag_column(&mut h, "Name", 120.0, 200.0);
    drag_column(&mut h, "Catchment", 120.0, 70.0);
    assert_eq!(widths(&h, &["Feature ID", "Name", "Catchment", "Depth"]), [140, 200, 70]);

    pick(&mut h, "Catchment", "Hide Column");
    assert_eq!(widths(&h, &["Feature ID", "Name", "Depth"]), [140, 200], "Catchment is hidden");
    drag_column(&mut h, "Name", 200.0, 160.0);
    pick(&mut h, "Name", "Show All Columns");
    assert_eq!(widths(&h, &["Feature ID", "Name", "Catchment", "Depth"]), [140, 160, 70], "Catchment is back");
    drag_column(&mut h, "Catchment", 70.0, 100.0);
    assert_eq!(widths(&h, &["Feature ID", "Name", "Catchment", "Depth"]), [140, 160, 100], "Catchment was widened");
}

/// The kept widths of every table shown are gone through in each frame: only those changed are kept.
#[test]
fn only_a_width_that_was_changed_is_kept() {
    let mut h = docked(app().0);
    let kept = |h: &Table| -> Vec<(String, i32)> {
        let view = h.state().table.views.values().next().unwrap();
        let name = |field: &Option<(String, usize)>| field.as_ref().map_or("Feature ID", |(name, _)| name).to_string();
        view.widths.iter().map(|(field, width)| (name(field), width.round() as i32)).collect()
    };
    assert!(kept(&h).is_empty(), "as the table starts: {:?}", kept(&h));
    drag_column(&mut h, "Name", 120.0, 200.0);
    assert_eq!(kept(&h), [("Name".to_string(), 200)]);
    drag_column(&mut h, "Name", 200.0, 120.0);
    assert_eq!(widths(&h, &["Feature ID", "Name", "Catchment"]), [90, 120], "the starting width again");
    assert!(kept(&h).is_empty(), "so nothing is kept: {:?}", kept(&h));
}

/// A field deleted and added again is another column, at the starting width, as it starts visible.
#[test]
fn a_field_added_or_deleted_leaves_the_other_columns_widths() {
    let (app, id) = app();
    let mut h = docked(app);
    drag_column(&mut h, "Name", 120.0, 200.0);
    drag_column(&mut h, "Catchment", 120.0, 70.0);
    run(&mut h, "edit.addField", json!({"layer": id, "name": "Area", "type": "text"}));
    assert_eq!(widths(&h, &["Feature ID", "Name", "Catchment", "Depth", "Area"]), [90, 200, 70, 120], "Area was added");
    drag_column(&mut h, "Depth", 120.0, 150.0);
    run(&mut h, "edit.deleteField", json!({"layer": id, "field": "Name"}));
    assert_eq!(widths(&h, &["Feature ID", "Catchment", "Depth", "Area"]), [90, 70, 150], "Name was deleted");

    // With no frame drawn in between.
    h.state_mut().run("edit.deleteField", json!({"layer": id, "field": "Catchment"})).unwrap();
    for name in ["Catchment", "Inflow"] {
        h.state_mut().run("edit.addField", json!({"layer": id, "name": name, "type": "text"})).unwrap();
    }
    h.run_steps(3);
    assert_eq!(widths(&h, &["Feature ID", "Depth", "Area", "Catchment", "Inflow"]), [90, 150, 120, 120], "Catchment was added again");
}

#[test]
fn each_table_has_its_own_widths() {
    let (mut app, lakes) = app();
    // Tables with as many columns as the lakes'.
    let rivers = app.session.map_mut().add_dataset(dataset("Rivers", &["River", "Source", "Mouth"]));
    let towns = app.session.project.add_table(dataset("Towns", &["Town", "Mayor", "State"]));
    let mut h = docked(app);
    let open = |h: &mut Table, layer: Option<u32>, table: Option<u32>| {
        h.state_mut().session.table_layer = layer;
        h.state_mut().session.table_standalone = table;
        h.run_steps(3);
    };
    drag_column(&mut h, "Feature ID", 90.0, 140.0);
    drag_column(&mut h, "Name", 120.0, 200.0);

    open(&mut h, Some(rivers), None);
    assert_eq!(widths(&h, &["Feature ID", "River", "Source", "Mouth"]), [90, 120, 120], "the rivers' starting widths");
    drag_column(&mut h, "Source", 120.0, 70.0);
    open(&mut h, None, Some(towns));
    assert_eq!(widths(&h, &["Feature ID", "Town", "Mayor", "State"]), [90, 120, 120], "a standalone table's");
    drag_column(&mut h, "Town", 120.0, 160.0);

    open(&mut h, Some(lakes), None);
    assert_eq!(widths(&h, &["Feature ID", "Name", "Catchment", "Depth"]), [140, 200, 120], "the lakes' as they were left");
    open(&mut h, Some(rivers), None);
    assert_eq!(widths(&h, &["Feature ID", "River", "Source", "Mouth"]), [90, 120, 70], "the rivers'");
    open(&mut h, None, Some(towns));
    assert_eq!(widths(&h, &["Feature ID", "Town", "Mayor", "State"]), [90, 160, 120], "the towns'");
}

/// The new project's table takes the same id and has the same fields.
#[test]
fn another_project_starts_with_the_starting_widths() {
    let towns = |app: &mut RustGisApp| {
        let id = app.session.project.add_table(dataset("Towns", &["Town", "Mayor", "State"]));
        app.session.table_standalone = Some(id);
        id
    };
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let id = towns(&mut app);
    let mut h = docked(app);
    drag_column(&mut h, "Town", 120.0, 200.0);
    assert_eq!(widths(&h, &["Feature ID", "Town", "Mayor", "State"]), [90, 200, 120]);
    h.state_mut().session.run("project.new", &json!({})).unwrap();
    assert_eq!(towns(h.state_mut()), id);
    h.run_steps(3);
    assert_eq!(widths(&h, &["Feature ID", "Town", "Mayor", "State"]), [90, 120, 120], "in another project");
}

/// A double-click on a column's edge fits the column to its text, a width kept as a dragged one is.
#[test]
fn a_column_fitted_by_a_double_click_keeps_that_width() {
    let mut h = docked(app().0);
    drag_column(&mut h, "Catchment", 120.0, 300.0);
    let at = edge(&h, "Catchment", 300.0);
    h.hover_at(at);
    h.step();
    // Both clicks in one frame: the harness's frames are too long for a double-click over several.
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([true, false, true, false].map(button));
    h.run_steps(3);
    let fitted = widths(&h, &["Feature ID", "Name", "Catchment", "Depth"])[2];
    assert!((50..120).contains(&fitted), "fitted to {fitted}");

    pick(&mut h, "Catchment", "Move Left");
    assert_eq!(widths(&h, &["Feature ID", "Catchment", "Name", "Depth"]), [90, fitted, 120], "Catchment moved left");
    // No column is made narrower than the smallest width.
    drag_column(&mut h, "Name", 120.0, 10.0);
    assert_eq!(widths(&h, &["Feature ID", "Catchment", "Name", "Depth"]), [90, fitted, 50], "Name was narrowed");
}

#[test]
fn the_rows_stay_where_they_are_scrolled_as_a_column_is_moved_or_hidden() {
    let mut h = docked(app().0);
    let on_rows = h.get_by_label("Name 2").rect().center();
    h.hover_at(on_rows);
    h.step();
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, -10.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    h.run_steps(8);
    assert!(h.query_by_label("Name 2").is_none(), "scrolled away from the first rows");
    let row = (0..40).map(|i| format!("Name {i}")).find(|row| h.query_by_label(row).is_some()).unwrap();
    let top = |h: &Table| h.get_by_label(&row).rect().top();
    let before = top(&h);
    for (name, action) in [("Name", "Move Right"), ("Name", "Move Left"), ("Catchment", "Hide Column"), ("Name", "Show All Columns")] {
        pick(&mut h, name, action);
        assert_eq!(top(&h), before, "{row} after {action} on {name}");
    }
}
