use std::cell::RefCell;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};

use super::*;
use crate::RightPane;

/// What the script's system window was given, and what it drew and asked, in its last pass.
#[derive(Default)]
struct Window {
    events: Vec<Event>,
    close: bool,
    blurred: bool,
    /// The window was reported as losing the focus, once.
    left: bool,
    passes: usize,
    texts: Vec<String>,
    size: Option<egui::Vec2>,
    asked: Vec<(ViewportId, ViewportCommand)>,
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
        WINDOW.with_borrow_mut(|w| w.size = window.builder.inner_size);
        let (mut events, close, blurred, left) = WINDOW
            .with_borrow_mut(|w| (std::mem::take(&mut w.events), std::mem::take(&mut w.close), w.blurred, std::mem::take(&mut w.left)));
        if left {
            events.push(Event::WindowFocused(false));
        }
        let mut input = egui::RawInput {
            viewport_id: id,
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(760.0, 680.0))),
            focused: !blurred,
            events,
            ..Default::default()
        };
        let mut info = egui::ViewportInfo { focused: Some(!blurred), ..Default::default() };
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

/// The side panes, the Script pane among them if open, and the window, as the app draws them in a
/// frame.
fn harness(script: &str, system: bool) -> Harness<'static, RustGisApp> {
    WINDOW.take();
    if system {
        system_windows();
    }
    let mut app = RustGisApp::with_sample();
    app.workflow.script = script.into();
    app.ui.open_right(RightPane::Script);
    let mut fonts = false;
    let mut h = Harness::builder().with_size(egui::vec2(800.0, 600.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            let ctx = ui.ctx().clone();
            crate::fieldmenu::play(app, &ctx);
            // The side panes, with the right one's header and its Detach.
            crate::panes::show(app, ui);
            show(app, &ctx);
            if !owns_details(app, &ctx) {
                crate::analysispane::script_details(app, &ctx);
            }
            crate::fieldmenu::show(app, &ctx);
        },
        app,
    );
    h.ctx.set_embed_viewports(!system);
    steps(&mut h);
    h
}

fn steps(h: &mut Harness<'static, RustGisApp>) {
    for _ in 0..4 {
        step(h);
    }
}

/// A frame, keeping what it asked of the windows: egui hands a child's requests out with the main
/// window's.
fn step(h: &mut Harness<'static, RustGisApp>) {
    h.step();
    let asked: Vec<_> = h.output().viewport_output.iter().flat_map(|(to, v)| v.commands.iter().map(|c| (*to, c.clone()))).collect();
    WINDOW.with_borrow_mut(|w| w.asked.extend(asked));
}

fn run(h: &mut Harness<'static, RustGisApp>, id: &str, params: Value) {
    let done = h.state_mut().run(id, params);
    assert!(done.is_ok(), "{done:?}");
    steps(h);
}

fn detach(h: &mut Harness<'static, RustGisApp>) {
    run(h, "ui.script.window", json!({"detached": true}));
}

fn shown() -> Vec<String> {
    WINDOW.with_borrow(|w| w.texts.clone())
}

fn asked_focus(of: ViewportId) -> bool {
    WINDOW.with_borrow(|w| w.asked.iter().any(|(to, c)| *to == of && *c == ViewportCommand::Focus))
}

fn press(h: &mut Harness<'static, RustGisApp>, modifiers: Modifiers, key: Key) {
    let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
    WINDOW.with_borrow_mut(|w| w.events.extend([event(true), event(false)]));
    steps(h);
}

#[test]
fn the_editor_moves_to_its_window_and_back_with_its_script() {
    let mut h = harness("map.zoomIn {}\nmap.zoomOut {}", true);
    detach(&mut h);
    assert_eq!(h.state().ui.right, None);
    assert!(WINDOW.with_borrow(|w| w.passes) > 0);
    assert!(shown().iter().any(|t| t == "map.zoomIn {}\nmap.zoomOut {}"), "{:?}", shown());
    assert!(shown().iter().any(|t| t == "Attach"));
    assert!(shown().iter().any(|t| t == "2"), "line numbers: {:?}", shown());
    // Asked again, nothing moves.
    detach(&mut h);
    assert_eq!(h.state().ui.right, None);
    run(&mut h, "ui.script.window", json!({"detached": false}));
    assert_eq!(h.state().ui.right, Some(RightPane::Script));
    assert_eq!(h.state().workflow.script, "map.zoomIn {}\nmap.zoomOut {}");
    h.get_by_label("Detach");
    // Without a value it goes the other way.
    run(&mut h, "ui.script.window", Value::Null);
    assert_eq!(h.state().ui.right, None);
}

#[test]
fn the_buttons_detach_and_closing_the_window_attaches() {
    let mut h = harness("map.zoomIn {}", true);
    h.get_by_label("Detach").click();
    steps(&mut h);
    assert_eq!(h.state().ui.right, None);
    WINDOW.with_borrow_mut(|w| w.close = true);
    steps(&mut h);
    assert_eq!(h.state().ui.right, Some(RightPane::Script));
    assert_eq!(h.state().workflow.script, "map.zoomIn {}");
}

/// The Script tab's menu has Detach, as the other right panes' tabs have (#4113).
#[test]
fn detach_in_the_script_tabs_menu() {
    let mut h = harness("map.zoomIn {}", true);
    h.get_by_label("Script").click_secondary();
    steps(&mut h);
    crate::detach::menu_detach(&h).click();
    steps(&mut h);
    assert!(h.state().workflow.script_window.out);
    assert_eq!(h.state().ui.right, None);
}

#[test]
fn opening_the_script_while_detached_says_where_it_is_and_brings_the_window_forward() {
    let mut h = harness("map.zoomIn {}", true);
    detach(&mut h);
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    run(&mut h, "ui.pane.script", Value::Null);
    assert!(asked_focus(viewport()));
    h.get_by_label("The script is in a window of its own.");
    // Out already: no Detach on the pane's header, nor in its tab's menu.
    assert!(h.query_by_label("Detach").is_none());
    h.get_by_label("Script").click_secondary();
    steps(&mut h);
    assert!(h.query_by_label("Close Others").is_some(), "the tab's menu is open");
    assert!(h.query_by_label("Detach").is_none());
    h.key_press(egui::Key::Escape);
    steps(&mut h);
    h.get_by_label("Bring it back").click();
    steps(&mut h);
    h.get_by_label("Detach");
}

#[test]
fn a_script_opened_from_the_log_goes_to_the_window() {
    let mut h = harness("old", true);
    h.state_mut().ui.open_right(RightPane::Bookmarks);
    detach(&mut h);
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    let ctx = h.ctx.clone();
    crate::analysispane::open_script(h.state_mut(), &ctx, "map.rename {\"name\": \"Log\"}".into());
    steps(&mut h);
    assert!(asked_focus(viewport()));
    assert_eq!(h.state().ui.right, Some(RightPane::Bookmarks));
    press(&mut h, Modifiers::COMMAND, Key::Enter);
    assert_eq!(h.state().session.map().name, "Log");
}

#[test]
fn in_the_window_ctrl_keys_run_and_bare_keys_never_reach_the_app() {
    let mut h = harness("", true);
    for key in ["Mod+Shift+Y", "Y"] {
        h.state_mut().ui.keymap.assign(crate::keymap::Chord::parse(key).unwrap(), "ui.theme", Value::Null);
    }
    detach(&mut h);
    let dark = h.state().ui.dark;
    press(&mut h, Modifiers::NONE, Key::Y);
    press(&mut h, Modifiers::NONE, Key::Delete);
    assert_eq!(h.state().ui.dark, dark);
    assert_eq!(h.state().session.map().layers.len(), RustGisApp::with_sample().session.map().layers.len());
    press(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::Y);
    assert_ne!(h.state().ui.dark, dark);
}

#[test]
fn ctrl_enter_runs_in_the_window_unless_the_app_asks_something() {
    let mut h = harness("map.rename {\"name\": \"Ran\"}", true);
    detach(&mut h);
    // The window's box focused: each window keeps its own focus.
    h.state_mut().workflow.script_focus_requested = true;
    steps(&mut h);
    // The command search is up in the main window: the editor waits for it.
    h.state_mut().ui.command_search = Some(String::new());
    steps(&mut h);
    press(&mut h, Modifiers::COMMAND, Key::Enter);
    assert_ne!(h.state().session.map().name, "Ran");
    h.state_mut().ui.command_search = None;
    steps(&mut h);
    press(&mut h, Modifiers::COMMAND, Key::Enter);
    assert_eq!(h.state().session.map().name, "Ran");
}

#[test]
fn what_the_window_opens_in_the_main_one_brings_it_forward() {
    let mut h = harness("", true);
    h.state_mut().ui.keymap.assign(crate::keymap::Chord::parse("Mod+Shift+Y").unwrap(), "ui.commandSearch", Value::Null);
    detach(&mut h);
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    press(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::Y);
    assert!(h.state().ui.command_search.is_some());
    assert!(asked_focus(ViewportId::ROOT));
}

#[test]
fn the_results_and_the_right_click_menu_show_in_the_window() {
    let mut h = harness("map.zoomIn {}", true);
    h.get_by_label("Run").click();
    steps(&mut h);
    detach(&mut h);
    assert!(owns_details(h.state(), &h.ctx));
    h.state_mut().workflow.script_details = true;
    steps(&mut h);
    assert!(shown().iter().any(|t| t == "Script Results"), "{:?}", shown());
    h.state_mut().workflow.script_details = false;
    steps(&mut h);
    let at = Pos2::new(300.0, 120.0);
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
        WINDOW.with_borrow_mut(|w| w.events = events);
        step(&mut h);
    }
    steps(&mut h);
    assert!(shown().iter().any(|t| t == "Paste"), "{:?}", shown());
}

#[test]
fn another_project_leaves_the_window_blank() {
    let mut h = harness("map.zoomIn {}", true);
    detach(&mut h);
    assert!(shown().iter().any(|t| t == "map.zoomIn {}"));
    let done = h.state_mut().run("project.new", Value::Null);
    assert!(done.is_ok(), "{done:?}");
    step(&mut h);
    assert_eq!(h.state().workflow.script, "");
    assert!(!shown().iter().any(|t| t == "map.zoomIn {}"));
}

#[test]
fn inside_the_app_the_window_fits_a_small_screen() {
    let mut h = harness("map.zoomIn {}", false);
    detach(&mut h);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
    for label in ["Run", "Attach"] {
        let rect = h.get_by_label(label).rect();
        assert!(screen.contains_rect(rect), "{label}: {rect:?}");
    }
    assert!(!owns_details(h.state(), &h.ctx));
    // Its close button attaches, as closing the system window does.
    h.get_by_label("Close window").click();
    steps(&mut h);
    assert!(!h.state().workflow.script_window.out);
    assert_eq!(h.state().ui.right, Some(RightPane::Script));
}

#[test]
fn each_line_has_one_number_however_it_wraps() {
    let ctx = egui::Context::default();
    let mut seen = Vec::new();
    let mut widths = Vec::new();
    let mut out = ctx.run_ui(Default::default(), |ui| {
        let long = "x".repeat(200);
        for script in ["", "a", &format!("{long}\r\nb\r\n\r\nc"), "a\n"] {
            let galley = ui.fonts_mut(|f| f.layout(script.into(), egui::FontId::monospace(12.0), egui::Color32::BLACK, 100.0));
            let lines = numbered(&galley, egui::Rangef::EVERYTHING);
            assert!(lines.windows(2).all(|w| w[0].1.max <= w[1].1.min + 0.5), "{lines:?}");
            seen.push(lines.iter().map(|l| l.0).collect::<Vec<_>>());
        }
        widths = [1, 99, 9_999].map(|n| numbers_width(ui, &"a\n".repeat(n))).to_vec();
    });
    out.textures_delta.clear();
    assert_eq!(seen, [vec![1], vec![1], vec![1, 2, 3, 4], vec![1, 2]]);
    assert!(widths[0] > 4 && widths[1] > widths[0] && widths[2] > widths[1], "{widths:?}");
}

#[test]
fn attaching_with_the_right_click_menu_open_gives_the_fields_their_focus_rule_back() {
    let mut h = harness("map.zoomIn {}", true);
    let before = h.ctx.options(|o| format!("{:?}", o.input_options.surrender_focus_on));
    detach(&mut h);
    let at = Pos2::new(300.0, 120.0);
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
        WINDOW.with_borrow_mut(|w| w.events = events);
        step(&mut h);
    }
    steps(&mut h);
    assert!(shown().iter().any(|t| t == "Paste"), "{:?}", shown());
    run(&mut h, "ui.script.window", json!({"detached": false}));
    assert_eq!(h.ctx.options(|o| format!("{:?}", o.input_options.surrender_focus_on)), before);
}

#[test]
fn resizing_the_main_window_leaves_the_scripts_size() {
    let mut h = harness("", true);
    detach(&mut h);
    let size = WINDOW.with_borrow(|w| w.size);
    h.set_size(egui::vec2(500.0, 400.0));
    steps(&mut h);
    assert!(size.is_some());
    assert_eq!(WINDOW.with_borrow(|w| w.size), size);
}

#[test]
fn ctrl_d_typed_in_the_window_leaves_the_layouts_element() {
    let mut h = harness("", true);
    run(&mut h, "layout.new", json!({"page": "a4", "template": "map"}));
    let elements = |h: &Harness<'static, RustGisApp>| h.state().session.project.layouts.first().map(|l| l.elements.len());
    let first = h.state().session.project.layouts.first().and_then(|l| l.elements.first()).map(|e| e.id);
    h.state_mut().layout.selected = first;
    detach(&mut h);
    h.state_mut().workflow.script_focus_requested = true;
    steps(&mut h);
    let before = elements(&h);
    press(&mut h, Modifiers::COMMAND, Key::D);
    assert_eq!(elements(&h), before);
}

#[test]
fn undo_in_the_window_takes_the_sketchs_last_vertex_first() {
    let mut h = harness("", true);
    run(&mut h, "map.rename", json!({"name": "Renamed"}));
    run(&mut h, "tool.set", json!({"tool": "measure"}));
    for x in 0..3 {
        h.state_mut().map.add_sketch_point_for_tests(rustgis_engine::geom::Coord::new(f64::from(x), 0.0));
    }
    detach(&mut h);
    press(&mut h, Modifiers::COMMAND, Key::Z);
    assert_eq!(h.state().map.sketch_len(), 2);
    assert_eq!(h.state().session.map().name, "Renamed");
}

#[test]
fn attaching_puts_the_script_tab_back_where_it_was() {
    let mut h = harness("", true);
    h.state_mut().ui.open_right(RightPane::Bookmarks);
    h.state_mut().ui.open_right(RightPane::Script);
    h.state_mut().ui.open_right(RightPane::Directions);
    let tabs = h.state().ui.right_open.clone();
    detach(&mut h);
    run(&mut h, "ui.script.window", json!({"detached": false}));
    assert_eq!(h.state().ui.right_open, tabs);
    assert_eq!(h.state().ui.right, Some(RightPane::Script));
}

/// Whether window `of` was asked for the user's attention, which Wayland gives a window that
/// can't be brought forward.
fn asked_attention(of: ViewportId) -> bool {
    let attention = ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational);
    WINDOW.with_borrow(|w| w.asked.iter().any(|(to, c)| *to == of && *c == attention))
}

#[test]
fn a_window_that_cant_come_forward_asks_for_attention_and_says_what_it_waits_for() {
    let mut h = harness("", true);
    h.state_mut().ui.keymap.assign(crate::keymap::Chord::parse("Mod+Shift+Y").unwrap(), "ui.commandSearch", Value::Null);
    detach(&mut h);
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    press(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::Y);
    assert!(asked_attention(ViewportId::ROOT));
    assert!(shown().iter().any(|t| t == "Command Search is open in the main window."), "{:?}", shown());
    h.state_mut().ui.command_search = None;
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    steps(&mut h);
    assert!(!asked_attention(ViewportId::ROOT));
    assert!(!shown().iter().any(|t| t.ends_with("in the main window.")));
    // Called for from the main window, the script's asks too.
    run(&mut h, "ui.pane.script", Value::Null);
    assert!(asked_attention(viewport()));
}

#[test]
fn what_the_main_window_asks_by_itself_is_told_too() {
    let mut h = harness("", true);
    detach(&mut h);
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    // As a run lands: outside the script window's pass.
    h.state_mut().ui.command_search = Some(String::new());
    steps(&mut h);
    assert!(asked_attention(ViewportId::ROOT));
    // Once, not again each frame it stays up.
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    steps(&mut h);
    assert!(!asked_attention(ViewportId::ROOT));
}

#[test]
fn a_shortcut_change_waiting_in_the_main_window_is_named() {
    let mut h = harness("", true);
    detach(&mut h);
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    h.state_mut().ui.shortcut_editor.import =
        Some(crate::shortcutfile::Preview { text: String::new(), summary: Value::Null, skipped: Vec::new() });
    steps(&mut h);
    assert!(asked_attention(ViewportId::ROOT));
    assert!(shown().iter().any(|t| t == "The shortcut editor in the main window waits for an answer."), "{:?}", shown());
}

#[test]
fn what_is_still_up_when_the_editor_goes_out_again_is_told_again() {
    let mut h = harness("", true);
    detach(&mut h);
    h.state_mut().ui.command_search = Some(String::new());
    steps(&mut h);
    run(&mut h, "ui.script.window", json!({"detached": false}));
    WINDOW.with_borrow_mut(|w| w.asked.clear());
    detach(&mut h);
    assert!(asked_attention(ViewportId::ROOT));
}

#[test]
fn select_all_in_the_window_never_takes_the_pane_last_used_in_the_main_one() {
    let selected = |app: &RustGisApp| app.session.map().layers.iter().map(|l| l.selection.len()).collect::<Vec<_>>();
    let mut expected = RustGisApp::with_sample();
    assert!(expected.run("select.all", Value::Null).is_ok());
    let mut h = harness("", true);
    run(&mut h, "table.open", json!({"layer": "Rivers"}));
    detach(&mut h);
    // The table in use, where Select All takes its layer's rows alone.
    crate::inuse::use_for_tests(h.state_mut(), crate::inuse::Pane::Table);
    press(&mut h, Modifiers::COMMAND, Key::A);
    assert_eq!(selected(h.state()), selected(&expected));
}

#[test]
fn leaving_the_window_closes_its_right_click_menu() {
    let mut h = harness("map.zoomIn {}", true);
    detach(&mut h);
    let at = Pos2::new(300.0, 120.0);
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
        WINDOW.with_borrow_mut(|w| w.events = events);
        step(&mut h);
    }
    steps(&mut h);
    assert!(shown().iter().any(|t| t == "Paste"), "{:?}", shown());
    WINDOW.with_borrow_mut(|w| (w.blurred, w.left) = (true, true));
    steps(&mut h);
    assert!(!shown().iter().any(|t| t == "Paste"), "{:?}", shown());
}

#[test]
fn a_right_click_in_the_window_keeps_the_selection_while_another_windows_menu_is_open() {
    let mut h = harness("map.zoomIn {}", true);
    detach(&mut h);
    h.state_mut().workflow.script_focus_requested = true;
    steps(&mut h);
    press(&mut h, Modifiers::COMMAND, Key::A);
    crate::fieldmenu::open_elsewhere_for_tests(h.state_mut());
    let at = Pos2::new(300.0, 120.0);
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
        WINDOW.with_borrow_mut(|w| w.events = events);
        step(&mut h);
    }
    steps(&mut h);
    assert!(shown().iter().any(|t| t == "Copy"), "{:?}", shown());
    assert_eq!(crate::fieldmenu::selected_for_tests(h.state()), Some(true));
}

/// Two shortcuts of one input batch: `first`, then Ctrl+Enter, with the box focused.
fn then_run(h: &mut Harness<'static, RustGisApp>, first: Key) {
    h.state_mut().workflow.script_focus_requested = true;
    steps(h);
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    WINDOW.with_borrow_mut(|w| w.events = vec![key(first, Modifiers::COMMAND | Modifiers::SHIFT), key(Key::Enter, Modifiers::COMMAND)]);
    steps(h);
}

#[test]
fn a_run_asked_with_the_key_that_opens_the_command_search_waits() {
    let mut h = harness("map.rename {\"name\": \"Ran\"}", true);
    h.state_mut().ui.keymap.assign(crate::keymap::Chord::parse("Mod+Shift+U").unwrap(), "ui.commandSearch", Value::Null);
    detach(&mut h);
    then_run(&mut h, Key::U);
    assert!(h.state().ui.command_search.is_some());
    assert_ne!(h.state().session.map().name, "Ran");
}

#[test]
fn a_run_asked_with_the_key_that_replaces_the_project_runs_nothing_of_the_old_one() {
    let mut h = harness("map.rename {\"name\": \"Old\"}", true);
    h.state_mut().ui.keymap.assign(crate::keymap::Chord::parse("Mod+Shift+U").unwrap(), "project.new", Value::Null);
    detach(&mut h);
    let opened = h.state().session.opened;
    then_run(&mut h, Key::U);
    assert_ne!(h.state().session.opened, opened);
    assert_ne!(h.state().session.map().name, "Old");
    assert_eq!(h.state().workflow.script, "");
}

#[test]
fn a_window_that_reports_no_focus_keeps_its_right_click_menu_and_what_is_picked() {
    let mut h = harness("map.zoomIn {}", true);
    detach(&mut h);
    // Never lost: some systems report the focus late.
    WINDOW.with_borrow_mut(|w| w.blurred = true);
    let at = Pos2::new(300.0, 120.0);
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
        WINDOW.with_borrow_mut(|w| w.events = events);
        step(&mut h);
    }
    steps(&mut h);
    assert!(shown().iter().any(|t| t == "Select All"), "{:?}", shown());
}

#[test]
fn only_the_lines_in_view_are_numbered() {
    let ctx = egui::Context::default();
    let mut seen = Vec::new();
    let mut out = ctx.run_ui(Default::default(), |ui| {
        let galley = ui.fonts_mut(|f| f.layout("a\n".repeat(100), egui::FontId::monospace(12.0), egui::Color32::BLACK, 500.0));
        let row = galley.rows.first().map_or(0.0, |r| r.rect().height());
        seen = numbered(&galley, egui::Rangef::new(row * 10.5, row * 12.5)).iter().map(|l| l.0).collect();
    });
    out.textures_delta.clear();
    assert_eq!(seen, [11, 12, 13]);
}

#[test]
fn an_editor_attached_while_waiting_takes_no_keys_when_it_goes_out_again() {
    let mut h = harness("map.rename {\"name\": \"Ran\"}", true);
    detach(&mut h);
    h.state_mut().workflow.script_focus_requested = true;
    steps(&mut h);
    h.state_mut().ui.command_search = Some(String::new());
    steps(&mut h);
    run(&mut h, "ui.script.window", json!({"detached": false}));
    h.state_mut().ui.command_search = None;
    // The pane's box left.
    h.ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("script_text")));
    steps(&mut h);
    detach(&mut h);
    press(&mut h, Modifiers::COMMAND, Key::Enter);
    assert_ne!(h.state().session.map().name, "Ran");
}
