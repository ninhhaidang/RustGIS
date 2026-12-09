//! The side-by-side view's second map in a window of its own (#3930, part 5): to its window and
//! back, the main view's room, the refusals, and the window remembered.

use std::cell::RefCell;
use std::collections::HashMap;

use egui::{Pos2, Rect, ViewportEvent, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};

use super::Window;
use crate::RustGisApp;

/// What each system window drew in its last pass, how many passes it had, and the windows to
/// close on their next pass.
#[derive(Default)]
struct Windows {
    close: Vec<ViewportId>,
    texts: HashMap<ViewportId, Vec<String>>,
    passes: HashMap<ViewportId, usize>,
    /// The linked cursor's red strokes each drew.
    cursor: HashMap<ViewportId, usize>,
    /// What the frames asked of the windows.
    asked: Vec<(ViewportId, egui::ViewportCommand)>,
}

thread_local! {
    static WINDOWS: RefCell<Windows> = RefCell::default();
}

fn texts(shape: &egui::Shape, out: &mut Vec<String>, cursor: &mut usize) {
    match shape {
        egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
        egui::Shape::LineSegment { stroke, .. } if stroke.color == egui::Color32::from_rgb(0xE0, 0x30, 0x30) => *cursor += 1,
        egui::Shape::Vec(all) => all.iter().for_each(|s| texts(s, out, cursor)),
        _ => {}
    }
}

/// System windows as `eframe` draws them: each a pass of its own, with its own input.
fn system_windows() {
    egui::Context::set_immediate_viewport_renderer(|ctx, mut window| {
        let id = window.ids.this;
        let close = WINDOWS.with_borrow_mut(|w| {
            let close = w.close.contains(&id);
            w.close.retain(|c| *c != id);
            close
        });
        let size = window.builder.inner_size.unwrap_or(egui::vec2(720.0, 540.0));
        let mut input = egui::RawInput {
            viewport_id: id,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            focused: true,
            ..Default::default()
        };
        let mut info = egui::ViewportInfo { focused: Some(true), ..Default::default() };
        if close {
            info.events.push(ViewportEvent::Close);
        }
        input.viewports.insert(id, info);
        let mut out = ctx.run_ui(input, |ui| (window.viewport_ui_cb)(ui));
        out.textures_delta.clear();
        WINDOWS.with_borrow_mut(|w| {
            *w.passes.entry(id).or_default() += 1;
            let (mut drawn, mut cursor) = (Vec::new(), 0);
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut drawn, &mut cursor));
            w.texts.insert(id, drawn);
            w.cursor.insert(id, cursor);
        });
    });
}

/// The sample project with a second map, "Other", beside the active one, as the app draws it.
fn harness(system: bool) -> Harness<'static, RustGisApp> {
    WINDOWS.take();
    if system {
        system_windows();
    }
    let mut app = RustGisApp::with_sample();
    let first = app.session.map().name.clone();
    assert!(app.run("map.new", json!({"name": "Other"})).is_ok(), "a second map");
    assert!(app.run("map.activate", json!({"name": first})).is_ok(), "the first map active again");
    for map in &mut app.session.project.maps {
        map.basemap = Default::default();
        map.layers.iter_mut().for_each(|l| l.visible = false);
    }
    assert!(app.run("ui.splitView", json!({"map": "Other"})).is_ok(), "side by side");
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 860.0)).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.ctx.set_embed_viewports(!system);
    steps(&mut h);
    h
}

fn steps(h: &mut Harness<'static, RustGisApp>) {
    // test-wait: a move waits for the frame that drew the part where it was.
    for _ in 0..4 {
        h.step();
        // egui hands a child's requests out with the main window's.
        let asked: Vec<_> = h.output().viewport_output.iter().flat_map(|(to, v)| v.commands.iter().map(|c| (*to, c.clone()))).collect();
        WINDOWS.with_borrow_mut(|w| w.asked.extend(asked));
    }
}

/// What the main window drew in its last pass.
fn drawn_in_main(h: &Harness<'static, RustGisApp>) -> Vec<String> {
    let (mut drawn, mut cursor) = (Vec::new(), 0);
    h.output().shapes.iter().for_each(|s| texts(&s.shape, &mut drawn, &mut cursor));
    drawn
}

fn run(h: &mut Harness<'static, RustGisApp>, params: Value) {
    let done = h.state_mut().run("ui.splitView", params);
    assert!(done.is_ok(), "{done:?}");
    steps(h);
}

fn drawn_in_window() -> Vec<String> {
    WINDOWS.with_borrow(|w| w.texts.get(&crate::detach::viewport::<Window>()).cloned().unwrap_or_default())
}

fn passes() -> Option<usize> {
    WINDOWS.with_borrow(|w| w.passes.get(&crate::detach::viewport::<Window>()).copied())
}

fn out(h: &Harness<'static, RustGisApp>) -> bool {
    h.state().ws.split_window.out
}

#[test]
fn the_second_map_goes_to_its_window_and_comes_back_beside_the_active_one() {
    let mut h = harness(true);
    assert!(h.query_by_label("Detach").is_some(), "the right half offers its window");
    // The second map's name: on its tab, and over the right half.
    let named = |h: &Harness<'static, RustGisApp>| drawn_in_main(h).iter().filter(|t| *t == "Other").count();
    let beside = named(&h);
    run(&mut h, json!({"window": true}));
    assert!(out(&h));
    assert!(drawn_in_window().iter().any(|t| t == "Other"), "{:?}", drawn_in_window());
    // The active map has the whole view: no right half, nor its button.
    assert_eq!(named(&h), beside - 1, "no right half");
    assert!(h.query_by_label("Detach").is_none());
    assert_eq!(h.state().ws.split.as_deref(), Some("Other"), "still shown side by side, in its window");
    // Back beside the active one; without "window", the split view turns off as before.
    run(&mut h, json!({"window": false}));
    assert!(!out(&h));
    assert!(h.query_by_label("Detach").is_some());
    run(&mut h, json!({}));
    assert_eq!(crate::mapview::split_map(h.state()), None);
    // A null "window" is no "window": the view turns on and off as before.
    run(&mut h, json!({"window": null}));
    assert_eq!(crate::mapview::split_map(h.state()), Some(1));
    run(&mut h, json!({"window": null}));
    assert_eq!(crate::mapview::split_map(h.state()), None);
    // With "window" it is shown again, in its window, and a map asked for by name goes there:
    // a third map, so that it isn't the one the view would pick by itself.
    let first = h.state().session.map().name.clone();
    h.state_mut().run("map.new", json!({"name": "Third"})).unwrap();
    h.state_mut().run("map.activate", json!({"name": first})).unwrap();
    run(&mut h, json!({"window": true, "map": "third"}));
    assert!(out(&h) && h.state().ws.split.as_deref() == Some("Third"));
    assert!(drawn_in_window().iter().any(|t| t == "Third"), "{:?}", drawn_in_window());
}

#[test]
fn detach_on_the_right_half_and_attach_in_the_window_inside_the_app() {
    let mut h = harness(false);
    h.get_by_label("Detach").click();
    steps(&mut h);
    assert!(out(&h));
    // Inside the app the window is the main window's, so its Attach is there.
    h.get_by_label("Attach").click();
    steps(&mut h);
    assert!(!out(&h));
    assert!(h.query_by_label("Detach").is_some());
}

/// A map tab's menu has Detach: that map goes to the second map's window. It is off for the map
/// already there, and for the active map, which stays in the main window (#4113).
#[test]
fn detach_in_a_map_tabs_menu_shows_it_in_the_second_maps_window() {
    let mut h = harness(true);
    // Side by side off: no Detach over a right half.
    run(&mut h, json!({}));
    assert_eq!(crate::mapview::split_map(h.state()), None);
    assert!(h.query_by_label("Detach").is_none());
    h.get_by_label("Other").click_secondary();
    steps(&mut h);
    crate::detach::menu_detach(&h).click();
    steps(&mut h);
    assert!(out(&h));
    assert_eq!(h.state().ws.split.as_deref(), Some("Other"));
    assert!(drawn_in_window().iter().any(|t| t == "Other"), "{:?}", drawn_in_window());
    // Already in its window, its tab's Detach is off.
    h.get_by_label("Other").click_secondary();
    steps(&mut h);
    assert!(egui_kittest::kittest::NodeT::accesskit_node(&crate::detach::menu_detach(&h)).is_disabled());
    h.key_press(egui::Key::Escape);
    steps(&mut h);
    // The active map's tab, the topmost of the rows that name it (the Contents pane names it too).
    let first = h.state().session.map().name.clone();
    h.query_all_by_label(&first).min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).expect("its tab").click_secondary();
    steps(&mut h);
    assert!(egui_kittest::kittest::NodeT::accesskit_node(&crate::detach::menu_detach(&h)).is_disabled());
}

#[test]
fn closing_the_system_window_puts_the_second_map_back() {
    let mut h = harness(true);
    run(&mut h, json!({"window": true}));
    WINDOWS.with_borrow_mut(|w| w.close.push(crate::detach::viewport::<Window>()));
    steps(&mut h);
    assert!(!out(&h));
    assert_eq!(h.state().ws.split.as_deref(), Some("Other"));
}

#[test]
fn a_window_is_refused_where_there_is_none_and_for_a_wrong_value() {
    let mut h = harness(true);
    for junk in [json!({"window": 1}), json!({"window": "yes"})] {
        let before = h.state().ws.split.clone();
        assert_eq!(h.state_mut().run("ui.splitView", junk.clone()).unwrap_err(), "\"window\" is true or false", "{junk}");
        assert_eq!(h.state().ws.split, before, "a refusal changes nothing: {junk}");
    }
    let mut app = RustGisApp::with_sample();
    app.chrome = Some(|_, _| {});
    app.run("map.new", json!({"name": "Other"})).unwrap();
    assert_eq!(
        app.run("ui.splitView", json!({"window": true})).unwrap_err(),
        "The second map goes to a window of its own only in the desktop interface."
    );
    assert_eq!(app.ws.split, None, "nothing shown either");
    // Beside the active one is the touch interface's way.
    assert!(app.run("ui.splitView", json!({"window": false})).is_ok());
    assert!(app.ws.split.is_some());
}

#[test]
fn with_the_split_view_off_or_the_file_menu_open_the_window_waits() {
    let mut h = harness(true);
    run(&mut h, json!({"window": true}));
    // Turned off: no window, but the second map goes back to its window next time.
    run(&mut h, json!({}));
    let drawn = passes();
    steps(&mut h);
    assert_eq!(passes(), drawn, "no window without a second map");
    assert!(out(&h));
    run(&mut h, json!({}));
    assert!(passes() > drawn, "in its window again");
    // Hidden by the File menu, as the main window's view.
    h.state_mut().ui.backstage = true;
    steps(&mut h);
    let drawn = passes();
    steps(&mut h);
    assert_eq!(passes(), drawn);
    h.state_mut().ui.backstage = false;
    steps(&mut h);
    assert!(passes() > drawn);
    // Turned on again without "map", it is the first map other than the active one that comes
    // back in the window, not the one shown before (the user guide says so).
    let first = h.state().session.map().name.clone();
    h.state_mut().run("map.new", json!({"name": "Third"})).unwrap();
    h.state_mut().run("map.activate", json!({"name": first})).unwrap();
    run(&mut h, json!({"map": "Third"}));
    assert_eq!(h.state().ws.split.as_deref(), Some("Third"));
    run(&mut h, json!({}));
    run(&mut h, json!({}));
    assert!(out(&h) && h.state().ws.split.as_deref() == Some("Other"), "{:?}", h.state().ws.split);
    assert!(drawn_in_window().iter().any(|t| t == "Other"), "{:?}", drawn_in_window());
}

#[test]
fn the_second_maps_window_is_read_back_from_the_settings() {
    let mut app = RustGisApp::with_sample();
    let stored = json!({"splitMap": {"out": true, "x": 40.0, "y": 60.0, "w": 600.0, "h": 400.0}});
    crate::detach::restore(&mut app, Some(&stored.to_string()));
    assert!(app.ws.split_window.out);
    assert!(app.wants_monitors(), "its place is checked against the monitors before it opens");
    // In the touch interface, the second map is beside the active one whatever the settings say.
    app.chrome = Some(|_, _| {});
    assert!(!super::detached(&app));
}

#[test]
fn the_window_shows_the_linked_cursor() {
    let mut h = harness(true);
    run(&mut h, json!({"window": true}));
    let cursor = || WINDOWS.with_borrow(|w| w.cursor.get(&crate::detach::viewport::<Window>()).copied());
    assert_eq!(cursor(), Some(0), "nothing drawn over the window's map yet");
    // The pointer over the main map, now that it has the whole view.
    h.state_mut().run("ui.linkCursors", json!({"on": true})).unwrap();
    let over = egui::pos2(700.0, 430.0);
    h.input_mut().events.push(egui::Event::PointerMoved(over));
    steps(&mut h);
    assert!(h.state().map.pointer_lonlat.is_some(), "the pointer is over the main map");
    assert_eq!(cursor(), Some(2), "a cross where the pointer is");
}

#[test]
fn the_active_map_is_refused_as_the_second_one() {
    let mut h = harness(true);
    let active = || "The second map is the active map: name another one with \"map\".".to_string();
    let first = h.state().session.map().name.clone();
    assert_eq!(h.state_mut().run("ui.splitView", json!({"window": true, "map": first})).unwrap_err(), active());
    assert_eq!(h.state().ws.split.as_deref(), Some("Other"), "unchanged");
    // The second map made the active one: nothing to show in a window.
    h.state_mut().run("map.activate", json!({"name": "Other"})).unwrap();
    assert_eq!(h.state_mut().run("ui.splitView", json!({"window": true})).unwrap_err(), active());
    steps(&mut h);
    assert!(!out(&h), "not moved");
    // With another map named, it goes.
    run(&mut h, json!({"window": true, "map": first}));
    assert!(out(&h));
    assert!(drawn_in_window().contains(&first));
}

#[test]
fn the_touch_interface_offers_no_detach_on_the_second_map() {
    let mut h = harness(false);
    h.state_mut().chrome = Some(crate::mapview::show);
    steps(&mut h);
    assert!(drawn_in_main(&h).iter().any(|t| t == "Other"), "the second map is drawn beside the active one");
    assert!(h.query_by_label("Detach").is_none());
}

#[test]
fn shown_again_while_in_its_window_it_comes_forward() {
    let mut h = harness(true);
    run(&mut h, json!({"window": true}));
    let focus = || {
        WINDOWS.with_borrow(|w| {
            w.asked.iter().filter(|(to, c)| *to == crate::detach::viewport::<Window>() && *c == egui::ViewportCommand::Focus).count()
        })
    };
    let before = focus();
    // Off, and on again: it shows in its window, in front.
    run(&mut h, json!({}));
    run(&mut h, json!({}));
    assert!(focus() > before, "brought forward");
    // Sent back beside the active one, it isn't brought forward first.
    let before = focus();
    run(&mut h, json!({"window": false}));
    assert!(!out(&h));
    assert_eq!(focus(), before);
}
