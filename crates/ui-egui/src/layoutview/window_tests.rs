//! The open layout in a window of its own (#3930): the main window's view goes back to the map,
//! the layout's keys go with it, and the window comes back where it was.

use std::cell::RefCell;

use egui::{Event, Key, Modifiers, Pos2, Rect, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::inuse::Pane;

/// What the layout's system window was given, and what it drew, in its last pass.
#[derive(Default)]
struct Window {
    events: Vec<Event>,
    close: bool,
    passes: usize,
    texts: Vec<String>,
    position: Option<Pos2>,
    size: Option<egui::Vec2>,
    /// What the frames asked of the windows.
    asked: Vec<(ViewportId, ViewportCommand)>,
    /// Behind the main window, or another app.
    unfocused: bool,
}

thread_local! {
    static WINDOW: RefCell<Window> = RefCell::default();
}

fn texts(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
        egui::Shape::Vec(all) => all.iter().for_each(|s| texts(s, out)),
        _ => {}
    }
}

/// A system window as `eframe` draws one: a pass of its own, with its own input.
fn system_windows() {
    egui::Context::set_immediate_viewport_renderer(|ctx, mut window| {
        let id = window.ids.this;
        let (events, close, focused) = WINDOW.with_borrow_mut(|w| {
            w.position = window.builder.position;
            w.size = window.builder.inner_size;
            (std::mem::take(&mut w.events), std::mem::take(&mut w.close), !w.unfocused)
        });
        let size = window.builder.inner_size.unwrap_or(egui::vec2(900.0, 520.0));
        let mut input = egui::RawInput {
            viewport_id: id,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            focused,
            events,
            ..Default::default()
        };
        let mut info = egui::ViewportInfo { focused: Some(focused), ..Default::default() };
        if close {
            info.events.push(ViewportEvent::Close);
        }
        input.viewports.insert(id, info);
        let mut out = ctx.run_ui(input, |ui| (window.viewport_ui_cb)(ui));
        out.textures_delta.clear();
        WINDOW.with_borrow_mut(|w| {
            w.passes += 1;
            w.texts.clear();
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut w.texts));
        });
    });
}

/// The sample project with a layout open over its map, a text on its page selected, as the app
/// draws them in a frame: the view (the map or the layout) and the layout's window. The text's id.
fn harness(system: bool) -> (Harness<'static, RustGisApp>, u32) {
    WINDOW.take();
    if system {
        system_windows();
    }
    let mut app = RustGisApp::with_sample();
    // Drawing the map isn't what is tested here.
    for layer in &mut app.session.map_mut().layers {
        layer.visible = false;
    }
    app.session.map_mut().basemap = Default::default();
    app.run("layout.new", json!({"name": "Sheet"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let p = json!({"layout": li, "kind": "text", "text": "Title", "x": 20, "y": 20, "w": 40, "h": 8});
    let text = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
    app.layout.selected = Some(text);
    let mut fonts = false;
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            let ctx = ui.ctx().clone();
            crate::graphicformat::follow_focus(app, &ctx);
            crate::inuse::follow(app, &ctx);
            crate::chrome::shortcuts(app, &ctx);
            crate::mapview::show(app, ui);
            super::show_window(app, &ctx);
            super::save_drafts(app);
            crate::detach::end_frame(app, &ctx);
        },
        app,
    );
    h.ctx.set_embed_viewports(!system);
    steps(&mut h);
    (h, text)
}

fn steps(h: &mut Harness<'static, RustGisApp>) {
    // test-wait: a move waits for the frame that drew the part where it was.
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

/// Whether the layout's hint, under its page, was drawn in the system window's last pass.
fn page_in_window() -> bool {
    WINDOW.with_borrow(|w| w.texts.iter().any(|t| t.contains(" mm · ")))
}

/// Whether the layout's hint was drawn in the main window's last frame.
fn page_in_main(h: &Harness<'static, RustGisApp>) -> bool {
    let mut all = Vec::new();
    h.output().shapes.iter().for_each(|s| texts(&s.shape, &mut all));
    all.iter().any(|t| t.contains(" mm · "))
}

fn press(h: &mut Harness<'static, RustGisApp>, modifiers: Modifiers, key: Key) {
    let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
    WINDOW.with_borrow_mut(|w| w.events.extend([event(true), event(false)]));
    steps(h);
}

fn element_x(h: &Harness<'static, RustGisApp>, id: u32) -> Option<f64> {
    let li = h.state().session.active_layout?;
    h.state().session.project.layouts.get(li)?.element(id).map(|e| e.x)
}

#[test]
fn the_layout_moves_to_its_window_and_the_map_comes_back() {
    let (mut h, text) = harness(true);
    assert!(page_in_main(&h) && !page_in_window());
    let li = h.state().session.active_layout;
    h.state_mut().layout.zoom = 1.5;
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    assert!(h.state().layout.window.out);
    assert!(page_in_window(), "{:?}", WINDOW.with_borrow(|w| w.texts.clone()));
    assert!(!page_in_main(&h), "the view shows the map");
    // The same layout, still open, with its zoom and selection.
    assert_eq!(h.state().session.active_layout, li);
    assert_eq!(h.state().layout.selected, Some(text));
    assert_eq!(h.state().layout.zoom, 1.5);
    run(&mut h, "ui.layout.window", json!({"detached": false}));
    assert!(!h.state().layout.window.out);
    assert!(page_in_main(&h));
    // Without a value it goes the other way; junk is refused.
    run(&mut h, "ui.layout.window", Value::Null);
    assert!(h.state().layout.window.out);
    assert!(h.state_mut().run("ui.layout.window", json!({"detached": 1})).is_err());
}

#[test]
fn closing_the_window_attaches_and_a_closed_layout_keeps_it_out() {
    let (mut h, _) = harness(true);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    WINDOW.with_borrow_mut(|w| w.close = true);
    steps(&mut h);
    assert!(!h.state().layout.window.out);
    assert!(page_in_main(&h));
    // Closed while out, the next layout opened goes to the window.
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    run(&mut h, "layout.close", Value::Null);
    let passes = WINDOW.with_borrow(|w| w.passes);
    steps(&mut h);
    assert_eq!(WINDOW.with_borrow(|w| w.passes), passes, "no window without a layout");
    assert!(h.state().layout.window.out);
    run(&mut h, "layout.activate", json!({"name": "Sheet"}));
    assert!(page_in_window() && !page_in_main(&h));
}

#[test]
fn the_windows_keys_act_on_the_layout_and_the_main_windows_on_the_map() {
    let (mut h, text) = harness(true);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    let x = element_x(&h, text).unwrap();
    press(&mut h, Modifiers::NONE, Key::ArrowRight);
    let nudged = element_x(&h, text).unwrap();
    assert!(nudged > x, "{nudged} after {x}");
    // The main window's arrows are the map's now, not the element's.
    h.key_press(Key::ArrowRight);
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(nudged));
    // Nor does its Delete remove the element.
    h.key_press(Key::Delete);
    steps(&mut h);
    assert!(element_x(&h, text).is_some());
    // The window's does.
    press(&mut h, Modifiers::NONE, Key::Delete);
    assert_eq!(element_x(&h, text), None);
    // Esc stops a drawing tool there.
    h.state_mut().layout.navigate = true;
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(!h.state().layout.navigate);
}

#[test]
fn inside_the_app_a_press_on_the_window_gives_it_the_keys() {
    let (mut h, text) = harness(false);
    h.set_size(egui::vec2(640.0, 480.0));
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    assert!(page_in_main(&h), "drawn in a window inside the app");
    // The window fits the screen.
    let rect = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("detached_window", "layout")))).expect("the window was drawn");
    assert!(Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0)).contains_rect(rect), "{rect:?}");
    // Before a press there, Delete is the map's.
    h.key_press(Key::Delete);
    steps(&mut h);
    assert!(element_x(&h, text).is_some());
    let at = rect.center() + egui::vec2(0.0, 40.0);
    let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(at));
    h.event(button(true));
    h.event(button(false));
    steps(&mut h);
    assert_eq!(crate::inuse::pane(h.state()), Pane::Layout);
    // The click on the page cleared the selection: the text is selected again.
    h.state_mut().layout.selected = Some(text);
    h.key_press(Key::Delete);
    steps(&mut h);
    assert_eq!(element_x(&h, text), None);
}

#[test]
fn the_touch_interface_offers_no_layout_window() {
    let (mut h, _) = harness(true);
    h.state_mut().chrome = Some(|_, _| {});
    assert!(h.state_mut().run("ui.layout.window", json!({"detached": true})).is_err());
    assert!(!h.state().layout.window.out);
    // Out from the settings, the layout still shows in the touch interface's view.
    h.state_mut().layout.window.out = true;
    assert!(!super::detached(h.state()));
}

/// The layout in view has Detach at the right end of the view's tab strip, which opens its window;
/// a layout tab's menu has Detach too, which opens that layout there (#4113).
#[test]
fn detach_at_the_tab_strips_end_and_in_a_layout_tabs_menu() {
    let (mut h, _) = harness(true);
    let (at, tab) = (h.get_by_label("Detach").rect(), h.get_by_label("Sheet").rect());
    assert!(at.max.x > 1000.0 - 40.0 && (at.center().y - tab.center().y).abs() < 4.0, "at the strip's right end: {at:?} {tab:?}");
    h.get_by_label("Detach").click();
    steps(&mut h);
    assert!(super::detached(h.state()));
    assert!(page_in_window() && !page_in_main(&h));
    // With the layout out, the map is in view: no Detach on the strip.
    assert!(h.query_by_label("Detach").is_none());
    // Back, then another layout's tab: its menu sends that one to the window.
    run(&mut h, "ui.layout.window", json!({"detached": false}));
    run(&mut h, "layout.new", json!({"name": "Poster"}));
    run(&mut h, "layout.activate", json!({"name": "Sheet"}));
    h.get_by_label("Poster").click_secondary();
    steps(&mut h);
    assert_eq!(h.query_all_by_label("Detach").count(), 2, "the strip's and the menu's");
    crate::detach::menu_detach(&h).click();
    steps(&mut h);
    let app = h.state();
    let open = app.session.active_layout.and_then(|i| app.session.project.layouts.get(i)).map(|l| l.name.clone());
    assert_eq!(open.as_deref(), Some("Poster"));
    assert!(super::detached(app) && page_in_window() && !page_in_main(&h));
    // Already in the window, its menu's Detach is off.
    h.get_by_label("Poster").click_secondary();
    steps(&mut h);
    assert!(egui_kittest::kittest::NodeT::accesskit_node(&crate::detach::menu_detach(&h)).is_disabled());
}

#[test]
fn the_window_is_read_back_from_the_settings() {
    let mut app = RustGisApp::with_sample();
    let stored = json!({"layout": {"out": true, "x": 40.0, "y": 60.0, "w": 800.0, "h": 600.0}}).to_string();
    crate::detach::restore(&mut app, Some(&stored));
    assert!(app.layout.window.out);
    // Asked to check its place against the monitors as soon as a layout may open.
    assert!(app.wants_monitors());
}

#[test]
fn another_maps_tab_keeps_the_layout_in_its_window() {
    let (mut h, _) = harness(true);
    let map_name = |app: &RustGisApp, i: usize| app.session.project.maps.get(i).map(|m| m.name.clone());
    let first = map_name(h.state(), 0).unwrap();
    run(&mut h, "map.new", json!({"name": "Second"}));
    run(&mut h, "layout.activate", json!({"name": "Sheet"}));
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    h.get_by_label(&first).click();
    steps(&mut h);
    assert_eq!(map_name(h.state(), h.state().session.project.active_map), Some(first));
    assert!(h.state().session.active_layout.is_some(), "the layout stays open in its window");
    assert!(page_in_window() && !page_in_main(&h));
    // Its own tab brings the window forward.
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    h.get_by_label("Sheet").click();
    steps(&mut h);
    let layout = crate::detach::viewport::<super::Window>();
    assert!(WINDOW.with_borrow(|w| w.asked.iter().any(|(to, c)| *to == layout && *c == ViewportCommand::Focus)));
    assert!(page_in_window() && !page_in_main(&h));
}

#[test]
fn the_main_windows_esc_leaves_the_layouts_drawing_tool() {
    let (mut h, _) = harness(true);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    h.state_mut().layout.navigate = true;
    // Esc in the main window is the map's: the layout's window keeps navigating.
    h.key_press(Key::Escape);
    steps(&mut h);
    assert!(h.state().layout.navigate);
    // Put back in the view, the same Esc stops it.
    run(&mut h, "ui.layout.window", json!({"detached": false}));
    h.key_press(Key::Escape);
    steps(&mut h);
    assert!(!h.state().layout.navigate);
}

/// Inside the app: a press on the layout's window, where the page has nothing to pick, and the
/// text selected again. The window's place.
fn layout_in_use(h: &mut Harness<'static, RustGisApp>, text: u32) -> Rect {
    run(h, "ui.layout.window", json!({"detached": true}));
    let rect = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("detached_window", "layout")))).expect("the window was drawn");
    click(h, rect.center() + egui::vec2(0.0, 40.0));
    assert_eq!(crate::inuse::pane(h.state()), Pane::Layout);
    h.state_mut().layout.selected = Some(text);
    rect
}

fn click(h: &mut Harness<'static, RustGisApp>, at: Pos2) {
    let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(at));
    h.event(button(true));
    h.event(button(false));
    steps(h);
}

#[test]
fn inside_the_app_the_arrows_nudge_the_element_and_leave_the_map() {
    let (mut h, text) = harness(false);
    layout_in_use(&mut h, text);
    let x = element_x(&h, text).unwrap();
    let camera = |h: &Harness<'static, RustGisApp>| format!("{:?}", h.state().session.map().camera);
    let before = camera(&h);
    let arrow = |pressed| Event::Key { key: Key::ArrowRight, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    // Held over a few frames: the map reads held keys.
    h.event(arrow(true));
    steps(&mut h);
    h.event(arrow(false));
    steps(&mut h);
    assert!(element_x(&h, text).unwrap() > x);
    assert_eq!(camera(&h), before, "the map stays");
}

#[test]
fn a_map_shortcut_doesnt_duplicate_the_element_of_a_layout_pressed_after_it() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let count = |h: &Harness<'static, RustGisApp>| {
        let li = h.state().session.active_layout.unwrap();
        h.state().session.project.layouts.get(li).map(|l| l.elements.len())
    };
    let before = count(&h);
    // A press on the map, outside the window: the map is in use.
    let view = h.state().ui.in_use.view().expect("the view was drawn");
    let map = egui::pos2(view.left() + 4.0, view.bottom() - 4.0);
    assert!(!rect.contains(map), "{map:?} in {rect:?}");
    click(&mut h, map);
    assert_eq!(crate::inuse::pane(h.state()), Pane::View);
    h.state_mut().layout.selected = Some(text);
    // Ctrl+D (⌘D) there, then, in the same frame, a press on the layout's window.
    let ctrl_d = |pressed| Event::Key { key: Key::D, physical_key: None, pressed, repeat: false, modifiers: Modifiers::COMMAND };
    let at = rect.center() + egui::vec2(0.0, 40.0);
    // One frame's input: the harness's queued events come a frame each.
    h.input_mut().events.extend([
        ctrl_d(true),
        ctrl_d(false),
        Event::PointerMoved(at),
        Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
    ]);
    h.step();
    assert_eq!(crate::inuse::pane(h.state()), Pane::Layout);
    assert_eq!(count(&h), before, "the map's Ctrl+D isn't the layout's");
    // In the layout's window, it duplicates.
    h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    steps(&mut h);
    h.state_mut().layout.selected = Some(text);
    h.event(ctrl_d(true));
    h.event(ctrl_d(false));
    steps(&mut h);
    assert_eq!(count(&h), before.map(|n| n + 1));
}

#[test]
fn with_the_layout_out_the_tabs_follow_the_map_in_view() {
    let (mut h, _) = harness(true);
    for i in 0..20 {
        run(&mut h, "map.new", json!({"name": format!("Map {i}")}));
    }
    run(&mut h, "layout.activate", json!({"name": "Sheet"}));
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    // The first map's tab, scrolled out of sight by the layout's at the row's end, comes back.
    run(&mut h, "map.activate", json!({"name": "Map 0"}));
    assert!(h.state().session.active_layout.is_some());
    let tab = h.get_by_label("Map 0").rect();
    assert!(tab.min.x >= 0.0 && tab.max.x <= 1000.0, "{tab:?}");
}

#[test]
fn an_arrow_pressed_on_the_map_doesnt_nudge_a_layout_pressed_after_it() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let view = h.state().ui.in_use.view().expect("the view was drawn");
    let map = egui::pos2(view.left() + 4.0, view.bottom() - 4.0);
    click(&mut h, map);
    assert_eq!(crate::inuse::pane(h.state()), Pane::View);
    h.state_mut().layout.selected = Some(text);
    let x = element_x(&h, text);
    // An arrow on the map, then, in the same frame, a press on the layout's window.
    let arrow = |pressed| Event::Key { key: Key::ArrowRight, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let at = rect.center() + egui::vec2(0.0, 40.0);
    h.input_mut().events.extend([
        arrow(true),
        arrow(false),
        Event::PointerMoved(at),
        Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
    ]);
    h.step();
    assert_eq!(crate::inuse::pane(h.state()), Pane::Layout);
    assert_eq!(element_x(&h, text), x, "the map's arrow isn't the layout's");
}

#[test]
fn inside_a_small_view_the_window_and_its_title_bar_stay_in_it() {
    let (mut h, _) = harness(false);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    // The app window shrunk to a view smaller than the layout window's least size (480 × 360).
    h.set_size(egui::vec2(500.0, 380.0));
    steps(&mut h);
    let view = h.state().ui.in_use.view().expect("the view was drawn");
    assert!(view.width() < 480.0 + 24.0 || view.height() < 360.0 + 24.0, "{view:?}");
    // egui keeps a window constrained to an area within it, its least size aside.
    let rect = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("detached_window", "layout")))).expect("the window was drawn");
    assert!(view.expand(1.0).contains_rect(rect), "{rect:?} out of {view:?}");
}

#[test]
fn undo_pressed_in_the_layouts_window_is_the_projects_not_the_maps_sketch() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let x = element_x(&h, text).unwrap();
    let li = h.state().session.active_layout.unwrap();
    run(&mut h, "layout.update", json!({"layout": li, "element": text, "x": x + 10.0}));
    sketch_on_the_map(&mut h);
    // Undo in the layout's window, then, in the same frame, a press on the map.
    let view = h.state().ui.in_use.view().expect("the view was drawn");
    let map = egui::pos2(view.left() + 4.0, view.bottom() - 4.0);
    assert!(!rect.contains(map));
    let undo = |pressed| Event::Key { key: Key::Z, physical_key: None, pressed, repeat: false, modifiers: Modifiers::COMMAND };
    h.input_mut().events.extend([
        undo(true),
        undo(false),
        Event::PointerMoved(map),
        Event::PointerButton { pos: map, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
    ]);
    h.step();
    assert_eq!(crate::inuse::pane(h.state()), Pane::View);
    assert_eq!(h.state().map.sketch_len(), 2, "the sketch keeps its vertices");
    assert_eq!(element_x(&h, text), Some(x), "the project's last change is undone");
}

/// A line being drawn on the map, two vertices so far.
fn sketch_on_the_map(h: &mut Harness<'static, RustGisApp>) {
    for x in [0.0, 10.0] {
        h.state_mut().map.add_sketch_point_for_tests(rustgis_engine::geom::Coord::new(x, 0.0));
    }
}

/// A point on the map, out of the layout's window at `rect`.
fn on_the_map(h: &Harness<'static, RustGisApp>, rect: Rect) -> Pos2 {
    let view = h.state().ui.in_use.view().expect("the view was drawn");
    let map = egui::pos2(view.left() + 4.0, view.bottom() - 4.0);
    assert!(!rect.contains(map), "{map:?} in {rect:?}");
    map
}

fn key(key: Key, pressed: bool, repeat: bool, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed, repeat, modifiers }
}

#[test]
fn esc_in_the_layouts_window_leaves_the_maps_sketch() {
    let (mut h, text) = harness(false);
    layout_in_use(&mut h, text);
    sketch_on_the_map(&mut h);
    h.state_mut().layout.navigate = true;
    h.key_press(Key::Escape);
    steps(&mut h);
    assert!(!h.state().layout.navigate, "the layout's Esc stops its navigation");
    assert_eq!(h.state().map.sketch_len(), 2, "the map's sketch stays");
}

#[test]
fn an_arrow_held_from_the_layout_doesnt_pan_the_map_after_a_press_on_it() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let map = on_the_map(&h, rect);
    let camera = |h: &Harness<'static, RustGisApp>| format!("{:?}", h.state().session.map().camera);
    h.event(key(Key::ArrowRight, true, false, Modifiers::NONE));
    steps(&mut h);
    let before = camera(&h);
    // Still held, the map is pressed: the arrow stays the layout's.
    click(&mut h, map);
    assert_eq!(crate::inuse::pane(h.state()), Pane::View);
    steps(&mut h);
    assert_eq!(camera(&h), before, "the map stays");
    h.event(key(Key::ArrowRight, false, false, Modifiers::NONE));
    steps(&mut h);
}

#[test]
fn two_undos_in_a_frame_each_go_to_their_own_pane() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let x = element_x(&h, text).unwrap();
    let li = h.state().session.active_layout.unwrap();
    run(&mut h, "layout.update", json!({"layout": li, "element": text, "x": x + 10.0}));
    sketch_on_the_map(&mut h);
    let map = on_the_map(&h, rect);
    let at = rect.center() + egui::vec2(0.0, 40.0);
    let press = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    // Undo on the map, then Undo in the layout's window, in one frame.
    h.input_mut().events.extend([
        Event::PointerMoved(map),
        press(map, true),
        press(map, false),
        key(Key::Z, true, false, Modifiers::COMMAND),
        key(Key::Z, false, false, Modifiers::COMMAND),
        Event::PointerMoved(at),
        press(at, true),
        press(at, false),
        key(Key::Z, true, false, Modifiers::COMMAND),
        key(Key::Z, false, false, Modifiers::COMMAND),
    ]);
    steps(&mut h);
    assert_eq!(h.state().map.sketch_len(), 1, "the map's Undo took one vertex");
    assert_eq!(element_x(&h, text), Some(x), "the layout's Undo undid the project's change");
}

#[test]
fn undo_held_from_the_layout_stays_the_projects_after_a_press_on_the_map() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let x = element_x(&h, text).unwrap();
    let li = h.state().session.active_layout.unwrap();
    run(&mut h, "layout.update", json!({"layout": li, "element": text, "x": x + 10.0}));
    run(&mut h, "layout.update", json!({"layout": li, "element": text, "x": x + 20.0}));
    sketch_on_the_map(&mut h);
    let map = on_the_map(&h, rect);
    h.event(key(Key::Z, true, false, Modifiers::COMMAND));
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + 10.0));
    // Still held, the map is pressed; the key repeats.
    click(&mut h, map);
    assert_eq!(crate::inuse::pane(h.state()), Pane::View);
    h.event(key(Key::Z, true, true, Modifiers::COMMAND));
    steps(&mut h);
    assert_eq!(h.state().map.sketch_len(), 2, "the map's sketch keeps its vertices");
    assert_eq!(element_x(&h, text), Some(x), "the repeat undid the project's change");
    h.event(key(Key::Z, false, false, Modifiers::COMMAND));
    steps(&mut h);
}

#[test]
fn ctrl_d_held_from_the_map_doesnt_duplicate_the_layouts_element_after_a_press_on_it() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let count = |h: &Harness<'static, RustGisApp>| {
        let li = h.state().session.active_layout.unwrap();
        h.state().session.project.layouts.get(li).map(|l| l.elements.len())
    };
    let before = count(&h);
    let map = on_the_map(&h, rect);
    click(&mut h, map);
    assert_eq!(crate::inuse::pane(h.state()), Pane::View);
    h.state_mut().layout.selected = Some(text);
    h.event(key(Key::D, true, false, Modifiers::COMMAND));
    steps(&mut h);
    assert_eq!(count(&h), before);
    // Still held, the layout's window is pressed; the key repeats.
    click(&mut h, rect.center() + egui::vec2(0.0, 40.0));
    assert_eq!(crate::inuse::pane(h.state()), Pane::Layout);
    h.state_mut().layout.selected = Some(text);
    h.event(key(Key::D, true, true, Modifiers::COMMAND));
    steps(&mut h);
    assert_eq!(count(&h), before, "the map's held Ctrl+D isn't the layout's");
    h.event(key(Key::D, false, false, Modifiers::COMMAND));
    steps(&mut h);
}

#[test]
fn each_arrow_of_a_frame_nudges_by_the_pane_it_went_down_in() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let map = on_the_map(&h, rect);
    let at = rect.center() + egui::vec2(0.0, 40.0);
    let x = element_x(&h, text).unwrap();
    let press = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let arrow = |pressed| key(Key::ArrowRight, pressed, false, Modifiers::NONE);
    // An arrow in the layout's window, then one on the map, in one frame.
    h.input_mut().events.extend([
        arrow(true),
        arrow(false),
        Event::PointerMoved(map),
        press(map, true),
        press(map, false),
        arrow(true),
        arrow(false),
    ]);
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + super::NUDGE_MM), "only the layout's arrow nudges");
    // The other way round: the map's first, then the layout's.
    h.state_mut().layout.selected = Some(text);
    h.input_mut().events.extend([
        arrow(true),
        arrow(false),
        Event::PointerMoved(at),
        press(at, true),
        press(at, false),
        arrow(true),
        arrow(false),
    ]);
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + 2.0 * super::NUDGE_MM), "the layout's arrow nudges");
}

#[test]
fn f2_in_the_layouts_window_renames_the_layout() {
    let (mut h, _) = harness(true);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    press(&mut h, Modifiers::NONE, Key::F2);
    assert_eq!(h.state().dialogs.open, Some("renameLayout"));
    // With Model Designer in the main window's view too.
    h.state_mut().dialogs.open = None;
    crate::modeldesigner::open(h.state_mut(), None).unwrap();
    steps(&mut h);
    assert!(h.state().mb.shown());
    press(&mut h, Modifiers::NONE, Key::F2);
    assert_eq!(h.state().dialogs.open, Some("renameLayout"));
}

#[test]
fn a_backspace_on_the_map_and_one_over_the_layout_each_act_on_their_own() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    sketch_on_the_map(&mut h);
    let map = on_the_map(&h, rect);
    let at = rect.center() + egui::vec2(0.0, 40.0);
    // A scroll over the map and Backspace there, then, in the same frame, a scroll over the
    // layout's window and Backspace there.
    h.input_mut().events.extend([
        Event::PointerMoved(map),
        wheel(),
        key(Key::Backspace, true, false, Modifiers::NONE),
        key(Key::Backspace, false, false, Modifiers::NONE),
        Event::PointerMoved(at),
        wheel(),
        key(Key::Backspace, true, false, Modifiers::NONE),
        key(Key::Backspace, false, false, Modifiers::NONE),
    ]);
    steps(&mut h);
    assert_eq!(h.state().map.sketch_len(), 1, "the map's Backspace took one vertex");
    assert_eq!(element_x(&h, text), None, "the layout's Backspace deleted its element");
}

#[test]
fn with_model_designer_in_view_the_layouts_window_inside_the_app_keeps_its_keys() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let x = element_x(&h, text).unwrap();
    let li = h.state().session.active_layout.unwrap();
    run(&mut h, "layout.update", json!({"layout": li, "element": text, "x": x + 10.0}));
    crate::modeldesigner::open(h.state_mut(), None).unwrap();
    steps(&mut h);
    assert!(h.state().mb.shown());
    click(&mut h, rect.center() + egui::vec2(0.0, 40.0));
    assert_eq!(crate::inuse::pane(h.state()), Pane::Layout);
    h.event(key(Key::Z, true, false, Modifiers::COMMAND));
    h.event(key(Key::Z, false, false, Modifiers::COMMAND));
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x), "Undo is the project's, not the model's");
    h.event(key(Key::Y, true, false, Modifiers::COMMAND));
    h.event(key(Key::Y, false, false, Modifiers::COMMAND));
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + 10.0), "so is Redo");
    h.key_press(Key::F2);
    steps(&mut h);
    assert_eq!(h.state().dialogs.open, Some("renameLayout"));
    h.state_mut().dialogs.open = None;
    // With a model's step selected, Delete is the layout's too.
    h.state_mut().mb.selected = Some("step".into());
    h.state_mut().layout.selected = Some(text);
    h.key_press(Key::Delete);
    steps(&mut h);
    assert_eq!(element_x(&h, text), None, "the layout's element is deleted");
}

use crate::inuse::wheel_for_tests as wheel;

#[test]
fn a_backspace_held_from_another_pane_doesnt_delete_the_layouts_element() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    crate::inuse::use_for_tests(h.state_mut(), Pane::Other);
    h.event(key(Key::Backspace, true, false, Modifiers::NONE));
    steps(&mut h);
    // In one frame: the wheel over the layout's window, a repeat, and the key let go.
    h.input_mut().events.extend([
        Event::PointerMoved(rect.center()),
        wheel(),
        key(Key::Backspace, true, true, Modifiers::NONE),
        key(Key::Backspace, false, false, Modifiers::NONE),
    ]);
    steps(&mut h);
    assert_eq!(crate::inuse::pane(h.state()), Pane::Layout);
    assert!(element_x(&h, text).is_some(), "the element stays");
}

#[test]
fn ctrl_d_held_from_the_map_and_let_go_on_the_layout_doesnt_duplicate() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let count = |h: &Harness<'static, RustGisApp>| {
        let li = h.state().session.active_layout.unwrap();
        h.state().session.project.layouts.get(li).map(|l| l.elements.len())
    };
    let before = count(&h);
    let map = on_the_map(&h, rect);
    click(&mut h, map);
    h.state_mut().layout.selected = Some(text);
    h.event(key(Key::D, true, false, Modifiers::COMMAND));
    steps(&mut h);
    // In one frame: the wheel over the layout's window, a repeat, and the key let go.
    h.input_mut().events.extend([
        Event::PointerMoved(rect.center()),
        wheel(),
        key(Key::D, true, true, Modifiers::COMMAND),
        key(Key::D, false, false, Modifiers::COMMAND),
    ]);
    steps(&mut h);
    assert_eq!(crate::inuse::pane(h.state()), Pane::Layout);
    assert_eq!(count(&h), before, "the map's held Ctrl+D isn't the layout's");
}

#[test]
fn an_arrow_a_shortcut_took_on_the_map_doesnt_take_the_layouts_arrow_with_it() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let map = on_the_map(&h, rect);
    let x = element_x(&h, text).unwrap();
    // Alt+Shift+→ (Indent) on the map, then, in the same frame, → in the layout's window.
    let indent = Modifiers::ALT | Modifiers::SHIFT;
    h.input_mut().events.extend([
        Event::PointerMoved(map),
        wheel(),
        key(Key::ArrowRight, true, false, indent),
        key(Key::ArrowRight, false, false, indent),
        Event::PointerMoved(rect.center()),
        wheel(),
        key(Key::ArrowRight, true, false, Modifiers::NONE),
        key(Key::ArrowRight, false, false, Modifiers::NONE),
    ]);
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + super::NUDGE_MM), "the layout's arrow nudges once");
}

#[test]
fn undo_in_the_layouts_window_and_in_model_designer_each_undo_their_own() {
    let (mut h, text) = harness(false);
    let rect = layout_in_use(&mut h, text);
    let x = element_x(&h, text).unwrap();
    let li = h.state().session.active_layout.unwrap();
    run(&mut h, "layout.update", json!({"layout": li, "element": text, "x": x + 10.0}));
    run(&mut h, "layout.update", json!({"layout": li, "element": text, "x": x + 20.0}));
    crate::modeldesigner::open(h.state_mut(), None).unwrap();
    // One edit on the canvas to undo: a node duplicated.
    let node = rustgis_engine::project::ModelNode { id: "in".into(), ..Default::default() };
    h.state_mut().mb.graph.nodes.push(node);
    h.state_mut().mb.selected = Some("in".into());
    assert!(h.state_mut().mb.duplicate_selected());
    steps(&mut h);
    let canvas = on_the_map(&h, rect);
    // Undo over Model Designer's canvas, then, in the same frame, Undo in the layout's window.
    h.input_mut().events.extend([
        Event::PointerMoved(canvas),
        wheel(),
        key(Key::Z, true, false, Modifiers::COMMAND),
        key(Key::Z, false, false, Modifiers::COMMAND),
        Event::PointerMoved(rect.center()),
        wheel(),
        key(Key::Z, true, false, Modifiers::COMMAND),
        key(Key::Z, false, false, Modifiers::COMMAND),
    ]);
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + 10.0), "the project's last change alone is undone");
    assert_eq!(h.state().mb.graph.nodes.len(), 1, "and the canvas's duplicate");
}

#[test]
fn a_shortcut_of_the_users_that_sets_a_tool_works_in_the_layouts_window() {
    let (mut h, _) = harness(true);
    let chord = crate::keymap::Chord::parse("Mod+T").unwrap();
    assert!(h.state_mut().ui.keymap.assign(chord, "tool.set", json!({"tool": "select"})));
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    press(&mut h, Modifiers::COMMAND, Key::T);
    assert_eq!(h.state().session.tool, rustgis_engine::Tool::Select);
    // Esc there still stops the layout's tool alone.
    h.state_mut().layout.navigate = true;
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(!h.state().layout.navigate);
    assert_eq!(h.state().session.tool, rustgis_engine::Tool::Select, "the map's tool stays");
}

#[test]
fn ctrl_d_held_in_model_designer_keeps_duplicating_beside_a_ctrl_y() {
    let (mut h, _) = harness(false);
    crate::modeldesigner::open(h.state_mut(), None).unwrap();
    let node = rustgis_engine::project::ModelNode { id: "in".into(), ..Default::default() };
    h.state_mut().mb.graph.nodes.push(node);
    h.state_mut().mb.selected = Some("in".into());
    steps(&mut h);
    h.event(key(Key::D, true, false, Modifiers::COMMAND));
    steps(&mut h);
    assert_eq!(h.state().mb.graph.nodes.len(), 2);
    // Still held, it repeats as Ctrl+Y is pressed, in one frame.
    h.input_mut().events.extend([key(Key::D, true, true, Modifiers::COMMAND), key(Key::Y, true, false, Modifiers::COMMAND)]);
    steps(&mut h);
    assert_eq!(h.state().mb.graph.nodes.len(), 3, "the repeat duplicated again");
    h.event(key(Key::D, false, false, Modifiers::COMMAND));
    steps(&mut h);
}

/// Whether the selected text's Format pane ("Layout: Text") was drawn in the system window's last
/// pass.
fn format_in_window() -> bool {
    WINDOW.with_borrow(|w| w.texts.iter().any(|t| t == "Layout: Text"))
}

#[test]
fn the_selected_elements_format_pane_is_beside_the_sheet_in_its_window() {
    let (mut h, text) = harness(true);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    h.state_mut().ui.right = None;
    h.state_mut().layout.selected = None;
    steps(&mut h);
    assert!(!format_in_window());
    // Selected again: its properties are beside the sheet, and the main window's right pane, which
    // shows the map's, stays as it was.
    h.state_mut().layout.selected = Some(text);
    steps(&mut h);
    assert!(format_in_window(), "{:?}", WINDOW.with_borrow(|w| w.texts.clone()));
    assert!(page_in_window());
    assert_eq!(h.state().ui.right, None);
    // With Model Designer in the main window's view too.
    crate::modeldesigner::open(h.state_mut(), None).unwrap();
    steps(&mut h);
    assert!(h.state().mb.shown());
    assert!(format_in_window());
    // Back in the main window, still selected, it opens the right pane on it.
    h.state_mut().mb.active = false;
    run(&mut h, "ui.layout.window", json!({"detached": false}));
    assert_eq!(h.state().layout.selected, Some(text));
    assert_eq!(h.state().ui.right, Some(crate::RightPane::Format));
}

#[test]
fn inside_the_app_the_windows_format_pane_edits_the_element() {
    let (mut h, text) = harness(false);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Locked").click();
    steps(&mut h);
    let li = h.state().session.active_layout.unwrap();
    assert!(h.state().session.project.layouts[li].element(text).unwrap().locked);
}

#[test]
fn with_the_layout_out_the_main_windows_format_pane_leaves_it_to_its_window() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Sheet"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let p = json!({"layout": li, "kind": "text", "text": "Title", "x": 20, "y": 20, "w": 40, "h": 8});
    app.layout.selected = app.run("layout.addElement", p).unwrap()["element"].as_u64().map(|id| id as u32);
    let mut fonts = false;
    let mut pane = Harness::builder().build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            let t = crate::theme::Tokens::get(ui.ctx());
            crate::graphicformat::show(app, ui, &t);
        },
        app,
    );
    pane.run_steps(2);
    pane.get_by_label("Layout: Text");
    pane.state_mut().layout.window.out = true;
    pane.run_steps(2);
    assert!(pane.query_by_label("Layout: Text").is_none());
    pane.get_by_label("Select one text on the map to format it. The layout's elements are formatted in its window.");
}

/// Inside the app, with the layout in its window: " page" typed after "Title" in the selected
/// text's field there, the field still having the keys.
fn typed_in_the_window(h: &mut Harness<'static, RustGisApp>) {
    run(h, "ui.layout.window", json!({"detached": true}));
    let role = egui::accesskit::Role::MultilineTextInput;
    h.query_all_by_role(role).find(|n| n.value().as_deref() == Some("Title")).expect("the text's field, in the window").focus();
    steps(h);
    h.query_all_by_role(role).find(|n| n.is_focused()).unwrap().type_text(" page");
    steps(h);
}

/// The text of element `id` of the open layout.
fn text_of(h: &Harness<'static, RustGisApp>, id: u32) -> String {
    let li = h.state().session.active_layout.unwrap();
    match &h.state().session.project.layouts[li].element(id).unwrap().kind {
        rustgis_engine::map::layout::ElementKind::Text { text, .. } => text.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn inside_the_app_text_typed_in_the_windows_format_pane_is_saved() {
    let (mut h, text) = harness(false);
    typed_in_the_window(&mut h);
    // Still in the field: kept there, not yet sent.
    assert_eq!(text_of(&h, text), "Title");
    // The selection cleared while the field has the keys: the text goes with it.
    h.state_mut().layout.selected = None;
    steps(&mut h);
    assert_eq!(text_of(&h, text), "Title page");
}

/// The system window out, with " page" after "Title" in the draft of the selected text's field
/// there, as typing leaves it (no field is focused here: one frame drawn would drop it).
fn typed_in_the_system_window(h: &mut Harness<'static, RustGisApp>, text: u32) {
    run(h, "ui.layout.window", json!({"detached": true}));
    let li = h.state().session.active_layout.unwrap();
    h.state_mut().layout.typing.insert((li, text, "text".into()), "Title page".into());
    h.state_mut().layout.drawn = Some((li, text));
}

#[test]
fn text_typed_in_the_windows_format_pane_is_saved_as_the_window_moves() {
    use crate::detach::Part;
    let (mut h, text) = harness(true);
    typed_in_the_system_window(&mut h, text);
    // Saved as the move is made, before the other window's pane draws the element: its field
    // there is another one, without the keys, which would drop the text.
    super::Window::moved(h.state_mut(), false);
    assert_eq!(text_of(&h, text), "Title page");
}

#[test]
fn text_being_typed_is_saved_as_another_window_comes_in_front() {
    let (mut h, text) = harness(true);
    typed_in_the_system_window(&mut h, text);
    let undo = |h: &Harness<'static, RustGisApp>| h.state().session.undo_labels().count();
    let before = undo(&h);
    WINDOW.with_borrow_mut(|w| w.unfocused = true);
    steps(&mut h);
    assert_eq!(text_of(&h, text), "Title page");
    // Sent once, over the frames the window stays behind.
    assert_eq!(undo(&h), before + 1);
}

#[test]
fn nothing_is_sent_while_the_system_window_has_the_keys() {
    let (mut h, text) = harness(true);
    typed_in_the_system_window(&mut h, text);
    let undo = |h: &Harness<'static, RustGisApp>| h.state().session.undo_labels().count();
    let before = undo(&h);
    steps(&mut h);
    // No command runs for the draft while the window is in front: the text isn't the element's.
    assert_eq!(text_of(&h, text), "Title");
    assert_eq!(undo(&h), before);
}

/// The main window behind the layout's system window, where text is being typed: that text is
/// the window's, and stays being typed there (#4061).
#[test]
fn the_main_window_behind_leaves_the_text_typed_in_the_layouts_window() {
    let (mut h, text) = harness(true);
    typed_in_the_system_window(&mut h, text);
    let undo = |h: &Harness<'static, RustGisApp>| h.state().session.undo_labels().count();
    let before = undo(&h);
    h.input_mut().focused = false;
    steps(&mut h);
    assert_eq!(text_of(&h, text), "Title");
    assert_eq!(undo(&h), before);
}

/// Inside the app (the browser), the layout's window is in the page: the page behind another
/// saves the text typed there, as the main window's own (#4061).
#[test]
fn inside_the_app_text_typed_in_the_windows_format_pane_is_saved_as_the_app_goes_behind() {
    let (mut h, text) = harness(false);
    typed_in_the_window(&mut h);
    let undo = |h: &Harness<'static, RustGisApp>| h.state().session.undo_labels().count();
    let before = undo(&h);
    h.input_mut().focused = false;
    steps(&mut h);
    assert_eq!(text_of(&h, text), "Title page");
    assert_eq!(undo(&h), before + 1);
}

#[test]
fn inside_the_app_a_click_on_the_selected_element_leaves_the_main_windows_pane() {
    let (mut h, text) = harness(false);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    h.state_mut().ui.right = None;
    // The page's area in the window: its widget that takes clicks and drags, the largest there.
    let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique(("detached_window", "layout")));
    let area = h.ctx.viewport(|v| {
        let page = v.this_pass.widgets.get_layer(layer).filter(|w| w.sense.senses_click() && w.sense.senses_drag());
        page.map(|w| w.rect).max_by(|a, b| a.area().total_cmp(&b.area()))
    });
    let li = h.state().session.active_layout.unwrap();
    let layout = h.state().session.project.layouts[li].clone();
    let (page, s) = super::page_rect(&h.state().layout, area.expect("the page was drawn"), &layout);
    // The middle of the text (20, 20, 40 by 8 mm).
    click(&mut h, super::to_screen(page, s, (40.0, 24.0)));
    assert_eq!(h.state().layout.selected, Some(text));
    assert_eq!(h.state().ui.right, None, "its Format pane is the window's");
}

fn elements(h: &Harness<'static, RustGisApp>) -> Option<usize> {
    let li = h.state().session.active_layout?;
    h.state().session.project.layouts.get(li).map(|l| l.elements.len())
}

#[test]
fn two_ctrl_d_in_a_frame_of_the_system_window_duplicate_twice() {
    let (mut h, _) = harness(true);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    let before = elements(&h).unwrap();
    let d = |pressed| key(Key::D, pressed, false, Modifiers::COMMAND);
    WINDOW.with_borrow_mut(|w| w.events.extend([d(true), d(false), d(true), d(false)]));
    steps(&mut h);
    assert_eq!(elements(&h), Some(before + 2), "one copy for each press");
}

#[test]
fn an_arrow_held_in_the_system_window_nudges_once_a_frame() {
    let (mut h, text) = harness(true);
    run(&mut h, "ui.layout.window", json!({"detached": true}));
    let x = element_x(&h, text).unwrap();
    let arrow = |pressed, repeat| key(Key::ArrowRight, pressed, repeat, Modifiers::NONE);
    // Pressed, and repeated on the same frame: the press nudges, the repeat doesn't.
    WINDOW.with_borrow_mut(|w| w.events.extend([arrow(true, false), arrow(true, true)]));
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + super::NUDGE_MM));
    // Two repeats in one frame: one nudge.
    WINDOW.with_borrow_mut(|w| w.events.extend([arrow(true, true), arrow(true, true)]));
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + 2.0 * super::NUDGE_MM));
    WINDOW.with_borrow_mut(|w| w.events.push(arrow(false, false)));
    steps(&mut h);
}

#[test]
fn with_no_layout_open_the_window_is_refused_and_putting_it_back_is_taken() {
    let (mut h, _) = harness(true);
    run(&mut h, "layout.close", Value::Null);
    assert_eq!(h.state().session.active_layout, None);
    for asked in [json!({"detached": true}), Value::Null, json!({})] {
        let done = h.state_mut().run("ui.layout.window", asked.clone());
        assert_eq!(done.err().as_deref(), Some("Open a layout first."), "{asked}");
        steps(&mut h);
        assert!(!h.state().layout.window.out, "{asked}");
    }
    // Junk is still refused as junk.
    let junk = h.state_mut().run("ui.layout.window", json!({"detached": 1}));
    assert_eq!(junk.err().as_deref(), Some("\"detached\" is true or false"));
    // A window saved out can be put back with no layout open, and so can the toggle.
    h.state_mut().layout.window.out = true;
    run(&mut h, "ui.layout.window", json!({"detached": false}));
    assert!(!h.state().layout.window.out);
    h.state_mut().layout.window.out = true;
    run(&mut h, "ui.layout.window", Value::Null);
    assert!(!h.state().layout.window.out, "the toggle puts it back");
}

#[test]
fn a_window_asked_for_then_the_layout_closed_is_taken_back_by_the_toggle() {
    let (mut h, _) = harness(true);
    // All before a frame draws the move.
    let app = h.state_mut();
    app.run("ui.layout.window", json!({"detached": true})).unwrap();
    app.run("layout.close", Value::Null).unwrap();
    let toggled = app.run("ui.layout.window", Value::Null);
    assert!(toggled.is_ok(), "{toggled:?}");
    steps(&mut h);
    assert!(!h.state().layout.window.out, "the toggle took the move back");
}

#[test]
fn inside_the_app_an_arrow_held_on_the_layout_nudges_once_a_frame() {
    let (mut h, text) = harness(false);
    layout_in_use(&mut h, text);
    let x = element_x(&h, text).unwrap();
    let arrow = |pressed, repeat| key(Key::ArrowRight, pressed, repeat, Modifiers::NONE);
    h.input_mut().events.extend([arrow(true, false), arrow(true, true)]);
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + super::NUDGE_MM));
    h.input_mut().events.extend([arrow(true, true), arrow(true, true)]);
    steps(&mut h);
    assert_eq!(element_x(&h, text), Some(x + 2.0 * super::NUDGE_MM));
    h.event(arrow(false, false));
    steps(&mut h);
}

/// `ui.layoutSelect` takes an id or a name as `layout.*` does (#4398), and a value it can't read
/// leaves the selection as it was (#4611).
#[test]
fn layout_select_takes_a_name_and_refuses_what_it_cannot_read() {
    let mut app = RustGisApp::with_sample();
    assert!(app.run("ui.layoutSelect", json!({"element": "Title"})).unwrap_err().contains("Open a layout first."));
    app.run("layout.new", json!({"name": "Sheet", "template": "blank"})).unwrap();
    let mut add = |name: &str| {
        let id = app.run("layout.addElement", json!({"kind": "text", "text": "x"})).unwrap()["element"].as_u64().unwrap();
        app.run("layout.update", json!({"element": id, "name": name})).unwrap();
        id as u32
    };
    let (title, other) = (add("Title"), add("Other"));
    app.run("ui.layoutSelect", json!({"element": "title"})).unwrap();
    assert_eq!(app.layout.selected, Some(title));
    app.run("ui.layoutSelect", json!({"element": other})).unwrap();
    assert_eq!(app.layout.selected, Some(other));
    for junk in [json!("Nope"), json!(true), json!(-1), json!(1.5), json!(999), json!(u64::from(u32::MAX) + 1)] {
        assert!(app.run("ui.layoutSelect", json!({"element": junk})).is_err());
        assert_eq!(app.layout.selected, Some(other), "{junk}");
    }
    // A saved file may repeat a name: it is refused, as `layout.*` does.
    let li = app.session.active_layout.unwrap();
    app.session.project.layouts[li].elements.iter_mut().for_each(|e| e.name = "Twin".into());
    let err = app.run("ui.layoutSelect", json!({"element": "Twin"})).unwrap_err();
    assert!(err.contains("elements are named"), "{err}");
    assert_eq!(app.layout.selected, Some(other));
    app.run("ui.layoutSelect", json!({"element": null})).unwrap();
    assert_eq!(app.layout.selected, None);
}
