//! Sorting by several columns: a Shift-click on a header sorts within the columns before it
//! (#5419).

use egui::{Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};

use crate::RustGisApp;

type Table = Harness<'static, RustGisApp>;

/// The table docked under the map, showing five cities in no order. Rows 1 and 4 tie on
/// Continent and Pop, so only Name can order them.
fn table() -> Table {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let fields = vec![Field::new("Continent", FieldType::Text), Field::new("Pop", FieldType::Integer), Field::new("Name", FieldType::Text)];
    let mut ds = Dataset::new("Cities", GeometryType::Point, fields);
    for (continent, pop, name) in [("Europe", 10, "a"), ("Asia", 30, "b"), ("Europe", 50, "c"), ("Asia", 20, "d"), ("Asia", 30, "e")] {
        ds.push(None, vec![V::Text(continent.into()), V::Int(pop), V::Text(name.into())]);
    }
    let id = app.session.map_mut().add_dataset(ds);
    app.session.table_layer = Some(id);
    let mut h = Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
        |ui, app: &mut RustGisApp| {
            app.logic(&ui.ctx().clone());
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h
}

/// Clicks the widget labelled `header` and lets the table redraw.
fn click(h: &mut Table, header: &str) {
    h.get_by_label(header).click();
    h.run_steps(3);
}

/// Clicks the widget labelled `header` with Shift held.
fn shift_click(h: &mut Table, header: &str) {
    h.get_by_label(header).click_modifiers(Modifiers::SHIFT);
    h.run_steps(3);
}

/// The rows as the sorted table shows them.
fn rows(h: &Table) -> &[usize] {
    &h.state().table.row_order.as_ref().expect("the rows are sorted").indices
}

/// Shift-click adds, reverses and removes a column of the sort; a plain click starts over.
#[test]
fn shift_click_sorts_within_the_first_column() {
    let mut h = table();
    click(&mut h, "Continent");
    assert_eq!(rows(&h), [1, 3, 4, 0, 2]);

    // Added last, ascending: each arrow has its place in the order.
    shift_click(&mut h, "Pop");
    assert_eq!(rows(&h), [3, 1, 4, 0, 2], "by population within each continent");
    h.get_by_label("Continent ↑1");
    h.get_by_label("Pop ↑2");

    // A third column orders what ties on both.
    shift_click(&mut h, "Name");
    shift_click(&mut h, "Name ↑3");
    assert_eq!(rows(&h), [3, 4, 1, 0, 2]);
    shift_click(&mut h, "Name ↓3");
    assert_eq!(rows(&h), [3, 1, 4, 0, 2]);
    h.get_by_label("Name");

    // Shift-clicked again a column is reversed, and once more it leaves the sort.
    shift_click(&mut h, "Pop ↑2");
    assert_eq!(rows(&h), [1, 4, 3, 2, 0]);
    shift_click(&mut h, "Pop ↓2");
    assert_eq!(rows(&h), [1, 3, 4, 0, 2]);
    h.get_by_label("Continent ↑");
    h.get_by_label("Pop");

    // A plain click after a sort by several columns sorts by its column alone, ascending.
    shift_click(&mut h, "Pop");
    click(&mut h, "Continent ↑1");
    assert_eq!(rows(&h), [1, 3, 4, 0, 2]);
    h.get_by_label("Continent ↑");
    h.get_by_label("Pop");
    shift_click(&mut h, "Pop");
    click(&mut h, "Pop ↑2");
    assert_eq!(rows(&h), [0, 3, 1, 4, 2]);
    h.get_by_label("Pop ↑");
    h.get_by_label("Continent");

    // With nothing sorted, a Shift-click does what a click does.
    click(&mut h, "Pop ↑");
    click(&mut h, "Pop ↓");
    assert!(h.state().table.row_order.is_none(), "unsorted");
    shift_click(&mut h, "Name");
    assert_eq!(rows(&h), [0, 1, 2, 3, 4]);
    h.get_by_label("Name ↑");
}

/// Hide Column takes only the hidden column out of the sort.
#[test]
fn hiding_a_sorted_column_keeps_the_rest_of_the_sort() {
    let mut h = table();
    click(&mut h, "Continent");
    shift_click(&mut h, "Pop");
    h.get_by_label("Continent ↑1").click_secondary();
    h.run_steps(2);
    click(&mut h, "Hide Column");
    assert_eq!(rows(&h), [0, 3, 1, 4, 2], "still by population");
    h.get_by_label("Pop ↑").click_secondary();
    h.run_steps(2);
    click(&mut h, "Hide Column");
    assert!(h.state().table.row_order.is_none(), "no sorted column is left");
}

/// A Shift-click on a header sorts without extending a text selection onto it.
#[test]
fn shift_click_on_a_header_selects_no_text() {
    let mut h = table();
    click(&mut h, "Continent");
    shift_click(&mut h, "Pop");
    let selected = h.ctx.with_plugin(|s: &mut egui::text_selection::LabelSelectionState| s.has_selection());
    assert_eq!(selected, Some(false), "no header text is highlighted");
}
