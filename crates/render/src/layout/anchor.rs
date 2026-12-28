//! Elements anchored to a place on a map frame's map (#3925): where the page puts each one, and
//! the page with those places worked out.

use rustgis_map::camera::Camera;
use rustgis_map::layout::Element;

use super::frame::{frame_outline_lonlat, place_lonlat};
use super::*;

#[cfg(test)]
thread_local! {
    /// How often a layout was copied with its anchored boxes placed ([`with_anchors`]).
    pub(super) static PLACEMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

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
    Some(match place_on_frame(m, frame, camera, center.x, Coord::new(anchor.lon, anchor.lat)) {
        Some((x, y)) => Anchored::At(x - e.w / 2.0, y - e.h / 2.0),
        None => Anchored::Hidden,
    })
}

/// Where `frame`, seen by `camera` of its map `m` and centred on longitude `centre_lon` as stored
/// (the middle's, where the camera's can't be turned back), shows the place `c`: the page point in
/// millimetres, `None` where it shows none (outside it, off the Earth, or one the projection can't
/// hold).
fn place_on_frame(m: &Map, frame: &Element, camera: Camera, centre_lon: f64, c: Coord) -> Option<(f64, f64)> {
    let (fw, fh) = (frame.w * PT_PER_MM, frame.h * PT_PER_MM);
    let view = View { width: fw, height: fh, pixels_per_point: 1.0, camera, sky: false };
    let ring = frame_outline_lonlat(m, &camera, fw, fh);
    // On a flat map the place is the copy of the world nearest the frame's centre: a frame centred
    // at 179 shows -179, which a Mercator projection puts 358 degrees to its west. The centre is the
    // camera's, which folds a longitude past 270 into the view (`frame_camera`).
    let mid = m.to_lonlat(camera.center).map_or(centre_lon, |c| c.x);
    let lon = if m.projection.is_globe() { c.x } else { c.x + 360.0 * ((mid - c.x) / 360.0).round() };
    let at = Coord::new(lon, c.y);
    // A latitude the projection can't hold is no place on its map (see `place_held`).
    let (px, py) = place_lonlat(m, &view, at, &ring, m.projection.is_globe()).filter(|_| place_held(m, at))?;
    ((0.0..=fw).contains(&f64::from(px)) && (0.0..=fh).contains(&f64::from(py)))
        .then(|| (frame.x + f64::from(px) / PT_PER_MM, frame.y + f64::from(py) / PT_PER_MM))
}

/// Whether `m`'s projection holds the place `at`: Web Mercator holds the latitudes up to its own
/// edge ([`rustgis_geom::MAX_LAT`]), whatever tolerance another check is given; any other flat
/// projection holds one that comes back from the map as it went, within 0.01 degrees of latitude
/// (Eckert IV's inverse is off by 0.001 a thousandth short of the pole); a globe holds every place
/// it shows.
pub(super) fn place_held(m: &Map, at: Coord) -> bool {
    if matches!(m.projection, rustgis_map::Projection::WebMercator) && at.y.abs() > rustgis_geom::MAX_LAT {
        return false;
    }
    m.projection.is_globe() || m.to_map(at).and_then(|mc| m.to_lonlat(mc)).is_some_and(|back| (back.y - at.y).abs() < 1e-2)
}

/// The place (longitude, latitude) that frame `frame` of `layout` shows at the page point `at`
/// (millimetres from the page's top left), the inverse of [`anchored_at`]: what an element dropped
/// there is anchored to (#3925). `None` when the frame isn't there, its map isn't, or the point is
/// outside the frame's box, shows no place on the Earth (off a globe's disc, or a tilted frame's
/// sky), or shows one its projection can't hold (Web Mercator past 85 degrees). Within -180 to 180.
pub fn anchor_at_page(layout: &Layout, maps: &[Map], frame: u32, (x, y): (f64, f64)) -> Option<Coord> {
    let frame = layout.element(frame)?;
    let ElementKind::MapFrame { map, center, scale, bearing, pitch, .. } = &frame.kind else { return None };
    let m = maps.get(map_index(maps, map)?)?;
    let camera = frame_camera(m, *center, *scale, *bearing, *pitch);
    let (fw, fh) = (frame.w * PT_PER_MM, frame.h * PT_PER_MM);
    let (px, py) = ((x - frame.x) * PT_PER_MM, (y - frame.y) * PT_PER_MM);
    if !(0.0..=fw).contains(&px) || !(0.0..=fh).contains(&py) {
        return None;
    }
    let at = if m.projection.is_globe() {
        rustgis_map::globe::Globe::new(&camera, fw, fh).inverse(px, py)?
    } else {
        // Over a tilted view's sky there is no ground to read.
        m.to_lonlat(camera.try_to_map(px, py, fw, fh)?)?
    };
    if !(at.x.is_finite() && at.y.is_finite()) {
        return None;
    }
    let place = Coord::new((at.x + 180.0).rem_euclid(360.0) - 180.0, at.y.clamp(-90.0, 90.0));
    // The place has to be shown where it was dropped: one the projection can't hold, or on a world
    // copy the page draws elsewhere (a frame showing more than one world draws a place on the copy
    // nearest its middle), would put the element somewhere else, or hide it.
    let back = place_on_frame(m, frame, camera, center.x, place)?;
    ((back.0 - x).abs() < 0.5 && (back.1 - y).abs() < 0.5).then_some(place)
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
/// doesn't, and without their anchors, and each profile at its frame's scale as wide as that is (#5194);
/// `None` when there is neither to do, so such a page is drawn as it is.
pub fn with_anchors(layout: &Layout, maps: &[Map]) -> Option<Layout> {
    if layout.elements.iter().all(|e| e.anchor.is_none()) && layout.stale_scale_widths().is_empty() {
        return None;
    }
    #[cfg(test)]
    PLACEMENTS.with(|n| n.set(n.get() + 1));
    let mut placed = layout.clone();
    // A profile at its frame's scale is as wide as the scale is now (#5194), as a series page sets it.
    placed.fit_scale_widths();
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
