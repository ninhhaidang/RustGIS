//! Tests of the text a Format box keeps when its command refuses it (#3348).

use crate::RustGisApp;
use egui::{Key, Modifiers, vec2};
use rustgis_engine::map::layout::ElementKind;
use serde_json::json;

/// The Format pane of element `id` of layout `li`, run as the app does: the pane, then the end of
/// the frame ([`super::save_drafts`]).
fn format_harness(mut app: RustGisApp, li: usize, id: u32) -> egui_kittest::Harness<'static, RustGisApp> {
    app.layout.selected = Some(id);
    let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let layout = app.session.project.layouts[li].clone();
            egui::ScrollArea::vertical().show(ui, |ui| super::properties(app, ui, &layout, li));
            app.layout.drawn = app.layout.selected.map(|id| (li, id));
            super::save_drafts(app);
        },
        app,
    );
    h.run_steps(2);
    h
}

/// A new layout with one element added by `params`: its place and the element's id.
fn layout_with(params: serde_json::Value) -> (RustGisApp, usize, u32) {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Refused"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let mut p = params;
    p["layout"] = json!(li);
    let id = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    (app, li, id)
}

/// Types `text` after what the box labelled `label` holds, and leaves the box.
fn type_and_leave(h: &mut egui_kittest::Harness<'_, RustGisApp>, label: &str, text: &str) {
    use egui_kittest::kittest::Queryable;
    h.get_by_label(label).focus();
    h.run_steps(2);
    h.get_by_label(label).type_text(text);
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
}

fn box_value(h: &egui_kittest::Harness<'_, RustGisApp>, label: &str) -> String {
    use egui_kittest::kittest::Queryable;
    h.get_by_label(label).value().unwrap_or_default()
}

fn subtitle_of(app: &RustGisApp, li: usize, id: u32) -> String {
    match &app.session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::Legend { subtitle, .. } => subtitle.clone(),
        k => panic!("{k:?}"),
    }
}

/// A box whose text the command refuses keeps it, to be corrected, and applies it once it fits
/// (#3348).
#[test]
fn a_refused_subtitle_stays_in_its_box_until_it_fits() {
    let (app, li, id) = layout_with(json!({"kind": "legend"}));
    let mut h = format_harness(app, li, id);
    let (depth, mark) = (h.state().session.undo_depth(), h.state().session.notice_mark());
    let long = "a".repeat(201);
    type_and_leave(&mut h, "Subtitle", &long);
    assert_eq!(subtitle_of(h.state(), li, id), "", "refused");
    assert_eq!(box_value(&h, "Subtitle"), long, "kept to be corrected");
    assert_eq!(h.state().session.undo_depth(), depth);
    let errors = h.state().session.notices_since(mark).iter().filter(|n| n.error).count();
    assert_eq!(errors, 1, "said once: {:?}", h.state().session.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
    // One character less: it applies, and nothing is left kept.
    {
        use egui_kittest::kittest::Queryable;
        h.get_by_label("Subtitle").focus();
    }
    h.run_steps(2);
    h.key_press(Key::End);
    h.key_press(Key::Backspace);
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(subtitle_of(h.state(), li, id), "a".repeat(200));
    assert!(h.state().layout.sent.is_empty());
}

/// A text the command takes leaves nothing kept (#3348).
#[test]
fn an_accepted_title_is_not_kept() {
    use egui_kittest::kittest::Queryable;
    let (app, li, id) = layout_with(json!({"kind": "legend", "title": "Mine"}));
    let mut h = format_harness(app, li, id);
    let mark = h.state().session.notice_mark();
    type_and_leave(&mut h, "Title", " 2");
    assert!(
        matches!(&h.state().session.project.layouts[li].element(id).unwrap().kind, ElementKind::Legend { title, .. } if title == "Mine 2")
    );
    assert_eq!(box_value(&h, "Title"), "Mine 2");
    assert!(h.state().layout.sent.is_empty());
    // Spaces alone around a name change nothing: the box shows the name again.
    let name = box_value(&h, "Name");
    type_and_leave(&mut h, "Name", " ");
    assert_eq!(box_value(&h, "Name"), name);
    assert!(h.state().layout.sent.is_empty());
    // A blank name is ignored by the command: the box shows the name again too.
    h.get_by_label("Name").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.run_steps(2);
    assert_eq!(box_value(&h, "Name"), "", "emptied");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(box_value(&h, "Name"), name);
    assert!(h.state().layout.sent.is_empty());
    assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 0);
}

/// The kept text gives way to a value set elsewhere, to another element's selection and to another
/// project (#3348).
#[test]
fn a_refused_text_gives_way_to_a_new_value_selection_or_project() {
    use egui_kittest::kittest::Queryable;
    let long = "a".repeat(201);
    // Set elsewhere: a script, an agent, an undo.
    let (app, li, id) = layout_with(json!({"kind": "legend"}));
    let mut h = format_harness(app, li, id);
    type_and_leave(&mut h, "Subtitle", &long);
    h.state_mut().run("layout.update", json!({"layout": li, "element": id, "subtitle": "Elsewhere"})).unwrap();
    h.run_steps(2);
    assert_eq!(box_value(&h, "Subtitle"), "Elsewhere");
    assert!(h.state().layout.sent.is_empty());
    // Another element selected: the refused text is dropped, never sent again.
    let (mut app, li, id) = layout_with(json!({"kind": "legend"}));
    let p = json!({"layout": li, "kind": "text", "text": "Other"});
    let other = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    let mut h = format_harness(app, li, id);
    type_and_leave(&mut h, "Subtitle", &long);
    let mark = h.state().session.notice_mark();
    h.state_mut().layout.selected = Some(other);
    h.run_steps(3);
    h.state_mut().layout.selected = Some(id);
    h.run_steps(3);
    assert_eq!(h.get_by_label("Subtitle").value().unwrap_or_default(), "");
    assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 0);
    // A capture saves the text still being typed: refused, it stays in its box.
    h.get_by_label("Subtitle").focus();
    h.run_steps(2);
    h.get_by_label("Subtitle").type_text(&long);
    h.run_steps(2);
    h.state_mut().run("ui.captureLayout", json!(null)).unwrap();
    h.run_steps(2);
    assert_eq!(h.get_by_label("Subtitle").value().unwrap_or_default(), long);
    h.key_press(Key::Enter);
    h.run_steps(3);
    // Another project.
    type_and_leave(&mut h, "Subtitle", &long);
    assert!(!h.state().layout.sent.is_empty());
    h.state_mut().run("project.new", json!({})).unwrap();
    assert!(h.state().layout.sent.is_empty());
}

/// The text element's box and a box with a hint keep a refused text too (#3348).
#[test]
fn a_refused_text_and_unit_label_stay_in_their_boxes() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let (app, li, id) = layout_with(json!({"kind": "text", "text": "a".repeat(rustgis_engine::map::layout::MAX_TEXT_CHARS)}));
    let mut h = format_harness(app, li, id);
    let text_box = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        h.query_all_by_role(Role::MultilineTextInput).next().unwrap().value().unwrap_or_default()
    };
    h.query_all_by_role(Role::MultilineTextInput).next().unwrap().focus();
    h.run_steps(2);
    h.query_all_by_role(Role::MultilineTextInput).next().unwrap().type_text("b");
    h.run_steps(2);
    // Enter adds a line in this box: leave it by focusing the Name box.
    h.get_by_label("Name").focus();
    h.run_steps(3);
    assert_eq!(text_box(&h).chars().count(), rustgis_engine::map::layout::MAX_TEXT_CHARS + 1, "kept to be corrected");
    assert!(
        matches!(&h.state().session.project.layouts[li].element(id).unwrap().kind, ElementKind::Text { text, .. } if *text == "a".repeat(rustgis_engine::map::layout::MAX_TEXT_CHARS))
    );

    let (mut app, li, _) = layout_with(json!({"kind": "text"}));
    let p = json!({"layout": li, "kind": "scaleBar"});
    let bar = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    let mut h = format_harness(app, li, bar);
    let long = "u".repeat(101);
    type_and_leave(&mut h, "Unit label", &long);
    assert_eq!(box_value(&h, "Unit label"), long);
    assert!(matches!(&h.state().session.project.layouts[li].element(bar).unwrap().kind, ElementKind::ScaleBar { unit_label: None, .. }));
}

/// A refused text goes with the field that showed it: a mode that hides the field drops it, so it
/// doesn't come back with a value like the one it was typed over (#3348).
#[test]
fn a_refused_text_goes_with_the_field_that_showed_it() {
    use egui_kittest::kittest::Queryable;
    let (app, li, id) = layout_with(json!({"kind": "scaleBar"}));
    let mut h = format_harness(app, li, id);
    type_and_leave(&mut h, "Unit label", &"u".repeat(101));
    assert!(!h.state().layout.sent.is_empty());
    for _ in 0..2 {
        h.get_by_label("Show unit label").click();
        h.run_steps(3);
    }
    assert_eq!(box_value(&h, "Unit label"), "");
}

/// A section line's name box and the grid's coordinate system box keep a refused text too (#3348).
#[test]
fn a_refused_section_name_and_grid_crs_stay_in_their_boxes() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Refused"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let elements = &app.session.project.layouts[li].elements;
    let id = elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().id;
    for direction in ["horizontal", "vertical"] {
        app.run("layout.addElement", json!({"layout": li, "kind": "section", "frame": id, "direction": direction})).unwrap();
    }
    app.run("layout.update", json!({"layout": li, "element": id, "grid": {"type": "measured"}})).unwrap();
    let mut h = format_harness(app, li, id);
    // The second line's box: each has its own.
    let names = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        h.query_all_by_role_and_label(Role::TextInput, "Name").map(|n| n.value().unwrap_or_default()).collect::<Vec<_>>()
    };
    let before = names(&h);
    h.query_all_by_role_and_label(Role::TextInput, "Name").last().unwrap().focus();
    h.run_steps(2);
    h.query_all_by_role_and_label(Role::TextInput, "Name").last().unwrap().type_text(&"s".repeat(21));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    let after = names(&h);
    assert_eq!(after.len(), before.len());
    assert_eq!(&after[..after.len() - 1], &before[..before.len() - 1], "the other boxes show their own");
    assert_eq!(after.last().unwrap(), &format!("{}{}", before.last().unwrap(), "s".repeat(21)), "kept to be corrected");
    h.get_by_role_and_label(Role::TextInput, "Coordinate system").focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Coordinate system").type_text("not a system");
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Coordinate system").value().unwrap_or_default(), "not a system");
    assert!(
        matches!(&h.state().session.project.layouts[li].element(id).unwrap().kind, ElementKind::MapFrame { grid: Some(g), .. } if g.crs.is_none())
    );
}

/// A text refused as it is saved for an element no longer shown is not kept at all: showing the
/// element again, the next frame, shows its value (#3348).
#[test]
fn a_text_refused_after_its_element_is_left_is_not_kept() {
    use egui_kittest::kittest::Queryable;
    let (mut app, li, id) = layout_with(json!({"kind": "legend"}));
    let p = json!({"layout": li, "kind": "text", "text": "Other"});
    let other = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    let mut h = format_harness(app, li, id);
    h.get_by_label("Subtitle").focus();
    h.run_steps(2);
    h.get_by_label("Subtitle").type_text(&"a".repeat(201));
    h.run_steps(2);
    let mark = h.state().session.notice_mark();
    h.state_mut().layout.selected = Some(other);
    h.run_steps(1);
    assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1, "sent and refused");
    assert!(h.state().layout.sent.is_empty());
}

/// A refused text whose box is focused again and left by selecting another element is not sent, or
/// said, a second time (#3348).
#[test]
fn a_refused_text_left_by_selecting_another_element_is_said_once() {
    use egui_kittest::kittest::Queryable;
    let (mut app, li, id) = layout_with(json!({"kind": "legend"}));
    let p = json!({"layout": li, "kind": "text", "text": "Other"});
    let other = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    let mut h = format_harness(app, li, id);
    type_and_leave(&mut h, "Subtitle", &"a".repeat(201));
    h.get_by_label("Subtitle").focus();
    h.run_steps(2);
    assert!(!h.state().layout.typing.is_empty(), "focused again, unchanged");
    let mark = h.state().session.notice_mark();
    h.state_mut().layout.selected = Some(other);
    h.run_steps(3);
    assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 0);
    assert!(h.state().layout.typing.is_empty() && h.state().layout.sent.is_empty());
}

/// A refused text follows its layout when the layouts change, as the text being typed does: left
/// again, it isn't sent or said a second time (#3348).
#[test]
fn a_refused_text_follows_its_layout_when_the_layouts_change() {
    use egui_kittest::kittest::Queryable;
    let (app, li, id) = layout_with(json!({"kind": "legend"}));
    let mut h = format_harness(app, li, id);
    let long = "a".repeat(201);
    type_and_leave(&mut h, "Subtitle", &long);
    h.get_by_label("Subtitle").focus();
    h.run_steps(2);
    let mark = h.state().session.notice_mark();
    // As an agent or a script does, through the session: the pane keeps showing the element.
    h.state_mut().session.run("layout.new", &json!({"name": "Another"})).unwrap();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 0);
    assert_eq!(box_value(&h, "Subtitle"), long);
}

/// A capture leaves a section line's name and a grid's coordinate system being typed in their
/// boxes, to be saved when they are left (#3348).
#[test]
fn a_capture_leaves_a_section_name_and_grid_crs_being_typed() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Capture"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let elements = &app.session.project.layouts[li].elements;
    let id = elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().id;
    app.run("layout.addElement", json!({"layout": li, "kind": "section", "frame": id})).unwrap();
    app.run("layout.update", json!({"layout": li, "element": id, "grid": {"type": "measured"}})).unwrap();
    let mut h = format_harness(app, li, id);
    let section = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        h.query_all_by_role_and_label(Role::TextInput, "Name").last().unwrap().value().unwrap_or_default()
    };
    let before = section(&h);
    h.query_all_by_role_and_label(Role::TextInput, "Name").last().unwrap().focus();
    h.run_steps(2);
    h.query_all_by_role_and_label(Role::TextInput, "Name").last().unwrap().type_text("x");
    h.run_steps(2);
    h.state_mut().run("ui.captureLayout", json!(null)).unwrap();
    h.run_steps(2);
    assert_eq!(section(&h), format!("{before}x"), "still being typed");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(section(&h), format!("{before}x"), "saved");
    let crs = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").value().unwrap_or_default()
    };
    h.get_by_role_and_label(Role::TextInput, "Coordinate system").focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Coordinate system").type_text("EPSG:32632");
    h.run_steps(2);
    h.state_mut().run("ui.captureLayout", json!(null)).unwrap();
    h.run_steps(2);
    assert_eq!(crs(&h), "EPSG:32632", "still being typed");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(
        matches!(&h.state().session.project.layouts[li].element(id).unwrap().kind, ElementKind::MapFrame { grid: Some(g), .. } if g.crs.as_deref() == Some("EPSG:32632"))
    );
}

/// Hiding the unit label while its box holds a refused text keeps the label the bar had, so it can
/// be shown again (#3348).
#[test]
fn hiding_a_unit_label_never_keeps_a_refused_text() {
    use egui_kittest::kittest::Queryable;
    let (app, li, id) = layout_with(json!({"kind": "scaleBar", "unitLabel": "Kilometres"}));
    let mut h = format_harness(app, li, id);
    let label = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        ElementKind::ScaleBar { unit_label, .. } => unit_label.clone(),
        k => panic!("{k:?}"),
    };
    type_and_leave(&mut h, "Unit label", &"u".repeat(101));
    // Focused again, unchanged, and hidden from there.
    h.get_by_label("Unit label").focus();
    h.run_steps(2);
    for shown in [Some(String::new()), Some("Kilometres".to_string())] {
        h.get_by_label("Show unit label").click();
        h.run_steps(3);
        assert_eq!(label(&h), shown);
    }
}

/// A unit label over its limit, hidden before its box is left, is refused with its reason, once
/// (#3348).
#[test]
fn hiding_an_unsent_unit_label_over_its_limit_says_why() {
    use egui_kittest::kittest::Queryable;
    let (app, li, id) = layout_with(json!({"kind": "scaleBar", "unitLabel": "Kilometres"}));
    let mut h = format_harness(app, li, id);
    h.get_by_label("Unit label").focus();
    h.run_steps(2);
    h.get_by_label("Unit label").type_text(&"u".repeat(101));
    h.run_steps(2);
    let mark = h.state().session.notice_mark();
    h.get_by_label("Show unit label").click();
    h.run_steps(3);
    assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
    assert!(
        matches!(&h.state().session.project.layouts[li].element(id).unwrap().kind,
        ElementKind::ScaleBar { unit_label: Some(label), .. } if label.is_empty()),
        "hidden all the same"
    );
}
