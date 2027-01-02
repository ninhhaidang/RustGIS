//! Tests of a map frame's Shape row in the Format pane (#3457).

use crate::RustGisApp;
use egui::Key;
use egui::accesskit::{Action, ActionData, ActionRequest, Role};
use egui::vec2;
use egui_kittest::kittest::{NodeT, Queryable};
use rustgis_engine::map::layout::{ElementKind, FrameShape};
use serde_json::json;

type Harness = egui_kittest::Harness<'static, RustGisApp>;

/// The Format pane of a new layout's map frame, selected: the harness, the layout's place and the
/// frame's id.
fn pane() -> (Harness, usize, u32) {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Shaped"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().id;
    app.layout.selected = Some(id);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 2400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            super::follow_project(app);
            let t = crate::theme::Tokens::get(ui.ctx());
            egui::ScrollArea::vertical().show(ui, |ui| super::format::format(app, ui, &t));
        },
        app,
    );
    h.run_steps(3);
    (h, li, id)
}

fn shape(h: &Harness, li: usize, id: u32) -> FrameShape {
    match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::MapFrame { shape, .. } => shape.clone(),
        other => panic!("{other:?}"),
    }
}

/// Picks `option` in the Shape box's list.
fn pick(h: &mut Harness, option: &str) {
    pick_in(h, "Shape", option);
}

/// Picks `option` in the list of the box labelled `row`.
fn pick_in(h: &mut Harness, row: &str, option: &str) {
    h.get_by_role_and_label(Role::ComboBox, row).click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, option).click();
    h.run_steps(3);
}

/// The Shape box offers the map's polygon layers next to the rectangle, circle and ellipse; one
/// picked shapes the frame by its polygons, a filter typed narrows them, and a rectangle brings
/// the frame's box back, each one undo step.
#[test]
fn a_frame_is_shaped_by_a_layer_from_its_format_pane() {
    let (mut h, li, id) = pane();
    assert!(h.query_by_role_and_label(Role::TextInput, "Filter").is_none(), "no filter for a rectangle");
    let depth = h.state().session.undo_depth();
    pick(&mut h, "Polygons of Countries");
    assert_eq!(shape(&h, li, id), FrameShape::Layer { layer: "Countries".into(), filter: None, buffer: 0.0, selected_only: false });
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Shape").value().as_deref(), Some("Polygons of Countries"));
    // Picking the shape it has changes nothing.
    pick(&mut h, "Polygons of Countries");
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    h.get_by_label("Filter").focus();
    h.run_steps(2);
    h.get_by_label("Filter").type_text("  NAME = 'Brazil' ");
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    let brazil = FrameShape::Layer { layer: "Countries".into(), filter: Some("NAME = 'Brazil'".into()), buffer: 0.0, selected_only: false };
    assert_eq!(shape(&h, li, id), brazil);
    // Picking its layer again keeps the filter.
    pick(&mut h, "Polygons of Countries");
    assert_eq!(shape(&h, li, id), brazil);
    pick(&mut h, "Circle");
    assert_eq!(shape(&h, li, id), FrameShape::Circle);
    pick(&mut h, "Circle");
    assert!(h.query_by_role_and_label(Role::TextInput, "Filter").is_none());
    pick(&mut h, "Rectangle");
    assert_eq!(shape(&h, li, id), FrameShape::Rectangle);
    assert_eq!(h.state().session.undo_depth(), depth + 4);
}

/// A frame's pane lists its map's themes once it has one (#4887): picking one makes the frame follow
/// it, and the first choice brings the map's layers back, each one undo step.
#[test]
fn a_frame_follows_a_theme_picked_in_its_format_pane() {
    let (mut h, li, id) = pane();
    let theme = |h: &Harness| h.state().session.project.layouts[li].element(id).unwrap().kind.theme().map(str::to_string);
    assert!(h.query_by_role_and_label(Role::ComboBox, "Map theme").is_none(), "nothing to pick");
    h.state_mut().run("map.theme.add", json!({"name": "Dry"})).unwrap();
    h.run_steps(3);
    let depth = h.state().session.undo_depth();
    pick_in(&mut h, "Map theme", "Dry");
    assert_eq!(theme(&h).as_deref(), Some("Dry"));
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Map theme").value().as_deref(), Some("Dry"));
    pick_in(&mut h, "Map theme", "None (as the map)");
    assert_eq!(theme(&h), None);
    assert_eq!(h.state().session.undo_depth(), depth + 2);
}

/// Only layers a frame can take its shape from are offered: not points or lines.
#[test]
fn the_shape_box_offers_only_polygon_layers() {
    let (mut h, _, _) = pane();
    h.get_by_role_and_label(Role::ComboBox, "Shape").click();
    h.run_steps(3);
    let offered: Vec<String> =
        h.query_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label()).filter(|l| l.starts_with("Polygons of ")).collect();
    let polygons: Vec<String> = h
        .state()
        .session
        .map()
        .layers
        .iter()
        .filter(|l| l.geometry_type() == rustgis_engine::data::GeometryType::Polygon)
        .map(|l| format!("Polygons of {}", l.name))
        .collect();
    assert!(!offered.is_empty());
    assert_eq!(offered, polygons);
}

/// A filter typed and not yet sent, when the pane saves its drafts (the pane closed, the selection
/// changed, a print started), is saved with the frame's layer rather than dropped.
#[test]
fn a_typed_filter_is_saved_with_the_drafts() {
    let (mut h, li, id) = pane();
    pick(&mut h, "Polygons of Countries");
    h.get_by_label("Filter").focus();
    h.run_steps(2);
    h.get_by_label("Filter").type_text("NAME = 'Chile'");
    h.run_steps(2);
    super::commit_drafts(h.state_mut());
    assert_eq!(
        shape(&h, li, id),
        FrameShape::Layer { layer: "Countries".into(), filter: Some("NAME = 'Chile'".into()), buffer: 0.0, selected_only: false }
    );
}

/// Sets the Buffer box to `mm`, as a screen reader does.
fn set_buffer(h: &mut Harness, mm: f64) {
    let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Buffer").accesskit_node().locate();
    h.event(egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::SetValue,
        target_tree: tree,
        target_node: node,
        data: Some(ActionData::NumericValue(mm)),
    }));
    h.run_steps(3);
}

/// Types `filter` in the Filter box, left focused and unsent.
fn type_filter(h: &mut Harness, filter: &str) {
    h.get_by_label("Filter").focus();
    h.run_steps(2);
    h.get_by_label("Filter").type_text(filter);
    h.run_steps(2);
}

/// The Buffer box sets how far the outline is widened, or narrowed, keeping the filter; the
/// filter, sent or saved with the drafts, and another layer keep the buffer, and a buffer is
/// kept within the widest.
#[test]
fn a_frames_buffer_is_set_from_its_format_pane_and_kept() {
    let (mut h, li, id) = pane();
    assert!(h.query_by_role_and_label(Role::SpinButton, "Buffer").is_none(), "no buffer for a rectangle");
    pick(&mut h, "Polygons of Countries");
    let shaped = |layer: &str, filter: Option<&str>, buffer: f64| FrameShape::Layer {
        layer: layer.into(),
        filter: filter.map(str::to_string),
        buffer,
        selected_only: false,
    };
    set_buffer(&mut h, 3.0);
    assert_eq!(shape(&h, li, id), shaped("Countries", None, 3.0));
    type_filter(&mut h, "NAME = 'Brazil'");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(shape(&h, li, id), shaped("Countries", Some("NAME = 'Brazil'"), 3.0), "the filter keeps the buffer");
    set_buffer(&mut h, -1.5);
    assert_eq!(shape(&h, li, id), shaped("Countries", Some("NAME = 'Brazil'"), -1.5), "the buffer keeps the filter");
    h.get_by_label("Filter").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.get_by_label("Filter").type_text("NAME = 'Chile'");
    h.run_steps(2);
    super::commit_drafts(h.state_mut());
    assert_eq!(shape(&h, li, id), shaped("Countries", Some("NAME = 'Chile'"), -1.5), "the saved draft keeps the buffer");
    h.run_steps(3);
    pick(&mut h, "Polygons of Lakes");
    assert_eq!(shape(&h, li, id), shaped("Lakes", None, -1.5), "another layer keeps the buffer");
    set_buffer(&mut h, 500.0);
    assert_eq!(shape(&h, li, id), shaped("Lakes", None, 100.0));
}

/// **Selected only** keeps the frame to the layer's selected features (#5083), one undo step, and
/// the filter and the buffer, set or saved with the drafts, keep it; another layer starts without it.
#[test]
fn a_frame_takes_only_the_selected_features_from_its_format_pane() {
    let (mut h, li, id) = pane();
    assert!(h.query_by_role_and_label(Role::CheckBox, "Selected only").is_none(), "not for a rectangle");
    pick(&mut h, "Polygons of Countries");
    let shaped = |layer: &str, filter: Option<&str>, buffer: f64, selected_only: bool| FrameShape::Layer {
        layer: layer.into(),
        filter: filter.map(str::to_string),
        buffer,
        selected_only,
    };
    type_filter(&mut h, "NAME = 'Brazil'");
    h.key_press(Key::Enter);
    h.run_steps(3);
    set_buffer(&mut h, 3.0);
    let depth = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::CheckBox, "Selected only").click();
    h.run_steps(3);
    assert_eq!(shape(&h, li, id), shaped("Countries", Some("NAME = 'Brazil'"), 3.0, true));
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    set_buffer(&mut h, -1.5);
    assert_eq!(shape(&h, li, id), shaped("Countries", Some("NAME = 'Brazil'"), -1.5, true), "the buffer keeps it");
    h.get_by_label("Filter").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.get_by_label("Filter").type_text("NAME = 'Chile'");
    h.run_steps(2);
    super::commit_drafts(h.state_mut());
    assert_eq!(shape(&h, li, id), shaped("Countries", Some("NAME = 'Chile'"), -1.5, true), "the saved draft keeps it");
    h.run_steps(3);
    pick(&mut h, "Polygons of Lakes");
    assert_eq!(shape(&h, li, id), shaped("Lakes", None, -1.5, false));
}

/// A screen reader can focus Buffer and set it in one frame, while a filter is typed but not sent:
/// the filter is sent as its box loses the focus, and the buffer is set with it.
#[test]
fn a_buffer_set_as_the_filter_loses_the_focus_keeps_the_filter_typed() {
    let (mut h, li, id) = pane();
    pick(&mut h, "Polygons of Countries");
    type_filter(&mut h, "NAME = 'Brazil'");
    h.key_press(Key::Enter);
    h.run_steps(3);
    type_filter(&mut h, "x");
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.get_by_label("Filter").type_text("NAME = 'Chile'");
    h.run_steps(2);
    let brazil = FrameShape::Layer { layer: "Countries".into(), filter: Some("NAME = 'Brazil'".into()), buffer: 0.0, selected_only: false };
    assert_eq!(shape(&h, li, id), brazil, "the typed filter isn't sent yet");
    // Put in one frame's input: the harness gives each event it queues a frame of its own.
    let (target_node, target_tree) = h.get_by_role_and_label(Role::SpinButton, "Buffer").accesskit_node().locate();
    for (action, data) in [(Action::Focus, None), (Action::SetValue, Some(ActionData::NumericValue(3.0)))] {
        let request = ActionRequest { action, target_tree, target_node, data };
        h.input_mut().events.push(egui::Event::AccessKitActionRequest(request));
    }
    h.run_steps(3);
    let chile = FrameShape::Layer { layer: "Countries".into(), filter: Some("NAME = 'Chile'".into()), buffer: 3.0, selected_only: false };
    assert_eq!(shape(&h, li, id), chile);
}
