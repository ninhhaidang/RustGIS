//! A polygon's label on two lines: where only that is whole inside it (#4855), and where it fits
//! nowhere on one, at the same places, in the same order, as on one line.

use super::*;

/// A map with one square polygon named `name`, `half` degrees from the view's centre to each
/// side, its labels stacking.
fn area(name: &str, half: f64) -> (Map, u32) {
    rect(name, half, half)
}

/// The same, `half_x` degrees from the view's centre to each side and `half_y` to the top and bottom.
fn rect(name: &str, half_x: f64, half_y: f64) -> (Map, u32) {
    let mut m = Map::new("Map");
    let mut d = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring = [(-half_x, -half_y), (half_x, -half_y), (half_x, half_y), (-half_x, half_y), (-half_x, -half_y)]
        .map(|(x, y)| Coord::new(x, y))
        .to_vec();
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

/// Half the side of a square, in degrees, whose name fits whole inside on two lines, not on one.
fn only_on_two(v: &View) -> f64 {
    let (mut m, _) = area(NAME, WIDE_AREA);
    let one = placed(&mut m, v, NAME).unwrap();
    let width = |text: &str| f64::from(text::label_width(&PlacedLabel { text: text.into(), ..one.clone() }));
    assert!(width(TWO) * 1.3 < width(NAME));
    (width(TWO) + width(NAME)) / 4.0 * v.camera.res / 111_319.49
}

/// The name as drawn, on its lines.
fn lines(m: &mut Map, v: &View) -> String {
    placed(m, v, NAME).unwrap().text
}

/// Alone in a polygon it doesn't fit on one line, with no label in its way, the name goes on two
/// (#4855): with other places tried and without, and in a tilted view. A polygon long enough on the
/// screen of a turned view keeps it on one.
#[test]
fn a_name_whole_inside_its_polygon_only_on_two_lines_goes_on_two() {
    let half = only_on_two(&view());
    for tries in [false, true] {
        for (bearing, pitch, text) in [(0.0, 0.0, TWO), (90.0, 0.0, NAME), (0.0, 20.0, TWO)] {
            let (mut m, id) = rect(NAME, half, WIDE_AREA);
            class(&mut m, id).other_positions = tries;
            let mut v = view();
            (v.camera.bearing, v.camera.pitch) = (bearing, pitch);
            assert_eq!(lines(&mut m, &v), text, "tries {tries}, turned {bearing}, tilted {pitch}");
            class(&mut m, id).stack = false;
            assert_eq!(lines(&mut m, &v), NAME, "off: past its sides");
        }
    }
}

/// Where the name is judged is where it is drawn: above its label point where its class puts it
/// there, and at the size a reference scale gives it.
#[test]
fn a_name_is_judged_at_its_place_and_size() {
    let v = view();
    for larger in [1.0_f32, 2.0] {
        let half = only_on_two(&v) * f64::from(larger);
        let height = {
            let (mut m, _) = area(NAME, WIDE_AREA);
            let size = placed(&mut m, &v, NAME).unwrap().size * larger;
            f64::from(text::block_height(TWO, size)) * v.camera.res / 111_319.49
        };
        for (placement, text) in [(LabelPlacement::Center, TWO), (LabelPlacement::Above, NAME)] {
            let (mut m, id) = rect(NAME, half, height * 0.75);
            let l = m.layer_mut(id).unwrap();
            l.labels.default.placement = placement;
            // (The view's scale, at 96 points an inch, is 1:377,953.)
            l.reference_scale = Some(377_953.0 * f64::from(larger));
            assert_eq!(lines(&mut m, &v), text, "{placement:?}, {larger} times as big");
        }
        let (mut m, id) = rect(NAME, half, height * 1.5);
        let l = m.layer_mut(id).unwrap();
        (l.labels.default.placement, l.reference_scale) = (LabelPlacement::Above, Some(377_953.0 * f64::from(larger)));
        assert_eq!(lines(&mut m, &v), TWO, "with room above, {larger} times as big");
    }
}

/// A text that doesn't break, of one word or on lines already, stays where it is without `stack`,
/// and its boxes aren't judged; nor are those of a point's label, or of a locked one.
#[test]
fn a_text_that_does_not_break_stays_where_it_was() {
    let v = view();
    let boxes = |m: &mut Map| {
        area_labels::BOXED.with(|n| n.set(0));
        let l = render(m, &v).unwrap().labels.into_iter().find(|l| !l.text.is_empty()).unwrap();
        (area_labels::BOXED.with(std::cell::Cell::get), l)
    };
    for name in ["Santiago", TWO] {
        let (mut m, id) = area(name, WIDE_AREA);
        class(&mut m, id).other_positions = true;
        let (judged, stacking) = boxes(&mut m);
        class(&mut m, id).stack = false;
        assert_eq!((judged, stacking), (0, boxes(&mut m).1), "{name}");
    }
    assert_eq!(boxes(&mut town(NAME).0).0, 0, "a point's");
    let (mut m, _) = area(NAME, WIDE_AREA);
    assert!(boxes(&mut m).0 > 0);
    m.label_display.locked = true;
    boxes(&mut m);
    assert_eq!(boxes(&mut m).0, 0, "locked");
}

/// Both lines are kept inside, out of holes and notches, and a name that isn't whole inside on two
/// lines either is placed as without the test: on one line, where it was.
#[test]
fn a_name_whole_inside_on_no_lines_stays_as_it_was() {
    let v = view();
    let half = only_on_two(&v);
    let put = |rings: &[&[(f64, f64)]], stack: bool| {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        let ring = |p: &&[(f64, f64)]| p.iter().chain(p.first()).map(|&(x, y)| Coord::new(x * half, y * half)).collect();
        d.push(Some(Geometry::Polygon(vec![rings.iter().map(ring).collect()])), vec![Value::Text(NAME.into())]);
        let id = m.add_dataset(d);
        m.layer_mut(id).unwrap().labels.enabled = true;
        let c = class(&mut m, id);
        (c.field, c.stack) = ("name".into(), stack);
        placed(&mut m, &v, NAME).unwrap()
    };
    let square: &[_] = &[(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    assert_eq!(put(&[square], true).text, TWO);
    // A hole, and a notch, over the end of the second line alone.
    let hole: &[_] = &[(0.5, -0.2), (0.6, -0.2), (0.6, -0.1), (0.5, -0.1)];
    let notched: &[_] = &[(-1.0, -1.0), (1.0, -1.0), (1.0, -0.2), (0.5, -0.15), (1.0, -0.1), (1.0, 1.0), (-1.0, 1.0)];
    let narrow: &[_] = &[(-0.3, -1.0), (0.3, -1.0), (0.3, 1.0), (-0.3, 1.0)];
    for rings in [&[square, hole][..], &[notched], &[narrow]] {
        let stacked = put(rings, true);
        assert_eq!((stacked.text.as_str(), &stacked), (NAME, &put(rings, false)), "{rings:?}");
    }
}

/// A name whole inside on one line stays on one, also where its first place is taken and one
/// further inside is free.
#[test]
fn a_name_whole_inside_on_one_line_stays_on_one() {
    let v = view();
    let (mut m, id) = area(NAME, WIDE_AREA);
    class(&mut m, id).other_positions = true;
    let first = placed(&mut m, &v, NAME).unwrap();
    obstacle(&mut m, at(&v, (first.center_x(), first.y)), 4.0);
    let next = placed(&mut m, &v, NAME).unwrap();
    assert!(next.text == NAME && (next.y - first.y).abs() > 1.0, "{next:?} {first:?}");
}

/// A lock keeps the two lines at another zoom too, where one would fit.
#[test]
fn a_lock_keeps_a_name_on_two_lines_inside() {
    let v = view();
    for tries in [false, true] {
        let (mut m, id) = area(NAME, only_on_two(&v));
        class(&mut m, id).other_positions = tries;
        m.label_display.locked = true;
        assert_eq!(lines(&mut m, &v), TWO);
        let mut near = v;
        near.camera.res /= 4.0;
        assert_eq!(lines(&mut m, &near), TWO, "locked, tries {tries}");
        m.label_display.locked = false;
        assert_eq!(lines(&mut m, &near), NAME, "unlocked, tries {tries}");
    }
}

/// Moving the map a little keeps each name, well in view, on the lines it has.
#[test]
fn moving_the_map_keeps_a_names_lines() {
    let half = only_on_two(&view());
    for (tries, half, text) in [(false, half, TWO), (true, half, TWO), (true, WIDE_AREA, NAME)] {
        let (mut m, id) = area(NAME, half);
        class(&mut m, id).other_positions = tries;
        for step in 0..40 {
            let mut v = view();
            v.camera.center.x += f64::from(step) * 0.37 * v.camera.res;
            v.camera.center.y -= f64::from(step) * 0.61 * v.camera.res;
            assert_eq!(lines(&mut m, &v), text, "step {step}, tries {tries}");
        }
    }
}

/// On a layer large enough to have a display copy, the frames after the first, which read that and
/// not the exact outlines, break the same names as the first, however little room there is round a
/// name; so does one with a feature selected. No outline is read of a polygon smaller than its name.
#[test]
fn later_frames_break_the_same_names_as_the_first() {
    const SIDES: usize = 6_000;
    let v = view();
    let degree = 111_319.49 / v.camera.res;
    let mut d = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for i in 0..40 {
        // From 8 points round the middle, too small for the name either way, to 47.
        let r = (8.0 + f64::from(i)) / degree;
        let (x, y) = ((f64::from(i % 8) - 3.5) * 98.0 / degree, (f64::from(i / 8) - 2.0) * 98.0 / degree);
        let ring = (0..=SIDES).map(|k| {
            let a = (k % SIDES) as f64 / SIDES as f64 * std::f64::consts::TAU;
            Coord::new(x + r * a.cos(), y + r * a.sin())
        });
        d.push(Some(Geometry::Polygon(vec![vec![ring.collect()]])), vec![Value::Text(NAME.into())]);
    }
    let mut m = Map::new("Map");
    let id = m.add_dataset(d);
    let labels = &mut m.layer_mut(id).unwrap().labels;
    (labels.enabled, labels.default.field, labels.default.stack) = (true, "name".into(), true);
    for shift in 0..8 {
        // (The outlines kept start over, with the label points a frame before worked out.)
        m.layer_mut(id).unwrap().touch_geometry();
        let mut v = v;
        v.camera.res *= 1.0 + f64::from(shift) * 0.004;
        let mut frame = || {
            super::PROJECTED_ROWS.set(0);
            area_labels::THINNED.with(|n| n.set(0));
            let labels = render(&mut m, &v).unwrap().labels;
            (super::PROJECTED_ROWS.get(), area_labels::THINNED.with(std::cell::Cell::get), labels)
        };
        let (first, read, labels) = frame();
        assert_eq!((first, labels.len()), (40, 40));
        let two = labels.iter().filter(|l| l.text == TWO).count();
        assert!((1..30).contains(&two), "{two} on two lines");
        assert!((20..38).contains(&read), "{read} outlines read");
        assert_eq!(frame(), (0, read, labels.clone()), "shift {shift}");
        m.layer_mut(id).unwrap().selection = vec![0];
        assert_eq!(render(&mut m, &v).unwrap().labels, labels, "selected, shift {shift}");
        m.layer_mut(id).unwrap().selection.clear();
    }
}

/// The box test itself: a box that just fits is inside, and an edge into it, a hole within it, a
/// corner of the outline in it or a place outside isn't.
#[test]
fn a_box_is_inside_where_no_edge_runs_into_it() {
    use area_labels::box_inside;
    let ring = |p: &[(f32, f32)]| p.to_vec();
    let square = ring(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]);
    let rings = std::slice::from_ref(&square);
    assert!(box_inside(rings, (5.0, 5.0), (10.0, 10.0)), "it just fits");
    assert!(!box_inside(rings, (5.1, 5.0), (10.0, 10.0)));
    assert!(!box_inside(rings, (15.0, 5.0), (2.0, 2.0)), "outside");
    assert!(!box_inside(rings, (5.0, 5.0), (30.0, 30.0)), "round the whole polygon");
    let hole = ring(&[(4.0, 4.0), (6.0, 4.0), (5.0, 6.0)]);
    let holed = [square, hole];
    assert!(!box_inside(&holed, (5.0, 5.0), (8.0, 8.0)), "a hole within it");
    assert!(!box_inside(&holed, (5.0, 4.5), (0.2, 0.2)), "in the hole");
    assert!(box_inside(&holed, (2.0, 5.0), (3.9, 9.0)), "beside it");
    // A slanted edge past a corner of the box: their extents cross, they don't.
    let triangle = [ring(&[(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)])];
    assert!(box_inside(&triangle, (2.5, 2.5), (4.9, 4.9)));
    assert!(!box_inside(&triangle, (2.5, 2.5), (5.1, 5.1)));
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
    layer.labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: feature, at: [0.0, 0.0], line: None }];
    assert_eq!(placed(&mut m, &v, NAME).unwrap().text, NAME, "moved by hand");
}

#[test]
fn a_polygons_curved_label_and_a_lines_label_are_not_stacked() {
    let v = view();
    // A long thin one, its name curved along its centre line.
    let (mut m, id) = area(NAME, WIDE_AREA);
    let ring = [(-0.3, -0.02), (0.3, -0.02), (0.3, 0.02), (-0.3, 0.02), (-0.3, -0.02)].map(|(x, y)| Coord::new(x, y)).to_vec();
    m.layer_mut(id).unwrap().dataset.features.set_geometry(
        0,
        Some(Geometry::Polygon(vec![vec![ring]])),
        &mut rustgis_data::ZmDrops::default(),
    );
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
    m.layer_mut(id).unwrap().dataset.features.set_geometry(
        0,
        Some(Geometry::Polygon(vec![vec![ring]])),
        &mut rustgis_data::ZmDrops::default(),
    );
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
    m.layer_mut(id).unwrap().dataset.features.set_geometry(
        0,
        Some(Geometry::Polygon(vec![vec![ring]])),
        &mut rustgis_data::ZmDrops::default(),
    );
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
    m.layer_mut(id).unwrap().dataset.features.set_geometry(
        0,
        Some(Geometry::Polygon(vec![vec![ring]])),
        &mut rustgis_data::ZmDrops::default(),
    );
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
    m.layer_mut(id).unwrap().dataset.features.set_geometry(
        0,
        Some(Geometry::Polygon(vec![vec![ring]])),
        &mut rustgis_data::ZmDrops::default(),
    );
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

const SIZE: f32 = 12.0;
const LEAST: f32 = 6.0;

/// A wide polygon whose label of `SIZE` shrinks down to `LEAST` (#3898).
fn shrinking_area() -> (Map, u32) {
    let (mut m, id) = area(NAME, WIDE_AREA);
    let c = class(&mut m, id);
    c.stack = false;
    c.size = SIZE;
    c.min_size = Some(LEAST);
    (m, id)
}

#[test]
fn a_polygons_label_that_fits_nowhere_takes_a_smaller_size_where_it_was() {
    let v = view();
    let (mut m, id) = shrinking_area();
    let free = placed(&mut m.clone(), &v, NAME).unwrap();
    assert!((free.size - SIZE).abs() < 0.01, "it fits: its size");
    block_the_end(&mut m, &v, NAME);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(l.text, NAME);
    assert!(l.size < SIZE && l.size >= LEAST, "{}", l.size);
    assert!((l.center_x() - free.center_x()).abs() < 0.5 && (l.y - free.y).abs() < 1.0, "{l:?} {free:?}");
    class(&mut m, id).min_size = None;
    assert_eq!(placed(&mut m, &v, NAME), None, "no minimum: left out as before");
}

/// With stacking too, each size tries one line, then two: where two lines at its size fit, it
/// doesn't shrink.
#[test]
fn a_polygon_that_stacks_tries_two_lines_at_a_size_before_the_next_size_down() {
    let v = view();
    let (mut m, id) = shrinking_area();
    class(&mut m, id).stack = true;
    block_the_end(&mut m, &v, NAME);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert_eq!((l.text.as_str(), l.size), (TWO, SIZE));
}

/// A label shown over the others, or turned by an expression, keeps its size.
#[test]
fn a_polygons_label_shown_over_others_or_turned_is_not_shrunk() {
    let v = view();
    let (mut m, id) = shrinking_area();
    let free = placed(&mut m.clone(), &v, NAME).unwrap();
    // A marker at the end of the label turned 30 degrees, where a label at 8 pt (and not 12) clears it.
    let reach = text::label_width(&free) / 2.0 - 3.0;
    let turn = 30.0_f32.to_radians();
    obstacle(&mut m, at(&v, (free.center_x() + reach * turn.cos(), free.y + reach * turn.sin())), 4.0);
    class(&mut m, id).by.angle = Some("30".into());
    assert_eq!(placed(&mut m, &v, NAME), None, "turned by an expression: left out, not shrunk");
    // Turned, nothing shrinks; upright, the same minimum does: the marker isn't what saves it.
    class(&mut m, id).by.angle = None;
    assert!(placed(&mut m, &v, NAME).is_some(), "upright it fits at its size");
    // Shown over the others: drawn at its size, never tried smaller.
    let (mut m, id) = shrinking_area();
    block_the_end(&mut m, &v, NAME);
    class(&mut m, id).show_all = true;
    let shown = placed(&mut m, &v, NAME).expect("shown over the others");
    assert!((shown.size - SIZE).abs() < 0.01, "{}", shown.size);
}

/// A lock keeps the place and the form a polygon's label took: at its size and place again.
#[test]
fn a_polygons_locked_smaller_label_comes_back_at_its_size_and_place() {
    let v = view();
    for inside in [false, true] {
        let (mut m, id) = shrinking_area();
        class(&mut m, id).other_positions = inside;
        block_the_end(&mut m, &v, NAME);
        m.label_display.locked = true;
        let first = placed(&mut m, &v, NAME).unwrap();
        m.layers.retain(|l| l.name != "hospitals");
        let again = placed(&mut m, &v, NAME).unwrap();
        assert!((again.size - first.size).abs() < 0.01, "inside {inside}: {} {}", again.size, first.size);
        assert!((again.x - first.x).abs() < 0.5 && (again.y - first.y).abs() < 0.5, "inside {inside}: {again:?} {first:?}");
        if !inside {
            assert!(first.size < SIZE, "{}", first.size);
        }
    }
}

/// A lock's number counts the places in each form: a polygon trying other places keeps all of its
/// `STACKING_PLACES` a form, whatever the view, and 208 numbers fit a `u8` for all 8 forms.
#[test]
fn a_lock_names_the_form_a_polygons_label_took() {
    let v = view();
    // Its own place, in the third form (8 pt: 12 down to 6 in three steps).
    for (inside, each) in [(false, 1), (true, usize::from(STACKING_PLACES))] {
        let (mut m, id) = shrinking_area();
        class(&mut m, id).other_positions = inside;
        m.label_display.locked = true;
        placed(&mut m, &v, NAME);
        for (_, w) in m.label_lock.as_mut().unwrap() {
            w.place = u8::try_from(2 * each).unwrap();
        }
        let l = placed(&mut m, &v, NAME).unwrap();
        assert!((l.size - 8.0).abs() < 0.01, "inside {inside}: {}", l.size);
        assert_eq!(l.text, NAME);
    }
    // The last form of a label that stacks too: 2 lines at 6 pt, the most any lock numbers.
    let (mut m, id) = shrinking_area();
    class(&mut m, id).other_positions = true;
    class(&mut m, id).stack = true;
    m.label_display.locked = true;
    placed(&mut m, &v, NAME);
    for (_, w) in m.label_lock.as_mut().unwrap() {
        w.place = u8::try_from(7 * usize::from(STACKING_PLACES)).unwrap();
    }
    let l = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(l.text, TWO);
    assert!((l.size - LEAST).abs() < 0.01, "{}", l.size);
}

/// A square polygon with every place round its middle taken but the two beside it, which 12 pt
/// doesn't fit and 8 pt does; with the distance from the middle to those.
fn only_a_smaller_label_fits_beside_the_middle(v: &View) -> (Map, u32, f32) {
    let px = |p: f32| f64::from(p) * v.camera.res / 111_319.49;
    let (free, id) = shrinking_area();
    let own = placed(&mut free.clone(), v, NAME).unwrap();
    let (w, h) = (text::label_width(&own), text::block_height(NAME, own.size));
    let clearance = free.layer(id).unwrap().labels.default.clearance;
    let (across, down) = (w + 2.0 * clearance, h + 2.0 * clearance);
    // Where a circle round the box of the label at 8 pt, and not at 10, fits beside the middle.
    let at8 = text::measure(NAME, 8.0, false);
    let half = across + at8 / std::f32::consts::SQRT_2 + 3.0;
    let (mut m, id) = rect(NAME, px(half), px(half));
    let c = class(&mut m, id);
    (c.stack, c.size, c.min_size, c.other_positions) = (false, SIZE, Some(LEAST), true);
    let middle = (v.width as f32 / 2.0, v.height as f32 / 2.0);
    // The middle, above and below it, and the corners: all taken.
    let taken = [(0.0, 0.0), (0.0, -down), (0.0, down), (0.0, -2.0 * down), (0.0, 2.0 * down)]
        .into_iter()
        .chain([-across, across].into_iter().flat_map(|x| [(x, -down), (x, down)]));
    for (dx, dy) in taken {
        obstacle(&mut m, at(v, (middle.0 + dx, middle.1 + dy)), 4.0);
    }
    (m, id, across)
}

/// A place further inside a polygon that only a smaller size fits is tried at that size, not before.
#[test]
fn a_place_further_inside_that_only_a_smaller_size_fits_is_tried_at_that_size() {
    let v = view();
    let (mut m, id, across) = only_a_smaller_label_fits_beside_the_middle(&v);
    let l = placed(&mut m, &v, NAME).expect("beside the middle at a smaller size");
    assert!(l.size < SIZE && l.size >= 8.0 - 0.01, "{}", l.size);
    assert!((l.center_x() - v.width as f32 / 2.0).abs() > across * 0.8, "beside the middle: {l:?}");
    class(&mut m, id).min_size = None;
    assert_eq!(placed(&mut m, &v, NAME), None, "without a minimum, left out");
}

/// A lock taken there names a place past the first two in a later form (a number of 52 or more) and
/// brings the label back at that place and size, at another zoom too.
#[test]
fn a_lock_keeps_a_smaller_label_at_a_place_further_inside() {
    let v = view();
    let (mut m, _, _) = only_a_smaller_label_fits_beside_the_middle(&v);
    m.label_display.locked = true;
    let first = placed(&mut m, &v, NAME).expect("beside the middle at a smaller size");
    assert!(first.size < SIZE);
    assert!(m.label_lock.as_ref().unwrap().iter().all(|(_, w)| usize::from(w.place) >= 2 * usize::from(STACKING_PLACES)));
    m.layers.retain(|l| l.name != "hospitals");
    let again = placed(&mut m, &v, NAME).expect("locked");
    assert!((again.size - first.size).abs() < 0.01, "{} {}", again.size, first.size);
    assert!((again.x - first.x).abs() < 0.5 && (again.y - first.y).abs() < 0.5, "{again:?} {first:?}");
}

/// A lock that took a smaller size, once an expression turns the label: it keeps its place, as built,
/// and isn't dropped.
#[test]
fn a_locked_smaller_polygon_label_turned_by_an_expression_afterwards_keeps_its_place() {
    let v = view();
    for others in [false, true] {
        let (mut m, id) = shrinking_area();
        class(&mut m, id).other_positions = others;
        m.label_display.locked = true;
        let own = placed(&mut m, &v, NAME).unwrap();
        let each = if others { usize::from(STACKING_PLACES) } else { 1 };
        for (_, w) in m.label_lock.as_mut().unwrap() {
            w.place = u8::try_from(2 * each).unwrap();
        }
        assert!((placed(&mut m.clone(), &v, NAME).unwrap().size - 8.0).abs() < 0.01, "others {others}: its form");
        class(&mut m, id).by.angle = Some("30".into());
        let l = placed(&mut m, &v, NAME).expect("not dropped");
        assert_eq!(l.text, NAME, "others {others}");
        assert!((l.center_x() - own.center_x()).abs() < 1.0 && (l.y - own.y).abs() < 1.0, "others {others}: {l:?} {own:?}");
    }
}

#[test]
fn turned_and_tilted_views_shrink_a_polygons_label() {
    for (bearing, pitch) in [(30.0, 0.0), (0.0, 30.0)] {
        let flat = view();
        let v = View { camera: Camera { bearing, pitch, ..flat.camera }, ..flat };
        let (mut m, _) = shrinking_area();
        block_the_end(&mut m, &v, NAME);
        let l = placed(&mut m, &v, NAME).unwrap_or_else(|| panic!("bearing {bearing}, pitch {pitch}: left out"));
        assert!(l.size < SIZE && l.size >= LEAST, "bearing {bearing}, pitch {pitch}: {}", l.size);
    }
}
