//! A polygon's label on two lines where it fits nowhere on one: the same places, in the same
//! order, as on one line.

use super::*;

/// A map with one square polygon named `name`, `half` degrees from the view's centre to each
/// side, its labels stacking.
fn area(name: &str, half: f64) -> (Map, u32) {
    let mut m = Map::new("Map");
    let mut d = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring = [(-half, -half), (half, -half), (half, half), (-half, half), (-half, -half)].map(|(x, y)| Coord::new(x, y)).to_vec();
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(name.into())]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.stack = true;
    (m, id)
}

/// Wider than its name on screen, in [`view`].
const WIDE_AREA: f64 = 0.2;
/// Narrower than its name.
const SMALL_AREA: f64 = 0.01;

/// Puts a marker at the end of the label each time it is placed on one line, until it isn't.
fn block_until_not_on_one_line(m: &mut Map, v: &View) -> Option<PlacedLabel> {
    for _ in 0..40 {
        let l = placed(m, v, NAME)?;
        if l.text != NAME {
            return Some(l);
        }
        let end = (l.center_x() + text::label_width(&l) / 2.0 - 3.0, l.y);
        obstacle(m, at(v, end), 4.0);
    }
    panic!("still on one line");
}

#[test]
fn a_polygons_label_that_does_not_fit_goes_on_two_lines_where_it_was() {
    let v = view();
    let (mut m, id) = area(NAME, WIDE_AREA);
    let one = {
        let mut free = m.clone();
        placed(&mut free, &v, NAME).unwrap()
    };
    assert_eq!(one.text, NAME, "it fits: one line");
    block_the_end(&mut m, &v, NAME);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(l.text, TWO);
    assert!((l.center_x() - one.center_x()).abs() < 0.5 && (l.y - one.y).abs() < 0.5, "{l:?} {one:?}");
    class(&mut m, id).stack = false;
    assert_eq!(placed(&mut m, &v, NAME), None, "not asked to stack, left out as before");
}

#[test]
fn a_polygons_label_set_above_keeps_its_bottom_edge_on_two_lines() {
    let v = view();
    let (mut m, id) = area(NAME, WIDE_AREA);
    class(&mut m, id).placement = LabelPlacement::Above;
    let one = {
        let mut free = m.clone();
        placed(&mut free, &v, NAME).unwrap()
    };
    block_the_end(&mut m, &v, NAME);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(l.text, TWO);
    let grown = text::block_height(TWO, l.size) - text::block_height(NAME, one.size);
    assert!((one.y - l.y - grown / 2.0).abs() < 0.5, "{l:?} {one:?}");
}

#[test]
fn a_polygon_tries_every_place_on_one_line_before_two() {
    let v = view();
    let (mut m, id) = area(NAME, WIDE_AREA);
    class(&mut m, id).other_positions = true;
    block_the_end(&mut m, &v, NAME);
    assert_eq!(placed(&mut m, &v, NAME).unwrap().text, NAME, "another place on one line first");
    let two = block_until_not_on_one_line(&mut m, &v).expect("then on two");
    assert_eq!(two.text, TWO);
}

/// The square's box on the screen.
fn box_of(v: &View, half: f64) -> (f32, f32, f32, f32) {
    let (l, t) = v.to_screen(lonlat_to_merc(Coord::new(-half, half)));
    let (r, b) = v.to_screen(lonlat_to_merc(Coord::new(half, -half)));
    (l as f32, t as f32, r as f32, b as f32)
}

/// A small polygon with its own two places taken, its label going round it.
fn islet_taken() -> (Map, u32) {
    let (mut m, id) = area(NAME, SMALL_AREA);
    class(&mut m, id).other_positions = true;
    obstacle(&mut m, Coord::new(0.0, 0.0), 6.0);
    (m, id)
}

#[test]
fn round_a_small_polygon_the_stacked_label_goes_off_the_same_side() {
    let v = view();
    let (mut m, _) = islet_taken();
    let first = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(first.text, NAME, "round it on one line first");
    let two = block_until_not_on_one_line(&mut m, &v).expect("round it on two");
    assert_eq!(two.text, TWO);
    let (l, t, r, b) = box_of(&v, SMALL_AREA);
    let (w, h) = (text::label_width(&two), text::block_height(&two.text, two.size));
    let (x, y) = (two.center_x(), two.y);
    assert!(x - w / 2.0 >= r || x + w / 2.0 <= l || y - h / 2.0 >= b || y + h / 2.0 <= t, "clear of the polygon: {two:?}");
}

#[test]
fn a_polygons_locked_stacked_label_comes_back_stacked_where_it_was() {
    let v = view();
    let plain = || {
        let (mut m, _) = area(NAME, WIDE_AREA);
        block_the_end(&mut m, &v, NAME);
        m
    };
    let trying = || {
        let (mut m, id) = area(NAME, WIDE_AREA);
        class(&mut m, id).other_positions = true;
        block_until_not_on_one_line(&mut m, &v).unwrap();
        m
    };
    let round = || {
        let (mut m, _) = islet_taken();
        block_until_not_on_one_line(&mut m, &v).unwrap();
        m
    };
    for (case, mut m) in [("own place", plain()), ("inside", trying()), ("round", round())] {
        m.label_display.locked = true;
        let first = placed(&mut m, &v, NAME).unwrap();
        assert_eq!(first.text, TWO, "{case}");
        m.layers.retain(|l| l.name != "hospitals");
        let again = placed(&mut m, &v, NAME).unwrap();
        assert_eq!(again.text, TWO, "{case}");
        assert!((again.x - first.x).abs() < 0.5 && (again.y - first.y).abs() < 0.5, "{case}: {again:?} {first:?}");
    }
}

#[test]
fn a_polygon_locked_on_one_line_stays_on_one_line() {
    let v = view();
    let (mut m, id) = area(NAME, WIDE_AREA);
    class(&mut m, id).other_positions = true;
    block_the_end(&mut m, &v, NAME);
    m.label_display.locked = true;
    let first = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(first.text, NAME);
    m.layers.retain(|l| l.name != "hospitals");
    let again = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(again.text, NAME);
    assert!((again.x - first.x).abs() < 0.5 && (again.y - first.y).abs() < 0.5, "{again:?} {first:?}");
}

#[test]
fn turned_and_tilted_views_stack_a_polygons_label() {
    for (bearing, pitch) in [(30.0, 0.0), (0.0, 30.0)] {
        let flat = view();
        let v = View { camera: Camera { bearing, pitch, ..flat.camera }, ..flat };
        let (mut m, _) = area(NAME, WIDE_AREA);
        block_the_end(&mut m, &v, NAME);
        assert_eq!(placed(&mut m, &v, NAME).unwrap().text, TWO, "bearing {bearing}, pitch {pitch}");
    }
}

#[test]
fn a_polygons_label_turned_by_expression_moved_or_shown_over_others_is_not_stacked() {
    let v = view();
    let (mut m, id) = area(NAME, WIDE_AREA);
    block_the_end(&mut m, &v, NAME);
    class(&mut m, id).by.angle = Some("30".into());
    let r = render(&mut m, &v).unwrap();
    assert!(r.labels.iter().all(|l| l.text != TWO), "turned: {:?}", r.labels);
    class(&mut m, id).by.angle = None;
    class(&mut m, id).show_all = true;
    assert_eq!(placed(&mut m, &v, NAME).unwrap().text, NAME, "shown over the others");
    class(&mut m, id).show_all = false;
    let layer = m.layer_mut(id).unwrap();
    let feature = layer.dataset.features.first().unwrap().id;
    layer.labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: feature, at: [0.0, 0.0] }];
    assert_eq!(placed(&mut m, &v, NAME).unwrap().text, NAME, "moved by hand");
}

#[test]
fn a_polygons_curved_label_and_a_lines_label_are_not_stacked() {
    let v = view();
    // A long thin one, its name curved along its centre line.
    let (mut m, id) = area(NAME, WIDE_AREA);
    let ring = [(-0.3, -0.02), (0.3, -0.02), (0.3, 0.02), (-0.3, 0.02), (-0.3, -0.02)].map(|(x, y)| Coord::new(x, y)).to_vec();
    m.layer_mut(id).unwrap().dataset.features.set_geometry(0, Some(Geometry::Polygon(vec![vec![ring]])));
    class(&mut m, id).placement = LabelPlacement::Curved;
    let curved = placed(&mut m, &v, NAME).unwrap();
    let end = curved.glyphs.last().expect("curved along its centre line");
    obstacle(&mut m, at(&v, (curved.x + end.dx, curved.y + end.dy)), 4.0);
    let r = render(&mut m, &v).unwrap();
    assert!(r.labels.iter().all(|l| l.text != TWO), "{:?}", r.labels);
    let mut m = Map::new("Map");
    let mut d = Dataset::new("river", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Line(vec![vec![at(&v, (200.0, 300.0)), at(&v, (600.0, 300.0))]])), vec![Value::Text(NAME.into())]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.stack = true;
    let here = placed(&mut m, &v, NAME).unwrap();
    obstacle(&mut m, at(&v, (here.x, here.y)), 6.0);
    let r = render(&mut m, &v).unwrap();
    assert!(r.labels.iter().all(|l| l.text != TWO), "{:?}", r.labels);
}

/// [`view`] at `res` metres a pixel.
fn zoomed(res: f64) -> View {
    let v = view();
    View { camera: Camera { res, ..v.camera }, ..v }
}

/// A long thin polygon, its name curved along its centre line where that has room for it.
fn ribbon() -> (Map, u32) {
    let (mut m, id) = area(NAME, WIDE_AREA);
    let ring = [(-0.3, -0.02), (0.3, -0.02), (0.3, 0.02), (-0.3, 0.02), (-0.3, -0.02)].map(|(x, y)| Coord::new(x, y)).to_vec();
    m.layer_mut(id).unwrap().dataset.features.set_geometry(0, Some(Geometry::Polygon(vec![vec![ring]])));
    class(&mut m, id).placement = LabelPlacement::Curved;
    (m, id)
}

#[test]
fn a_curved_label_that_finds_no_course_stacks_and_stays_labelled_when_it_finds_one() {
    let far = zoomed(1500.0);
    let (mut m, _) = ribbon();
    assert!(placed(&mut m, &far, NAME).unwrap().glyphs.is_empty(), "no room along it from here");
    block_the_end(&mut m, &far, NAME);
    m.label_display.locked = true;
    assert_eq!(placed(&mut m, &far, NAME).unwrap().text, TWO);
    m.layers.retain(|l| l.name != "hospitals");
    let near = placed(&mut m, &view(), NAME).expect("on its course, not dropped");
    assert!(!near.glyphs.is_empty() && near.text == NAME, "{near:?}");
}

/// A lock taken on two lines holds its place when the label stops stacking: on one line there.
#[test]
fn a_locked_stacked_polygon_label_turned_by_an_expression_afterwards_stays_where_it_was() {
    let v = view();
    for others in [false, true] {
        let (mut m, id) = area(NAME, WIDE_AREA);
        class(&mut m, id).other_positions = others;
        block_until_not_on_one_line(&mut m, &v).unwrap();
        m.label_display.locked = true;
        let two = placed(&mut m, &v, NAME).unwrap();
        m.layers.retain(|l| l.name != "hospitals");
        class(&mut m, id).by.angle = Some("30".into());
        let one = placed(&mut m, &v, NAME).expect("not dropped");
        assert_eq!(one.text, NAME, "others {others}");
        assert!((one.center_x() - two.center_x()).abs() < 1.0 && (one.y - two.y).abs() < 1.0, "{one:?} {two:?}");
    }
}

/// A lock's number on two lines names the same place at another zoom, further inside and round.
#[test]
fn a_locked_stacked_place_further_inside_or_round_is_the_same_at_another_zoom() {
    let v = view();
    for (half, from) in [(WIDE_AREA, 28), (SMALL_AREA, 44)] {
        let (mut m, id) = area(NAME, half);
        class(&mut m, id).other_positions = true;
        // A number on two lines past the first two places: further inside (28 to 43), round (44 to 51).
        m.label_display.locked = true;
        let mut tried = None;
        for _ in 0..40 {
            m.label_lock = None;
            let l = placed(&mut m, &v, NAME).expect("a place left");
            let won = m.label_lock.as_ref().unwrap()[0].1.place;
            if won >= from {
                tried = Some(l);
                break;
            }
            let end = (l.center_x() + text::label_width(&l) / 2.0 - 3.0, l.y);
            obstacle(&mut m, at(&v, end), 4.0);
        }
        let first = tried.expect("reached it");
        assert_eq!(first.text, TWO);
        m.layers.retain(|l| l.name != "hospitals");
        let spot = at(&v, (first.center_x(), first.y));
        let near = zoomed(90.0);
        let again = placed(&mut m, &near, NAME).expect("still there");
        assert_eq!(again.text, TWO, "from {from}");
        let (x, y) = near.to_screen(lonlat_to_merc(spot));
        assert!((again.center_x() - x as f32).abs() < 6.0 && (again.y - y as f32).abs() < 6.0, "from {from}: {again:?} {x} {y}");
    }
}

/// A long strip with room round its middle line for one line of text but not two: further along it
/// a label is tried on one line only.
#[test]
fn further_inside_a_label_stacks_only_where_both_lines_stay_inside() {
    let v = view();
    let (mut m, id) = area(NAME, WIDE_AREA);
    let ring = [(-0.3, -0.011), (0.3, -0.011), (0.3, 0.011), (-0.3, 0.011), (-0.3, -0.011)].map(|(x, y)| Coord::new(x, y)).to_vec();
    m.layer_mut(id).unwrap().dataset.features.set_geometry(0, Some(Geometry::Polygon(vec![vec![ring]])));
    class(&mut m, id).other_positions = true;
    let (mut further, mut stacked) = (0, Vec::new());
    for _ in 0..40 {
        let Some(l) = placed(&mut m, &v, NAME) else { break };
        if l.text == TWO {
            stacked.push((l.center_x(), l.y));
        } else if (l.center_x() - 400.0).abs() > 40.0 {
            further += 1;
        }
        let end = (l.center_x() + text::label_width(&l) / 2.0 - 3.0, l.y);
        obstacle(&mut m, at(&v, end), 4.0);
    }
    assert!(further > 0, "tried further along on one line");
    assert!(stacked.iter().all(|&(x, _)| (x - 400.0).abs() <= 40.0), "{stacked:?}");
}

/// The two-line containment test costs a copy of the rings: it is built once, and only for a label
/// whose text breaks and has a place further inside in view on two lines.
#[test]
fn the_two_line_containment_test_is_built_only_where_a_place_can_stack() {
    let v = view();
    // A square its name fits, with the places a text box away outside it.
    let built = |name: &str, half: f64, stack: bool| {
        let (mut m, id) = area(name, half);
        class(&mut m, id).other_positions = true;
        class(&mut m, id).stack = stack;
        area_labels::HELD.with(|n| n.set(0));
        placed(&mut m, &v, name).unwrap();
        area_labels::HELD.with(std::cell::Cell::get)
    };
    assert_eq!((built(NAME, 0.036, false), built(NAME, 0.036, true)), (1, 2));
    assert_eq!(built("Santiago", 0.036, true), 1, "a word doesn't break");
    assert_eq!(built(NAME, WIDE_AREA, true), 2, "once, however many places");
}

/// A lock's numbers on two lines count on these.
#[test]
fn a_stacking_polygons_slots_match_the_places_round_a_box() {
    assert_eq!(LabelPlacement::Center.alternatives().count(), ROUND_PLACES);
}

/// A lock's number on two lines, one past those on one, brings a polygon that may stack back to its
/// own place; any other number it has no place for leaves it out, as it does every polygon.
#[test]
fn a_polygon_with_a_lock_it_has_no_place_for_is_left_out() {
    let v = view();
    for (stack, place, shown) in [(false, 1, false), (true, 1, true), (false, 5, false), (true, 5, false)] {
        let (mut m, id) = area(NAME, WIDE_AREA);
        class(&mut m, id).stack = stack;
        m.label_display.locked = true;
        placed(&mut m, &v, NAME).unwrap();
        for (_, w) in m.label_lock.as_mut().unwrap() {
            w.place = place;
        }
        assert_eq!(placed(&mut m, &v, NAME).is_some(), shown, "stack {stack}, place {place}");
    }
}

/// A place further inside where the name on one line would cross the view's edge, but on two
/// lines is whole in view and inside: tried on two only, and locked there.
#[test]
fn further_inside_a_place_only_two_lines_fit_is_tried_on_two() {
    let v = view();
    let (mut m, id) = area(NAME, WIDE_AREA);
    class(&mut m, id).other_positions = true;
    let one = {
        let mut free = m.clone();
        placed(&mut free, &v, NAME).unwrap()
    };
    let mut broken = one.clone();
    broken.text = TWO.into();
    let (w1, w2) = (text::label_width(&one), text::label_width(&broken));
    // The column a text box left of the first place: its centre between half of each width.
    let column = (w1 + w2) / 4.0;
    let first = column + w1 + 2.0 * class(&mut m, id).clearance;
    let middle = at(&v, (first, 300.0)).x;
    let ring = [(-0.2, -0.2), (0.2, -0.2), (0.2, 0.2), (-0.2, 0.2), (-0.2, -0.2)].map(|(x, y)| Coord::new(x + middle, y)).to_vec();
    m.layer_mut(id).unwrap().dataset.features.set_geometry(0, Some(Geometry::Polygon(vec![vec![ring]])));
    let mut there = None;
    for _ in 0..60 {
        let Some(l) = placed(&mut m, &v, NAME) else { break };
        if (l.center_x() - column).abs() < 1.0 {
            assert_eq!(l.text, TWO, "one line would cross the edge there");
            there = Some(l);
            break;
        }
        obstacle(&mut m, at(&v, (l.center_x(), l.y)), 4.0);
    }
    let there = there.expect("tried there on two lines");
    m.label_display.locked = true;
    let locked = placed(&mut m, &v, NAME).unwrap();
    m.layers.retain(|l| l.name != "hospitals");
    let again = placed(&mut m, &v, NAME).unwrap();
    for l in [locked, again] {
        assert_eq!((l.text.as_str(), l.x, l.y), (TWO, there.x, there.y));
    }
}

/// Round a small polygon by the view's edge, a place whose centre on one line is past the edge but
/// on two lines is in view is tried on two.
#[test]
fn round_a_polygon_a_place_in_view_only_on_two_lines_is_tried_on_two() {
    let v = view();
    let (mut m, id) = area(NAME, SMALL_AREA);
    class(&mut m, id).other_positions = true;
    let one = {
        let mut free = m.clone();
        placed(&mut free, &v, NAME).unwrap()
    };
    let mut broken = one.clone();
    broken.text = TWO.into();
    let (w1, w2) = (text::label_width(&one), text::label_width(&broken));
    let (left, _, right, _) = box_of(&v, SMALL_AREA);
    let half = (right - left) / 2.0;
    // Left of the box, its centre lies half its width and the gap (2 points) past the edge.
    let edge = 2.0 + (w1 + w2) / 4.0;
    let middle = at(&v, (edge + half, 300.0)).x;
    let s = SMALL_AREA;
    let ring = [(-s, -s), (s, -s), (s, s), (-s, s), (-s, -s)].map(|(x, y)| Coord::new(x + middle, y)).to_vec();
    m.layer_mut(id).unwrap().dataset.features.set_geometry(0, Some(Geometry::Polygon(vec![vec![ring]])));
    let column = edge - 2.0 - w2 / 2.0;
    let mut there = false;
    for _ in 0..40 {
        let Some(l) = placed(&mut m, &v, NAME) else { break };
        if (l.center_x() - column).abs() < 1.0 {
            assert_eq!(l.text, TWO, "one line's centre is past the edge there");
            there = true;
            break;
        }
        obstacle(&mut m, at(&v, (l.center_x(), l.y)), 4.0);
    }
    assert!(there, "tried left of the box on two lines");
}

/// A minimum size a file holds for a polygon layer (the command refuses it) leaves its labels as they
/// were: polygons don't shrink in this part (#3898).
#[test]
fn a_polygons_label_is_not_shrunk() {
    let v = view();
    for stack in [false, true] {
        let (mut m, id) = area(NAME, WIDE_AREA);
        class(&mut m, id).stack = stack;
        class(&mut m, id).size = 12.0;
        block_the_end(&mut m, &v, NAME);
        let without = placed(&mut m, &v, NAME);
        class(&mut m, id).min_size = Some(6.0);
        assert_eq!(placed(&mut m, &v, NAME), without, "stack {stack}");
        assert!(without.is_none_or(|l| (l.size - 12.0).abs() < 0.01));
    }
}
