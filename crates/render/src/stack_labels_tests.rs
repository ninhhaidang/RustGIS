//! A point's label on two lines where it doesn't fit on one (#3779): every place is tried on one
//! line first, then the same places with the text stacked.

use super::*;
use crate::tests::label;
use rustgis_data::{Dataset, Field, FieldType, Value};
use rustgis_map::layout::TextAlign;
use rustgis_map::{Camera, LabelPlacement};

const NAME: &str = "San Marino";
const TWO: &str = "San\nMarino";
/// A [`LabelPlace::fits`] of a place only the label on two lines fits.
const ON_TWO: u8 = 0b10;

fn view() -> View {
    let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 100.0, bearing: 0.0, pitch: 0.0 };
    View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false }
}

/// The longitude and latitude under a place on the screen.
fn at(v: &View, (x, y): (f32, f32)) -> Coord {
    rustgis_geom::merc_to_lonlat(v.camera.to_map(f64::from(x), f64::from(y), v.width, v.height))
}

fn points(m: &mut Map, layer: &str, at: Coord, name: Option<&str>) -> u32 {
    let mut d = Dataset::new(layer, GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Point(at)), vec![name.map_or(Value::Null, |n| Value::Text(n.into()))]);
    m.add_dataset(d)
}

/// A map with one town named `name` at the view's centre, its labels stacking.
fn town(name: &str) -> (Map, u32) {
    let mut m = Map::new("Map");
    let id = points(&mut m, "towns", Coord::new(0.0, 0.0), Some(name));
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.stack = true;
    (m, id)
}

fn class(m: &mut Map, id: u32) -> &mut rustgis_map::symbology::LabelClass {
    &mut m.layer_mut(id).unwrap().labels.default
}

/// A layer, its labels off, with one marker of `size` points at `p` that labels keep off.
fn obstacle(m: &mut Map, p: Coord, size: f32) {
    let id = points(m, "hospitals", p, None);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size, stroke_width: 0.0, ..l.symbol(0) });
    l.labels.enabled = false;
    l.labels.obstacle_weight = 10;
}

/// The town's label, on one line or two.
fn label_of(labels: &[PlacedLabel], name: &str) -> Option<PlacedLabel> {
    labels.iter().find(|l| l.text.replace('\n', " ") == name).cloned()
}

fn placed(m: &mut Map, v: &View, name: &str) -> Option<PlacedLabel> {
    label_of(&render(m, v).unwrap().labels, name)
}

/// The right end of the town's label as it goes on one line with nothing in its way.
fn right_end(m: &Map, v: &View, name: &str) -> (f32, f32) {
    let mut m = m.clone();
    for l in &mut m.layers {
        l.labels.default.stack = false;
    }
    let l = placed(&mut m, v, name).unwrap();
    (l.center_x() + text::label_width(&l) / 2.0 - 3.0, l.y)
}

/// A small marker where only the end of the one-line label reaches.
fn block_the_end(m: &mut Map, v: &View, name: &str) {
    let end = right_end(m, v, name);
    obstacle(m, at(v, end), 4.0);
}

#[test]
fn a_label_that_fits_stays_on_one_line() {
    let (mut m, id) = town(NAME);
    let v = view();
    let stacking = placed(&mut m, &v, NAME).unwrap();
    class(&mut m, id).stack = false;
    assert_eq!(Some(stacking.clone()), placed(&mut m, &v, NAME));
    assert_eq!(stacking.text, NAME);
}

#[test]
fn one_that_does_not_fit_goes_on_two_lines_aligned_as_its_class_says() {
    let (mut m, id) = town(NAME);
    class(&mut m, id).line_align = TextAlign::Center;
    let v = view();
    let one = {
        let mut free = m.clone();
        placed(&mut free, &v, NAME).unwrap()
    };
    block_the_end(&mut m, &v, NAME);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(l.text, TWO);
    assert_eq!(l.line_align, TextAlign::Center);
    // Placed by the box it takes: an automatic point label's centre sits 0.6 of its height up.
    let grown = text::block_height(TWO, l.size) - text::block_height(NAME, one.size);
    assert!((one.y - l.y - 0.6 * grown).abs() < 0.5, "{l:?} {one:?}");
    // Not asked to stack, it is left out as before.
    class(&mut m, id).stack = false;
    assert_eq!(placed(&mut m, &v, NAME), None);
}

#[test]
fn with_nowhere_to_fit_it_is_unplaced_on_one_line() {
    let (mut m, _) = town(NAME);
    let v = view();
    let here = placed(&mut m, &v, NAME).unwrap();
    // (Centred on the label, not on the town: its own point's marker keeps nothing off.)
    obstacle(&mut m, at(&v, (here.x, here.y)), 200.0);
    m.label_display.show_unplaced = true;
    let r = render(&mut m, &v).unwrap();
    assert_eq!(label_of(&r.labels, NAME), None);
    let unplaced = label_of(&r.unplaced, NAME).unwrap();
    assert_eq!((unplaced.text.as_str(), unplaced.x, unplaced.y), (NAME, here.x, here.y));
}

#[test]
fn a_callout_takes_the_text_on_one_line() {
    let (mut m, id) = town(NAME);
    class(&mut m, id).callout = Some(200.0);
    let v = view();
    let here = placed(&mut m, &v, NAME).unwrap();
    obstacle(&mut m, at(&v, (here.x, here.y)), 80.0);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(l.text, NAME);
    assert!(l.collide.callout.is_some());
}

#[test]
fn one_word_and_text_already_on_lines_are_not_stacked() {
    let v = view();
    for (name, wrap) in [("Santiagodelestero", 0), ("Alpha Beta Gamma", 10), ("Alpha Beta\nGamma", 0)] {
        let (mut m, id) = town(name);
        class(&mut m, id).wrap_length = wrap;
        let shown = class(&mut m, id).wrap(name);
        let flat = shown.replace('\n', " ");
        block_the_end(&mut m, &v, &flat);
        let r = render(&mut m, &v).unwrap();
        assert!(r.labels.iter().all(|l| l.text.is_empty() || l.text == shown), "{name}: {:?}", r.labels);
        assert_eq!(label_of(&r.labels, &flat), None, "{name}");
    }
}

#[test]
fn a_label_moved_by_hand_or_shown_over_others_is_not_stacked() {
    let v = view();
    let (mut m, id) = town(NAME);
    let end = right_end(&m, &v, NAME);
    let here = {
        let l = placed(&mut m, &v, NAME).unwrap();
        at(&v, (l.x, l.y))
    };
    obstacle(&mut m, at(&v, end), 4.0);
    let layer = m.layer_mut(id).unwrap();
    let feature = layer.dataset.features.first().unwrap().id;
    layer.labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: feature, at: [here.x, here.y], line: None }];
    assert_eq!(placed(&mut m, &v, NAME).unwrap().text, NAME, "moved by hand");
    class(&mut m, id).moved.clear();
    class(&mut m, id).show_all = true;
    assert_eq!(placed(&mut m, &v, NAME).unwrap().text, NAME, "shown over the others");
}

#[test]
fn a_label_square_to_a_line_is_not_stacked() {
    let v = view();
    let (mut m, id) = town(NAME);
    let mut d = Dataset::new("river", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    let below = |x: f32| at(&v, (x, 306.0));
    d.push(Some(Geometry::Line(vec![vec![below(200.0), below(600.0)]])), vec![Value::Null]);
    m.add_dataset(d);
    let c = class(&mut m, id);
    c.placement = LabelPlacement::Perpendicular;
    c.square_to = Some(rustgis_map::symbology::SquareTo { layer: "river".into(), within: 20.0, side: Default::default() });
    let square = placed(&mut m, &v, NAME).unwrap();
    assert!(square.angle.is_some(), "square to the line: {square:?}");
    // A marker at the end of its text away from its point, which a shorter one would clear.
    let a = square.angle.unwrap();
    let reach = text::label_width(&square) / 2.0 - 3.0;
    let far = if a.sin() > 0.0 { reach } else { -reach };
    obstacle(&mut m, at(&v, (square.center_x() + a.cos() * far, square.y + a.sin() * far)), 4.0);
    let r = render(&mut m, &v).unwrap();
    assert_eq!(label_of(&r.labels, NAME), None, "neither square nor stacked: {:?}", r.labels);
}

/// A guided label that finds its line stays unstacked; one square to a line or along a guide that
/// finds none is placed as usual, and may stack.
#[test]
fn only_a_label_that_finds_its_line_or_guide_is_kept_from_stacking() {
    let v = view();
    let with_line = |y: f32, guided: bool| {
        let (mut m, id) = town(NAME);
        let mut d = Dataset::new("river", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Line(vec![vec![at(&v, (200.0, y)), at(&v, (600.0, y))]])), vec![Value::Null]);
        m.add_dataset(d);
        let c = class(&mut m, id);
        if guided {
            c.guide = Some(rustgis_map::symbology::LabelGuide { layer: "river".into(), field: None });
        } else {
            c.placement = LabelPlacement::Perpendicular;
            c.square_to = Some(rustgis_map::symbology::SquareTo { layer: "river".into(), within: 20.0, side: Default::default() });
        }
        m
    };
    let mut m = with_line(300.0, true);
    let along = placed(&mut m, &v, NAME).unwrap();
    let end = along.glyphs.last().expect("along its guide");
    obstacle(&mut m, at(&v, (along.x + end.dx, along.y + end.dy)), 4.0);
    m.label_display.show_unplaced = true;
    let r = render(&mut m, &v).unwrap();
    assert_eq!(label_of(&r.labels, NAME), None, "neither along its guide nor stacked: {:?}", r.labels);
    let unplaced = label_of(&r.unplaced, NAME).expect("unplaced, not dropped");
    assert_eq!(unplaced.text, NAME);
    assert_eq!((unplaced.x, unplaced.y, &unplaced.glyphs), (along.x, along.y, &along.glyphs), "still along its guide");
    for guided in [true, false] {
        let mut m = with_line(500.0, guided);
        block_the_end(&mut m, &v, NAME);
        assert_eq!(placed(&mut m, &v, NAME).unwrap().text, TWO, "guided: {guided}");
    }
}

#[test]
fn a_locked_stacked_label_comes_back_stacked_where_it_was() {
    let (mut m, _) = town(NAME);
    let v = view();
    block_the_end(&mut m, &v, NAME);
    m.label_display.locked = true;
    let first = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(first.text, TWO);
    assert_eq!(m.label_lock.as_ref().unwrap().iter().map(|(_, w)| w.place).collect::<Vec<_>>(), [1]);
    // The obstacle gone, it stays as locked.
    m.layers.retain(|l| l.name != "hospitals");
    let again = placed(&mut m, &v, NAME).unwrap();
    assert_eq!((again.text.as_str(), again.x, again.y), (TWO, first.x, first.y));
}

#[test]
fn another_place_on_one_line_comes_before_its_own_on_two() {
    let (mut m, id) = town(NAME);
    class(&mut m, id).other_positions = true;
    let v = view();
    block_the_end(&mut m, &v, NAME);
    m.label_display.locked = true;
    assert_eq!(placed(&mut m, &v, NAME).unwrap().text, NAME);
    let won = m.label_lock.as_ref().unwrap().iter().map(|(_, w)| w.place).collect::<Vec<_>>();
    assert!(matches!(won[..], [1..=8]), "{won:?}");
}

/// A lock names a stacked place by its number, and keeps it when the text it has since can't be
/// stacked.
#[test]
fn a_locked_stacked_place_is_kept_when_the_text_no_longer_stacks() {
    for bearing in [0.0, 30.0] {
        let flat = view();
        let v = View { camera: Camera { bearing, ..flat.camera }, ..flat };
        let (mut m, id) = town(NAME);
        class(&mut m, id).other_positions = true;
        let own = placed(&mut m, &v, NAME).unwrap();
        m.label_display.locked = true;
        placed(&mut m, &v, NAME);
        // Its place 9 is its own on two lines; 11 the second place round the point on two.
        for (_, w) in m.label_lock.as_mut().unwrap() {
            w.place = 11;
        }
        let two = placed(&mut m, &v, NAME).unwrap();
        assert_eq!(two.text, TWO);
        assert!((two.x - own.x).abs() > 10.0, "round the point: {two:?} {own:?}");
        let layer = m.layer_mut(id).unwrap();
        layer.dataset.features.set_value(0, 0, Value::Text("Santiago".into()));
        let one = placed(&mut m, &v, "Santiago").unwrap();
        assert!((one.x - own.x).abs() > 10.0, "bearing {bearing}, still round the point: {one:?} {own:?}");
    }
}

#[test]
fn turned_and_tilted_views_stack_alike() {
    for (bearing, pitch) in [(30.0, 0.0), (0.0, 30.0)] {
        let flat = view();
        let v = View { camera: Camera { bearing, pitch, ..flat.camera }, ..flat };
        let (mut m, _) = town(NAME);
        block_the_end(&mut m, &v, NAME);
        assert_eq!(placed(&mut m, &v, NAME).unwrap().text, TWO, "bearing {bearing}, pitch {pitch}");
    }
}

#[test]
fn a_size_by_expression_stacks_at_that_size() {
    let (mut m, id) = town(NAME);
    class(&mut m, id).by.size = Some("20".into());
    let v = view();
    block_the_end(&mut m, &v, NAME);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert_eq!(l.text, TWO);
    assert!((l.size - 20.0).abs() < 0.1, "{}", l.size);
}

/// A stacking point label of weight 5 above its point, with other one-line places at `places`
/// (x and which way each lies).
fn offer(places: &[(f32, LabelPlacement)]) -> Candidate {
    let mut l = label(NAME, 100.0, None, 0.0);
    l.y = 100.0;
    let alternatives = places.iter().map(|&(x, way)| LabelPlace { way: Some(way), ..LabelPlace::from((x, 100.0)) }).collect();
    Candidate {
        alternatives,
        way: Some(LabelPlacement::Center),
        forms: Forms { two: true, smaller: None },
        ..(l, 1.0, (1, 0, 0, 0)).into()
    }
}

fn blocker(x: f32) -> PlacedLabel {
    PlacedLabel { x, y: 100.0, ..label("Blocker", x, None, 0.0) }
}

#[test]
fn every_place_on_one_line_comes_before_any_on_two() {
    let places = [(300.0, LabelPlacement::Center)];
    let run = |taken: &[f32]| {
        let p = place_labels(vec![offer(&places)], taken.iter().map(|&x| blocker(x)).collect(), 400.0, 200.0, false);
        let l = p.labels.get(taken.len()).map(|l| (l.text.clone(), l.x));
        (l, p.keys.first().map(|k| k.1.place))
    };
    assert_eq!(run(&[]), (Some((NAME.into(), 100.0)), Some(0)));
    assert_eq!(run(&[100.0]), (Some((NAME.into(), 300.0)), Some(1)), "another place on one line first");
    // (Blockers clear of the stacked name's reach but not of the one-line one's.)
    let w = text::measure(NAME, 10.0, false);
    let beside = |x: f32| x + w / 2.0 + text::measure("Blocker", 10.0, false) / 2.0 - 4.0;
    assert_eq!(run(&[beside(100.0), beside(300.0)]), (Some((TWO.into(), 100.0)), Some(2)));
    assert_eq!(run(&[100.0, beside(300.0)]), (Some((TWO.into(), 300.0)), Some(3)));
}

/// A label that fits on one line pays nothing for stacking; one that doesn't is measured once,
/// however many places it then tries.
#[test]
fn the_stacked_text_is_made_only_where_no_place_on_one_line_fits() {
    let places = [(300.0, LabelPlacement::Center)];
    let made = |taken: &[f32]| {
        STACKS.with(|n| n.set(0));
        place_labels(vec![offer(&places)], taken.iter().map(|&x| blocker(x)).collect(), 400.0, 200.0, false);
        STACKS.with(std::cell::Cell::get)
    };
    assert_eq!(made(&[]), 0);
    assert_eq!(made(&[100.0]), 0);
    assert_eq!(made(&[100.0, 300.0]), 1);
}

#[test]
fn a_stacked_twin_is_still_a_duplicate() {
    let w = text::measure(NAME, 10.0, false);
    let beside = 100.0 + w / 2.0 + text::measure("Blocker", 10.0, false) / 2.0 - 4.0;
    let one = |key, priority| Candidate {
        priority,
        key,
        remove_duplicates: Some(500.0),
        way: None,
        label: PlacedLabel { x: 300.0, y: 100.0, ..label(NAME, 300.0, None, 0.0) },
        ..offer(&[])
    };
    let stacking = |key, priority| Candidate { priority, key, remove_duplicates: Some(500.0), ..offer(&[]) };
    for (first, second, shown) in
        [(stacking((1, 1, 0, 0), 2.0), one((1, 2, 0, 0), 1.0), TWO), (one((1, 2, 0, 0), 2.0), stacking((1, 1, 0, 0), 1.0), NAME)]
    {
        let p = place_labels(vec![first, second], vec![blocker(beside)], 400.0, 200.0, false);
        assert_eq!(p.labels.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["Blocker", shown]);
    }
}

/// A tilted view that drops places out of sight keeps which way each of the others lies, which is
/// how far its text moves on two lines.
#[test]
fn a_tilted_view_stacks_by_the_place_that_is_left() {
    let c = offer(&[(250.0, LabelPlacement::Right), (300.0, LabelPlacement::Left)]);
    let c = tilt_candidate(c, &|x, y| (x > 200.0).then_some((x, y))).unwrap();
    assert_eq!((c.label.x, c.way), (250.0, Some(LabelPlacement::Right)));
    assert_eq!(c.alternatives.iter().map(|p| p.way).collect::<Vec<_>>(), [Some(LabelPlacement::Left)]);
}

/// With no place for one line in sight, a tilted view sets the label at one only two lines fit.
#[test]
fn a_tilted_view_keeps_a_label_with_only_a_two_line_place_in_sight() {
    let mut c = offer(&[(250.0, LabelPlacement::Center), (350.0, LabelPlacement::Center)]);
    c.alternatives.iter_mut().for_each(|p| p.fits = ON_TWO);
    let c = tilt_candidate(c, &|x, y| (x > 200.0).then_some((x, y))).expect("not dropped");
    let p = place_labels(vec![c.clone()], Vec::new(), 400.0, 200.0, false);
    assert_eq!(p.labels.iter().map(|l| (l.text.as_str(), l.x)).collect::<Vec<_>>(), [(TWO, 250.0)]);
    // The first taken, the next: every one in sight is tried. (Far enough apart for any font.)
    let p = place_labels(vec![c], vec![blocker(250.0)], 400.0, 200.0, false);
    assert_eq!(p.labels.get(1).map(|l| (l.text.as_str(), l.x)), Some((TWO, 350.0)));
}

/// The first place left in sight can't stack (further inside, its two lines wouldn't be): the
/// others still do.
#[test]
fn a_tilted_view_stacks_the_others_when_the_first_left_cannot() {
    let mut c = offer(&[(250.0, LabelPlacement::Center), (350.0, LabelPlacement::Center)]);
    c.alternatives.first_mut().unwrap().way = None;
    let c = tilt_candidate(c, &|x, y| (x > 200.0).then_some((x, y))).unwrap();
    let w = text::measure(NAME, 10.0, false);
    // One place taken whole; at the other, only where the end of its line reaches.
    let beside = 350.0 + w / 2.0 + text::measure("Blocker", 10.0, false) / 2.0 - 4.0;
    let p = place_labels(vec![c], vec![blocker(250.0), blocker(beside)], 600.0, 200.0, false);
    assert_eq!(p.labels.get(2).map(|l| (l.text.as_str(), l.x)), Some((TWO, 350.0)));
}

/// With only two-line places in sight and none free, the label is unplaced, not gone.
#[test]
fn a_tilted_label_with_no_free_two_line_place_is_unplaced() {
    let mut c = offer(&[(250.0, LabelPlacement::Center)]);
    c.alternatives.iter_mut().for_each(|p| p.fits = ON_TWO);
    let c = tilt_candidate(c, &|x, y| (x > 200.0).then_some((x, y))).unwrap();
    let p = place_labels(vec![c], vec![blocker(250.0)], 400.0, 200.0, false);
    assert_eq!(p.labels.len(), 1, "the blocker alone");
    assert_eq!(p.unplaced.iter().map(|l| (l.text.as_str(), l.x)).collect::<Vec<_>>(), [(TWO, 250.0)]);
}

/// Of the bands offering one label, one with a place for one line stands for it over a nearer one
/// that only two lines fit.
#[test]
fn a_band_with_a_place_for_one_line_comes_before_one_with_none() {
    let near = Candidate { fits: ON_TWO, ..offer(&[]) };
    let mut far = offer(&[]);
    far.label.x = 300.0;
    let flat = view();
    let v = View { camera: Camera { pitch: 30.0, ..flat.camera }, ..flat };
    let p = place_tilted_labels(&Map::new("bands"), &v, vec![near.clone(), far], None);
    assert_eq!(p.labels.iter().map(|l| (l.text.as_str(), l.x)).collect::<Vec<_>>(), [(NAME, 300.0)]);
    // With no other, the one that only two fit.
    let p = place_tilted_labels(&Map::new("bands"), &v, vec![near], None);
    assert_eq!(p.labels.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), [TWO]);
}

/// A lock that took a place on one line replays that place and no other: out of view, nothing, not
/// the same place on two lines reaching back in.
#[test]
fn a_locked_place_on_one_line_never_comes_back_on_two() {
    let (mut m, _) = town(NAME);
    let v = view();
    m.label_display.locked = true;
    assert_eq!(placed(&mut m, &v, NAME).unwrap().text, NAME);
    // Panned until the point is just under the view: the label's box on one line is wholly out,
    // a taller one would reach back in.
    for below in 20..40 {
        let center = v.camera.to_map(400.0, 300.0 - f64::from(below) - 300.0, v.width, v.height);
        let panned = View { camera: Camera { center, ..v.camera }, ..v };
        let shown = placed(&mut m.clone(), &panned, NAME);
        assert!(shown.as_ref().is_none_or(|l| l.text == NAME), "{below}: {shown:?}");
    }
}

mod polygons;
mod shrink;
