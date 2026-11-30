//! Tests of a table's Columns section in the Format pane (#3409).

use crate::RustGisApp;
use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use rustgis_engine::map::layout::ElementKind;
use serde_json::{Value, json};

type Harness = egui_kittest::Harness<'static, RustGisApp>;

/// The Format pane of a new table of Countries, its Columns section open: the harness, the
/// layout's place, the table's id and the layer's fields. `extra` fields are added to the layer
/// first, and `params` set on the table.
fn columns(extra: u32, params: Value) -> (Harness, usize, u32, Vec<String>) {
    let mut app = RustGisApp::with_sample();
    for i in 0..extra {
        app.run("edit.addField", json!({"layer": "Countries", "name": format!("extra{i:02}"), "type": "text"})).unwrap();
    }
    app.run("layout.new", json!({"name": "Table"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let added = app.run("layout.addElement", json!({"layout": li, "kind": "table", "layer": "Countries"})).unwrap();
    let id = added["element"].as_u64().unwrap() as u32;
    let mut p = params;
    p["layout"] = json!(li);
    p["element"] = json!(id);
    app.run("layout.update", p).unwrap();
    let fields = app.session.map().layer_by_name("Countries").unwrap().dataset.fields.iter().map(|f| f.name.clone()).collect();
    app.layout.selected = Some(id);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            let layout = app.session.project.layouts[li].clone();
            egui::ScrollArea::vertical().show(ui, |ui| super::format::properties(app, ui, &layout, li));
        },
        app,
    );
    h.run_steps(3);
    // A table with chosen fields opens it already.
    if h.query_by_label("Select All").is_none() {
        h.get_by_label("Columns").click();
        h.run_steps(10);
    }
    (h, li, id, fields)
}

/// The fields the table keeps.
fn kept(h: &Harness, li: usize, id: u32) -> Vec<String> {
    match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::Table { fields, .. } => fields.clone(),
        k => panic!("{k:?}"),
    }
}

/// Whether the box of field `name` is listed, and ticked.
fn ticked(h: &Harness, name: &str) -> Option<bool> {
    let node = h.query_by_role_and_label(Role::CheckBox, name)?;
    Some(node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True))
}

fn disabled(h: &Harness, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().is_disabled()
}

fn box_disabled(h: &Harness, name: &str) -> bool {
    h.get_by_role_and_label(Role::CheckBox, name).accesskit_node().is_disabled()
}

/// Clicks the button `label`: one undo step.
fn press(h: &mut Harness, label: &str) {
    let depth = h.state().session.undo_depth();
    h.get_by_label(label).click();
    h.run_steps(3);
    assert_eq!(h.state().session.undo_depth(), depth + 1, "{label}: one undo step");
}

/// Ticks or unticks the field `name`: one undo step.
fn tick(h: &mut Harness, name: &str) {
    let depth = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::CheckBox, name).click();
    h.run_steps(3);
    assert_eq!(h.state().session.undo_depth(), depth + 1, "{name}: one undo step");
}

/// The filter box, if the section shows one.
fn filter<'a>(h: &'a egui_kittest::Harness<'_, RustGisApp>) -> Option<egui_kittest::Node<'a>> {
    h.query_by_role_and_label(Role::TextInput, "Filter fields")
}

fn type_filter(h: &mut Harness, text: &str) {
    filter(h).unwrap().focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.run_steps(2);
    filter(h).unwrap().type_text(text);
    h.run_steps(3);
}

#[test]
fn a_table_without_fields_lists_every_one_ticked() {
    let (h, li, id, fields) = columns(0, json!({}));
    assert!(fields.len() > 1);
    for f in &fields {
        assert_eq!(ticked(&h, f), Some(true), "{f}");
    }
    let top = |f: &str| h.get_by_role_and_label(Role::CheckBox, f).rect().top();
    assert!(fields.windows(2).all(|w| top(&w[0]) < top(&w[1])), "in the layer's order");
    assert!(h.query_by_label("Reset").is_none());
    assert_eq!(filter(&h).is_some(), fields.len() > 8);
    assert!(disabled(&h, "Select All") && disabled(&h, "Select None"), "none can be left out at once");
    assert!(kept(&h, li, id).is_empty());
}

#[test]
fn unticking_keeps_the_others_and_ticking_back_gives_every_field() {
    let (mut h, li, id, fields) = columns(0, json!({}));
    tick(&mut h, &fields[0]);
    assert_eq!(kept(&h, li, id), fields[1..]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert!(kept(&h, li, id).is_empty());
    // Ticked back at the end, the order isn't the layer's: the list stays.
    tick(&mut h, &fields[0]);
    tick(&mut h, &fields[0]);
    let mut moved = fields[1..].to_vec();
    moved.push(fields[0].clone());
    assert_eq!(kept(&h, li, id), moved);
    // The last one unticked and ticked again ends in the layer's order.
    h.state_mut().run("layout.update", json!({"layout": li, "element": id, "fields": fields[..fields.len() - 1]})).unwrap();
    h.run_steps(3);
    tick(&mut h, fields.last().unwrap());
    assert!(kept(&h, li, id).is_empty());
}

#[test]
fn ticked_fields_move_and_unticked_ones_do_not() {
    let (_, _, _, all) = columns(0, json!({}));
    let [a, b, c] = [&all[0], &all[1], &all[2]];
    let (mut h, li, id, _) = columns(0, json!({"fields": [b, a]}));
    assert_eq!(ticked(&h, c), Some(false));
    assert!(disabled(&h, &format!("Move {b} up")), "the first ticked");
    assert!(disabled(&h, &format!("Move {a} down")), "the last ticked");
    assert!(disabled(&h, &format!("Move {c} up")) && disabled(&h, &format!("Move {c} down")));
    press(&mut h, &format!("Move {a} up"));
    assert_eq!(kept(&h, li, id), [a.clone(), b.clone()]);
    press(&mut h, &format!("Move {a} down"));
    assert_eq!(kept(&h, li, id), [b.clone(), a.clone()]);
    press(&mut h, "Reset");
    assert!(kept(&h, li, id).is_empty());
    assert!(h.query_by_label("Reset").is_none());
}

#[test]
fn the_last_ticked_field_stays_ticked() {
    let (_, _, _, all) = columns(0, json!({}));
    let (h, ..) = columns(0, json!({"fields": [all[1]]}));
    assert!(box_disabled(&h, &all[1]));
    assert!(!box_disabled(&h, &all[0]));
    assert!(disabled(&h, "Select None"));
    assert!(!disabled(&h, "Select All"));
}

/// Over eight fields the section filters them; the buttons and arrows act on those shown.
#[test]
fn fields_are_filtered_by_name() {
    let (_, _, _, all) = columns(9, json!({}));
    let (mut h, li, id, _) = columns(9, json!({"fields": ["extra01", all[0], "extra00"]}));
    type_filter(&mut h, "no such field");
    assert!(h.query_by_label("No fields match your search.").is_some());
    assert!(h.query_by_label("Select All").is_none() && h.query_by_label("Select None").is_none());
    type_filter(&mut h, " EXTRA0 ");
    assert_eq!(ticked(&h, &all[0]), None);
    // Over the hidden field between them.
    press(&mut h, "Move extra00 up");
    assert_eq!(kept(&h, li, id), ["extra00".to_string(), all[0].clone(), "extra01".to_string()]);
    press(&mut h, "Select None");
    assert_eq!(kept(&h, li, id), [all[0].clone()]);
    press(&mut h, "Select All");
    let mut expected = vec![all[0].clone()];
    expected.extend((0..9).map(|i| format!("extra{i:02}")));
    assert_eq!(kept(&h, li, id), expected);
}

/// A field the layer has lost stays listed and ticked, others change around it, and unticking
/// removes it.
#[test]
fn a_field_the_layer_lost_is_listed_ticked() {
    let (_, _, _, all) = columns(1, json!({}));
    let (mut h, li, id, _) = columns(1, json!({"fields": ["extra00", all[0]]}));
    h.state_mut().run("edit.deleteField", json!({"layer": "Countries", "field": "extra00"})).unwrap();
    h.run_steps(3);
    assert_eq!(ticked(&h, "extra00"), Some(true));
    tick(&mut h, &all[1]);
    assert_eq!(kept(&h, li, id), ["extra00".to_string(), all[0].clone(), all[1].clone()]);
    press(&mut h, "Move extra00 down");
    assert_eq!(kept(&h, li, id), [all[0].clone(), "extra00".to_string(), all[1].clone()]);
    tick(&mut h, "extra00");
    assert_eq!(kept(&h, li, id), [all[0].clone(), all[1].clone()]);
    assert_eq!(ticked(&h, "extra00"), None);
}

/// A field added under another case has its own row; the lost one keeps its name and its place.
#[test]
fn a_lost_field_is_not_listed_as_one_of_another_case() {
    let (_, _, _, all) = columns(1, json!({}));
    let (mut h, li, id, _) = columns(1, json!({"fields": ["extra00", all[0]]}));
    h.state_mut().run("edit.deleteField", json!({"layer": "Countries", "field": "extra00"})).unwrap();
    h.state_mut().run("edit.addField", json!({"layer": "Countries", "name": "EXTRA00", "type": "text"})).unwrap();
    h.run_steps(3);
    assert_eq!(ticked(&h, "extra00"), Some(true));
    assert_eq!(ticked(&h, "EXTRA00"), Some(false));
    press(&mut h, "Move extra00 down");
    assert_eq!(kept(&h, li, id), [all[0].clone(), "extra00".to_string()]);
}

#[test]
fn another_layer_lists_its_own_fields_and_a_lost_one_shows_no_section() {
    let (mut h, li, id, countries) = columns(0, json!({}));
    h.state_mut().run("layout.update", json!({"layout": li, "element": id, "layer": "Cities"})).unwrap();
    h.run_steps(3);
    let cities: Vec<String> =
        h.state().session.map().layer_by_name("Cities").unwrap().dataset.fields.iter().map(|f| f.name.clone()).collect();
    assert!(cities.iter().all(|f| ticked(&h, f) == Some(true)));
    assert!(countries.iter().filter(|f| !cities.contains(f)).all(|f| ticked(&h, f).is_none()));
    h.state_mut().session.map_mut().layers.retain(|l| l.name != "Cities");
    h.run_steps(3);
    assert!(h.query_by_label("Columns").is_none() && h.query_by_label("Select All").is_none());
}

/// What the table keeps of its order: the sort field, descending and selected rows only.
fn order(h: &Harness, li: usize, id: u32) -> (Option<String>, bool, bool) {
    match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::Table { sort, descending, selected_only, .. } => (sort.clone(), *descending, *selected_only),
        k => panic!("{k:?}"),
    }
}

/// Sort by, Descending and Selected only change the table, each in one undo step; without a sort
/// there is nothing to turn round (#3409).
#[test]
fn rows_are_sorted_and_limited_to_the_selection_from_the_pane() {
    let (mut h, li, id, fields) = columns(0, json!({}));
    assert!(disabled(&h, "Descending"));
    let depth = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::ComboBox, "Sort by").click();
    h.run_steps(3);
    // The field's own row in the open list, not its Columns box.
    h.get_by_role_and_label(Role::Button, &fields[1]).click();
    h.run_steps(3);
    assert_eq!(order(&h, li, id), (Some(fields[1].clone()), false, false));
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    press(&mut h, "Descending");
    press(&mut h, "Selected only");
    assert_eq!(order(&h, li, id), (Some(fields[1].clone()), true, true));
    h.get_by_role_and_label(Role::ComboBox, "Sort by").click();
    h.run_steps(3);
    press(&mut h, "None");
    assert_eq!(order(&h, li, id), (None, true, true));
    // Left on, it can still be turned off.
    press(&mut h, "Descending");
    assert!(disabled(&h, "Descending"));
}
