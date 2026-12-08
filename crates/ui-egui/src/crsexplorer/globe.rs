//! The explorer's picture of where a system is meant to be used: the area of use box on a globe
//! that turns and zooms, or on a flat map of the world.
//!
//! The picture is the explorer's own (not the map's globe) and draws the registry's box, not the
//! outline of a country or region. The box's edges run along meridians and parallels with a point
//! every few degrees, so that the projection bends them as they bend on the ground: a long edge
//! drawn as one segment would cut across the globe as a straight chord.

use super::{run, wrap};
use crate::theme::Tokens;
use egui::{Color32, Pos2, Rect, Shape, Stroke, pos2, vec2};

/// Where the globe looks, in degrees, and how close.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Globe {
    pub(super) lon: f64,
    pub(super) lat: f64,
    pub(super) zoom: f64,
}

impl Default for Globe {
    fn default() -> Self {
        Globe { lon: 0.0, lat: 20.0, zoom: 1.0 }
    }
}

/// The farthest north or south the globe is turned: its pole stays in view without flipping over.
const MAX_LAT: f64 = 85.0;

/// How close the globe goes, as a multiple of the one that fits the window.
const ZOOM: std::ops::RangeInclusive<f64> = 0.8..=60.0;

/// Where the globe looks to show `bounds`, and how close: a small area reaches about 30% of the way
/// to the globe's edge, and one too large for that (past about 17° from its center) is shown on the
/// whole globe, as it is.
pub(super) fn fitted(bounds: Option<[f64; 4]>) -> Globe {
    let Some(b) = bounds else { return Globe::default() };
    let (w, s, e, n) = run(b);
    let lon = (w + e) / 2.0;
    let lat = ((s + n) / 2.0).clamp(-MAX_LAT, MAX_LAT);
    // Half the area's reach, a degree of longitude being shorter toward the poles.
    let half = ((e - w) * lat.to_radians().cos().abs().max(0.2)).max(n - s) / 2.0;
    // Past 90° the sine turns back toward 0 (at 180° it is 0, which would zoom all the way in), so a
    // large area is kept at the whole globe by hand. A tiny one goes as close as the globe does.
    let zoom = if half >= 90.0 { 1.0 } else { (0.3 / half.max(0.01).to_radians().sin()).clamp(1.0, *ZOOM.end()) };
    Globe { lon: wrap(lon), lat, zoom }
}

/// An orthographic view: the point looked at, and where the globe's center and radius are.
struct View {
    lon0: f64,
    lat0: f64,
    center: Pos2,
    radius: f32,
}

impl View {
    /// The place for `lon`, `lat` on the visible hemisphere, `None` on the far side.
    fn project(&self, lon: f64, lat: f64) -> Option<Pos2> {
        let (l, p) = (lon.to_radians(), lat.to_radians());
        let (l0, p0) = (self.lon0.to_radians(), self.lat0.to_radians());
        let d = l - l0;
        let visible = p0.sin() * p.sin() + p0.cos() * p.cos() * d.cos();
        if visible < 0.0 {
            return None;
        }
        let x = p.cos() * d.sin();
        let y = p0.cos() * p.sin() - p0.sin() * p.cos() * d.cos();
        Some(pos2(self.center.x + x as f32 * self.radius, self.center.y - y as f32 * self.radius))
    }
}

/// Points along a line of longitude or latitude from `from` to `to` (degrees), no more than `step`
/// apart, both ends included.
fn along(from: f64, to: f64, step: f64) -> Vec<f64> {
    let n = ((to - from).abs() / step).ceil().max(1.0) as usize;
    (0..=n).map(|i| from + (to - from) * i as f64 / n as f64).collect()
}

/// The outline of a box as `(lon, lat)` points, its edges along meridians and parallels with a
/// point every `step` degrees, closed back on its first point.
fn outline(bounds: [f64; 4], step: f64) -> Vec<(f64, f64)> {
    let (w, s, e, n) = run(bounds);
    let mut out: Vec<(f64, f64)> = Vec::new();
    out.extend(along(w, e, step).into_iter().map(|l| (l, s)));
    out.extend(along(s, n, step).into_iter().skip(1).map(|p| (e, p)));
    out.extend(along(e, w, step).into_iter().skip(1).map(|l| (l, n)));
    out.extend(along(n, s, step).into_iter().skip(1).map(|p| (w, p)));
    out
}

/// The degrees between the points of the area's edges: finer for a small area, so it stays smooth
/// when the globe is close, and never coarser than 3° for a large one.
fn step_for(bounds: [f64; 4]) -> f64 {
    let (w, s, e, n) = run(bounds);
    ((e - w).max(n - s) / 60.0).clamp(0.5, 3.0)
}

/// The rings of a countries GeoJSON, `(lon, lat)`, for the land lines.
fn rings_of(text: &str) -> Vec<Vec<(f32, f32)>> {
    let mut rings: Vec<Vec<(f32, f32)>> = Vec::new();
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else { return rings };
    let ring = |v: &serde_json::Value| -> Vec<(f32, f32)> {
        v.as_array()
            .map(|pts| pts.iter().filter_map(|p| Some((p.get(0)?.as_f64()? as f32, p.get(1)?.as_f64()? as f32))).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    for feature in doc.get("features").and_then(|f| f.as_array()).into_iter().flatten() {
        let Some(g) = feature.get("geometry") else { continue };
        let coords = g.get("coordinates");
        match g.get("type").and_then(|t| t.as_str()) {
            Some("Polygon") => {
                for r in coords.and_then(|c| c.as_array()).into_iter().flatten() {
                    rings.push(ring(r));
                }
            }
            Some("MultiPolygon") => {
                for poly in coords.and_then(|c| c.as_array()).into_iter().flatten() {
                    for r in poly.as_array().into_iter().flatten() {
                        rings.push(ring(r));
                    }
                }
            }
            _ => {}
        }
    }
    rings
}

type Rings = std::sync::Arc<Vec<Vec<(f32, f32)>>>;

/// The rings of the last countries text read, kept while the text is the same one (its place and
/// length tell), so a frame doesn't parse it again.
struct RingCache(std::sync::Mutex<Option<((usize, usize), Rings)>>);

impl RingCache {
    const fn new() -> Self {
        RingCache(std::sync::Mutex::new(None))
    }

    /// The rings of `source`, read now when it isn't the text read last.
    fn get(&self, source: &'static str) -> Rings {
        let key = (source.as_ptr() as usize, source.len());
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match &*held {
            Some((k, rings)) if *k == key => rings.clone(),
            _ => {
                let rings = Rings::new(rings_of(source));
                *held = Some((key, rings.clone()));
                rings
            }
        }
    }
}

/// Every ring of the countries of the worldview in use, for the land lines, at the simplified detail
/// whatever detail the map draws (the original one is megabytes, too much to draw on every frame
/// for a picture this size). Read again when the worldview changes (its text is another one), not
/// on every frame.
fn world() -> Rings {
    use rustgis_engine::sample::{Detail, View as CountriesView, text, worldview};
    static WORLD: RingCache = RingCache::new();
    // None when only the original detail of this worldview is in memory: no land lines, never the
    // borders of another worldview.
    WORLD.get(text(CountriesView::new(worldview(), Detail::Simplified)).unwrap_or(""))
}

fn ocean(t: &Tokens) -> Color32 {
    if t.dark { Color32::from_rgb(26, 44, 66) } else { Color32::from_rgb(196, 220, 238) }
}

fn area_fill(t: &Tokens) -> Color32 {
    Color32::from_rgba_unmultiplied(t.accent.r(), t.accent.g(), t.accent.b(), 90)
}

/// Paints `points` as lines, cut where they go over the horizon.
fn paint_path(painter: &egui::Painter, view: &View, points: impl Iterator<Item = (f64, f64)>, stroke: Stroke) {
    let mut visible: Vec<Pos2> = Vec::new();
    for (lon, lat) in points {
        match view.project(lon, lat) {
            Some(p) => visible.push(p),
            None => {
                if visible.len() > 1 {
                    painter.add(Shape::line(std::mem::take(&mut visible), stroke));
                }
                visible.clear();
            }
        }
    }
    if visible.len() > 1 {
        painter.add(Shape::line(visible, stroke));
    }
}

/// The radius of the globe in `rect` at `zoom`.
pub(super) fn radius_in(rect: Rect, zoom: f64) -> f32 {
    rect.width().min(rect.height()) / 2.0 * 0.94 * zoom as f32
}

/// The globe after the pointer dragged it by `delta` pixels: the point under the pointer follows it
/// (a degree of longitude is shorter toward the poles, so the same pixels turn it further there,
/// within a limit that keeps it from spinning at the pole).
pub(super) fn dragged(globe: Globe, delta: egui::Vec2, radius: f32) -> Globe {
    let per_pixel = 57.3 / radius.max(1.0) as f64;
    let shorter = globe.lat.to_radians().cos().max(0.1);
    Globe {
        lon: wrap(globe.lon - delta.x as f64 * per_pixel / shorter),
        lat: (globe.lat + delta.y as f64 * per_pixel).clamp(-MAX_LAT, MAX_LAT),
        zoom: globe.zoom,
    }
}

/// The globe after a zoom by `factor` (egui's zoom of the pass: above 1 closer, below 1 farther),
/// within the limits.
pub(super) fn zoomed(globe: Globe, factor: f32) -> Globe {
    Globe { zoom: (globe.zoom * factor as f64).clamp(*ZOOM.start(), *ZOOM.end()), ..globe }
}

/// A ring and a dot at `at`, for an area too small to see on the picture.
fn paint_marker(painter: &egui::Painter, at: Pos2, t: &Tokens) {
    painter.circle_stroke(at, 7.0, Stroke::new(1.8, t.accent));
    painter.circle_filled(at, 2.0, t.accent);
}

/// The farthest an area is marked rather than drawn, in pixels across.
const TINY: f32 = 8.0;

/// Where to mark an area too small to see: at its `center` when that is on the near side and the
/// points of its outline that are (`ring`, the others `None`) span less than [`TINY`]. The footprint
/// on the picture is what is measured, not the degrees: a band around a pole spans every longitude
/// and is a few pixels wide. An area partly over the horizon is measured by what is in view, so it
/// is marked as it turns away; one whose center is out of view is not.
fn tiny_mark(ring: &[Option<Pos2>], center: Option<Pos2>) -> Option<Pos2> {
    let seen: Vec<Pos2> = ring.iter().flatten().copied().collect();
    let footprint = Rect::from_points(&seen);
    let small = !seen.is_empty() && footprint.width().max(footprint.height()) < TINY;
    center.filter(|_| small)
}

/// Paints the globe in `rect`, looking where `globe` says, with `bounds` (an area of use) filled
/// and outlined.
pub(super) fn paint_globe(painter: &egui::Painter, rect: Rect, globe: &Globe, bounds: Option<[f64; 4]>, t: &Tokens) {
    let view = View { lon0: globe.lon, lat0: globe.lat, center: rect.center(), radius: radius_in(rect, globe.zoom) };
    let painter = painter.with_clip_rect(rect);
    painter.circle_filled(view.center, view.radius, ocean(t));
    let faint = Stroke::new(0.5, t.text_dim.gamma_multiply(0.35));
    for lon in (-180..180).step_by(30) {
        paint_path(&painter, &view, along(-90.0, 90.0, 3.0).into_iter().map(|p| (lon as f64, p)), faint);
    }
    for lat in (-60..=60).step_by(30) {
        paint_path(&painter, &view, along(-180.0, 180.0, 3.0).into_iter().map(|l| (l, lat as f64)), faint);
    }
    let land = Stroke::new(0.7, t.text_dim.gamma_multiply(0.8));
    for ring in world().iter() {
        paint_path(&painter, &view, ring.iter().map(|&(l, p)| (l as f64, p as f64)), land);
    }
    if let Some(b) = bounds {
        let (w, s, e, n) = run(b);
        let step = step_for(b);
        let (lons, lats) = (along(w, e, step), along(s, n, step));
        let fill = area_fill(t);
        // The area as small quads on the grid of meridians and parallels, so the fill bends with the
        // edges; a quad with a corner over the horizon is left out.
        let mut mesh = egui::Mesh::default();
        for lat in lats.windows(2) {
            for lon in lons.windows(2) {
                let corners = [(lon[0], lat[0]), (lon[1], lat[0]), (lon[1], lat[1]), (lon[0], lat[1])].map(|(l, p)| view.project(l, p));
                if let [Some(a), Some(b), Some(c), Some(d)] = corners {
                    let at = mesh.vertices.len() as u32;
                    mesh.vertices.extend([a, b, c, d].map(|pos| egui::epaint::Vertex { pos, uv: egui::epaint::WHITE_UV, color: fill }));
                    mesh.indices.extend([at, at + 1, at + 2, at, at + 2, at + 3]);
                }
            }
        }
        painter.add(Shape::mesh(mesh));
        let stroke = Stroke::new(1.8, t.accent);
        let edge = outline(b, step);
        let mut ring: Vec<Option<Pos2>> = edge.iter().map(|&(l, p)| view.project(l, p)).collect();
        // The outline ends on its first point, which `closed_line` closes by itself.
        ring.pop();
        if let Some(at) = tiny_mark(&ring, view.project(wrap((w + e) / 2.0), (s + n) / 2.0)) {
            paint_marker(&painter, at, t);
        }
        if ring.iter().all(Option::is_some) {
            // Whole on the near side: a closed shape, so its first corner is joined like the others.
            painter.add(Shape::closed_line(ring.into_iter().flatten().collect(), stroke));
        } else {
            paint_path(&painter, &view, edge.into_iter(), stroke);
        }
    }
    painter.circle_stroke(view.center, view.radius, Stroke::new(1.0, t.border_strong));
}

/// The longitude runs a box is drawn in on a flat map: one, or two across the antimeridian.
fn flat_spans(bounds: [f64; 4]) -> Vec<(f64, f64)> {
    let (w, _, e, _) = run(bounds);
    if e > 180.0 { vec![(w, 180.0), (-180.0, e - 360.0)] } else { vec![(w, e)] }
}

/// Paints the world flat (longitude and latitude as they come) in `rect`, with the area drawn as
/// one box, or two across the antimeridian.
pub(super) fn paint_flat(painter: &egui::Painter, rect: Rect, bounds: Option<[f64; 4]>, t: &Tokens) {
    let scale = (rect.width() / 360.0).min(rect.height() / 180.0);
    let map = Rect::from_center_size(rect.center(), vec2(360.0, 180.0) * scale);
    let at = |lon: f64, lat: f64| pos2(map.left() + (lon as f32 + 180.0) * scale, map.top() + (90.0 - lat as f32) * scale);
    let painter = painter.with_clip_rect(rect);
    painter.rect_filled(map, 0.0, ocean(t));
    let faint = Stroke::new(0.5, t.text_dim.gamma_multiply(0.35));
    for lon in (-180..=180).step_by(30) {
        painter.line_segment([at(lon as f64, 90.0), at(lon as f64, -90.0)], faint);
    }
    for lat in (-60..=60).step_by(30) {
        painter.line_segment([at(-180.0, lat as f64), at(180.0, lat as f64)], faint);
    }
    let land = Stroke::new(0.7, t.text_dim.gamma_multiply(0.8));
    for ring in world().iter() {
        painter.add(Shape::line(ring.iter().map(|&(l, p)| at(l as f64, p as f64)).collect(), land));
    }
    if let Some(b) = bounds {
        let (w, s, e, n) = run(b);
        for (a, z) in flat_spans(b) {
            let r = Rect::from_two_pos(at(a, n), at(z, s));
            painter.rect(r, 0.0, area_fill(t), Stroke::new(1.8, t.accent), egui::StrokeKind::Inside);
        }
        if (e - w).max(n - s) as f32 * scale < TINY {
            paint_marker(&painter, at(wrap((w + e) / 2.0), (s + n) / 2.0), t);
        }
    }
    painter.rect_stroke(map, 0.0, Stroke::new(1.0, t.border_strong), egui::StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View { lon0: 0.0, lat0: 0.0, center: pos2(100.0, 100.0), radius: 50.0 }
    }

    #[test]
    fn the_globe_shows_the_near_side_only() {
        let v = view();
        assert_eq!(v.project(0.0, 0.0), Some(pos2(100.0, 100.0)));
        let east = v.project(90.0, 0.0).unwrap();
        assert!((east.x - 150.0).abs() < 1e-3 && (east.y - 100.0).abs() < 1e-3, "{east:?}");
        let north = v.project(0.0, 90.0).unwrap();
        assert!((north.y - 50.0).abs() < 1e-3, "{north:?}");
        assert!(v.project(180.0, 0.0).is_none() && v.project(120.0, 10.0).is_none());
    }

    #[test]
    fn an_edge_is_drawn_with_a_point_every_few_degrees_along_its_meridian_or_parallel() {
        // Switzerland's box: a long edge as one segment would cut across the globe.
        let b = [5.96, 45.82, 10.49, 47.81];
        let ring = outline(b, 0.5);
        let (w, s, e, n) = run(b);
        assert!(ring.iter().all(|&(l, p)| (l == w || l == e || p == s || p == n) && (w..=e).contains(&l) && (s..=n).contains(&p)));
        assert!(ring.windows(2).all(|pair| (pair[1].0 - pair[0].0).abs() <= 0.5 + 1e-9 && (pair[1].1 - pair[0].1).abs() <= 0.5 + 1e-9));
        // All four corners are there, each once, and it ends where it started: the outline is closed.
        for corner in [(e, s), (e, n), (w, n)] {
            assert_eq!(ring.iter().filter(|&&c| c == corner).count(), 1, "{corner:?}");
        }
        assert_eq!((ring.first(), ring.last()), (Some(&(w, s)), Some(&(w, s))));
    }

    #[test]
    fn a_large_area_gets_a_coarser_step_and_a_small_one_a_finer_step_within_limits() {
        assert_eq!(step_for([-180.0, -90.0, 180.0, 90.0]), 3.0);
        assert_eq!(step_for([7.0, 46.0, 7.01, 46.01]), 0.5);
        let mid = step_for([0.0, 0.0, 90.0, 10.0]);
        assert!(mid > 0.5 && mid < 3.0, "{mid}");
    }

    #[test]
    fn an_area_across_the_antimeridian_runs_past_180_and_is_two_boxes_on_the_flat_map() {
        // Fiji: west past east.
        let b = [177.0, -19.0, -178.0, -16.0];
        let (w, _, e, _) = run(b);
        assert!(w == 177.0 && e == 182.0);
        assert_eq!(flat_spans(b), vec![(177.0, 180.0), (-180.0, -178.0)]);
        assert_eq!(flat_spans([5.0, 45.0, 10.0, 48.0]), vec![(5.0, 10.0)]);
        // The globe's outline goes on past 180 as one run, so it is one shape, not cut in two.
        assert!(outline(b, 1.0).iter().all(|&(l, _)| (177.0..=182.0).contains(&l)));
        let g = fitted(Some(b));
        assert!((g.lon - wrap(179.5)).abs() < 1e-9, "{g:?}");
    }

    #[test]
    fn the_globe_fits_a_small_area_close_and_a_large_one_whole_and_has_a_default_without_one() {
        assert_eq!(fitted(None), Globe::default());
        let small = fitted(Some([5.96, 45.82, 10.49, 47.81]));
        assert!(small.zoom > 3.0, "{small:?}");
        // The area's half reach is about 30% of the way to the globe's edge, as the doc says.
        for half in [0.5_f64, 1.0, 2.0, 5.0, 10.0] {
            let g = fitted(Some([-half, -half, half, half]));
            assert!((g.zoom * half.to_radians().sin() - 0.3).abs() < 1e-9, "{half}: {g:?}");
        }
        // A tiny area goes as close as the globe does, a point included.
        assert_eq!(fitted(Some([-74.74, 8.79, -74.69, 8.83])).zoom, 60.0);
        assert_eq!(fitted(Some([7.0, 46.0, 7.0, 46.0])).zoom, 60.0);
        assert!((small.lon - 8.225).abs() < 1e-9 && (small.lat - 46.815).abs() < 1e-9);
        assert_eq!(fitted(Some([-180.0, -90.0, 180.0, 90.0])).zoom, 1.0);
        // A continent is on the whole globe too, wherever the sine of its reach turns.
        for reach in [20.0, 45.0, 69.0, 89.0, 91.0, 120.0, 175.0, 180.0] {
            assert_eq!(fitted(Some([-reach, -10.0, reach, 10.0])).zoom, 1.0, "{reach}");
        }
        // The pole stays within the turn limit.
        assert_eq!(fitted(Some([-180.0, 80.0, 180.0, 90.0])).lat, 85.0);
    }

    #[test]
    fn dragging_turns_the_globe_by_what_the_pointer_moved_and_stops_short_of_the_pole() {
        let at = |lat: f64| Globe { lon: 100.0, lat, zoom: 1.0 };
        // On the equator a pixel turns it by its own degrees; toward the pole the same pixels turn it
        // further, as a degree of longitude is shorter there, and never more than ten times over.
        for (lat, times) in [(0.0, 1.0), (60.0, 2.0), (85.0, 10.0)] {
            let turned = dragged(at(lat), vec2(-20.0, 0.0), 57.3);
            assert!((turned.lon - wrap(100.0 + 20.0 * times)).abs() < 1e-3, "{lat}: {turned:?}");
        }
        let turned = dragged(at(80.0), vec2(0.0, 1000.0), 57.3);
        assert_eq!(turned.lat, 85.0);
        assert_eq!(dragged(at(10.0), vec2(0.0, 0.0), 100.0), at(10.0));
        // Across the antimeridian it wraps.
        assert!((dragged(Globe { lon: 170.0, lat: 0.0, zoom: 1.0 }, vec2(-20.0, 0.0), 57.3).lon - -170.0).abs() < 1e-3);
    }

    #[test]
    fn zooming_multiplies_by_the_factor_and_never_leaves_its_limits() {
        let g = Globe { lon: 0.0, lat: 0.0, zoom: 4.0 };
        assert_eq!(zoomed(g, 2.0).zoom, 8.0);
        // In and out by the same factor come back to where they were.
        assert!((zoomed(zoomed(g, 1.5), 1.0 / 1.5).zoom - 4.0).abs() < 1e-6);
        assert_eq!(zoomed(g, 1e6).zoom, 60.0);
        assert_eq!(zoomed(g, 1e-6).zoom, 0.8);
        assert_eq!(zoomed(g, 0.0).zoom, 0.8);
        assert_eq!(zoomed(g, 2.0).lon, 0.0);
    }

    #[test]
    fn the_land_lines_are_read_once_for_a_worldview_and_parsed_as_its_geojson_gives_them() {
        // A cache of its own, so nothing that changes the worldview in use meanwhile can reach it.
        const ONE: &str = r#"{"features":[{"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}]}"#;
        const OTHER: &str = r#"{"features":[]}"#;
        let cache = RingCache::new();
        let first = cache.get(ONE);
        assert!(std::sync::Arc::ptr_eq(&first, &cache.get(ONE)), "the same text is read once");
        let other = cache.get(OTHER);
        assert!(!std::sync::Arc::ptr_eq(&first, &other) && other.is_empty() && first.len() == 1, "another text is read again");
        let ring = |text: &str| rings_of(text);
        let square = r#"{"features":[{"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}]}"#;
        let two = r#"{"features":[{"geometry":{"type":"MultiPolygon","coordinates":[[[[0,0],[1,0],[1,1]]],[[[5,5],[6,5],[6,6]]]]}}]}"#;
        assert_eq!(ring(square), vec![vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)]]);
        assert_eq!(ring(two).len(), 2);
        assert!(ring("not json").is_empty() && ring("{}").is_empty());
    }

    #[test]
    fn an_area_is_marked_by_its_footprint_on_the_picture_not_by_its_degrees() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 180.0));
        let footprint = |bounds: [f64; 4]| {
            let globe = fitted(Some(bounds));
            let view = View { lon0: globe.lon, lat0: globe.lat, center: rect.center(), radius: radius_in(rect, globe.zoom) };
            let ring: Option<Vec<Pos2>> = outline(bounds, step_for(bounds)).into_iter().map(|(l, p)| view.project(l, p)).collect();
            let ring: Vec<Option<Pos2>> = ring.expect("on the near side").into_iter().map(Some).collect();
            tiny_mark(&ring, Some(rect.center()))
        };
        // EPSG:3293: every longitude, two degrees at the pole, some 6 px across on the globe.
        assert!(footprint([-180.0, -90.0, 180.0, -88.0]).is_some(), "a polar band a few pixels wide");
        // A point of an area, and Switzerland fitted close: the first is marked, the second is not.
        assert!(footprint([7.0, 46.0, 7.01, 46.01]).is_some());
        assert!(footprint([5.96, 45.82, 10.49, 47.81]).is_none());
    }

    #[test]
    fn a_tiny_area_is_marked_while_its_center_is_in_view_even_across_the_horizon() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 180.0));
        let mark = |bounds: [f64; 4], globe: Globe| {
            let view = View { lon0: globe.lon, lat0: globe.lat, center: rect.center(), radius: radius_in(rect, globe.zoom) };
            let (w, s, e, n) = run(bounds);
            let ring: Vec<Option<Pos2>> = outline(bounds, step_for(bounds)).into_iter().map(|(l, p)| view.project(l, p)).collect();
            (tiny_mark(&ring, view.project(wrap((w + e) / 2.0), (s + n) / 2.0)), ring.iter().filter(|p| p.is_none()).count())
        };
        let swiss = [5.96, 45.82, 10.49, 47.81];
        // Switzerland seen from 90° away: its center is in view and its eastern edge is not.
        let (at, hidden) = mark(swiss, Globe { lon: -81.675, lat: 0.0, zoom: 1.0 });
        assert!(hidden > 0 && at.is_some(), "{hidden} points hidden, mark {at:?}");
        // Seen from the other side of the world it is not there at all: no mark.
        let (at, hidden) = mark(swiss, Globe { lon: 171.0, lat: 0.0, zoom: 1.0 });
        assert!(hidden > 0 && at.is_none());
        // Fitted close it is whole and big: no mark. A point of an area is marked.
        assert!(mark(swiss, fitted(Some(swiss))).1 == 0 && mark(swiss, fitted(Some(swiss))).0.is_none());
        let point = [7.0, 46.0, 7.01, 46.01];
        assert!(mark(point, fitted(Some(point))).0.is_some());
        // The mark sits at the area's center, and nothing is marked without a point in view.
        assert!(tiny_mark(&[None, None], Some(pos2(1.0, 1.0))).is_none());
        assert_eq!(tiny_mark(&[Some(pos2(10.0, 10.0)), None, Some(pos2(14.0, 16.0))], Some(pos2(12.0, 13.0))), Some(pos2(12.0, 13.0)));
    }

    /// The shapes `paint` put on a pass over a panel.
    fn painted(paint: impl Fn(&egui::Painter, Rect, &Tokens)) -> usize {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let t = Tokens::get(ui.ctx());
            paint(ui.painter(), Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 240.0)), &t);
        });
        out.textures_delta.clear();
        out.shapes.len()
    }

    #[test]
    fn both_views_paint_with_an_area_across_the_antimeridian_without_one_and_on_a_tiny_one() {
        let fiji = Some([177.0, -19.0, -178.0, -16.0]);
        let globe = Globe { lon: 179.0, lat: -17.0, zoom: 12.0 };
        let bare = painted(|p, r, t| paint_globe(p, r, &globe, None, t));
        let with = painted(|p, r, t| paint_globe(p, r, &globe, fiji, t));
        assert!(with > bare, "the area adds shapes to the globe: {with} <= {bare}");
        let bare = painted(|p, r, t| paint_flat(p, r, None, t));
        // Wide enough to see: its rectangles, one or two across the antimeridian, and nothing else.
        let wide = Some([170.0, -20.0, -170.0, 20.0]);
        assert_eq!(painted(|p, r, t| paint_flat(p, r, wide, t)), bare + 2, "two rectangles across the antimeridian");
        assert_eq!(painted(|p, r, t| paint_flat(p, r, Some([0.0, 40.0, 40.0, 60.0]), t)), bare + 1);
        // Too small to see (Fiji is 5° wide on a 400 px map): its rectangles and a ring with a dot.
        assert_eq!(painted(|p, r, t| paint_flat(p, r, fiji, t)), bare + 4);
        let tiny = painted(|p, r, t| paint_globe(p, r, &Globe::default(), Some([7.0, 46.0, 7.01, 46.01]), t));
        assert!(tiny > 0);
        // A point of an area, a whole world, and one over the far side, never panic.
        for b in [[7.0, 46.0, 7.0, 46.0], [-180.0, -90.0, 180.0, 90.0], [-120.0, -10.0, -100.0, 10.0]] {
            painted(|p, r, t| paint_globe(p, r, &Globe::default(), Some(b), t));
            painted(|p, r, t| paint_flat(p, r, Some(b), t));
        }
    }

    #[test]
    fn the_land_lines_are_there_and_inside_the_world() {
        let rings = world();
        assert!(rings.len() > 50, "{}", rings.len());
        assert!(rings.iter().flatten().all(|&(l, p)| (-180.0..=180.0).contains(&l) && (-90.0..=90.0).contains(&p)));
    }
}
