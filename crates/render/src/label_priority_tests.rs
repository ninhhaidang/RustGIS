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
