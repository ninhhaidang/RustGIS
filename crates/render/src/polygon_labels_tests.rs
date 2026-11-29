//! A polygon's label trying other places (#3268): its pole of inaccessibility first, then where
//! it goes without the setting.

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Value};
use rustgis_map::{Camera, LabelPlacement};

fn c(x: f64, y: f64) -> Coord {
    Coord::new(x, y)
}

fn ring(points: &[(f64, f64)]) -> Vec<Coord> {
    points.iter().chain(points.first()).map(|&(x, y)| c(x, y)).collect()
}

/// A U open to the north, in degrees: arms and base 0.1 wide. Its label point is in the widest
/// span, the base's, against its south edge; a name fits best half way up the base.
fn u() -> Vec<Vec<Coord>> {
    vec![ring(&[(-0.25, -0.2), (0.25, -0.2), (0.25, 0.2), (0.15, 0.2), (0.15, -0.1), (-0.15, -0.1), (-0.15, 0.2), (-0.25, 0.2)])]
}

fn square(x: f64, y: f64, half: f64) -> Vec<Coord> {
    ring(&[(x - half, y - half), (x + half, y - half), (x + half, y + half), (x - half, y + half)])
}

/// A map with one polygon layer labelled "Lake", trying other places when `on`.
fn map(geometry: Geometry, on: bool) -> (Map, u32) {
    named(geometry, on, "Lake")
}

fn named(geometry: Geometry, on: bool, name: &str) -> (Map, u32) {
    let mut m = Map::new("Map");
    let mut d = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(geometry), vec![Value::Text(name.into())]);
    let id = m.add_dataset(d);
    if let Some(l) = m.layer_mut(id) {
        l.labels.enabled = true;
        l.labels.default.other_positions = on;
    }
    (m, id)
}

fn view_at(lon: f64, lat: f64) -> View {
    let camera = Camera { center: lonlat_to_merc(c(lon, lat)), res: 100.0, bearing: 0.0, pitch: 0.0 };
    View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false }
}

fn view() -> View {
    view_at(0.0, 0.0)
}

fn places(m: &mut Map, v: &View) -> Vec<(f32, f32)> {
    render(m, v).unwrap().labels.into_iter().filter(|l| l.text == "Lake").map(|l| (l.x, l.y)).collect()
}

fn one(m: &mut Map, v: &View) -> (f32, f32) {
    let p = places(m, v);
    assert_eq!(p.len(), 1, "{p:?}");
    p[0]
}

/// The longitude and latitude under a place on the screen.
fn at(v: &View, (x, y): (f32, f32)) -> Coord {
    rustgis_geom::merc_to_lonlat(v.camera.to_map(f64::from(x), f64::from(y), v.width, v.height))
}

/// How far, in degrees, the place is from the nearest edge, negative outside the polygon.
fn depth(rings: &[Vec<Coord>], p: Coord) -> f64 {
    let mut inside = false;
    let mut best = f64::INFINITY;
    for r in rings {
        for w in r.windows(2) {
            let (a, b) = (w[0], w[1]);
            if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
                inside = !inside;
            }
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            best = best.min((p.x - a.x - t * dx).hypot(p.y - a.y - t * dy));
        }
    }
    if inside { best } else { -best }
}

/// A point layer above the polygon with a heavier label centred at `places`, which take them.
fn block(m: &mut Map, v: &View, places: &[(f32, f32)]) {
    let mut d = Dataset::new("blockers", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for &p in places {
        d.push(Some(Geometry::Point(at(v, p))), vec![Value::Text("XX".into())]);
    }
    let id = m.add_dataset(d);
    if let Some(l) = m.layer_mut(id) {
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size: 1.0, ..l.symbol(0) });
        l.labels.enabled = true;
        l.labels.default.placement = LabelPlacement::Center;
        l.labels.default.weight = 10;
    }
}

/// The polygon's label point on the screen.
fn today(v: &View, g: &Geometry) -> (f32, f32) {
    let (x, y) = v.to_screen(lonlat_to_merc(g.label_point().unwrap()));
    (x as f32, y as f32)
}

fn near(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).hypot(a.1 - b.1) < 1.0
}

#[test]
fn off_a_polygons_label_stays_at_its_label_point() {
    let g = Geometry::Polygon(vec![u()]);
    let (mut m, _) = map(g.clone(), false);
    let v = view();
    assert!(near(one(&mut m, &v), today(&v, &g)));
}

#[test]
fn on_it_goes_to_the_point_farthest_from_the_edges() {
    let g = Geometry::Polygon(vec![u()]);
    let (mut m, _) = map(g.clone(), true);
    let v = view();
    let placed = one(&mut m, &v);
    assert!(!near(placed, today(&v, &g)), "{placed:?}");
    // Half way across the base, which is 0.1 tall.
    let d = depth(&u(), at(&v, placed));
    assert!(d > 0.045, "{d}");
}

/// The place is the one the label's shape fits best, not the largest circle's: a wide name stays
/// whole inside a U or an L, whose largest circles sit in a corner.
#[test]
fn a_wide_name_stays_inside_its_polygon() {
    let l = vec![ring(&[(-0.25, -0.2), (0.25, -0.2), (0.25, -0.1), (-0.1, -0.1), (-0.1, 0.2), (-0.25, 0.2)])];
    let name = "Horseshoe Lake";
    // Zoomed out: the arms and base are about as wide as half the name. Turned and tilted too:
    // the shape is fitted where the text is read, upright on the screen.
    for (rings, bearing, pitch) in [u(), l].into_iter().flat_map(|r| [(0.0, 0.0), (90.0, 0.0), (0.0, 30.0)].map(|(b, p)| (r.clone(), b, p)))
    {
        let mut v = view();
        (v.camera.res, v.camera.bearing, v.camera.pitch) = (200.0, bearing, pitch);
        let (mut m, _) = named(Geometry::Polygon(vec![rings.clone()]), true, name);
        let placed = render(&mut m, &v).unwrap().labels;
        let p = placed.iter().find(|l| l.text == name).unwrap();
        let face = text::Face { bold: false, italic: false, serif: false, family: None };
        let (hw, hh) = (text::spaced_block_width(name, p.size, face, 0.0) / 2.0, text::block_height(name, p.size) / 2.0);
        for (dx, dy) in [(-hw, -hh), (hw, -hh), (-hw, hh), (hw, hh)] {
            let corner = at(&v, (p.x + dx, p.y + dy));
            assert!(depth(&rings, corner) > 0.0, "turned {bearing}, tilted {pitch}: {corner:?} of the box at {:?}", (p.x, p.y));
        }
    }
}

#[test]
fn with_its_pole_taken_it_goes_to_its_label_point() {
    let g = Geometry::Polygon(vec![u()]);
    let (mut m, _) = map(g.clone(), true);
    let v = view();
    let pole = one(&mut m, &v);
    block(&mut m, &v, &[pole]);
    assert!(near(one(&mut m, &v), today(&v, &g)));
}

#[test]
fn with_both_taken_it_is_unplaced_once_at_its_pole() {
    let g = Geometry::Polygon(vec![u()]);
    let (mut m, _) = map(g.clone(), true);
    let v = view();
    let pole = one(&mut m, &v);
    block(&mut m, &v, &[pole, today(&v, &g)]);
    m.label_display.show_unplaced = true;
    let r = render(&mut m, &v).unwrap();
    assert!(r.labels.iter().all(|l| l.text != "Lake"));
    let unplaced: Vec<_> = r.unplaced.iter().filter(|l| l.text == "Lake").map(|l| (l.x, l.y)).collect();
    assert_eq!(unplaced.len(), 1);
    assert!(near(unplaced[0], pole), "{unplaced:?} {pole:?}");
}

#[test]
fn a_polygons_pole_keeps_out_of_its_hole() {
    // A ring with its hole off centre.
    let rings = vec![square(0.0, 0.0, 0.2), square(0.05, 0.0, 0.1)];
    let (mut m, _) = map(Geometry::Polygon(vec![rings.clone()]), true);
    let v = view();
    let d = depth(&rings, at(&v, one(&mut m, &v)));
    // The widest bands round the hole are those north and south of it, 0.1 tall.
    assert!(d > 0.045, "in a band, away from the hole: {d}");
}

#[test]
fn a_multipolygons_pole_is_in_the_part_its_label_point_picks() {
    let g = Geometry::Polygon(vec![vec![square(0.33, 0.2, 0.03)], u()]);
    let (mut m, _) = map(g, true);
    let v = view();
    let d = depth(&u(), at(&v, one(&mut m, &v)));
    assert!(d > 0.045, "{d}");
}

#[test]
fn a_polygon_without_area_keeps_its_label_point() {
    let g = Geometry::Polygon(vec![vec![ring(&[(-0.2, 0.0), (0.0, 0.0), (0.2, 0.0)])]]);
    let v = view();
    let off = places(&mut map(g.clone(), false).0, &v);
    assert_eq!(places(&mut map(g, true).0, &v), off);
}

#[test]
fn a_label_moved_by_hand_stays_where_it_was_put() {
    let (mut m, id) = map(Geometry::Polygon(vec![u()]), true);
    let fid = m.layer(id).unwrap().dataset.features.first().unwrap().id;
    m.layer_mut(id).unwrap().labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: fid, at: [0.0, 0.1] }];
    let v = view();
    let placed = at(&v, one(&mut m, &v));
    assert!((placed.x - 0.0).abs() < 2e-3 && (placed.y - 0.1).abs() < 2e-3, "{placed:?}");
}

#[test]
fn a_curved_label_has_no_pole() {
    let g = Geometry::Polygon(vec![u()]);
    let v = view();
    let render_curved = |on: bool| {
        let (mut m, id) = map(g.clone(), on);
        // Along the centre line, or straight where it does not fit: the same either way.
        let l = m.layer_mut(id).unwrap();
        l.labels.default.placement = LabelPlacement::Curved;
        render(&mut m, &v).unwrap().labels.into_iter().map(|l| (l.x, l.y)).collect::<Vec<_>>()
    };
    assert_eq!(render_curved(true), render_curved(false));
}

#[test]
fn a_lock_keeps_the_place_each_polygon_label_took() {
    let g = Geometry::Polygon(vec![u()]);
    for taken in [false, true] {
        let (mut m, _) = map(g.clone(), true);
        let v = view();
        let pole = one(&mut m, &v);
        if taken {
            block(&mut m, &v, &[pole]);
        }
        m.label_display.locked = true;
        let before = at(&v, one(&mut m, &v));
        let kept = m.label_lock.as_ref().unwrap().iter().find(|(_, place)| place.place == u8::from(taken));
        assert!(kept.is_some(), "{:?}", m.label_lock);
        let moved = view_at(0.03, 0.02);
        let after = at(&moved, one(&mut m, &moved));
        assert!((after.x - before.x).abs() < 2e-3 && (after.y - before.y).abs() < 2e-3, "{taken}: {before:?} {after:?}");
    }
}

/// With its pole out of view a label is at its label point, as without the setting, and a lock
/// taken then keeps it there when the pole comes into view.
#[test]
fn a_pole_out_of_view_leaves_the_label_at_its_label_point() {
    let g = Geometry::Polygon(vec![u()]);
    // The pole is above this view; the label point is inside it.
    let low = view_at(0.0, -0.435);
    let (mut m, _) = map(g.clone(), true);
    assert!(near(one(&mut m, &low), today(&low, &g)));
    m.label_display.locked = true;
    assert!(near(one(&mut m, &low), today(&low, &g)));
    let v = view();
    assert!(near(one(&mut m, &v), today(&v, &g)), "locked, it stays");
}

#[test]
fn turned_and_tilted_views_place_the_pole() {
    let g = Geometry::Polygon(vec![u()]);
    for (bearing, pitch) in [(30.0, 0.0), (0.0, 30.0)] {
        let mut v = view();
        (v.camera.bearing, v.camera.pitch) = (bearing, pitch);
        let off = one(&mut map(g.clone(), false).0, &v);
        let on = one(&mut map(g.clone(), true).0, &v);
        assert!(!near(on, off), "turned {bearing}, tilted {pitch}: {on:?}");
    }
}

/// A lock that took the label point (place 1) still finds it in a frame with no pole, as with a
/// vertex behind the globe.
#[test]
fn a_lock_on_the_label_point_holds_without_a_pole() {
    let g = Geometry::Polygon(vec![vec![ring(&[(-0.2, 0.0), (0.0, 0.0), (0.2, 0.0)])]]);
    let (mut m, _) = map(g, true);
    let v = view();
    m.label_display.locked = true;
    let at_lock = one(&mut m, &v);
    for (_, place) in m.label_lock.as_mut().unwrap() {
        place.place = 1;
    }
    assert!(near(one(&mut m, &v), at_lock));
}

/// A lock taken where no place inside can be found (here a polygon with no area; on the globe,
/// one reaching behind it) keeps the label point's map place as the first, so the label doesn't
/// move when a place inside appears.
#[test]
fn a_lock_taken_without_a_pole_keeps_the_label_point() {
    let g = Geometry::Polygon(vec![vec![ring(&[(-0.2, 0.0), (0.0, 0.0), (0.2, 0.0)])]]);
    let (mut m, _) = map(g.clone(), true);
    let v = view();
    m.label_display.locked = true;
    assert!(near(one(&mut m, &v), today(&v, &g)));
    assert!(m.label_lock.as_ref().unwrap().iter().all(|(_, p)| p.place == 0), "{:?}", m.label_lock);
    assert_eq!(m.label_lock_line_anchors.len(), 1);
    assert!(near(one(&mut m, &v), today(&v, &g)));
}

/// Locked with no place inside, a crowded label still shows as unplaced.
#[test]
fn a_crowded_label_locked_without_a_pole_is_unplaced() {
    let g = Geometry::Polygon(vec![vec![ring(&[(-0.2, 0.0), (0.0, 0.0), (0.2, 0.0)])]]);
    let v = view();
    for bearing in [0.0, 90.0] {
        let mut v = v;
        v.camera.bearing = bearing;
        let (mut m, _) = map(g.clone(), true);
        let at_label = one(&mut m, &v);
        block(&mut m, &v, &[at_label]);
        m.label_display.show_unplaced = true;
        m.label_display.locked = true;
        let r = render(&mut m, &v).unwrap();
        assert!(r.labels.iter().all(|l| l.text != "Lake"), "turned {bearing}");
        assert_eq!(r.unplaced.iter().filter(|l| l.text == "Lake").count(), 1, "turned {bearing}");
    }
}

/// A lock keeps the map place a polygon label's pole was at, not the search: along a flat stretch
/// many places are as good, and which one a search finds changes with the view.
#[test]
fn a_locked_polygon_label_stays_at_the_place_it_was_locked() {
    for bearing in [0.0, 90.0] {
        let (mut m, _) = map(Geometry::Polygon(vec![u()]), true);
        let mut v = view();
        v.camera.bearing = bearing;
        m.label_display.locked = true;
        let placed = at(&v, one(&mut m, &v));
        let kept: Vec<Coord> = m.label_lock_line_anchors.values().copied().collect();
        assert_eq!(kept.len(), 1, "turned {bearing}");
        assert!((kept[0].x - placed.x).abs() < 2e-3 && (kept[0].y - placed.y).abs() < 2e-3, "{kept:?} {placed:?}");
        // Another place along the base, as another search might find.
        let other = c(placed.x + 0.05, placed.y);
        m.label_lock_line_anchors.values_mut().for_each(|a| *a = other);
        let mut moved = view_at(0.03, 0.02);
        moved.camera.bearing = bearing;
        let after = at(&moved, one(&mut m, &moved));
        assert!((after.x - other.x).abs() < 2e-3 && (after.y - other.y).abs() < 2e-3, "turned {bearing}: {after:?} {other:?}");
    }
}

/// Locked at its label point, a label's pole isn't searched for again.
#[test]
fn a_lock_at_the_label_point_searches_for_no_pole() {
    let g = Geometry::Polygon(vec![u()]);
    let (mut m, _) = map(g.clone(), true);
    let v = view();
    let pole = one(&mut m, &v);
    block(&mut m, &v, &[pole]);
    m.label_display.locked = true;
    assert!(near(one(&mut m, &v), today(&v, &g)));
    area_labels::SEARCHES.with(|n| n.set(0));
    let moved = view_at(0.03, 0.02);
    assert!(near(one(&mut m, &moved), today(&moved, &g)));
    area_labels::SEARCHES.with(|n| assert_eq!(n.get(), 0));
}

/// Lock doesn't bring in a pole just out of view, whose name would show in part: the label stays
/// where it was.
#[test]
fn locking_leaves_a_label_whose_pole_is_just_out_of_view() {
    let g = Geometry::Polygon(vec![u()]);
    let pole = at(&view(), one(&mut map(g.clone(), true).0, &view()));
    // The pole 3 points above the top of the view.
    let mut v = view();
    v.camera.center.y = lonlat_to_merc(pole).y - 303.0 * v.camera.res;
    let (mut m, _) = map(g.clone(), true);
    assert!(near(one(&mut m, &v), today(&v, &g)));
    m.label_display.locked = true;
    assert!(near(one(&mut m, &v), today(&v, &g)), "as before the lock");
    assert!(near(one(&mut m, &v), today(&v, &g)), "and locked");
}

/// [`view`] zoomed in twice, its bottom edge 12 points under the place `p`.
fn just_under(p: Coord) -> View {
    let mut v = view();
    v.camera.res = 50.0;
    v.camera.center.y = lonlat_to_merc(p).y + 288.0 * v.camera.res;
    v
}

/// A square of 2 by 2 degrees: its label point and its pole are at (0, 0).
fn big() -> Vec<Vec<Coord>> {
    vec![square(0.0, 0.0, 1.0)]
}

/// A view of [`big`]'s east side, its label point well out of view.
fn east() -> View {
    view_at(0.9, 0.0)
}

/// Whether the "Lake" label at `p` has its whole box in view and inside `rings` (#3276).
fn box_in_view_and_polygon(m: &mut Map, v: &View, rings: &[Vec<Coord>]) {
    let placed = render(m, v).unwrap().labels;
    let lake: Vec<_> = placed.iter().filter(|l| l.text == "Lake").collect();
    assert_eq!(lake.len(), 1, "turned {}, tilted {}", v.camera.bearing, v.camera.pitch);
    let p = lake[0];
    let face = text::Face { bold: false, italic: false, serif: false, family: None };
    let (hw, hh) = (text::spaced_block_width("Lake", p.size, face, 0.0) / 2.0, text::block_height("Lake", p.size) / 2.0);
    for (x, y) in [(p.x - hw, p.y - hh), (p.x + hw, p.y - hh), (p.x - hw, p.y + hh), (p.x + hw, p.y + hh)] {
        assert!((0.0..=800.0).contains(&x) && (0.0..=600.0).contains(&y), "out of view: {:?}", (p.x, p.y));
        assert!(depth(rings, at(v, (x, y))) > 0.0, "out of the polygon: {:?}", (p.x, p.y));
    }
}

#[test]
fn with_its_label_point_out_of_view_a_polygon_is_labelled_in_its_visible_part() {
    let (mut m, _) = map(Geometry::Polygon(vec![big()]), true);
    box_in_view_and_polygon(&mut m, &east(), &big());
    // Off, as without the setting: no label.
    assert!(places(&mut map(Geometry::Polygon(vec![big()]), false).0, &east()).is_empty());
}

#[test]
fn a_view_wholly_inside_a_polygon_labels_it_near_its_middle() {
    let rings = vec![square(0.0, 0.0, 2.0)];
    let (mut m, _) = map(Geometry::Polygon(vec![rings]), true);
    let (x, y) = one(&mut m, &view_at(0.5, 0.5));
    assert!((x - 400.0).abs() < 10.0 && (150.0..=450.0).contains(&y), "{:?}", (x, y));
}

#[test]
fn a_visible_parts_label_keeps_out_of_a_hole() {
    let rings = vec![square(0.0, 0.0, 1.0), square(0.82, 0.0, 0.1)];
    let (mut m, _) = map(Geometry::Polygon(vec![rings.clone()]), true);
    box_in_view_and_polygon(&mut m, &view_at(0.8, 0.0), &rings);
}

#[test]
fn a_polygon_out_of_view_is_not_searched() {
    let (mut m, _) = map(Geometry::Polygon(vec![big()]), true);
    area_labels::SEARCHES.with(|n| n.set(0));
    assert!(places(&mut m, &view_at(5.0, 0.0)).is_empty());
    area_labels::SEARCHES.with(|n| assert_eq!(n.get(), 0));
}

#[test]
fn a_sliver_is_labelled_in_its_visible_part_and_no_area_is_not() {
    // Three points of the polygon's east side in view.
    let mut v = view();
    v.camera.center.x = lonlat_to_merc(c(1.0, 0.0)).x + 397.0 * v.camera.res;
    let (mut m, _) = map(Geometry::Polygon(vec![big()]), true);
    // Too thin for the name, which then shows in part, its middle inside the sliver.
    let (x, y) = one(&mut m, &v);
    assert!((0.0..=3.0).contains(&x) && (0.0..=600.0).contains(&y), "{:?}", (x, y));
    let flat = Geometry::Polygon(vec![vec![ring(&[(-1.0, 0.0), (0.0, 0.0), (1.0, 0.0)])]]);
    let (mut m, _) = map(flat, true);
    assert!(places(&mut m, &east()).is_empty());
}

#[test]
fn a_lock_keeps_a_visible_parts_label_where_it_was() {
    let (mut m, _) = map(Geometry::Polygon(vec![big()]), true);
    let v = east();
    m.label_display.locked = true;
    let before = at(&v, one(&mut m, &v));
    let moved = view_at(0.87, 0.03);
    let after = at(&moved, one(&mut m, &moved));
    assert!((after.x - before.x).abs() < 2e-3 && (after.y - before.y).abs() < 2e-3, "{before:?} {after:?}");
}

#[test]
fn a_lock_inside_holds_with_the_label_point_out_of_view() {
    let g = Geometry::Polygon(vec![u()]);
    let (mut m, _) = map(g.clone(), true);
    let v = view();
    m.label_display.locked = true;
    let before = at(&v, one(&mut m, &v));
    let low = just_under(before);
    assert!(today(&low, &g).1 > 640.0, "the label point is out of view, past the cull margin: {:?}", today(&low, &g));
    let after = at(&low, one(&mut m, &low));
    assert!((after.x - before.x).abs() < 2e-3 && (after.y - before.y).abs() < 2e-3, "{before:?} {after:?}");
    // Its place out of view too: no label.
    assert!(places(&mut m, &view_at(0.0, -1.0)).is_empty());
}

#[test]
fn a_lock_on_the_label_point_hides_with_it_out_of_view() {
    let (mut m, _) = map(Geometry::Polygon(vec![u()]), true);
    let v = view();
    let pole = one(&mut m, &v);
    block(&mut m, &v, &[pole]);
    m.label_display.locked = true;
    one(&mut m, &v);
    // The label point, at the south edge, below the view; the pole's place in it.
    let low = just_under(at(&v, pole));
    assert!(today(&low, &Geometry::Polygon(vec![u()])).1 > 640.0);
    assert!(places(&mut m, &low).is_empty());
}

/// A label point just past the view's edge, within the margin features are still drawn in, is out
/// of view too.
#[test]
fn a_label_point_just_past_the_edge_labels_the_visible_part() {
    let mut v = view();
    v.camera.center.x = lonlat_to_merc(c(0.0, 0.0)).x + 410.0 * v.camera.res;
    let (mut m, _) = map(Geometry::Polygon(vec![big()]), true);
    box_in_view_and_polygon(&mut m, &v, &big());
}

#[test]
fn turned_and_tilted_views_label_the_visible_part() {
    for (bearing, pitch) in [(90.0, 0.0), (0.0, 30.0)] {
        let mut v = east();
        (v.camera.bearing, v.camera.pitch) = (bearing, pitch);
        let (mut m, _) = map(Geometry::Polygon(vec![big()]), true);
        box_in_view_and_polygon(&mut m, &v, &big());
    }
}

#[test]
fn a_visible_parts_label_with_its_place_taken_is_left_out() {
    let (mut m, _) = map(Geometry::Polygon(vec![big()]), true);
    let v = east();
    let here = one(&mut m, &v);
    block(&mut m, &v, &[here]);
    m.label_display.show_unplaced = true;
    let r = render(&mut m, &v).unwrap();
    assert!(r.labels.iter().all(|l| l.text != "Lake"));
    let unplaced: Vec<_> = r.unplaced.iter().filter(|l| l.text == "Lake").map(|l| (l.x, l.y)).collect();
    assert_eq!(unplaced.len(), 1);
    assert!(near(unplaced[0], here), "{unplaced:?} {here:?}");
}

/// A callout moved off a crowded place draws its line back to that place, with the label point far
/// out of view or just past the edge, and with Lock on.
#[test]
fn a_visible_parts_callout_points_back_to_its_place() {
    let mut past_edge = view();
    past_edge.camera.center.x = lonlat_to_merc(c(0.0, 0.0)).x + 410.0 * past_edge.camera.res;
    for v in [east(), past_edge] {
        let (mut m, id) = map(Geometry::Polygon(vec![big()]), true);
        m.layer_mut(id).unwrap().labels.default.callout = Some(60.0);
        let here = one(&mut m, &v);
        block(&mut m, &v, &[here]);
        for locked in [false, true] {
            m.label_display.locked = locked;
            // Twice: the frame that takes the lock, then one replaying it.
            for frame in 0..2 {
                let r = render(&mut m, &v).unwrap();
                let l = r.labels.iter().find(|l| l.text == "Lake").unwrap();
                let [ax, ay] = l.collide.callout_anchor.expect("a line back");
                assert!(near((l.x + ax, l.y + ay), here), "locked {locked}, frame {frame}: {:?} {here:?}", (l.x + ax, l.y + ay));
            }
        }
    }
}

#[test]
fn a_curved_label_stays_out_with_its_label_point_out_of_view() {
    let (mut m, id) = map(Geometry::Polygon(vec![big()]), true);
    m.layer_mut(id).unwrap().labels.default.placement = LabelPlacement::Curved;
    assert!(places(&mut m, &east()).is_empty());
}

/// On the globe, a polygon behind it has no part in view to search.
#[test]
fn a_polygon_behind_the_globe_is_not_searched() {
    let (mut m, _) = map(Geometry::Polygon(vec![vec![square(180.0 - 1.0, 0.0, 0.5)]]), true);
    m.projection = rustgis_map::Projection::Globe;
    area_labels::SEARCHES.with(|n| n.set(0));
    assert!(places(&mut m, &view()).is_empty());
    area_labels::SEARCHES.with(|n| assert_eq!(n.get(), 0));
}

/// A polygon far larger than a tilted view reaches behind the camera: the part in view is still
/// found.
#[test]
fn a_tilted_view_labels_a_polygon_reaching_behind_the_camera() {
    let huge = vec![square(0.0, 0.0, 20.0)];
    for pitch in [30.0, 60.0] {
        let mut v = view_at(19.9, 0.0);
        v.camera.pitch = pitch;
        let (mut m, _) = map(Geometry::Polygon(vec![huge.clone()]), true);
        box_in_view_and_polygon(&mut m, &v, &huge);
    }
}
