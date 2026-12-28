//! Heights (Z) and measures (M) through a GeoParquet (#726): written, and read back.

use super::*;
use crate::{Coord, Dataset, Geometry, ZmDrops};

fn c(x: f64, y: f64) -> Coord {
    Coord::new(x, y)
}

fn zm(z: Option<&[f64]>, m: Option<&[f64]>) -> Option<Zm> {
    Zm::new(z.map(<[f64]>::to_vec), m.map(<[f64]>::to_vec)).ok()
}

type Row = (Geometry, Option<Zm>);

fn layer(kind: GeometryType, rows: &[Row]) -> Dataset {
    let mut ds = Dataset::new("t", kind, vec![]);
    for (i, (geometry, zm)) in rows.iter().enumerate() {
        ds.push(Some(geometry.clone()), vec![]);
        if let Some(zm) = zm {
            ds.features.set_shape(i, Some(Shape::with_zm(geometry.clone(), zm.clone()).unwrap()), &mut ZmDrops::default());
        }
    }
    ds
}

fn written(version: GeoParquetVersion, ds: &Dataset) -> Vec<u8> {
    let layout = ParquetLayout { version, ..Default::default() };
    let rows: Vec<Feature> = ds.features.rows().map(|r| Feature::with_shape(r.id(), shape_of(r), vec![])).collect();
    write_features_laid(layout, ds.geometry_type, &ds.fields, Crs::LonLat.into(), Vec::new(), &mut |add| add(&rows)).unwrap().0
}

fn shape_of(row: crate::RowRef<'_>) -> Option<Shape> {
    let geometry = row.geometry()?.into_owned();
    Some(match row.zm() {
        Some(zm) => Shape::with_zm(geometry, zm.into_owned()).unwrap(),
        None => Shape::flat(geometry),
    })
}

/// The rows of `bytes`, the same read whole, of an area, complete of an area, and a chunk at a time
/// with an area and without one.
fn read(bytes: Vec<u8>) -> Vec<Row> {
    let src = ParquetSource::open_bytes(bytes, "t").unwrap();
    assert!(!src.info().zm_dropped && src.info().notes.is_empty(), "{:?}", src.info().notes);
    let rows =
        |features: Vec<Feature>| -> Vec<Row> { features.into_iter().map(|f| (f.geometry.clone().unwrap(), f.zm().cloned())).collect() };
    let world = Extent::new(-180.0, -90.0, 180.0, 90.0);
    let area = Request { extent: Some(world), limit: 1000, own: None };
    let whole = rows(src.read(&Request::all()).unwrap().features);
    assert_eq!(rows(src.read(&area).unwrap().features), whole);
    assert_eq!(rows(src.read_complete_extent(&area).unwrap().features), whole);
    for extent in [None, Some(world)] {
        let mut chunks = Vec::new();
        src.visit_chunks(extent, 1 << 20, &mut |chunk| {
            chunks.extend(chunk);
            Ok(())
        })
        .unwrap();
        assert_eq!(rows(chunks), whole);
    }
    whole
}

/// What the `geo` metadata gives of the geometry column, and the geometry types and the ranges of
/// heights and measures by its row group's statistics.
fn says(bytes: &[u8]) -> (serde_json::Value, Vec<i32>, [Option<f64>; 4]) {
    let reader = SerializedFileReader::new(Bytes::from(bytes.to_vec())).unwrap();
    let md = reader.metadata();
    let geo = md.file_metadata().key_value_metadata().unwrap().iter().find(|kv| kv.key == "geo").unwrap().value.clone().unwrap();
    let geo: serde_json::Value = serde_json::from_str(&geo).unwrap();
    let Some(stats) = md.row_group(0).column(0).geo_statistics() else {
        return (geo["columns"]["geometry"].clone(), vec![], [None; 4]);
    };
    let b = stats.bounding_box().unwrap();
    let ranges = [b.get_zmin(), b.get_zmax(), b.get_mmin(), b.get_mmax()];
    (geo["columns"]["geometry"].clone(), stats.geospatial_types().cloned().unwrap_or_default(), ranges)
}

/// Heights come back value for value from both versions, 0 and a missing one among them, across parts
/// and rings, and measures from 2.0; a feature without any comes back without. The file says what it
/// holds: the types, and the box with the range of its heights.
#[test]
fn heights_and_measures_come_back() {
    let nan = f64::NAN;
    let ring = |x: f64| vec![c(x, 0.0), c(x + 1.0, 0.0), c(x + 1.0, 1.0), c(x, 0.0)];
    let lines = Geometry::Line(vec![vec![c(1.0, 0.0), c(1.0, 0.0)], vec![c(2.0, 2.0), c(3.0, 3.0), c(4.0, 4.0)]]);
    let point = |x: f64| Geometry::Point(c(x, 1.0));
    let cases: [(GeometryType, Vec<Row>); 3] = [
        (
            GeometryType::Point,
            vec![
                (point(1.0), None),
                (point(2.0), zm(Some(&[0.0]), None)),
                (point(3.0), zm(None, Some(&[7.0]))),
                (Geometry::MultiPoint(vec![c(4.0, 0.0), c(5.0, 0.0)]), zm(Some(&[-1.5, nan]), Some(&[1.0, 2.0]))),
            ],
        ),
        (GeometryType::Polyline, vec![(lines, zm(Some(&[0.0, -12.5, nan, 3.0, 4.0]), None))]),
        (
            GeometryType::Polygon,
            vec![(Geometry::Polygon(vec![vec![ring(0.0)], vec![ring(5.0)]]), zm(Some(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]), None))],
        ),
    ];
    for (kind, rows) in &cases {
        let ds = layer(*kind, rows);
        assert_eq!(&read(written(GeoParquetVersion::V2_0, &ds)), rows);
        // 1.1 has no place for measures: the heights beside them are kept.
        let heights: Vec<Row> = rows.iter().map(|(g, held)| (g.clone(), held.as_ref().and_then(|held| zm(held.z(), None)))).collect();
        assert_eq!(read(written(GeoParquetVersion::V1_1, &ds)), heights);
        assert_eq!(write(&ds).unwrap(), written(GeoParquetVersion::V1_1, &layer(*kind, &heights)));
    }
    let points = layer(cases[0].0, &cases[0].1);
    let (column, types, ranges) = says(&written(GeoParquetVersion::V1_1, &points));
    assert_eq!(column["geometry_types"], serde_json::json!(["MultiPoint Z", "Point", "Point Z"]));
    assert_eq!(column["bbox"], serde_json::json!([1.0, 0.0, -1.5, 5.0, 1.0, 0.0]));
    assert_eq!((types, ranges), (vec![], [None; 4]));
    let (column, types, ranges) = says(&written(GeoParquetVersion::V2_0, &points));
    assert_eq!(column["geometry_types"], serde_json::json!(["MultiPoint ZM", "Point", "Point M", "Point Z"]));
    assert_eq!(column["bbox"], serde_json::json!([1.0, 0.0, -1.5, 1.0, 5.0, 1.0, 0.0, 7.0]));
    assert_eq!((types, ranges), (vec![1, 1001, 2001, 3004], [Some(-1.5), Some(0.0), Some(1.0), Some(7.0)]));
    // Measures without heights: the box has no place for them, the statistics do.
    let measured = layer(GeometryType::Point, &[(point(3.0), zm(None, Some(&[7.0])))]);
    let (column, types, ranges) = says(&written(GeoParquetVersion::V2_0, &measured));
    assert_eq!(column["bbox"], serde_json::json!([3.0, 1.0, 3.0, 1.0]));
    assert_eq!((types, ranges), (vec![2001], [None, None, Some(7.0), Some(7.0)]));
    // Its box of four ranges is read by its x and y.
    let src = ParquetSource::open_bytes(written(GeoParquetVersion::V2_0, &points), "t").unwrap();
    assert_eq!(src.info().extent, Extent::new(1.0, 0.0, 5.0, 1.0));
}

/// A layer converted to another system for its file keeps each vertex's height; one in x and y is
/// said to be so.
#[test]
fn a_converted_layer_keeps_its_heights() {
    let line = Geometry::Line(vec![vec![c(3.0, 48.0), c(3.1, 48.1)]]);
    let heights = zm(Some(&[35.0, 0.0]), None);
    let ds = layer(GeometryType::Polyline, &[(line.clone(), heights.clone()), (line.clone(), None)]);
    let path = std::env::temp_dir().join(format!("rustgis-parquet-zm-{}.parquet", std::process::id()));
    crate::io::write_path_in(&ds, &path, Crs::from_epsg(32631).unwrap()).unwrap();
    let (back, _) = crate::io::read_path(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(back.features.rows().map(|r| r.zm().map(std::borrow::Cow::into_owned)).collect::<Vec<_>>(), [heights, None]);
    let (column, ..) = says(&written(GeoParquetVersion::V1_1, &layer(GeometryType::Polyline, &[(line, None)])));
    assert_eq!(column["geometry_types"], serde_json::json!(["MultiLineString"]));
    assert_eq!(column["bbox"], serde_json::json!([3.0, 48.0, 3.1, 48.1]));
}

/// An infinite height is read as missing, and each read says how many features had one.
#[test]
fn infinite_heights_are_said() {
    let point = |x: f64| Geometry::Point(c(x, 1.0));
    let odd = f64::from_le_bytes([0x11, 0x92, 0x23, 0xa4, 0x35, 0xb6, 0x47, 0x40]);
    let rows = [(point(1.0), zm(Some(&[odd]), None)), (point(2.0), zm(Some(&[2.0]), None))];
    let mut bytes = written(GeoParquetVersion::V1_1, &layer(GeometryType::Point, &rows));
    assert_eq!(read(bytes.clone()), rows);
    // A page this small holds the bytes as they are, compressed or not.
    let at = bytes.windows(8).position(|w| w == odd.to_le_bytes()).unwrap();
    bytes[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
    let src = ParquetSource::open_bytes(bytes, "t").unwrap();
    let world = Extent::new(-180.0, -90.0, 180.0, 90.0);
    let whole = src.read(&Request::all()).unwrap();
    assert_eq!(whole.features.iter().filter(|f| f.zm().is_none()).count(), 1);
    let area = src.read_complete_extent(&Request { extent: Some(world), limit: 1000, own: None }).unwrap();
    let chunks = [None, Some(world)].map(|extent| src.visit_chunks(extent, 1 << 20, &mut |_| Ok(())).unwrap().notes);
    // Of three features a sample of one keeps the first: only its infinite height is said.
    let sampled = |broken: usize| {
        // No two share an end, so that a compressed page still holds each as it is.
        let second = f64::from_le_bytes([0x5d, 0x3e, 0xc1, 0x78, 0x9b, 0xe2, 0x56, 0x3f]);
        let third = f64::from_le_bytes([0xf7, 0x6a, 0x84, 0x1f, 0xd3, 0x2c, 0x69, 0xc0]);
        let rows = [odd, second, third].map(|z| (point(1.0), zm(Some(&[z]), None)));
        let mut bytes = written(GeoParquetVersion::V1_1, &layer(GeometryType::Point, &rows));
        let value = rows[broken].1.as_ref().unwrap().z().unwrap()[0].to_le_bytes();
        let at = bytes.windows(8).position(|w| w == value).unwrap();
        bytes[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
        let src = ParquetSource::open_bytes(bytes, "t").unwrap();
        let read = src.read(&Request { extent: Some(Extent::new(0.5, 0.5, 1.5, 1.5)), limit: 1, own: None }).unwrap();
        assert_eq!((read.features.len(), read.features[0].id, read.matched), (1, 1, 3));
        read.notes
    };
    assert!(sampled(1).is_empty());
    for notes in [whole.notes, area.notes, sampled(0)].into_iter().chain(chunks) {
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::DroppedZm));
        assert!(notes[0].starts_with("1 feature had infinite Z or M values"), "{notes:?}");
    }
}
