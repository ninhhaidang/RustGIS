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
    /// The title each window was last given.
    titles: HashMap<ViewportId, String>,
    /// The passes each window had.
    passes: HashMap<ViewportId, usize>,
    /// What the frames asked of the windows.
    asked: Vec<(ViewportId, ViewportCommand)>,
    /// The events each window is given on its next pass.
    events: HashMap<ViewportId, Vec<egui::Event>>,
    /// The widgets each window showed screen readers in its last pass.
    access: HashMap<ViewportId, egui::accesskit::TreeUpdate>,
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
        let (close, events) = WINDOWS.with_borrow_mut(|w| {
            let close = w.close.contains(&id);
            w.close.retain(|c| *c != id);
            (close, w.events.remove(&id).unwrap_or_default())
        });
        let size = window.builder.inner_size.unwrap_or(egui::vec2(420.0, 640.0));
        let title = window.builder.title.clone().unwrap_or_default();
        WINDOWS.with_borrow_mut(|w| w.titles.insert(id, title));
        let mut input = egui::RawInput {
            viewport_id: id,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            focused: true,
            events,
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
            if let Some(tree) = out.platform_output.accesskit_update.take() {
                w.access.insert(id, tree);
            }
        });
    });
}

/// The sample project with the Bookmarks and History panes open, Bookmarks in view, as the app
/// draws them in a frame: the panes and the panes' windows.
fn harness(system: bool) -> Harness<'static, RustGisApp> {
    pane_frames(system, Harness::builder())
}

fn pane_frames(system: bool, builder: egui_kittest::HarnessBuilder<RustGisApp>) -> Harness<'static, RustGisApp> {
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
    let mut h = builder.with_size(egui::vec2(1200.0, 760.0)).build_ui_state(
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

fn pointer_click_at(h: &mut egui_kittest::Harness<'static, RustGisApp>, at: egui::Pos2) {
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
    }
    h.step();
}

fn pointer_double_click_at(h: &mut egui_kittest::Harness<'static, RustGisApp>, at: egui::Pos2) {
    pointer_click_at(h, at);
    pointer_click_at(h, at);
}

/// Each pointer event takes a frame, so clicks must fit within egui's double-click interval.
fn click_frames() -> Harness<'static, RustGisApp> {
    pane_frames(false, Harness::builder().with_step_dt(1.0 / 60.0))
}

#[test]
fn right_pane_tab_double_click_detaches_only_panes_with_detach() {
    let mut h = click_frames();
    let tab = h.get_by_role_and_label(egui::accesskit::Role::Button, "History").rect();
    pointer_click_at(&mut h, tab.center());
    assert_eq!(h.state().ui.right, Some(RightPane::History));
    assert!(!h.state().ui.pane_out(RightPane::History));
    pointer_click_at(&mut h, tab.center());
    steps(&mut h);
    assert!(h.state().ui.pane_out(RightPane::History));
    assert_eq!(h.state().ui.right, Some(RightPane::Bookmarks));

    let mut h = click_frames();
    h.state_mut().ui.open_right(RightPane::Annotation);
    steps(&mut h);
    let tab = h.get_by_role_and_label(egui::accesskit::Role::Button, "Annotate").rect();
    pointer_double_click_at(&mut h, tab.center());
    steps(&mut h);
    assert_eq!(h.state().ui.right, Some(RightPane::Annotation));
    assert!(h.state().ui.pane_windows.iter().all(|w| !w.out));
}

#[test]
fn right_pane_free_header_detaches_and_buttons_keep_their_actions() {
    let mut h = click_frames();
    let last = h.get_by_label("Close History").rect();
    let detach = h.get_by_label("Detach").rect();
    let free = egui::pos2((last.max.x + detach.min.x) / 2.0, last.center().y);
    pointer_double_click_at(&mut h, free);
    steps(&mut h);
    assert!(h.state().ui.pane_out(RightPane::Bookmarks));
    assert_eq!(h.state().ui.right, Some(RightPane::History));
    h.get_by_label("Close all panes").click();
    steps(&mut h);
    assert!(h.state().ui.right_open.is_empty());
}

#[test]
fn the_free_header_space_is_no_tab_stop() {
    let mut h = click_frames();
    h.get_by_label("Close all panes").focus();
    h.step();
    h.key_press(egui::Key::Tab);
    steps(&mut h);
    assert!(h.get_by_label("Detach").is_focused());

    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    h.get_by_label("Attach").focus();
    h.step();
    h.key_press(egui::Key::Tab);
    steps(&mut h);
    let focus = h.ctx.memory(|m| m.focused()).expect("Tab moves to the pane's first control");
    let at = h.ctx.read_response(focus).expect("it was drawn").rect;
    assert!(at.top() >= h.get_by_label("Attach").rect().bottom(), "{at:?}");
}

#[test]
fn closing_a_pane_tab_does_not_turn_the_next_click_into_detach() {
    let mut h = click_frames();
    let close = h.get_by_label("Close Bookmarks").rect();
    pointer_double_click_at(&mut h, close.center());
    steps(&mut h);
    assert_eq!(h.state().ui.right_open, [RightPane::History]);
    assert!(h.state().ui.pane_windows.iter().all(|w| !w.out));
}

/// The Notebook is in a panel of its own, which opens as wide as the other panes' on a small window.
#[test]
fn a_double_click_detaches_a_tab_that_changes_panels() {
    for (from, name, to) in [(RightPane::History, "Notebook", RightPane::Notebook), (RightPane::Notebook, "History", RightPane::History)] {
        let mut h = click_frames();
        h.set_size(egui::vec2(850.0, 760.0));
        // First in the strip, where the other tab's width can't move it.
        h.state_mut().ui.right_open = vec![to, from];
        h.state_mut().ui.right = Some(from);
        steps(&mut h);
        let tab = |h: &Harness<'static, RustGisApp>| h.get_by_role_and_label(egui::accesskit::Role::Button, name).rect();
        let at = tab(&h).center();
        pointer_click_at(&mut h, at);
        assert_eq!(h.state().ui.right, Some(to));
        assert!(tab(&h).contains(at), "the tab stays under the pointer");
        pointer_click_at(&mut h, at);
        steps(&mut h);
        assert!(h.state().ui.pane_out(to), "{name}");
    }
}

/// A slow frame can get both clicks at once, also on a tab that isn't in view yet.
#[test]
fn two_clicks_in_one_frame_detach_the_pane() {
    for (name, pane) in [("Bookmarks", RightPane::Bookmarks), ("History", RightPane::History)] {
        let mut h = click_frames();
        let at = h.get_by_role_and_label(egui::accesskit::Role::Button, name).rect().center();
        h.hover_at(at);
        h.step();
        for pressed in [true, false, true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.step();
        steps(&mut h);
        assert!(h.state().ui.pane_out(pane), "{name}");
    }
}

#[test]
fn a_detached_pane_header_double_click_attaches() {
    let mut h = click_frames();
    run(&mut h, "ui.pane.window", json!({"pane": "Bookmarks", "detached": true}));
    let attach = h.get_by_role_and_label(egui::accesskit::Role::Button, "Attach").rect();
    let free = egui::pos2(attach.left() - 40.0, attach.center().y);
    pointer_double_click_at(&mut h, free);
    steps(&mut h);
    assert!(!h.state().ui.pane_out(RightPane::Bookmarks));
    assert_eq!(h.state().ui.right_open, [RightPane::Bookmarks, RightPane::History]);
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

/// Colour drags in a pane's system window (#4084). A module of its own under `cfg(test)`, so its
/// helpers can unwrap as tests do.
#[cfg(test)]
mod colour_drags {
    use super::*;

    const SYMBOLOGY: usize = 1;
    const LABELING: usize = 2;

    type Rgba = rustgis_engine::map::Rgba;

    /// The app as it draws a frame, with system windows, `app` in it.
    pub(super) fn app_harness(app: RustGisApp) -> Harness<'static, RustGisApp> {
        WINDOWS.take();
        system_windows();
        let h = Harness::builder().with_size(egui::vec2(1400.0, 860.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.ctx.set_embed_viewports(false);
        h
    }

    /// The widgets window `id` showed screen readers in its last pass that `pick` takes, with their
    /// middles, in the tree's order.
    pub(super) fn widgets_in(id: ViewportId, pick: impl Fn(&egui::accesskit::Node) -> bool) -> Vec<(egui::accesskit::NodeId, Pos2)> {
        WINDOWS.with_borrow(|w| {
            let Some(tree) = w.access.get(&id) else { return Vec::new() };
            let middle = |b: egui::accesskit::Rect| Pos2::new((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0);
            tree.nodes.iter().filter(|(_, n)| pick(n)).filter_map(|(at, n)| n.bounds().map(|b| (*at, middle(b)))).collect()
        })
    }

    pub(super) fn role(role: egui::accesskit::Role) -> impl Fn(&egui::accesskit::Node) -> bool {
        move |n| n.role() == role
    }

    /// A frame of the app, with `events` given to window `id`.
    pub(super) fn step_with(h: &mut Harness<'static, RustGisApp>, id: ViewportId, events: Vec<egui::Event>) {
        WINDOWS.with_borrow_mut(|w| w.events.entry(id).or_default().extend(events));
        h.step();
    }

    pub(super) fn button(at: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
    }

    /// A click at `at` in window `id`.
    fn click(h: &mut Harness<'static, RustGisApp>, id: ViewportId, at: Pos2) {
        step_with(h, id, vec![egui::Event::PointerMoved(at), button(at, true)]);
        step_with(h, id, vec![button(at, false)]);
        h.step();
    }

    /// A colour being dragged in a pane's system window, and what the drag changes, read by `colour`.
    struct Held {
        h: Harness<'static, RustGisApp>,
        window: ViewportId,
        colour: fn(&RustGisApp) -> Rgba,
        /// The colour before the drag.
        before: Rgba,
        /// The undo steps before it.
        steps: usize,
        /// Where the pointer is held.
        at: Pos2,
    }

    /// Pane [`PANES`]`[I]` (on `layer`, made the active one) in its system window, with tab `tab`
    /// chosen if given, the picker of its first colour button open, and one of the picker's numbers
    /// dragged over several frames, still held. Each held frame is checked to be no undo step.
    fn colour_held<const I: usize>(mut app: RustGisApp, layer: &str, tab: Option<&str>, colour: fn(&RustGisApp) -> Rgba) -> Held {
        let id = app.session.map().layers.iter().find(|l| l.name == layer).unwrap().id;
        app.session.active_layer = Some(id);
        let pane = PANES[I].0;
        app.run(crate::panes::right_title(pane).1, Value::Null).unwrap();
        let mut h = app_harness(app);
        h.run_steps(4);
        h.state_mut().run("ui.pane.window", json!({"pane": crate::panewindow::name(pane).unwrap(), "detached": true})).unwrap();
        h.run_steps(4);
        assert!(h.state().ui.pane_out(pane));
        let window = viewport::<I>();
        if let Some(tab) = tab {
            let tabs = widgets_in(window, |n| n.label().is_some_and(|l| l == tab));
            let Some(&(_, at)) = tabs.first() else { panic!("tab {tab} in the window") };
            click(&mut h, window, at);
        }
        let before = colour(h.state());
        // A colour button opens its picker, whose numbers are spin buttons.
        let spins: Vec<_> = widgets_in(window, role(egui::accesskit::Role::SpinButton)).into_iter().map(|(at, _)| at).collect();
        let wells = widgets_in(window, role(egui::accesskit::Role::ColorWell));
        let Some(&(_, well)) = wells.first() else { panic!("a colour button in the window") };
        click(&mut h, window, well);
        let opened: Vec<_> =
            widgets_in(window, role(egui::accesskit::Role::SpinButton)).into_iter().filter(|(at, _)| !spins.contains(at)).collect();
        let Some(&(_, mut at)) = opened.first() else { panic!("the picker opened in the window") };
        let steps = h.state().session.undo_depth();
        step_with(&mut h, window, vec![egui::Event::PointerMoved(at), button(at, true)]);
        for _ in 0..6 {
            at.x += 8.0;
            step_with(&mut h, window, vec![egui::Event::PointerMoved(at)]);
            assert_eq!(h.state().session.undo_depth(), steps, "a frame of a drag still held is no undo step of its own");
        }
        assert_ne!(colour(h.state()), before, "the drag previews");
        Held { h, window, colour, before, steps, at }
    }

    /// The sample's Countries in one Graduated Colors class, its class colour dragged in Symbology's
    /// window.
    fn class_colour_held() -> Held {
        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 1})).unwrap();
        colour_held::<SYMBOLOGY>(app, "Countries", None, |app| {
            let layer = app.session.active_layer.and_then(|id| app.session.map().layer(id)).unwrap();
            layer.renderer.legend().first().unwrap().symbol.fill
        })
    }

    /// Let go: the drag is one undo step, keeping the colour dragged to; one Undo gives back the
    /// colour from before it.
    fn let_go(mut held: Held) {
        let dragged = (held.colour)(held.h.state());
        // Ended by the window's own pass, on the frame it is let go.
        step_with(&mut held.h, held.window, vec![button(held.at, false)]);
        assert_eq!(held.h.state().session.undo_depth(), held.steps + 1, "let go, the drag is one undo step");
        held.h.run_steps(2);
        assert_eq!(held.h.state().session.undo_depth(), held.steps + 1, "and only one");
        assert_eq!((held.colour)(held.h.state()), dragged);
        held.h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!((held.colour)(held.h.state()), held.before, "one Undo gives back the colour from before the drag");
    }

    /// A class colour dragged over several frames in Symbology's system window is one undo step,
    /// made as it is let go, as in the main window (#4084).
    #[test]
    fn a_colour_dragged_in_a_panes_window_is_one_undo_step() {
        let_go(class_colour_held());
    }

    /// The same for a label colour in Labeling's system window (#4084).
    #[test]
    fn a_label_colour_dragged_in_its_panes_window_is_one_undo_step() {
        let held = colour_held::<LABELING>(RustGisApp::with_sample(), "Cities", Some("Symbol"), |app| {
            app.session.active_layer.and_then(|id| app.session.map().layer(id)).unwrap().labels.default.color
        });
        let_go(held);
    }

    /// A drag whose window closes before it is let go is still ended, as one undo step (#4084).
    #[test]
    fn a_colour_drag_whose_window_closes_still_ends() {
        let mut held = class_colour_held();
        let dragged = (held.colour)(held.h.state());
        // The window is closed in its pass of the first frame; the main window's pass of the next one
        // ends the drag, as the pane is no longer out (`drawn`). Without that check it would end a
        // frame later, once egui drops the window, so the frame count here matters.
        WINDOWS.with_borrow_mut(|w| w.close.push(held.window));
        held.h.step();
        held.h.step();
        assert!(!held.h.state().ui.pane_out(RightPane::Symbology));
        assert_eq!(held.h.state().session.undo_depth(), held.steps + 1, "the drag ends with its window, as one undo step");
        assert_eq!((held.colour)(held.h.state()), dragged);
        held.h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!((held.colour)(held.h.state()), held.before);
    }

    /// A label colour dragged in the main window's Labeling pane, with Symbology out in its system
    /// window: that window's pass, which ends the drags begun in it, leaves this one held (#4084).
    #[test]
    fn a_colour_dragged_in_the_main_window_is_held_through_a_panes_window() {
        use egui::accesskit::Role;
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.iter().find(|l| l.name == "Cities").unwrap().id;
        app.session.active_layer = Some(id);
        app.run("ui.pane.symbology", Value::Null).unwrap();
        app.run("ui.pane.labeling", Value::Null).unwrap();
        let mut h = app_harness(app);
        h.run_steps(4);
        h.state_mut().run("ui.pane.window", json!({"pane": "Symbology", "detached": true})).unwrap();
        h.run_steps(4);
        assert!(h.state().ui.pane_out(RightPane::Symbology));
        assert_eq!(h.state().ui.right, Some(RightPane::Labeling));
        let colour = |h: &Harness<'static, RustGisApp>| h.state().session.map().layer(id).unwrap().labels.default.color;
        let pane = h.state().ui.pane_rects[1].expect("the right pane");
        let in_pane = |h: &Harness<'static, RustGisApp>, role: Role| -> Vec<egui::Rect> {
            h.query_all_by_role(role).map(|n| n.rect()).filter(|r| pane.contains(r.center())).collect()
        };
        let tab = h.query_all_by_label("Symbol").map(|n| n.rect()).find(|r| pane.contains(r.center())).expect("Labeling's Symbol tab");
        let click_at = |h: &mut Harness<'static, RustGisApp>, at: Pos2| {
            h.event(egui::Event::PointerMoved(at));
            h.event(button(at, true));
            h.step();
            h.event(button(at, false));
            h.step();
            h.step();
        };
        click_at(&mut h, tab.center());
        let before = colour(&h);
        let spins: Vec<egui::Rect> = h.query_all_by_role(Role::SpinButton).map(|n| n.rect()).collect();
        let Some(well) = in_pane(&h, Role::ColorWell).first().copied() else { panic!("the label colour's button") };
        click_at(&mut h, well.center());
        let opened = h.query_all_by_role(Role::SpinButton).map(|n| n.rect()).find(|r| !spins.contains(r));
        let Some(mut at) = opened.map(|r| r.center()) else { panic!("the picker opened") };
        let steps = h.state().session.undo_depth();
        h.event(egui::Event::PointerMoved(at));
        h.event(button(at, true));
        h.step();
        for _ in 0..6 {
            at.x += 8.0;
            h.event(egui::Event::PointerMoved(at));
            h.step();
            assert_eq!(h.state().session.undo_depth(), steps, "a frame of a drag still held is no undo step of its own");
        }
        assert_ne!(colour(&h), before, "the drag previews");
        h.event(button(at, false));
        h.run_steps(2);
        assert_eq!(h.state().session.undo_depth(), steps + 1, "let go, the drag is one undo step");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(colour(&h), before);
    }
}

/// A plugin's panel in its window (#5475), under `cfg(test)` as [`colour_drags`] is.
#[cfg(test)]
mod plugin_panel {
    use egui::accesskit::Role;
    use rustgis_engine::plugins;

    use super::colour_drags::{app_harness, button, step_with, widgets_in};
    use super::*;

    /// The plugin panel's system window.
    fn window() -> ViewportId {
        ViewportId::from_hash_of(("detached_window", "pane.Plugin"))
    }

    /// The app with plugin `id`'s panel (`manifest`) open in the right pane.
    fn opened(id: &str, manifest: &str) -> Harness<'static, RustGisApp> {
        let zip = plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &plugins::testing::wasm())]);
        plugins::load(plugins::Package::from_zip(&zip).unwrap(), "test").unwrap();
        let mut h = app_harness(RustGisApp::with_sample());
        run(&mut h, "ui.pane.plugin", json!({"id": id}));
        h
    }

    fn detach(h: &mut Harness<'static, RustGisApp>, out: bool) {
        run(h, "ui.pane.window", json!({"pane": "Plugin", "detached": out}));
    }

    fn drawn_has(id: ViewportId, text: &str) -> bool {
        drawn_in(id).iter().any(|t| t.contains(text))
    }

    /// Clicks the widget labelled with `text` in the panel's window.
    fn click_in_window(h: &mut Harness<'static, RustGisApp>, text: &str) {
        let found = widgets_in(window(), |n| n.label().is_some_and(|l| l.contains(text)));
        let Some(&(_, at)) = found.first() else { panic!("{text} in the panel's window: {:?}", drawn_in(window())) };
        step_with(h, window(), vec![egui::Event::PointerMoved(at), button(at, true)]);
        // The release is the click: what it asks of the windows is on that frame.
        step_with(h, window(), vec![button(at, false)]);
        let asked: Vec<_> = h.output().viewport_output.iter().flat_map(|(to, v)| v.commands.iter().map(|c| (*to, c.clone()))).collect();
        WINDOWS.with_borrow_mut(|w| w.asked.extend(asked));
        steps(h);
    }

    fn asked_focus(of: ViewportId) -> bool {
        WINDOWS.with_borrow(|w| w.asked.iter().any(|(to, c)| *to == of && *c == ViewportCommand::Focus))
    }

    /// A click on the main map, at its middle; where the pick's marker is then drawn.
    fn click_map(h: &mut Harness<'static, RustGisApp>) -> Pos2 {
        let at = h.state().map.view_rect.expect("a map").0.center();
        h.event(egui::Event::PointerMoved(at));
        h.event(button(at, true));
        h.step();
        h.event(button(at, false));
        steps(h);
        at
    }

    /// Whether the main window draws a pick's marker (its white ring) at `at`.
    fn marker_at(h: &Harness<'static, RustGisApp>, at: Pos2) -> bool {
        fn ring(s: &egui::Shape, at: Pos2) -> bool {
            match s {
                egui::Shape::Circle(c) => c.stroke.color == egui::Color32::WHITE && c.stroke.width == 1.5 && c.center.distance(at) < 2.0,
                egui::Shape::Vec(all) => all.iter().any(|s| ring(s, at)),
                _ => false,
            }
        }
        h.output().shapes.iter().any(|s| ring(&s.shape, at))
    }

    #[test]
    fn a_plugins_panel_goes_to_its_window_and_comes_back_to_its_tab() {
        let _turn = crate::fetching::turn();
        let id = "ui-window";
        let mut m: Value = serde_json::from_str(&plugins::testing::panel_manifest(id)).unwrap();
        m["commands"].as_array_mut().unwrap().push(json!({"id": "u", "label": "Show Panel"}));
        let mut h = opened(id, &m.to_string());
        detach(&mut h, true);
        assert!(h.state().ui.pane_out(RightPane::Plugin));
        assert!(!h.state().ui.right_open.contains(&RightPane::Plugin), "its tab closed");
        assert!(drawn_has(window(), "Historical Imagery"), "{:?}", drawn_in(window()));
        assert!(drawn_has(window(), "Release 13192"), "the same panel, with its state");
        // Asked for again, by its id or by a command of its that asks for it: the window comes
        // forward with the panel as it was, and no tab opens.
        h.state_mut().session.plugin_panels.get_mut(id).unwrap().values.insert("release".into(), json!(3));
        for by_command in [false, true] {
            WINDOWS.with_borrow_mut(|w| w.asked.clear());
            if by_command {
                let u = plugins::command_id(id, "u");
                h.state_mut().run_by_user(&u, json!({})).unwrap();
                steps(&mut h);
                assert!(!asked_focus(window()), "in view already: left where it is");
            } else {
                run(&mut h, "ui.pane.plugin", json!({"id": id}));
                assert!(asked_focus(window()));
            }
            assert!(h.state().ui.pane_out(RightPane::Plugin));
            assert!(!h.state().ui.right_open.contains(&RightPane::Plugin));
            assert_eq!(h.state().session.plugin_panels[id].slider("release"), 3, "not filled again");
        }
        let mark = h.state().session.notice_mark();
        crate::pluginpanel::not_opened_after_waiting(h.state_mut(), &plugins::command_id(id, "u"), &Ok(json!({"panel": {"open": true}})));
        assert!(h.state().session.notices_since(mark).is_empty(), "in view: nothing to say");
        detach(&mut h, false);
        assert!(!h.state().ui.pane_out(RightPane::Plugin));
        assert_eq!(h.state().ui.right, Some(RightPane::Plugin));
        assert!(drawn_in_main(&h).iter().any(|t| t.contains("Release 13192")));
        plugins::unload(id);
    }

    #[test]
    fn a_pick_from_the_panels_window_takes_its_place_from_the_main_map() {
        let _turn = crate::fetching::turn();
        let id = "ui-window-pick";
        let mut h = opened(id, &plugins::testing::pick_manifest(id));
        detach(&mut h, true);
        WINDOWS.with_borrow_mut(|w| w.asked.clear());
        click_in_window(&mut h, "Mark a Spot");
        assert!(asked_focus(ViewportId::ROOT), "the main window comes forward");
        assert!(h.state().ui.plugin_panel.is_picking_for_tests(), "the pick waits");
        let at = click_map(&mut h);
        assert!(!h.state().ui.plugin_panel.is_picking_for_tests());
        assert!(h.state().session.plugin_panels[id].picked("spot").is_some(), "the place is the pick's");
        assert!(marker_at(&h, at), "and marked on the map");
        // Escape in the panel's window ends a pick waiting for the map.
        click_in_window(&mut h, "Mark a Spot");
        assert!(h.state().ui.plugin_panel.is_picking_for_tests());
        let escape =
            egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        step_with(&mut h, window(), vec![escape]);
        assert!(!h.state().ui.plugin_panel.is_picking_for_tests(), "Escape ends it");
        plugins::unload(id);
    }

    /// The panel of `id` with items `items` in place of the sample's, open in the right pane, with
    /// system windows or, without `system`, windows inside the app as in the browser.
    fn with_items(id: &str, items: Value, system: bool) -> Harness<'static, RustGisApp> {
        let mut m: Value = serde_json::from_str(&plugins::testing::pick_manifest(id)).unwrap();
        m["panel"]["items"] = items;
        let manifest = m.to_string();
        let decl = plugins::Manifest::parse(&manifest).unwrap().panel.unwrap();
        let mut h = opened(id, &manifest);
        h.ctx.set_embed_viewports(!system);
        let fields = json!({"items": {"f": {"fields": [{"id": "name", "kind": "text", "label": "Name"}]}}});
        h.state_mut().session.plugin_panels.get_mut(id).unwrap().apply(&decl, &fields);
        steps(&mut h);
        h
    }

    /// Clicks the right pane's text box (the one furthest right) and types `text` in it.
    fn type_in_pane(h: &mut Harness<'static, RustGisApp>, text: &str) {
        let at = h.query_all_by_role(Role::TextInput).map(|n| n.rect()).max_by(|a, b| a.min.x.total_cmp(&b.min.x));
        let Some(at) = at.map(|r| r.center()) else { panic!("a text box in the right pane") };
        h.event(egui::Event::PointerMoved(at));
        h.event(button(at, true));
        h.step();
        h.event(button(at, false));
        h.step();
        h.event(egui::Event::Text(text.into()));
        steps(h);
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }
    }

    fn form_name(h: &Harness<'static, RustGisApp>, id: &str) -> Option<Value> {
        h.state().session.plugin_panels[id].form("f").and_then(|f| f.get("name")).cloned()
    }

    /// Presses Enter where the panel is: in its system window, or in the app's.
    fn enter(h: &mut Harness<'static, RustGisApp>, in_window: bool) {
        if in_window {
            step_with(h, window(), vec![key(egui::Key::Enter)]);
        } else {
            h.key_press(egui::Key::Enter);
        }
        steps(h);
    }

    #[test]
    fn text_being_typed_goes_with_the_panel_to_its_window_and_back() {
        let _turn = crate::fetching::turn();
        let items = json!([{"kind": "form", "id": "f", "label": "Form"}]);
        for (id, system, back) in [
            ("ui-window-typing", true, false),
            ("ui-window-typing-back", true, true),
            ("ui-window-typing-in-app", false, false),
            ("ui-window-typing-in-app-back", false, true),
        ] {
            let mut h = with_items(id, items.clone(), system);
            type_in_pane(&mut h, "Rondonia");
            detach(&mut h, true);
            if back {
                detach(&mut h, false);
            }
            assert_ne!(form_name(&h, id), Some(json!("Rondonia")), "{id}: still being typed");
            enter(&mut h, system && !back);
            assert_eq!(form_name(&h, id), Some(json!("Rondonia")), "{id}: Enter sends it");
            plugins::unload(id);
        }
    }

    #[test]
    fn a_date_being_typed_goes_with_the_panel() {
        let _turn = crate::fetching::turn();
        let items = json!([{"kind": "date", "id": "d", "label": "Day"}]);
        for (id, system) in [("ui-window-date", true), ("ui-window-date-in-app", false)] {
            let mut h = with_items(id, items.clone(), system);
            type_in_pane(&mut h, "2024-03-05");
            detach(&mut h, true);
            assert_eq!(h.state().session.plugin_panels[id].chosen("d"), None, "{id}: still being typed");
            enter(&mut h, system);
            assert_eq!(h.state().session.plugin_panels[id].chosen("d"), Some("2024-03-05"), "{id}: Enter sends it");
            plugins::unload(id);
        }
    }

    #[test]
    fn escape_in_the_windows_text_box_discards_what_was_typed_and_ends_the_pick() {
        let _turn = crate::fetching::turn();
        let pick = json!({"kind": "pick", "id": "spot", "label": "Mark a Spot"});
        let form = json!({"kind": "form", "id": "f", "label": "Form"});
        let date = json!({"kind": "date", "id": "d", "label": "Day"});
        // The box above the pick's button and below it, where the pick's hint ends before the box.
        for (id, items, typed) in [
            ("ui-window-escape", [&form, &pick], "Rondonia"),
            ("ui-window-escape-below", [&pick, &form], "Rondonia"),
            ("ui-window-escape-date", [&date, &pick], "2024-03-05"),
            ("ui-window-escape-date-below", [&pick, &date], "2024-03-05"),
        ] {
            let mut h = with_items(id, json!(items), true);
            detach(&mut h, true);
            click_in_window(&mut h, "Mark a Spot");
            let boxes = widgets_in(window(), |n| n.role() == Role::TextInput);
            let Some(&(_, at)) = boxes.first() else { panic!("{id}: a text box in the window") };
            step_with(&mut h, window(), vec![egui::Event::PointerMoved(at), button(at, true)]);
            step_with(&mut h, window(), vec![button(at, false)]);
            step_with(&mut h, window(), vec![egui::Event::Text(typed.into())]);
            steps(&mut h);
            assert!(drawn_has(window(), typed), "{id}: {:?}", drawn_in(window()));
            assert!(h.state().ui.plugin_panel.is_picking_for_tests(), "{id}: the pick still waits");
            step_with(&mut h, window(), vec![key(egui::Key::Escape)]);
            steps(&mut h);
            let panel = &h.state().session.plugin_panels[id];
            let sent = panel.chosen("d").map(Value::from).or_else(|| form_name(&h, id));
            assert_ne!(sent, Some(json!(typed)), "{id}: Escape discards it, and nothing is sent");
            assert!(!drawn_has(window(), typed), "{id}: {:?}", drawn_in(window()));
            assert!(!h.state().ui.plugin_panel.is_picking_for_tests(), "{id}: and ends the pick, as in the main window");
            plugins::unload(id);
        }
    }

    #[test]
    fn escape_in_a_date_box_outside_a_system_window_sends_the_date_as_before() {
        let _turn = crate::fetching::turn();
        let items = json!([{"kind": "date", "id": "d", "label": "Day"}]);
        for (id, system, out) in
            [("ui-window-esc-docked", true, false), ("ui-window-esc-browser", false, false), ("ui-window-esc-in-app", false, true)]
        {
            // Bound as it starts, Escape is taken by the main window before the panel is drawn;
            // unbound, the box sees it.
            for bound in [true, false] {
                let mut h = with_items(id, items.clone(), system);
                if !bound {
                    let escape = json!({"keys": "Escape", "command": "tool.set", "params": {"tool": "explore"}, "remove": true});
                    run(&mut h, "ui.shortcuts.set", escape);
                }
                if out {
                    detach(&mut h, true);
                }
                type_in_pane(&mut h, "2024-03-05");
                h.key_press(egui::Key::Escape);
                steps(&mut h);
                assert_eq!(h.state().session.plugin_panels[id].chosen("d"), Some("2024-03-05"), "{id}, bound: {bound}");
                plugins::unload(id);
            }
        }
    }

    #[test]
    fn closing_the_panel_ends_its_pick_at_once_and_attaching_keeps_it() {
        let _turn = crate::fetching::turn();
        let at = rustgis_engine::geom::Coord { x: 10.0, y: 20.0 };
        for (id, system, out) in
            [("ui-window-close-docked", true, false), ("ui-window-close-system", true, true), ("ui-window-close-in-app", false, true)]
        {
            for (command, params) in
                [("ui.pane.plugin", json!({"close": true})), ("ui.pane.window", json!({"pane": "Plugin", "close": true}))]
            {
                let mut h = opened(id, &plugins::testing::pick_manifest(id));
                h.ctx.set_embed_viewports(!system);
                if out {
                    detach(&mut h, true);
                }
                h.state_mut().ui.plugin_panel.set_picking_for_tests(id, "spot");
                steps(&mut h);
                // No frame between the close and the click: the window is still to go.
                h.state_mut().run(command, params).unwrap();
                assert!(!crate::pluginpanel::map_click(h.state_mut(), at), "{id} {command}: the click is not the pick's");
                steps(&mut h);
                assert!(h.state().session.plugin_panels[id].picked("spot").is_none(), "{id} {command}");
                assert!(!h.state().ui.pane_out(RightPane::Plugin), "{id} {command}");
                plugins::unload(id);
            }
            if out {
                let mut h = opened(id, &plugins::testing::pick_manifest(id));
                h.ctx.set_embed_viewports(!system);
                detach(&mut h, true);
                h.state_mut().ui.plugin_panel.set_picking_for_tests(id, "spot");
                detach(&mut h, false);
                assert!(h.state().ui.plugin_panel.is_picking_for_tests(), "{id}: attached, the pick still waits");
                assert!(crate::pluginpanel::map_click(h.state_mut(), at), "{id}");
                steps(&mut h);
                assert!(h.state().session.plugin_panels[id].picked("spot").is_some(), "{id}");
                plugins::unload(id);
            }
        }
    }

    #[test]
    fn a_plugins_title_makes_a_window_title_the_system_takes() {
        let _turn = crate::fetching::turn();
        let long = format!("Long\u{0}{}", "x".repeat(plugins::panel::MAX_TITLE * 2));
        for (id, title, translated) in [("ui-window-nul", "Nul\u{0}Title\tHere", None), ("ui-window-long", "Long", Some(long.as_str()))] {
            let mut m: Value = serde_json::from_str(&plugins::testing::panel_manifest(id)).unwrap();
            m["panel"]["title"] = json!(title);
            m["i18n"] = translated.map_or_else(|| json!({}), |t| json!({"en": {"Long": t}}));
            let mut h = opened(id, &m.to_string());
            detach(&mut h, true);
            let given = WINDOWS.with_borrow(|w| w.titles.get(&window()).cloned()).unwrap_or_default();
            assert!(!given.chars().any(char::is_control), "{id}: {given:?}");
            assert!(given.chars().count() <= plugins::panel::MAX_TITLE, "{id}: {given:?}");
            assert!(given.starts_with(if translated.is_some() { "Long x" } else { "Nul Title Here" }), "{id}: {given:?}");
            plugins::unload(id);
        }
    }

    #[test]
    fn a_panel_left_out_waits_for_a_panel_to_be_opened() {
        let _turn = crate::fetching::turn();
        let id = "ui-window-saved";
        plugins::load(plugins::Package::from_zip(&plugins::testing::panel_package(id)).unwrap(), "test").unwrap();
        let mut app = RustGisApp::with_sample();
        crate::detach::restore(&mut app, Some(r#"{"pane.Plugin": {"out": true}}"#));
        let mut h = app_harness(app);
        steps(&mut h);
        assert!(h.state().ui.pane_out(RightPane::Plugin));
        assert_eq!(WINDOWS.with_borrow(|w| w.passes.get(&window()).copied()), None, "no panel, no window");
        run(&mut h, "ui.pane.plugin", json!({"id": id}));
        assert_eq!(WINDOWS.with_borrow(|w| w.titles.get(&window()).cloned()).as_deref(), Some("Historical Imagery"));
        assert!(!h.state().ui.right_open.contains(&RightPane::Plugin));
        plugins::unload(id);
    }

    #[test]
    fn disabling_or_removing_the_plugin_closes_its_window() {
        let _turn = crate::fetching::turn();
        for (id, remove) in [("ui-window-disabled", false), ("ui-window-removed", true)] {
            let mut h = opened(id, &plugins::testing::panel_manifest(id));
            detach(&mut h, true);
            if remove {
                plugins::unload(id);
            } else {
                plugins::set_enabled(id, false).unwrap();
            }
            steps(&mut h);
            assert!(!h.state().ui.pane_out(RightPane::Plugin), "{id}");
            assert!(!h.state().ui.right_open.contains(&RightPane::Plugin), "{id}: and leaves no tab");
            plugins::unload(id);
        }
    }

    #[test]
    fn one_window_holds_the_plugin_panel_last_opened() {
        let _turn = crate::fetching::turn();
        let mut h = app_harness(RustGisApp::with_sample());
        // With no panel to show, the window command says so rather than doing nothing.
        let why = h.state_mut().run("ui.pane.window", json!({"pane": "Plugin", "detached": true})).unwrap_err();
        assert_eq!(why, "No plugin panel is open.");
        let why = h.state_mut().run("ui.pane.window", json!({"pane": "Plugin", "detached": 1})).unwrap_err();
        assert_eq!(why, "\"detached\" is true or false", "what is wrong with it, not what is open");
        let (first, second) = ("ui-window-first", "ui-window-second");
        for (id, package) in [(first, plugins::testing::panel_package(first)), (second, plugins::testing::pick_package(second))] {
            plugins::load(plugins::Package::from_zip(&package).unwrap(), "test").unwrap();
            run(&mut h, "ui.pane.plugin", json!({"id": id}));
            if id == first {
                detach(&mut h, true);
            }
        }
        assert!(h.state().ui.pane_out(RightPane::Plugin));
        assert!(!h.state().ui.right_open.contains(&RightPane::Plugin), "no second place for it");
        assert!(drawn_has(window(), "Training Samples"), "{:?}", drawn_in(window()));
        assert!(!drawn_has(window(), "Historical Imagery"));
        plugins::unload(first);
        plugins::unload(second);
    }
}
