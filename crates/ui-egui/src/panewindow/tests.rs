//! The right pane's tabs in windows of their own (#3930, part 4): each pane to a window of its
//! own and back to its tab, several at once, and the window remembered.

use std::cell::RefCell;
use std::collections::HashMap;

use egui::{Pos2, Rect, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};

use super::{PANES, PaneWindow};
use crate::detach::Part;
use crate::{RightPane, RustGisApp};

/// What the system windows were given, and what each drew, in its last pass.
#[derive(Default)]
struct Windows {
    /// The windows to close on their next pass.
    close: Vec<ViewportId>,
    /// What each window drew in its last pass.
    texts: HashMap<ViewportId, Vec<String>>,
    /// The passes each window had.
    passes: HashMap<ViewportId, usize>,
    /// What the frames asked of the windows.
    asked: Vec<(ViewportId, ViewportCommand)>,
}

thread_local! {
    static WINDOWS: RefCell<Windows> = RefCell::default();
}

fn texts(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
        egui::Shape::Vec(all) => all.iter().for_each(|s| texts(s, out)),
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
        let size = window.builder.inner_size.unwrap_or(egui::vec2(420.0, 640.0));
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
            let drawn = w.texts.entry(id).or_default();
            drawn.clear();
            out.shapes.iter().for_each(|s| texts(&s.shape, drawn));
        });
    });
}

/// The sample project with the Bookmarks and History panes open, Bookmarks in view, as the app
/// draws them in a frame: the panes and the panes' windows.
fn harness(system: bool) -> Harness<'static, RustGisApp> {
    WINDOWS.take();
    if system {
        system_windows();
    }
    let mut app = RustGisApp::with_sample();
    for layer in &mut app.session.map_mut().layers {
        layer.visible = false;
    }
    app.session.map_mut().basemap = Default::default();
    app.ui.open_right(RightPane::Bookmarks);
    app.ui.open_right(RightPane::History);
    app.ui.open_right(RightPane::Bookmarks);
    let mut fonts = false;
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            let ctx = ui.ctx().clone();
            crate::inuse::follow(app, &ctx);
            crate::chrome::shortcuts(app, &ctx);
            crate::panes::show(app, ui);
            super::show(app, &ctx);
            crate::detach::end_frame(app, &ctx);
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

fn run(h: &mut Harness<'static, RustGisApp>, id: &str, params: Value) {
    let done = h.state_mut().run(id, params);
    assert!(done.is_ok(), "{done:?}");
    steps(h);
}

const BOOKMARKS: usize = 6;
const HISTORY: usize = 5;
const LAYER_PROPERTIES: usize = 4;
/// The Bookmarks pane's filter box, drawn wherever the pane is.
const FILTER: &str = "Filter bookmarks";

/// The system window of pane [`PANES`]`[I]`.
fn viewport<const I: usize>() -> ViewportId {
    crate::detach::viewport::<PaneWindow<I>>()
}

fn drawn_in(id: ViewportId) -> Vec<String> {
    WINDOWS.with_borrow(|w| w.texts.get(&id).cloned().unwrap_or_default())
}

fn drawn_in_main(h: &Harness<'static, RustGisApp>) -> Vec<String> {
    let mut all = Vec::new();
    h.output().shapes.iter().for_each(|s| texts(&s.shape, &mut all));
    all
}

#[test]
fn a_pane_goes_to_its_window_and_comes_back_to_its_tab() {
    assert_eq!((PANES[BOOKMARKS].0, PANES[HISTORY].0), (RightPane::Bookmarks, RightPane::History));
    let mut h = harness(true);
    assert!(drawn_in_main(&h).iter().any(|t| t == FILTER));
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    assert!(h.state().ui.pane_out(RightPane::Bookmarks));
    assert!(drawn_in(viewport::<BOOKMARKS>()).iter().any(|t| t == FILTER), "{:?}", drawn_in(viewport::<BOOKMARKS>()));
    // Its tab closed in the right pane, which shows the other one.
    assert_eq!(h.state().ui.right_open, vec![RightPane::History]);
    assert_eq!(h.state().ui.right, Some(RightPane::History));
    assert!(!drawn_in_main(&h).iter().any(|t| t == FILTER));
    // Back, its tab is where it was, first.
    run(&mut h, "ui.pane.window", json!({"pane": "bookmarks", "detached": false}));
    assert!(!h.state().ui.pane_out(RightPane::Bookmarks));
    assert_eq!(h.state().ui.right_open, vec![RightPane::Bookmarks, RightPane::History]);
    assert_eq!(h.state().ui.right, Some(RightPane::Bookmarks));
    assert!(drawn_in_main(&h).iter().any(|t| t == FILTER));
    // Without "detached", the other of the two; a pane that stays in the right pane, or junk, is
    // refused.
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks"}));
    assert!(h.state().ui.pane_out(RightPane::Bookmarks));
    for junk in [json!({"pane": "Annotation"}), json!({"pane": "Nope"}), json!({}), json!({"pane": "History", "detached": 1})] {
        assert!(h.state_mut().run("ui.pane.window", junk.clone()).is_err(), "{junk}");
    }
    assert!(!h.state().ui.pane_out(RightPane::History));
}

#[test]
fn two_panes_are_out_at_once_and_the_map_takes_the_room() {
    let mut h = harness(true);
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    run(&mut h, "ui.pane.window", json!({"pane": "History", "detached": true}));
    assert!(h.state().ui.pane_out(RightPane::Bookmarks) && h.state().ui.pane_out(RightPane::History));
    let passes = |id| WINDOWS.with_borrow(|w| w.passes.get(&id).copied().unwrap_or(0));
    let (b, hi) = (passes(viewport::<BOOKMARKS>()), passes(viewport::<HISTORY>()));
    steps(&mut h);
    assert!(passes(viewport::<BOOKMARKS>()) > b && passes(viewport::<HISTORY>()) > hi, "each window is drawn");
    // No tab left: no right pane.
    assert!(h.state().ui.right_open.is_empty());
    assert_eq!(h.state().ui.right, None);
    assert_eq!(h.state().ui.pane_rects[1], None);
    // Closing one window puts its pane back; the other stays out.
    WINDOWS.with_borrow_mut(|w| w.close.push(viewport::<HISTORY>()));
    steps(&mut h);
    assert!(!h.state().ui.pane_out(RightPane::History));
    assert_eq!(h.state().ui.right, Some(RightPane::History));
    assert!(h.state().ui.pane_out(RightPane::Bookmarks));
}

#[test]
fn opening_a_pane_that_is_out_brings_its_window_forward() {
    let mut h = harness(true);
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    let focused = |h: &Harness<'static, RustGisApp>| {
        assert!(!h.state().ui.right_open.contains(&RightPane::Bookmarks), "no tab for it");
        WINDOWS.with_borrow(|w| w.asked.iter().any(|(to, c)| *to == viewport::<BOOKMARKS>() && *c == ViewportCommand::Focus))
    };
    // The ribbon's toggle.
    WINDOWS.with_borrow_mut(|w| w.asked.clear());
    run(&mut h, "ui.pane.bookmarks", Value::Null);
    assert!(focused(&h));
    // Put in view directly, as a few commands do.
    WINDOWS.with_borrow_mut(|w| w.asked.clear());
    h.state_mut().ui.right = Some(RightPane::Bookmarks);
    steps(&mut h);
    assert!(focused(&h));
    assert_eq!(h.state().ui.right, Some(RightPane::History));
}

#[test]
fn detach_in_the_tabs_menu_and_attach_in_the_window_inside_the_app() {
    let mut h = harness(false);
    assert_eq!(h.query_all_by_label("Detach").count(), 1, "the header's");
    h.get_by_label("Bookmarks").click_secondary();
    steps(&mut h);
    assert_eq!(h.query_all_by_label("Detach").count(), 2, "and the menu's");
    crate::detach::menu_detach(&h).click();
    steps(&mut h);
    assert!(h.state().ui.pane_out(RightPane::Bookmarks));
    // A window inside the app, within the screen.
    let rect = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("detached_window", PANES[BOOKMARKS].1)))).expect("the window was drawn");
    assert!(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 760.0)).contains_rect(rect), "{rect:?}");
    assert!(drawn_in_main(&h).iter().any(|t| t == FILTER));
    h.get_by_label("Attach").click();
    steps(&mut h);
    assert!(!h.state().ui.pane_out(RightPane::Bookmarks));
    assert_eq!(h.state().ui.right_open, vec![RightPane::Bookmarks, RightPane::History]);
}

/// Detach at the right end of the panes' header, by the ✕ that closes them all, sends the pane in
/// view to its window; the one in view next offers the same (#4113).
#[test]
fn detach_in_the_header_sends_the_pane_in_view_to_its_window() {
    let mut h = harness(false);
    let at = h.get_by_label("Detach").rect();
    let all = h.get_by_label("Close all panes").rect();
    assert!(at.max.x <= all.min.x && all.min.x - at.max.x < 12.0 && (at.center().y - all.center().y).abs() < 1.0, "{at:?} {all:?}");
    h.get_by_label("Detach").click();
    steps(&mut h);
    assert!(h.state().ui.pane_out(RightPane::Bookmarks));
    assert_eq!(h.state().ui.right, Some(RightPane::History));
    h.get_by_label("Detach").click();
    steps(&mut h);
    assert!(h.state().ui.pane_out(RightPane::History));
    // The touch interface has no such windows: no Detach.
    run(&mut h, "ui.pane.window", json!({"pane": "History", "detached": false}));
    h.state_mut().chrome = Some(crate::mapview::show);
    steps(&mut h);
    assert!(h.query_by_label("Close all panes").is_some());
    assert!(h.query_by_label("Detach").is_none());
}

#[test]
fn a_long_tab_in_view_keeps_its_close_clear_of_detach() {
    let mut h = harness(false);
    let id = h.state().session.map().layers.iter().find(|l| l.name == "Countries").unwrap().id;
    // Layer Properties names its layer, up to 24 letters: at some length its tab reaches Detach.
    for n in 1..=24 {
        let name: String = "Wide layer name, longer!".chars().take(n).collect();
        h.state_mut().session.map_mut().layer_mut(id).unwrap().name = name;
        run(&mut h, "ui.pane.layerProperties", json!({"layer": id}));
        let tab = crate::layerprops::tab_name(h.state());
        let close = h.get_by_label(&format!("Close {tab}")).rect();
        let detach = h.get_by_label("Detach").rect();
        let all = h.get_by_label("Close all panes").rect();
        assert!(!close.intersects(detach) && !close.intersects(all), "{n}: {close:?} {detach:?} {all:?}");
        // Wider still, Bookmarks and History go to the » menu: the ✕ stays clear of it too.
        let more = h.query_by_label("2 more panes").map(|m| m.rect());
        assert!(more.is_none_or(|m| !close.intersects(m)), "{n}: {close:?} {more:?}");
    }
}

#[test]
fn only_the_panes_that_go_to_a_window_offer_detach() {
    let mut h = harness(false);
    h.state_mut().ui.open_right(RightPane::Annotation);
    steps(&mut h);
    h.get_by_label("Annotate").click_secondary();
    steps(&mut h);
    assert!(h.query_by_label("Close Others").is_some(), "the tab's menu is open");
    assert!(h.query_by_label("Detach").is_none());
}

#[test]
fn command_search_in_the_main_window_greys_the_panes_window() {
    let mut h = harness(true);
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    h.state_mut().ui.command_search = Some(String::new());
    steps(&mut h);
    let drawn = drawn_in(viewport::<BOOKMARKS>());
    assert!(drawn.iter().any(|t| t == "Command Search is open in the main window."), "{drawn:?}");
}

#[test]
fn the_touch_interface_offers_no_pane_window() {
    let mut h = harness(true);
    h.state_mut().chrome = Some(|_, _| {});
    assert!(h.state_mut().run("ui.pane.window", json!({"pane": "Bookmarks", "detached": true})).is_err());
    assert!(!h.state().ui.pane_out(RightPane::Bookmarks));
    // Out from the settings, no window is drawn there.
    h.state_mut().ui.pane_windows[BOOKMARKS].out = true;
    assert!(!PaneWindow::<BOOKMARKS>::shown(h.state()));
}

#[test]
fn the_panes_windows_are_read_back_from_the_settings() {
    let mut app = RustGisApp::with_sample();
    let stored = json!({"pane.Assistant": {"out": true, "x": 40.0, "y": 60.0, "w": 500.0, "h": 700.0}, "pane.Nope": {"out": true}});
    crate::detach::restore(&mut app, Some(&stored.to_string()));
    assert!(app.ui.pane_out(RightPane::Assistant));
    assert!(!app.ui.pane_out(RightPane::Bookmarks));
    // Asked to check its place against the monitors before it opens.
    assert!(app.wants_monitors());
    // In its window, the Assistant pane is shown, though not in the right pane.
    assert!(app.ui.shows(RightPane::Assistant) && app.ui.right.is_none());
}

#[test]
fn closing_a_pane_in_its_window_closes_the_window_and_leaves_no_tab() {
    let mut h = harness(true);
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    // A tab's ✕, a script or an assistant closing it: the window isn't drawn again.
    let passes = WINDOWS.with_borrow(|w| w.passes.get(&viewport::<BOOKMARKS>()).copied());
    run(&mut h, "ui.pane.bookmarks", json!({"close": true}));
    assert!(!h.state().ui.pane_out(RightPane::Bookmarks));
    assert_eq!(h.state().ui.right_open, vec![RightPane::History]);
    assert_eq!(WINDOWS.with_borrow(|w| w.passes.get(&viewport::<BOOKMARKS>()).copied()), passes, "no window");
    // Closed and asked out again in one frame, it stays out, and comes back later as a tab.
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    h.state_mut().run("ui.pane.bookmarks", json!({"close": true})).unwrap();
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    assert!(h.state().ui.pane_out(RightPane::Bookmarks));
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": false}));
    assert!(h.state().ui.right_open.contains(&RightPane::Bookmarks));
    // Details closes Layer Properties in its window, as it closes its tab.
    h.state_mut().ui.open_right(RightPane::LayerProperties);
    run(&mut h, "ui.pane.window", json!({"pane": "LayerProperties", "detached": true}));
    run(&mut h, "ui.pane.details", json!({"close": true}));
    assert!(!h.state().ui.pane_out(RightPane::LayerProperties));
    assert!(!h.state().ui.right_open.contains(&RightPane::LayerProperties));
}

#[test]
fn a_pane_set_with_panes_in_their_windows_gives_them_no_tab() {
    let mut h = harness(true);
    run(&mut h, "ui.paneSet", json!({"save": "two"}));
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    run(&mut h, "ui.pane.window", json!({"pane": "History", "detached": true}));
    run(&mut h, "ui.paneSet", json!({"load": "two"}));
    // Both stay in their windows, and the right pane draws neither.
    assert!(h.state().ui.right_open.is_empty(), "{:?}", h.state().ui.right_open);
    assert_eq!(h.state().ui.right, None);
    assert!(!drawn_in_main(&h).iter().any(|t| t == FILTER));
    assert!(h.state().ui.pane_out(RightPane::Bookmarks) && h.state().ui.pane_out(RightPane::History));
}

#[test]
fn a_pane_set_s_pane_in_view_closed_before_the_next_frame_stays_closed() {
    let mut h = harness(true);
    // Bookmarks in view, History a tab.
    run(&mut h, "ui.paneSet", json!({"save": "two"}));
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    h.state_mut().run("ui.paneSet", json!({"load": "two"})).unwrap();
    run(&mut h, "ui.pane.bookmarks", json!({"close": true}));
    assert!(!h.state().ui.pane_out(RightPane::Bookmarks));
    assert_eq!(h.state().ui.right_open, vec![RightPane::History]);
    assert_eq!(h.state().ui.right, Some(RightPane::History));
}

#[test]
fn a_pane_that_needs_a_layer_opens_its_window_without_one() {
    let mut h = harness(true);
    h.state_mut().ui.open_right(RightPane::Symbology);
    run(&mut h, "ui.pane.window", json!({"pane": "Symbology", "detached": true}));
    h.state_mut().session.active_layer = None;
    WINDOWS.with_borrow_mut(|w| w.asked.clear());
    for cmd in ["ui.pane.symbology", "ui.pane.labeling", "ui.pane.layerProperties"] {
        let pane = if cmd == "ui.pane.symbology" { "Symbology" } else { cmd.trim_start_matches("ui.pane.") };
        if cmd != "ui.pane.symbology" {
            run(&mut h, "ui.pane.window", json!({"pane": pane, "detached": true}));
        }
        run(&mut h, cmd, Value::Null);
    }
    assert!(h.state().ui.pane_out(RightPane::Symbology) && h.state().ui.pane_out(RightPane::LayerProperties));
    assert!(WINDOWS.with_borrow(|w| w.asked.iter().any(|(_, c)| *c == ViewportCommand::Focus)));
}

#[test]
fn turning_the_assistant_off_closes_its_window_and_keeps_it_from_one() {
    let mut h = harness(true);
    run(&mut h, "ui.pane.window", json!({"pane": "Assistant", "detached": true}));
    assert!(h.state().ui.pane_out(RightPane::Assistant));
    run(&mut h, "extension.enable", json!({"id": "assistant", "enabled": false}));
    assert!(!h.state().ui.pane_out(RightPane::Assistant));
    assert!(!h.state().ui.right_open.contains(&RightPane::Assistant));
    let why = h.state_mut().run("ui.pane.window", json!({"pane": "Assistant", "detached": true})).unwrap_err();
    assert!(why.contains("extension, which is off"), "{why}");
    assert!(!h.state().ui.pane_out(RightPane::Assistant));
}

#[test]
fn in_the_touch_interface_a_pane_out_from_the_settings_opens_as_a_pane() {
    let mut h = harness(true);
    h.state_mut().ui.pane_windows[BOOKMARKS].out = true;
    h.state_mut().chrome = Some(|_, _| {});
    steps(&mut h);
    assert!(!h.state().ui.pane_out(RightPane::Bookmarks));
    h.state_mut().ui.open_right(RightPane::Bookmarks);
    assert_eq!(h.state().ui.right, Some(RightPane::Bookmarks));
}

#[test]
fn the_file_menu_hides_the_panes_windows_as_it_does_the_right_pane() {
    let mut h = harness(true);
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    h.state_mut().ui.backstage = true;
    steps(&mut h);
    let passes = WINDOWS.with_borrow(|w| w.passes.get(&viewport::<BOOKMARKS>()).copied());
    steps(&mut h);
    assert_eq!(WINDOWS.with_borrow(|w| w.passes.get(&viewport::<BOOKMARKS>()).copied()), passes);
    // Still out: it comes back as the backstage closes.
    assert!(h.state().ui.pane_out(RightPane::Bookmarks));
    h.state_mut().ui.backstage = false;
    steps(&mut h);
    assert!(WINDOWS.with_borrow(|w| w.passes.get(&viewport::<BOOKMARKS>()).copied()) > passes);
}

#[test]
fn the_window_command_with_close_closes_the_pane_wherever_it_is() {
    for system in [true, false] {
        let mut h = harness(system);
        // As its tab: closed, not sent to a window.
        run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "close": true}));
        assert!(!h.state().ui.pane_out(RightPane::Bookmarks));
        assert_eq!(h.state().ui.right_open, vec![RightPane::History]);
        // In its window: the window closes with it, and no tab comes back.
        h.state_mut().ui.open_right(RightPane::Bookmarks);
        run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
        run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "close": true}));
        assert!(!h.state().ui.pane_out(RightPane::Bookmarks));
        assert_eq!(h.state().ui.right_open, vec![RightPane::History]);
    }
}

#[test]
fn a_pane_asked_out_and_closed_in_one_frame_stays_closed() {
    for system in [true, false] {
        let mut h = harness(system);
        h.state_mut().run("ui.pane.window", json!({"pane": "Bookmarks", "detached": true})).unwrap();
        run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "close": true}));
        assert!(!h.state().ui.pane_out(RightPane::Bookmarks), "system windows: {system}");
        assert_eq!(h.state().ui.right_open, vec![RightPane::History]);
    }
}

#[test]
fn a_query_counted_in_its_window_lands() {
    for system in [true, false] {
        WINDOWS.take();
        if system {
            system_windows();
        }
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.iter().find(|l| l.name == "Countries").unwrap().id;
        app.session.map_mut().layer_mut(id).unwrap().definition_query = Some("pop_est > 100000000".into());
        app.run("ui.pane.layerProperties", json!({"layer": id, "tab": "query"})).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 860.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.ctx.set_embed_viewports(!system);
        // Out after the main window has had passes of its own: the window counts its passes apart.
        h.run_steps(5);
        h.state_mut().run("ui.pane.window", json!({"pane": "LayerProperties", "detached": true})).unwrap();
        h.run_steps(4);
        assert!(h.state().ui.pane_out(RightPane::LayerProperties));
        // The count runs off the frame, and lands while the window is drawn.
        let total = h.state().session.map().layer(id).unwrap().dataset.features.len();
        let finished = format!("14 of {total} features match");
        let shown = |h: &Harness<'static, RustGisApp>| {
            let mut all = drawn_in(viewport::<LAYER_PROPERTIES>());
            all.extend(drawn_in_main(h));
            all.contains(&finished)
        };
        for _ in 0..400 {
            if shown(&h) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the count runs off the frame
            h.step();
        }
        assert!(shown(&h), "the count lands, system windows: {system}");
    }
}
