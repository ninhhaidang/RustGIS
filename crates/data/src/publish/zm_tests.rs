//! Heights (Z) and measures (M) published back to a Shapefile (#726).

use super::*;
use crate::{Coord, Field, Shape, Zm, ZmDrops};

fn zm(z: Option<&[f64]>, m: Option<&[f64]>) -> Option<Zm> {
    Zm::new(z.map(<[f64]>::to_vec), m.map(<[f64]>::to_vec)).ok()
}

fn set(ds: &mut Dataset, row: usize, zm: Option<Zm>) {
    let geometry = ds.features.geometry(row).unwrap().into_owned();
    let shape = match zm {
        Some(zm) => Shape::with_zm(geometry, zm).unwrap(),
        None => Shape::flat(geometry),
    };
    ds.features.set_shape(row, Some(shape), &mut ZmDrops::default());
}

/// A Shapefile of `rows`, numbered, at `path`: the layer read from it and its sync record.
fn file(path: &Path, kind: GeometryType, rows: &[(Geometry, Option<Zm>)]) -> (Dataset, Synced) {
    let mut ds = Dataset::new("t", kind, vec![Field::new("n", FieldType::Integer)]);
    for (i, (geometry, zm)) in rows.iter().enumerate() {
        ds.push(Some(geometry.clone()), vec![Value::Int(i as i64)]);
        set(&mut ds, i, zm.clone());
    }
    crate::io::write_path(&ds, path).unwrap();
    read(path)
}

fn read(path: &Path) -> (Dataset, Synced) {
    let ((ds, _), files) = FileSync::around(path, || crate::io::read_path(path).unwrap()).unwrap();
    let sync = Synced::record(files.unwrap(), &ds).unwrap();
    (ds, sync)
}

fn rows(ds: &Dataset) -> Vec<(Option<Geometry>, Option<Zm>, Value)> {
    ds.features
        .rows()
        .map(|r| (r.geometry().map(std::borrow::Cow::into_owned), r.zm().map(std::borrow::Cow::into_owned), r.value(0).to_value()))
        .collect()
}

/// An edited value and edited heights go back to the file, the heights and measures of the other
/// features as they were, with nothing said.
#[test]
fn edits_are_published_with_every_height_and_measure() {
    let dir = tempfile::tempdir().unwrap();
    let c = Coord::new;
    let ring = |x: f64, y: f64, side: f64| vec![c(x, y), c(x, y + side), c(x + side, y + side), c(x + side, y), c(x, y)];
    let hole: Vec<Coord> = ring(1.0, 1.0, 1.0).into_iter().rev().collect();
    let polygon = Geometry::Polygon(vec![vec![ring(0.0, 0.0, 4.0), hole], vec![ring(9.0, 0.0, 1.0)]]);
    let line = Geometry::Line(vec![vec![c(1.0, 0.0), c(1.0, 0.0), c(2.0, 0.0)], vec![c(3.0, 3.0), c(4.0, 4.0)]]);
    let pair = Geometry::MultiPoint(vec![c(2.0, 0.0), c(3.0, 0.0)]);
    for (i, (kind, g)) in [
        (GeometryType::Point, Geometry::Point(c(1.0, 2.0))),
        (GeometryType::Point, pair),
        (GeometryType::Polyline, line),
        (GeometryType::Polygon, polygon),
    ]
    .into_iter()
    .enumerate()
    {
        let list = |from: f64| (0..g.coord_count()).map(|i| from + i as f64).collect::<Vec<f64>>();
        for (z, m) in [(true, false), (false, true), (true, true)] {
            // The first and last vertices of a ring aren't alike in these, which the file keeps.
            let of = |from: f64| zm(z.then(|| list(from)).as_deref(), m.then(|| list(from - 50.5)).as_deref());
            let path = dir.path().join(format!("t{i}{z}{m}.shp"));
            let (mut ds, sync) = file(&path, kind, &[(g.clone(), of(0.0)), (g.clone(), of(-3.0)), (g.clone(), of(7.0))]);
            ds.features.set_value(0, 0, Value::Int(70));
            set(&mut ds, 1, of(100.25));
            let published = shapefile(&ds, &path, &sync).unwrap();
            assert!(published.notes.is_empty(), "{:?}", published.notes);
            assert_eq!(rows(&read(&path).0), rows(&ds));
            assert_eq!(rows(&published.read), rows(&ds));
        }
    }
}

/// A Shapefile has one kind of shape: a feature that lost its heights is written without a height
/// beside the others, and a layer that has none any more makes the file one of plain shapes. Both
/// are said.
#[test]
fn a_layer_with_fewer_heights_says_what_the_file_becomes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wells.shp");
    let point = |x: f64| Geometry::Point(Coord::new(x, 2.0));
    let (mut ds, sync) = file(&path, GeometryType::Point, &[(point(1.0), zm(Some(&[0.0]), None)), (point(2.0), zm(Some(&[3.0]), None))]);
    set(&mut ds, 0, None);
    let said = |published: Published| published.notes.iter().map(|n| (n.loss, n.as_str().to_string())).collect::<Vec<_>>();
    let notes = said(shapefile(&ds, &path, &sync).unwrap());
    assert!(notes.len() == 1 && notes[0].0.is_none() && notes[0].1.contains("1 feature(s) have vertices without a height"), "{notes:?}");
    let (mut ds, sync) = read(&path);
    assert_eq!(ds.features.rows().map(|r| r.zm().map(std::borrow::Cow::into_owned)).collect::<Vec<_>>(), [None, zm(Some(&[3.0]), None)]);
    set(&mut ds, 1, None);
    let notes = said(shapefile(&ds, &path, &sync).unwrap());
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].1.ends_with("its shapes are now Point, as the layer's are, and were PointZ"), "{notes:?}");
    assert!(read(&path).0.features.rows().all(|r| r.zm().is_none()));
}

/// A layer whose system was defined anew would put a `.prj` without the vertical system of its
/// heights in place of the one naming it: refused, the file left as it is. A file that names none
/// has nothing to lose.
#[test]
fn a_prj_naming_the_vertical_system_of_heights_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    for vertical in [true, false] {
        let path = dir.path().join(format!("wells{vertical}.shp"));
        file(&path, GeometryType::Point, &[(Geometry::Point(Coord::new(1.0, 2.0)), zm(Some(&[3.0]), None))]);
        let prj = path.with_extension("prj");
        let mut text = std::fs::read_to_string(&prj).unwrap();
        if vertical {
            text.push_str(r#",VERTCS["NAVD_1988",VDATUM["North_American_Vertical_Datum_1988"],UNIT["Meter",1.0]]"#);
        }
        std::fs::write(&prj, &text).unwrap();
        let (ds, sync) = read(&path);
        let defined = crate::io::define_projection(&ds, Crs::WebMercator).unwrap();
        let shp = std::fs::read(&path).unwrap();
        let done = shapefile(&defined, &path, &sync);
        assert_eq!(done.is_err(), vertical);
        if let Err(e) = done {
            assert!(e.to_string().contains("its .prj names the vertical system of its heights"), "{e}");
            assert_eq!((std::fs::read(&path).unwrap(), std::fs::read_to_string(&prj).unwrap()), (shp, text));
        }
    }
}

/// A file of a kind with measures that gives none would be written again as another kind: refused.
/// A height or a measure that would differ is a shape that would change, and a missing one, however
/// the file says it, isn't.
#[test]
fn values_are_compared_as_the_file_holds_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.shp");
    file(&path, GeometryType::Point, &[(Geometry::Point(Coord::new(1.0, 2.0)), None)]);
    let shp = |of: &dyn Fn(&mut shapefile::ShapeWriter<&mut std::io::Cursor<Vec<u8>>>)| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut w = shapefile::ShapeWriter::new(&mut bytes);
        of(&mut w);
        w.finalize().unwrap();
        drop(w);
        bytes.into_inner()
    };
    std::fs::write(&path, shp(&|w| w.write_shape(&shapefile::PointM::new(1.0, 2.0, shapefile::NO_DATA)).unwrap())).unwrap();
    let (mut ds, sync) = read(&path);
    ds.features.set_value(0, 0, Value::Int(5));
    let e = shapefile(&ds, &path, &sync).err().unwrap().to_string();
    assert!(
        e.contains(
            "1 shapes would change kind, as the file gives no height or measure for that kind (the first, record 1: PointM to Point)"
        ),
        "{e}"
    );

    let point = |z: f64, m: f64| shp(&|w| w.write_shape(&shapefile::PointZ::new(1.0, 2.0, z, m)).unwrap());
    let compared = |a: (f64, f64), b: (f64, f64)| same_shapes(&point(a.0, a.1), &point(b.0, b.1), 0.0).unwrap();
    assert_eq!(compared((3.0, f64::NAN), (3.0, shapefile::NO_DATA)), None);
    for other in [(3.5, 4.0), (3.0, 4.5), (f64::NAN, 4.0), (3.0, f64::NAN)] {
        assert_eq!(compared((3.0, 4.0), other).as_deref(), Some("1 shapes would change (the first, record 1)"), "{other:?}");
    }
}

/// Deleting the last vertex that carried a height leaves an all-NaN Z list on the shape: writing
/// drops the empty dimension instead of emitting an all-missing PolylineZ, so the next publish
/// (even an attribute-only edit) still succeeds. Measures with values are kept when Z becomes all
/// NaN.
#[test]
fn all_nan_dimensions_do_not_lock_out_the_next_publish() {
    let dir = tempfile::tempdir().unwrap();
    let c = Coord::new;
    let line = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(2.0, 0.0)]]);

    // Deleting vertex 0 from [1.0, NaN, NaN] keeps an all-NaN Z list via GeometryZ::into_shape.
    let path = dir.path().join("line.shp");
    let (mut ds, sync) = file(&path, GeometryType::Polyline, &[(line.clone(), zm(Some(&[1.0, f64::NAN, f64::NAN]), None))]);
    let shape = Shape::with_zm(ds.features.geometry(0).unwrap().into_owned(), ds.features.zm(0).unwrap().into_owned()).unwrap();
    let edited = crate::GeometryZ::of(&shape).delete_vertex(crate::VertexId::new(0, 0, 0)).unwrap().into_shape().unwrap();
    assert!(edited.zm().and_then(Zm::z).is_some_and(|z| z.iter().all(|v| v.is_nan())));
    ds.features.set_shape(0, Some(edited), &mut ZmDrops::default());
    let published = shapefile(&ds, &path, &sync).unwrap();
    assert!(
        published.notes.iter().any(|n| n.as_str().ends_with("its shapes are now Polyline, as the layer's are, and were PolylineZ")),
        "{:?}",
        published.notes
    );
    // A subsequent attribute-only publish on the rewritten file succeeds.
    let (mut ds, sync) = read(&path);
    assert!(ds.features.zm(0).is_none());
    ds.features.set_value(0, 0, Value::Int(99));
    let second = shapefile(&ds, &path, &sync).unwrap();
    assert!(second.notes.is_empty(), "{:?}", second.notes);
    assert_eq!(read(&path).0.features.value(0, 0).to_value(), Value::Int(99));

    // All-NaN Z alongside finite M downgrades PolylineZ to PolylineM while keeping the measures.
    let path_m = dir.path().join("line_m.shp");
    let (mut ds, sync) = file(&path_m, GeometryType::Polyline, &[(line, zm(Some(&[1.0, f64::NAN, f64::NAN]), Some(&[10.0, 20.0, 30.0])))]);
    let shape = Shape::with_zm(ds.features.geometry(0).unwrap().into_owned(), ds.features.zm(0).unwrap().into_owned()).unwrap();
    let edited = crate::GeometryZ::of(&shape).delete_vertex(crate::VertexId::new(0, 0, 0)).unwrap().into_shape().unwrap();
    ds.features.set_shape(0, Some(edited), &mut ZmDrops::default());
    let published = shapefile(&ds, &path_m, &sync).unwrap();
    assert!(
        published.notes.iter().any(|n| n.as_str().ends_with("its shapes are now PolylineM, as the layer's are, and were PolylineZ")),
        "{:?}",
        published.notes
    );
    let (mut ds, sync) = read(&path_m);
    assert_eq!(ds.features.zm(0).as_deref(), zm(None, Some(&[20.0, 30.0])).as_ref());
    ds.features.set_value(0, 0, Value::Int(42));
    let second = shapefile(&ds, &path_m, &sync).unwrap();
    assert!(second.notes.is_empty(), "{:?}", second.notes);
    assert_eq!(read(&path_m).0.features.zm(0).as_deref(), zm(None, Some(&[20.0, 30.0])).as_ref());
}
