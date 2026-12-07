//! The Format rows of an element anchored to a map frame's place, and a frame's list of the
//! elements anchored to it (#3925).

use super::*;
use crate::RustGisApp;
use crate::widgets::Dragged;
use egui::Ui;
use rustgis_engine::map::layout::{Element, ElementKind, Layout};
use serde_json::{Value, json};

/// The map frame whose box holds the centre of `e`'s box, the topmost of them: the one an element
/// dropped there is anchored to.
fn frame_under(layout: &Layout, e: &Element) -> Option<u32> {
    let (cx, cy) = (e.x + e.w / 2.0, e.y + e.h / 2.0);
    layout.elements.iter().rev().find(|f| f.visible && matches!(f.kind, ElementKind::MapFrame { .. }) && f.contains(cx, cy)).map(|f| f.id)
}

/// The Anchor row: whether `e` follows a place on a map frame's map, and once it does, its frame,
/// longitude and latitude, and the place on the page it is drawn at (`drawn`, not editable). Turned
/// on, it keeps the element where it is drawn, anchored to the place its centre shows; off, it
/// leaves its box there.
pub(super) fn anchor_rows(
    app: &mut RustGisApp,
    ui: &mut Ui,
    layout: &Layout,
    li: usize,
    e: &Element,
    drawn: &Element,
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let frames: Vec<(u32, String)> =
        layout.elements.iter().filter(|f| matches!(f.kind, ElementKind::MapFrame { .. })).map(|f| (f.id, f.name.clone())).collect();
    if frames.is_empty() {
        return;
    }
    let mut on = e.anchor.is_some();
    let input_label = ui.label(tl!("Anchor to map"));
    let hover = tl!("Keep it on a place of a map frame's map: it follows the place when the map moves");
    if ui.checkbox(&mut on, "").labelled_by(input_label.id).on_hover_text(hover).changed() {
        if !on {
            // Left where it is drawn; one the frame doesn't show isn't drawn anywhere, and keeps its box.
            let change = if e.visible && !drawn.visible {
                json!({"anchor": Value::Null})
            } else {
                json!({"anchor": Value::Null, "x": drawn.x, "y": drawn.y})
            };
            update(app, change);
        } else if let Some(frame) = frame_under(layout, e) {
            let at = (e.x + e.w / 2.0, e.y + e.h / 2.0);
            match rustgis_engine::render::layout::anchor_at_page(layout, &app.session.project.maps, frame, at) {
                Some(place) => update(app, json!({"anchor": {"frame": frame, "lon": place.x, "lat": place.y}})),
                None => app.session.warn(tl!("The map frame shows no place there: the element is not anchored").to_string()),
            }
        } else {
            app.session.warn(tl!("Put the element over a map frame to anchor it to its map").to_string());
        }
    }
    ui.end_row();
    let Some(a) = e.anchor else { return };
    let input_label = ui.label(tl!("Frame"));
    let current = frames.iter().find(|f| f.0 == a.frame).map_or_else(String::new, |f| f.1.clone());
    let items: Vec<(String, bool, Value)> = frames.iter().map(|(id, name)| (name.clone(), *id == a.frame, json!(id))).collect();
    if let Some(frame) = choice(ui, ("layout_anchor_frame", e.id), input_label.id, &current, &items) {
        update(app, json!({"anchor": {"frame": frame}}));
    }
    ui.end_row();
    for (label, key, v, range) in [("Longitude", "lon", a.lon, -540.0..=540.0), ("Latitude", "lat", a.lat, -90.0..=90.0)] {
        let input_label = ui.label(tl!(label));
        let mut val = v;
        let drag = Dragged::lend(ui, number_key(li, e.id, key), &mut val);
        let r = ui
            .add(egui::DragValue::new(&mut val).update_while_editing(false).range(range).speed(0.05).max_decimals(5).suffix("°"))
            .labelled_by(input_label.id);
        if drag.settled(ui, &r, &mut val) && (val - v).abs() > 1e-9 {
            update(app, json!({"anchor": {key: val}}));
        }
        ui.end_row();
    }
    if e.visible && !drawn.visible {
        ui.label("");
        ui.label(tl!("Its place is not shown in the frame"));
        ui.end_row();
    }
}

/// A map frame's list of the elements anchored to it, each with a button that selects it; one
/// whose place the frame doesn't show says so. Nothing when none is anchored.
pub(super) fn anchored_list(app: &mut RustGisApp, ui: &mut Ui, layout: &Layout, placed: &Layout, frame: &Element) {
    if !matches!(frame.kind, ElementKind::MapFrame { .. }) {
        return;
    }
    let follow: Vec<&Element> = layout.elements.iter().filter(|e| e.anchor.is_some_and(|a| a.frame == frame.id)).collect();
    if follow.is_empty() {
        return;
    }
    crate::textform::section(ui, "Anchored elements", |ui| {
        for e in follow {
            ui.horizontal_wrapped(|ui| {
                ui.label(&e.name);
                if e.visible && placed.element(e.id).is_some_and(|p| !p.visible) {
                    ui.label(egui::RichText::new(tl!("not shown")).weak());
                }
                if ui.button(tl!("Select")).clicked() {
                    app.layout.selected = Some(e.id);
                }
            });
        }
    });
}
