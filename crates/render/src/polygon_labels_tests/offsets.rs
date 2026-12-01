//! A label class's position and offset on a turned or tilted map (#3508): right and down on the
//! screen at every place a label takes, as on a map north up.

use super::*;

/// 30 points right, 39.9 pixels.
const RIGHT: [f32; 2] = [30.0, 0.0];
const MOVED: (f32, f32) = (39.9, 0.0);
/// North up, then each quarter turn.
const TURNS: [f64; 4] = [0.0, 90.0, 180.0, 270.0];

fn turned(bearing: f64, pitch: f64) -> View {
    let mut v = view();
    (v.camera.bearing, v.camera.pitch) = (bearing, pitch);
    v
}

/// A map with one point in the middle of [`view`], labelled "Lake".
fn point(on: bool) -> (Map, u32) {
    point_at(c(0.0, 0.0), on)
}

/// [`point`] at a longitude and latitude.
fn point_at(p: Coord, on: bool) -> (Map, u32) {
    let mut m = Map::new("Map");
    let mut d = Dataset::new("spots", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Point(p)), vec![Value::Text("Lake".into())]);
    let id = m.add_dataset(d);
    if let Some(l) = m.layer_mut(id) {
        l.labels.enabled = true;
        l.labels.default.other_positions = on;
        // Wide, so a label blocking one place leaves the places beside it.
        l.labels.default.spacing = WIDE;
    }
    (m, id)
}

/// A square 445 points across in [`view`]: room for every place inside, moved or not.
fn big(on: bool) -> (Map, u32) {
    map(Geometry::Polygon(vec![vec![square(0.0, 0.0, 0.2)]]), on)
}

/// How far [`RIGHT`] moves each of the first `count` places a label takes.
fn moves(make: impl Fn() -> (Map, u32), v: &View, count: usize) -> Vec<(f32, f32)> {
    let taken = |offset: [f32; 2]| {
        let (mut m, id) = make();
        m.layer_mut(id).unwrap().labels.default.offset = offset;
        every_place(&mut m, v)
    };
    let (still, moved) = (taken([0.0; 2]), taken(RIGHT));
    assert!(still.len() >= count && moved.len() >= count, "{still:?} {moved:?}");
    still.iter().zip(&moved).take(count).map(|(a, b)| (b.0 - a.0, b.1 - a.1)).collect()
}

fn all_move_right(moves: &[(f32, f32)]) {
    assert!(moves.iter().all(|&m| near(m, MOVED)), "{moves:?}");
}

#[test]
fn a_points_offset_goes_right_on_the_screen() {
    for bearing in TURNS {
        all_move_right(&moves(|| point(false), &turned(bearing, 0.0), 1));
    }
}

#[test]
fn a_points_offset_goes_right_on_a_tilted_map_unshortened() {
    all_move_right(&moves(|| point(false), &turned(0.0, 30.0), 1));
}

#[test]
fn above_is_above_on_the_screen() {
    let v = turned(90.0, 0.0);
    let (mut m, id) = point(false);
    m.layer_mut(id).unwrap().labels.default.placement = LabelPlacement::Above;
    let (x, y) = one(&mut m, &v);
    // The point is in the middle of the view.
    assert!((x - 400.0).abs() < 1.0 && y < 295.0, "{x} {y}");
}

/// A point's own place and the places round it are the same on the screen however the map is
/// turned about it.
#[test]
fn a_turned_points_places_are_those_north_up() {
    let taken = |bearing| every_place(&mut point(true).0, &turned(bearing, 0.0));
    let (north, east) = (taken(0.0), taken(90.0));
    assert!(north.len() == east.len() && north.iter().zip(&east).all(|(&a, &b)| near(a, b)), "{north:?} {east:?}");
}

/// The first place inside, the label point and the places further inside.
#[test]
fn a_polygons_offset_goes_right_at_every_place_inside() {
    all_move_right(&moves(|| big(true), &turned(90.0, 0.0), 6));
}

/// The places round a polygon too small for its name, after the two inside.
#[test]
fn a_polygons_offset_goes_right_at_every_place_round_it() {
    let make = || islet(small(), true);
    all_move_right(&moves(make, &turned(90.0, 0.0), 8));
}

#[test]
fn a_polygons_offset_goes_right_with_other_places_off() {
    for bearing in TURNS {
        all_move_right(&moves(|| big(false), &turned(bearing, 0.0), 1));
    }
}

/// A label square to a line takes its offset along that line's normal, turning with the map as
/// the label does.
#[test]
fn a_perpendicular_labels_offset_still_turns_with_its_line() {
    let place = |offset: [f32; 2]| {
        let (mut m, id) = point(false);
        let mut d = Dataset::new("coast", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![c(-0.02, -1.0), c(-0.02, 1.0)]])), vec![]);
        m.add_dataset(d);
        let l = m.layer_mut(id).unwrap();
        l.labels.default.placement = LabelPlacement::Perpendicular;
        l.labels.default.square_to =
            Some(rustgis_map::SquareTo { layer: "coast".into(), within: 40.0, side: rustgis_map::SquareSide::Away });
        l.labels.default.offset = offset;
        one(&mut m, &turned(90.0, 0.0))
    };
    let (still, moved) = (place([0.0; 2]), place(RIGHT));
    // Across a line running north, which on this map runs across the screen.
    assert!((moved.0 - still.0).abs() < 1.0 && ((moved.1 - still.1).abs() - MOVED.0).abs() < 1.0, "{still:?} {moved:?}");
}

/// A diagonal offset on a map turned half way runs along one axis of the frame the labels are
/// placed in: a point that far outside it still has its label in view.
#[test]
fn a_point_far_out_of_a_turned_view_keeps_its_offset_label() {
    let v = turned(45.0, 0.0);
    let (mut m, id) = point_at(at(&v, (-99.0, -199.0)), false);
    let l = m.layer_mut(id).unwrap();
    l.labels.default.placement = LabelPlacement::Center;
    l.labels.default.offset = [150.0, 150.0];
    let placed = one(&mut m, &v);
    assert!(near(placed, (100.5, 0.5)), "{placed:?}");
}

/// At the far end of a tilted view a point off its side has its label in view as far as its
/// offset reaches on the screen, though that is farther on the ground.
#[test]
fn a_point_off_the_far_side_of_a_tilted_view_keeps_its_offset_label() {
    for pitch in [30.0, 45.0, 60.0] {
        for y in [10.0, 40.0, 80.0] {
            let v = turned(0.0, pitch);
            let (mut m, id) = point_at(at(&v, (-150.0, y)), false);
            let l = m.layer_mut(id).unwrap();
            l.labels.default.placement = LabelPlacement::Center;
            l.labels.default.offset = [150.0, 0.0];
            let p = places(&mut m, &v);
            assert!(p.len() == 1 && near(p[0], (49.5, y)), "tilted {pitch}, {y}: {p:?}");
        }
    }
}
