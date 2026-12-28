//! Heights (Z) and measures (M) through a Shapefile (#726): written, and read back whole and in place.

use super::*;
use crate::{Dataset, ZmDrops};

fn c(x: f64, y: f64) -> Coord {
    Coord::new(x, y)
}

fn zm(z: Option<&[f64]>, m: Option<&[f64]>) -> Option<crate::Zm> {
    crate::Zm::new(z.map(<[f64]>::to_vec), m.map(<[f64]>::to_vec)).ok()
}

type Rows = Vec<(Geometry, Option<crate::Zm>)>;

fn layer(kind: GeometryType, rows: &[(Geometry, Option<crate::Zm>)]) -> Dataset {
    let mut ds = Dataset::new("t", kind, vec![Field::new("n", FieldType::Integer)]);
    for (i, (geometry, zm)) in rows.iter().enumerate() {
        ds.push(Some(geometry.clone()), vec![Value::Int(i as i64)]);
        if let Some(zm) = zm {
            ds.features.set_shape(i, Some(Shape::with_zm(geometry.clone(), zm.clone()).unwrap()), &mut ZmDrops::default());
        }
    }
    ds
}

/// The rows of the Shapefile at `path` read whole, in place and a chunk at a time, which are the
/// same, with nothing said of heights; and how many shapes each skipped.
fn read(path: &Path) -> (Rows, usize) {
    let rows = |features: &[Feature]| {
        features.iter().map(|f| (f.geometry.clone().unwrap(), f.as_row().zm().map(std::borrow::Cow::into_owned))).collect::<Rows>()
    };
    let (whole, report) = crate::io::read_path(path).unwrap();
    assert!(!whole.zm_dropped && !report.messages.iter().any(|m| m.contains("Z or M")), "{:?}", report.messages);
    let whole = rows(&whole.features.into_vec());
    let src = ShpSource::open_path(path, "t").unwrap();
    assert!(!src.info().zm_dropped && !src.info().notes.iter().any(|n| n.contains("Z or M")), "{:?}", src.info().notes);
    let batch = src.read(&Request { extent: None, limit: usize::MAX, own: None }).unwrap();
    assert_eq!((rows(&batch.features), batch.skipped), (whole.clone(), report.skipped));
    let mut chunks = Vec::new();
    src.visit_chunks(None, 1 << 20, &mut |chunk| {
        chunks.extend(chunk);
        Ok(())
    })
    .unwrap();
    assert_eq!(rows(&chunks), whole);
    // As a whole materialization reads them, its memory counted.
    let (kept, _) = crate::source::materialize(&src).unwrap();
    assert_eq!(rows(&kept.features.into_vec()), whole);
    (whole, report.skipped)
}

/// The type a `.shp` says its shapes have, and that of each of its records.
fn types(path: &Path) -> (i32, Vec<i32>) {
    let bytes = std::fs::read(path).unwrap();
    let (mut at, mut records) = (100, Vec::new());
    while at < bytes.len() {
        records.push(le_i32(&bytes, at + 8).unwrap());
        at += 8 + 2 * i32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
    }
    (le_i32(&bytes, 32).unwrap(), records)
}

/// Heights and measures come back value for value, 0 among them, across parts and rings, from the
/// `.shp` and from a zip. The file has one type: a feature without any beside those with them comes
/// back without, not at 0, and is said.
#[test]
fn heights_and_measures_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let nan = f64::NAN;
    let point = |x: f64| Geometry::Point(c(x, 1.0));
    // Clockwise and closed, as the format has an outer ring, so the vertices come back in order.
    let ring = |x: f64| vec![c(x, 0.0), c(x, 1.0), c(x + 1.0, 1.0), c(x, 0.0)];
    let lines = Geometry::Line(vec![vec![c(1.0, 0.0), c(1.0, 0.0)], vec![c(2.0, 2.0), c(3.0, 3.0), c(4.0, 4.0)]]);
    let polygons = Geometry::Polygon(vec![vec![ring(0.0)], vec![ring(5.0)]]);
    let eight = [0.0, 1.0, 2.0, 0.0, 4.0, -5.5, 6.0, 4.0];
    let pair = Geometry::MultiPoint(vec![c(2.0, 0.0), c(3.0, 0.0)]);
    let cases: [(GeometryType, Rows, i32, usize); 9] = [
        (GeometryType::Point, vec![(point(1.0), zm(Some(&[0.0]), None)), (point(2.0), zm(Some(&[-3.5]), None))], 11, 0),
        (GeometryType::Point, vec![(point(1.0), None), (point(2.0), zm(Some(&[0.0]), None)), (point(3.0), zm(None, Some(&[7.0])))], 11, 2),
        // A missing measure has its own value in the format, so nothing is said of it.
        (GeometryType::Point, vec![(point(1.0), zm(None, Some(&[0.0]))), (point(2.0), None)], 21, 0),
        (GeometryType::Point, vec![(pair.clone(), zm(Some(&[-1.5, nan]), Some(&[1.0, 2.0])))], 18, 1),
        (GeometryType::Point, vec![(pair, zm(None, Some(&[nan, 2.0])))], 28, 0),
        (GeometryType::Polyline, vec![(lines.clone(), zm(Some(&[0.0, -12.5, 9.0, 3.0, 4.0]), None))], 13, 0),
        (GeometryType::Polyline, vec![(lines.clone(), zm(None, Some(&[0.0, nan, 2.0, 3.0, 4.0]))), (lines.clone(), None)], 23, 0),
        (GeometryType::Polygon, vec![(polygons.clone(), zm(Some(&eight), Some(&eight))), (polygons, None)], 15, 1),
        (GeometryType::Polyline, vec![(lines, None)], 3, 0),
    ];
    for (i, (kind, rows, says, heightless)) in cases.into_iter().enumerate() {
        let ds = layer(kind, &rows);
        let path = dir.path().join(format!("t{i}.shp"));
        let shp_written = crate::io::write_path_compared(&ds, &path, crate::raster::Crs::LonLat, &Default::default()).unwrap();
        assert_eq!(types(&path), (says, vec![says; rows.len()]), "{rows:?}");
        assert_eq!(read(&path), (rows.clone(), 0));
        let zipped = dir.path().join(format!("t{i}.zip"));
        let zip_written = crate::io::write_path_compared(&ds, &zipped, crate::raster::Crs::LonLat, &Default::default()).unwrap();
        let (back, _) = crate::io::read_path(&zipped).unwrap();
        let back: Rows =
            back.features.rows().map(|r| (r.geometry().unwrap().into_owned(), r.zm().map(std::borrow::Cow::into_owned))).collect();
        assert_eq!(back, rows);
        let (_, _, bytes_notes, _) = crate::io::write_bytes_noted_within(
            &ds,
            "zip",
            crate::raster::Crs::LonLat,
            "t.zip",
            Default::default(),
            &crate::capped::Limit::none(),
        )
        .unwrap();
        for (target, notes) in [
            (path.to_string_lossy().into_owned(), shp_written.notes),
            (zipped.to_string_lossy().into_owned(), zip_written.notes),
            ("t.zip".to_string(), bytes_notes),
        ] {
            let expected = format!("{target}: {heightless} feature(s) have vertices without a height");
            assert_eq!(notes.len(), usize::from(heightless > 0), "{notes:?}");
            assert!(notes.iter().all(|n| n.loss.is_none() && n.text.starts_with(&expected)), "{notes:?}");
        }
    }
}

/// A ring written the other way round and closed, and one after a vertex and a part left out: each
/// height is still its vertex's.
#[test]
fn a_height_stays_with_its_vertex_as_rings_are_turned_and_parts_left_out() {
    let dir = tempfile::tempdir().unwrap();
    // Each height is the vertex's x and y in one number, which no other vertex has.
    let height = |c: Coord| c.x * 10.0 + c.y;
    let heights = |g: &Geometry| {
        let mut z = Vec::new();
        g.for_each_coord(|c| z.push(if c.is_finite() { height(c) } else { -1.0 }));
        zm(Some(&z), Some(&z))
    };
    let bad = c(f64::NAN, 1.0);
    let open = vec![c(0.0, 0.0), c(8.0, 0.0), bad, c(8.0, 8.0), c(0.0, 8.0)];
    let hole = vec![c(1.0, 1.0), c(1.0, 2.0), c(2.0, 2.0), c(2.0, 1.0)];
    let short = vec![c(5.0, 5.0), c(6.0, 6.0)];
    let polygon = Geometry::Polygon(vec![vec![open.clone(), short.clone(), hole.clone()], vec![short.clone(), hole], vec![open.clone()]]);
    let line = Geometry::Line(vec![vec![c(9.0, 9.0)], open, short]);
    for (kind, g) in [(GeometryType::Polygon, polygon), (GeometryType::Polyline, line)] {
        let path = dir.path().join("t.shp");
        crate::io::write_path(&layer(kind, &[(g.clone(), heights(&g))]), &path).unwrap();
        let (rows, _) = read(&path);
        let [(geometry, Some(values))] = rows.as_slice() else { panic!("{rows:?}") };
        let mut at = Vec::new();
        geometry.for_each_coord(|c| at.push(height(c)));
        assert!(at.len() > 5);
        assert_eq!((values.z(), values.m()), (Some(at.as_slice()), Some(at.as_slice())));
    }
}

/// The `.shp` is byte for byte the one the `shapefile` crate writes of the same heights and measures,
/// its ranges and header too.
#[test]
fn heights_and_measures_are_laid_out_as_the_crate_lays_them_out() {
    let dir = tempfile::tempdir().unwrap();
    let parts =
        [vec![(1.0, 2.0, -3.0, 40.0), (3.0, 4.0, 5.0, 0.0)], vec![(5.0, 6.0, 0.0, -7.0), (7.0, 8.0, 9.5, 10.0), (0.0, 1.0, 2.0, 3.0)]];
    let g = Geometry::Line(parts.iter().map(|p| p.iter().map(|v| c(v.0, v.1)).collect()).collect());
    let list = |of: fn(&(f64, f64, f64, f64)) -> f64| parts.iter().flatten().map(of).collect::<Vec<_>>();
    let ours = dir.path().join("ours.shp");
    crate::io::write_path(&layer(GeometryType::Polyline, &[(g, zm(Some(&list(|v| v.2)), Some(&list(|v| v.3))))]), &ours).unwrap();
    let theirs = shapefile::PolylineZ::with_parts(
        parts.iter().map(|p| p.iter().map(|v| shapefile::PointZ::new(v.0, v.1, v.2, v.3)).collect()).collect(),
    );
    let mut bytes = std::io::Cursor::new(Vec::new());
    let mut w = shapefile::ShapeWriter::new(&mut bytes);
    w.write_shape(&theirs).unwrap();
    w.finalize().unwrap();
    drop(w);
    assert_eq!(std::fs::read(ours).unwrap(), bytes.into_inner());
}

/// A record too short for the heights its type says it has isn't read in x and y alone: it is
/// counted as a shape that can't be read. One whose heights are no numbers, or no data, has none.
#[test]
fn a_record_without_the_heights_its_type_says_is_counted() {
    let record = |kind: i32, values: &[f64]| {
        let mut c = kind.to_le_bytes().to_vec();
        values.iter().for_each(|v| c.extend(v.to_le_bytes()));
        c
    };
    let values = |c: &[u8]| with_values(parse_shape(c).unwrap().unwrap(), c).unwrap().map(|(s, _)| s.zm().cloned());
    // Allocation failure propagates as an outer DataError rather than skipping the record.
    assert!(with_values_from(Geometry::Point(c(1.0, 2.0)), usize::MAX, || std::iter::once((1.0, 2.0))).is_err());
    assert_eq!(values(&record(11, &[1.0, 2.0])), Err(()));
    assert_eq!(values(&record(11, &[1.0, 2.0, 3.0])), Ok(zm(Some(&[3.0]), None)));
    assert_eq!(values(&record(11, &[1.0, 2.0, f64::INFINITY, -1e39])), Ok(None));
    assert_eq!(values(&record(21, &[1.0, 2.0])), Err(()));
    assert_eq!(values(&record(21, &[1.0, 2.0, 0.0])), Ok(zm(None, Some(&[0.0]))));
    let line = |kind: i32, first: i32, rest: &[f64]| {
        let mut c = record(kind, &[0.0; 4]);
        [1, 3, first].iter().for_each(|n: &i32| c.extend(n.to_le_bytes()));
        [0.0, 0.0, 1.0, 1.0, 2.0, 2.0].iter().chain(rest).for_each(|v: &f64| c.extend(v.to_le_bytes()));
        c
    };
    assert_eq!(values(&line(13, 0, &[0.0; 4])), Err(()));
    assert_eq!(values(&line(23, 0, &[])), Ok(None));
    let both = [5.0, 7.0, 5.0, 6.0, 7.0, 1.0, 3.0, 1.0, 2.0, 3.0];
    assert_eq!(values(&line(13, 0, &both)), Ok(zm(Some(&[5.0, 6.0, 7.0]), Some(&[1.0, 2.0, 3.0]))));
    // The first part starts at the second vertex: the first is no part's, nor its height.
    assert_eq!(values(&line(13, 1, &both)), Ok(zm(Some(&[6.0, 7.0]), Some(&[2.0, 3.0]))));

    // In a file: the shape after it keeps its height, whichever way the file is read.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.shp");
    let rows: Rows = (0..2).map(|i| (Geometry::Point(c(f64::from(i), 1.0)), zm(Some(&[5.0]), None))).collect();
    crate::io::write_path(&layer(GeometryType::Point, &rows), &path).unwrap();
    // The first record cut to its type, x and y, in the `.shp` (its length, and the file's) and in the
    // `.shx` (its length, and the second record's place).
    let edit = |ext: &str, change: &dyn Fn(&mut Vec<u8>)| {
        let file = path.with_extension(ext);
        let mut bytes = std::fs::read(&file).unwrap();
        change(&mut bytes);
        std::fs::write(file, bytes).unwrap();
    };
    let words = |bytes: &mut Vec<u8>, at: usize, n: usize| bytes[at..at + 4].copy_from_slice(&i32::try_from(n).unwrap().to_be_bytes());
    edit("shp", &|bytes| {
        let cut = 2 * i32::from_be_bytes(bytes[104..108].try_into().unwrap()) as usize;
        bytes.drain(128..108 + cut);
        words(bytes, 104, 10);
        let len = bytes.len() / 2;
        words(bytes, 24, len);
    });
    edit("shx", &|bytes| {
        words(bytes, 104, 10);
        words(bytes, 108, 128 / 2);
    });
    assert_eq!(read(&path), (rows[1..].to_vec(), 1));

    // A truncated PointZ with NaN X/Y is also skipped as unreadable, matching the whole-file read.
    edit("shp", &|bytes| {
        bytes[112..120].copy_from_slice(&f64::NAN.to_le_bytes());
    });
    assert_eq!(read(&path), (rows[1..].to_vec(), 1));
}

/// An infinite height is read as missing and said, whichever way the file is read; the format's own
/// "no data" (below -1e38) isn't.
#[test]
fn infinite_heights_are_said() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.shp");
    let point = |x: f64| Geometry::Point(c(x, 1.0));
    let rows = [(point(1.0), zm(Some(&[1234.5]), None)), (point(2.0), zm(Some(&[2.0]), None))];
    crate::io::write_path(&layer(GeometryType::Point, &rows), &path).unwrap();
    let written = std::fs::read(&path).unwrap();
    // The second match, if any, is the header's range; the record's own is after it.
    let at = 100 + written[100..].windows(8).position(|w| w == 1234.5f64.to_le_bytes()).unwrap();
    for (value, said) in [(f64::INFINITY, 1), (f64::NEG_INFINITY, 1), (-1e39, 0)] {
        let mut bytes = written.clone();
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        let (whole, report) = crate::io::read_path(&path).unwrap();
        assert_eq!(whole.features.rows().filter(|f| f.zm().is_none()).count(), 1);
        let src = ShpSource::open_path(&path, "t").unwrap();
        let read = src.read(&Request { extent: None, limit: usize::MAX, own: None }).unwrap();
        let near = src.read(&Request { extent: Some(Extent::new(0.5, 0.5, 1.5, 1.5)), limit: 10, own: None }).unwrap();
        let chunks = src.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap();
        for notes in [report.messages, read.notes, near.notes, chunks.notes] {
            let notes: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).collect();
            assert_eq!(notes.len(), said, "{value}: {notes:?}");
            assert!(notes.iter().all(|n| n.starts_with("1 feature had infinite Z or M values")), "{notes:?}");
        }
    }

    // NaN X with +inf Z: counted as infinite Z/M on every read route (whole, read, chunks, materialize).
    let mut nan_xy = written.clone();
    nan_xy[112..120].copy_from_slice(&f64::NAN.to_le_bytes());
    nan_xy[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
    std::fs::write(&path, &nan_xy).unwrap();
    let (_, report) = crate::io::read_path(&path).unwrap();
    let src = ShpSource::open_path(&path, "t").unwrap();
    let read_batch = src.read(&Request { extent: None, limit: usize::MAX, own: None }).unwrap();
    let chunks = src.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap();
    let (_, mat) = crate::source::materialize(&src).unwrap();
    for notes in [report.messages, read_batch.notes, chunks.notes, mat.messages] {
        let notes: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).collect();
        assert_eq!(notes.len(), 1, "nan xy + inf z: {notes:?}");
    }

    // A DBF row marked deleted with +inf Z does not report infinite Z/M on any read route.
    let mut inf_z = written;
    inf_z[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
    std::fs::write(&path, &inf_z).unwrap();
    let dbf_path = path.with_extension("dbf");
    let mut dbf = std::fs::read(&dbf_path).unwrap();
    let header_len = u16::from_le_bytes([dbf[8], dbf[9]]) as usize;
    dbf[header_len] = b'*';
    std::fs::write(&dbf_path, dbf).unwrap();
    let (_, report) = crate::io::read_path(&path).unwrap();
    let src = ShpSource::open_path(&path, "t").unwrap();
    let read_batch = src.read(&Request { extent: None, limit: usize::MAX, own: None }).unwrap();
    let chunks = src.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap();
    let (_, mat) = crate::source::materialize(&src).unwrap();
    for notes in [report.messages, read_batch.notes, chunks.notes, mat.messages] {
        let notes: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).collect();
        assert_eq!(notes.len(), 0, "deleted row + inf z: {notes:?}");
    }
}

/// What reading the file at `path` in place says: a read, and a visit a chunk at a time.
fn in_place(path: &Path) -> [crate::loss::Notes; 2] {
    let src = ShpSource::open_path(path, "t").unwrap();
    let read = src.read(&Request { extent: None, limit: usize::MAX, own: None }).unwrap();
    [read.notes, src.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap().notes]
}

/// A measure of minus infinity is below -1e38, so the format's "no data", and isn't said, whichever
/// way the file is read; one of plus infinity is.
#[test]
fn a_measure_of_minus_infinity_is_no_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.shp");
    let line = Geometry::Line(vec![vec![c(1.0, 1.0), c(2.0, 2.0)]]);
    for (kind, g, m) in
        [(GeometryType::Point, Geometry::Point(c(1.0, 1.0)), vec![1234.5]), (GeometryType::Polyline, line, vec![1234.5, 1.0])]
    {
        crate::io::write_path(&layer(kind, &[(g, zm(None, Some(&m)))]), &path).unwrap();
        let written = std::fs::read(&path).unwrap();
        for (value, said) in [(f64::INFINITY, 1), (f64::NEG_INFINITY, 0)] {
            // The record's range, where it has one, and its measure.
            let mut bytes = written.clone();
            for at in 100..bytes.len() - 7 {
                if bytes[at..at + 8] == 1234.5f64.to_le_bytes() {
                    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
                }
            }
            std::fs::write(&path, bytes).unwrap();
            let (_, report) = crate::io::read_path(&path).unwrap();
            for notes in [report.messages].into_iter().chain(in_place(&path)) {
                let lost = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).count();
                assert_eq!(lost, said, "{kind:?} {value}: {notes:?}");
            }
        }
    }
}

/// A missing height of a vertex, part or ring that isn't written isn't said.
#[test]
fn heights_are_missing_only_where_a_vertex_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let nan = f64::NAN;
    let ring = |x: f64| vec![c(x, 0.0), c(x, 1.0), c(x + 1.0, 1.0), c(x, 0.0)];
    let two = || vec![c(1.0, 1.0), c(2.0, 2.0)];
    let bad = c(nan, 1.0);
    let cases = [
        (GeometryType::Polyline, Geometry::Line(vec![two(), vec![c(3.0, 3.0)]]), vec![1.0, 2.0, nan]),
        (GeometryType::Polyline, Geometry::Line(vec![vec![c(1.0, 1.0), bad, c(2.0, 2.0)]]), vec![1.0, nan, 2.0]),
        (GeometryType::Polygon, Geometry::Polygon(vec![vec![ring(0.0), two()]]), vec![1.0, 2.0, 3.0, 1.0, nan, 5.0]),
    ];
    for (i, (kind, g, z)) in cases.into_iter().enumerate() {
        for (j, (z, said)) in [(z.clone(), 0), ([nan].into_iter().chain(z.into_iter().skip(1)).collect(), 1)].into_iter().enumerate() {
            let ds = layer(kind, &[(g.clone(), zm(Some(&z), None))]);
            let path = dir.path().join(format!("m{i}_{j}.shp"));
            let written = crate::io::write_path_compared(&ds, &path, crate::raster::Crs::LonLat, &Default::default()).unwrap();
            assert_eq!(written.notes.iter().filter(|n| n.contains("without a height")).count(), said, "{g:?} {z:?}: {:?}", written.notes);
        }
    }
}

/// A height or measure the format reads as no data (below -1e38) is written as missing, and said,
/// with the count of features; the lowest the format holds is kept. A too-low height is not also
/// counted as a missing height.
#[test]
fn heights_too_low_for_the_format_are_said() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.shp");
    let point = |x: f64| Geometry::Point(c(x, 1.0));
    let pair = |x: f64| Geometry::MultiPoint(vec![c(x, 0.0), c(x, 1.0)]);
    let bad = |x: f64| Geometry::MultiPoint(vec![c(x, 0.0), c(f64::NAN, 1.0)]);
    let cases: [(Rows, Rows, usize, usize); 4] = [
        (
            vec![(point(1.0), zm(Some(&[-2e38]), Some(&[1.0]))), (point(2.0), zm(Some(&[2.0]), Some(&[-2e38])))],
            vec![(point(1.0), zm(None, Some(&[1.0]))), (point(2.0), zm(Some(&[2.0]), None))],
            2,
            0,
        ),
        (
            vec![(pair(1.0), zm(Some(&[-2e38, 5.0]), None)), (pair(2.0), None)],
            vec![(pair(1.0), zm(Some(&[f64::NAN, 5.0]), None)), (pair(2.0), None)],
            1,
            1,
        ),
        // Of a vertex that isn't written, nothing is said.
        (vec![(bad(1.0), zm(Some(&[3.0, -2e38]), None))], vec![(Geometry::MultiPoint(vec![c(1.0, 0.0)]), zm(Some(&[3.0]), None))], 0, 0),
        (vec![(point(1.0), zm(Some(&[-1e38]), None))], vec![(point(1.0), zm(Some(&[-1e38]), None))], 0, 0),
    ];
    for (rows, back, n, heightless) in cases {
        let ds = layer(GeometryType::Point, &rows);
        let lonlat = crate::raster::Crs::LonLat;
        let written_shp = crate::io::write_path_compared(&ds, &path, lonlat, &Default::default()).unwrap();
        assert_eq!(read(&path), (back, 0));
        let zip_path = dir.path().join("t.zip");
        let written_zip = crate::io::write_path_compared(&ds, &zip_path, lonlat, &Default::default()).unwrap();
        // The same from an export that writes a chunk at a time.
        let chunked = dir.path().join("chunked.shp");
        let all = ds.features.clone().into_vec();
        let written_chunk =
            crate::io::write_shapefile_chunks(&ds, GeometryType::Point, &chunked, lonlat, None, false, &mut |_, add| add(all.clone()))
                .unwrap();
        assert_eq!(std::fs::read(&chunked).unwrap(), std::fs::read(&path).unwrap());
        for (target, notes) in [
            (path.to_string_lossy().into_owned(), written_shp.notes),
            (zip_path.to_string_lossy().into_owned(), written_zip.notes),
            (chunked.to_string_lossy().into_owned(), written_chunk.notes),
        ] {
            let lost: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).collect();
            assert_eq!(lost.len(), usize::from(n > 0), "{target}: {notes:?}");
            assert!(
                lost.iter().all(|note| note.text.starts_with(&format!("{target}: {n} feature(s) have heights or measures below"))),
                "{target}: {notes:?}"
            );
            let missing: Vec<_> = notes.iter().filter(|n| n.text.contains("without a height")).collect();
            assert_eq!(missing.len(), usize::from(heightless > 0), "{target}: {notes:?}");
            assert!(
                missing
                    .iter()
                    .all(|note| note.text.starts_with(&format!("{target}: {heightless} feature(s) have vertices without a height"))),
                "{target}: {notes:?}"
            );
        }
    }
}

/// A feature left out because the target CRS cannot place it is not counted as heightless or too
/// low in the written file.
#[test]
fn unplaced_features_are_not_counted_as_heightless_or_too_low() {
    let dir = tempfile::tempdir().unwrap();
    // EPSG:3413 (NSIDC Sea Ice Polar Stereographic North) cannot place the South Pole (-90°).
    let north = crate::raster::Crs::from_epsg(3413).unwrap();
    let line = |lat: f64| Geometry::Line(vec![vec![c(0.0, lat), c(1.0, lat)]]);
    let rows = vec![
        (line(75.0), zm(Some(&[10.0, 20.0]), None)),
        // Unplaceable in EPSG:3413: has both a missing height and a too-low height.
        (line(-90.0), zm(Some(&[f64::NAN, -2e38]), None)),
    ];
    let ds = layer(GeometryType::Polyline, &rows);
    for ext in ["shp", "zip"] {
        let path = dir.path().join(format!("north.{ext}"));
        let written = crate::io::write_path_compared(&ds, &path, north, &Default::default()).unwrap();
        assert_eq!(written.left_out, 1, "{ext}: {:?}", written.notes);
        assert!(
            !written.notes.iter().any(|n| n.text.contains("without a height") || n.loss == Some(crate::loss::LossCode::DroppedZm)),
            "{ext}: {:?}",
            written.notes
        );
    }
}

/// The vertical system in the `.prj`, after its system as Esri writes it or in a compound one, is
/// recorded beside the heights, read whole and in place (#726). Heights without one are marked as in
/// an unknown one; measures and plain shapes need none.
#[test]
fn the_vertical_system_of_the_prj_is_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let point = || vec![(Geometry::Point(c(500_000.0, 1.0)), zm(Some(&[7.0]), None))];
    let measured = || vec![(Geometry::Point(c(500_000.0, 1.0)), zm(None, Some(&[7.0])))];
    let flat = || vec![(Geometry::Point(c(500_000.0, 1.0)), None)];
    let utm = crate::raster::wkt::to_wkt(crate::raster::Crs::from_epsg(32615).unwrap()).unwrap();
    let after = r#"VERTCS["NAVD88_height_(ftUS)",VDATUM["North_American_Vertical_Datum_1988"],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["US survey foot",0.304800609601219],AUTHORITY["EPSG","6360"]]"#;
    let compound = r#"VERT_CS["NAVD88 height (ftUS)",VERT_DATUM["North American Vertical Datum 1988",2005],UNIT["US survey foot",0.304800609601219],AUTHORITY["EPSG","6360"]]"#;
    let local = r#"VERTCS["Site",VDATUM["Site"],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["Meter",1.0]]"#;
    let gps = r#"VERTCS["WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["Meter",1.0]]"#;
    let (feet, unknown) = (crate::crs_block::CrsBlock::of_epsg(6360), Some(crate::crs_block::CrsBlock::unknown()));
    let ellipsoidal = Some(crate::crs_block::CrsBlock::ellipsoidal());
    let unshifted = r#"GEOGCS["g",DATUM["D_Unheard_Of",SPHEROID["Clarke 1880",6378249.145,293.465]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
    assert!(feet.is_some());
    for (i, (rows, prj, block, lost)) in [
        (point(), format!("{utm},{after}"), &feet, 0),
        (point(), format!(r#"COMPD_CS["both",{utm},{compound}]"#), &feet, 0),
        (point(), format!("{utm},{local}"), &unknown, 1),
        (point(), utm.clone(), &unknown, 0),
        (point(), format!("{utm},{gps}"), &ellipsoidal, 0),
        // A horizontal system that can't be read leaves the vertical one, which can.
        (point(), format!(r#"LOCAL_CS["local",UNIT["foot",0.3048]],{after}"#), &feet, 0),
        (point(), format!(r#"LOCAL_CS["local",UNIT["foot",0.3048]],{local}"#), &unknown, 1),
        (point(), format!(r#"LOCAL_CS["local",UNIT["foot",0.3048]],{gps}"#), &unknown, 1),
        // On a datum with no conversion to WGS 84.
        (point(), format!("{unshifted},{}", gps.replace("D_WGS_1984", "D_Unheard_Of")), &unknown, 1),
        (measured(), utm.clone(), &None, 0),
        (flat(), utm.clone(), &None, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let path = dir.path().join(format!("{i}.shp"));
        crate::io::write_path(&layer(GeometryType::Point, &rows), &path).unwrap();
        std::fs::write(path.with_extension("prj"), prj).unwrap();
        let src = ShpSource::open_path(&path, "t").unwrap();
        for (read, report) in [crate::io::read_path(&path).unwrap(), crate::source::materialize(&src).unwrap()] {
            assert_eq!(&read.crs_block, block, "{i}: {:?}", report.messages);
            let said = report.messages.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).count();
            assert_eq!(said, lost, "{i}: {:?}", report.messages);
        }
    }
}
