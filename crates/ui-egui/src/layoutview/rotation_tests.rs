//! Tests of the Rotation field in the Format pane, for every element that turns.

use crate::RustGisApp;
use egui::accesskit::{Action, ActionData, ActionRequest, Role};
use egui::vec2;
use egui_kittest::kittest::{NodeT, Queryable};
use rustgis_engine::map::layout::{ElementKind, Profile, ProfileSide};
use serde_json::{Value, json};

type Harness = egui_kittest::Harness<'static, RustGisApp>;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// The Format pane of a new element added with `params` to a new layout: the harness, the
/// layout's place and the element's id. `after` is set on it first.
fn pane(params: Value, after: Value) -> (Harness, usize, u32) {
    let mut app = RustGisApp::with_sample();
    if params["kind"] == "bivariate" {
        let two = "case when pop_est < 5000000 then '1' else '2' end || '-' || case when name < 'K' then '1' else '2' end";
        app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "expression": two})).unwrap();
    }
    app.run("layout.new", json!({"name": "Turned"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().id;
    let id = if params.is_null() {
        frame
    } else {
        let mut p = params;
        p["layout"] = json!(li);
        app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32
    };
    if !after.is_null() {
        let mut p = after;
        p["layout"] = json!(li);
        p["element"] = json!(id);
        app.run("layout.update", p).unwrap();
    }
    (open(app, id), li, id)
}

/// The Format pane of element `id` of the layout on screen, selected.
fn open(mut app: RustGisApp, id: u32) -> Harness {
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
    h
}

fn turn(h: &Harness, li: usize, id: u32) -> f64 {
    h.state().session.project.layouts[li].element(id).unwrap().rotation()
}

fn set(h: &mut Harness, value: f64) {
    let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Rotation").accesskit_node().locate();
    h.event(egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::SetValue,
        target_tree: tree,
        target_node: node,
        data: Some(ActionData::NumericValue(value)),
    }));
    h.run_steps(3);
}

/// Every kind that turns, as `layout.addElement` takes it.
fn turning() -> Vec<Value> {
    vec![
        json!({"kind": "text", "text": "A"}),
        json!({"kind": "northArrow"}),
        json!({"kind": "picture", "image": PNG}),
        json!({"kind": "scaleBar"}),
        json!({"kind": "legend"}),
        json!({"kind": "colorbar"}),
        json!({"kind": "bivariate"}),
        json!({"kind": "table", "layer": "Countries"}),
        json!({"kind": "chart", "layer": "Countries", "field": "pop_est"}),
        json!({"kind": "rectangle", "x": 10, "y": 10, "w": 30, "h": 20}),
        json!({"kind": "ellipse", "x": 10, "y": 10, "w": 30, "h": 20}),
    ]
}

#[test]
fn every_element_that_turns_has_a_rotation_field() {
    for params in turning() {
        let kind = params["kind"].as_str().unwrap().to_string();
        let (mut h, li, id) = pane(params, Value::Null);
        let undo = h.state().session.undo_depth();
        set(&mut h, 30.0);
        assert_eq!(turn(&h, li, id), 30.0, "{kind}");
        assert_eq!(h.state().session.undo_depth(), undo + 1, "{kind}: one step");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(turn(&h, li, id), 0.0, "{kind}: undone");
    }
}

#[test]
fn a_profile_has_a_rotation_field() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Turned"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let l = &mut app.session.project.layouts[li];
    let frame = l.first_frame().unwrap();
    let e = l.element(frame).unwrap();
    let at = (e.x, e.y, e.w, e.h);
    let profile = Profile::new(frame, "A".into(), "DEM".into(), ProfileSide::Bottom);
    let id = l.add("Profile", profile.rect(at), ElementKind::Profile(profile));
    let mut h = open(app, id);
    let undo = h.state().session.undo_depth();
    set(&mut h, 30.0);
    assert_eq!(turn(&h, li, id), 30.0);
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(turn(&h, li, id), 0.0, "undone");
}

#[test]
fn dragging_the_field_is_one_step_for_that_element_only() {
    let (mut h, li, id) = pane(json!({"kind": "legend"}), Value::Null);
    let others = |h: &Harness| {
        h.state().session.project.layouts[li].elements.iter().filter(|e| e.id != id).map(|e| e.rotation()).collect::<Vec<_>>()
    };
    let (before, undo) = (others(&h), h.state().session.undo_depth());
    let from = h.get_by_role_and_label(Role::SpinButton, "Rotation").rect().center();
    let press =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.event(egui::Event::PointerMoved(from));
    h.event(press(from, true));
    h.run_steps(2);
    for step in 1..=5 {
        h.event(egui::Event::PointerMoved(from + vec2(8.0 * step as f32, 0.0)));
        h.run_steps(2);
    }
    assert_eq!(h.state().session.undo_depth(), undo, "nothing sent while it is held");
    h.event(press(from + vec2(40.0, 0.0), false));
    h.run_steps(3);
    assert!(turn(&h, li, id) > 0.0, "{}", turn(&h, li, id));
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one step");
    assert_eq!(others(&h), before);
}

#[test]
fn a_quick_turn_is_one_step_and_re_clicking_the_current_turn_is_none() {
    let (mut h, li, id) = pane(json!({"kind": "legend"}), Value::Null);
    let undo = h.state().session.undo_depth();
    h.get_by_label("0°").click();
    h.run_steps(3);
    assert_eq!(h.state().session.undo_depth(), undo, "already level");
    h.get_by_label("90°").click();
    h.run_steps(3);
    assert_eq!(turn(&h, li, id), 90.0);
    assert_eq!(h.state().session.undo_depth(), undo + 1);
}

#[test]
fn a_text_keeps_one_rotation_field_in_its_own_kind() {
    let (mut h, li, id) = pane(json!({"kind": "text", "text": "A"}), Value::Null);
    assert_eq!(h.query_all_by_role_and_label(Role::SpinButton, "Rotation").count(), 1);
    h.get_by_label("90°").click();
    h.run_steps(3);
    match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::Text { rotation, .. } => assert_eq!(*rotation, 90.0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn map_frames_and_lines_have_no_rotation_field() {
    for (params, own) in [
        (Value::Null, "Bearing"),
        (json!({"kind": "line", "x": 10, "y": 10, "w": 30, "h": 20}), "Angle"),
        (json!({"kind": "arrow", "angle": 0, "length": 40}), "Angle"),
    ] {
        let (h, _, _) = pane(params, Value::Null);
        assert!(h.query_by_role_and_label(Role::SpinButton, "Rotation").is_none(), "{own}");
        assert!(h.query_by_role_and_label(Role::SpinButton, own).is_some(), "{own}");
    }
}

#[test]
fn a_locked_element_takes_no_turn() {
    let (h, _, _) = pane(json!({"kind": "legend"}), json!({"locked": true}));
    assert!(h.get_by_role_and_label(Role::SpinButton, "Rotation").accesskit_node().is_disabled());
}

#[test]
fn a_turn_set_past_a_full_circle_shows_within_it() {
    let (h, _, _) = pane(json!({"kind": "rectangle", "x": 10, "y": 10, "w": 30, "h": 20, "rotation": 450}), Value::Null);
    assert_eq!(h.get_by_role_and_label(Role::SpinButton, "Rotation").accesskit_node().numeric_value(), Some(90.0));
}

/// The Format pane of an element of `kind` turned to `turn`, the pane `width` points wide with its margins, as
/// the right pane draws it.
fn pane_of_width(kind: &str, width: f32, turn: f64) -> Harness {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Narrow"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let added = app.run("layout.addElement", json!({"layout": li, "kind": kind, "rotation": turn})).unwrap();
    app.layout.selected = added["element"].as_u64().map(|v| v as u32);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(width, 2400.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            super::follow_project(app);
            let t = crate::theme::Tokens::get(ui.ctx());
            let room = ui.max_rect();
            let mut body = ui.new_child(egui::UiBuilder::new().max_rect(room).layout(*ui.layout()));
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut body, |ui| {
                egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| super::format::format(app, ui, &t));
            });
        },
        app,
    );
    h.run_steps(8);
    h
}

/// At the narrowest the Format pane can be dragged to (260 points) the row wraps and none of it is
/// cut off, with a long value in the field; with room to spare it stays on one line.
#[test]
fn the_rotation_row_fits_the_pane() {
    for (kind, below, role) in [("legend", "Title", Role::TextInput), ("northArrow", "Style", Role::ComboBox)] {
        let h = pane_of_width(kind, 260.0, -135.5);
        let next = h.get_by_role_and_label(role, below).rect();
        let field = h.get_by_role_and_label(Role::SpinButton, "Rotation").rect();
        assert!(field.max.x <= 260.0, "{kind}: field {field:?}");
        assert!(h.get_by_label("-90°").rect().min.y > field.max.y, "{kind}: the quick buttons share the field's line, {field:?}");
        for quick in ["0°", "90°", "-90°"] {
            let r = h.get_by_label(quick).rect();
            assert!(r.max.x <= 260.0 && r.min.x >= 0.0, "{kind}: {quick} {r:?}");
            // Wrapped onto a second line, it is still above the next row (#3757).
            assert!(r.max.y <= next.min.y, "{kind}: {quick} {r:?} on {below} {next:?}");
        }
    }
    let h = pane_of_width("northArrow", 360.0, 30.0);
    let field = h.get_by_role_and_label(Role::SpinButton, "Rotation").rect();
    let last = h.get_by_label("-90°").rect();
    assert!(last.max.x <= 360.0 && last.center().y == field.center().y, "{field:?} {last:?}");
}
