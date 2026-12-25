//! The wheel scrolls the rows from anywhere beside them, not only over the columns (#5677), and the
//! sideways scroll bar sits at the pane's foot, not on the last row (#5675).

use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};

use crate::RustGisApp;

const WIDTH: f32 = 1400.0;
/// The docked pane's bottom edge: the window's height less the harness's margin.
const FOOT: f32 = 700.0 - 8.0;

/// The table docked, showing a layer of 100 rows with `fields` text columns.
fn docked(fields: usize) -> Harness<'static, RustGisApp> {
    docked_rows(fields, 100)
}

/// [`docked`] with `rows` rows.
fn docked_rows(fields: usize, rows: usize) -> Harness<'static, RustGisApp> {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let schema = (0..fields).map(|c| Field::new(format!("c{c}"), FieldType::Text)).collect();
    let mut ds = Dataset::new("Lakes", GeometryType::Point, schema);
    for row in 0..rows {
        ds.push(None, (0..fields).map(|c| V::Text(format!("c{c} row {row}"))).collect());
    }
    app.session.table_layer = Some(app.session.map_mut().add_dataset(ds));
    let mut h = Harness::builder().with_size(vec2(WIDTH, 700.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            app.logic(&ui.ctx().clone());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

/// Turns the wheel down with the mouse at `x`, level with the second row.
fn wheel_at(h: &mut Harness<'static, RustGisApp>, x: f32) {
    let y = h.get_by_label("c0 row 1").rect().center().y;
    h.hover_at(pos2(x, y));
    h.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, -220.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: MouseWheelSource::Wheel,
    });
    h.run_steps(20);
}

#[test]
fn the_wheel_scrolls_the_rows_beside_narrow_columns() {
    // Over the columns, in the blank part beside them, and near the pane's right edge.
    for x in [150.0, 800.0, WIDTH - 20.0] {
        let mut h = docked(2);
        assert!(h.get_by_label("c1").rect().right() < 400.0, "the columns leave most of the pane blank");
        assert!(h.query_by_label("c0 row 0").is_some());
        wheel_at(&mut h, x);
        assert!(h.query_by_label("c0 row 0").is_none(), "the wheel at x = {x} didn't scroll the rows");
    }
}

#[test]
fn a_wide_table_still_scrolls_both_ways() {
    let mut h = docked(30);
    let left = h.get_by_label("c0").rect().left();
    wheel_at(&mut h, 800.0);
    assert!(h.query_by_label("c0 row 0").is_none(), "down");
    let y = h.get_by_label("c1").rect().center().y + 60.0;
    h.hover_at(pos2(800.0, y));
    h.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(-300.0, 0.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: MouseWheelSource::Wheel,
    });
    h.run_steps(20);
    assert!(h.query_by_label("c0").is_none_or(|c| c.rect().left() < left - 100.0), "sideways");
}

/// Filling the pane must not make narrow columns wider than it, with a sideways scroll to nowhere.
#[test]
fn narrow_columns_have_nothing_to_scroll_to_sideways() {
    let mut h = docked(2);
    let left = h.get_by_label("c0").rect().left();
    let y = h.get_by_label("c0 row 1").rect().center().y;
    h.hover_at(pos2(800.0, y));
    h.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(-300.0, 0.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: MouseWheelSource::Wheel,
    });
    h.run_steps(20);
    assert_eq!(h.get_by_label("c0").rect().left(), left);
}

#[test]
fn the_sideways_bar_of_few_rows_is_at_the_foot_of_the_pane() {
    let mut h = docked_rows(30, 2);
    // The lower edge of the last row is the row's.
    let last = h.get_by_label("c0 row 1").rect().center();
    let edge = pos2(200.0, last.y + 9.0);
    h.hover_at(edge);
    h.run_steps(20);
    h.drag_at(edge);
    h.drop_at(edge);
    h.run_steps(4);
    let id = h.state().session.table_layer.unwrap();
    assert_eq!(h.state().session.map().layer(id).unwrap().selection, [1], "the click went to a bar");

    // The bar is dragged at the pane's foot.
    let left = h.get_by_label("c1").rect().left();
    let from = pos2(200.0, FOOT - 3.0);
    h.hover_at(from);
    h.run_steps(20);
    h.drag_at(from);
    h.run_steps(2);
    h.hover_at(from + vec2(100.0, 0.0));
    h.run_steps(2);
    h.drop_at(from + vec2(100.0, 0.0));
    h.run_steps(4);
    assert!(h.query_by_label("c1").is_none_or(|c| c.rect().left() < left - 100.0), "no bar at the pane's foot");
}

#[test]
fn with_no_rows_left_the_line_saying_so_stays_in_the_pane() {
    let mut h = docked_rows(30, 2);
    h.state_mut().table.seed_filter_for_tests("zzz");
    h.run_steps(4);
    let line = h.get_by_label("No rows to show").rect();
    assert!(line.top() >= h.get_by_label("c0").rect().bottom(), "under the column names: {line:?}");
    assert!(line.bottom() <= FOOT, "in sight: {line:?}");
}
