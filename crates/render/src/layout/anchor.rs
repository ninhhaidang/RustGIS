//! Elements anchored to a place on a map frame's map (#3925): where the page puts each one, and
//! the page with those places worked out.

use rustgis_map::layout::Element;

use super::frame::{frame_outline_lonlat, place_lonlat};
use super::*;

/// Where an anchored element's box goes on the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchored {
    /// Its top left corner, in millimetres, the centre of its box on the anchor.
    At(f64, f64),
    /// The frame doesn't show the place (it is outside the frame, or off the Earth in its
    /// projection, or on the far side of its globe): the element isn't drawn.
    Hidden,
}

/// Where the page puts `e`, `None` for an element that isn't anchored or whose frame isn't on the
/// page (the box it was set at stands: a load drops such an anchor). A frame whose map isn't there
/// shows no place.
pub fn anchored_at(layout: &Layout, maps: &[Map], e: &Element) -> Option<Anchored> {
    let anchor = e.anchor?;
    let frame = layout.element(anchor.frame)?;
    let ElementKind::MapFrame { map, center, scale, bearing, pitch, .. } = &frame.kind else { return None };
    // A frame whose map isn't there shows nothing, and so shows no place.
    let Some(m) = map_index(maps, map).and_then(|i| maps.get(i)) else { return Some(Anchored::Hidden) };
    let camera = frame_camera(m, *center, *scale, *bearing, *pitch);
    let (fw, fh) = (frame.w * PT_PER_MM, frame.h * PT_PER_MM);
    let view = View { width: fw, height: fh, pixels_per_point: 1.0, camera, sky: false };
    let ring = frame_outline_lonlat(m, &camera, fw, fh);
    // On a flat map the place is the copy of the world nearest the frame's centre: a frame centred
    // at 179 shows -179, which a Mercator projection puts 358 degrees to its west. The centre is the
    // camera's, which folds a longitude past 270 into the view (`frame_camera`).
    let mid = m.to_lonlat(camera.center).map_or(center.x, |c| c.x);
    let lon = if m.projection.is_globe() { anchor.lon } else { anchor.lon + 360.0 * ((mid - anchor.lon) / 360.0).round() };
    let at = Coord::new(lon, anchor.lat);
    // A latitude the projection can't hold is no place on its map: Web Mercator keeps the ones past
    // 85 degrees at its edge, which would draw the element there. The place has to come back from the
    // map as it went, within 0.01 degrees: Eckert IV's inverse is off by 0.001 a thousandth short of
    // the pole.
    let held =
        m.projection.is_globe() || m.to_map(at).and_then(|mc| m.to_lonlat(mc)).is_some_and(|back| (back.y - anchor.lat).abs() < 1e-2);
    let shown = place_lonlat(m, &view, at, &ring, m.projection.is_globe())
        .filter(|_| held)
        .filter(|&(px, py)| (0.0..=fw).contains(&f64::from(px)) && (0.0..=fh).contains(&f64::from(py)));
    Some(match shown {
        Some((px, py)) => Anchored::At(frame.x + f64::from(px) / PT_PER_MM - e.w / 2.0, frame.y + f64::from(py) / PT_PER_MM - e.h / 2.0),
        None => Anchored::Hidden,
    })
}

/// [`with_anchors`] borrowing `layout` when none is anchored: the page as it is drawn, for what
/// reads a box's place on it (#3925).
pub fn anchored_page<'a>(layout: &'a Layout, maps: &[Map]) -> std::borrow::Cow<'a, Layout> {
    match with_anchors(layout, maps) {
        Some(placed) => std::borrow::Cow::Owned(placed),
        None => std::borrow::Cow::Borrowed(layout),
    }
}

/// `layout` with every anchored element where its frame shows its place, and not drawn where it
/// doesn't, and without their anchors; `None` when none is anchored, so a page without one is drawn as it is.
pub fn with_anchors(layout: &Layout, maps: &[Map]) -> Option<Layout> {
    if layout.elements.iter().all(|e| e.anchor.is_none()) {
        return None;
    }
    let mut placed = layout.clone();
    for e in &mut placed.elements {
        match anchored_at(layout, maps, e) {
            Some(Anchored::At(x, y)) => (e.x, e.y) = (x, y),
            Some(Anchored::Hidden) => e.visible = false,
            None => continue,
        }
        // Placed, its box is where it is drawn: what reads the box needs no anchor.
        e.anchor = None;
    }
    Some(placed)
}

/// The visible elements, named as a notice names them, that the page leaves out because the place
/// they follow is outside their frame ([`Anchored::Hidden`]).
pub fn anchored_hidden(layout: &Layout, maps: &[Map]) -> Vec<String> {
    let hidden = |e: &&Element| e.visible && anchored_at(layout, maps, e) == Some(Anchored::Hidden);
    layout.elements.iter().filter(hidden).map(|e| format!("\"{}\" ({})", e.name, e.id)).collect()
}

/// What an export says of the elements it leaves out for [`anchored_hidden`], naming up to ten:
/// `None` when there are none.
pub fn anchored_hidden_notice(named: &[String]) -> Option<String> {
    if named.is_empty() {
        return None;
    }
    let shown = named.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
    let more = named.len().saturating_sub(10);
    let rest = if more > 0 { format!(" and {more} more") } else { String::new() };
    let (count, pronoun) = if named.len() == 1 {
        ("An anchored element is".to_string(), "its")
    } else {
        (format!("{} anchored elements are", named.len()), "their")
    };
    Some(format!(
        "{count} left out of the export, because {pronoun} frame doesn't show the place {pronoun} anchor names (outside the frame, or its map isn't in the project): {shown}{rest}"
    ))
}
