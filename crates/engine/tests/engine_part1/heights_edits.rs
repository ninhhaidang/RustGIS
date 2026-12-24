//! Edits of features that have heights (Z) and measures (M) (#726): an edit of a feature's own
//! vertices keeps each vertex's values with it, and one that gives it another shape drops them
//! and says so. A feature in x and y alone is edited without a word about either.

use rustgis_data::loss::LossCode;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Shape, Value, Zm, ZmDrops, raster::Crs};
use rustgis_engine::Session;
use rustgis_geom::Coord;
use serde_json::json;

fn line(points: &[(f64, f64)]) -> Geometry {
    Geometry::Line(vec![points.iter().map(|(x, y)| Coord::new(*x, *y)).collect()])
}

/// A session with the line layer "lines": row 0 a line of three vertices with the heights 10,
/// 20, 40 and the measures 0, 5, 9, row 1 the same line a little north in x and y alone, and
/// row 2 another line with heights. With `held`, the layer holds its coordinates in UTM zone 32N.
fn session(held: bool) -> Session {
    let mut s = crate::common::new_session(rustgis_engine::Project::default());
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    for (i, north) in [0.0, 0.01, 0.02].into_iter().enumerate() {
        ds.push(Some(line(&[(10.0, 45.0 + north), (10.01, 45.0 + north), (10.03, 45.0 + north)])), vec![Value::Text(format!("line {i}"))]);
    }
    if held {
        ds.hold_in(Crs::from_epsg(32632).unwrap()).unwrap();
    }
    for row in [0, 2] {
        let geometry = ds.features.geometry(row).unwrap().clone();
        let zm = Zm::new(Some(vec![10.0, 20.0, 40.0]), Some(vec![0.0, 5.0, 9.0])).unwrap();
        ds.features.set_shape(row, Some(Shape::with_zm(geometry, zm).unwrap()), &mut ZmDrops::default());
    }
    rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    s
}

fn select(s: &mut Session, rows: &[usize]) {
    for l in &mut s.map_mut().layers {
        l.selection = if l.name == "lines" { rows.to_vec() } else { Vec::new() };
    }
}

fn z(s: &Session, row: usize) -> Option<Vec<f64>> {
    s.map().layer_by_name("lines").unwrap().dataset.features.zm(row).and_then(Zm::z).map(<[f64]>::to_vec)
}

fn m(s: &Session, row: usize) -> Option<Vec<f64>> {
    s.map().layer_by_name("lines").unwrap().dataset.features.zm(row).and_then(Zm::m).map(<[f64]>::to_vec)
}

fn geometry(s: &Session, row: usize) -> Geometry {
    s.map().layer_by_name("lines").unwrap().dataset.features.geometry(row).unwrap().clone()
}

/// What `cmd` with `p` answers, and the notices it gave about heights and measures: each one's
/// loss code and text.
fn run(s: &mut Session, cmd: &str, p: serde_json::Value) -> (serde_json::Value, Vec<(Option<LossCode>, String)>) {
    let mark = s.notice_mark();
    let out = s.run(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"));
    let said = s.notices_since(mark).iter().filter(|n| n.text.contains("Z or M")).map(|n| (n.loss(), n.text.clone())).collect();
    (out, said)
}

/// Move, rotate, scale and a moved vertex leave each vertex its height and measure, in a layer in
/// longitude/latitude and in one edited through it; Flip Line turns them with the vertices, and
/// Undo turns them back.
#[test]
fn edits_of_a_features_own_vertices_keep_their_heights() {
    for held in [false, true] {
        let mut s = session(held);
        select(&mut s, &[0, 1]);
        for (cmd, p) in [
            ("edit.move", json!({"dx": 100.0, "dy": 50.0})),
            ("edit.rotate", json!({"angle": 30.0})),
            ("edit.scale", json!({"factor": 1.5})),
        ] {
            let before = geometry(&s, 0);
            let (_, said) = run(&mut s, cmd, p);
            assert_ne!(geometry(&s, 0), before, "{cmd} moved the line (held: {held})");
            assert_eq!((z(&s, 0), m(&s, 0)), (Some(vec![10.0, 20.0, 40.0]), Some(vec![0.0, 5.0, 9.0])), "{cmd} (held: {held})");
            assert_eq!(z(&s, 1), None, "{cmd} gave the line in x and y no heights");
            assert!(said.is_empty(), "{cmd}: {said:?}");
        }
        let Geometry::Line(before) = geometry(&s, 0) else { panic!("a line") };
        let (_, said) = run(&mut s, "edit.flip", json!({}));
        let Geometry::Line(after) = geometry(&s, 0) else { panic!("a line") };
        assert_eq!(after[0], before[0].iter().rev().copied().collect::<Vec<_>>(), "flipped as stored (held: {held})");
        assert_eq!((z(&s, 0), m(&s, 0)), (Some(vec![40.0, 20.0, 10.0]), Some(vec![9.0, 5.0, 0.0])), "held: {held}");
        assert_eq!(z(&s, 1), None);
        assert!(said.is_empty(), "{said:?}");
        s.run("edit.undo", &serde_json::Value::Null).unwrap();
        assert_eq!(geometry(&s, 0), Geometry::Line(before));
        assert_eq!((z(&s, 0), m(&s, 0)), (Some(vec![10.0, 20.0, 40.0]), Some(vec![0.0, 5.0, 9.0])), "undone (held: {held})");

        let (_, said) =
            run(&mut s, "edit.vertex", json!({"layer": "lines", "row": 0, "action": "move", "index": 1, "lon": 10.012, "lat": 45.004}));
        assert_eq!((z(&s, 0), m(&s, 0)), (Some(vec![10.0, 20.0, 40.0]), Some(vec![0.0, 5.0, 9.0])), "a moved vertex (held: {held})");
        assert!(said.is_empty(), "{said:?}");
    }
}

/// A vertex inserted on an edge gets the height and measure along it, which is said as
/// `approximated.zm`; a deleted one takes its own away and leaves the others theirs. A feature in
/// x and y alone gets neither and nothing is said.
#[test]
fn inserted_and_deleted_vertices_take_heights_along() {
    for held in [false, true] {
        let mut s = session(held);
        // Halfway along the second edge, from 20 to 40 and from 5 to 9.
        let (out, said) =
            run(&mut s, "edit.vertex", json!({"layer": "lines", "row": 0, "action": "insert", "index": 1, "lon": 10.02, "lat": 45.0}));
        assert_eq!(out["index"], 2);
        let (heights, measures) = (z(&s, 0).unwrap(), m(&s, 0).unwrap());
        assert_eq!((heights.len(), measures.len()), (4, 4), "held: {held}");
        assert_eq!((heights[0], heights[1], heights[3]), (10.0, 20.0, 40.0), "the others keep theirs (held: {held})");
        assert!((heights[2] - 30.0).abs() < 0.01 && (measures[2] - 7.0).abs() < 0.01, "{heights:?} {measures:?} (held: {held})");
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].0 == Some(LossCode::ApproximatedZm) && said[0].1.contains("interpolated along its edge"), "{said:?}");

        let (_, said) = run(&mut s, "edit.vertex", json!({"layer": "lines", "row": 0, "action": "delete", "index": 0}));
        assert_eq!(z(&s, 0).unwrap(), heights[1..], "held: {held}");
        assert_eq!(m(&s, 0).unwrap(), measures[1..], "held: {held}");
        assert!(said.is_empty(), "{said:?}");
        s.run("edit.undo", &serde_json::Value::Null).unwrap();
        assert_eq!(z(&s, 0).unwrap(), heights, "undone (held: {held})");

        // Past the line's last vertex there is no edge to lie on: the vertex has no height, said
        // as a loss too.
        let (_, said) =
            run(&mut s, "edit.vertex", json!({"layer": "lines", "row": 2, "action": "insert", "index": 2, "lon": 10.04, "lat": 45.02}));
        assert!(z(&s, 2).unwrap()[3].is_nan() && m(&s, 2).unwrap()[3].is_nan(), "held: {held}");
        assert_eq!(z(&s, 2).unwrap()[..3], [10.0, 20.0, 40.0]);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].0 == Some(LossCode::ApproximatedZm) && said[0].1.contains("has no Z or M value"), "{said:?}");

        // One edge whose height is interpolated while its measure is missing: still one notice.
        let mixed = {
            let g = geometry(&s, 2);
            let zm = Zm::new(Some(vec![10.0, 20.0, 40.0, 50.0]), Some(vec![0.0, 5.0, f64::NAN, 12.0])).unwrap();
            Shape::with_zm(g, zm).unwrap()
        };
        let id = s.map().layer_by_name("lines").unwrap().id;
        s.map_mut().layer_mut(id).unwrap().dataset.features.set_shape(2, Some(mixed), &mut ZmDrops::default());
        let (_, said) =
            run(&mut s, "edit.vertex", json!({"layer": "lines", "row": 2, "action": "insert", "index": 1, "lon": 10.02, "lat": 45.02}));
        assert!((z(&s, 2).unwrap()[2] - 30.0).abs() < 0.01 && m(&s, 2).unwrap()[2].is_nan(), "held: {held}");
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].0 == Some(LossCode::ApproximatedZm)
                && said[0].1.contains("interpolated along its edge")
                && said[0].1.contains("has no Z or M value"),
            "{said:?}"
        );

        // Clean: the same edits of the line in x and y.
        let (_, said) =
            run(&mut s, "edit.vertex", json!({"layer": "lines", "row": 1, "action": "insert", "index": 1, "lon": 10.02, "lat": 45.01}));
        assert!(said.is_empty() && z(&s, 1).is_none(), "{said:?}");
        let (_, said) = run(&mut s, "edit.vertex", json!({"layer": "lines", "row": 1, "action": "delete", "index": 0}));
        assert!(said.is_empty() && z(&s, 1).is_none(), "{said:?}");
    }
}

/// An edit that gives a feature a shape that isn't its own vertices (a new geometry, a merge, a
/// split) leaves it in x and y and says how many features lost their heights, as `dropped.zm`;
/// the same edit of features in x and y says nothing. Undo gives the heights back.
#[test]
fn edits_that_give_another_shape_say_the_heights_they_drop() {
    let dropped = |said: &[(Option<LossCode>, String)], what: &str, n: usize| {
        said.len() == 1
            && said[0].0 == Some(LossCode::DroppedZm)
            && said[0].1 == format!("{what}: {n} feature(s) had Z or M values (heights or measures), which were dropped")
    };
    let mut s = session(false);
    let new = json!({"type": "LineString", "coordinates": [[10.0, 45.0], [10.05, 45.05]]});
    let (_, said) = run(&mut s, "edit.setGeometry", json!({"layer": "lines", "row": 0, "geometry": new}));
    assert!(dropped(&said, "Edit", 1), "{said:?}");
    assert_eq!(z(&s, 0), None);
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!((z(&s, 0), m(&s, 0)), (Some(vec![10.0, 20.0, 40.0]), Some(vec![0.0, 5.0, 9.0])), "undone");
    let (_, said) = run(&mut s, "edit.setGeometry", json!({"layer": "lines", "row": 1, "geometry": new}));
    assert!(said.is_empty(), "{said:?}");

    // Split: the line keeps its first piece, in x and y.
    let mut s = session(false);
    select(&mut s, &[0]);
    let (_, said) = run(&mut s, "edit.split", json!({"lon": 10.02, "lat": 45.0}));
    assert!(dropped(&said, "Split", 1), "{said:?}");
    assert_eq!(z(&s, 0), None);
    let mut s = session(false);
    select(&mut s, &[1]);
    let (_, said) = run(&mut s, "edit.split", json!({"lon": 10.02, "lat": 45.01}));
    assert!(said.is_empty(), "{said:?}");

    // Merge: both lines had heights, the one kept and the one removed.
    let mut s = session(false);
    select(&mut s, &[0, 2]);
    let (_, said) = run(&mut s, "edit.merge", json!({}));
    assert!(dropped(&said, "Merge", 2), "{said:?}");
    assert_eq!(z(&s, 0), None);
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!((z(&s, 0), z(&s, 2)), (Some(vec![10.0, 20.0, 40.0]), Some(vec![10.0, 20.0, 40.0])), "undone");
}
