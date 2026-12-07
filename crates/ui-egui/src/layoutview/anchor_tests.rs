//! An element anchored to a place on a map frame, in the Layout view and its Format pane (#3925).

use super::{page_rect, to_screen};
use crate::RustGisApp;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::kittest::Queryable;
use serde_json::json;
use std::{cell::Cell, rc::Rc};

type Harness = egui_kittest::Harness<'static, RustGisApp>;

/// A page with a map frame shown at 1:100 000 000 on (0, 0), and a 10 mm rectangle stored in the
/// page's corner and anchored to the frame's middle (when `anchored`), selected.
struct Page {
    h: Harness,
    li: usize,
    frame: u32,
    pin: u32,
    area: Rc<Cell<Rect>>,
}

fn page(anchored: bool) -> Page {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"name": "Anchors", "template": "map"})).unwrap();
    app.layout.no_snap = true;
    let li = app.session.active_layout.unwrap();
    let frame = app.session.project.layouts[li].first_frame().unwrap();
    app.run("layout.update", json!({"layout": li, "element": frame, "center": [0, 0], "scale": 100_000_000})).unwrap();
    let pin = app.run("layout.addElement", json!({"layout": li, "kind": "rectangle", "x": 5, "y": 5, "w": 10, "h": 10})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    if anchored {
        app.run("layout.update", json!({"layout": li, "element": pin, "anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
    }
    app.layout.selected = Some(pin);
    let area = Rc::new(Cell::new(Rect::NOTHING));
    let shown = area.clone();
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1300.0, 800.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            super::follow_project(app);
            let t = crate::theme::Tokens::get(ui.ctx());
            if app.ui.right == Some(crate::RightPane::Format) {
                egui::Panel::right("format_pane").exact_size(320.0).show(ui, |ui| super::format(app, ui, &t));
            }
            shown.set(ui.available_rect_before_wrap());
            super::show(app, ui);
            super::save_drafts(app);
        },
        app,
    );
    h.run_steps(4);
    Page { h, li, frame, pin, area }
}

impl Page {
    fn element(&self, id: u32) -> rustgis_engine::map::layout::Element {
        self.h.state().session.project.layouts[self.li].element(id).unwrap().clone()
    }
    /// Where the page draws the pin's centre, in millimetres.
    fn drawn(&self) -> (f64, f64) {
        let l = &self.h.state().session.project.layouts[self.li];
        let e = l.element(self.pin).unwrap();
        match rustgis_engine::render::layout::anchored_at(l, &self.h.state().session.project.maps, e) {
            Some(rustgis_engine::render::layout::Anchored::At(x, y)) => (x + e.w / 2.0, y + e.h / 2.0),
            _ => (e.x + e.w / 2.0, e.y + e.h / 2.0),
        }
    }
    fn screen(&self, at: (f64, f64)) -> Pos2 {
        let layout = self.h.state().session.project.layouts[self.li].clone();
        let (page, s) = page_rect(&self.h.state().layout, self.area.get(), &layout);
        to_screen(page, s, at)
    }
    fn press(&mut self, at: Pos2, pressed: bool) {
        self.h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        self.h.step();
    }
    fn drag(&mut self, from: Pos2, by: egui::Vec2) {
        self.h.event(Event::PointerMoved(from));
        self.h.step();
        self.press(from, true);
        for i in 1..=6 {
            self.h.event(Event::PointerMoved(from + by * i as f32 / 6.0));
            self.h.step();
        }
        self.press(from + by, false);
        self.h.run_steps(2);
    }
}

/// A click where an anchored element is drawn selects it; its stored box, left behind, is nothing.
#[test]
fn an_anchored_element_is_clicked_where_it_is_drawn() {
    let mut p = page(true);
    p.h.state_mut().layout.selected = None;
    let at = p.screen(p.drawn());
    p.press(at, true);
    p.press(at, false);
    assert_eq!(p.h.state().layout.selected, Some(p.pin), "clicked on the pin");
    p.h.state_mut().layout.selected = None;
    let stored = p.screen((10.0, 10.0));
    p.press(stored, true);
    p.press(stored, false);
    assert_ne!(p.h.state().layout.selected, Some(p.pin), "its stored box is not where it is");
}

/// Dragging an anchored element moves its anchor with the pointer, and never its box.
#[test]
fn dragging_an_anchored_element_moves_its_anchor_and_not_its_box() {
    let mut p = page(true);
    let before = p.element(p.pin);
    let from = p.screen(p.drawn());
    p.drag(from, vec2(40.0, 20.0));
    let after = p.element(p.pin);
    assert_eq!((after.x, after.y, after.w, after.h), (before.x, before.y, before.w, before.h), "the box is untouched");
    let (was, now) = (before.anchor.unwrap(), after.anchor.unwrap());
    assert_eq!(now.frame, was.frame);
    assert!(now.lon > was.lon + 1.0 && now.lat < was.lat - 0.5, "{was:?} -> {now:?}: east and south");
    // Drawn where the pointer let go.
    let (dx, dy) = p.drawn();
    let end = p.screen((dx, dy));
    assert!((end.x - (from.x + 40.0)).abs() < 1.5 && (end.y - (from.y + 20.0)).abs() < 1.5, "{end:?} vs {from:?} + (40, 20)");
}

/// A handle changes the size about the anchor, so the side dragged follows the pointer.
#[test]
fn resizing_an_anchored_element_keeps_its_centre_on_the_anchor() {
    let mut p = page(true);
    let before = p.element(p.pin);
    let (cx, cy) = p.drawn();
    let corner = p.screen((cx + before.w / 2.0, cy + before.h / 2.0)) + vec2(-1.0, -1.0);
    let s = p.screen((cx + 1.0, cy)).x - p.screen((cx, cy)).x;
    p.drag(corner, vec2(10.0, 10.0));
    let after = p.element(p.pin);
    assert_eq!(after.anchor, before.anchor, "the anchor stays");
    let grew = f64::from(10.0 / s);
    assert!((after.w - (before.w + 2.0 * grew)).abs() < 0.6, "w {} -> {}, twice the {grew} mm dragged", before.w, after.w);
    let (nx, ny) = p.drawn();
    assert!((nx - cx).abs() < 1e-6 && (ny - cy).abs() < 1e-6, "the centre stays: {cx},{cy} -> {nx},{ny}");
}

/// An arrow key's nudge of an anchored element moves its anchor by the same page distance, and
/// never its box: what the chrome's key handler runs is [`super::nudged`], applied by `layout.update`.
#[test]
fn an_arrow_key_moves_the_anchor_by_the_nudge() {
    let mut p = page(true);
    let before = p.element(p.pin);
    let drawn_before = p.drawn();
    let mut change = {
        let app = p.h.state();
        let l = &app.session.project.layouts[p.li];
        super::nudged(l, &app.session.project.maps, l.element(p.pin).unwrap(), (super::NUDGE_MM, 0.0)).expect("it has somewhere to go")
    };
    assert!(change.get("x").is_none() && change.get("y").is_none(), "{change}: the box stays");
    change["layout"] = json!(p.li);
    change["element"] = json!(p.pin);
    p.h.state_mut().session.notices.clear();
    p.h.state_mut().run("layout.update", change).unwrap();
    p.h.run_steps(3);
    let after = p.element(p.pin);
    assert_eq!((after.x, after.y), (before.x, before.y));
    assert!(after.anchor.unwrap().lon > before.anchor.unwrap().lon, "{:?}", after.anchor);
    // Drawn 1 mm to the right, and says nothing.
    let now = p.drawn();
    assert!((now.0 - drawn_before.0 - 1.0).abs() < 0.05 && (now.1 - drawn_before.1).abs() < 0.05, "{drawn_before:?} -> {now:?}");
    assert!(!p.h.state().session.notices.iter().any(|n| n.text.contains("shows no place there")), "{:?}", p.h.state().session.notices);
}

/// An element that isn't anchored is nudged by its box, as ever.
#[test]
fn an_arrow_key_moves_a_plain_element_by_its_box() {
    let p = page(false);
    let app = p.h.state();
    let l = &app.session.project.layouts[p.li];
    let e = l.element(p.pin).unwrap();
    let change = super::nudged(l, &app.session.project.maps, e, (1.0, -1.0)).unwrap();
    assert_eq!(change, json!({"x": e.x + 1.0, "y": e.y - 1.0}));
}

/// The box a plain element is anchored at stays where it is drawn: no jump on, none off.
#[test]
fn the_anchor_checkbox_keeps_the_element_where_it_is_drawn() {
    let mut p = page(false);
    p.h.state_mut().run("layout.update", json!({"layout": p.li, "element": p.pin, "x": 90, "y": 60})).unwrap();
    p.h.run_steps(3);
    let drawn = p.drawn();
    p.h.get_by_label("Anchor to map").click();
    p.h.run_steps(3);
    let on = p.element(p.pin);
    let anchor = on.anchor.expect("anchored");
    assert_eq!(anchor.frame, p.frame);
    let now = p.drawn();
    assert!((now.0 - drawn.0).abs() < 0.2 && (now.1 - drawn.1).abs() < 0.2, "{drawn:?} -> {now:?}");
    p.h.get_by_label("Anchor to map").click();
    p.h.run_steps(3);
    let off = p.element(p.pin);
    assert_eq!(off.anchor, None);
    let (cx, cy) = (off.x + off.w / 2.0, off.y + off.h / 2.0);
    assert!((cx - drawn.0).abs() < 0.2 && (cy - drawn.1).abs() < 0.2, "{drawn:?} -> {cx},{cy}");
}

/// The frame's Format lists the elements anchored to it, and selects one on its button.
#[test]
fn the_frames_format_lists_its_anchored_elements_and_selects_one() {
    let mut p = page(true);
    p.h.state_mut().layout.selected = Some(p.frame);
    p.h.run_steps(3);
    assert!(p.h.query_by_label_contains("Anchored elements").is_some(), "the section is there");
    p.h.get_by_label("Select").click();
    p.h.run_steps(3);
    assert_eq!(p.h.state().layout.selected, Some(p.pin));
    // An element the frame doesn't show is said so.
    p.h.state_mut().run("layout.update", json!({"layout": p.li, "element": p.pin, "anchor": {"lon": 150}})).unwrap();
    p.h.state_mut().layout.selected = Some(p.frame);
    p.h.run_steps(3);
    assert!(p.h.query_by_label_contains("not shown").is_some(), "its place is outside the frame");
}

/// A frame nothing is anchored to shows no list.
#[test]
fn a_frame_nothing_follows_lists_nothing() {
    let mut p = page(false);
    p.h.state_mut().layout.selected = Some(p.frame);
    p.h.run_steps(3);
    assert!(p.h.query_by_label_contains("Anchored elements").is_none());
}

/// An element the frame doesn't show has no drawn place to leave it at: unticking Anchor to map
/// keeps the box it was stored with, and its X and Y rows don't read the place it is kept at.
#[test]
fn unanchoring_an_element_the_frame_does_not_show_keeps_its_stored_box() {
    let mut p = page(true);
    p.h.state_mut().run("layout.update", json!({"layout": p.li, "element": p.pin, "anchor": {"lon": 150}})).unwrap();
    p.h.run_steps(3);
    let before = p.element(p.pin);
    p.h.get_by_label("Anchor to map").click();
    p.h.run_steps(3);
    let after = p.element(p.pin);
    assert_eq!(after.anchor, None);
    assert_eq!((after.x, after.y), (before.x, before.y), "the box is where it was stored, not where it is kept off the page");
}

/// A click that drops an anchored element where its frame shows no place says so: the element
/// stays, and nothing else tells why.
#[test]
fn dropping_an_anchored_element_outside_its_frame_says_it_stays() {
    let mut p = page(true);
    let before = p.element(p.pin);
    p.h.state_mut().session.notices.clear();
    let from = p.screen(p.drawn());
    // Off the page's left edge, past the frame.
    p.drag(from, vec2(-4000.0, 0.0));
    assert_eq!(p.element(p.pin).anchor, before.anchor);
    assert!(p.h.state().session.notices.iter().any(|n| n.text.contains("shows no place there")), "{:?}", p.h.state().session.notices);
}

/// A handle dragged past the opposite side keeps the element as small as it goes: it doesn't grow
/// again as the pointer goes on.
#[test]
fn resizing_an_anchored_element_past_its_other_side_stays_small() {
    let mut p = page(true);
    let before = p.element(p.pin);
    let (cx, cy) = p.drawn();
    let right = p.screen((cx + before.w / 2.0, cy)) + vec2(-1.0, 0.0);
    p.drag(right, vec2(-300.0, 0.0));
    let after = p.element(p.pin);
    assert!(after.w <= 2.01, "w {} -> {}: past its other side it is the least", before.w, after.w);
}

/// A locked map frame's list of anchored elements still selects them: selecting changes nothing of it.
#[test]
fn a_locked_frames_list_still_selects() {
    let mut p = page(true);
    p.h.state_mut().run("layout.update", json!({"layout": p.li, "element": p.frame, "locked": true})).unwrap();
    p.h.state_mut().layout.selected = Some(p.frame);
    p.h.run_steps(3);
    p.h.get_by_label("Select").click();
    p.h.run_steps(3);
    assert_eq!(p.h.state().layout.selected, Some(p.pin));
}

/// The ink an element starts with is chosen from what shows where the page draws it: an anchored
/// element over a dark box gets the light ink, though the box it was stored with is over white.
#[test]
fn the_first_ink_of_an_anchored_element_reads_what_is_under_where_it_is_drawn() {
    let mut p = page(true);
    let (cx, cy) = p.drawn();
    let dark = json!({"layout": p.li, "kind": "rectangle", "x": cx - 20.0, "y": cy - 20.0, "w": 40, "h": 40, "fill": "#101010", "outline": "#101010"});
    let id = p.h.state_mut().run("layout.addElement", dark).unwrap()["element"].as_u64().unwrap() as u32;
    p.h.state_mut().run("layout.arrange", json!({"layout": p.li, "element": p.pin, "to": "front"})).unwrap();
    p.h.run_steps(2);
    assert_ne!(id, p.pin);
    let app = p.h.state();
    let l = &app.session.project.layouts[p.li];
    let e = l.element(p.pin).unwrap();
    let light = rustgis_engine::map::Rgba::rgb(0xFF, 0xFF, 0xFF);
    assert_eq!(super::format::ink_where_drawn(l, &app.session.project.maps, e), light, "over the dark box");
    assert_ne!(super::format::first_ink(l, e), light, "the stored box is over white paper");
}

/// A handle that sizes one side leaves the other as it is, and an element thinner than the least
/// size follows the pointer instead of jumping to what that size would make of it.
#[test]
fn an_anchored_element_resizes_only_the_sides_its_handle_sizes() {
    let p = page(true);
    let mut e = p.element(p.pin);
    let (x, y) = (e.x, e.y);
    // 1 mm high, widened from its right-hand middle handle (3): the height isn't the handle's.
    (e.w, e.h) = (10.0, 1.0);
    let (_, _, w, h) = super::about_anchor(&e, Some(3), (x, y, 14.0, 1.0), (4.0, 0.0));
    assert_eq!((w, h), (18.0, 1.0), "the width grows on both sides, the height stays");
    // And the other way round, for the top middle handle (1).
    (e.w, e.h) = (1.0, 10.0);
    let (_, _, w, h) = super::about_anchor(&e, Some(1), (x, y - 4.0, 1.0, 14.0), (0.0, -4.0));
    assert_eq!((w, h), (1.0, 18.0));
    // 1 mm wide, the least a handle gives is 2 mm: dragged 1.5 mm it is 4 mm, not what the least
    // size (2 mm, as the box reads it) would make of it.
    (e.w, e.h) = (1.0, 10.0);
    let (_, _, w, _) = super::about_anchor(&e, Some(3), (x, y, 2.0, 10.0), (1.5, 0.0));
    assert!((w - 4.0).abs() < 1e-9, "w {w}");
    let (_, _, w, _) = super::about_anchor(&e, Some(3), (x, y, 2.0, 10.0), (0.2, 0.0));
    assert!((w - 2.0).abs() < 1e-9, "w {w}: its least size");
}

/// The change a thin anchored element's handle makes follows the line it snapped to, not the
/// pointer's raw offset.
#[test]
fn a_snapped_handle_gives_the_change_to_the_line() {
    let p = page(true);
    let mut e = p.element(p.pin);
    (e.x, e.y, e.w, e.h) = (10.0, 20.0, 1.0, 1.0);
    // The right-hand middle handle (3) at x = 11, snapped to a line at 12.5: moved 1.5, not the 0.9 asked.
    assert_eq!(super::snapped_change(&e, Some(3), (0.9, 0.3), Some(12.5), None), (1.5, 0.3));
    // The top-left corner (0) at (10, 20), snapped on y to 19: moved -1 on y, x as asked.
    assert_eq!(super::snapped_change(&e, Some(0), (-0.4, 0.2), None, Some(19.0)), (-0.4, -1.0));
    // No snap: the pointer's.
    assert_eq!(super::snapped_change(&e, Some(3), (0.9, 0.3), None, None), (0.9, 0.3));
}
