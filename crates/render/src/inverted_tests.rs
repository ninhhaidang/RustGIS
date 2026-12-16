//! A polygon layer filled outside its polygons (#882 piece 8d): the map around them filled, holes
//! and overlaps as QGIS 4.4 fills them, outlines along each feature or the merged edges, classes
//! in their order, and the fill reaching the edges of a turned view.

use super::merge_tests::parcels;
use super::*;
use rustgis_data::Value;
use rustgis_data::loss::LossCode;

fn view() -> View {
    View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 10.0), sky: false }
}

/// The colour `x` pixels right of the centre and `y` pixels below it.
fn px(r: &Rendered, x: i32, y: i32) -> tiny_skia::PremultipliedColorU8 {
    r.pixmap.pixels()[((100 + y) * 200 + 100 + x) as usize]
}

fn dark(c: tiny_skia::PremultipliedColorU8) -> bool {
    c.alpha() > 200 && c.red() < 80 && c.green() < 80 && c.blue() < 80
}

/// The parcels' light blue fill.
fn blue(c: tiny_skia::PremultipliedColorU8) -> bool {
    c.alpha() > 200 && c.blue() > 200 && c.red() > 120 && c.red() < 180
}

fn blank(c: tiny_skia::PremultipliedColorU8) -> bool {
    !blue(c) && !dark(c)
}

fn inverted(a: &str, b: &str, merged: bool) -> Map {
    let mut m = parcels(a, b, merged);
    m.layers[0].inverted = true;
    m
}

fn said(notes: &[rustgis_data::loss::Note], what: &str) -> bool {
    notes.iter().any(|n| n.loss == Some(LossCode::ApproximatedPolygonsInverted) && n.text.contains(what))
}

#[test]
fn the_map_outside_the_polygons_is_filled_and_they_are_left_open() {
    let mut m = inverted("a", "a", false);
    assert!(m.layers[0].inverts());
    approximations::take();
    let r = render(&mut m, &view()).unwrap();
    // Inside the squares (40 px each side of the centre, 20 up and down): open.
    assert!(blank(px(&r, -20, 0)) && blank(px(&r, 20, 0)), "{:?} {:?}", px(&r, -20, 0), px(&r, 20, 0));
    // Outside them, to the edges of the view: filled.
    for (x, y) in [(-99, -99), (99, 99), (-99, 99), (60, 0), (0, 60)] {
        assert!(blue(px(&r, x, y)), "({x}, {y}): {:?}", px(&r, x, y));
    }
    // Each feature keeps its outline, the shared edge too; the frame's lies past the view.
    assert!(dark(px(&r, 0, 0)) && dark(px(&r, -40, 0)) && dark(px(&r, 39, 0)));
    for (x, y) in [(-100, 0), (99, 0), (0, -100), (0, 99)] {
        assert!(!dark(px(&r, x, y)), "no outline at the view's edge ({x}, {y})");
    }
    let notes = approximations::take();
    assert!(!notes.iter().any(|n| n.loss == Some(LossCode::ApproximatedPolygonsInverted)), "{notes:?}");
}

#[test]
fn merged_too_the_outline_follows_the_merged_edges_only() {
    let mut m = inverted("a", "a", true);
    let r = render(&mut m, &view()).unwrap();
    assert!(blank(px(&r, 0, 0)), "no outline between the neighbours: {:?}", px(&r, 0, 0));
    assert!(dark(px(&r, -40, 0)) && dark(px(&r, 39, 0)) && blue(px(&r, 60, 0)));
}

#[test]
fn holes_and_overlaps_are_filled_as_qgis_fills_them() {
    let mut m = inverted("a", "a", false);
    let c = |x: f64, y: f64| Coord::new(x * 10.0 / 111_319.49, y * 10.0 / 111_319.49);
    // A square with a hole, overlapping the east square's west half.
    let outer = vec![c(20.0, -60.0), c(80.0, -60.0), c(80.0, 0.0), c(20.0, 0.0), c(20.0, -60.0)];
    let hole = vec![c(50.0, -50.0), c(70.0, -50.0), c(70.0, -30.0), c(50.0, -30.0), c(50.0, -50.0)];
    m.layers[0].dataset.push(Some(Geometry::Polygon(vec![vec![outer, hole]])), vec![Value::Text("a".into()), Value::Text("south".into())]);
    m.layers[0].touch_geometry();
    let r = render(&mut m, &view()).unwrap();
    // Screen y runs down: map y -40 is 40 px below the centre.
    assert!(blue(px(&r, 60, 40)), "the hole is outside the polygon: filled {:?}", px(&r, 60, 40));
    assert!(blank(px(&r, 30, 40)), "inside one polygon: open {:?}", px(&r, 30, 40));
    assert!(blue(px(&r, 30, 10)), "where two overlap, filled again (even-odd): {:?}", px(&r, 30, 10));
}

#[test]
fn each_class_fills_outside_its_own_polygons_the_later_class_on_top() {
    // Classes a (west) and b (east), in that order: b's fill covers a's square, a's shows through
    // b's square.
    let mut m = inverted("a", "b", false);
    let r = render(&mut m, &view()).unwrap();
    assert!(blue(px(&r, -20, 0)), "a's square under b's fill: {:?}", px(&r, -20, 0));
    assert!(blue(px(&r, 20, 0)), "b's square shows a's fill: {:?}", px(&r, 20, 0));
    assert!(dark(px(&r, 39, 0)), "b's outline over a's fill");
}

#[test]
fn a_class_with_none_of_its_polygons_in_view_is_not_drawn_a_single_symbol_is() {
    // A hundred kilometres off (the camera is in map metres).
    let far = Camera::new(Coord::new(100_000.0, 100_000.0), 10.0);
    let mut m = inverted("a", "b", false);
    let r = render(&mut m, &View { camera: far, ..view() }).unwrap();
    assert!(blank(px(&r, 0, 0)), "classes not in view: {:?}", px(&r, 0, 0));
    let mut m = inverted("a", "a", false);
    let base = m.layers[0].symbol(0);
    m.layers[0].renderer = rustgis_map::Renderer::Single(base);
    let r = render(&mut m, &View { camera: far, ..view() }).unwrap();
    assert!(blue(px(&r, 0, 0)), "a single symbol fills the view: {:?}", px(&r, 0, 0));
}

#[test]
fn a_turned_view_is_filled_to_its_corners() {
    let mut m = inverted("a", "a", false);
    let mut cam = Camera::new(Coord::new(0.0, 0.0), 10.0);
    cam.bearing = 30.0;
    let r = render(&mut m, &View { camera: cam, ..view() }).unwrap();
    for (x, y) in [(-99, -99), (99, 99), (-99, 99), (99, -99)] {
        assert!(blue(px(&r, x, y)), "corner ({x}, {y}): {:?}", px(&r, x, y));
    }
}

#[test]
fn a_layer_styled_feature_by_feature_or_on_the_globe_draws_its_polygons_saying_so() {
    let mut m = inverted("a", "a", false);
    m.layers[0].symbol_by.fill = Some("'#ff0000'".into());
    assert!(!m.layers[0].inverts());
    approximations::take();
    let r = render(&mut m, &view()).unwrap();
    let c = px(&r, -20, 0);
    assert!(c.red() > 200 && c.green() < 50, "drawn filled, red by its expression: {c:?}");
    assert!(said(&approximations::take(), "style each feature"));
    let mut m = inverted("a", "a", false);
    m.projection = rustgis_map::Projection::Globe;
    render(&mut m, &view()).unwrap();
    assert!(said(&approximations::take(), "globe"));
}

#[test]
fn rings_past_what_memory_allows_copying_are_drawn_filled_saying_so() {
    let mut m = inverted("a", "a", false);
    rustgis_map::merge::ROOM_AT_MOST.with(|a| a.set(Some(9)));
    approximations::take();
    let r = render(&mut m, &view()).unwrap();
    rustgis_map::merge::ROOM_AT_MOST.with(|a| a.set(None));
    assert!(blue(px(&r, -20, 0)), "drawn filled: {:?}", px(&r, -20, 0));
    assert!(said(&approximations::take(), "memory"));
}

/// A point in a layer of polygons draws as it is, over the fill.
#[test]
fn a_point_among_the_polygons_draws_as_it_is() {
    let mut m = inverted("a", "a", false);
    let c = Coord::new(60.0 * 10.0 / 111_319.49, 0.0);
    m.layers[0].dataset.push(Some(Geometry::Point(c)), vec![Value::Text("a".into()), Value::Text("point".into())]);
    m.layers[0].touch_geometry();
    let r = render(&mut m, &view()).unwrap();
    assert!(!blue(px(&r, 60, 0)), "the point's marker over the fill: {:?}", px(&r, 60, 0));
    assert!(blue(px(&r, 80, 0)));
}

/// Tilted, the view is drawn in bands, each its own view: a class shows in every band where one
/// of its polygons is anywhere in the whole view, as on the flat map.
#[test]
fn a_tilted_view_fills_every_band_with_the_classes_the_whole_view_shows() {
    let mut m = inverted("a", "b", false);
    let mut cam = Camera::new(Coord::new(0.0, 0.0), 10.0);
    cam.pitch = 60.0;
    let v = View { camera: cam, ..view() };
    // Both squares lie in the near bands: the far band at the top holds none of them, and is
    // still filled by both classes.
    let whole = v.camera.tilt_bands(v.width, v.height);
    assert!(whole.len() > 1, "drawn in bands");
    let r = render(&mut m, &v).unwrap();
    let top = px(&r, 0, -95);
    assert!(!blank(top), "the far band filled: {top:?}");
}

/// Steeply tilted, the far bands reach the horizon: filled wherever a polygon covering the whole
/// map draws, to the top corners too.
#[test]
fn a_steep_tilt_is_filled_wherever_the_map_is_drawn() {
    let mut cam = Camera::new(Coord::new(0.0, 0.0), 10.0);
    cam.pitch = 80.0;
    let v = View { camera: cam, ..view() };
    // One parcel grown over the whole map, drawn as it is: where the map is drawn at all.
    let mut whole = parcels("a", "b", false);
    let mut features = whole.layers[0].dataset.features.to_vec();
    let s = 1.0e6;
    features[0].geometry = Some(Geometry::Polygon(vec![vec![vec![
        Coord::new(-s, -s),
        Coord::new(s, -s),
        Coord::new(s, s),
        Coord::new(-s, s),
        Coord::new(-s, -s),
    ]]]));
    whole.layers[0].dataset.features = features.into();
    whole.layers[0].clear_cache();
    let drawn = render(&mut whole, &v).unwrap();
    let r = render(&mut inverted("a", "b", false), &v).unwrap();
    let mut checked = 0;
    for y in (-99..100).step_by(6) {
        for x in [-99, -50, 0, 50, 99] {
            if !blank(px(&drawn, x, y)) {
                checked += 1;
                assert!(!blank(px(&r, x, y)), "({x}, {y}) filled: {:?}", px(&r, x, y));
            }
        }
    }
    assert!(checked > 20, "{checked}");
}
