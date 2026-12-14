use super::*;
use crate::Dataset;
use crate::source::open_path;

fn dir() -> PathBuf {
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "rustgis-shp-index-test-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&path).unwrap();
    path
}
fn write_shapefile(ds: &Dataset, path: &Path) {
    crate::io::write_path(ds, path).unwrap();
}
/// Both local readers report which companion was left unread when two spellings exist.
#[test]
fn duplicate_companions_are_reported_as_a_read_loss() {
    use crate::loss::LossCode;
    let tmp = tempfile::tempdir().unwrap();
    if crate::sidecar::tests::ignores_case(tmp.path()) {
        return;
    }
    let path = tmp.path().join("places.shp");
    let mut ds = Dataset::new("places", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(10.0, 20.0))), vec![]);
    write_shapefile(&ds, &path);
    #[cfg(unix)]
    {
        let alias = path.with_extension("DBF");
        std::fs::hard_link(path.with_extension("dbf"), &alias).unwrap();
        let (_, report) = crate::io::read_path(&path).unwrap();
        assert!(!report.messages.iter().any(|note| note.loss == Some(LossCode::DroppedShapefileCompanion)));
        std::fs::remove_file(alias).unwrap();
    }
    for duplicate in [false, true] {
        if duplicate {
            std::fs::copy(path.with_extension("dbf"), path.with_extension("DBF")).unwrap();
        }
        let (_, report) = crate::io::read_path(&path).unwrap();
        let source = ShpSource::open_path(&path, "places").unwrap();
        for messages in [&report.messages, &source.info().notes] {
            let notes: Vec<_> = messages.iter().filter(|note| note.loss == Some(LossCode::DroppedShapefileCompanion)).collect();
            assert_eq!(notes.len(), usize::from(duplicate), "{messages:?}");
            if let Some(note) = notes.first() {
                assert!(note.contains("places.dbf (not places.DBF)"), "{note:?}");
            }
        }
    }
}

/// A streamed Shapefile is framed by its records' own boxes (#1985): the header's box stands for
/// them only when it is their box (the specification's minimum bounding rectangle), exact at any
/// size. One with a corner that isn't a number (an infinity, a NaN), too small for the shapes
/// (stale), or inverted is set aside with a note, so a NaN shape doesn't lose the layer its
/// extent, nor does a false "not longitude/latitude" note come with it; one only larger than the
/// shapes (editors that only grow it, or junk) is set aside without one. A shape whose box isn't
/// one is counted, said, also from a cached index. A file whose records have no finite box (every
/// shape null), or no records at all, has no extent rather than Null Island; the null one says so
/// when its header claimed a box. A clean header is used as it is, without a note. A cached index
/// whose stored box isn't one is built again, not believed.
#[test]
fn a_streamed_shapefile_is_framed_by_its_records() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().to_path_buf();
    let write = |name: &str, points: &[Option<(f64, f64)>]| {
        let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
        for p in points {
            ds.push(p.map(|(x, y)| Geometry::Point(Coord::new(x, y))), vec![]);
        }
        let path = folder.join(name);
        write_shapefile(&ds, &path);
        path
    };
    // Little-endian f64s: the header's box at 36, 44, 52, 60; the first record's point x at 112.
    let patch = |path: &Path, at: usize, v: f64| {
        let mut b = std::fs::read(path).unwrap();
        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
        std::fs::write(path, b).unwrap();
    };
    let three = [Some((10.0, 20.0)), Some((11.0, 21.0)), Some((12.0, 22.0))];
    let whole = Extent::new(10.0, 20.0, 12.0, 22.0);
    let has = |s: &ShpSource, what: &str| s.info().notes.iter().any(|n| n.contains(what));
    const SET_ASIDE: &str = "header's bounding box doesn't hold its shapes";
    const UNBOXED: &str = "have no usable bounding box (a coordinate";
    const NO_SHAPE_BOX: &str = "has no shapes to frame: its header's box isn't used";
    let quiet = |s: &ShpSource| [SET_ASIDE, UNBOXED, NO_SHAPE_BOX, "not longitude/latitude"].iter().all(|w| !has(s, w));
    cache::with_index_dir(folder.join("cache"), || {
        let open = |p: &Path| {
            let s = ShpSource::open_path(p, "pts").unwrap();
            assert!(s.info().indexed);
            s
        };
        let clean = open(&write("clean.shp", &three));
        assert_eq!(clean.info().extent, whole, "a clean header is used as it is");
        assert!(quiet(&clean), "{:?}", clean.info().notes);
        // Coordinates f32 can't hold, the records' boxes rounded outward past them: the header,
        // exact, still matches them, with nothing said, at any size (UTM, a southern northing
        // near 10,000 km where an f32 step is a meter).
        let odd = [Some((10.1, 20.3)), Some((12.7, 22.9))];
        let s = open(&write("odd.shp", &odd));
        assert_eq!(s.info().extent, Extent::new(10.1, 20.3, 12.7, 22.9));
        assert!(!has(&s, SET_ASIDE), "{:?}", s.info().notes);
        let utm = [Some((500_000.123, 4_500_000.789)), Some((512_345.678, 9_999_999.3))];
        let s = open(&write("utm.shp", &utm));
        assert_eq!(s.info().extent.max_y, 9_999_999.3, "the header, exact");
        assert!(!has(&s, SET_ASIDE), "{:?}", s.info().notes);
        // A corner that isn't a number, one too small for the shapes (stale), or an inverted
        // header: the records' boxes, said. One larger than the shapes but holding them (left so
        // by editors that only grow it, or junk): the records' boxes, with nothing to say.
        let corners = [
            (44, f64::INFINITY, true),
            (52, f64::NEG_INFINITY, true),
            (60, f64::NAN, true),
            (52, 11.0, true),
            (36, 13.0, true),
            (36, 5.0, false),
            (60, 1e300, false),
        ];
        for (k, (at, v, said)) in corners.into_iter().enumerate() {
            let p = write(&format!("corner-{k}.shp"), &three);
            patch(&p, at, v);
            let s = open(&p);
            assert_eq!(s.info().extent, whole, "corner at {at} = {v}");
            assert_eq!(has(&s, SET_ASIDE), said, "corner at {at} = {v}: {:?}", s.info().notes);
            assert!(!has(&s, "not longitude/latitude"), "corner at {at} = {v}: {:?}", s.info().notes);
        }
        // A 0, 0, 0, 0 header over shapes (a writer that keeps no box): the shapes' box, and
        // nothing wrong to say.
        let p = write("zero-header.shp", &three);
        for at in [36, 44, 52, 60] {
            patch(&p, at, 0.0);
        }
        let s = open(&p);
        assert_eq!(s.info().extent, whole);
        assert!(quiet(&s), "{:?}", s.info().notes);
        // A NaN shape and the box its writer made from it: the other shapes frame the layer, and
        // the shape left out is counted.
        let p = write("nan-shape.shp", &three);
        patch(&p, 112, f64::NAN);
        patch(&p, 36, f64::NAN);
        let s = open(&p);
        assert_eq!(s.info().extent, Extent::new(11.0, 21.0, 12.0, 22.0));
        assert!(has(&s, SET_ASIDE) && !has(&s, "not longitude/latitude"), "{:?}", s.info().notes);
        assert!(has(&s, &format!("1 shape(s) {UNBOXED}")), "{:?}", s.info().notes);
        // Opened again from its cached index, it says the same: a probe table written into every
        // index there is still there after, so the index was reused, not built again.
        let indexes = || {
            std::fs::read_dir(folder.join("cache"))
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "sqlite"))
                .collect::<Vec<_>>()
        };
        drop(s);
        for index in indexes() {
            rusqlite::Connection::open(&index).unwrap().execute_batch("CREATE TABLE reuse_probe(value INTEGER)").unwrap();
        }
        let s = open(&p);
        let probed = |index: &Path| {
            let db = rusqlite::Connection::open(index).unwrap();
            db.query_row("SELECT count(*) FROM sqlite_master WHERE name='reuse_probe'", [], |r| r.get::<_, i64>(0)).unwrap() == 1
        };
        assert!(indexes().iter().all(|i| probed(i)), "the cached index reused");
        assert!(has(&s, &format!("1 shape(s) {UNBOXED}")), "from the cache: {:?}", s.info().notes);
        // Every record null (its shape type, at 108 + 28 per record, set to 0): no extent, not
        // Null Island. Under the 0, 0, 0, 0 box writers give such a file, nothing to say; under a
        // header claiming a box, said.
        let nulled = |name: &str, header: [f64; 4]| {
            let p = write(name, &three);
            let mut b = std::fs::read(&p).unwrap();
            for at in [108, 136, 164] {
                b[at..at + 4].copy_from_slice(&0i32.to_le_bytes());
            }
            for (k, v) in header.iter().enumerate() {
                b[36 + 8 * k..44 + 8 * k].copy_from_slice(&v.to_le_bytes());
            }
            std::fs::write(&p, b).unwrap();
            open(&p)
        };
        let s = nulled("null.shp", [0.0; 4]);
        assert!(s.info().extent.is_empty(), "{:?}", s.info().extent);
        assert!(quiet(&s), "{:?}", s.info().notes);
        let s = nulled("null-boxed.shp", [10.0, 20.0, 12.0, 22.0]);
        assert!(s.info().extent.is_empty(), "{:?}", s.info().extent);
        assert!(has(&s, NO_SHAPE_BOX) && !has(&s, UNBOXED), "{:?}", s.info().notes);
        // Under a header that isn't a box (a corner that isn't a number), said too.
        let s = nulled("null-nan.shp", [10.0, f64::NAN, 12.0, 22.0]);
        assert!(s.info().extent.is_empty(), "{:?}", s.info().extent);
        assert!(has(&s, NO_SHAPE_BOX) && !has(&s, UNBOXED), "{:?}", s.info().notes);
        // A file of no records (its length, at 24, in 16-bit words), under a 0, 0, 0, 0 header box or
        // one left from the records it had.
        for (name, header) in [("empty.shp", [0.0f64; 4]), ("emptied.shp", [10.0, 20.0, 12.0, 22.0])] {
            let p = write(name, &three);
            for file in [p.clone(), p.with_extension("shx")] {
                let mut b = std::fs::read(&file).unwrap();
                b.truncate(100);
                b[24..28].copy_from_slice(&50i32.to_be_bytes());
                for (k, v) in header.iter().enumerate() {
                    b[36 + 8 * k..44 + 8 * k].copy_from_slice(&v.to_le_bytes());
                }
                std::fs::write(&file, b).unwrap();
            }
            let s = open(&p);
            assert_eq!(s.info().count, Some(0));
            assert!(s.info().extent.is_empty(), "{name}: {:?}", s.info().extent);
            // An empty layer loses nothing by its header's box: nothing said, whatever it holds.
            assert!(quiet(&s), "{name}: {:?}", s.info().notes);
        }
    });
    // A cached index whose stored box isn't one (inverted, as damage or a planted file could
    // leave it) is built again.
    let planted = folder.join("planted-cache");
    cache::with_index_dir(planted.clone(), || {
        let p = write("planted.shp", &three);
        patch(&p, 52, f64::NAN);
        drop(ShpSource::open_path(&p, "pts").unwrap());
        let db_path = std::fs::read_dir(&planted)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "sqlite"))
            .unwrap();
        // Inverted, or none while its records are covered: either way not the rule it was built by.
        for stored in ["'[12,22,10,20]'", "'null'"] {
            let db = rusqlite::Connection::open(&db_path).unwrap();
            assert_eq!(db.execute(&format!("UPDATE metadata SET bounds = {stored}"), []).unwrap(), 1);
            drop(db);
            let s = ShpSource::open_path(&p, "pts").unwrap();
            assert!(s.info().indexed, "{stored}: built again, not scanned: {:?}", s.info().notes);
            assert_eq!(s.info().extent, whole, "{stored}: {:?}", s.info().extent);
        }
    });
}
/// A record of no points (an empty geometry, which some writers give a 0, 0, 0, 0 box), or too
/// short to say, has no box, so it doesn't stretch the layer's extent to 0, 0 and set aside a
/// header that's right, nor is it counted as a shape left out.
#[test]
fn an_empty_shape_has_no_box() {
    // Shape type, the box, then a polygon's counts of parts and points, or a multipoint's points.
    let record = |shape: i32, counts: &[i32]| {
        let mut raw = shape.to_le_bytes().to_vec();
        for v in [0.0f64, 0.0, 0.0, 0.0] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        for c in counts {
            raw.extend_from_slice(&c.to_le_bytes());
        }
        raw
    };
    // Nothing to frame (a null or empty shape): NaN, not counted. A record whose box isn't one
    // (unreadable, an unknown type): infinite, counted as left out. A backwards box is kept as
    // stored here; the index puts it right from the points (`index::scan_boxed`).
    let none = |b: [f32; 4]| b.iter().all(|v| v.is_nan());
    let unread = |b: [f32; 4]| b == [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    // The record as given, its length as long as it is.
    let whole = |c: &[u8]| record_box(c, c.len() as u64);
    assert!(none(whole(&0i32.to_le_bytes())), "a null shape");
    assert!(none(whole(&record(5, &[0, 0]))), "an empty polygon");
    assert!(none(whole(&record(3, &[0, 0]))), "an empty line");
    assert!(none(whole(&record(8, &[0]))), "an empty multipoint");
    assert!(none(record_box(&record(5, &[0, 4]), 108)), "a polygon of no parts");
    assert!(unread(whole(&record(5, &[0, 4]))), "a polygon of no parts, too short for its 4 points");
    assert!(unread(whole(&record(5, &[1, -1]))), "a count that can't be");
    assert!(unread(whole(&record(31, &[1, 4]))), "a multipatch, which isn't read");
    assert!(unread(whole(&record(5, &[]))), "a polygon too short for its counts");
    assert!(unread(whole(&record(5, &[1]))), "a polygon too short for its points' count");
    assert!(unread(whole(&record(8, &[]))), "a multipoint too short for its count");
    assert!(unread(whole(&record(99, &[1, 4]))), "a shape type that isn't one");
    assert!(unread(whole(&1i32.to_le_bytes())), "a point too short for its coordinates");
    // Counts that say more points than the record holds: a read refuses it, so it frames nothing.
    assert!(unread(whole(&record(8, &[1]))), "a multipoint of one point and no coordinates");
    assert!(unread(record_box(&record(5, &[1, 4]), 111)), "a polygon a byte short of its 4 points");
    assert!(unread(record_box(&record(8, &[2]), 71)), "a multipoint a byte short of its 2 points");
    assert!(unread(record_box(&record(8, &[1 << 25]), u64::MAX)), "more points than a shape may have");
    // A point's record shorter than its x and y, though its bytes run on into the next record.
    let mut point = 1i32.to_le_bytes().to_vec();
    point.extend_from_slice(&[0; 16]);
    assert!(unread(record_box(&point, 19)), "a point a byte short of its coordinates");
    assert_eq!(record_box(&point, 20), [0.0; 4], "a point with its coordinates");
    // Long enough for its parts' starts and its points: 44 + 4 + 4 × 16, and 40 + 2 × 16.
    assert_eq!(record_box(&record(5, &[1, 4, 0]), 112), [0.0; 4], "a polygon with points keeps its box");
    // Parts' starts a read refuses (one past the points, past the next part's, below 0, or not
    // there at all): it frames nothing. Starts in order, within the points, keep the box. A line
    // of 1 part and 2 points is 44 + 4 + 32 bytes; of 2 parts and 4 points, 44 + 8 + 64.
    assert!(unread(record_box(&record(3, &[1, 2, 3]), 80)), "a part starting past the points");
    assert!(unread(record_box(&record(3, &[2, 4, 3, 1]), 116)), "a part starting past the next");
    assert!(unread(record_box(&record(3, &[1, 2, -1]), 80)), "a part starting below 0");
    assert!(unread(record_box(&record(3, &[1, 2]), 80)), "a start that isn't there");
    assert_eq!(record_box(&record(3, &[2, 4, 0, 2]), 116), [0.0; 4], "two parts in order");
    assert_eq!(record_box(&record(3, &[2, 4, 0, 4]), 116), [0.0; 4], "a last part of no points still reads");
    // Every part empty (the first starts at the end of the points): read as an empty shape, it has
    // nothing to frame, as a shape of no points hasn't, whatever its stored box.
    assert!(none(record_box(&record(3, &[1, 2, 2]), 80)), "one part starting at the end of its points");
    assert!(none(record_box(&record(5, &[2, 4, 4, 4]), 116)), "two parts, both empty");
    assert_eq!(record_box(&record(8, &[2]), 72), [0.0; 4], "a multipoint with points keeps its box");
    // A box that's backwards (min x 5, max x 1): kept as stored, and not a box where it's taken.
    let mut backwards = 5i32.to_le_bytes().to_vec();
    for v in [5.0f64, 0.0, 1.0, 1.0] {
        backwards.extend_from_slice(&v.to_le_bytes());
    }
    backwards.extend_from_slice(&1i32.to_le_bytes());
    backwards.extend_from_slice(&4i32.to_le_bytes());
    backwards.extend_from_slice(&0i32.to_le_bytes());
    let b = record_box(&backwards, 112);
    assert_eq!(b, [5.0, 0.0, 1.0, 1.0]);
    assert!(b[0] > b[2] && !none(b), "backwards, for the index to put right, not nothing");
    // Backwards by less than an f32 step on both sides: rounded outward each side would come out
    // in order, and be taken as a box; it stays backwards.
    let mut slight = 5i32.to_le_bytes().to_vec();
    for v in [1.000_000_02f64, 2.000_000_04, 1.000_000_01, 2.000_000_02] {
        slight.extend_from_slice(&v.to_le_bytes());
    }
    slight.extend_from_slice(&1i32.to_le_bytes());
    slight.extend_from_slice(&4i32.to_le_bytes());
    slight.extend_from_slice(&0i32.to_le_bytes());
    let [x0, y0, x1, y1] = record_box(&slight, 112);
    assert!(x0 > x1 && y0 > y1, "still backwards: {x0} > {x1}, {y0} > {y1}");
    // A whole file: a multipoint emptied (its box, at 112, made 0, 0, 0, 0 and its count of
    // points, at 144, 0) under a header that's the others' box. The header stands, with nothing
    // said, as the index and a scan of the records both read it.
    let tmp = tempfile::tempdir().unwrap();
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for (x, y) in [(10.0, 20.0), (12.0, 22.0)] {
        ds.push(Some(Geometry::MultiPoint(vec![Coord::new(x, y), Coord::new(x + 0.5, y + 0.5)])), vec![]);
    }
    let path = tmp.path().join("multi.shp");
    write_shapefile(&ds, &path);
    let mut b = std::fs::read(&path).unwrap();
    assert_eq!(i32::from_le_bytes(b[108..112].try_into().unwrap()), 8, "a multipoint file");
    b[112..144].fill(0);
    b[144..148].copy_from_slice(&0i32.to_le_bytes());
    for (k, v) in [12.0f64, 22.0, 12.5, 22.5].iter().enumerate() {
        b[36 + 8 * k..44 + 8 * k].copy_from_slice(&v.to_le_bytes());
    }
    std::fs::write(&path, &b).unwrap();
    let scanned = index::scanned(&path, b.len() as u64).unwrap();
    assert_eq!((scanned.count, scanned.bounds, scanned.unboxed), (2, Some([12.0, 22.0, 12.5, 22.5]), 0));
    cache::with_index_dir(tmp.path().join("cache"), || {
        let s = ShpSource::open_path(&path, "pts").unwrap();
        assert!(s.info().indexed);
        assert_eq!(s.info().extent, Extent::new(12.0, 22.0, 12.5, 22.5), "the header, as written");
        assert!(!s.info().notes.iter().any(|n| n.contains("bounding box")), "{:?}", s.info().notes);
    });
}
fn points_shapefile(path: &Path) {
    let mut ds = Dataset::new("grid", GeometryType::Point, vec![]);
    for x in 0..30 {
        for y in 0..20 {
            ds.push(Some(Geometry::Point(Coord::new(x as f64, y as f64))), vec![]);
        }
    }
    write_shapefile(&ds, path);
}
#[test]
fn shapefile_disk_index_reopens_and_invalidates_without_changing_source() {
    let fixture = dir();
    cache::with_index_dir(fixture.join("cache"), || {
        let p = fixture.join("indexed-grid.shp");
        points_shapefile(&p);
        let original = std::fs::read(&p).unwrap();
        let req = Request { extent: Some(Extent::new(10.0, 10.0, 40.0, 30.0)), limit: 1000, own: None };
        let src = open_path(&p, None).unwrap();
        let expected = src.read(&req).unwrap();
        let reopened = open_path(&p, None).unwrap();
        assert!(reopened.info().indexed);
        assert_eq!(reopened.read(&req).unwrap().features, expected.features);
        assert_eq!(std::fs::read(&p).unwrap(), original);
        drop((src, reopened));
        // Replacing the same path must never reuse stale offsets, boxes or record counts.
        let mut replacement = Dataset::new("new", GeometryType::Point, vec![]);
        replacement.push(Some(Geometry::Point(Coord::new(-75.0, -30.0))), vec![]);
        write_shapefile(&replacement, &p);
        let changed = open_path(&p, None).unwrap();
        assert_eq!(changed.info().count, Some(1));
        assert!(changed.read(&req).unwrap().features.is_empty());
        assert_eq!(changed.read(&Request::all()).unwrap().features.len(), 1);
    });
    std::fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn shapefile_disk_index_keeps_file_order_and_query_boundaries() {
    let fixture = dir();
    cache::with_index_dir(fixture.join("cache"), || {
        let p = fixture.join("indexed-order.shp");
        let mut ds = Dataset::new("ordered", GeometryType::Point, vec![]);
        // Deliberately reverse spatial order. The index must not change painter/attribute order.
        for x in (0..1000).rev() {
            ds.push(Some(Geometry::Point(Coord::new(x as f64 / 100.0, 0.0))), vec![]);
        }
        write_shapefile(&ds, &p);
        // A stale file-header envelope cannot prove that a view contains the whole source.
        let mut bytes = std::fs::read(&p).unwrap();
        for (at, value) in [(36, 1.5f64), (44, 0.0), (52, 1.5), (60, 0.0)] {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        std::fs::write(&p, bytes).unwrap();
        let src = open_path(&p, None).unwrap();
        let batch = src.read(&Request { extent: Some(Extent::new(1.0, -1.0, 2.0, 1.0)), limit: 1000, own: None }).unwrap();
        assert_eq!(batch.matched, 101);
        assert_eq!(batch.features.len(), 101);
        assert!(batch.complete);
        assert!(batch.features.windows(2).all(|p| p[0].id < p[1].id));
        assert_eq!(batch.features.first().unwrap().geometry, Some(Geometry::Point(Coord::new(2.0, 0.0))));
        assert_eq!(batch.features.last().unwrap().geometry, Some(Geometry::Point(Coord::new(1.0, 0.0))));
        let sample = src.read(&Request { extent: None, limit: 10, own: None }).unwrap();
        assert_eq!(sample.matched, 1000);
        assert_eq!(sample.features.len(), 10);
        assert!(!sample.complete);
        assert_eq!(sample.features.iter().map(|f| f.id).collect::<Vec<_>>(), (0..10).map(|i| i * 100 + 1).collect::<Vec<_>>());
    });
    std::fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn shapefile_overview_index_shortcut_does_not_include_null_shapes() {
    let fixture = dir();
    cache::with_index_dir(fixture.join("cache"), || {
        let p = fixture.join("indexed-null.shp");
        let mut ds = Dataset::new("point", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![]);
        write_shapefile(&ds, &p);
        let mut bytes = std::fs::read(&p).unwrap();
        bytes.extend_from_slice(&2i32.to_be_bytes());
        bytes.extend_from_slice(&2i32.to_be_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
        let words = bytes.len() as i32 / 2;
        bytes[24..28].copy_from_slice(&words.to_be_bytes());
        std::fs::write(&p, bytes).unwrap();
        let src = open_path(&p, None).unwrap();
        assert_eq!(src.read(&Request::all()).unwrap().features.len(), 2);
        let view = src.read(&Request { extent: Some(Extent::new(-10.0, -10.0, 10.0, 10.0)), limit: 100, own: None }).unwrap();
        assert_eq!(view.matched, 1);
        assert_eq!(view.features.len(), 1);
        assert!(view.features.iter().all(|f| f.geometry.is_some()));
    });
    std::fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn disk_index_is_reused_and_corrupt_cache_is_rebuilt() {
    let folder = dir();
    let source = folder.join("points.shp");
    points_shapefile(&source);
    let cache_root = folder.join("cache");
    cache::with_index_dir(cache_root.clone(), || {
        drop(ShpSource::open_path(&source, "points").unwrap());
        let path = std::fs::read_dir(&cache_root)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "sqlite"))
            .unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE reuse_probe(value INTEGER)").unwrap();
        drop(db);
        drop(ShpSource::open_path(&source, "points").unwrap());
        let db = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(db.query_row("SELECT count(*) FROM sqlite_master WHERE name='reuse_probe'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        drop(db);
        std::fs::write(&path, b"interrupted or corrupted cache").unwrap();
        let reopened = ShpSource::open_path(&source, "points").unwrap();
        assert_eq!(reopened.read(&Request::all()).unwrap().features.len(), 600);
        drop(reopened);
        cache::maintain(&cache_root, 0).unwrap();
    });
    std::fs::remove_dir_all(folder).unwrap();
}

/// Opening costs the same whatever the cache holds: building an index sweeps the cache folder
/// once, reusing one sweeps it not at all, and neither release does (#1230).
#[test]
fn opening_sweeps_the_cache_only_to_build_an_index() {
    let folder = dir();
    let source = folder.join("points.shp");
    points_shapefile(&source);
    let cache_root = folder.join("cache");
    cache::with_index_dir(cache_root.clone(), || {
        let before = cache::sweeps();
        let built = ShpSource::open_path(&source, "points").unwrap();
        assert!(built.info().indexed);
        assert_eq!(cache::sweeps(), before + 1, "building an index sweeps once");
        drop(built);
        let reused = ShpSource::open_path(&source, "points").unwrap();
        assert!(reused.info().indexed);
        assert_eq!(reused.read(&Request::all()).unwrap().features.len(), 600);
        drop(reused);
        assert_eq!(cache::sweeps(), before + 1, "reusing an index and releasing either sweeps nothing");
        cache::maintain(&cache_root, 0).unwrap();
    });
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn disk_queries_match_legacy_scan_sampling_and_edges() {
    let folder = dir();
    let source = folder.join("points.shp");
    let mut ds = Dataset::new("points", GeometryType::Point, vec![]);
    for i in 0..401 {
        let x = ((i * 71) % 401) as f64 / 13.0 - 15.0;
        let y = ((i * 37) % 401) as f64 / 17.0 - 12.0;
        ds.push(Some(Geometry::Point(Coord::new(x, y))), vec![]);
    }
    write_shapefile(&ds, &source);
    cache::with_index_dir(folder.join("cache"), || {
        let src = ShpSource::open_path(&source, "points").unwrap();
        for extent in [
            None,
            Some(Extent::new(-180.0, -90.0, 180.0, 90.0)),
            Some(Extent::new(-4.5, -3.0, 7.5, 4.0)),
            Some(Extent::new(80.0, 50.0, 90.0, 60.0)),
        ] {
            let ids: Vec<u64> = ds
                .features
                .iter()
                .enumerate()
                .filter_map(|(i, f)| {
                    let Some(Geometry::Point(p)) = &f.geometry else { return None };
                    let mut raw = Vec::new();
                    raw.extend_from_slice(&1i32.to_le_bytes());
                    raw.extend_from_slice(&p.x.to_le_bytes());
                    raw.extend_from_slice(&p.y.to_le_bytes());
                    let b = record_box(&raw, raw.len() as u64);
                    extent
                        .is_none_or(|e| {
                            b[0] <= e.max_x as f32 && b[2] >= e.min_x as f32 && b[1] <= e.max_y as f32 && b[3] >= e.min_y as f32
                        })
                        .then_some(i as u64 + 1)
                })
                .collect();
            for limit in [0, 1, 7, 29, 1000] {
                let step = crate::source::stride(ids.len() as u64, limit).max(1) as usize;
                let expected: Vec<_> = ids.iter().copied().step_by(step).take(limit).collect();
                let batch = src.read(&Request { extent, limit, own: None }).unwrap();
                assert_eq!(batch.matched, ids.len() as u64);
                assert_eq!(batch.complete, step == 1);
                assert_eq!(batch.features.iter().map(|f| f.id).collect::<Vec<_>>(), expected);
            }
        }
    });
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
#[ignore = "manual cold/warm index benchmark; creates 100,000 synthetic records"]
fn shapefile_disk_index_benchmark() {
    let folder = dir();
    let path = folder.join("benchmark.shp");
    let mut ds = Dataset::new("benchmark", GeometryType::Point, vec![]);
    for i in 0..100_000 {
        ds.push(Some(Geometry::Point(Coord::new((i % 1000) as f64 / 10.0 - 50.0, (i / 1000) as f64 / 10.0 - 5.0))), vec![]);
    }
    write_shapefile(&ds, &path);
    cache::with_index_dir(folder.join("cache"), || {
        let clock = std::time::Instant::now();
        let first = ShpSource::open_path(&path, "benchmark").unwrap();
        let cold = clock.elapsed();
        drop(first);
        let clock = std::time::Instant::now();
        let source = ShpSource::open_path(&path, "benchmark").unwrap();
        let warm = clock.elapsed();
        let request = Request { extent: Some(Extent::new(-1.0, -1.0, 1.0, 1.0)), limit: 1000, own: None };
        let clock = std::time::Instant::now();
        let indexed = source.read(&request).unwrap();
        let query = clock.elapsed();
        let clock = std::time::Instant::now();
        let mut matched = 0u64;
        let bytes = std::fs::read(&path).unwrap();
        for raw in bytes.get(100..).unwrap().as_chunks::<28>().0 {
            let [x0, y0, x1, y1] = record_box(raw.get(8..).unwrap(), 20);
            if x0 <= 1.0 && x1 >= -1.0 && y0 <= 1.0 && y1 >= -1.0 {
                matched += 1;
            }
        }
        let scan = clock.elapsed();
        assert_eq!(indexed.matched, matched);
        eprintln!(
            "100000 points: cold={cold:?}, warm={warm:?}, indexed-query={query:?}, record-header scan including file read={scan:?}, matches={matched}"
        );
    });
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn shapefile_disk_index_complete_chunks_preserve_full_reads_and_file_order() {
    let fixture = dir();
    cache::with_index_dir(fixture.join("cache"), || {
        let path = fixture.join("complete-indexed.shp");
        points_shapefile(&path);
        let source = open_path(&path, None).unwrap();
        assert!(source.info().indexed);
        assert_eq!(source.read(&Request { extent: None, limit: 1, own: None }).unwrap().features.len(), 1);
        for extent in [None, Some(Extent::new(10.0, 5.0, 15.0, 10.0)), Some(Extent::EMPTY)] {
            let expected = source.read(&Request { extent, ..Request::all() }).unwrap();
            for budget in [1, 256, 8192] {
                let mut rows = Vec::new();
                let summary = source
                    .visit_chunks(extent, budget, &mut |chunk| {
                        assert!(chunk.len() == 1 || crate::source::chunk_memory::features_bytes(&chunk) <= budget);
                        rows.extend(chunk);
                        Ok(())
                    })
                    .unwrap();
                assert!(summary.complete);
                assert!(summary.features.is_empty());
                assert_eq!(summary.matched, expected.matched);
                assert_eq!(summary.skipped, expected.skipped);
                assert_eq!(rows, expected.features);
            }
        }
        for extent in [None, Some(Extent::EMPTY), Some(Extent::new(-180.0, -90.0, -179.0, -89.0))] {
            assert!(source.visit_chunks(extent, 0, &mut |_| panic!("zero budget must not emit")).is_err());
        }
        let mut reentrant = false;
        source
            .visit_chunks(None, 256, &mut |_| {
                if !reentrant {
                    assert_eq!(source.read(&Request { extent: None, limit: 1, own: None })?.features.len(), 1);
                    reentrant = true;
                }
                Ok(())
            })
            .unwrap();
        assert!(reentrant);
        let mut calls = 0;
        assert!(
            source
                .visit_chunks(None, 1, &mut |_| {
                    calls += 1;
                    Err(bad("cancelled indexed traversal"))
                })
                .is_err()
        );
        assert_eq!(calls, 1);
        assert!(source.read(&Request::all()).unwrap().complete, "cancellation must release the index lock");
    });
    std::fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn shapefile_record_past_the_cap_is_skipped_not_allocated() {
    // A record whose header claims more than MAX_RECORD bytes, inside a file grown (sparse where
    // the file system allows) to hold it: skipped and counted, never given a buffer that size.
    let fixture = dir();
    cache::with_index_dir(fixture.join("cache"), || {
        let p = fixture.join("huge-record.shp");
        let mut ds = Dataset::new("two", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        ds.push(Some(Geometry::Point(Coord::new(3.0, 4.0))), vec![]);
        write_shapefile(&ds, &p);
        // The second record's header is at 100 + 28; its content length (16-bit words) at +4.
        let bytes = MAX_RECORD + 2;
        let mut shp = std::fs::read(&p).unwrap();
        shp.splice(132..136, i32::try_from(bytes / 2).unwrap().to_be_bytes());
        std::fs::write(&p, &shp).unwrap();
        std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(136 + bytes).unwrap();
        let src = open_path(&p, None).unwrap();
        let all = src.read(&Request::all()).unwrap();
        assert_eq!((all.features.len(), all.skipped), (1, 1));
        let mut chunked = 0;
        let batch = src
            .visit_chunks(None, 1 << 20, &mut |f| {
                chunked += f.len();
                Ok(())
            })
            .unwrap();
        assert_eq!((chunked, batch.skipped), (1, 1));
    });
    std::fs::remove_dir_all(fixture).unwrap();
}

/// An area the layer's system can't bound (#1925) visits every record, so a NaN shape's stored box
/// can't be placed in it: the note on such a read counts the whole layer and says so, rather than
/// claiming the shapes for the area. Here, a UTM zone 17 layer of three lines near 40° N, two with
/// a NaN point, read by a view reaching past 90° from the zone's meridian that holds none of them;
/// the same file without the NaN points says nothing.
#[test]
fn a_nan_shape_outside_an_area_its_system_cant_bound_is_counted_as_of_the_layer() {
    let fixture = dir();
    cache::with_index_dir(fixture.join("cache"), || {
        let crs = crate::source::Crs::from_epsg(32617).unwrap();
        let write = |name: &str| {
            let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
            for k in 0..3 {
                let k = f64::from(k);
                ds.push(Some(Geometry::Line(vec![vec![Coord::new(-82.0 + k, 40.0 + k), Coord::new(-81.5 + k, 40.5 + k)]])), vec![]);
            }
            let p = fixture.join(name);
            crate::io::write_path_in(&ds, &p, crs).unwrap();
            p
        };
        let view = Extent::new(-120.0, -30.0, 10.0, 30.0);
        let r = Reproject::from_crs(crs, &mut crate::loss::Notes::new());
        assert!(r.extent_from_lonlat(&view).is_none(), "the view's edge is refused");
        const SAID: &str = "have a coordinate that isn't a number under a bounding box that is one";
        let said = |notes: &[crate::loss::Note]| notes.iter().filter(|n| n.contains(SAID)).map(|n| n.text.clone()).collect::<Vec<_>>();
        let reads = |src: &dyn FeatureSource| {
            let read = src.read(&Request { extent: Some(view), ..Request::all() }).unwrap();
            let mut kept = 0;
            let chunked = src
                .visit_chunks(Some(view), 1 << 20, &mut |f| {
                    kept += f.len();
                    Ok(())
                })
                .unwrap();
            ((read.features.len(), read.skipped, said(&read.notes)), (kept, chunked.skipped, said(&chunked.notes)))
        };
        let clean = open_path(&write("clean.shp"), None).unwrap();
        assert_eq!(reads(clean.as_ref()), ((0, 0, Vec::new()), (0, 0, Vec::new())));
        // The first two records' first x (each record 8 + 80 bytes; content at 108 + 88k, its
        // first x 48 bytes in), their stored boxes left as they are.
        let p = write("nan.shp");
        let mut b = std::fs::read(&p).unwrap();
        for at in [156, 244] {
            b[at..at + 8].copy_from_slice(&f64::NAN.to_le_bytes());
        }
        std::fs::write(&p, b).unwrap();
        let src = open_path(&p, None).unwrap();
        // Every record is visited, so the NaN shapes can't be ruled out of the area: both reads
        // give none of them (a shape without geometry is in no area), and the note says its count
        // is of the layer, not of the area.
        let layer = vec![format!(
            "2 shape(s) in the layer (a count of the whole layer, as the area couldn't be placed in its coordinates) {SAID}: they have no geometry, so the read leaves them out, but the layer's extent and its index still take in their stored boxes"
        )];
        assert_eq!(reads(src.as_ref()), ((0, 0, layer.clone()), (0, 0, layer)));
        // A box in the file's own system is an area too, which holds no shape without geometry:
        // only the line with a place.
        let own = Some((crs, Extent::new(-1e7, -1e7, 1e7, 1e7)));
        let boxed = src.read(&Request { own, ..Request::all() }).unwrap();
        assert_eq!(boxed.features.iter().map(|f| f.geometry.is_some()).collect::<Vec<_>>(), [true]);
        // A box over the whole plane in its own system is no area: every record, as a whole read
        // gives them, one without a usable box too (the first record's stored box made
        // backwards: its corners at 112..144 swapped).
        let p = write("nan_unboxed.shp");
        let mut b = std::fs::read(&p).unwrap();
        b[156..164].copy_from_slice(&f64::NAN.to_le_bytes());
        let (lo, hi) = (b[112..128].to_vec(), b[128..144].to_vec());
        b[112..128].copy_from_slice(&hi);
        b[128..144].copy_from_slice(&lo);
        std::fs::write(&p, b).unwrap();
        let unboxed = open_path(&p, None).unwrap();
        let plane = Request { own: Some((crs, crate::source::whole_plane())), ..Request::all() };
        let all = |r: &Batch| r.features.iter().map(|f| f.geometry.is_some()).collect::<Vec<_>>();
        assert_eq!(all(&unboxed.read(&plane).unwrap()), [false, true, true]);
        assert_eq!(all(&unboxed.read(&Request::all()).unwrap()), [false, true, true]);
        // With an extent beside it, the whole-plane box is an area again, read alike sampled and
        // in chunks: the index takes no record without a usable box, and no shape without
        // geometry is in an area.
        let both = Request { extent: Some(Extent::new(-180.0, -90.0, 180.0, 90.0)), ..plane };
        let mut chunked = Vec::new();
        unboxed
            .visit_request_chunks(&both, 1 << 20, &mut |f| {
                chunked.extend(f.iter().map(|f| f.geometry.is_some()));
                Ok(())
            })
            .unwrap();
        assert_eq!(all(&unboxed.read(&both).unwrap()), [true, true]);
        assert_eq!(chunked, [true, true]);
        // A whole read gives them without geometry, and says that once, with its plain count.
        let whole = src.read(&Request::all()).unwrap();
        assert!(said(&whole.notes).is_empty(), "{:?}", whole.notes);
        let kept: Vec<_> = whole.notes.iter().filter(|n| n.contains("their features are kept without geometry")).collect();
        assert_eq!(kept.len(), 1, "{:?}", whole.notes);
        assert!(kept[0].starts_with("2 shape(s) have"), "{:?}", kept[0]);
    });
    std::fs::remove_dir_all(fixture).unwrap();
}

/// A line with a coordinate that isn't a number under a stored box that is one: the index takes
/// the stored box (the points aren't read to build it), and a read keeps the line's attributes
/// without its geometry, as a whole read of the file does (#2032 C2f). Both reads, sampled and in
/// chunks, say so, once with its count, whole or by area (which gives no feature without
/// geometry); a limited read says its count is of the shapes it read; a clean file says nothing.
#[test]
fn a_nan_shape_under_a_finite_box_is_said_when_kept_without_geometry() {
    let fixture = dir();
    cache::with_index_dir(fixture.join("cache"), || {
        let write = |name: &str| {
            let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
            for k in 0..3 {
                let k = f64::from(k);
                ds.push(Some(Geometry::Line(vec![vec![Coord::new(k, k), Coord::new(k + 1.0, k + 1.0)]])), vec![]);
            }
            let p = fixture.join(name);
            write_shapefile(&ds, &p);
            p
        };
        const SAID: &str = "have a coordinate that isn't a number under a bounding box that is one";
        const KEPT: &str = "have a coordinate that isn't a number (NaN or infinite): their features are kept without geometry";
        // A read says the shapes it gave without geometry as dropped geometry, and those an area
        // read left out as dropped features, which the checks below see.
        let said = |notes: &[crate::loss::Note]| {
            notes
                .iter()
                .filter(|n| n.contains(SAID))
                .inspect(|n| assert_eq!(n.loss, Some(crate::loss::LossCode::DroppedFeature), "{n:?}"))
                .map(|n| n.text.clone())
                .collect::<Vec<_>>()
        };
        let kept = |notes: &[crate::loss::Note]| {
            notes
                .iter()
                .filter(|n| n.contains(KEPT))
                .inspect(|n| assert_eq!(n.loss, Some(crate::loss::LossCode::DroppedGeometry), "{n:?}"))
                .map(|n| n.text.clone())
                .collect::<Vec<_>>()
        };
        // Skips, features without geometry given, and the two notes.
        let chunk_notes = |src: &dyn FeatureSource, extent| {
            let mut bare = 0;
            let batch = src
                .visit_chunks(extent, 1 << 20, &mut |f| {
                    bare += f.iter().filter(|f| f.geometry.is_none()).count();
                    Ok(())
                })
                .unwrap();
            (batch.skipped, bare, said(&batch.notes), kept(&batch.notes))
        };
        let clean = open_path(&write("clean.shp"), None).unwrap();
        let (_, report) = crate::source::materialize(clean.as_ref()).unwrap();
        assert!(said(&report.messages).is_empty(), "{:?}", report.messages);
        assert!(said(&clean.read(&Request::all()).unwrap().notes).is_empty());
        assert!(kept(&clean.read(&Request::all()).unwrap().notes).is_empty());
        assert_eq!(chunk_notes(clean.as_ref(), None), (0, 0, Vec::new(), Vec::new()));
        // The second record (each record 8 + 80 bytes, so its content at 100 + 88 + 8): its first
        // point's x at 196 + 48 = 244, its stored box (1, 1, 2, 2) left as it is.
        let p = write("nan.shp");
        let mut b = std::fs::read(&p).unwrap();
        b[244..252].copy_from_slice(&f64::NAN.to_le_bytes());
        std::fs::write(&p, b).unwrap();
        let src = open_path(&p, None).unwrap();
        assert!(src.info().indexed);
        assert_eq!(src.info().extent, Extent::new(0.0, 0.0, 3.0, 3.0), "the stored box framed");
        let one = vec![format!(
            "1 shape(s) {SAID}: they have no geometry, so the read leaves them out, but the layer's extent and its index still take in their stored boxes"
        )];
        const BOXES: &str = ", but the layer's extent and its index still take in their stored boxes";
        let one_kept = vec![format!("1 shape(s) {KEPT}")];
        let one_kept_boxed = vec![format!("1 shape(s) {KEPT}{BOXES}")];
        // Kept without geometry, its attributes too, as a whole read of the file keeps it.
        let (ds, report) = crate::source::materialize(src.as_ref()).unwrap();
        assert_eq!((ds.features.len(), report.skipped), (3, 0));
        assert!(ds.features[1].geometry.is_none());
        let (whole, _) = crate::io::read_path(&p).unwrap();
        assert_eq!(whole.features.iter().map(|f| f.geometry.is_none()).collect::<Vec<_>>(), [false, true, false]);
        // Said once: kept without geometry, under its stored box.
        assert!(said(&report.messages).is_empty(), "{:?}", report.messages);
        assert_eq!(kept(&report.messages).len(), 1, "{:?}", report.messages);
        assert!(report.messages.iter().any(|m| m.ends_with(&one_kept_boxed[0])), "{:?}", report.messages);
        let all = src.read(&Request::all()).unwrap();
        assert_eq!((all.features.len(), all.skipped, said(&all.notes), kept(&all.notes)), (3, 0, Vec::new(), one_kept_boxed.clone()));
        // By area, over the stored box only: matched by it, left out (a shape without geometry is
        // in no area), its box said.
        let area = Some(Extent::new(1.4, 1.4, 1.6, 1.6));
        let by_area = src.read(&Request { extent: area, ..Request::all() }).unwrap();
        assert_eq!((by_area.features.len(), by_area.skipped, said(&by_area.notes), kept(&by_area.notes)), (0, 0, one.clone(), Vec::new()));
        assert_eq!(chunk_notes(src.as_ref(), None), (0, 1, Vec::new(), one_kept_boxed.clone()));
        assert_eq!(chunk_notes(src.as_ref(), area), (0, 0, one.clone(), Vec::new()));
        // A limited read visits a sample (here the first and third records), so its count is of
        // the shapes it read, not a total: the first record's point made NaN (content at 108,
        // its first x at 108 + 48 = 156).
        let p = write("nan_first.shp");
        let mut b = std::fs::read(&p).unwrap();
        b[156..164].copy_from_slice(&f64::NAN.to_le_bytes());
        std::fs::write(&p, b).unwrap();
        let src = open_path(&p, None).unwrap();
        let some = src.read(&Request { limit: 2, ..Request::all() }).unwrap();
        assert!(!some.complete);
        let sample = "1 of the shapes read (a sample of the layer, which may hold more)";
        assert_eq!(
            (some.features.len(), some.skipped, said(&some.notes), kept(&some.notes)),
            (2, 0, Vec::new(), vec![format!("{sample} {KEPT}{BOXES}")])
        );
        // A whole read of the same file still gives the total.
        assert_eq!(kept(&src.read(&Request::all()).unwrap().notes), one_kept_boxed);
        // The second record's stored box made backwards, (2, 2, 1, 1) at 200..232, over the same
        // NaN point: the index can't frame it from the points, so it's left out of the extent and
        // said as having no usable box, and the read doesn't claim the index took it in. Reads by
        // area (the map's) don't visit it, so no read note counts it: the source's open-time note
        // ("1 shape(s) have no usable bounding box", `SourceInfo::notes`) says it, which Add Data
        // gives as a notice when it adds the layer read in place, once (the engine's
        // `a_streamed_shapefile_says_a_shape_without_a_usable_box_once_as_it_is_added`).
        let p = write("nan_backwards.shp");
        let mut b = std::fs::read(&p).unwrap();
        for (at, v) in [(200, 2.0), (208, 2.0), (216, 1.0), (224, 1.0)] {
            b[at..at + 8].copy_from_slice(&f64::to_le_bytes(v));
        }
        b[244..252].copy_from_slice(&f64::NAN.to_le_bytes());
        std::fs::write(&p, b).unwrap();
        let src = open_path(&p, None).unwrap();
        let unboxed = "1 shape(s) have no usable bounding box";
        let (ds, report) = crate::source::materialize(src.as_ref()).unwrap();
        assert_eq!((ds.features.len(), report.skipped), (3, 0));
        assert!(said(&report.messages).is_empty(), "{:?}", report.messages);
        assert!(report.messages.iter().any(|m| m.contains(unboxed)), "{:?}", report.messages);
        let all = src.read(&Request::all()).unwrap();
        assert_eq!((all.skipped, said(&all.notes), kept(&all.notes)), (0, Vec::new(), one_kept.clone()));
        assert_eq!(chunk_notes(src.as_ref(), None), (0, 1, Vec::new(), one_kept));
    });
    std::fs::remove_dir_all(fixture).unwrap();
}
/// A streamed Shapefile leaves a record marked deleted out with its shape, as a whole read does,
/// and counts it; a clean one says nothing of it.
#[test]
fn a_streamed_shapefile_counts_its_deleted_records() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("pts.shp");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![crate::Field::new("name", crate::FieldType::Text)]);
    for (k, name) in ["a", "b", "c"].iter().enumerate() {
        ds.push(Some(Geometry::Point(Coord::new(k as f64, k as f64))), vec![crate::Value::Text((*name).into())]);
    }
    write_shapefile(&ds, &path);
    let said = |r: &crate::ReadReport| r.messages.iter().filter(|m| m.contains("marked deleted")).cloned().collect::<Vec<_>>();
    cache::with_index_dir(tmp.path().join("cache"), || {
        let (clean, report) = crate::source::materialize(&ShpSource::open_path(&path, "pts").unwrap()).unwrap();
        assert_eq!(clean.features.len(), 3);
        assert!(said(&report).is_empty(), "{:?}", report.messages);
        let dbf_path = path.with_extension("dbf");
        let mut dbf = std::fs::read(&dbf_path).unwrap();
        let header = usize::from(u16::from_le_bytes([dbf[8], dbf[9]]));
        let len = usize::from(u16::from_le_bytes([dbf[10], dbf[11]]));
        dbf[header + len] = b'*';
        std::fs::write(&dbf_path, &dbf).unwrap();
        let (ds, report) = crate::source::materialize(&ShpSource::open_path(&path, "pts").unwrap()).unwrap();
        let names: Vec<_> = ds.features.iter().map(|f| f.attrs[0].clone()).collect();
        assert_eq!(names, [crate::Value::Text("a".into()), crate::Value::Text("c".into())]);
        assert_eq!(said(&report), ["pts: 1 dBASE record marked deleted was left out, with its shape"]);
    });
}

/// Reads by area take each record's stored box on trust, so they find every shape only once a
/// whole read has seen each box hold its shape (#1065): a clean file of polygons or of points after
/// that read, and never a file whose stored box misses its shape (a stale one, left over from an
/// edit), by however little, which reads by area leave out.
#[test]
fn reads_by_area_find_every_shape_once_a_whole_read_has_seen_the_boxes_hold() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().to_path_buf();
    let square = |x: f64| {
        Geometry::Polygon(vec![vec![vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0), Coord::new(x + 1.0, 1.0), Coord::new(x, 0.0)]]])
    };
    let mut polygons = Dataset::new("squares", GeometryType::Polygon, vec![]);
    for x in [0.0, 2.0, 4.0] {
        polygons.push(Some(square(x)), vec![]);
    }
    let clean = folder.join("clean.shp");
    write_shapefile(&polygons, &clean);
    // The first record's stored box (at 112, four little-endian f64s) moved to 40..41: in order, but
    // away from its square.
    let stale = folder.join("stale.shp");
    write_shapefile(&polygons, &stale);
    let mut b = std::fs::read(&stale).unwrap();
    for (k, v) in [40.0f64, 40.0, 41.0, 41.0].iter().enumerate() {
        b[112 + 8 * k..120 + 8 * k].copy_from_slice(&v.to_le_bytes());
    }
    std::fs::write(&stale, b).unwrap();
    // One whose stored box misses its square by a millionth of a degree: its west side at 1e-6.
    let short = folder.join("short.shp");
    write_shapefile(&polygons, &short);
    let mut b = std::fs::read(&short).unwrap();
    b[112..120].copy_from_slice(&1e-6f64.to_le_bytes());
    std::fs::write(&short, b).unwrap();
    let mut points = Dataset::new("pts", GeometryType::Point, vec![]);
    points.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![]);
    let pts = folder.join("pts.shp");
    write_shapefile(&points, &pts);
    cache::with_index_dir(folder.join("cache"), || {
        let whole = |s: &ShpSource| s.visit_chunks(None, usize::MAX, &mut |_| Ok(())).unwrap();
        let s = ShpSource::open_path(&clean, "clean").unwrap();
        assert!(!s.finds_all_by_area(), "not before a whole read has looked");
        assert!(whole(&s).complete);
        assert!(s.finds_all_by_area(), "every box holds its square");
        let s = ShpSource::open_path(&stale, "stale").unwrap();
        whole(&s);
        assert!(!s.finds_all_by_area(), "a stored box misses its square");
        let s = ShpSource::open_path(&short, "short").unwrap();
        whole(&s);
        assert!(!s.finds_all_by_area(), "a stored box misses its square by a millionth of a degree");
        // Points are looked at too: a record's own type is read, whatever the header says.
        let s = ShpSource::open_path(&pts, "pts").unwrap();
        assert!(!s.finds_all_by_area(), "not before a whole read has looked");
        whole(&s);
        assert!(s.finds_all_by_area(), "each point is its own box");
    });
}

/// A Shapefile says whether it is as it was opened (#1065): yes until it is written again (on Unix
/// at the same size and time too), and a read's error once it is gone.
#[test]
fn a_shapefile_says_whether_it_is_as_it_was_opened() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("pts.shp");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![]);
    write_shapefile(&ds, &path);
    cache::with_index_dir(tmp.path().join("cache"), || {
        let s = ShpSource::open_path(&path, "pts").unwrap();
        assert!(s.same_as_opened().unwrap(), "as opened");
        // The same size, its time set back: the change time still moves. It moves with the
        // system's coarse clock, so a write in the tick the file was opened in leaves it as it
        // was: written again until it has moved (a few milliseconds).
        let dbf = path.with_extension("dbf");
        let modified = std::fs::metadata(&dbf).unwrap().modified().unwrap();
        let bytes = std::fs::read(&dbf).unwrap();
        #[cfg(unix)]
        let changed_at = |p: &std::path::Path| {
            use std::os::unix::fs::MetadataExt;
            let m = std::fs::metadata(p).unwrap();
            (m.ctime(), m.ctime_nsec())
        };
        #[cfg(unix)]
        let opened_at = changed_at(&dbf);
        let rewrite = || {
            std::fs::write(&dbf, &bytes).unwrap();
            std::fs::File::options().write(true).open(&dbf).unwrap().set_modified(modified).unwrap();
        };
        rewrite();
        #[cfg(unix)]
        {
            let give_up = std::time::Instant::now() + std::time::Duration::from_secs(2); // test-wait: the change time moves with the system's clock tick, which no signal announces; two seconds cover a file system that keeps whole seconds.
            while changed_at(&dbf) == opened_at && std::time::Instant::now() < give_up {
                std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: a pause between writes, so the file isn't written thousands of times a tick.
                rewrite();
            }
            assert!(changed_at(&dbf) != opened_at, "the change time did not move within two seconds");
        }
        #[cfg(unix)]
        assert!(!s.same_as_opened().unwrap(), "written again at the same size and time");
        let s = ShpSource::open_path(&path, "pts").unwrap();
        ds.push(Some(Geometry::Point(Coord::new(2.0, 2.0))), vec![]);
        write_shapefile(&ds, &path);
        assert!(!s.same_as_opened().unwrap(), "written again");
        std::fs::remove_file(&path).unwrap();
        assert!(s.same_as_opened().is_err(), "gone");
    });
}

/// The ids a complete read with this own box (no longitude/latitude extent) gives.
fn without_shape(s: &ShpSource, own: Option<(crate::raster::Crs, Extent)>) -> Vec<u64> {
    let mut ids = Vec::new();
    s.visit_request_chunks(&Request { extent: None, limit: usize::MAX, own }, 4096, &mut |chunk| {
        ids.extend(chunk.iter().map(|f| f.id));
        Ok(())
    })
    .unwrap();
    ids
}

/// A complete read by a box in the file's own system (#2788) gives the shapes meeting it and no
/// row without a shape, as a read by area in longitude/latitude does, also when it gives no
/// longitude/latitude extent beside the box.
#[test]
fn a_complete_read_by_its_own_box_leaves_out_rows_without_a_shape() {
    let utm = crate::raster::Crs::from_epsg(32631).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("pts.shp");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for (i, p) in
        [Some((450_000.0, 5_410_000.0)), None, Some((460_000.0, 5_420_000.0)), Some((900_000.0, 5_000_000.0))].into_iter().enumerate()
    {
        ds.push(p.map(|(x, y)| Geometry::Point(Coord::new(x, y))), vec![Value::Int(i as i64)]);
    }
    ds.held_in = utm;
    crate::io::write_path_in(&ds, &path, utm).unwrap();
    // The first record made a shape of no geometry (its type, at 108, 0), as other writers give
    // a feature without one.
    let mut b = std::fs::read(&path).unwrap();
    b[108..112].copy_from_slice(&0i32.to_le_bytes());
    std::fs::write(&path, b).unwrap();
    cache::with_index_dir(tmp.path().join("cache"), || {
        let s = ShpSource::open_path(&path, "pts").unwrap();
        let own = Extent::new(440_000.0, 5_400_000.0, 470_000.0, 5_430_000.0);
        let mut got = Vec::new();
        s.visit_request_chunks(&Request { extent: None, limit: usize::MAX, own: Some((utm, own)) }, 4096, &mut |chunk| {
            got.extend(chunk.iter().map(|f| f.id));
            Ok(())
        })
        .unwrap();
        // What a whole read gives, the features with a shape in the box.
        let mut expected = Vec::new();
        let mut rows = 0;
        s.visit_chunks(None, 4096, &mut |chunk| {
            rows += chunk.len();
            expected.extend(chunk.iter().filter(|f| f.geometry.as_ref().is_some_and(|g| g.extent().intersects(&own))).map(|f| f.id));
            Ok(())
        })
        .unwrap();
        assert!(rows > expected.len() && !expected.is_empty(), "{rows} rows, {expected:?} in the box");
        assert_eq!(got, expected, "the points in the box, not a row without a shape or the far point");
        assert!(without_shape(&s, None).contains(&1), "a whole read gives the row without a shape");
        // A box in another system is read as if absent: every row, the one without a shape too.
        let lonlat = Some((crate::raster::Crs::LonLat, own));
        assert_eq!(without_shape(&s, lonlat), without_shape(&s, None), "a box in another system reads everything");
        // A box over the whole plane reads everything too, as a whole read does.
        assert_eq!(without_shape(&s, Some((utm, super::super::whole_plane()))), without_shape(&s, None));
    });
}

/// A read by feature ids gives exactly those features, in file order whatever order they are
/// asked in, leaves out ids the file doesn't hold, and doesn't count as the whole read that looks
/// at the stored boxes (#2788).
#[test]
fn a_read_by_ids_gives_those_features_in_file_order() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("pts.shp");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..300 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i % 20), f64::from(i / 20)))), vec![Value::Int(i64::from(i))]);
    }
    write_shapefile(&ds, &path);
    cache::with_index_dir(tmp.path().join("cache"), || {
        let s = ShpSource::open_path(&path, "pts").unwrap();
        assert!(s.visits_ids());
        let mut got = Vec::new();
        let batch = s
            .visit_ids_chunks(&[250, 3, 0, 120, 3, 9_999], 4096, &mut |chunk| {
                got.extend(chunk.iter().map(|f| (f.id, f.attrs.first().cloned())));
                Ok(())
            })
            .unwrap();
        assert!(batch.complete);
        // Ids from 1: 0 and 9,999 aren't records of this file.
        assert_eq!(got, [(3, Some(Value::Int(2))), (120, Some(Value::Int(119))), (250, Some(Value::Int(249)))]);
        assert!(!s.finds_all_by_area(), "a read by ids isn't the whole read that looks at the boxes");
    });
}

/// A streamed Shapefile whose `.shp` header declares a stale file length (such as 50 words / 100
/// bytes) still reads all its shapes and reports the mismatch; a clean file says nothing (#4516).
#[test]
fn streamed_shapefile_reports_header_length_mismatch() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("bad.shp");
    let mut ds = Dataset::new("bad", GeometryType::Point, vec![Field::new("ID", FieldType::Integer)]);
    for i in 1..=5i64 {
        ds.push(Some(Geometry::Point(Coord::new(-45.0 + (i as f64 - 1.0) * 0.1, -20.0 + (i as f64 - 1.0) * 0.1))), vec![Value::Int(i)]);
    }
    write_shapefile(&ds, &path);
    cache::with_index_dir(tmp.path().join("cache-clean"), || {
        let clean = ShpSource::open_path(&path, "good").unwrap();
        assert!(clean.info().notes.iter().all(|n| !n.contains("header says the file is")), "{:?}", clean.info().notes);
    });
    let mut shp = std::fs::read(&path).unwrap();
    let actual_len = shp.len();
    shp[24..28].copy_from_slice(&50i32.to_be_bytes());
    std::fs::write(&path, &shp).unwrap();
    cache::with_index_dir(tmp.path().join("cache-bad"), || {
        let src = ShpSource::open_path(&path, "bad").unwrap();
        assert_eq!(src.info().geometry_type, GeometryType::Point);
        assert_eq!(src.info().count, Some(5));
        let all = src.read(&Request::all()).unwrap();
        assert_eq!(all.features.len(), 5);
        let want =
            format!("the .shp header says the file is 100 bytes, but it holds {actual_len}; the shapes were read to the end of the file");
        assert!(src.info().notes.iter().any(|n| n == &want), "{:?}", src.info().notes);
    });
}
