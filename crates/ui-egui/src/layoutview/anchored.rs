//! Elements anchored to a place on a map frame's map (#3925): where the view draws, hits and
//! moves them. The page is drawn from the stored layout, which places them itself; everything that
//! asks where an element is on the page reads the placed copy instead, never the box stored.

use super::*;
use crate::RustGisApp;
use rustgis_engine::map::Map;
use rustgis_engine::map::layout::{Element, ElementKind};
use rustgis_engine::render::layout::{anchor_at_page, anchored_at, with_anchors};
use std::sync::Arc;

/// Where an anchored element whose place the frame doesn't show is kept (mm): far off the page,
/// so its outline and handles aren't drawn over it.
const AWAY_MM: f64 = -1.0e6;

/// `layout` with each anchored element's box where its frame shows its place, and one the frame
/// doesn't show not visible and kept [`AWAY_MM`] off the page. The anchors stay, so a drag knows
/// what it moves, and a picture's image is left out (the copy is only read for where things are,
/// never drawn). The stored layout itself when none is anchored.
pub(super) fn placed_copy(layout: &Arc<Layout>, maps: &[Map]) -> Arc<Layout> {
    let Some(mut placed) = with_anchors(layout, maps) else { return layout.clone() };
    for (p, e) in placed.elements.iter_mut().zip(&layout.elements) {
        p.anchor = e.anchor;
        if e.visible && !p.visible {
            (p.x, p.y) = (AWAY_MM, AWAY_MM);
        }
        // Nothing is drawn from this copy: a picture's image bytes would only be kept twice.
        if let ElementKind::Picture { image, .. } = &mut p.kind {
            *image = String::new();
        }
    }
    Arc::new(placed)
}

/// The layout as the page draws it ([`placed_copy`]), shared between frames until the project
/// changes, as [`shown_layout`] is.
pub(super) fn placed_layout(app: &mut RustGisApp, li: usize) -> Option<Arc<Layout>> {
    let rev = app.session.revision;
    if let Some((i, r, l)) = &app.layout.placed
        && *i == li
        && *r == rev
    {
        return Some(l.clone());
    }
    let shown = shown_layout(app, li)?;
    let placed = placed_copy(&shown, &app.session.project.maps);
    app.layout.placed = Some((li, rev, placed.clone()));
    Some(placed)
}

/// The anchor change that puts the centre of `e`'s box at the page point `at` (mm), as
/// `layout.update` takes it; `None` when `e` isn't anchored or its frame shows no place there.
pub(super) fn anchor_at(layout: &Layout, maps: &[Map], e: &Element, at: (f64, f64)) -> Option<serde_json::Value> {
    let a = e.anchor?;
    let place = anchor_at_page(layout, maps, a.frame, at)?;
    Some(json!({"anchor": {"lon": place.x, "lat": place.y}}))
}

/// Says an anchored element stays because its frame shows no place where it was put, once for a
/// run of them (a held arrow key asks again every repeat).
pub(crate) fn say_no_place(session: &mut rustgis_engine::Session) {
    let said = tl!("The element's map frame shows no place there: it stays where it is");
    if session.notices.last().is_none_or(|n| n.text != said) {
        session.warn(said.to_string());
    }
}

/// What an arrow key's nudge (mm) of the selected element `e` asks of `layout.update`: its anchor
/// moved by the same distance on the page, else its box.
pub(crate) fn nudged(layout: &Layout, maps: &[Map], e: &Element, (dx, dy): (f64, f64)) -> Option<serde_json::Value> {
    if e.anchor.is_none() {
        return Some(json!({"x": e.x + dx, "y": e.y + dy}));
    }
    // Hidden, or whose place isn't on the page, it has nowhere to go.
    let rustgis_engine::render::layout::Anchored::At(x, y) = anchored_at(layout, maps, e)? else { return None };
    anchor_at(layout, maps, e, (x + e.w / 2.0 + dx, y + e.h / 2.0 + dy))
}
