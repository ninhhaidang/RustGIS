//! Edits of features that have heights (Z) and measures (M) (#726): an edit of a feature's own
//! vertices, a cut or a reshape keeps each vertex's values with it. Replacing geometry takes
//! those values from vertices and edges kept by the new shape.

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
    session_in(held.then_some(32632))
}

/// [`session`], the layer holding its coordinates in the system `held`.
fn session_in(held: Option<u32>) -> Session {
    let mut s = crate::common::new_session(rustgis_engine::Project::default());
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    for (i, north) in [0.0, 0.01, 0.02].into_iter().enumerate() {
        ds.push(Some(line(&[(10.0, 45.0 + north), (10.01, 45.0 + north), (10.03, 45.0 + north)])), vec![Value::Text(format!("line {i}"))]);
    }
    if let Some(held) = held {
        ds.hold_in(Crs::from_epsg(held).unwrap()).unwrap();
    }
    for row in [0, 2] {
        let geometry = ds.features.geometry(row).unwrap().into_owned();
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
    s.map().layer_by_name("lines").unwrap().dataset.features.zm(row).as_deref().and_then(Zm::z).map(<[f64]>::to_vec)
}

fn m(s: &Session, row: usize) -> Option<Vec<f64>> {
    s.map().layer_by_name("lines").unwrap().dataset.features.zm(row).as_deref().and_then(Zm::m).map(<[f64]>::to_vec)
}

fn geometry(s: &Session, row: usize) -> Geometry {
    s.map().layer_by_name("lines").unwrap().dataset.features.geometry(row).unwrap().into_owned()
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

/// Every feature's heights and measures, in order.
fn all(s: &Session) -> Vec<(Option<Vec<f64>>, Option<Vec<f64>>)> {
    let rows = s.map().layer_by_name("lines").unwrap().dataset.features.len();
    (0..rows).map(|row| (z(s, row), m(s, row))).collect()
}

/// Whether `found` is about `wanted`: the point of a line in UTM nearest one clicked beside it isn't
/// at quite its longitude. A missing value (NaN) is missing in both.
fn close(found: &Option<Vec<f64>>, wanted: &[f64]) -> bool {
    let found = found.as_deref().unwrap_or_default();
    found.len() == wanted.len() && found.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 0.3 || (a.is_nan() && b.is_nan()))
}

/// Split leaves every vertex its height and measure, and gives both pieces those along the edge
/// where it cuts one, said as `approximated.zm`. At a vertex it works nothing out, and says nothing.
#[test]
fn a_split_line_keeps_its_heights_and_has_them_where_it_is_cut() {
    for held in [None, Some(32632), Some(3857)] {
        let mut s = session_in(held);
        let before = all(&s);
        // Halfway along the second edge of both lines with heights, and of the one in x and y.
        select(&mut s, &[0, 1, 2]);
        let (_, said) = run(&mut s, "edit.split", json!({"lon": 10.02, "lat": 45.01}));
        let after = all(&s);
        assert_eq!(after.len(), 6);
        for (first, second) in [(0, 3), (2, 5)] {
            assert!(close(&after[first].0, &[10.0, 20.0, 30.0]) && close(&after[second].0, &[30.0, 40.0]), "{after:?} ({held:?})");
            assert!(close(&after[first].1, &[0.0, 5.0, 7.0]) && close(&after[second].1, &[7.0, 9.0]), "{after:?} ({held:?})");
            let end = |v: &Option<Vec<f64>>| v.as_ref().and_then(|v| v.last().copied());
            assert_eq!(end(&after[first].1), after[second].1.as_ref().map(|v| v[0]), "the pieces meet at one measure");
        }
        assert_eq!((&after[1], &after[4]), (&(None, None), &(None, None)));
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].0 == Some(LossCode::ApproximatedZm) && said[0].1.starts_with("Split: 2 line(s) were cut"), "{said:?}");
        s.run("edit.undo", &serde_json::Value::Null).unwrap();
        assert_eq!(all(&s), before, "undone ({held:?})");
        s.run("edit.redo", &serde_json::Value::Null).unwrap();
        assert_eq!(all(&s), after, "redone ({held:?})");
        s.run("edit.undo", &serde_json::Value::Null).unwrap();

        select(&mut s, &[0]);
        let (_, said) = run(&mut s, "edit.split", json!({"lon": 10.01, "lat": 45.0}));
        assert_eq!((z(&s, 0), m(&s, 0)), (Some(vec![10.0, 20.0]), Some(vec![0.0, 5.0])), "{held:?}");
        assert_eq!((z(&s, 3), m(&s, 3)), (Some(vec![20.0, 40.0]), Some(vec![5.0, 9.0])), "{held:?}");
        assert!(said.is_empty(), "{said:?}");
        s.run("edit.undo", &serde_json::Value::Null).unwrap();

        select(&mut s, &[1]);
        let (_, said) = run(&mut s, "edit.split", json!({"lon": 10.02, "lat": 45.01}));
        assert!(said.is_empty(), "{said:?}");
        s.run("edit.undo", &serde_json::Value::Null).unwrap();

        // Beside a vertex without a measure the cut has none, which the same notice says.
        set_values(&mut s, 0, Some(vec![10.0, 20.0, 40.0]), Some(vec![0.0, 5.0, f64::NAN]));
        select(&mut s, &[0]);
        let (_, said) = run(&mut s, "edit.split", json!({"lon": 10.02, "lat": 45.0}));
        assert!(close(&z(&s, 0), &[10.0, 20.0, 30.0]) && close(&m(&s, 0), &[0.0, 5.0, f64::NAN]), "{held:?}");
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].1.contains("was interpolated") && said[0].1.contains("1 line(s) have no Z or M value"), "{said:?}");
    }
}

/// Gives row `row` the heights and measures `z` and `m`.
fn set_values(s: &mut Session, row: usize, z: Option<Vec<f64>>, m: Option<Vec<f64>>) {
    let shape = Shape::with_zm(geometry(s, row), Zm::new(z, m).unwrap()).unwrap();
    let id = s.map().layer_by_name("lines").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().dataset.features.set_shape(row, Some(shape), &mut ZmDrops::default());
}

/// Merge and Explode keep each input part's heights and measures, including missing values.
#[test]
fn merged_and_exploded_lines_keep_their_heights() {
    for held in [None, Some(32632), Some(3857)] {
        let mut s = session_in(held);
        let before = all(&s);
        select(&mut s, &[0, 2]);
        let (_, said) = run(&mut s, "edit.merge", json!({}));
        assert_eq!(z(&s, 0), Some(vec![10.0, 20.0, 40.0, 10.0, 20.0, 40.0]), "{held:?}");
        assert_eq!(m(&s, 0), Some(vec![0.0, 5.0, 9.0, 0.0, 5.0, 9.0]), "{held:?}");
        assert!(said.is_empty(), "{said:?}");
        let (_, said) = run(&mut s, "edit.explode", json!({}));
        assert_eq!(all(&s), [before[0].clone(), before[1].clone(), before[2].clone()], "{held:?}");
        assert!(said.is_empty(), "{said:?}");
        s.run("edit.undo", &serde_json::Value::Null).unwrap();
        s.run("edit.undo", &serde_json::Value::Null).unwrap();
        assert_eq!(all(&s), before, "undone ({held:?})");

        set_values(&mut s, 2, Some(vec![1.0, 2.0, 3.0]), None);
        select(&mut s, &[0, 2]);
        let (_, said) = run(&mut s, "edit.merge", json!({}));
        assert_eq!(z(&s, 0), Some(vec![10.0, 20.0, 40.0, 1.0, 2.0, 3.0]), "{held:?}");
        let measures = m(&s, 0).unwrap();
        assert_eq!(&measures[..3], [0.0, 5.0, 9.0]);
        assert!(measures[3..].iter().all(|m| m.is_nan()));
        assert!(said.is_empty(), "{said:?}");
        s.run("edit.undo", &serde_json::Value::Null).unwrap();
        // The same, the line that loses its measures being the one removed.
        set_values(&mut s, 0, Some(vec![1.0, 2.0, 3.0]), None);
        set_values(&mut s, 2, Some(vec![1.0, 2.0, 3.0]), Some(vec![0.0, 5.0, 9.0]));
        select(&mut s, &[0, 2]);
        let (_, said) = run(&mut s, "edit.merge", json!({}));
        assert_eq!(z(&s, 0), Some(vec![1.0, 2.0, 3.0, 1.0, 2.0, 3.0]), "{held:?}");
        let measures = m(&s, 0).unwrap();
        assert!(measures[..3].iter().all(|m| m.is_nan()));
        assert_eq!(&measures[3..], [0.0, 5.0, 9.0]);
        assert!(said.is_empty(), "{said:?}");
    }
}

/// Explode over a layer of several pieces of storage gives each selected feature of several parts
/// its first part in its row and its other parts as rows after the last, in order, each with its
/// vertices' heights and the feature's values; features of one part, or none, stay as they are,
/// and Undo puts the layer back as it was.
#[test]
fn explode_over_many_features_gives_each_part_and_undoes() {
    let mut s = crate::common::new_session(rustgis_engine::Project::default());
    let n = 9_000usize;
    let parts_of = |i: usize| -> Vec<Vec<Coord>> {
        (0..1 + i % 3)
            .map(|j| (0..2 + (i + j) % 4).map(|v| Coord::new(10.0 + v as f64 * 1e-3 + j as f64 * 0.01, 45.0 + i as f64 * 1e-5)).collect())
            .collect()
    };
    let heights = |i: usize, vertices: usize| (i % 4 == 1).then(|| (0..vertices).map(|v| (i * 10 + v) as f64).collect::<Vec<f64>>());
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..n {
        ds.push(None, vec![Value::Int(i as i64)]);
        if i % 11 == 0 {
            continue;
        }
        let parts = parts_of(i);
        let vertices = parts.iter().map(Vec::len).sum();
        let shape = match heights(i, vertices) {
            Some(z) => Shape::with_zm(Geometry::Line(parts), Zm::new(Some(z), None).unwrap()).unwrap(),
            None => Shape::flat(Geometry::Line(parts)),
        };
        ds.features.set_shape(i, Some(shape), &mut ZmDrops::default());
    }
    rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    let selected: Vec<usize> = (0..n).filter(|i| i % 3 != 2).collect();
    select(&mut s, &selected);
    // Each row as its geometry, heights and value.
    type Row = (Option<Geometry>, Option<Vec<f64>>, Value);
    let rows = |s: &Session| -> Vec<Row> {
        let f = &s.map().layer_by_name("lines").unwrap().dataset.features;
        f.rows()
            .map(|r| (r.geometry().map(|g| g.into_owned()), r.zm().as_deref().and_then(Zm::z).map(<[f64]>::to_vec), r.value(0).to_value()))
            .collect()
    };
    let before = rows(&s);
    let part_row = |i: usize, part: &[Vec<Coord>], at: usize| -> Row {
        let vertices: usize = part.iter().map(Vec::len).sum();
        let z = heights(i, parts_of(i).iter().map(Vec::len).sum()).map(|z| z[at..at + vertices].to_vec());
        (Some(Geometry::Line(part.to_vec())), z, Value::Int(i as i64))
    };
    let mut want = before.clone();
    let (mut added, mut exploded) = (Vec::new(), 0);
    for &i in &selected {
        let parts = parts_of(i);
        if i % 11 == 0 || parts.len() < 2 {
            continue;
        }
        exploded += 1;
        want[i] = part_row(i, &parts[..1], 0);
        let mut at = parts[0].len();
        for part in &parts[1..] {
            added.push(part_row(i, std::slice::from_ref(part), at));
            at += part.len();
        }
    }
    want.extend(added);
    let (out, said) = run(&mut s, "edit.explode", json!({}));
    assert!(said.is_empty(), "{said:?}");
    assert_eq!(rows(&s), want);
    assert_eq!(out["features"].as_u64(), Some((exploded + want.len() - n) as u64));
    let layer = s.map().layer_by_name("lines").unwrap();
    assert_eq!(layer.selection.len(), selected.len() + want.len() - n);
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(rows(&s), before, "undone");
}

/// Replacing a shape keeps the values where a vertex is retained and counts the value left
/// missing at the new position. Undo restores the original values.
#[test]
fn geometry_replacement_and_merge_keep_source_values() {
    let mut s = session(false);
    let new = json!({"type": "LineString", "coordinates": [[10.0, 45.0], [10.05, 45.05]]});
    let (_, said) = run(&mut s, "edit.setGeometry", json!({"layer": "lines", "row": 0, "geometry": new}));
    assert!(matches!(&said[..], [(Some(LossCode::DroppedZm), text)] if text.contains("1 point(s)")), "{said:?}");
    let heights = z(&s, 0).unwrap();
    let measures = m(&s, 0).unwrap();
    assert_eq!((heights[0], measures[0]), (10.0, 0.0));
    assert!(heights[1].is_nan() && measures[1].is_nan());
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!((z(&s, 0), m(&s, 0)), (Some(vec![10.0, 20.0, 40.0]), Some(vec![0.0, 5.0, 9.0])), "undone");
    let (_, said) = run(&mut s, "edit.setGeometry", json!({"layer": "lines", "row": 1, "geometry": new}));
    assert!(said.is_empty(), "{said:?}");

    let replacement = json!({"type":"LineString","coordinates":[[10.0,45.0,-2.0],[10.005,45.0,0.0],[10.05,45.05,9.0]]});
    let (_, said) = run(&mut s, "edit.setGeometry", json!({"layer":"lines","row":0,"geometry":replacement}));
    assert!(
        matches!(
            &said[..], [(Some(LossCode::ApproximatedZm), _), (Some(LossCode::DroppedZm), text)] if text.contains("1 point(s)")
        ),
        "{said:?}"
    );
    assert_eq!(z(&s, 0), Some(vec![-2.0, 0.0, 9.0]));
    let measures = m(&s, 0).unwrap();
    assert_eq!(measures[0], 0.0);
    assert!((measures[1] - 2.5).abs() < 1e-8);
    assert!(measures[2].is_nan());

    // Merge: two lines had heights, the one kept and one removed; the third is in x and y.
    let mut s = session(false);
    select(&mut s, &[0, 1, 2]);
    let (_, said) = run(&mut s, "edit.merge", json!({}));
    assert!(said.is_empty(), "{said:?}");
    let heights = z(&s, 0).unwrap();
    assert_eq!(&heights[..3], [10.0, 20.0, 40.0]);
    assert!(heights[3..6].iter().all(|z| z.is_nan()));
    assert_eq!(&heights[6..], [10.0, 20.0, 40.0]);
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!((z(&s, 0), z(&s, 2)), (Some(vec![10.0, 20.0, 40.0]), Some(vec![10.0, 20.0, 40.0])), "undone");
}

/// Splitting a Web Mercator line spanning latitudes interpolates Z/M with the analysis-plane
/// search parameter (0.5 at its Mercator midpoint), not a recomputed lon/lat ratio.
#[test]
fn split_interpolates_with_analysis_plane_parameter_across_latitudes() {
    let mut s = crate::common::new_session(rustgis_engine::Project::default());
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![]);
    ds.push(Some(line(&[(0.0, 0.0), (60.0, 60.0)])), vec![]);
    ds.hold_in(Crs::from_epsg(3857).unwrap()).unwrap();
    let geometry = ds.features.geometry(0).unwrap().into_owned();
    let zm = Zm::new(Some(vec![0.0, 100.0]), Some(vec![10.0, 110.0])).unwrap();
    ds.features.set_shape(0, Some(Shape::with_zm(geometry, zm).unwrap()), &mut ZmDrops::default());
    rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    select(&mut s, &[0]);
    // Mercator midpoint of (0, 0)..(60, 60): lat = atan(sinh(asinh(tan(60°)) / 2)) ≈ 35.264389683°.
    let mid_lat = (60f64.to_radians().tan().asinh() / 2.0).sinh().atan().to_degrees();
    let (_, said) = run(&mut s, "edit.split", json!({"lon": 30.0, "lat": mid_lat}));
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].0, Some(LossCode::ApproximatedZm));
    let (za, zb) = (z(&s, 0).unwrap(), z(&s, 1).unwrap());
    let (ma, mb) = (m(&s, 0).unwrap(), m(&s, 1).unwrap());
    assert!((za[1] - 50.0).abs() < 1e-4 && (zb[0] - 50.0).abs() < 1e-4, "za={za:?} zb={zb:?}");
    assert!((ma[1] - 60.0).abs() < 1e-4 && (mb[0] - 60.0).abs() < 1e-4, "ma={ma:?} mb={mb:?}");
}

#[test]
fn polygon_merge_keeps_source_edge_values_and_undo() {
    let mut s = crate::common::new_session(rustgis_engine::Project::default());
    let mut ds = Dataset::new("lines", GeometryType::Polygon, vec![]);
    for base in [0.0, 1.0] {
        let ring = [(base, base), (base + 2.0, base), (base + 2.0, base + 2.0), (base, base + 2.0), (base, base)];
        let z = ring.iter().map(|(x, _)| 2.0 * x - 2.0).collect();
        let m = ring.iter().map(|(x, _)| 10.0 - 2.0 * x).collect();
        let polygon = Geometry::Polygon(vec![vec![ring.into_iter().map(|(x, y)| Coord::new(x, y)).collect()]]);
        ds.push_next_shape(Some(Shape::with_zm(polygon, Zm::new(Some(z), Some(m)).unwrap()).unwrap()), vec![]);
    }
    rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    let before = all(&s);
    select(&mut s, &[0, 1]);
    let (_, notices) = run(&mut s, "edit.merge", json!({}));
    assert!(matches!(&notices[..], [(Some(LossCode::ApproximatedZm), _)]), "{notices:?}");
    let mut actual = z(&s, 0).unwrap().into_iter().zip(m(&s, 0).unwrap());
    geometry(&s, 0).for_each_coord(|c| {
        let (z, m) = actual.next().unwrap();
        assert!((z - (2.0 * c.x - 2.0)).abs() < 1e-6, "Z at {c:?}: {z}");
        assert!((m - (10.0 - 2.0 * c.x)).abs() < 1e-6, "M at {c:?}: {m}");
    });
    assert!(actual.next().is_none());
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(all(&s), before);
    // Values that don't fit the memory planned are said once, with why.
    select(&mut s, &[0, 1]);
    let mark = s.notice_mark();
    rustgis_data::threads::within_share(1, 600, || s.run("edit.merge", &json!({}))).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedZm)).map(|n| n.text.clone()).collect();
    assert!(matches!(&said[..], [text] if text.contains("too large")), "{said:?}");
    assert_eq!(all(&s), vec![(None, None)]);
}

/// Merging points keeps their heights and measures when all have them, and exploding splits them
/// back with each vertex's own values.
#[test]
fn merged_and_exploded_points_keep_their_heights() {
    let mut s = crate::common::new_session(rustgis_engine::Project::default());
    let mut ds = Dataset::new("lines", GeometryType::Point, vec![]);
    ds.push_shape(
        Some(Shape::with_zm(Geometry::Point(Coord::new(10.0, 45.0)), Zm::new(Some(vec![7.0]), Some(vec![1.0])).unwrap()).unwrap()),
        vec![],
    );
    ds.push_shape(
        Some(
            Shape::with_zm(
                Geometry::MultiPoint(vec![Coord::new(11.0, 45.0), Coord::new(12.0, 45.0)]),
                Zm::new(Some(vec![8.0, 9.0]), Some(vec![2.0, 3.0])).unwrap(),
            )
            .unwrap(),
        ),
        vec![],
    );
    rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    select(&mut s, &[0, 1]);
    let (_, said) = run(&mut s, "edit.merge", json!({}));
    assert!(said.is_empty(), "{said:?}");
    assert_eq!((z(&s, 0), m(&s, 0)), (Some(vec![7.0, 8.0, 9.0]), Some(vec![1.0, 2.0, 3.0])));
    let (_, said) = run(&mut s, "edit.explode", json!({}));
    assert!(said.is_empty(), "{said:?}");
    assert_eq!(all(&s), vec![(Some(vec![7.0]), Some(vec![1.0])), (Some(vec![8.0]), Some(vec![2.0])), (Some(vec![9.0]), Some(vec![3.0]))]);
}

/// Cut Polygon and Reshape leave the polygon's own vertices their heights and measures, and work out
/// those where the line crosses an edge; the line's other vertices have none. Both are said once,
/// and nothing for a polygon in x and y alone. The layer in longitude/latitude, in a geographic
/// system edited through it, and in one edited in its own grid; Undo puts the values back.
#[test]
fn a_cut_or_reshaped_polygon_keeps_its_heights() {
    let ring = [(10.0, 45.0), (10.02, 45.0), (10.02, 45.01), (10.0, 45.01), (10.0, 45.0)];
    let polygon = || Geometry::Polygon(vec![vec![ring.iter().map(|(x, y)| Coord::new(*x, *y)).collect()]]);
    let (heights, measures) = (vec![0.0, 10.0, 20.0, 30.0, 0.0], vec![1.0, 2.0, 3.0, 4.0, 1.0]);
    // Checks that each vertex of a row has the height and measure of its place on the ring: along the
    // south side, or back along the north one, and none off it. Returns how many have none.
    let check = |s: &Session, row: usize| -> usize {
        let ds = &s.map().layer_by_name("lines").unwrap().dataset;
        let row = ds.features.row(row).unwrap();
        let (own, zm) = (row.geometry().unwrap(), row.zm().unwrap());
        let (mut i, mut none) = (0, 0);
        ds.feature_to_lonlat(row.id(), &own).unwrap().for_each_coord(&mut |c: Coord| {
            let (z, m) = (zm.z().unwrap()[i], zm.m().unwrap()[i]);
            i += 1;
            let (east, north) = ((c.x - 10.0) / 0.02, (c.y - 45.0) / 0.01);
            let want = match north {
                n if n.abs() < 0.01 => 10.0 * east,
                n if (n - 1.0).abs() < 0.01 => 30.0 - 10.0 * east,
                _ => {
                    assert!(z.is_nan() && m.is_nan(), "{c:?}: {z}, {m}");
                    none += 1;
                    return;
                }
            };
            assert!((z - want).abs() < 0.02 && (m - (1.0 + want / 10.0)).abs() < 0.02, "{c:?}: {z}, {m}, not {want}");
        });
        assert_eq!(i, zm.vertices());
        none
    };
    let rows = |s: &Session| s.map().layer_by_name("lines").unwrap().dataset.features.len();
    let across = json!({"type": "LineString", "coordinates": [[10.005, 44.9], [10.005, 45.005], [10.005, 45.1]]});
    let bump = json!({"type": "LineString", "coordinates": [[10.005, 45.002], [10.005, 44.99], [10.015, 44.99], [10.015, 45.002]]});
    for held in [None, Some(4258), Some(32632)] {
        for tall in [true, false] {
            let make = || {
                let mut s = crate::common::new_session(rustgis_engine::Project::default());
                let mut ds = Dataset::new("lines", GeometryType::Polygon, Vec::new());
                ds.push(Some(polygon()), Vec::new());
                if let Some(held) = held {
                    ds.hold_in(Crs::from_epsg(held).unwrap()).unwrap();
                }
                if tall {
                    let zm = Zm::new(Some(heights.clone()), Some(measures.clone())).unwrap();
                    let shape = Shape::with_zm(ds.features.geometry(0).unwrap().into_owned(), zm).unwrap();
                    ds.features.set_shape(0, Some(shape), &mut ZmDrops::default());
                }
                rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
                select(&mut s, &[0]);
                s
            };
            for (cmd, line) in [("edit.cutPolygon", &across), ("edit.reshape", &bump)] {
                let mut s = make();
                let before = geometry(&s, 0);
                let (_, said) = run(&mut s, cmd, json!({"line": line}));
                if !tall {
                    assert!(said.is_empty() && z(&s, 0).is_none(), "{cmd}, {held:?}: {said:?}");
                    continue;
                }
                let codes: Vec<_> = said.iter().map(|(code, _)| *code).collect();
                assert_eq!(codes, [Some(LossCode::ApproximatedZm); 2], "{cmd}, {held:?}: {said:?}");
                assert!(said[0].1.contains("1 feature(s) got") && said[1].1.contains("1 feature(s) have new"), "{said:?}");
                if cmd == "edit.reshape" {
                    assert_eq!((rows(&s), check(&s, 0)), (1, 2), "{held:?}");
                } else {
                    assert_eq!((rows(&s), check(&s, 0), check(&s, 1)), (2, 1, 1), "{held:?}");
                    assert_ne!(geometry(&s, 0), geometry(&s, 1), "{held:?}");
                }
                s.run("edit.undo", &serde_json::Value::Null).unwrap();
                assert_eq!((z(&s, 0), m(&s, 0)), (Some(heights.clone()), Some(measures.clone())), "{cmd}, {held:?}: undone");
                assert_eq!((rows(&s), geometry(&s, 0)), (1, before), "{cmd}, {held:?}: undone");
            }
        }
    }
}
