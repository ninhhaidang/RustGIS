//! Heights (Z) and measures (M) through a FlatGeobuf (#726): written, and read back.

use super::super::open_shared;
use super::*;
use crate::{Coord, Dataset, Geometry, ZmDrops};

fn c(x: f64, y: f64) -> Coord {
    Coord::new(x, y)
}

fn zm(z: Option<&[f64]>, m: Option<&[f64]>) -> Option<Zm> {
    Zm::new(z.map(<[f64]>::to_vec), m.map(<[f64]>::to_vec)).ok()
}

fn layer(kind: GeometryType, rows: &[(Geometry, Option<Zm>)]) -> Dataset {
    let mut ds = Dataset::new("t", kind, vec![]);
    for (i, (geometry, zm)) in rows.iter().enumerate() {
        ds.push(Some(geometry.clone()), vec![]);
        if let Some(zm) = zm {
            ds.features.set_shape(i, Some(Shape::with_zm(geometry.clone(), zm.clone()).unwrap()), &mut ZmDrops::default());
        }
    }
    ds
}

/// The rows of `bytes` read whole and a chunk at a time, which are the same, in the order of `x`
/// (the index reorders them).
fn read(bytes: Vec<u8>) -> Vec<(Geometry, Option<Zm>)> {
    let src = open_shared("t.fgb", Arc::new(bytes), None).unwrap();
    assert!(!src.info().zm_dropped && src.info().notes.is_empty(), "{:?}", src.info().notes);
    let rows = |features: Vec<Feature>| {
        let mut rows: Vec<_> = features.into_iter().map(|f| (f.geometry.clone().unwrap(), f.zm().cloned())).collect();
        rows.sort_by(|(a, _), (b, _)| a.extent().min_x.total_cmp(&b.extent().min_x));
        rows
    };
    let whole = src.read(&Request { extent: None, limit: usize::MAX, own: None }).unwrap();
    assert_eq!(whole.skipped, 0);
    let mut chunks = Vec::new();
    src.visit_chunks(None, 1 << 20, &mut |chunk| {
        chunks.extend(chunk);
        Ok(())
    })
    .unwrap();
    let whole = rows(whole.features);
    assert_eq!(whole, rows(chunks));
    whole
}

fn header(bytes: &[u8]) -> (bool, bool) {
    let reader = open_reader(Cursor::new(bytes)).unwrap();
    (reader.header().has_z(), reader.header().has_m())
}

/// Heights and measures come back value for value, 0 and a missing one among them, across parts and
/// rings. A file where only some features have them says it has them; the features without any
/// come back without, not at 0. A layer in x and y is written as before.
#[test]
fn heights_and_measures_come_back() {
    let ring = |x: f64| vec![c(x, 0.0), c(x + 1.0, 0.0), c(x + 1.0, 1.0), c(x, 0.0)];
    let point = |x: f64| Geometry::Point(c(x, 1.0));
    let lines = Geometry::Line(vec![vec![c(1.0, 0.0), c(1.0, 0.0)], vec![c(2.0, 2.0), c(3.0, 3.0), c(4.0, 4.0)]]);
    let polygons = Geometry::Polygon(vec![vec![ring(0.0)], vec![ring(5.0)]]);
    let nan = f64::NAN;
    let cases = [
        // The first heights come after a feature without, and the first measures after those.
        (
            GeometryType::Point,
            vec![(point(1.0), None), (point(2.0), zm(Some(&[0.0]), None)), (point(3.0), zm(None, Some(&[7.0])))],
            (true, true),
        ),
        // Points and multipoints together start the file again too.
        (
            GeometryType::Point,
            vec![(point(1.0), None), (Geometry::MultiPoint(vec![c(2.0, 0.0), c(3.0, 0.0)]), zm(Some(&[-1.5, nan]), Some(&[1.0, 2.0])))],
            (true, true),
        ),
        (
            GeometryType::Polyline,
            vec![
                (lines.clone(), zm(Some(&[0.0, -12.5, nan, 3.0, 4.0]), None)),
                (Geometry::Line(vec![vec![c(8.0, 0.0), c(9.0, 0.0)]]), None),
            ],
            (true, false),
        ),
        (GeometryType::Polygon, vec![(polygons, zm(None, Some(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0])))], (false, true)),
        (GeometryType::Polyline, vec![(lines, None)], (false, false)),
    ];
    for (kind, rows, says) in cases {
        let bytes = write_in(&layer(kind, &rows), Crs::LonLat).unwrap();
        assert_eq!(header(&bytes), says, "{rows:?}");
        assert_eq!(read(bytes), rows);
    }
}

/// A file that says its geometries have heights, with one that gives none: it is read in x and y.
/// Its heights aren't 0.
#[test]
fn a_geometry_without_the_heights_its_file_says_has_none() {
    use flatgeobuf::{FgbWriter, FgbWriterOptions};
    let options = FgbWriterOptions { has_z: true, ..Default::default() };
    let mut w = FgbWriter::create_with_options("t", GeometryKind::Point, options).unwrap();
    let flat = Geometry::Point(c(1.0, 1.0));
    let tall = Geometry::Point(c(2.0, 1.0));
    let heights = zm(Some(&[5.0]), None);
    w.add_feature_geom(geozero::wkb::Wkb(wkb::encode(&flat)), |_| {}).unwrap();
    w.add_feature_geom(geozero::wkb::Wkb(wkb::encode_with(&tall, heights.as_ref())), |_| {}).unwrap();
    let mut bytes = Vec::new();
    w.write(&mut bytes).unwrap();
    assert_eq!(read(bytes), [(flat, None), (tall, heights)]);
}

/// The browser's writer counts the values a file has for a feature without any.
#[test]
fn filled_values_are_counted() {
    let both = Dims { z: true, m: true };
    let (tall, measured) = (zm(Some(&[1.0, 2.0]), None), zm(Some(&[1.0, 2.0]), Some(&[3.0, 4.0])));
    let counted = [None, tall.as_ref(), measured.as_ref()].map(|zm| filled_bytes(zm, both, 2));
    assert_eq!(counted, [32, 16, 0]);
    assert_eq!(filled_bytes(None, Dims::default(), 2), 0);
}

/// An infinite height is read as missing, and each read says how many features had one.
#[test]
fn infinite_heights_are_said() {
    let point = |x: f64| Geometry::Point(c(x, 1.0));
    let rows = [(point(1.0), zm(Some(&[1234.5]), None)), (point(2.0), zm(Some(&[2.0]), None))];
    let mut bytes = write_in(&layer(GeometryType::Point, &rows), Crs::LonLat).unwrap();
    assert_eq!(read(bytes.clone()), rows);
    let at = bytes.windows(8).position(|w| w == 1234.5f64.to_le_bytes()).unwrap();
    bytes[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
    let src = open_shared("t.fgb", Arc::new(bytes), None).unwrap();
    let whole = src.read(&Request { extent: None, limit: usize::MAX, own: None }).unwrap();
    assert_eq!(whole.features.iter().filter(|f| f.zm().is_none()).count(), 1);
    let near = src.read(&Request { extent: Some(Extent::new(0.5, 0.5, 1.5, 1.5)), limit: 10, own: None }).unwrap();
    let chunks = src.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap();
    // Without its index, an extent is sampled as it is read: a feature the sample leaves out again
    // isn't counted.
    let sampled = |infinite: [bool; 3]| {
        let rows = infinite.map(|_| (point(1.0), zm(Some(&[1234.5]), None)));
        let mut bytes = Vec::new();
        let options = flatgeobuf::FgbWriterOptions { has_z: true, write_index: false, ..Default::default() };
        let mut w = flatgeobuf::FgbWriter::create_with_options("t", GeometryKind::Point, options).unwrap();
        for (geometry, zm) in &rows {
            w.add_feature_geom(geozero::wkb::Wkb(wkb::encode_with(geometry, zm.as_ref())), |_| {}).unwrap();
        }
        w.write(&mut bytes).unwrap();
        let places: Vec<usize> = (0..bytes.len() - 7).filter(|&i| bytes[i..i + 8] == 1234.5f64.to_le_bytes()).collect();
        assert_eq!(places.len(), 3);
        for (at, _) in places.into_iter().zip(infinite).filter(|(_, infinite)| *infinite) {
            bytes[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
        }
        let src = open_shared("t.fgb", Arc::new(bytes), None).unwrap();
        let read = src.read(&Request { extent: Some(Extent::new(0.5, 0.5, 1.5, 1.5)), limit: 1, own: None }).unwrap();
        assert_eq!((read.features.len(), read.matched), (1, 3));
        read.notes
    };
    assert!(sampled([false, true, false]).is_empty());
    for notes in [whole.notes, near.notes, chunks.notes, sampled([true, true, false])] {
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::DroppedZm));
        assert!(notes[0].starts_with("1 feature had infinite Z or M values"), "{notes:?}");
    }
}
