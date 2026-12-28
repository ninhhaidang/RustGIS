//! Heights (Z) and measures (M) through a GeoPackage (#726): written, and read back by the desktop's
//! reader and the browser's.

use super::GpkgSource;
use crate::source::{FeatureSource, Request, Shared, gpkg_mem::GpkgMemSource};
use crate::{Coord, Dataset, Feature, Geometry, GeometryType, Shape, Zm, ZmDrops, wkb};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

fn c(x: f64, y: f64) -> Coord {
    Coord::new(x, y)
}

fn ring(at: f64) -> Vec<Coord> {
    vec![c(at, 0.0), c(at + 5.0, 0.0), c(at + 5.0, 5.0), c(at, 0.0)]
}

fn write(rows: Vec<Option<Shape>>, kind: GeometryType) -> (tempfile::TempDir, PathBuf) {
    let mut ds = Dataset::new("t", kind, vec![]);
    for (i, shape) in rows.into_iter().enumerate() {
        ds.push(None, vec![]);
        ds.features.set_shape(i, shape, &mut ZmDrops::default());
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.gpkg");
    crate::io::write_path(&ds, &path).unwrap();
    (dir, path)
}

/// The rows as each reader gives them, whole, which are the same.
fn read(path: &Path) -> Vec<Feature> {
    let all = Request { extent: None, limit: usize::MAX, own: None };
    let own = GpkgSource::open(path, None).unwrap();
    let mem = GpkgMemSource::open_shared(Shared(std::sync::Arc::new(std::fs::read(path).unwrap())), None).unwrap();
    let [a, b] = [&own as &dyn FeatureSource, &mem].map(|src| {
        assert!(!src.info().zm_dropped);
        let batch = src.read(&all).unwrap();
        assert!(batch.notes.is_empty(), "{:?}", batch.notes);
        let mut chunks = Vec::new();
        src.visit_chunks(None, 1 << 20, &mut |chunk| {
            chunks.extend(chunk);
            Ok(())
        })
        .unwrap();
        let shapes = |rows: &[Feature]| rows.iter().map(|f| (f.geometry.clone(), f.zm().cloned())).collect::<Vec<_>>();
        assert_eq!(shapes(&batch.features), shapes(&chunks));
        batch.features
    });
    assert_eq!(a, b);
    a
}

fn declared(path: &Path) -> (i64, i64) {
    let conn = Connection::open(path).unwrap();
    conn.query_row("SELECT z, m FROM gpkg_geometry_columns", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

/// Each kind of geometry, of one part and of several, with heights, measures or both, a vertex
/// without one among them, comes back value for value, and the table says every row has them.
#[test]
fn every_shape_comes_back_with_its_heights_and_measures() {
    let shapes = [
        Geometry::Point(c(1.0, 2.0)),
        Geometry::MultiPoint(vec![c(1.0, 2.0), c(3.0, 4.0)]),
        Geometry::Line(vec![vec![c(5.0, 5.0), c(5.0, 5.0), c(5.0, 5.0)]]),
        Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 1.0)], vec![c(2.0, 2.0), c(3.0, 3.0), c(4.0, 4.0)]]),
        Geometry::Polygon(vec![vec![ring(0.0)], vec![ring(20.0)]]),
    ];
    for g in shapes {
        let n = g.coord_count();
        // 0 is a value; the second vertex, where there is one, has none.
        let list = |from: f64| (0..n).map(|i| if i == 1 { f64::NAN } else { from * i as f64 }).collect::<Vec<_>>();
        for (z, m) in [(true, false), (false, true), (true, true)] {
            let zm = Zm::new(z.then(|| list(-2.5)), m.then(|| list(100.0))).unwrap();
            let (_dir, path) = write(vec![Some(Shape::with_zm(g.clone(), zm.clone()).unwrap())], g.kind());
            assert_eq!(declared(&path), (i64::from(z), i64::from(m)));
            let rows = read(&path);
            assert_eq!(rows.len(), 1);
            assert_eq!((rows[0].geometry.as_ref(), rows[0].zm()), (Some(&g), Some(&zm)), "{g:?}");
        }
    }
}

/// Rows with and without heights: the table says they are optional, and each comes back as it was.
/// A row without a geometry has none to miss. A table in x and y says so.
#[test]
fn a_table_says_whether_none_some_or_all_have_them() {
    let flat = || Shape::flat(Geometry::Point(c(1.0, 1.0)));
    let tall = || Shape::with_zm(Geometry::Point(c(2.0, 2.0)), Zm::new(Some(vec![0.0]), None).unwrap()).unwrap();
    for (rows, wanted) in
        [(vec![Some(flat()), None], (0, 0)), (vec![Some(flat()), Some(tall())], (2, 0)), (vec![Some(tall()), None, Some(tall())], (1, 0))]
    {
        let had: Vec<_> = rows.iter().map(|s| s.as_ref().and_then(|s| s.zm().cloned())).collect();
        let (_dir, path) = write(rows, GeometryType::Point);
        assert_eq!(declared(&path), wanted);
        assert_eq!(read(&path).iter().map(|f| f.zm().cloned()).collect::<Vec<_>>(), had);
    }
}

/// A list with no value in it is no heights: it isn't written, nor does the table ask for any.
#[test]
fn heights_that_are_all_missing_are_none() {
    let shape = |z: Option<f64>, m: Option<f64>| {
        let list = |v: Option<f64>| v.map(|v| vec![v]);
        Some(Shape::with_zm(Geometry::Point(c(1.0, 1.0)), Zm::new(list(z), list(m)).unwrap()).unwrap())
    };
    for (row, wanted, kept) in [
        (shape(Some(f64::NAN), None), (0, 0), None),
        (shape(Some(f64::NAN), Some(f64::NAN)), (0, 0), None),
        (shape(Some(f64::NAN), Some(3.0)), (0, 1), Zm::new(None, Some(vec![3.0])).ok()),
        (shape(Some(2.0), Some(f64::NAN)), (1, 0), Zm::new(Some(vec![2.0]), None).ok()),
    ] {
        let (_dir, path) = write(vec![row], GeometryType::Point);
        assert_eq!(declared(&path), wanted);
        assert_eq!(read(&path)[0].zm(), kept.as_ref());
    }
}

/// WKB written by others: PostGIS's flags as well as ISO's thousands, big-endian, and a collection,
/// whose other kinds keep their own values. A value that isn't a number is none, and a geometry of
/// only those is in x and y.
#[test]
fn wkb_of_other_programs_gives_each_vertex_its_values() {
    let shape = |bytes: &[u8]| {
        let (shape, infinite) = wkb::shape(wkb::decode(bytes).unwrap(), bytes).unwrap();
        assert!(!infinite);
        shape
    };
    let point = |ty: u32, values: &[f64]| {
        let mut b = vec![0];
        b.extend(ty.to_be_bytes());
        values.iter().for_each(|v| b.extend(v.to_be_bytes()));
        b
    };
    let zm = |z: Option<f64>, m: Option<f64>| Zm::new(z.map(|z| vec![z]), m.map(|m| vec![m])).ok();
    for (ty, values, wanted) in [
        (1001, &[1.0, 2.0, 3.0][..], zm(Some(3.0), None)),
        (2001, &[1.0, 2.0, 4.0], zm(None, Some(4.0))),
        (3001, &[1.0, 2.0, 3.0, 4.0], zm(Some(3.0), Some(4.0))),
        (0x8000_0001, &[1.0, 2.0, 3.0], zm(Some(3.0), None)),
        (0x4000_0001, &[1.0, 2.0, 4.0], zm(None, Some(4.0))),
        (3001, &[1.0, 2.0, f64::NAN, 4.0], zm(None, Some(4.0))),
        (1, &[1.0, 2.0], None),
    ] {
        let read = shape(&point(ty, values));
        assert_eq!((read.geometry(), read.zm()), (&Geometry::Point(c(1.0, 2.0)), wanted.as_ref()), "{ty:#x}");
    }
    let line = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)]]);
    let heights = Zm::new(Some(vec![7.0, 8.0]), None).unwrap();
    let mut collection = vec![1];
    collection.extend(1007u32.to_le_bytes());
    collection.extend(3u32.to_le_bytes());
    collection.extend(point(1001, &[1.0, 2.0, 3.0]));
    collection.extend(wkb::encode_single_with(&line, Some(&heights)).unwrap());
    collection.extend(point(1001, &[4.0, 5.0, 6.0]));
    let kept = shape(&collection);
    assert_eq!(kept.zm().and_then(Zm::z), Some(&[3.0, 6.0][..]));
    let (others, lost) = wkb::other_kinds(&collection, kept.geometry(), true).unwrap().unwrap();
    assert!(!lost);
    assert_eq!(others, [Shape::with_zm(line, heights).unwrap()]);
    // What reading it needs room for holds the geometry twice and its values.
    let held = kept.held_bytes();
    assert!(wkb::shape_workspace(&collection) >= held, "{held}");
}

/// An infinite height or measure is read as missing, and each reader says how many features had
/// one, once; a file without any says nothing (which [`read`] checks).
#[test]
fn infinite_heights_and_measures_are_said() {
    let point = |z: f64, m: f64| {
        let mut b = vec![1];
        b.extend(3001u32.to_le_bytes());
        [1.0, 2.0, z, m].iter().for_each(|v| b.extend(v.to_le_bytes()));
        b
    };
    let flat = || Some(Shape::with_zm(Geometry::Point(c(1.0, 2.0)), Zm::new(Some(vec![3.0]), Some(vec![4.0])).unwrap()).unwrap());
    let (_dir, path) = write(vec![flat(), flat(), flat()], GeometryType::Point);
    let conn = Connection::open(&path).unwrap();
    // Without the triggers, which call functions only GeoPackage software defines.
    let triggers: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    triggers.iter().for_each(|t| conn.execute_batch(&format!("DROP TRIGGER \"{t}\"")).unwrap());
    let heights = |path: &Path| read(path).iter().map(|f| f.zm().cloned()).collect::<Vec<_>>();
    assert_eq!(heights(&path), vec![Zm::new(Some(vec![3.0]), Some(vec![4.0])).ok(); 3]);
    for (id, body) in [(1, point(f64::INFINITY, 4.0)), (2, point(f64::NEG_INFINITY, f64::INFINITY))] {
        let g = Geometry::Point(c(1.0, 2.0));
        conn.execute("UPDATE t SET geom = ?1 WHERE rowid = ?2", rusqlite::params![super::header_blob(&body, &g.extent(), 4326), id])
            .unwrap();
    }
    drop(conn);
    let wanted = [Zm::new(None, Some(vec![4.0])).ok(), None, Zm::new(Some(vec![3.0]), Some(vec![4.0])).ok()];
    let said = |notes: &crate::loss::Notes| {
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::DroppedZm));
        assert_eq!(notes[0].text, "2 features had infinite Z or M values (heights or measures), which are read as missing");
    };
    let all = Request { extent: None, limit: usize::MAX, own: None };
    let own = GpkgSource::open(&path, None).unwrap();
    let mem = GpkgMemSource::open_shared(Shared(std::sync::Arc::new(std::fs::read(&path).unwrap())), None).unwrap();
    for src in [&own as &dyn FeatureSource, &mem] {
        let batch = src.read(&all).unwrap();
        assert_eq!(batch.features.iter().map(|f| f.zm().cloned()).collect::<Vec<_>>(), wanted);
        said(&batch.notes);
        said(&src.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap().notes);
    }
    let table = super::edit::EditTable::open(&path, "t").unwrap();
    said(&table.read_editable(10).unwrap().notes);
}
