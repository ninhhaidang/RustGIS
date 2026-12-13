//! Tests of a map frame's Shape row in the Format pane (#3457).

use crate::RustGisApp;
use egui::Key;
use egui::accesskit::Role;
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
    h.get_by_role_and_label(Role::ComboBox, "Shape").click();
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
    assert_eq!(shape(&h, li, id), FrameShape::Layer { layer: "Countries".into(), filter: None });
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
    let brazil = FrameShape::Layer { layer: "Countries".into(), filter: Some("NAME = 'Brazil'".into()) };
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
    assert_eq!(shape(&h, li, id), FrameShape::Layer { layer: "Countries".into(), filter: Some("NAME = 'Chile'".into()) });
}
