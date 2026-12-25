//! The attribute table in a window of its own (#3930): moved there and back with its state, its
//! keys, the wait for the main window, and the window remembered.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use egui::{Event, Key, Modifiers, Pos2, Rect, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};
use serde_json::{Value, json};

use super::width_tests::{between, drag, drag_column, widths};
use crate::RustGisApp;
use crate::detach::Part;

/// What the table's system window was given, and what it drew and was built with, in its last
/// pass.
#[derive(Default)]
struct Window {
    events: Vec<Event>,
    close: bool,
    passes: usize,
    /// Each text, and where it starts.
    texts: Vec<(String, f32)>,
    position: Option<Pos2>,
    size: Option<egui::Vec2>,
    /// Where the system reports the window, and the time of the pass.
    outer: Option<Rect>,
    /// The window's size where the system gives no rectangles.
    screen: Option<egui::Vec2>,
    time: f64,
    asked: Vec<(ViewportId, ViewportCommand)>,
    /// Where Column Statistics and Convert Field to Dates are in it.
    dialogs: [Option<Rect>; 2],
}

thread_local! {
    static WINDOW: RefCell<Window> = RefCell::default();
}

fn texts(shape: &egui::Shape, out: &mut Vec<(String, f32)>) {
    match shape {
        egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos.x)),
        egui::Shape::Vec(all) => all.iter().for_each(|s| texts(s, out)),
        _ => {}
    }
}

/// A system window as `eframe` draws one: a pass of its own, with its own input.
fn system_windows() {
    egui::Context::set_immediate_viewport_renderer(|ctx, mut window| {
        let id = window.ids.this;
        let (events, close, outer, time, screen) = WINDOW.with_borrow_mut(|w| {
            w.position = window.builder.position;
            w.size = window.builder.inner_size;
            (std::mem::take(&mut w.events), std::mem::take(&mut w.close), w.outer, w.time, w.screen)
        });
        let mut input = egui::RawInput {
            viewport_id: id,
            // As large as it was asked to be, unless a test says otherwise.
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen.or(window.builder.inner_size).unwrap_or(egui::vec2(900.0, 520.0)))),
            focused: true,
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut info = egui::ViewportInfo { focused: Some(true), outer_rect: outer, inner_rect: outer, ..Default::default() };
        if close {
            info.events.push(ViewportEvent::Close);
        }
        input.viewports.insert(id, info);
        let mut dialogs = [None; 2];
        let mut out = ctx.run_ui(input, |ui| {
            (window.viewport_ui_cb)(ui);
            dialogs = ["column_statistics", "convert_dates"].map(|id| ui.ctx().memory(|m| m.area_rect(egui::Id::unique(id))));
        });
        out.textures_delta.clear();
        WINDOW.with_borrow_mut(|w| {
            w.passes += 1;
            w.dialogs = dialogs;
            w.texts.clear();
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut w.texts));
        });
    });
}

/// A layer of three parcels, its table open under the map, as the app draws them in a frame.
fn harness(app: RustGisApp, system: bool) -> (Harness<'static, RustGisApp>, u32) {
    WINDOW.take();
    if system {
        system_windows();
    }
    let mut app = app;
    let mut ds = Dataset::new("Parcels", GeometryType::Point, vec![Field::new("Name", FieldType::Text)]);
    for name in ["Bravo parcel", "Alpha parcel", "Other lot"] {
        ds.push(None, vec![V::Text(name.into())]);
    }
    let id = app.session.map_mut().add_dataset(ds);
    app.session.table_layer = Some(id);
    let mut fonts = false;
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            let ctx = ui.ctx().clone();
            crate::inuse::follow(app, &ctx);
            crate::fieldmenu::play(app, &ctx);
            crate::chrome::shortcuts(app, &ctx);
            super::show(app, ui);
            super::show_window(app, &ctx);
            crate::detach::end_frame(app, &ctx);
            crate::fieldmenu::show(app, &ctx);
        },
        app,
    );
    h.ctx.set_embed_viewports(!system);
    steps(&mut h);
    (h, id)
}

fn steps(h: &mut Harness<'static, RustGisApp>) {
    for _ in 0..4 {
        h.step();
        // egui hands a child's requests out with the main window's.
        let asked: Vec<_> = h.output().viewport_output.iter().flat_map(|(to, v)| v.commands.iter().map(|c| (*to, c.clone()))).collect();
        WINDOW.with_borrow_mut(|w| w.asked.extend(asked));
    }
}

fn run(h: &mut Harness<'static, RustGisApp>, id: &str, params: Value) {
    let done = h.state_mut().run(id, params);
    assert!(done.is_ok(), "{done:?}");
    steps(h);
}

fn shown() -> Vec<String> {
    WINDOW.with_borrow(|w| w.texts.iter().map(|(text, _)| text.clone()).collect())
}

fn in_window(text: &str) -> bool {
    shown().iter().any(|t| t == text)
}

fn press(h: &mut Harness<'static, RustGisApp>, modifiers: Modifiers, key: Key) {
    let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
    WINDOW.with_borrow_mut(|w| w.events.extend([event(true), event(false)]));
    steps(h);
}

#[test]
fn the_table_moves_to_its_window_and_back_with_its_state() {
    let (mut h, id) = harness(RustGisApp::with_sample(), true);
    h.get_by_label("Name").click();
    steps(&mut h);
    h.state_mut().table.seed_filter_for_tests("parcel");
    h.state_mut().session.run("select.rows", &json!({"layer": id, "rows": [1], "mode": "new"})).unwrap();
    steps(&mut h);
    let sort = h.state().table.sort.clone();
    assert!(!sort.is_empty());
    h.get_by_label("Detach").click();
    steps(&mut h);
    assert!(h.state().table.window.out);
    assert!(WINDOW.with_borrow(|w| w.passes) > 0);
    // In the window, not under the map.
    assert!(in_window("Parcels") && in_window("Alpha parcel") && in_window("Attach"), "{:?}", shown());
    assert!(!in_window("Other lot"), "the filter came along");
    assert!(h.query_by_label("Alpha parcel").is_none());
    assert!(h.query_by_label("Detach").is_none());
    // Asked again, nothing moves.
    run(&mut h, "ui.table.window", json!({"detached": true}));
    assert!(h.state().table.window.out);
    run(&mut h, "ui.table.window", json!({"detached": false}));
    assert!(!h.state().table.window.out);
    h.get_by_label("Detach");
    h.get_by_label("Alpha parcel");
    assert_eq!(h.state().session.table_layer, Some(id));
    assert_eq!(h.state().table.sort, sort);
    assert!(h.state().table.views.values().all(|view| view.filter == "parcel"));
    assert_eq!(h.state().session.map().layer(id).unwrap().selection, [1]);
    // Without a value it goes the other way.
    run(&mut h, "ui.table.window", Value::Null);
    assert!(h.state().table.window.out);
    assert!(h.state_mut().run("ui.table.window", json!({"detached": "yes"})).is_err());
}

/// #5412: egui keeps the widths of the table under the map and of the one in the window apart.
#[test]
fn the_columns_keep_their_widths_in_the_window_and_back() {
    let (mut h, id) = harness(RustGisApp::with_sample(), true);
    run(&mut h, "edit.addField", json!({"layer": id, "name": "Owner", "type": "text"}));
    drag_column(&mut h, "Name", 120.0, 200.0);
    assert_eq!(widths(&h, &["Feature ID", "Name", "Owner"]), [90, 200]);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    let left = |name: &str| WINDOW.with_borrow(|w| w.texts.iter().find(|(text, _)| text == name).map(|(_, left)| *left)).unwrap();
    assert_eq!(between(&["Feature ID", "Name", "Owner"].map(left)), [90, 200], "in the window");
    run(&mut h, "ui.table.window", json!({"detached": false}));
    assert_eq!(widths(&h, &["Feature ID", "Name", "Owner"]), [90, 200], "under the map again");
}

/// #5412: in the browser egui lays out a window it opens once unseen, and once more as its edge is
/// first dragged, each column only as wide as its text.
#[test]
fn inside_the_app_the_columns_keep_their_widths_as_the_window_opens_and_is_resized() {
    let (mut h, id) = harness(RustGisApp::with_sample(), false);
    run(&mut h, "edit.addField", json!({"layer": id, "name": "Owner", "type": "text"}));
    drag_column(&mut h, "Name", 120.0, 200.0);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    assert_eq!(widths(&h, &["Feature ID", "Name", "Owner"]), [90, 200], "in the window");

    let right_edge = |h: &Harness<'static, RustGisApp>| h.get_by_label("Resize window right edge").rect().center();
    let from = right_edge(&h);
    drag(&mut h, from, from - egui::vec2(100.0, 0.0));
    let narrower = from.x - right_edge(&h).x;
    assert!((narrower - 100.0).abs() < 2.0, "the window is {narrower} narrower");
    assert_eq!(widths(&h, &["Feature ID", "Name", "Owner"]), [90, 200], "in the narrower window");

    drag_column(&mut h, "Feature ID", 90.0, 140.0);
    assert_eq!(widths(&h, &["Feature ID", "Name", "Owner"]), [140, 200], "Feature ID was widened");
    run(&mut h, "ui.table.window", json!({"detached": false}));
    assert_eq!(widths(&h, &["Feature ID", "Name", "Owner"]), [140, 200], "under the map again");
}

#[test]
fn closing_the_window_attaches_and_closing_the_table_keeps_it_out() {
    let (mut h, id) = harness(RustGisApp::with_sample(), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    WINDOW.with_borrow_mut(|w| w.close = true);
    steps(&mut h);
    assert!(!h.state().table.window.out);
    h.get_by_label("Alpha parcel");
    // Closed while out, the table opens in its window again.
    run(&mut h, "ui.table.window", json!({"detached": true}));
    h.state_mut().session.table_layer = None;
    steps(&mut h);
    let passes = WINDOW.with_borrow(|w| w.passes);
    steps(&mut h);
    assert_eq!(WINDOW.with_borrow(|w| w.passes), passes, "no window without a table");
    assert!(h.state().table.window.out);
    h.state_mut().session.table_layer = Some(id);
    steps(&mut h);
    assert!(in_window("Alpha parcel"));
    assert!(h.query_by_label("Alpha parcel").is_none());
}

#[test]
fn a_selection_made_in_the_window_is_the_maps() {
    let (mut h, id) = harness(RustGisApp::with_sample(), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    // Select All, in the window, is for the table's layer, as in the table under the map.
    press(&mut h, Modifiers::COMMAND, Key::A);
    assert_eq!(h.state().session.map().layer(id).unwrap().selection, [0, 1, 2]);
    assert!(in_window("3 of 3 selected"), "{:?}", shown());
    // And the map's selection shows in the window.
    h.state_mut().session.run("select.rows", &json!({"layer": id, "rows": [2], "mode": "new"})).unwrap();
    steps(&mut h);
    assert!(in_window("1 of 3 selected"), "{:?}", shown());
}

#[test]
fn the_arrows_move_the_current_cell_in_the_window() {
    let (mut h, _) = harness(RustGisApp::with_sample(), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert!(h.state().table.current.is_some());
    // Not taken by the main window, where the table isn't.
    assert_ne!(crate::inuse::pane(h.state()), crate::inuse::Pane::Table);
}

/// Column Statistics and Convert Field to Dates open near the middle of the table's window (#5417).
#[test]
fn a_columns_windows_open_near_the_middle_of_the_tables_window() {
    let (mut h, id) = harness(RustGisApp::with_sample(), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    let app = h.state_mut();
    super::ask_statistics(app, json!({"layer": id, "field": "Name"}));
    let l = app.session.map().layer(id).unwrap();
    let (key, rows) = (super::ViewKey::Layer(l.instance_id()), l.dataset.clone());
    app.table.dates = Some(super::dates::Dialog::new(key, None, rows, 0, "date", Value::Null));
    steps(&mut h);
    let (size, dialogs) = WINDOW.with_borrow(|w| (w.size.unwrap(), w.dialogs));
    let near = dialogs.map(|at| at.is_some_and(|at| at.center().distance((size / 2.0).to_pos2()) < 60.0));
    assert_eq!(near, [true, true], "in a window of {size:?}: {dialogs:?}");
}

#[test]
fn a_question_in_the_main_window_greys_the_table_out_and_says_why() {
    let (mut h, id) = harness(RustGisApp::with_sample(), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    h.state_mut().ui.command_search = Some(String::new());
    steps(&mut h);
    assert!(in_window("Command Search is open in the main window."), "{:?}", shown());
    press(&mut h, Modifiers::COMMAND, Key::A);
    assert!(h.state().session.map().layer(id).unwrap().selection.is_empty());
    h.state_mut().ui.command_search = None;
    steps(&mut h);
    assert!(!in_window("Command Search is open in the main window."));
}

#[test]
fn inside_the_app_the_window_fits_a_small_screen() {
    let (mut h, _) = harness(RustGisApp::with_sample(), false);
    h.set_size(egui::vec2(640.0, 480.0));
    run(&mut h, "ui.table.window", json!({"detached": true}));
    let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
    for label in ["Attach", "Alpha parcel"] {
        let rect = h.get_by_label(label).rect();
        assert!(screen.contains_rect(rect), "{label} at {rect:?}");
    }
    // With no view drawn, it takes the screen less 48 by 96 points, its frame aside.
    let window = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("detached_window", "table")))).expect("the window was drawn");
    assert!(window.width() >= 640.0 - 48.0 && window.height() >= 480.0 - 96.0, "{window:?}");
    h.get_by_label("Attach").click();
    steps(&mut h);
    assert!(!h.state().table.window.out);
}

#[test]
fn the_touch_interface_offers_no_window() {
    let (mut h, _) = harness(RustGisApp::with_sample(), true);
    h.state_mut().chrome = Some(|_, _| {});
    assert!(h.state_mut().run("ui.table.window", json!({"detached": true})).is_err());
    assert!(!h.state().table.window.out);
}

/// An app whose preferences are `saved`, as the desktop app keeps them.
fn with_prefs(saved: &Arc<Mutex<Vec<(String, String)>>>, stored: Option<&str>) -> RustGisApp {
    let log = saved.clone();
    let stored = stored.map(str::to_string);
    let services = crate::Services {
        load_pref: Some(Box::new(move |k| (k == crate::detach::PREF).then(|| stored.clone()).flatten())),
        save_pref: Some(Box::new(move |k, v| {
            log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((k.to_string(), v.to_string()))
        })),
        ..crate::Services::default()
    };
    RustGisApp::with_sample().with_services(services)
}

fn last_saved(saved: &Arc<Mutex<Vec<(String, String)>>>) -> Value {
    // Nothing saved reads as null, which no assertion takes for an entry.
    let all = saved.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    all.iter().rev().find(|(k, _)| k == crate::detach::PREF).and_then(|(_, v)| serde_json::from_str(v).ok()).unwrap_or_default()
}

#[test]
fn the_window_is_remembered_with_where_it_was() {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let (mut h, _) = harness(with_prefs(&saved, None), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    assert_eq!(last_saved(&saved)["table"]["out"], json!(true));
    // Never moved: where the system puts it, as large as the table likes.
    assert_eq!(WINDOW.with_borrow(|w| (w.position, w.size)), (None, Some(egui::vec2(900.0, 520.0))));
    // Moved to the second monitor, and left there.
    let there = Rect::from_min_size(egui::pos2(2000.0, 80.0), egui::vec2(700.0, 400.0));
    WINDOW.with_borrow_mut(|w| (w.outer, w.time) = (Some(there), 1.0));
    steps(&mut h);
    WINDOW.with_borrow_mut(|w| w.time = 2.0);
    steps(&mut h);
    let entry = &last_saved(&saved)["table"];
    assert_eq!([&entry["x"], &entry["y"], &entry["w"], &entry["h"]], [&json!(2000.0), &json!(80.0), &json!(700.0), &json!(400.0)]);
    // Only the part that changed is written.
    assert_eq!(last_saved(&saved).get("script"), None);

    // The next start: out again, where it was.
    let stored = json!({"table": entry, "chart": {"out": true}}).to_string();
    let saved = Arc::new(Mutex::new(Vec::new()));
    let (mut h, _) = harness(with_prefs(&saved, Some(&stored)), true);
    assert!(h.state().table.window.out);
    steps(&mut h);
    assert_eq!(WINDOW.with_borrow(|w| (w.position, w.size)), (Some(there.min), Some(there.size())));
    assert!(in_window("Alpha parcel"));
    run(&mut h, "ui.table.window", json!({"detached": false}));
    assert_eq!(last_saved(&saved)["chart"], json!({"out": true}), "another version's part is kept");
    assert_eq!(last_saved(&saved)["table"]["x"], json!(2000.0), "the place is kept while it is attached");
}

#[test]
fn a_window_off_every_monitor_opens_over_the_main_window() {
    let stored = json!({"table": {"out": true, "x": 2000.0, "y": 80.0, "w": 700.0, "h": 400.0}}).to_string();
    let saved = Arc::new(Mutex::new(Vec::new()));
    let app = with_prefs(&saved, Some(&stored));
    // No table to show yet, but one may be opened later in the frame: the monitors are asked for.
    assert!(app.wants_monitors());
    let (mut h, _) = harness(app, true);
    // The harness's first frames were in-app windows: the system window opens now.
    h.state_mut().table.window.forget_place_for_tests();
    assert!(h.state().wants_monitors());
    // The second monitor unplugged: only the first is left.
    h.state_mut().set_monitors(vec![Rect::from_min_size(Pos2::ZERO, egui::vec2(1920.0, 1080.0))]);
    steps(&mut h);
    // The harness's main window isn't placed: the system places the table's, as large as it was.
    assert_eq!(WINDOW.with_borrow(|w| (w.position, w.size)), (None, Some(egui::vec2(700.0, 400.0))));
    assert!(in_window("Alpha parcel"));
    // Its place was decided: the monitors aren't asked again while it is drawn, and those given
    // last are forgotten.
    assert!(!h.state().wants_monitors());
    assert!(h.state().ui.detached.monitors_for_tests().is_none());
}

#[test]
fn unreadable_saved_windows_are_said_and_never_saved_over() {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let (mut h, _) = harness(with_prefs(&saved, Some("{not json")), true);
    assert!(h.state().session.notices_since(0).iter().any(|n| n.text.contains("windows of their own")));
    run(&mut h, "ui.table.window", json!({"detached": true}));
    assert!(saved.lock().unwrap().iter().all(|(k, _)| k != crate::detach::PREF));
}

#[test]
fn the_table_window_has_its_own_id() {
    assert_ne!(crate::detach::viewport::<super::Window>(), ViewportId::ROOT);
    assert_ne!(crate::detach::viewport::<super::Window>(), crate::detach::viewport::<crate::scriptwindow::Script>());
    assert_eq!(super::Window::KEY, "table");
}

#[test]
fn delete_in_the_window_deletes_the_selected_rows() {
    let (mut h, id) = harness(RustGisApp::with_sample(), true);
    h.state_mut().session.run("edit.enable", &json!({"on": true})).unwrap();
    h.state_mut().session.run("select.rows", &json!({"layer": id, "rows": [2], "mode": "new"})).unwrap();
    h.state_mut().session.active_layer = Some(id);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    press(&mut h, Modifiers::NONE, Key::Delete);
    assert_eq!(h.state().session.map().layer(id).unwrap().dataset.features.len(), 2);
    assert!(!in_window("Other lot"));
}

#[test]
fn opening_the_table_again_brings_its_window_forward() {
    let (mut h, id) = harness(RustGisApp::with_sample(), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    run(&mut h, "table.open", json!({"layer": id}));
    assert!(
        WINDOW.with_borrow(|w| w
            .asked
            .iter()
            .any(|(to, c)| *to == crate::detach::viewport::<super::Window>() && *c == ViewportCommand::Focus))
    );
}

#[test]
fn a_table_closed_and_opened_again_opens_where_its_window_was_moved() {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let (mut h, id) = harness(with_prefs(&saved, None), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    let there = Rect::from_min_size(egui::pos2(40.0, 60.0), egui::vec2(640.0, 380.0));
    WINDOW.with_borrow_mut(|w| (w.outer, w.time) = (Some(there), 1.0));
    steps(&mut h);
    // Closed before the move settled: kept all the same.
    h.state_mut().session.table_layer = None;
    steps(&mut h);
    assert_eq!(last_saved(&saved)["table"]["x"], json!(40.0));
    h.state_mut().session.table_layer = Some(id);
    steps(&mut h);
    assert_eq!(WINDOW.with_borrow(|w| (w.position, w.size)), (Some(there.min), Some(there.size())));
}

#[test]
fn without_a_position_the_size_is_still_kept() {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let (mut h, _) = harness(with_prefs(&saved, None), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    // Wayland gives no position, so egui has no window rectangles: the window's own size is kept.
    WINDOW.with_borrow_mut(|w| (w.screen, w.time) = (Some(egui::vec2(610.0, 330.0)), 1.0));
    steps(&mut h);
    WINDOW.with_borrow_mut(|w| w.time = 2.0);
    steps(&mut h);
    let entry = &last_saved(&saved)["table"];
    assert_eq!((&entry["w"], &entry["h"], entry.get("x")), (&json!(610.0), &json!(330.0), None));
}

#[test]
fn another_copys_parts_are_kept_as_it_saved_them() {
    // What another copy of the app saved since this one started: its Script window, on a monitor.
    let stored = Arc::new(Mutex::new(json!({"script": {"out": true, "x": 5.0, "y": 6.0, "w": 700.0, "h": 600.0}}).to_string()));
    let busy = Arc::new(Mutex::new(true));
    let (keep, wait) = (stored.clone(), busy.clone());
    let services = crate::Services {
        update_pref: Some(Box::new(move |k, f| {
            if *wait.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                return crate::PrefUpdate::Busy;
            }
            let mut now = keep.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match (k == crate::detach::PREF).then(|| f(Some(&now))).flatten() {
                Some(v) => {
                    *now = v;
                    crate::PrefUpdate::Saved
                }
                None => crate::PrefUpdate::Unchanged,
            }
        })),
        ..crate::Services::default()
    };
    let (mut h, _) = harness(RustGisApp::with_sample().with_services(services), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    // Busy: tried again later.
    *busy.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = false;
    WINDOW.with_borrow_mut(|w| w.time = 5.0);
    h.input_mut().time = Some(10.0);
    steps(&mut h);
    let now: Value = serde_json::from_str(&stored.lock().unwrap_or_else(std::sync::PoisonError::into_inner)).unwrap_or_default();
    assert_eq!(now["table"]["out"], json!(true));
    assert_eq!(now["script"]["x"], json!(5.0), "the other copy's Script window is kept");
}

#[test]
fn delete_in_a_layers_table_window_deletes_rows_not_the_layouts_element() {
    let (mut h, id) = harness(RustGisApp::with_sample(), true);
    run(&mut h, "layout.new", json!({"page": "a4", "template": "map"}));
    let layout = h.state().session.active_layout.expect("a layout open");
    let element = h.state().session.project.layouts.get(layout).and_then(|l| l.elements.first()).map(|e| e.id).expect("an element");
    h.state_mut().layout.selected = Some(element);
    h.state_mut().session.run("edit.enable", &json!({"on": true})).unwrap();
    h.state_mut().session.run("select.rows", &json!({"layer": id, "rows": [0], "mode": "new"})).unwrap();
    run(&mut h, "ui.table.window", json!({"detached": true}));
    press(&mut h, Modifiers::NONE, Key::Delete);
    assert_eq!(h.state().session.map().layer(id).unwrap().dataset.features.len(), 2);
    let elements = h.state().session.project.layouts.get(layout).map_or(0, |l| l.elements.len());
    assert!(
        h.state().session.project.layouts.get(layout).is_some_and(|l| l.elements.iter().any(|e| e.id == element)),
        "{elements} elements"
    );
}

#[test]
fn settings_left_busy_are_tried_again_as_the_app_closes() {
    let busy = Arc::new(Mutex::new(true));
    let stored = Arc::new(Mutex::new(String::new()));
    let (wait, keep) = (busy.clone(), stored.clone());
    let services = crate::Services {
        update_pref: Some(Box::new(move |_, f| {
            if *wait.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                return crate::PrefUpdate::Busy;
            }
            let mut now = keep.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match f(Some(&now)) {
                Some(v) => {
                    *now = v;
                    crate::PrefUpdate::Saved
                }
                None => crate::PrefUpdate::Unchanged,
            }
        })),
        ..crate::Services::default()
    };
    let (mut h, _) = harness(RustGisApp::with_sample().with_services(services), true);
    run(&mut h, "ui.table.window", json!({"detached": true}));
    // Still busy as it closes: said.
    h.state_mut().save_prefs_at_exit(std::time::Duration::from_millis(60));
    assert!(h.state().session.notices_since(0).iter().any(|n| n.text.contains("weren't saved")));
    *busy.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = false;
    h.state_mut().save_prefs_at_exit(std::time::Duration::from_millis(60));
    let now: Value = serde_json::from_str(&stored.lock().unwrap_or_else(std::sync::PoisonError::into_inner)).unwrap_or_default();
    assert_eq!(now["table"]["out"], json!(true));
}

#[test]
fn with_no_table_open_the_window_is_refused_and_putting_it_back_is_taken() {
    let (mut h, _) = harness(RustGisApp::with_sample(), true);
    h.state_mut().session.table_layer = None;
    steps(&mut h);
    for asked in [json!({"detached": true}), Value::Null, json!({})] {
        let done = h.state_mut().run("ui.table.window", asked.clone());
        assert_eq!(done.err().as_deref(), Some("Open an attribute table first."), "{asked}");
        steps(&mut h);
        assert!(!h.state().table.window.out, "{asked}");
    }
    // Junk is still refused as junk.
    let junk = h.state_mut().run("ui.table.window", json!({"detached": 1}));
    assert_eq!(junk.err().as_deref(), Some("\"detached\" is true or false"));
    h.state_mut().table.window.out = true;
    run(&mut h, "ui.table.window", json!({"detached": false}));
    assert!(!h.state().table.window.out);
    h.state_mut().table.window.out = true;
    run(&mut h, "ui.table.window", Value::Null);
    assert!(!h.state().table.window.out, "the toggle puts it back");
}

#[test]
fn a_window_asked_for_then_the_table_closed_is_taken_back_by_the_toggle() {
    let (mut h, _) = harness(RustGisApp::with_sample(), true);
    // All before a frame draws the move.
    let app = h.state_mut();
    app.run("ui.table.window", json!({"detached": true})).unwrap();
    app.session.table_layer = None;
    let toggled = app.run("ui.table.window", Value::Null);
    assert!(toggled.is_ok(), "{toggled:?}");
    steps(&mut h);
    assert!(!h.state().table.window.out, "the toggle took the move back");
}
