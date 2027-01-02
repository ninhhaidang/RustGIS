//! A label class's priority field (#4826): which of its own features' labels is placed where they
//! compete, and what it leaves as it was.

use super::*;
use rustgis_data::{Field, FieldType, Value};

const PRIORITY: &str = "\"rank\"";

fn view() -> View {
    let camera = Camera { center: lonlat_to_merc(Coord::new(2.35, 48.85)), res: 5000.0, bearing: 0.0, pitch: 0.0 };
    View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false }
}

/// Adds a layer of points, each with its name, its rank and how far right of the view's centre it
/// is (points), labelled by name, centred on the point.
fn points(m: &mut Map, rows: &[(&str, Value, f64)]) -> u32 {
    let mut d =
        Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("rank", FieldType::Double)]);
    let v = view();
    for (name, rank, dx) in rows {
        let at = rustgis_geom::merc_to_lonlat(Coord::new(v.camera.center.x + dx * v.camera.res, v.camera.center.y));
        d.push(Some(Geometry::Point(at)), vec![Value::Text((*name).into()), rank.clone()]);
    }
    let id = m.add_dataset(d);
    let labels = &mut m.layer_mut(id).unwrap().labels;
    labels.enabled = true;
    (labels.default.field, labels.default.placement) = ("name".into(), LabelPlacement::Center);
    id
}

/// Adds centered square polygons with a name and rank. `half` is measured in view points.
fn polygons(rows: &[(&str, f64, f64)]) -> (Map, u32) {
    let mut m = Map::new("Map");
    let mut d =
        Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text), Field::new("rank", FieldType::Double)]);
    let v = view();
    for (name, rank, half) in rows {
        let corner = |x: f64, y: f64| {
            rustgis_geom::merc_to_lonlat(Coord::new(
                v.camera.center.x + x * *half * v.camera.res,
                v.camera.center.y + y * *half * v.camera.res,
            ))
        };
        let ring = vec![corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0), corner(-1.0, -1.0)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text((*name).into()), Value::Float(*rank)]);
    }
    let id = m.add_dataset(d);
    let labels = &mut m.layer_mut(id).unwrap().labels;
    labels.enabled = true;
    (labels.default.field, labels.default.placement, labels.default.other_positions, labels.default.size) =
        ("name".into(), LabelPlacement::Center, true, 10.0);
    labels.default.clearance = 4.0;
    (m, id)
}

/// A tight square holds either name at its center, but none of the sampled alternatives. A roomy
/// concentric square holds those alternatives too.
fn competing_polygons(small_rank: f64, roomy_rank: f64, roomy_first: bool) -> (Map, u32) {
    let half = ["Small", "Roomy"]
        .into_iter()
        .map(|name| text::measure(name, 10.0, false).max(text::block_height(name, 10.0)))
        .fold(0.0_f32, f32::max);
    let small_half = f64::from(half / 2.0 + 2.0);
    let small = ("Small", small_rank, small_half);
    let roomy = ("Roomy", roomy_rank, small_half * 7.0);
    let rows = if roomy_first { [roomy, small] } else { [small, roomy] };
    polygons(&rows)
}

fn class(m: &mut Map, id: u32) -> &mut rustgis_map::LabelClass {
    &mut m.layer_mut(id).unwrap().labels.default
}

fn shown(m: &mut Map) -> Vec<String> {
    render(m, &view()).unwrap().labels.into_iter().map(|l| l.text).collect()
}

/// Two competing names of one class: the one with the higher value is placed, whatever the rows'
/// order and the length of the names, the lower one when reversed, and one with no number loses to
/// one that has any, reversed or not.
#[test]
fn the_higher_value_wins_whatever_the_row_order_and_the_name() {
    let (long, short) = ("Sao Sebastiao do Rio Preto", "Ipe");
    for (big, small) in [(long, short), (short, long)] {
        for big_first in [true, false] {
            let only = |loser: Value, reversed: bool| {
                let mut rows = vec![(big, Value::Float(9000.0), 0.0), (small, loser, 4.0)];
                if !big_first {
                    rows.reverse();
                }
                let mut m = Map::new("Map");
                let id = points(&mut m, &rows);
                class(&mut m, id).priority = Some(PRIORITY.into());
                class(&mut m, id).priority_reversed = reversed;
                shown(&mut m)
            };
            assert_eq!(only(Value::Float(-3.0), false), [big], "{big} first: {big_first}");
            assert_eq!(only(Value::Float(-3.0), true), [small], "{big} first: {big_first}, reversed");
            assert_eq!(only(Value::Null, false), [big], "{big} first: {big_first}, none");
            assert_eq!(only(Value::Null, true), [big], "{big} first: {big_first}, none, reversed");
        }
    }
}

/// It ranks and nothing more: names with room are all drawn, whatever their values.
#[test]
fn names_that_fit_are_all_drawn() {
    let mut m = Map::new("Map");
    let id = points(&mut m, &[("Ipe", Value::Null, -200.0), ("Oak", Value::Float(-5.0), 0.0), ("Elm", Value::Float(7.0), 200.0)]);
    class(&mut m, id).priority = Some(PRIORITY.into());
    assert_eq!(shown(&mut m), ["Elm", "Oak", "Ipe"]);
}

/// Two layers of equal weight, and two classes of one, each with a priority: the values of one
/// aren't compared with those of the other, so the layer above and the class listed first win as
/// without one; the heavier class does whatever the values.
#[test]
fn values_are_compared_within_a_class_only() {
    let mut m = Map::new("Map");
    let peaks = points(&mut m, &[("Peak", Value::Float(1.0), 0.0)]);
    let towns = points(&mut m, &[("Town", Value::Float(2.0), 4.0)]);
    let before = shown(&mut m);
    assert_eq!(before.len(), 1);
    for (high, low) in [(peaks, towns), (towns, peaks)] {
        class(&mut m, high).priority = Some("\"rank\" * 1e6".into());
        class(&mut m, low).priority = Some(PRIORITY.into());
        assert_eq!(shown(&mut m), before, "the layer above, as without priorities");
    }
    let (lost, name) = if before == ["Peak"] { (towns, "Town") } else { (peaks, "Peak") };
    class(&mut m, lost).weight = 6;
    assert_eq!(shown(&mut m), [name], "the weight first");

    let mut m = Map::new("Map");
    let id = points(&mut m, &[("Peak", Value::Float(1.0), 0.0), ("Town", Value::Float(1e6), 4.0)]);
    let labels = &mut m.layer_mut(id).unwrap().labels;
    labels.default.priority = Some(PRIORITY.into());
    labels.classes = vec![rustgis_map::LabelClass { name: "Peaks".into(), where_: Some("rank < 5".into()), ..labels.default.clone() }];
    labels.default.where_ = Some("rank > 5".into());
    assert_eq!(shown(&mut m), ["Peak"], "the class listed first");
}

/// The priority comes before the bigger polygon, which decides between equal values, and after a
/// label moved by hand.
#[test]
fn the_priority_comes_before_the_area_and_after_a_moved_label() {
    let mut m = Map::new("Map");
    let mut d =
        Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text), Field::new("rank", FieldType::Integer)]);
    let v = view();
    for (name, rank, half) in [("Small", 2, 30.0), ("Wide", 1, 60.0)] {
        let corner = |x: f64, y: f64| {
            rustgis_geom::merc_to_lonlat(Coord::new(
                v.camera.center.x + x * half * v.camera.res,
                v.camera.center.y + y * half * v.camera.res,
            ))
        };
        let ring = vec![corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0), corner(-1.0, -1.0)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(name.into()), Value::Int(rank)]);
    }
    let id = m.add_dataset(d);
    m.layer_mut(id).unwrap().labels.enabled = true;
    class(&mut m, id).field = "name".into();
    assert_eq!(shown(&mut m), ["Wide"], "the bigger one without a priority");
    class(&mut m, id).priority = Some("rank - rank".into());
    assert_eq!(shown(&mut m), ["Wide"], "and between equals");
    class(&mut m, id).priority = Some(PRIORITY.into());
    assert_eq!(shown(&mut m), ["Small"]);
    let wide = m.layer(id).unwrap().dataset.features.row(1).unwrap().id();
    assert!(class(&mut m, id).move_label(wide, Some([2.35, 48.85])));
    assert_eq!(shown(&mut m), ["Wide"], "moved by hand");
}

/// A line that ranks higher has its repeated labels before a lower line's first one, as a heavier
/// class has; without a priority every line's first label comes before any repeat.
#[test]
fn a_lines_repeats_share_its_rank() {
    let place = |ranks: [Rank; 2]| {
        // The river's repeat lands where the brook's only label does.
        let offers = [("River", 100.0, 1, 0), ("River", 400.0, 1, 1), ("Brook", 404.0, 2, 0)].map(|(text, x, fid, i)| {
            let mut c: Candidate = (tests::label(text, x, None, 0.0), 1e12 - i as f64, (1, fid, 0, i)).into();
            c.rank = ranks[fid as usize - 1];
            c
        });
        let mut x: Vec<_> = place_labels(offers, Vec::new(), 800.0, 40.0, false).labels.iter().map(|l| l.text.clone()).collect();
        x.sort();
        x
    };
    assert_eq!(place([Rank::NONE; 2]), ["Brook", "River"]);
    assert_eq!(place([2.0.into(), 1.0.into()]), ["River", "River"]);
    assert_eq!(place([1.0.into(), 2.0.into()]), ["Brook", "River"]);
}

/// Nor does a short name give a line's repeats a place before another line's first label.
#[test]
fn a_short_names_repeats_come_after_every_first_label() {
    let mut m = Map::new("Map");
    let mut d = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    let v = view();
    let line = |y: f64, x0: f64, x1: f64| {
        let at =
            |x: f64| rustgis_geom::merc_to_lonlat(Coord::new(v.camera.center.x + x * v.camera.res, v.camera.center.y + y * v.camera.res));
        Some(Geometry::Line(vec![vec![at(x0), at(x1)]]))
    };
    // A long line whose short name repeats, and a line beside it with room for its longer one.
    d.push(line(0.0, -390.0, 390.0), vec![Value::Text("Ipe".into())]);
    d.push(line(6.0, 60.0, 200.0), vec![Value::Text("Corrego Fundo".into())]);
    let id = m.add_dataset(d);
    m.layer_mut(id).unwrap().labels.enabled = true;
    let c = class(&mut m, id);
    (c.field, c.placement, c.repeat) = ("name".into(), LabelPlacement::Parallel, Some(60.0));
    let shown = shown(&mut m);
    assert!(shown.iter().filter(|n| *n == "Ipe").count() > 2, "it repeats: {shown:?}");
    assert!(shown.iter().any(|n| n == "Corrego Fundo"), "{shown:?}");
}

/// Two competing names of one class that nothing else tells apart: the one with the smaller box is
/// placed, whatever the rows' order. A long name on three lines has a squarer box than a short one on
/// one, but not a smaller one. A priority comes before the box.
#[test]
fn between_equals_the_smaller_box_wins_whatever_the_row_order() {
    for rows in [["Sao Sebastiao Preto", "Vila Rica"], ["Vila Rica", "Sao Sebastiao Preto"]] {
        let mut m = Map::new("Map");
        let ranks = rows.map(|name| if name == "Vila Rica" { 1.0 } else { 2.0 });
        let id = points(&mut m, &[(rows[0], Value::Float(ranks[0]), 0.0), (rows[1], Value::Float(ranks[1]), 4.0)]);
        assert_eq!(shown(&mut m), ["Vila Rica"], "{rows:?}");
        class(&mut m, id).priority = Some(PRIORITY.into());
        assert_eq!(shown(&mut m), ["Sao Sebastiao Preto"], "{rows:?}, by its priority");
        class(&mut m, id).priority = None;
        class(&mut m, id).wrap_length = 9;
        assert_eq!(shown(&mut m), ["Vila Rica"], "{rows:?}, the long name on three lines");
        class(&mut m, id).priority = Some(PRIORITY.into());
        assert_eq!(shown(&mut m), ["Sao\nSebastiao\nPreto"], "{rows:?}, on three lines, by its priority");
    }
}

/// Names sized by an expression go as the rows do: by their boxes, a village's small name would
/// always come before a city's big one.
#[test]
fn names_sized_by_an_expression_keep_the_rows_order() {
    for (rows, first) in [([("Sao Sebastiao", 3.0), ("Ipe", 1.0)], "Sao Sebastiao"), ([("Ipe", 1.0), ("Sao Sebastiao", 3.0)], "Ipe")] {
        let mut m = Map::new("Map");
        let id = points(&mut m, &[(rows[0].0, Value::Float(rows[0].1), 0.0), (rows[1].0, Value::Float(rows[1].1), 4.0)]);
        assert_eq!(shown(&mut m), ["Ipe"], "one size: {rows:?}");
        class(&mut m, id).by.size = Some(format!("{PRIORITY} * 6"));
        assert_eq!(shown(&mut m), [first], "{rows:?}");
    }
}

/// The box is the one of the name as it is placed: one abbreviated to fit its line goes before a
/// name shorter than its whole one.
#[test]
fn the_box_compared_is_the_abbreviations() {
    let v = view();
    let at = |x: f64, y: f64| {
        rustgis_geom::merc_to_lonlat(Coord::new(v.camera.center.x + x * v.camera.res, v.camera.center.y + y * v.camera.res))
    };
    for rows in [["Ribeirao Fundo", "Rio do Fundo"], ["Rio do Fundo", "Ribeirao Fundo"]] {
        let map = |half: f64, apart: f64| {
            let mut m = Map::new("Map");
            let mut d = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
            for (y, name) in [0.0, apart].into_iter().zip(rows) {
                d.push(Some(Geometry::Line(vec![vec![at(-half, y), at(half, y)]])), vec![Value::Text(name.into())]);
            }
            let id = m.add_dataset(d);
            m.layer_mut(id).unwrap().labels.enabled = true;
            let c = class(&mut m, id);
            (c.field, c.placement, c.overrun) = ("name".into(), LabelPlacement::Curved, Some(0.0));
            c.abbreviations = [("Ribeirao".to_owned(), "R.".to_owned())].into();
            (m, id)
        };
        // Lines only the shorter whole name and the abbreviation fit.
        let widths = render(&mut map(150.0, 60.0).0, &v).unwrap().labels.iter().map(|l| f64::from(text::label_width(l))).sum::<f64>();
        let half = widths / 4.0;
        let (mut apart, id) = map(half, 60.0);
        class(&mut apart, id).fit = rustgis_map::symbology::LabelFit::Auto;
        let mut both = shown(&mut apart);
        both.sort();
        assert_eq!(both, ["R. Fundo", "Rio do Fundo"], "with room");
        let (mut m, id) = map(half, 4.0);
        class(&mut m, id).fit = rustgis_map::symbology::LabelFit::Auto;
        assert_eq!(shown(&mut m), ["R. Fundo"], "{rows:?}");
    }
}

/// The box is the one with its line breaks: a name shorter than another on one line can take more
/// room on two.
#[test]
fn the_box_compared_is_the_one_with_its_line_breaks() {
    for rows in [["Sao Sebastiao", "Sebastianopolis"], ["Sebastianopolis", "Sao Sebastiao"]] {
        let mut m = Map::new("Map");
        let id = points(&mut m, &[(rows[0], Value::Null, 0.0), (rows[1], Value::Null, 4.0)]);
        assert_eq!(shown(&mut m), ["Sao Sebastiao"], "{rows:?}");
        class(&mut m, id).wrap_length = 9;
        assert_eq!(shown(&mut m), ["Sebastianopolis"], "{rows:?}, the other on two lines");
    }
}

/// The bigger polygon comes before the smaller box: a big municipality with a long name keeps it
/// beside a small one with a short name.
#[test]
fn the_bigger_polygon_comes_before_the_smaller_box() {
    for big_first in [true, false] {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        let v = view();
        let mut rows = vec![("Presidente Olegario", 60.0), ("Ipe", 30.0)];
        if !big_first {
            rows.reverse();
        }
        for (name, half) in rows {
            let corner = |(x, y): (f64, f64)| {
                let (x, y) = (x * half * v.camera.res, y * half * v.camera.res);
                rustgis_geom::merc_to_lonlat(Coord::new(v.camera.center.x + x, v.camera.center.y + y))
            };
            let ring = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0)].map(corner).to_vec();
            d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(name.into())]);
        }
        let id = m.add_dataset(d);
        m.layer_mut(id).unwrap().labels.enabled = true;
        class(&mut m, id).field = "name".into();
        assert_eq!(shown(&mut m), ["Presidente Olegario"], "big first: {big_first}");
    }
}

/// A polygon with one sampled inside center goes before a larger one with room to move, whatever
/// the feature order, so the latter can take an alternate center and both names fit.
#[test]
fn the_polygon_with_less_room_is_placed_first() {
    for roomy_first in [true, false] {
        let (mut m, _) = competing_polygons(0.0, 0.0, roomy_first);
        let mut names = shown(&mut m);
        names.sort();
        assert_eq!(names, ["Roomy", "Small"], "roomy first: {roomy_first}");
    }
}

/// A class priority is still ahead of room to move, and equal room estimates keep feature order.
#[test]
fn polygon_room_follows_priority_and_keeps_ties_stable() {
    for roomy_first in [true, false] {
        let (mut m, id) = competing_polygons(2.0, 1.0, roomy_first);
        class(&mut m, id).priority = Some(PRIORITY.into());
        assert_eq!(shown(&mut m), ["Small", "Roomy"], "small has higher priority; roomy first: {roomy_first}");

        let (mut m, id) = competing_polygons(1.0, 2.0, roomy_first);
        class(&mut m, id).priority = Some(PRIORITY.into());
        assert_eq!(shown(&mut m), ["Roomy"], "roomy has higher priority; roomy first: {roomy_first}");
    }

    for ranks in [(1.0, 2.0), (2.0, 1.0)] {
        let half = f64::from(text::measure("Same", 10.0, false) / 2.0 + 2.0);
        let rows = [("Same", ranks.0, half), ("Same", ranks.1, half)];
        let (mut m, id) = polygons(&rows);
        let first_id = m.layer(id).unwrap().dataset.features.row(0).unwrap().id();
        let placed = render(&mut m, &view()).unwrap().labels;
        assert_eq!(placed.len(), 1, "identical polygons compete");
        assert_eq!(placed[0].collide.source.map(|(_, feature, _)| feature), Some(first_id), "feature-order tie: {ranks:?}");
    }
}

/// A polygon with room for its name goes before a larger one whose name spills over.
#[test]
fn an_inside_fit_comes_before_a_larger_polygon_without_one() {
    let big = ("Long municipality", 0.0, 26.0);
    let small = ("Oak", 0.0, 16.0);
    for rows in [[big, small], [small, big]] {
        let (mut m, _) = polygons(&rows);
        assert_eq!(shown(&mut m).first().map(String::as_str), Some("Oak"));
    }
}

/// When neither polygon has a sampled inside fit, the larger one keeps the old first place.
#[test]
fn nonfitting_polygons_keep_biggest_first() {
    for big_first in [true, false] {
        let big = ("Long municipality", 0.0, 14.0);
        let small = ("Long municipality", 0.0, 5.0);
        let rows = if big_first { [big, small] } else { [small, big] };
        let big_row = usize::from(!big_first);
        let (mut m, id) = polygons(&rows);
        let big_id = m.layer(id).unwrap().dataset.features.row(big_row).unwrap().id();
        let placed = render(&mut m, &view()).unwrap().labels;
        assert_eq!(placed.first().and_then(|l| l.collide.source).map(|(_, feature, _)| feature), Some(big_id), "big first: {big_first}");
    }
}

/// Boxes are compared in a class only: the layer above wins with the longer name.
#[test]
fn a_smaller_box_does_not_pass_the_layer_above() {
    for names in [["Ipe", "Sao Sebastiao"], ["Sao Sebastiao", "Ipe"]] {
        let mut m = Map::new("Map");
        points(&mut m, &[(names[0], Value::Null, 0.0)]);
        points(&mut m, &[(names[1], Value::Null, 4.0)]);
        assert_eq!(shown(&mut m), [names[1]], "the layer above");
    }
}

/// A layer drawn in chunks reads the field its priority names, and a layer whose labels are off
/// doesn't.
#[test]
fn a_layer_read_in_chunks_reads_the_priority_field() {
    let mut m = Map::new("Map");
    let id = points(&mut m, &[("Ipe", Value::Float(1.0), 0.0)]);
    assert_eq!(draw_fields(m.layer(id).unwrap()), Some(vec![0]));
    class(&mut m, id).priority = Some(PRIORITY.into());
    assert_eq!(draw_fields(m.layer(id).unwrap()), Some(vec![0, 1]));
    m.layer_mut(id).unwrap().labels.enabled = false;
    assert_eq!(draw_fields(m.layer(id).unwrap()), Some(Vec::new()));
}
