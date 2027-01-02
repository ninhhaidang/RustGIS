//! `map.suggestScaleRanges` and `map.setScaleRanges`: the scale each layer is drawn from, worked out
//! from its features, and many ranges set at once (#6287).

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use rustgis_geom::Coord;

/// Metres in a degree of latitude.
const DEGREE: f64 = 111_195.0;

fn at(x: f64, y: f64) -> Coord {
    Coord::new(x / DEGREE, y / DEGREE)
}

fn square(x: f64, y: f64, side: f64) -> Geometry {
    Geometry::Polygon(vec![vec![vec![at(x, y), at(x + side, y), at(x + side, y + side), at(x, y + side), at(x, y)]]])
}

fn layer(name: &str, kind: GeometryType, shapes: impl IntoIterator<Item = Geometry>) -> Dataset {
    let mut ds = Dataset::new(name, kind, vec![Field::new("n", FieldType::Integer)]);
    for (i, g) in shapes.into_iter().enumerate() {
        ds.push(Some(g), vec![Cell::Int(i as i64)]);
    }
    ds
}

/// `n` by `n` places `step` metres apart.
fn grid(n: usize, step: f64) -> impl Iterator<Item = (f64, f64)> {
    (0..n * n).map(move |i| ((i % n) as f64 * step, (i / n) as f64 * step))
}

/// A town of 20,000 small buildings (13 m, 40 m apart) in a country 2,000 km across.
fn country() -> Session {
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(layer("outline", GeometryType::Polygon, [square(-1_000_000.0, -1_000_000.0, 2_000_000.0)]));
    s.map_mut().add_dataset(layer("buildings", GeometryType::Polygon, grid(142, 40.0).take(20_000).map(|(x, y)| square(x, y, 13.0))));
    s
}

fn suggest(s: &mut Session, p: Value) -> Vec<Value> {
    s.run("map.suggestScaleRanges", &p).unwrap()["layers"].as_array().unwrap().clone()
}

fn one(s: &mut Session, name: &str) -> Value {
    suggest(s, json!({"layers": name})).remove(0)
}

#[test]
fn small_buildings_get_a_range_and_the_outline_none() {
    let mut s = country();
    let rows = suggest(&mut s, json!({}));
    let of = |name: &str| rows.iter().find(|r| r["layer"] == name).unwrap();
    let buildings = of("buildings");
    // 13 m is two pixels of 0.28 mm at 1:23,214.
    assert_eq!((&buildings["status"], &buildings["suggested"]), (&json!("suggested"), &json!(10_000.0)), "{buildings}");
    assert_eq!(buildings["reason"], "past 1:23,200 a typical one is 13 m across, which is under 2 pixels");
    assert_eq!((&buildings["features"], &buildings["measured"]), (&json!(20_000), &json!(20_000)));
    let outline = of("outline");
    assert_eq!((&outline["status"], &outline["suggested"]), (&json!("always"), &json!(null)), "{outline}");
}

#[test]
fn the_same_town_alone_needs_no_range() {
    // With nothing larger on the map, the whole town is in the window at about 1:25,000.
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(layer("sheds", GeometryType::Polygon, grid(30, 40.0).map(|(x, y)| square(x, y, 13.0))));
    assert_eq!(one(&mut s, "sheds")["status"], "always");
}

#[test]
fn a_range_set_by_hand_is_kept_until_it_is_asked_to_be_replaced() {
    let mut s = country();
    s.run("layer.scaleRange", &json!({"layer": "buildings", "min": 5000})).unwrap();
    let kept = one(&mut s, "buildings");
    assert_eq!((&kept["status"], &kept["suggested"], &kept["min"]), (&json!("kept"), &json!(null), &json!(5000.0)));
    let again = suggest(&mut s, json!({"layers": ["buildings"], "replace": true})).remove(0);
    assert_eq!((&again["status"], &again["suggested"]), (&json!("suggested"), &json!(10_000.0)));
    // A layer drawn only from further out would never be drawn with it.
    s.run("layer.scaleRange", &json!({"layer": "buildings", "max": 50_000})).unwrap();
    let never = suggest(&mut s, json!({"layers": ["buildings"], "replace": true})).remove(0);
    assert_eq!((&never["status"], &never["suggested"]), (&json!("unknown"), &json!(null)));
    assert!(never["reason"].as_str().unwrap().ends_with(", but it isn't drawn when zoomed in past 1:50,000 (in beyond)"), "{never}");
    // Nor would one that ends where the range begins, but for that one scale.
    s.run("layer.scaleRange", &json!({"layer": "buildings", "max": 10_000})).unwrap();
    assert_eq!(suggest(&mut s, json!({"layers": ["buildings"], "replace": true}))[0]["status"], "unknown");
}

#[test]
fn dense_points_and_streets_stop_before_sparse_ones() {
    let mut s = country();
    let points = |step: f64| grid(100, step).map(|(x, y)| Geometry::Point(at(x, y)));
    // Each street is a feature from one crossing to the next.
    let blocks = |step: f64| {
        grid(100, step)
            .flat_map(move |(x, y)| [vec![at(x, y), at(x + step, y)], vec![at(x, y), at(x, y + step)]].map(|l| Geometry::Line(vec![l])))
    };
    for (name, kind, shapes) in [
        ("addresses", GeometryType::Point, points(25.0).collect::<Vec<_>>()),
        ("wells", GeometryType::Point, points(5_000.0).collect()),
        ("streets", GeometryType::Polyline, blocks(120.0).collect()),
        ("highways", GeometryType::Polyline, blocks(1_000.0).collect()),
    ] {
        s.map_mut().add_dataset(layer(name, kind, shapes));
    }
    let scale = |s: &mut Session, name: &str| one(s, name)["suggested"].as_f64().unwrap_or(f64::INFINITY);
    let (addresses, wells) = (scale(&mut s, "addresses"), scale(&mut s, "wells"));
    let (local, main) = (scale(&mut s, "streets"), scale(&mut s, "highways"));
    assert_eq!((addresses, local, main), (5_000.0, 25_000.0, 250_000.0));
    assert!(wells >= 1_000_000.0, "{wells}");
}

#[test]
fn a_layer_measured_from_every_nth_feature_gets_the_same_range_and_says_so() {
    let mut s = country();
    let points = |n: usize| grid(n, 25.0).map(|(x, y)| Geometry::Point(at(x, y)));
    s.map_mut().add_dataset(layer("all", GeometryType::Point, points(100)));
    s.map_mut().add_dataset(layer("nth", GeometryType::Point, points(250)));
    let (all, nth) = (one(&mut s, "all"), one(&mut s, "nth"));
    assert_eq!((&all["suggested"], &nth["suggested"]), (&json!(5_000.0), &json!(5_000.0)), "{nth}");
    assert_eq!((&nth["features"], &nth["measured"]), (&json!(62_500), &json!(31_250)));
    assert!(nth["reason"].as_str().unwrap().contains("; measured from 31250 of its 62500 features"), "{nth}");
    assert!(!all["reason"].as_str().unwrap().contains("measured from"), "{all}");
}

#[test]
fn many_large_features_are_not_called_few() {
    let mut s = country();
    let provinces = grid(20, 100_000.0).map(|(x, y)| square(x, y, 100_000.0));
    s.map_mut().add_dataset(layer("provinces", GeometryType::Polygon, provinces));
    let row = one(&mut s, "provinces");
    assert_eq!(row["status"], "always", "{row}");
    assert_eq!(row["reason"], "its features can be told apart with the whole map in the window");
    assert!(one(&mut s, "outline")["reason"].as_str().unwrap().starts_with("there are too few features"));
}

#[test]
fn streets_in_one_feature_are_as_dense_as_one_each() {
    let mut s = country();
    let blocks: Vec<Vec<Coord>> =
        grid(100, 120.0).flat_map(|(x, y)| [vec![at(x, y), at(x + 120.0, y)], vec![at(x, y), at(x, y + 120.0)]]).collect();
    s.map_mut().add_dataset(layer("apart", GeometryType::Polyline, blocks.iter().map(|b| Geometry::Line(vec![b.clone()]))));
    s.map_mut().add_dataset(layer("few", GeometryType::Polyline, [Geometry::Line(blocks.iter().take(100).cloned().collect())]));
    s.map_mut().add_dataset(layer("together", GeometryType::Polyline, [Geometry::Line(blocks)]));
    let (apart, together) = (one(&mut s, "apart"), one(&mut s, "together"));
    assert_eq!((&apart["suggested"], &together["suggested"]), (&json!(25_000.0), &json!(25_000.0)), "{together}");
    assert_eq!(one(&mut s, "few")["status"], "always");
}

#[test]
fn a_feature_of_many_points_is_as_dense_as_its_points() {
    let mut s = country();
    let trees: Vec<Coord> = grid(100, 25.0).map(|(x, y)| at(x, y)).collect();
    s.map_mut().add_dataset(layer("apart", GeometryType::Point, trees.iter().map(|p| Geometry::Point(*p))));
    s.map_mut().add_dataset(layer("together", GeometryType::Point, [Geometry::MultiPoint(trees)]));
    let (apart, together) = (one(&mut s, "apart"), one(&mut s, "together"));
    assert_eq!((&apart["suggested"], &together["suggested"]), (&json!(5_000.0), &json!(5_000.0)), "{together}");
    assert_eq!((&together["features"], &together["measured"]), (&json!(1), &json!(1)));
}

#[test]
fn a_few_far_away_features_do_not_thin_the_crowd() {
    let mut s = country();
    let far = (0..20).map(|i| (500_000.0 + i as f64 * 9_000.0, 700_000.0));
    let places = grid(100, 25.0).chain(far).map(|(x, y)| Geometry::Point(at(x, y)));
    s.map_mut().add_dataset(layer("spread", GeometryType::Point, places));
    assert_eq!(one(&mut s, "spread")["suggested"], 5_000.0);
}

#[test]
fn only_the_features_drawn_are_measured() {
    let mut s = country();
    s.run("layer.definitionQuery", &json!({"layer": "buildings", "where": "n < 200"})).unwrap();
    let few = one(&mut s, "buildings");
    // Two hundred buildings aren't a crowd at any scale.
    assert_eq!((&few["measured"], &few["status"]), (&json!(200), &json!("always")), "{few}");
}

#[test]
fn a_layer_with_nothing_to_measure_says_why() {
    let mut s = country();
    s.map_mut().add_dataset(layer("empty", GeometryType::Point, []));
    let empty = one(&mut s, "empty");
    assert_eq!((&empty["status"], &empty["reason"]), (&json!("unknown"), &json!("it has no features")));
    let mut ds = Dataset::new("no shapes", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    ds.push(None, vec![Cell::Int(1)]);
    s.map_mut().add_dataset(ds);
    s.map_mut().add_dataset(Dataset::new("table", GeometryType::None, vec![Field::new("n", FieldType::Integer)]));
    let table = one(&mut s, "table");
    assert_eq!((&table["status"], &table["reason"]), (&json!("unknown"), &json!("it is a table: it has nothing to draw")));
    let bare = one(&mut s, "no shapes");
    assert_eq!((&bare["status"], &bare["reason"]), (&json!("unknown"), &json!("none of its features that are drawn has a shape")));
}

#[test]
fn a_layer_too_dense_for_the_closest_scale_gets_none() {
    let mut s = country();
    s.map_mut().add_dataset(layer("tiles", GeometryType::Polygon, grid(20, 1.0).map(|(x, y)| square(x, y, 0.3))));
    let row = one(&mut s, "tiles");
    assert_eq!((&row["status"], &row["suggested"]), (&json!("unknown"), &Value::Null), "{row}");
    assert_eq!(
        row["reason"],
        "past 1:536 a typical one is 0.3 m across, which is under 2 pixels, and 1:1,000 is the closest scale suggested"
    );
}

#[test]
fn what_was_not_counted_is_said() {
    let mut s = country();
    let points = grid(150, 25.0).map(|(x, y)| at(x, y)).collect();
    s.map_mut().add_dataset(layer("many", GeometryType::Point, [Geometry::MultiPoint(points)]));
    let row = one(&mut s, "many");
    // They are spread over all of it, so it is as dense as it was.
    assert_eq!(row["suggested"], 5_000.0, "{row}");
    assert!(row["reason"].as_str().unwrap().ends_with("; its crowding was measured from 11250 of the 22500 places"), "{row}");
    let street = |(x, y): (f64, f64)| Geometry::Line(vec![vec![at(x, y), at(x + 120.0, y)]]);
    let long = (0..5).map(|i| Geometry::Line(vec![vec![at(0.0, i as f64 * 9_000.0), at(1_000_000.0, i as f64 * 9_000.0)]]));
    s.map_mut().add_dataset(layer("spread", GeometryType::Polyline, grid(100, 120.0).map(street).chain(long)));
    let row = one(&mut s, "spread");
    // None of the places is left out here, only a part of the lines.
    let reason = row["reason"].as_str().unwrap();
    assert!(!reason.contains("places"), "{row}");
    assert!(reason.ends_with("; 5 of the 10005 line segments were counted in 1,000 pieces longer than a cell"), "{row}");
    let (_, length) = reason.split_once("; ").unwrap();
    let (out, rest) = length.split_once(" km of the 6200 km of line was not counted, as it runs through more than 2,000 cells").unwrap();
    // The five make 5,000 cells, and the streets fill some of the 2,000.
    assert!((3_000.0..3_600.0).contains(&out.parse::<f64>().unwrap()), "{row}");
    assert!(rest.starts_with("; 5 of the "), "{row}");
    assert!(!one(&mut s, "buildings")["reason"].as_str().unwrap().contains(';'));
}

#[test]
fn places_in_too_many_cells_are_counted_apart_from_lines() {
    let mut s = country();
    // A town, and a row of places far apart on each of its four sides, each in a cell of its own.
    let spread = |town: usize, far: usize| {
        // One side after the other, so every second place is of each of them.
        let far = (0..4).flat_map(move |side| {
            (1..=far).map(move |i| {
                let d = i as f64 * 2_000.0;
                [(-d, 1_700.0), (3_400.0 + d, 1_700.0), (1_700.0, -d), (1_700.0, 3_400.0 + d)][side]
            })
        });
        grid(town, 25.0).chain(far).map(|(x, y)| at(x, y)).collect::<Vec<Coord>>()
    };
    let points = spread(135, 390).into_iter().map(Geometry::Point);
    s.map_mut().add_dataset(layer("spread", GeometryType::Point, points));
    let out = |row: &Value, before: &str, after: &str| {
        let note = row["reason"].as_str().unwrap().split_once(before).unwrap_or_else(|| panic!("{row}")).1;
        note.strip_suffix(after).unwrap().parse::<usize>().unwrap()
    };
    let row = one(&mut s, "spread");
    let left_out = out(&row, "; ", " of the 19785 places were not counted, as they are in more than 2,000 cells");
    assert!((1..400).contains(&left_out), "{row}");
    // Past the most places kept, the count is of those that were.
    s.map_mut().add_dataset(layer("many", GeometryType::Point, [Geometry::MultiPoint(spread(192, 770))]));
    let row = one(&mut s, "many");
    let left_out = out(
        &row,
        "; its crowding was measured from 19972 of the 39944 places; ",
        " of the 19972 sampled places were not counted, as they are in more than 2,000 cells",
    );
    assert!((1..2_000).contains(&left_out), "{row}");
}

#[test]
fn line_left_out_of_every_nth_feature_is_of_the_sampled_line() {
    let mut s = country();
    let street = |(x, y): (f64, f64)| Geometry::Line(vec![vec![at(x, y), at(x + 120.0, y)]]);
    // Of 62,500 every second one is measured, so also half of the ten long ones.
    let long = (0..10).map(|i| Geometry::Line(vec![vec![at(0.0, i as f64 * 9_000.0), at(1_000_000.0, i as f64 * 9_000.0)]]));
    s.map_mut().add_dataset(layer("spread", GeometryType::Polyline, grid(250, 120.0).take(62_490).map(street).chain(long)));
    let row = one(&mut s, "spread");
    let reason = row["reason"].as_str().unwrap();
    assert!(reason.contains("; measured from 31250 of its 62500 features; "), "{row}");
    assert!(reason.contains(" km of the 8749 km of sampled line was not counted"), "{row}");
    assert!(reason.ends_with(", as it runs through more than 2,000 cells"), "{row}");
    // Four of 9,000 km: a thousandth of one is longer than a cell.
    let long = (0..4).map(|i| Geometry::Line(vec![vec![at(0.0, i as f64 * 9_000.0), at(9_000_000.0, i as f64 * 9_000.0)]]));
    s.map_mut().add_dataset(layer("longer", GeometryType::Polyline, grid(250, 120.0).take(62_496).map(street).chain(long)));
    let row = one(&mut s, "longer");
    assert!(row["reason"].as_str().unwrap().contains(" sampled line segments were counted in 1,000 pieces longer than a cell"), "{row}");
}

#[test]
fn parts_that_go_nowhere_change_nothing() {
    let mut s = country();
    let road = vec![at(0.0, 0.0), at(90_000.0, 0.0)];
    let empty = |ends: usize| (0..400).map(move |i| vec![at((i % 7) as f64 * 5_000.0, 3_000.0); ends]);
    s.map_mut().add_dataset(layer("road", GeometryType::Polyline, [Geometry::Line(vec![road.clone()])]));
    let alone = one(&mut s, "road");
    for ends in [1, 2] {
        let parts = std::iter::once(road.clone()).chain(empty(ends)).collect();
        let name = format!("road{ends}");
        s.map_mut().add_dataset(layer(&name, GeometryType::Polyline, [Geometry::Line(parts)]));
        let row = one(&mut s, &name);
        assert_eq!((&row["status"], &row["reason"]), (&alone["status"], &alone["reason"]), "{row}");
        s.map_mut().add_dataset(layer("nowhere", GeometryType::Polyline, [Geometry::Line(empty(ends).collect())]));
        let row = one(&mut s, "nowhere");
        assert_eq!(
            (&row["status"], &row["reason"]),
            (&json!("unknown"), &json!("its features have no length or size to measure")),
            "{row}"
        );
        let id = s.map().layer_by_name("nowhere").unwrap().id;
        s.map_mut().layers.retain(|l| l.id != id);
    }
}

#[test]
fn features_without_a_size_have_no_suggestion() {
    let mut s = country();
    let dot = |i: usize| {
        let c = at((i % 2) as f64 * 1_000.0, 0.0);
        Geometry::Line(vec![vec![c, c]])
    };
    s.map_mut().add_dataset(layer("dots", GeometryType::Polyline, (0..400).map(dot)));
    let row = one(&mut s, "dots");
    assert_eq!(row["status"], "unknown", "{row}");
    assert_eq!(row["reason"], "its features have no length or size to measure");
}

#[test]
fn the_end_of_a_feature_of_many_points_counts_too() {
    let mut s = country();
    // The first 20,000, as many as are kept, are far apart; the crowd comes after them.
    let points: Vec<Coord> = grid(150, 5_000.0).take(20_000).chain(grid(200, 25.0)).map(|(x, y)| at(x, y)).collect();
    s.map_mut().add_dataset(layer("apart", GeometryType::Point, points.iter().map(|p| Geometry::Point(*p))));
    s.map_mut().add_dataset(layer("first", GeometryType::Point, points.iter().take(20_000).map(|p| Geometry::Point(*p))));
    s.map_mut().add_dataset(layer("many", GeometryType::Point, [Geometry::MultiPoint(points)]));
    let [apart, first, many] = ["apart", "first", "many"].map(|n| one(&mut s, n)["suggested"].as_f64().unwrap_or(f64::INFINITY));
    assert_eq!(many, apart);
    assert!(many < first / 10.0, "{many} {first}");
}

#[test]
fn a_layer_on_both_sides_of_the_date_line_is_one_piece() {
    let mut s = country();
    let there = |x: f64, y: f64| {
        let c = at(x - 1_250.0, y);
        Coord::new(if c.x < 0.0 { c.x + 180.0 } else { c.x - 180.0 }, c.y)
    };
    let points = grid(100, 25.0).map(|(x, y)| Geometry::Point(there(x, y)));
    s.map_mut().add_dataset(layer("addresses", GeometryType::Point, points));
    let rows = (0..100).map(|i| Geometry::Line(vec![(0..100).map(|n| there(n as f64 * 25.0, i as f64 * 25.0)).collect()]));
    let columns = (0..100).flat_map(|i| (0..100).map(move |n| (i, n)));
    let columns = columns.map(|(i, n)| {
        let (x, y) = (i as f64 * 25.0, n as f64 * 25.0);
        Geometry::Line(vec![vec![there(x, y), there(x, y + 25.0)]])
    });
    s.map_mut().add_dataset(layer("lanes", GeometryType::Polyline, rows.chain(columns)));
    let (addresses, lanes) = (one(&mut s, "addresses"), one(&mut s, "lanes"));
    assert_eq!(addresses["suggested"], 5_000.0, "{addresses}");
    assert_eq!(lanes["suggested"], 5_000.0, "{lanes}");
}

#[test]
fn features_all_at_one_place_have_no_readable_scale() {
    let mut s = country();
    let stack = |n: usize| (0..n).map(|_| Geometry::Point(at(5.0, 5.0)));
    s.map_mut().add_dataset(layer("stack", GeometryType::Point, stack(1_000)));
    s.map_mut().add_dataset(layer("few", GeometryType::Point, stack(200)));
    let row = one(&mut s, "stack");
    assert_eq!((&row["status"], &row["measured"]), (&json!("unknown"), &json!(1_000)), "{row}");
    assert_eq!(row["reason"], "most of its features lie at one place: no scale tells them apart");
    assert_eq!(one(&mut s, "few")["status"], "always");
    // It is said here too when not all of its places were kept.
    let many = Geometry::MultiPoint(vec![at(5.0, 5.0); 30_000]);
    s.map_mut().add_dataset(layer("together", GeometryType::Point, [many]));
    let reason = one(&mut s, "together")["reason"].as_str().unwrap().to_string();
    assert!(
        reason.contains("no scale tells them apart; its crowding was measured from ") && reason.contains(" of the 30000 places"),
        "{reason}"
    );
}

#[test]
fn coordinates_that_are_no_numbers_are_counted() {
    let mut s = country();
    let mut trees: Vec<Coord> = grid(150, 25.0).map(|(x, y)| at(x, y)).collect();
    let (clean, bad) = (trees.clone(), Coord::new(f64::NAN, 0.0));
    trees.extend([bad, bad, bad]);
    s.map_mut().add_dataset(layer("clean", GeometryType::Point, [Geometry::MultiPoint(clean)]));
    s.map_mut().add_dataset(layer("trees", GeometryType::Point, [Geometry::MultiPoint(trees)]));
    let (clean, row) = (one(&mut s, "clean"), one(&mut s, "trees"));
    assert_eq!(row["suggested"], clean["suggested"]);
    let note = "; 3 points of features have a coordinate that is not a number and were not counted";
    assert!(row["reason"].as_str().unwrap().contains(note) && !clean["reason"].as_str().unwrap().contains("number"), "{row}");
    let street = |(x, y): (f64, f64)| Geometry::Line(vec![vec![at(x, y), at(x + 120.0, y)]]);
    let broken = Geometry::Line(vec![vec![at(0.0, 0.0), bad, at(120.0, 0.0), at(240.0, 0.0)]]);
    s.map_mut().add_dataset(layer("streets", GeometryType::Polyline, grid(100, 120.0).map(street).chain([broken])));
    let row = one(&mut s, "streets");
    assert!(
        row["reason"].as_str().unwrap().ends_with("; 2 line segments have a coordinate that is not a number and were not counted"),
        "{row}"
    );
    // A feature that is nowhere isn't one that sampling left out.
    let wells = grid(100, 25.0).map(|(x, y)| Geometry::Point(at(x, y))).chain([Geometry::Point(bad)]);
    s.map_mut().add_dataset(layer("wells", GeometryType::Point, wells));
    let row = one(&mut s, "wells");
    let reason = row["reason"].as_str().unwrap();
    assert!(reason.ends_with("; 1 of the 10001 features have no place on the globe and were not counted"), "{row}");
    assert!(!reason.contains("measured from"), "{row}");
}

#[test]
fn a_range_that_is_not_needed_is_said_to_be_there() {
    let mut s = country();
    s.run("map.setScaleRanges", &json!({"ranges": [{"layer": "outline", "min": 50_000}]})).unwrap();
    let row = suggest(&mut s, json!({"layers": "outline", "replace": true})).remove(0);
    assert_eq!((&row["status"], &row["min"]), (&json!("always"), &json!(50_000.0)), "{row}");
    assert!(
        row["reason"].as_str().unwrap().ends_with("; it doesn't need the range it has: min and max set to null take that off"),
        "{row}"
    );
    s.run("map.setScaleRanges", &json!({"ranges": [{"layer": "outline", "min": null, "max": null}]})).unwrap();
    let row = suggest(&mut s, json!({"layers": "outline", "replace": true})).remove(0);
    assert!(row["status"] == "always" && !row["reason"].as_str().unwrap().contains("range"), "{row}");
}

#[test]
fn a_map_whose_extent_is_not_all_known_says_so() {
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(layer("lots", GeometryType::Polygon, grid(30, 40.0).map(|(x, y)| square(x, y, 13.0))));
    assert_eq!(one(&mut s, "lots")["reason"], "its features can be told apart with the whole map in the window");
    // One read in place whose source hasn't said how far it reaches.
    let id = s.map_mut().add_dataset(layer("wells", GeometryType::Point, [Geometry::Point(at(0.0, 0.0))]));
    s.map_mut().layer_mut(id).unwrap().source = Some(Default::default());
    let row = one(&mut s, "lots");
    let note = "; how far 1 of the map's layers read in place reach isn't known, so the whole map may be wider";
    assert!(row["status"] == "always" && row["reason"].as_str().unwrap().ends_with(note), "{row}");
}

#[test]
fn a_layer_read_in_place_counts_what_its_query_keeps() {
    let mut s = country();
    let ds = layer("wells", GeometryType::Point, grid(100, 25.0).map(|(x, y)| Geometry::Point(at(x, y))));
    let path = std::env::temp_dir().join(format!("rustgis-6287-{}.shp", std::process::id()));
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let handle = rustgis_data::source::open_path(&path, None).unwrap();
    s.map_mut().add_streamed("wells", rustgis_map::source::SourceLayer::from_path(path.to_str().unwrap(), None, handle));
    for ext in ["shp", "shx", "dbf", "prj", "cpg"] {
        std::fs::remove_file(path.with_extension(ext)).ok();
    }
    // As when all of it has been read for the view.
    let id = s.map().layer_by_name("wells").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().dataset = ds;
    let all = one(&mut s, "wells");
    assert_eq!((&all["suggested"], &all["features"]), (&json!(5_000.0), &json!(10_000)), "{all}");
    assert!(
        all["reason"].as_str().unwrap().ends_with("; it is read in place, so only the features read for the view were measured"),
        "{all}"
    );
    // A view can hold more than are measured.
    let ds = s.map_mut().layer_mut(id).unwrap().dataset.clone();
    s.map_mut().layer_mut(id).unwrap().dataset =
        layer("wells", GeometryType::Point, grid(250, 25.0).map(|(x, y)| Geometry::Point(at(x, y))));
    let many = one(&mut s, "wells");
    let note = "; it is read in place, so only 31250 of the 62500 features read for the view were measured; its crowding was measured \
                from 15625 of the 31250 sampled places";
    assert!(many["reason"].as_str().unwrap().ends_with(note), "{many}");
    s.map_mut().layer_mut(id).unwrap().dataset = ds;
    s.run("layer.definitionQuery", &json!({"layer": "wells", "where": "n < 200"})).unwrap();
    let few = one(&mut s, "wells");
    assert_eq!((&few["status"], &few["measured"]), (&json!("always"), &json!(200)), "{few}");
    // The same when its source applied the query, so that no other features were read.
    let matches = layer("wells", GeometryType::Point, grid(100, 25.0).take(200).map(|(x, y)| Geometry::Point(at(x, y))));
    s.map_mut().layer_mut(id).unwrap().dataset = matches;
    let few = one(&mut s, "wells");
    assert_eq!((&few["status"], &few["measured"]), (&json!("always"), &json!(200)), "{few}");
}

#[test]
fn finding_the_extent_of_a_large_layer_stops_on_cancel() {
    use rustgis_analysis::control::Control;
    let mut s = country();
    let mut looks = |name: &str, stop: u64| {
        let mut ds = layer(name, GeometryType::Point, grid(200, 25.0).map(|(x, y)| Geometry::Point(Coord::new(500_000.0 + x, y))));
        ds.held_in = rustgis_data::raster::Crs::from_epsg(32631).unwrap();
        s.map_mut().add_dataset(ds);
        let mut run = |stop: u64| {
            let control = Control::cancelled_at_look(stop);
            let _installed = rustgis_data::progress::install(Some(control.clone()));
            (s.run("map.suggestScaleRanges", &json!({"layers": name})), control.looked())
        };
        (run(stop), run(u64::MAX))
    };
    // A projected layer's extent is kept once it is found, so the second run looks less often.
    let ((first, cold), (_, warm)) = looks("trees", u64::MAX);
    first.unwrap();
    assert!(cold >= warm + 50, "{cold} and {warm}");
    let ((stopped, _), _) = looks("poles", 30);
    assert!(stopped.unwrap_err().contains("cancelled"));
}

#[test]
fn one_long_feature_stops_on_cancel() {
    use rustgis_analysis::control::Control;
    let mut s = country();
    let place = |i: usize| at(i as f64 * 25.0, (i % 7) as f64);
    // A few more lines beside it, as features at one place have no density to measure.
    let line = |n: usize| [n, 2, 200, 400].map(|n| Geometry::Line(vec![(0..n).map(place).collect()]));
    let points = |n: usize| [Geometry::MultiPoint((0..n).map(place).collect())];
    s.map_mut().add_dataset(layer("path", GeometryType::Polyline, line(10)));
    s.map_mut().add_dataset(layer("coast", GeometryType::Polyline, line(50_000)));
    s.map_mut().add_dataset(layer("few", GeometryType::Point, points(10)));
    s.map_mut().add_dataset(layer("trees", GeometryType::Point, points(50_000)));
    let mut run = |name: &str, control: &std::sync::Arc<Control>| {
        let _installed = rustgis_data::progress::install(Some(control.clone()));
        s.run("map.suggestScaleRanges", &json!({"layers": name}))
    };
    for (short, long) in [("path", "coast"), ("few", "trees")] {
        let (one, all) = (Control::cancelled_at_look(u64::MAX), Control::cancelled_at_look(u64::MAX));
        run(short, &one).unwrap();
        run(long, &all).unwrap();
        assert!(all.looked() >= one.looked() + 10, "{long}: {} and {}", all.looked(), one.looked());
        let e = run(long, &Control::cancelled_at_look(one.looked() + 5)).unwrap_err();
        assert!(e.contains("cancelled"), "{long}: {e}");
    }
}

#[test]
fn a_range_finds_its_layer_as_other_commands_do() {
    let mut s = country();
    let second = s.map_mut().add_dataset(layer("spare", GeometryType::Point, []));
    s.map_mut().layer_mut(second).unwrap().name = "Buildings".into();
    let first = s.map().layer_by_name("buildings").unwrap().id;
    for (by, id) in [(json!("BUILDINGS"), first), (json!(second), second), (json!(second.to_string()), second)] {
        s.run("map.setScaleRanges", &json!({"ranges": [{"layer": by, "min": 7_000}]})).unwrap();
        let ranged: Vec<u32> = s.map().layers.iter().filter(|l| l.min_scale == Some(7_000.0)).map(|l| l.id).collect();
        assert_eq!(ranged, [id], "{by}");
        s.run("edit.undo", &Value::Null).unwrap();
    }
    let e = s.run("map.setScaleRanges", &json!({"ranges": [{"layer": 9_999, "min": 1}]})).unwrap_err();
    assert!(e.contains("no layer with id 9999"), "{e}");
}

/// What an approval binds: another layer that takes a name later isn't changed in its place.
#[test]
fn the_layers_given_ranges_are_the_commands_inputs() {
    let s = country();
    let id = |n: &str| (s.map().instance_id(), s.map().layer_by_name(n).unwrap().id);
    let spec = crate::cmd::all().into_iter().find(|c| c.id == "map.setScaleRanges").unwrap();
    let p = json!({"ranges": [{"layer": "buildings", "min": 10_000}]});
    let inputs = spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(&s), &p).unwrap();
    assert_eq!(inputs.layers, [id("buildings")]);
    // One that an earlier step of a script makes isn't there yet.
    let bound = |p: Value| spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(&s), &p);
    let inputs = bound(json!({"ranges": [{"layer": "outline"}, {"layer": "Later", "min": 5_000}]})).unwrap();
    assert_eq!((inputs.layers, inputs.future_layers), (vec![id("outline")], vec!["Later".to_string()]));
    assert!(bound(json!({"ranges": [{"layer": 999, "min": 5_000}]})).is_err());
}

#[test]
fn the_suggestion_runs_without_input() {
    let specs = crate::cmd::all();
    let of = |id: &str| specs.iter().find(|c| c.id == id).unwrap();
    // The command search greys out one that needs input.
    assert!(!of("map.suggestScaleRanges").needs_input());
    assert!(of("map.setScaleRanges").needs_input());
    assert_eq!(of("map.suggestScaleRanges").param_keys(), Some(vec!["layers", "replace"]));
}

#[test]
fn a_projected_layer_is_measured_in_metres_on_the_ground() {
    let mut s = country();
    // UTM zone 31, whose middle is at 3° east.
    let mut ds = layer(
        "utm",
        GeometryType::Polygon,
        grid(142, 40.0).take(20_000).map(|(x, y)| {
            let c = |dx: f64, dy: f64| Coord::new(500_000.0 + x + dx, y + dy);
            Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(13.0, 0.0), c(13.0, 13.0), c(0.0, 13.0), c(0.0, 0.0)]]])
        }),
    );
    ds.held_in = rustgis_data::raster::Crs::from_epsg(32631).unwrap();
    s.map_mut().add_dataset(ds);
    let utm = one(&mut s, "utm");
    assert_eq!(utm["suggested"], json!(10_000.0), "{utm}");
    assert!(utm["reason"].as_str().unwrap().contains("13 m across"), "{utm}");
}

#[test]
fn a_suggestion_changes_nothing() {
    let mut s = country();
    let before = (serde_json::to_string(&s.project).unwrap(), s.dirty(), s.undo_depth());
    let notices = s.notice_mark();
    suggest(&mut s, json!({"replace": true}));
    assert_eq!((serde_json::to_string(&s.project).unwrap(), s.dirty(), s.undo_depth()), before);
    assert!(s.notices_since(notices).is_empty(), "{:?}", s.notices_since(notices));
}

#[test]
fn many_ranges_are_one_undo_step() {
    let mut s = country();
    s.run("layer.scaleRange", &json!({"layer": "outline", "max": 100})).unwrap();
    let ranges = |s: &Session| ["outline", "buildings"].map(|n| s.map().layer_by_name(n).map(|l| (l.min_scale, l.max_scale)).unwrap());
    let (before, depth) = (ranges(&s), s.undo_depth());
    let set = json!({"ranges": [{"layer": "outline", "min": 5e6}, {"layer": "buildings", "min": 10000, "max": 500}]});
    assert_eq!(s.run("map.setScaleRanges", &set).unwrap(), json!({"changed": 2}));
    // A bound left out stays as it was.
    assert_eq!(ranges(&s), [(Some(5e6), Some(100.0)), (Some(10_000.0), Some(500.0))]);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(ranges(&s), before);
    // null takes a bound off.
    s.run("map.setScaleRanges", &json!({"ranges": [{"layer": "outline", "max": null}]})).unwrap();
    assert_eq!(ranges(&s)[0], (None, None));
}

#[test]
fn a_wrong_range_sets_none_of_them() {
    let mut s = country();
    let good = json!({"layer": "outline", "min": 5e6});
    for (bad, why) in [
        (json!({"layer": "buildings", "min": 0}), "greater than 0"),
        (json!({"layer": "buildings", "min": "near"}), "greater than 0"),
        (json!({"layer": "buildings", "min": 1000, "max": 5000}), "never be drawn"),
        (json!({"layer": "nowhere", "min": 1000}), "no layer named 'nowhere'"),
        (json!({"layer": "outline", "max": 10}), "more than once"),
        (json!({"min": 1000}), "names its layer"),
    ] {
        let e = s.run("map.setScaleRanges", &json!({"ranges": [good, bad]})).unwrap_err();
        assert!(e.contains(why), "{bad}: {e}");
        assert!(s.map().layers.iter().all(|l| l.min_scale.is_none() && l.max_scale.is_none()), "{bad}");
    }
    assert!(s.run("map.setScaleRanges", &json!({"ranges": []})).is_err());
}
