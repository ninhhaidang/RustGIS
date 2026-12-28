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
    let scanned = index::scanned(&path, b.len() as u64, &crate::sidecar::shx_at(&path).unwrap()).unwrap();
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
        // A null shape, listed in the `.shx` too, which orders the records.
        let mut entries = shx_entries(&p);
        entries.push((bytes.len() as i32 / 2, 2));
        bytes.extend_from_slice(&2i32.to_be_bytes());
        bytes.extend_from_slice(&2i32.to_be_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
        let words = bytes.len() as i32 / 2;
        bytes[24..28].copy_from_slice(&words.to_be_bytes());
        std::fs::write(&p, bytes).unwrap();
        set_shx(&p, &entries);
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

/// A whole read refuses a Shapefile replaced while its rows are read, rather than mixing the two files.
#[test]
fn a_whole_read_refuses_a_shapefile_replaced_while_it_is_read() {
    // A whole read (a copy, Load All) reads the rows a part at a time: a .shp or .dbf replaced
    // meanwhile would mix two files, so the read is refused and nothing is kept.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("grid.shp");
    points_shapefile(&path);
    let later = |p: &Path| {
        let at = std::fs::metadata(p).unwrap().modified().unwrap() + std::time::Duration::from_secs(10);
        std::fs::File::options().write(true).open(p).unwrap().set_modified(at).unwrap();
    };
    let ok = |_: usize| Ok(());
    cache::with_index_dir(tmp.path().join("cache"), || {
        let s = ShpSource::open_path(&path, "grid").unwrap();
        let mut rows = 0;
        s.visit_whole_rows(&ok, &mut |_, _| {
            rows += 1;
            Ok(())
        })
        .unwrap()
        .unwrap();
        assert_eq!(rows, 600, "as it is");
        for ext in ["shp", "dbf"] {
            let s = ShpSource::open_path(&path, "grid").unwrap();
            let mut first = true;
            let e = s
                .visit_whole_rows(&ok, &mut |_, _| {
                    if std::mem::take(&mut first) {
                        later(&path.with_extension(ext));
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap_err()
                .to_string();
            assert!(e.contains("changed on disk while it was read"), "{ext}: {e}");
        }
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

/// Ten squares, `n` from 0 to 9, the last drawn with nine points instead of five, so a record
/// given its shape grows.
fn squares(path: &Path) {
    let mut ds = Dataset::new("sq", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..10 {
        let x = f64::from(i) * 2.0;
        let mut ring = vec![Coord::new(x, 0.0), Coord::new(x, 1.0), Coord::new(x + 1.0, 1.0), Coord::new(x + 1.0, 0.0)];
        if i == 9 {
            ring = vec![
                Coord::new(x, 0.0),
                Coord::new(x - 0.5, 0.5),
                Coord::new(x, 1.0),
                Coord::new(x + 0.5, 1.5),
                Coord::new(x + 1.0, 1.0),
                Coord::new(x + 1.5, 0.5),
                Coord::new(x + 1.0, 0.0),
                Coord::new(x + 0.5, -0.5),
            ];
        }
        ring.push(ring[0]);
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Int(i64::from(i))]);
    }
    write_shapefile(&ds, path);
}

/// The `.shx`'s entries (offset and content length, in 16-bit words).
fn shx_entries(path: &Path) -> Vec<(i32, i32)> {
    let shx = std::fs::read(path.with_extension("shx")).unwrap();
    shx[100..].chunks(8).map(|e| (i32::from_be_bytes(e[..4].try_into().unwrap()), i32::from_be_bytes(e[4..].try_into().unwrap()))).collect()
}

/// The `.shx` written again with `entries`, its header's length theirs, and its time a second on
/// (a write in the same tick of the file system's clock, at the same size, keeps its stamp).
fn set_shx(path: &Path, entries: &[(i32, i32)]) {
    let at = path.with_extension("shx");
    let was = std::fs::metadata(&at).unwrap().modified().unwrap();
    let mut shx = std::fs::read(&at).unwrap()[..100].to_vec();
    shx[24..28].copy_from_slice(&((100 + 8 * entries.len() as i32) / 2).to_be_bytes());
    for (at, len) in entries {
        shx.extend(at.to_be_bytes());
        shx.extend(len.to_be_bytes());
    }
    std::fs::write(&at, shx).unwrap();
    std::fs::File::options().write(true).open(&at).unwrap().set_modified(was + std::time::Duration::from_secs(1)).unwrap();
}

/// Row `row` given the shape of row `from`, written at the end of the `.shp` with the `.shx`
/// pointed at it and its old record left where it was, as an editor writes a shape that grew.
fn grow(path: &Path, row: usize, from: usize) {
    let mut entries = shx_entries(path);
    let mut shp = std::fs::read(path).unwrap();
    let (at, len) = entries[from];
    let content = shp[at as usize * 2 + 8..(at + 4 + len) as usize * 2].to_vec();
    entries[row] = ((shp.len() / 2) as i32, len);
    shp.extend((row as i32 + 1).to_be_bytes());
    shp.extend(len.to_be_bytes());
    shp.extend(content);
    let words = (shp.len() / 2) as i32;
    shp[24..28].copy_from_slice(&words.to_be_bytes());
    std::fs::write(path, shp).unwrap();
    set_shx(path, &entries);
}

/// Each row's attributes and shape, in order.
fn rows(ds: &Dataset) -> Vec<(Vec<Value>, Option<Geometry>)> {
    ds.features.iter().map(|f| (f.attrs.clone(), f.geometry.clone())).collect()
}

/// The rows of the Shapefile at `path` read in place, after checking a read whole gives the same.
fn in_place_as_whole(path: &Path) -> Vec<(Vec<Value>, Option<Geometry>)> {
    let (whole, _) = crate::io::read_shapefile_in(path, "sq", None).unwrap();
    let (streamed, _) = crate::source::materialize(&ShpSource::open_path(path, "sq").unwrap()).unwrap();
    assert_eq!(rows(&streamed), rows(&whole), "{}", path.display());
    rows(&streamed)
}

/// Read in place, a Shapefile's shapes are paired with its `.dbf`'s rows by its `.shx`, as a read
/// whole pairs them: a record that grew and was written at the end goes with its row, the old one
/// left behind is no row's, and a `.shx` in another order than the file's is followed (#5830).
#[test]
fn a_streamed_shapefile_pairs_its_rows_with_shapes_by_its_shx() {
    let tmp = tempfile::tempdir().unwrap();
    cache::with_index_dir(tmp.path().join("cache"), || {
        let path = tmp.path().join("sq.shp");
        squares(&path);
        let clean = in_place_as_whole(&path);
        assert_eq!(clean.len(), 10);
        let s = ShpSource::open_path(&path, "sq").unwrap();
        assert!(s.info().notes.is_empty(), "{:?}", s.info().notes);

        grow(&path, 3, 9);
        let grown = in_place_as_whole(&path);
        assert_eq!(grown.len(), 10, "the old record isn't a row");
        assert_eq!(grown[3], (vec![Value::Int(3)], clean[9].1.clone()));
        assert_eq!(grown[4], clean[4]);
        let s = ShpSource::open_path(&path, "sq").unwrap();
        assert!(s.info().notes.is_empty(), "the record left behind isn't a loss: {:?}", s.info().notes);

        // Saved indexes follow the `.shx` they were built by: one written again, the `.shp` as it
        // was, is read in its new order.
        let mut entries = shx_entries(&path);
        entries.swap(0, 1);
        set_shx(&path, &entries);
        assert!(!s.same_as_opened().unwrap(), "the .shx was written again");
        let swapped = in_place_as_whole(&path);
        assert_eq!(swapped[0], (vec![Value::Int(0)], clean[1].1.clone()));
        assert_eq!(swapped[1], (vec![Value::Int(1)], clean[0].1.clone()));
    });
}

/// A `.shx` is hostile input: a place before the records, past the end, below 0 or repeated, and a
/// record running past the end, each read as a read whole reads it, and fewer entries than rows
/// too. One that can't be followed is said, and the file read in its own order.
#[test]
fn a_streamed_shapefile_reads_a_damaged_shx_as_a_whole_read_does() {
    let tmp = tempfile::tempdir().unwrap();
    cache::with_index_dir(tmp.path().join("cache"), || {
        let path = tmp.path().join("sq.shp");
        squares(&path);
        let clean = in_place_as_whole(&path);
        let good = shx_entries(&path);
        let words = (std::fs::metadata(&path).unwrap().len() / 2) as i32;
        let mut bad = good.clone();
        bad[2].0 = words + 100;
        bad[3].0 = i32::MIN;
        bad[4] = bad[5];
        // 8 bytes before the end: a record header there, of the last point's bytes, runs past it.
        bad[6].0 = words - 4;
        set_shx(&path, &bad);
        let damaged = in_place_as_whole(&path);
        let s = ShpSource::open_path(&path, "sq").unwrap();
        assert!(
            s.info()
                .notes
                .iter()
                .any(|n| n.loss == Some(crate::loss::LossCode::DroppedFeature) && n.contains("3 shape(s) have no usable bounding box")),
            "{:?}",
            s.info().notes
        );
        assert_eq!(damaged.len(), 7);
        assert_eq!(damaged[2], (vec![Value::Int(4)], clean[5].1.clone()), "row 4 read from row 5's place");

        // A place in the file's header: no record, skipped and said. (A read whole takes the header
        // for a record of no shape, as the `shapefile` crate reads it.)
        let mut zero = good.clone();
        zero[1].0 = 0;
        set_shx(&path, &zero);
        let s = ShpSource::open_path(&path, "sq").unwrap();
        assert!(
            s.info()
                .notes
                .iter()
                .any(|n| n.loss == Some(crate::loss::LossCode::DroppedFeature) && n.contains("1 shape(s) have no usable bounding box")),
            "{:?}",
            s.info().notes
        );
        let mut skipped = clean.clone();
        skipped.remove(1);
        assert_eq!(rows(&crate::source::materialize(&s).unwrap().0), skipped);

        set_shx(&path, &good[..8]);
        assert_eq!(in_place_as_whole(&path), clean[..8]);
        let s = ShpSource::open_path(&path, "sq").unwrap();
        assert!(
            s.info().notes.iter().any(|n| n.contains("the .shx lists 8 shapes and the .dbf 10 rows; rows are matched by the .shx's order")),
            "{:?}",
            s.info().notes
        );

        // Not a `.shx` at all: a read whole refuses it, one in place says so and reads in file order.
        set_shx(&path, &good);
        let mut shx = std::fs::read(path.with_extension("shx")).unwrap();
        shx[..4].copy_from_slice(&[0; 4]);
        std::fs::write(path.with_extension("shx"), shx).unwrap();
        let s = ShpSource::open_path(&path, "sq").unwrap();
        assert!(
            s.info()
                .notes
                .iter()
                .any(|n| n.loss == Some(crate::loss::LossCode::AssumedShapefileOrder)
                    && n.contains("the .shx isn't one, so shapes are paired")),
            "{:?}",
            s.info().notes
        );
        assert_eq!(rows(&crate::source::materialize(&s).unwrap().0), clean);

        // A directory at the `.shx` path is reported as unusable before falling back to file order.
        std::fs::remove_file(path.with_extension("shx")).unwrap();
        std::fs::create_dir(path.with_extension("shx")).unwrap();
        let s = ShpSource::open_path(&path, "sq").unwrap();
        assert!(
            s.info().notes.iter().any(|n| n.loss == Some(crate::loss::LossCode::AssumedShapefileOrder)
                && n.contains("the .shx isn't a file, so shapes are paired")),
            "{:?}",
            s.info().notes
        );
        assert_eq!(rows(&crate::source::materialize(&s).unwrap().0), clean);
        std::fs::remove_dir(path.with_extension("shx")).unwrap();

        // Without a `.shx`, opening with a `.dbf` mismatch still names the `.shp` and file order.
        let mut shp_bytes = std::fs::read(&path).unwrap();
        let cut = good[8].0 as usize * 2;
        shp_bytes.truncate(cut);
        shp_bytes[24..28].copy_from_slice(&((cut / 2) as i32).to_be_bytes());
        std::fs::write(&path, shp_bytes).unwrap();
        let s = ShpSource::open_path(&path, "sq").unwrap();
        assert!(
            s.info().notes.iter().any(|n| n.contains("the .shp holds 8 shapes and the .dbf 10 rows; rows are matched by position")),
            "{:?}",
            s.info().notes
        );
        assert!(s.info().notes.iter().all(|n| n.loss != Some(crate::loss::LossCode::AssumedShapefileOrder)), "{:?}", s.info().notes);
    });
}

/// Opening without a `.shx` and adding one later invalidates `same_as_opened`, and a same-size
/// `.shx` edit with pre-1970 timestamps still invalidates the cached spatial index.
#[test]
fn shx_appearance_and_pre_epoch_timestamps_invalidate_state() {
    let tmp = tempfile::tempdir().unwrap();
    cache::with_index_dir(tmp.path().join("cache"), || {
        let path = tmp.path().join("sq.shp");
        squares(&path);
        let clean = in_place_as_whole(&path);
        let shx_path = path.with_extension("shx");
        let orig_shx = std::fs::read(&shx_path).unwrap();
        std::fs::remove_file(&shx_path).unwrap();

        let without_shx = ShpSource::open_path(&path, "sq").unwrap();
        assert!(without_shx.same_as_opened().unwrap());
        std::fs::write(&shx_path, &orig_shx).unwrap();
        assert!(!without_shx.same_as_opened().unwrap(), "a newly added .shx must invalidate same_as_opened");

        // Pre-1970 timestamps: two distinct pre-epoch mtimes at the same size must not collide.
        let t1 = std::time::UNIX_EPOCH - std::time::Duration::from_secs(20);
        let t2 = std::time::UNIX_EPOCH - std::time::Duration::from_secs(10);
        let set_time = |t: std::time::SystemTime| {
            std::fs::File::options().write(true).open(&shx_path).unwrap().set_modified(t).unwrap();
        };
        set_time(t1);
        let first = in_place_as_whole(&path);
        assert_eq!(first[0], clean[0]);
        let mut entries = shx_entries(&path);
        entries.swap(0, 1);
        let mut reordered = orig_shx[..100].to_vec();
        for (at, len) in &entries {
            reordered.extend(at.to_be_bytes());
            reordered.extend(len.to_be_bytes());
        }
        assert_eq!(reordered.len(), orig_shx.len());
        std::fs::write(&shx_path, &reordered).unwrap();
        set_time(t2);
        let second = in_place_as_whole(&path);
        assert_eq!(second[0], (vec![Value::Int(0)], clean[1].1.clone()));
    });
}

/// Distinct `.shx` sidecars behind symlink aliases to the same `.shp` never share a disk cache
/// entry, even when their sizes and modification times match, and the retained open guard is
/// enforced on `.shx` during later scan-fallback reads and `same_as_opened`.
#[cfg(unix)]
#[test]
fn shx_cache_identity_and_retained_open_guard() {
    let tmp = tempfile::tempdir().unwrap();
    let protected = tmp.path().join("protected");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&protected).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let protected = protected.canonicalize().unwrap();
    let project = project.canonicalize().unwrap();

    cache::with_index_dir(tmp.path().join("cache"), || {
        let base = project.join("base.shp");
        squares(&base);
        let clean = in_place_as_whole(&base);
        let entries = shx_entries(&base);

        // Two symlink aliases to the same `.shp` with distinct `.shx` files of equal size & mtime.
        let dir_a = project.join("a");
        let dir_b = project.join("b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let shp_a = dir_a.join("alias.shp");
        let shp_b = dir_b.join("alias.shp");
        std::os::unix::fs::symlink(&base, &shp_a).unwrap();
        std::os::unix::fs::symlink(&base, &shp_b).unwrap();
        std::fs::copy(base.with_extension("dbf"), shp_a.with_extension("dbf")).unwrap();
        std::fs::copy(base.with_extension("dbf"), shp_b.with_extension("dbf")).unwrap();
        let shx_orig = std::fs::read(base.with_extension("shx")).unwrap();
        std::fs::write(shp_a.with_extension("shx"), &shx_orig).unwrap();
        let mut swapped = entries.clone();
        swapped.swap(0, 1);
        let mut shx_swapped = shx_orig[..100].to_vec();
        for (at, len) in &swapped {
            shx_swapped.extend(at.to_be_bytes());
            shx_swapped.extend(len.to_be_bytes());
        }
        std::fs::write(shp_b.with_extension("shx"), &shx_swapped).unwrap();
        let same_time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        std::fs::File::options().write(true).open(shp_a.with_extension("shx")).unwrap().set_modified(same_time).unwrap();
        std::fs::File::options().write(true).open(shp_b.with_extension("shx")).unwrap().set_modified(same_time).unwrap();

        let rows_a = in_place_as_whole(&shp_a);
        let rows_b = in_place_as_whole(&shp_b);
        assert_eq!(rows_a[0], clean[0]);
        assert_eq!(rows_b[0], (vec![Value::Int(0)], clean[1].1.clone()));
    });

    // Retained open guard on open, scan-fallback reads, and `same_as_opened`.
    let shp = project.join("guarded.shp");
    squares(&shp);
    let secret_shx = protected.join("secret.shx");
    std::fs::copy(shp.with_extension("shx"), &secret_shx).unwrap();

    let guard = crate::open_guard::Guard::new(vec![protected.clone()], std::slice::from_ref(&shp), "run it yourself in RustGIS")
        .inside(project.clone());
    let mut source = cache::with_index_dir(tmp.path().join("cache2"), || {
        crate::open_guard::with_guard(Some(guard.clone()), || ShpSource::open_path(&shp, "guarded"))
    })
    .unwrap();
    // Switch to the scan fallback to exercise post-open `.shx` rediscovery under the retained guard.
    let shp_len = std::fs::metadata(&shp).unwrap().len();
    source.index = index::Index::scanning(&shp, shp_len, &mut crate::loss::Notes::new()).unwrap();
    assert!(!source.index.indexed(), "test must exercise the scan fallback");

    // Swap `.shx` for a symlink into the protected folder after open, with no thread guard active.
    std::fs::remove_file(shp.with_extension("shx")).unwrap();
    std::os::unix::fs::symlink(&secret_shx, shp.with_extension("shx")).unwrap();
    let err = source.read(&Request::all()).unwrap_err();
    assert!(matches!(err, crate::DataError::Io(ref e) if crate::open_guard::refusal(e)), "expected guard refusal on read: {err:?}");
    let err = source.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap_err();
    assert!(matches!(err, crate::DataError::Io(ref e) if crate::open_guard::refusal(e)), "expected guard refusal on visit_chunks: {err:?}");
    let err = source.same_as_opened().unwrap_err();
    assert!(
        matches!(err, crate::DataError::Io(ref e) if crate::open_guard::refusal(e)),
        "expected guard refusal on same_as_opened: {err:?}"
    );
    // Reopening under the guard also refuses the forbidden `.shx` instead of falling back to file order.
    let err = cache::with_index_dir(tmp.path().join("cache3"), || {
        crate::open_guard::with_guard(Some(guard), || ShpSource::open_path(&shp, "guarded"))
    })
    .err()
    .expect("expected open_path to refuse forbidden .shx");
    assert!(matches!(err, crate::DataError::Io(ref e) if crate::open_guard::refusal(e)), "expected guard refusal on open_path: {err:?}");
}

/// Shapefiles GDAL wrote, one with a shape that grew written at the end of its `.shp` (as it leaves
/// it with `AUTO_REPACK=NO`) and one whose `.shx` then lists the records in another order, read
/// alike in place, whole and by GDAL (#5830).
#[test]
fn shapefiles_gdal_grew_or_reordered_read_alike_in_place_whole_and_by_gdal() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    use std::process::Command;
    let gdal = |name: &str| Command::new(crate::source::gdal::program(name).unwrap());
    let run = |c: &mut Command| {
        let out = c.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    let tmp = tempfile::tempdir().unwrap();
    cache::with_index_dir(tmp.path().join("cache"), || {
        let ours = tmp.path().join("ours.shp");
        squares(&ours);
        let path = tmp.path().join("sq.shp");
        run(gdal("ogr2ogr").args(["-f", "ESRI Shapefile"]).arg(&path).arg(&ours));
        run(gdal("ogrinfo")
            .args(["-q", "-oo", "AUTO_REPACK=NO", "-dialect", "sqlite", "-sql"])
            .arg("UPDATE sq SET geometry = (SELECT geometry FROM sq WHERE n = 9) WHERE n = 3")
            .arg(&path));
        let mut entries = shx_entries(&path);
        assert!(entries[3].0 > entries[9].0, "GDAL wrote the grown shape at the end: {entries:?}");
        // Each row's `n` and its shape's point count, in the order GDAL gives them.
        let by_gdal = || -> Vec<(i64, usize)> {
            let csv = run(gdal("ogr2ogr").args(["-f", "CSV", "-lco", "GEOMETRY=AS_WKT", "/vsistdout/"]).arg(&path));
            csv.lines()
                .skip(1)
                .map(|l| {
                    let (wkt, n) = l.rsplit_once(',').unwrap();
                    (n.trim().parse().unwrap(), wkt.matches(',').count() + 1)
                })
                .collect()
        };
        let ours = |rows: Vec<(Vec<Value>, Option<Geometry>)>| -> Vec<(i64, usize)> {
            rows.into_iter()
                .map(|(attrs, g)| {
                    let Some(Value::Int(n)) = attrs.first() else { panic!("{attrs:?}") };
                    let Some(Geometry::Polygon(rings)) = g else { panic!("{g:?}") };
                    (*n, rings.iter().flatten().map(Vec::len).sum())
                })
                .collect()
        };
        let grown = by_gdal();
        assert_eq!(grown.get(3), Some(&(3, 9)), "{grown:?}");
        assert_eq!(ours(in_place_as_whole(&path)), grown);
        entries.swap(0, 3);
        set_shx(&path, &entries);
        let reordered = by_gdal();
        assert_eq!(reordered.first(), Some(&(0, 9)), "{reordered:?}");
        assert_eq!(ours(in_place_as_whole(&path)), reordered);
    });
}

/// Without a saved index each read scans the records again: one that finds the `.shx` changed
/// since opening (now not one, or listing another order) would pair shapes and rows unlike the
/// layer as opened, and say nothing of it, so it is refused, saying to open the layer again.
#[test]
fn a_scan_that_finds_the_shx_changed_since_opening_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let shp = tmp.path().join("sq.shp");
    squares(&shp);
    let len = std::fs::metadata(&shp).unwrap().len();
    let opened = || {
        let mut source = cache::with_index_dir(tmp.path().join("cache"), || ShpSource::open_path(&shp, "sq")).unwrap();
        source.index = index::Index::scanning(&shp, len, &mut crate::loss::Notes::new()).unwrap();
        assert!(!source.index.indexed());
        source
    };
    let refused = |source: &ShpSource| {
        for e in [source.read(&Request::all()).unwrap_err(), source.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap_err()] {
            assert!(e.to_string().contains("changed since the layer was opened"), "{e}");
        }
    };
    let source = opened();
    assert_eq!(source.read(&Request::all()).unwrap().features.len(), 10, "as opened");
    // Another order.
    let entries = shx_entries(&shp);
    set_shx(&shp, &entries.iter().rev().copied().collect::<Vec<_>>());
    refused(&source);
    // Not a `.shx` any more: read in file order now, where it was followed at opening.
    set_shx(&shp, &entries);
    let source = opened();
    let mut bytes = std::fs::read(shp.with_extension("shx")).unwrap();
    bytes[..4].fill(0);
    std::fs::write(shp.with_extension("shx"), &bytes).unwrap();
    refused(&source);
    // Cut short: the scan would end early and the read be taken as whole.
    set_shx(&shp, &entries);
    let source = opened();
    let bytes = std::fs::read(shp.with_extension("shx")).unwrap();
    std::fs::write(shp.with_extension("shx"), &bytes[..bytes.len() - 16]).unwrap();
    refused(&source);
}

/// Whether a source is as it was opened is asked for each drawn layer on each frame: it looks at
/// the `.shx` found at opening by itself, never listing the folder, and a `.shx` that was no usable
/// file at opening (a link to nothing) and still isn't leaves it unchanged, so the layer isn't
/// drawn again on every frame. One come since, or the one there changed, still changes it.
#[test]
fn whether_a_shapefile_is_as_opened_looks_at_its_shx_without_listing_the_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let shp = tmp.path().join("sq.shp");
    squares(&shp);
    let open = || cache::with_index_dir(tmp.path().join("cache"), || ShpSource::open_path(&shp, "sq")).unwrap();
    let source = open();
    let before = crate::sidecar::listings();
    for _ in 0..100 {
        assert!(source.same_as_opened().unwrap());
    }
    assert_eq!(crate::sidecar::listings(), before, "no folder listed");
    set_shx(&shp, &shx_entries(&shp).into_iter().rev().collect::<Vec<_>>());
    assert!(!source.same_as_opened().unwrap(), "the .shx changed");

    // A link to nothing at opening (where one is made without rights): unchanged while it stays so.
    #[cfg(unix)]
    {
        std::fs::remove_file(shp.with_extension("shx")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("gone.shx"), shp.with_extension("shx")).unwrap();
        let source = open();
        let before = crate::sidecar::listings();
        for _ in 0..100 {
            assert!(source.same_as_opened().unwrap(), "no usable .shx, as at opening");
        }
        assert_eq!(crate::sidecar::listings(), before, "no folder listed");
        squares(&tmp.path().join("gone.shp"));
        assert!(!source.same_as_opened().unwrap(), "the link reaches a .shx now");
    }
    #[cfg(not(unix))]
    squares(&tmp.path().join("gone.shp"));

    // None at opening: one come since changes it, without a listing.
    std::fs::remove_file(shp.with_extension("shx")).unwrap();
    let source = open();
    let before = crate::sidecar::listings();
    assert!(source.same_as_opened().unwrap());
    std::fs::copy(tmp.path().join("gone.shx"), shp.with_extension("shx")).unwrap();
    assert!(!source.same_as_opened().unwrap(), "a .shx come since");
    assert_eq!(crate::sidecar::listings(), before, "no folder listed");

    // In other cases, where they are told apart: one come since in any case a reader takes, and
    // one a reader takes before the one found at opening.
    if !crate::sidecar::tests::ignores_case(tmp.path()) {
        std::fs::remove_file(shp.with_extension("shx")).unwrap();
        let source = open();
        std::fs::copy(tmp.path().join("gone.shx"), shp.with_extension("Shx")).unwrap();
        assert!(!source.same_as_opened().unwrap(), "a .Shx come since");
        std::fs::rename(shp.with_extension("Shx"), shp.with_extension("SHX")).unwrap();
        let source = open();
        assert!(source.same_as_opened().unwrap(), "as opened, with its .SHX");
        std::fs::copy(shp.with_extension("SHX"), shp.with_extension("shx")).unwrap();
        assert!(!source.same_as_opened().unwrap(), "a .shx is taken before the .SHX");

        // Beside another `.shp` of the name in another case, a reader takes the parts spelled in
        // this one's case first, and the check looks in that order too.
        let dir = tmp.path().join("paired");
        std::fs::create_dir(&dir).unwrap();
        let gone = tmp.path().join("gone.shp");
        for ext in ["shp", "dbf", "shx"] {
            std::fs::copy(gone.with_extension(ext), dir.join(format!("SQ.{}", ext.to_ascii_uppercase()))).unwrap();
            std::fs::copy(gone.with_extension(ext), dir.join(format!("SQ.{ext}"))).unwrap();
        }
        let upper = dir.join("SQ.SHP");
        let open_upper = || cache::with_index_dir(tmp.path().join("cache"), || ShpSource::open_path(&upper, "sq")).unwrap();
        assert!(open_upper().same_as_opened().unwrap(), "as opened, its .SHX taken before the other's .shx");
        std::fs::remove_file(dir.join("SQ.SHX")).unwrap();
        let source = open_upper();
        assert!(source.same_as_opened().unwrap(), "as opened, with the .shx alone");
        std::fs::copy(dir.join("SQ.shx"), dir.join("SQ.SHX")).unwrap();
        assert!(!source.same_as_opened().unwrap(), "a .SHX is taken before the .shx");
    }
}

/// A `.dbf` with other than one row a shape says so with its code: rows past the last shape are
/// left out (`dropped.feature`), shapes past the last row have no attributes (`dropped.value`).
/// Rows and shapes that pair say nothing.
#[test]
fn a_streamed_shapefile_codes_rows_and_shapes_that_dont_pair() {
    use crate::loss::LossCode;
    let tmp = tempfile::tempdir().unwrap();
    let shp = tmp.path().join("sq.shp");
    squares(&shp);
    let count_note =
        |s: &ShpSource| s.info().notes.iter().find(|n| n.contains(" rows; rows are matched by ")).map(|n| (n.loss, n.text.clone()));
    let open = |cache: &str| cache::with_index_dir(tmp.path().join(cache), || ShpSource::open_path(&shp, "sq")).unwrap();
    assert_eq!(count_note(&open("a")), None, "they pair");
    // The `.dbf` says 9 rows: the last shape has none.
    let dbf = shp.with_extension("dbf");
    let mut bytes = std::fs::read(&dbf).unwrap();
    bytes[4..8].copy_from_slice(&9u32.to_le_bytes());
    std::fs::write(&dbf, &bytes).unwrap();
    let (loss, text) = count_note(&open("b")).unwrap();
    assert_eq!(loss, Some(LossCode::DroppedValue), "{text}");
    assert!(text.ends_with("the 1 shape(s) past the last row have no attributes"), "{text}");
    // The `.shx` lists 8: the last two rows have no shape.
    bytes[4..8].copy_from_slice(&10u32.to_le_bytes());
    std::fs::write(&dbf, &bytes).unwrap();
    set_shx(&shp, &shx_entries(&shp)[..8]);
    let (loss, text) = count_note(&open("c")).unwrap();
    assert_eq!(loss, Some(LossCode::DroppedFeature), "{text}");
    assert!(text.ends_with("the 2 row(s) past the last shape are left out"), "{text}");
}

/// Every Shapefile reader takes its `.shx` alike ([`crate::sidecar::shx_at`]): followed when it
/// can be, else read in file order and said with `assumed.shapefile-order`, whole or in place,
/// loose or zipped, or as Publish reads the original it checks before writing over it. The
/// `.shx` lists the shapes backwards, so a reader that follows it pairs the last shape with the
/// first row.
#[test]
fn every_shapefile_reader_takes_a_shx_alike() {
    use crate::loss::LossCode;
    let tmp = tempfile::tempdir().unwrap();
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..5 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 1.0))), vec![Value::Int(i64::from(i))]);
    }
    type Make = fn(&Path);
    let cases: Vec<(&str, Make, bool)> = vec![
        ("followed", |_| {}, true),
        ("in upper case", |shx| std::fs::rename(shx, shx.with_extension("SHX")).unwrap(), true),
        (
            "not one",
            |shx| {
                let mut b = std::fs::read(shx).unwrap();
                b[..4].fill(0);
                std::fs::write(shx, b).unwrap();
            },
            false,
        ),
        (
            "cut short",
            |shx| {
                let b = std::fs::read(shx).unwrap();
                std::fs::write(shx, &b[..120]).unwrap();
            },
            false,
        ),
        (
            "a folder",
            |shx| {
                std::fs::remove_file(shx).unwrap();
                std::fs::create_dir(shx).unwrap();
            },
            false,
        ),
        #[cfg(unix)]
        (
            "a link to nothing",
            |shx| {
                std::fs::remove_file(shx).unwrap();
                std::os::unix::fs::symlink(shx.with_extension("gone"), shx).unwrap();
            },
            false,
        ),
        // Unreadable for its rights, where they hold (not for root).
        #[cfg(unix)]
        (
            "without the right to read it",
            |shx| {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(shx, std::fs::Permissions::from_mode(0o000)).unwrap();
            },
            false,
        ),
    ];
    // Every row's x: the index lists the shapes backwards, so paired as it says they run 4 to 0,
    // in file order 0 to 4.
    let xs = |ds: &Dataset| -> Vec<f64> {
        (0..ds.features.len())
            .map(|r| match ds.features.row(r).and_then(|f| f.geometry()).as_deref() {
                Some(Geometry::Point(c)) => c.x,
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let order_note = |report: &crate::ReadReport| report.messages.iter().any(|m| m.loss == Some(LossCode::AssumedShapefileOrder));
    for (i, (case, make, followed)) in cases.into_iter().enumerate() {
        let shp = tmp.path().join(format!("pts{i}.shp"));
        crate::io::write_path(&ds, &shp).unwrap();
        let shx = shp.with_extension("shx");
        let mut bytes = std::fs::read(&shx).unwrap();
        let entries: Vec<Vec<u8>> = bytes[100..].chunks(8).map(<[u8]>::to_vec).rev().collect();
        bytes.truncate(100);
        bytes.extend(entries.concat());
        std::fs::write(&shx, &bytes).unwrap();
        make(&shx);
        if case.starts_with("without") && std::fs::File::open(&shx).is_ok() {
            continue;
        }
        // Paired as the `.shx` says, or in file order.
        let want: Vec<f64> = if followed { vec![4.0, 3.0, 2.0, 1.0, 0.0] } else { vec![0.0, 1.0, 2.0, 3.0, 4.0] };
        let name = format!("pts{i}");
        let (whole, report) = crate::io::read_shapefile_in(&shp, &name, None).unwrap();
        assert_eq!((xs(&whole), order_note(&report)), (want.clone(), !followed), "{case}, whole: {:?}", report.messages);
        let source = cache::with_index_dir(tmp.path().join(format!("cache{i}")), || ShpSource::open_path(&shp, &name)).unwrap();
        let said = source.info().notes.iter().any(|m| m.loss == Some(LossCode::AssumedShapefileOrder));
        let (placed, _) = crate::source::materialize(&source).unwrap();
        assert_eq!((xs(&placed), said), (want.clone(), !followed), "{case}, in place: {:?}", source.info().notes);
        // From bytes, as a read-back reads them: the `.shx` the readers take, when it is a file.
        let original = match crate::sidecar::shx_at(&shp).unwrap() {
            crate::sidecar::ShxFound::File(at) => std::fs::read(at).ok(),
            _ => None,
        };
        let (shp_bytes, dbf_bytes) = (std::fs::read(&shp).unwrap(), std::fs::read(shp.with_extension("dbf")).unwrap());
        let (sliced, _) = crate::io::read_shapefile_slices_with_encoding(
            &shp_bytes,
            original.as_deref(),
            &dbf_bytes,
            None,
            None,
            &name,
            None,
            None,
            false,
        )
        .unwrap();
        assert_eq!(xs(&sliced), want, "{case}, from bytes");
        // Zipped, with the `.shx` when it is a file.
        let mut parts = vec![(format!("{name}.shp"), shp_bytes), (format!("{name}.dbf"), dbf_bytes)];
        parts.extend(original.map(|b| (format!("{name}.shx"), b)));
        let zip = crate::zip::write(&parts).unwrap();
        let (zipped, report) = crate::io::read_bytes(&format!("{name}.zip"), &zip).unwrap();
        assert_eq!(xs(&zipped), want, "{case}, zipped: {:?}", report.messages);
        assert_eq!(order_note(&report), !followed && parts.len() == 3, "{case}, zipped: {:?}", report.messages);
    }

    // Zipped, its `.shx` damaged in the archive (its compressed bytes): the archive's damage stops
    // the read, as any damaged member does, where a loose `.shx` that can't be read is read past.
    let shp = tmp.path().join("damaged.shp");
    crate::io::write_path(&ds, &shp).unwrap();
    let parts: Vec<(String, Vec<u8>)> =
        ["shp", "shx", "dbf"].iter().map(|e| (format!("damaged.{e}"), std::fs::read(shp.with_extension(e)).unwrap())).collect();
    let mut zip = crate::zip::write(&parts).unwrap();
    let word = |zip: &[u8], at: usize| usize::from(u16::from_le_bytes([zip[at], zip[at + 1]]));
    let header = (0..zip.len() - 30)
        .find(|&o| zip[o..o + 4] == *b"PK\x03\x04" && zip[o + 30..o + 30 + word(&zip, o + 26)].ends_with(b".shx"))
        .unwrap();
    let csize = u32::from_le_bytes(zip[header + 18..header + 22].try_into().unwrap()) as usize;
    let data = header + 30 + word(&zip, header + 26) + word(&zip, header + 28);
    zip[data..data + csize].iter_mut().for_each(|b| *b ^= 0x5A);
    let e = crate::io::read_bytes("damaged.zip", &zip).expect_err("refused").to_string();
    assert!(e.contains("damaged.shx"), "{e}");
    // So is a `.shx` packed in a way it isn't read in.
    let mut zip = crate::zip::write(&parts).unwrap();
    for (sig, method_at, name_len_at, name_at) in [(*b"PK\x03\x04", 8, 26, 30), (*b"PK\x01\x02", 10, 28, 46)] {
        let at = (0..zip.len() - name_at)
            .find(|&o| zip[o..o + 4] == sig && zip[o + name_at..o + name_at + word(&zip, o + name_len_at)].ends_with(b".shx"))
            .unwrap();
        zip[at + method_at..at + method_at + 2].copy_from_slice(&12u16.to_le_bytes());
    }
    let e = crate::io::read_bytes("damaged.zip", &zip).expect_err("refused").to_string();
    assert!(e.contains("unsupported compression"), "{e}");
}

/// A `.shx` read whole goes in the run's record of what it read with its bytes' digest, as the
/// other parts of a Shapefile read whole do ([`crate::io::shx_whole`], which Publish reads the
/// original's through too).
#[test]
fn a_shx_read_whole_is_recorded_with_its_digest() {
    let tmp = tempfile::tempdir().unwrap();
    let shp = tmp.path().join("sq.shp");
    squares(&shp);
    let capture = crate::provenance::Capture::start();
    crate::io::read_shapefile_in(&shp, "sq", None).unwrap();
    let shx: Vec<_> = capture.inputs().into_iter().filter(|i| i.path.ends_with(".shx")).collect();
    assert_eq!(shx.len(), 1, "{shx:?}");
    assert!(shx[0].sha256.is_some(), "{shx:?}");
}

/// A tool's whole read of a Shapefile past the cap is refused for its rows before its spatial index
/// is built, where its `.shx` counts them: nothing goes in the index cache, where building one for
/// a read refused anyway would take disk for nothing. Within the budget it reads as before.
#[test]
fn a_shapefile_too_large_to_read_whole_is_refused_before_its_index_is_built() {
    let tmp = tempfile::tempdir().unwrap();
    let shp = tmp.path().join("pts.shp");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..200 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 0.0))), vec![Value::Int(i64::from(i))]);
    }
    crate::io::write_path(&ds, &shp).unwrap();
    let dir = tmp.path().join("cache");
    let held = || std::fs::read_dir(&dir).map_or(0, Iterator::count);
    let rows = 200 * std::mem::size_of::<crate::Feature>() as u64;
    // Past the cap (a few bytes here), so a tool reads it in place.
    crate::io::with_max_bytes(64, || {
        cache::with_index_dir(dir.clone(), || {
            crate::source::read_budget::with_bytes_for_test(rows - 1, || {
                let e = crate::io::read_path(&shp).unwrap_err().to_string();
                assert!(e.contains("whole-read budget"), "{e}");
            });
            assert_eq!(held(), 0, "no index built");
            // Within it, with room for the read's workspace as well as its rows.
            crate::source::read_budget::with_bytes_for_test(64 << 20, || {
                assert_eq!(crate::io::read_path(&shp).unwrap().0.features.len(), 200);
            });
        })
    });
}

fn zip_entries(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let owned: Vec<(String, Vec<u8>)> = entries.iter().map(|(n, b)| ((*n).to_string(), b.to_vec())).collect();
    crate::zip::write(&owned).unwrap()
}

/// A zip of the Shapefile at `shp` (its `.shx` and `.dbf` beside it) under `names`' stem.
fn zip_shapefile(shp: &Path, stem: &str) -> Vec<u8> {
    let part = |ext: &str| std::fs::read(shp.with_extension(ext)).unwrap();
    zip_entries(&[(&format!("{stem}.shp"), &part("shp")), (&format!("{stem}.shx"), &part("shx")), (&format!("{stem}.dbf"), &part("dbf"))])
}

fn read_in_place(zip: &Path, stream: Option<bool>) -> crate::Result<Vec<crate::io::ZipLayerRead>> {
    let file = crate::provenance::open(zip).unwrap();
    let stream_opts = crate::io::ZipStreamOptions { stream, stream_above: 100_000, pick: None };
    crate::io::read_zip_layers_file_in_place(zip, &file, &crate::io::CsvOptions::default(), None, stream_opts)
}

fn unpacked(root: &Path) -> usize {
    std::fs::read_dir(root.join("zip-shp"))
        .map_or(0, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("zip-shp-")).count())
}

/// The index space planned for an unpacked copy follows the `.shx` when its header holds, and
/// the most records the `.shp` could hold when it's missing or cut short, as the scan then reads
/// every record.
#[test]
fn an_unpacked_copys_index_space_is_bounded_by_the_shp_without_a_whole_shx() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("pts.shp");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..5000 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 0.0))), vec![Value::Int(i64::from(i))]);
    }
    write_shapefile(&ds, &shp_path);
    let part = |ext: &str| std::fs::read(shp_path.with_extension(ext)).unwrap();
    let (shp, shx, dbf) = (part("shp"), part("shx"), part("dbf"));
    let bound = (shp.len() as u64 - 100) / 12 * 112;
    for (shx, index) in [(Some(&shx[..]), 1 << 20), (None, bound), (Some(&shx[..180]), bound)] {
        let mut entries = vec![("pts.shp", &shp[..]), ("pts.dbf", &dbf[..])];
        entries.extend(shx.map(|b| ("pts.shx", b)));
        let members: u64 = entries.iter().map(|(_, b)| b.len() as u64).sum();
        let zip_path = tmp.path().join("pts.zip");
        std::fs::write(&zip_path, zip_entries(&entries)).unwrap();
        cache::with_index_dir(idx.clone(), || {
            let crate::io::ZipLayerRead::Streamed(layer) = read_in_place(&zip_path, Some(true)).unwrap().remove(0) else {
                panic!("read whole")
            };
            let name = layer.source.workspace_dir().unwrap().file_name().unwrap().to_string_lossy().into_owned();
            let planned: u64 = name.strip_prefix("zip-shp-").and_then(|r| r.split_once('-')).unwrap().0.parse().unwrap();
            assert_eq!(planned, members + index, "{:?}", shx.map(<[u8]>::len));
        });
    }
}

/// A zipped Shapefile unpacked to be read in place reads as the same files unzipped, following a
/// reordered `.shx`; its folder is private and named by nothing in the zip; reads record the zip,
/// never the copy; a changed zip is no longer the one opened; and the copy goes with the layer.
#[test]
fn a_zipped_shapefile_unpacked_reads_as_unzipped_and_its_copy_goes_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    grow(&shp_path, 3, 9);
    let mut entries = shx_entries(&shp_path);
    entries.swap(0, 1);
    set_shx(&shp_path, &entries);
    let zip_path = tmp.path().join("parcels.zip");
    std::fs::write(&zip_path, zip_shapefile(&shp_path, "../../evil/sq")).unwrap();

    cache::with_index_dir(idx.clone(), || {
        let (unzipped, unzipped_report) = crate::source::materialize(&ShpSource::open_path(&shp_path, "sq").unwrap()).unwrap();
        let capture = crate::provenance::Capture::start();
        let mut layers = read_in_place(&zip_path, Some(true)).unwrap();
        let crate::io::ZipLayerRead::Streamed(streamed) = layers.remove(0) else { panic!("read whole") };
        assert_eq!(streamed.member, "../../evil/sq.shp");
        let dir = streamed.source.workspace_dir().unwrap().to_path_buf();
        // The copy's folder is resolved on Unix (a symlinked temporary folder, as on macOS), as
        // `cache::validate_directory` resolves it.
        #[cfg(unix)]
        let root = std::fs::canonicalize(idx.join("zip-shp")).unwrap();
        #[cfg(not(unix))]
        let root = idx.join("zip-shp");
        assert!(dir.starts_with(&root), "{}", dir.display());
        assert!(!tmp.path().join("evil").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
            assert_eq!(std::fs::metadata(dir.join("layer.shp")).unwrap().mode() & 0o777, 0o600);
        }
        let (zipped, zipped_report) = crate::source::materialize(&streamed.source).unwrap();
        assert_eq!(rows(&zipped), rows(&unzipped));
        assert_eq!((zipped_report.messages, zipped_report.skipped), (unzipped_report.messages, unzipped_report.skipped));
        let inputs = capture.inputs();
        assert!(inputs.iter().any(|f| f.path.ends_with("parcels.zip")), "{inputs:?}");
        assert!(inputs.iter().all(|f| !f.path.contains("zip-shp-")), "{inputs:?}");

        assert!(streamed.source.same_as_opened().unwrap());
        let modified = std::fs::metadata(&zip_path).unwrap().modified().unwrap();
        std::fs::File::options().write(true).open(&zip_path).unwrap().set_modified(modified + std::time::Duration::from_secs(2)).unwrap();
        assert!(!streamed.source.same_as_opened().unwrap(), "a changed zip is not the one opened");
        drop(streamed);
        assert!(!dir.exists());
        assert_eq!(unpacked(&idx), 0);
    });
}

/// Read in place, a zipped Shapefile gives the rows and notices it gives unzipped (a deleted
/// record, a decimal comma, bad UTF-8, no `.shx`); a member failing its checksum or size, cut
/// short or missing is an error that leaves nothing behind.
#[test]
fn a_zipped_shapefile_read_in_place_keeps_the_notices_and_the_zips_checks() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("cases.shp");
    let mut ds =
        Dataset::new("cases", GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("amount", FieldType::Double)]);
    for (i, name) in ["ok_row", "del_row", "comma", "bad_enc"].into_iter().enumerate() {
        let x = i as f64;
        ds.push(Some(Geometry::Point(Coord::new(x, x))), vec![Value::Text(name.into()), Value::Float(10.5 + x)]);
    }
    write_shapefile(&ds, &shp_path);
    let _ = std::fs::remove_file(shp_path.with_extension("cpg"));
    std::fs::remove_file(shp_path.with_extension("shx")).unwrap();
    let mut dbf = std::fs::read(shp_path.with_extension("dbf")).unwrap();
    let header = usize::from(u16::from_le_bytes([dbf[8], dbf[9]]));
    let row = usize::from(u16::from_le_bytes([dbf[10], dbf[11]]));
    dbf[header + row] = b'*';
    let comma = &mut dbf[header + 2 * row..header + 3 * row];
    let dot = comma.iter().position(|&b| b == b'.').unwrap();
    comma[dot] = b',';
    let bad = &mut dbf[header + 3 * row..header + 4 * row];
    let at = bad.windows(7).position(|w| w == b"bad_enc").unwrap();
    bad[at] = 0xFF;
    std::fs::write(shp_path.with_extension("dbf"), &dbf).unwrap();
    let shp = std::fs::read(&shp_path).unwrap();
    let write_zip = |name: &str, bytes: Vec<u8>| {
        let path = tmp.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };

    cache::with_index_dir(idx.clone(), || {
        let (unzipped, unzipped_report) = crate::source::materialize(&ShpSource::open_path(&shp_path, "cases").unwrap()).unwrap();
        assert_eq!(unzipped.features.len(), 3);
        let losses: Vec<_> = unzipped_report.messages.iter().filter_map(|n| n.loss).collect();
        assert!(losses.contains(&crate::loss::LossCode::DroppedValue) && losses.contains(&crate::loss::LossCode::ChangedEncoding));
        let good = write_zip("cases.zip", zip_entries(&[("cases.shp", &shp), ("cases.dbf", &dbf)]));
        let crate::io::ZipLayerRead::Streamed(streamed) = read_in_place(&good, Some(true)).unwrap().remove(0) else { panic!("read whole") };
        let (zipped, zipped_report) = crate::source::materialize(&streamed.source).unwrap();
        assert_eq!(rows(&zipped), rows(&unzipped));
        assert_eq!((zipped_report.messages, zipped_report.skipped), (unzipped_report.messages, unzipped_report.skipped));
        drop(streamed);

        // The `.shp`'s checksum, then its size: the central and local headers each carry both.
        let crc = crate::zip::crc32(&shp).to_le_bytes();
        let size = u32::try_from(shp.len()).unwrap().to_le_bytes();
        let damaged = |field: usize| {
            let mut zip = zip_entries(&[("cases.shp", &shp), ("cases.dbf", &dbf)]);
            let at: Vec<usize> = (0..zip.len() - 12).filter(|&i| zip[i..i + 4] == crc && zip[i + 8..i + 12] == size).collect();
            assert_eq!(at.len(), 2);
            for i in at {
                zip[i + field] ^= 0x01;
            }
            zip
        };
        for (name, bytes, says) in [
            ("crc.zip", damaged(0), "checksum"),
            ("size.zip", damaged(8), ""),
            ("short.zip", zip_entries(&[("cases.shp", &shp), ("cases.dbf", &dbf[..10])]), ""),
            ("no-dbf.zip", zip_entries(&[("cases.shp", &shp)]), ""),
        ] {
            let path = write_zip(name, bytes);
            let err = read_in_place(&path, Some(true)).map(|_| ()).expect_err(name).to_string();
            assert!(err.contains(says), "{name}: {err}");
            assert_eq!(unpacked(&idx), 0, "{name}");
        }
    });
}

/// Cancel at any point of an unpack stops it and leaves nothing behind.
#[test]
fn a_cancelled_unpack_leaves_nothing_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    let zip_path = tmp.path().join("sq.zip");
    std::fs::write(&zip_path, zip_shapefile(&shp_path, "sq")).unwrap();
    cache::with_index_dir(idx.clone(), || {
        let (mut cancelled, mut read_through) = (0, false);
        for checks in 0..500 {
            let probe = std::sync::Arc::new(crate::progress::tests::Counted { after_checks: Some(checks), ..Default::default() });
            let read = {
                let _probe = crate::progress::install(Some(probe));
                read_in_place(&zip_path, Some(true))
            };
            match read {
                Err(crate::DataError::Cancelled) => {
                    cancelled += 1;
                    assert_eq!(unpacked(&idx), 0, "after {checks} checks");
                }
                Err(e) => panic!("after {checks} checks: {e}"),
                Ok(layers) => {
                    assert!(matches!(layers.first(), Some(crate::io::ZipLayerRead::Streamed(_))));
                    read_through = true;
                    break;
                }
            }
        }
        assert!(cancelled > 0 && read_through, "{cancelled} cancelled, read through: {read_through}");
    });
}

/// Cancel ends the wait for a folder another RustGIS holds, and leaves the copies of ended
/// processes to the next unpack (#6016).
#[test]
fn cancel_stops_the_wait_for_the_unpack_folder_and_its_clearing() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let root = idx.join("zip-shp");
    let abandoned = root.join("zip-shp-1-left");
    cache::with_index_dir(idx, || {
        std::fs::create_dir_all(&abandoned).unwrap();
        // Cancel on the second check: the first passes, the folder is found held, and the check
        // after the retry ends the wait.
        let cancelled_on_the_second_check = || {
            let probe = std::sync::Arc::new(crate::progress::tests::Counted { after_checks: Some(1), ..Default::default() });
            let _probe = crate::progress::install(Some(probe));
            matches!(super::unpack::create_workspace(1), Err(super::unpack::UnpackError::Cancelled))
        };
        let held = cache::directory_lock(&root).unwrap();
        assert!(cancelled_on_the_second_check(), "while another holds the folder");
        drop(held);
        // With the folder had, the second check is the clearing's: it stops before the next copy.
        assert!(cancelled_on_the_second_check());
        assert!(abandoned.exists(), "left for the next unpack");
        assert!(super::unpack::create_workspace(1).is_ok());
        assert!(!abandoned.exists(), "cleared by the next unpack");
    });
}

/// A zipped Shapefile's `.prj` counts once against what the zip may inflate to: one whose
/// members take the whole budget is unpacked, one past it isn't. A local engineering `.prj` reads
/// it whole, unless a system is given, which replaces the `.prj`.
#[test]
fn a_zipped_prj_counts_once_and_a_system_given_replaces_it() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    let part = |ext: &str| std::fs::read(shp_path.with_extension(ext)).unwrap();
    let zip_with = |prj: &[u8]| {
        let zip_path = tmp.path().join("sq.zip");
        let members = [("sq.shp", part("shp")), ("sq.shx", part("shx")), ("sq.dbf", part("dbf")), ("sq.prj", prj.to_vec())];
        let entries: Vec<(&str, &[u8])> = members.iter().map(|(n, b)| (*n, &b[..])).collect();
        std::fs::write(&zip_path, zip_entries(&entries)).unwrap();
        (zip_path, members.iter().map(|(_, b)| b.len()).sum::<usize>())
    };
    let read = |zip: &Path, crs: Option<&str>| {
        let file = crate::provenance::open(zip).unwrap();
        let opts = crate::io::CsvOptions { crs: crs.map(|c| crate::raster::Crs::parse_coded(c).unwrap()), ..Default::default() };
        let stream_opts = crate::io::ZipStreamOptions { stream: Some(true), stream_above: 100_000, pick: None };
        crate::io::read_zip_layers_file_in_place(zip, &file, &opts, None, stream_opts)
    };
    let wgs84 = br#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
    let local = br#"LOCAL_CS["site",LOCAL_DATUM["site",0],UNIT["metre",1],AXIS["X",EAST],AXIS["Y",NORTH]]"#;
    cache::with_index_dir(idx, || {
        let (zip, total) = zip_with(wgs84);
        let within = |budget: usize| crate::io::ZIP_BUDGET.with(|b| b.replace(budget));
        let before = within(total);
        assert!(matches!(read(&zip, None).unwrap().as_slice(), [crate::io::ZipLayerRead::Streamed(_)]), "the whole budget");
        within(total - 1);
        assert!(read(&zip, None).is_err(), "past it");
        within(before);
        let (zip, _) = zip_with(local);
        assert!(matches!(read(&zip, None).unwrap().as_slice(), [crate::io::ZipLayerRead::Whole(_)]), "an engineering drawing");
        let given = read(&zip, Some("EPSG:4326")).unwrap();
        assert!(
            matches!(
                given.as_slice(),
                [crate::io::ZipLayerRead::Streamed(layer)]
                    if crate::raster::Crs::parse(&layer.source.info().crs).ok() == Some(crate::raster::Crs::LonLat)
            ),
            "a system given"
        );
        assert!(matches!(read(&zip, Some("ENGINEERING")).unwrap().as_slice(), [crate::io::ZipLayerRead::Whole(_)]), "engineering given");
    });
}

/// A probe cancelled once `stop` says so.
struct StopWhen<F: Fn() -> bool + Send + Sync>(F);
impl<F: Fn() -> bool + Send + Sync> crate::progress::Probe for StopWhen<F> {
    fn cancelled(&self) -> bool {
        (self.0)()
    }
    fn begin(&self, _: u64) {}
    fn advance(&self, _: u64) {}
}

/// Cancel stops the wait for the unpack folder another RustGIS holds: the read ends as cancelled,
/// not read whole, while the folder is still held, and nothing is left behind (#6016).
#[test]
fn cancel_stops_the_wait_for_the_unpack_folder() {
    struct SignalWait {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        entered: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    }
    impl crate::progress::Probe for SignalWait {
        fn cancelled(&self) -> bool {
            self.stop.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
        fn wait(&self, _: &'static str) {
            if let Some(tx) = self.entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    let zip_path = tmp.path().join("sq.zip");
    std::fs::write(&zip_path, zip_shapefile(&shp_path, "sq")).unwrap();
    cache::with_index_dir(idx.clone(), || {
        let held = cache::directory_lock(&idx.join("zip-shp")).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (wait_tx, wait_rx) = std::sync::mpsc::channel::<()>();
        let (back, read_back) = std::sync::mpsc::channel::<()>();
        let pressed = stop.clone();
        let holder = std::thread::Builder::new()
            .spawn(move || {
                // Press Cancel only after the read has entered the lock-wait loop; hold the lock
                // until the read returns, bounded so a wait ignoring Cancel still finishes.
                let entered = wait_rx.recv_timeout(std::time::Duration::from_secs(10)).is_ok(); // test-wait: waits for the read to hit the lock wait
                pressed.store(true, std::sync::atomic::Ordering::Relaxed);
                let waited_out = read_back.recv_timeout(std::time::Duration::from_secs(10)).is_err(); // test-wait: bounds a wait that ignores Cancel
                drop(held);
                (entered, waited_out)
            })
            .unwrap();
        let read = {
            let probe = SignalWait { stop: stop.clone(), entered: std::sync::Mutex::new(Some(wait_tx)) };
            let _probe = crate::progress::install(Some(std::sync::Arc::new(probe)));
            read_in_place(&zip_path, Some(true))
        };
        let _ = back.send(());
        let (entered, waited_out) = holder.join().unwrap();
        assert!(entered, "the read never entered the lock wait");
        assert!(matches!(read, Err(crate::DataError::Cancelled)), "{:?}", read.map(|r| r.len()));
        assert!(!waited_out, "the read waited for the folder past Cancel");
        assert_eq!(unpacked(&idx), 0);
    });
}

/// Cancel stops the clearing of copies ended sessions left: the read ends as cancelled with some
/// still there, and the next unpack clears the rest (#6016).
#[test]
fn cancel_stops_the_clearing_and_the_next_unpack_clears_the_rest() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    let zip_path = tmp.path().join("sq.zip");
    std::fs::write(&zip_path, zip_shapefile(&shp_path, "sq")).unwrap();
    cache::with_index_dir(idx.clone(), || {
        let root = idx.join("zip-shp");
        let ended: Vec<PathBuf> = (0..5).map(|i| root.join(format!("zip-shp-0-ended{i}"))).collect();
        for dir in &ended {
            std::fs::create_dir_all(dir).unwrap();
        }
        // Cancel pressed as soon as the first copy has gone.
        let watched = ended.clone();
        let read = {
            let _probe = crate::progress::install(Some(std::sync::Arc::new(StopWhen(move || watched.iter().any(|d| !d.exists())))));
            read_in_place(&zip_path, Some(true))
        };
        assert!(matches!(read, Err(crate::DataError::Cancelled)), "{:?}", read.map(|r| r.len()));
        let left = ended.iter().filter(|d| d.exists()).count();
        assert!((1..5).contains(&left), "{left} of 5 left");
        let next = read_in_place(&zip_path, Some(true)).unwrap();
        assert!(matches!(next.first(), Some(crate::io::ZipLayerRead::Streamed(_))));
        assert!(ended.iter().all(|d| !d.exists()) && unpacked(&idx) == 1);
    });
}

/// With one layer picked, no other Shapefile is unpacked: the picked one, by its last word in
/// any case, still has the room, and the others are named but checked only, a damaged one still
/// refused (#6016).
#[test]
fn a_picked_layer_is_the_only_shapefile_unpacked() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let a = tmp.path().join("a.shp");
    squares(&a);
    let b = tmp.path().join("b.shp");
    let mut pts = Dataset::new("b", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    pts.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![crate::Value::Int(1)]);
    crate::io::write_path(&pts, &b).unwrap();
    let part = |shp: &Path, ext: &str| std::fs::read(shp.with_extension(ext)).unwrap();
    let a_shp = part(&a, "shp");
    let members = |a_shp: &[u8]| {
        let (a_dbf, b_shp, b_shx, b_dbf) = (part(&a, "dbf"), part(&b, "shp"), part(&b, "shx"), part(&b, "dbf"));
        zip_entries(&[
            ("d/a.shp", a_shp),
            ("d/a.dbf", &a_dbf),
            ("d/walk b.shp", &b_shp),
            ("d/walk b.shx", &b_shx),
            ("d/walk b.dbf", &b_dbf),
        ])
    };
    let zip_path = tmp.path().join("two.zip");
    std::fs::write(&zip_path, members(&a_shp)).unwrap();
    let read = |pick: Option<&str>, stream: Option<bool>| {
        let file = crate::provenance::open(&zip_path).unwrap();
        let stream_opts = crate::io::ZipStreamOptions { stream, stream_above: 100_000, pick };
        crate::io::read_zip_layers_file_in_place(&zip_path, &file, &crate::io::CsvOptions::default(), None, stream_opts)
    };
    let said = |reads: &[crate::io::ZipLayerRead]| -> Vec<String> {
        reads
            .iter()
            .map(|r| match r {
                crate::io::ZipLayerRead::Whole(l) => format!("whole {}", l.dataset.name),
                crate::io::ZipLayerRead::Streamed(l) => format!("unpacked {}", crate::source::FeatureSource::info(&l.source).name),
                crate::io::ZipLayerRead::Unpicked { name, .. } => format!("unpicked {name}"),
            })
            .collect()
    };
    // `zip` with the checksum it gives for the member holding `bytes` wrong.
    let damage = |mut zip: Vec<u8>, bytes: &[u8]| {
        let crc = crate::zip::crc32(bytes).to_le_bytes();
        let at: Vec<usize> = (0..zip.len() - 4).filter(|&i| zip[i..i + 4] == crc).collect();
        assert_eq!(at.len(), 2);
        for i in at {
            zip[i] ^= 0x01;
        }
        zip
    };
    cache::with_index_dir(idx.clone(), || {
        // The archive's allowance holds either Shapefile, not both: the one picked has it first.
        let sizes = [a_shp.len(), part(&a, "dbf").len(), part(&b, "shp").len(), part(&b, "shx").len(), part(&b, "dbf").len()];
        let allowance = crate::io::ZIP_BUDGET.replace(sizes.iter().sum::<usize>() - 1);
        let picked = read(Some("B"), Some(true)).map(|r| said(&r));
        crate::io::ZIP_BUDGET.set(allowance);
        assert_eq!(picked.unwrap(), ["unpicked a", "unpacked walk b"]);
        // Room for one copy, not two.
        unpack::with_limits(3 << 19, u64::MAX, || {
            let both = read(None, Some(true)).unwrap();
            assert_eq!(said(&both), ["unpacked a", "whole walk b"]);
            drop(both);
            let picked = read(Some("B"), Some(true)).unwrap();
            assert_eq!(said(&picked), ["unpicked a", "unpacked walk b"]);
            assert_eq!(unpacked(&idx), 1);
        });
        // Even below the unpack threshold, an unpicked Shapefile is skipped rather than parsed
        // whole, while zip-wide notes stay on the first layer.
        let with_note = {
            let (a_dbf, b_shp, b_shx, b_dbf) = (part(&a, "dbf"), part(&b, "shp"), part(&b, "shx"), part(&b, "dbf"));
            zip_entries(&[
                ("d/a.shp", &a_shp),
                ("d/a.dbf", &a_dbf),
                ("d/walk b.shp", &b_shp),
                ("d/walk b.shx", &b_shx),
                ("d/walk b.dbf", &b_dbf),
                ("d/extra.zip", b"not-a-zip"),
            ])
        };
        std::fs::write(&zip_path, with_note).unwrap();
        let small_picked = read(Some("B"), None).unwrap();
        assert_eq!(said(&small_picked), ["unpicked a", "whole walk b"]);
        assert!(
            matches!(
                small_picked.first(),
                Some(crate::io::ZipLayerRead::Unpicked { notes, .. })
                    if notes.iter().any(|n| n.text.contains("extra.zip"))
            ),
            "zip-wide note kept on first unpicked layer"
        );
        // Cancel stops validating an unpicked Shapefile's members between chunks.
        let mut big_ds = Dataset::new("big", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..4_000 {
            big_ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![crate::Value::Int(i)]);
        }
        let big = tmp.path().join("big.shp");
        crate::io::write_path(&big_ds, &big).unwrap();
        let (big_shp, big_dbf, b_shp, b_shx, b_dbf) =
            (part(&big, "shp"), part(&big, "dbf"), part(&b, "shp"), part(&b, "shx"), part(&b, "dbf"));
        assert!(big_shp.len() > 64 << 10, "spans multiple zip check windows");
        std::fs::write(
            &zip_path,
            zip_entries(&[
                ("d/big.shp", &big_shp),
                ("d/big.dbf", &big_dbf),
                ("d/walk b.shp", &b_shp),
                ("d/walk b.shx", &b_shx),
                ("d/walk b.dbf", &b_dbf),
            ]),
        )
        .unwrap();
        // `big.shp` damaged, so the last look at Cancel before the refusal is its own check's.
        let damaged = damage(std::fs::read(&zip_path).unwrap(), &big_shp);
        std::fs::write(&zip_path, damaged).unwrap();
        let counted = |after_checks: Option<u64>| {
            let probe = std::sync::Arc::new(crate::progress::tests::Counted { after_checks, ..Default::default() });
            let _probe = crate::progress::install(Some(probe.clone()));
            let ended = read(Some("B"), Some(true)).map(|r| r.len());
            (ended, probe.checks.load(std::sync::atomic::Ordering::Relaxed))
        };
        let (refused, looks) = counted(None);
        let refused = refused.expect_err("damaged").to_string();
        assert!(refused.contains("big.shp") && refused.contains("checksum"), "{refused}");
        let (cancelled, _) = counted(Some(looks - 1));
        assert!(matches!(cancelled, Err(crate::DataError::Cancelled)), "{cancelled:?}");
        assert_eq!(unpacked(&idx), 0);

        // A member of one not picked fails its checksum: refused, as when it was unpacked.
        std::fs::write(&zip_path, damage(members(&a_shp), &a_shp)).unwrap();
        let err = read(Some("walk b"), Some(true)).map(|_| ()).expect_err("damaged").to_string();
        assert!(err.contains("checksum"), "{err}");
    });
}

/// Shapefiles another layer is picked over don't count toward the zip's layer limit: a picked one
/// after 40 of them is still read, and each of them is named (#6016).
#[test]
fn unpicked_shapefiles_hide_no_picked_layer_past_the_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let mut pts = Dataset::new("p", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    pts.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![crate::Value::Int(1)]);
    let shp = tmp.path().join("p.shp");
    crate::io::write_path(&pts, &shp).unwrap();
    let (shp_bytes, dbf_bytes) = (std::fs::read(&shp).unwrap(), std::fs::read(shp.with_extension("dbf")).unwrap());
    // Named so the picked one comes last.
    let names: Vec<String> = (0..40).map(|i| format!("a{i:02}")).chain(["z".to_string()]).collect();
    let owned: Vec<(String, Vec<u8>)> =
        names.iter().flat_map(|n| [(format!("{n}.shp"), shp_bytes.clone()), (format!("{n}.dbf"), dbf_bytes.clone())]).collect();
    let zip_path = tmp.path().join("many.zip");
    std::fs::write(&zip_path, crate::zip::write(&owned).unwrap()).unwrap();
    cache::with_index_dir(tmp.path().join("idx"), || {
        let file = crate::provenance::open(&zip_path).unwrap();
        let stream_opts = crate::io::ZipStreamOptions { stream: Some(true), stream_above: 100_000, pick: Some("z") };
        let reads =
            crate::io::read_zip_layers_file_in_place(&zip_path, &file, &crate::io::CsvOptions::default(), None, stream_opts).unwrap();
        let unpicked = reads.iter().filter(|r| matches!(r, crate::io::ZipLayerRead::Unpicked { .. })).count();
        let picked: Vec<String> = reads
            .iter()
            .filter_map(|r| match r {
                crate::io::ZipLayerRead::Whole(l) => Some(l.dataset.name.clone()),
                crate::io::ZipLayerRead::Streamed(l) => Some(crate::source::FeatureSource::info(&l.source).name.clone()),
                crate::io::ZipLayerRead::Unpicked { .. } => None,
            })
            .collect();
        assert_eq!(picked, ["z"]);
        assert_eq!(unpicked, 40);
    });
}

/// A layer picked of a zip read whole leaves the other Shapefiles unparsed: one that can't be
/// parsed is only named, a damaged one still refuses the zip, and a pick matching nothing is the
/// same error as before.
#[test]
fn a_layer_picked_of_a_zip_read_whole_parses_no_other_shapefile() {
    let tmp = tempfile::tempdir().unwrap();
    let mut pts = Dataset::new("p", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    pts.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![crate::Value::Int(1)]);
    let shp = tmp.path().join("p.shp");
    crate::io::write_path(&pts, &shp).unwrap();
    let part = |ext: &str| std::fs::read(shp.with_extension(ext)).unwrap();
    let junk = vec![0x5a_u8; 300];
    let owned = |junk: &[u8]| -> Vec<(String, Vec<u8>)> {
        vec![
            ("junk.shp".into(), junk.to_vec()),
            ("junk.dbf".into(), part("dbf")),
            ("z.shp".into(), part("shp")),
            ("z.shx".into(), part("shx")),
            ("z.dbf".into(), part("dbf")),
        ]
    };
    let zip = crate::zip::write(&owned(&junk)).unwrap();
    let opts = crate::io::CsvOptions::default();
    let picked = |zip: &[u8], want: &str| crate::io::read_zip_layers_picked("t.zip", zip, &opts, None, want);

    // Unpicked, `junk.shp` would be parsed and fail.
    let whole = crate::io::read_zip_layers_with_encoding("t.zip", &zip, &opts, None);
    assert!(whole.as_ref().map_or(true, |reads| reads.len() != 2), "junk parsed clean?");

    let mut reads = picked(&zip, "Z").unwrap();
    let names: Vec<(String, bool)> = reads
        .iter()
        .map(|r| match r {
            crate::io::ZipLayerRead::Whole(l) => (l.dataset.name.clone(), true),
            crate::io::ZipLayerRead::Unpicked { name, .. } => (name.clone(), false),
            crate::io::ZipLayerRead::Streamed(l) => (crate::source::FeatureSource::info(&l.source).name.clone(), true),
        })
        .collect();
    assert_eq!(names, [("junk".to_string(), false), ("z".to_string(), true)], "{names:?}");
    let said: String = reads.iter_mut().map(|r| format!("{:?}", r.messages_mut())).collect();
    assert!(!said.contains("junk"), "{said}");

    // Picking nothing: every Shapefile only named, for the caller's "no layer" error to list.
    let nothing = picked(&zip, "nope").unwrap();
    assert!(nothing.iter().all(|r| matches!(r, crate::io::ZipLayerRead::Unpicked { .. })) && nothing.len() == 2);

    // `junk.shp`'s stored checksum wrong: refused, though it is never parsed.
    let crc = crate::zip::crc32(&junk).to_le_bytes();
    let mut damaged = zip.clone();
    let at: Vec<usize> = (0..damaged.len() - 4).filter(|&i| damaged[i..i + 4] == crc).collect();
    assert!(!at.is_empty());
    for i in at {
        damaged[i] ^= 0xff;
    }
    let refused = picked(&damaged, "z").map(|_| ()).expect_err("damaged").to_string();
    assert!(refused.contains("checksum"), "{refused}");
}

/// A saved zip layer reopened unpacks its Shapefile's parts only: another file of the same name
/// beside it is left alone, even a damaged one (#6016).
#[test]
fn a_reopened_zip_layer_leaves_a_file_of_the_same_name_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("parcels.shp");
    squares(&shp_path);
    let part = |ext: &str| std::fs::read(shp_path.with_extension(ext)).unwrap();
    let csv = b"x,y\n1,2\n".to_vec();
    let mut zip = zip_entries(&[
        ("sub/parcels.shp", &part("shp")),
        ("sub/parcels.shx", &part("shx")),
        ("sub/parcels.dbf", &part("dbf")),
        ("sub/parcels.csv", &csv),
    ]);
    // The table fails its checksum: read, it would refuse the reopen.
    let crc = crate::zip::crc32(&csv).to_le_bytes();
    let at: Vec<usize> = (0..zip.len() - 4).filter(|&i| zip[i..i + 4] == crc).collect();
    assert_eq!(at.len(), 2);
    for i in at {
        zip[i] ^= 0x01;
    }
    let zip_path = tmp.path().join("parcels.zip");
    std::fs::write(&zip_path, zip).unwrap();
    cache::with_index_dir(idx, || {
        let source = ShpSource::open_zip_member(&zip_path, "sub/parcels.shp", None, None).unwrap();
        assert_eq!(crate::source::materialize(&source).unwrap().0.features.len(), 10);
    });
}

/// A saved zip layer reopened, or reloaded beside the copy it replaces, with too little room is
/// refused, saying how much it needs and where, and leaves nothing behind.
#[test]
fn a_reopened_zip_without_room_says_what_it_needs_and_where() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    let zip_path = tmp.path().join("sq.zip");
    std::fs::write(&zip_path, zip_shapefile(&shp_path, "sq")).unwrap();
    cache::with_index_dir(idx.clone(), || {
        let refused = crate::dirs::with_disk_space((10 << 20, 100 << 20), || ShpSource::open_zip_member(&zip_path, "sq.shp", None, None));
        let said = refused.err().map(|e| e.to_string()).unwrap_or_default();
        #[cfg(unix)]
        let at = std::fs::canonicalize(idx.join("zip-shp")).unwrap().display().to_string();
        #[cfg(not(unix))]
        let at = idx.join("zip-shp").display().to_string();
        assert!(
            said.contains(&format!(" MiB in {at}, on a disk with 10 MiB free")) && said.contains("it needs ") && said.contains("make room"),
            "{said}"
        );
        assert_eq!(unpacked(&idx), 0);
    });
}

/// A saved zip layer reopened where the run's guard refuses the zip is refused before the zip is
/// opened: nothing is unpacked (a probe that cancels at the first check would say otherwise).
#[test]
fn a_reopened_zip_the_guard_refuses_is_never_opened() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    let zip_path = tmp.path().join("sq.zip");
    std::fs::write(&zip_path, zip_shapefile(&shp_path, "sq")).unwrap();
    let guard = crate::open_guard::Guard::new(vec![tmp.path().to_path_buf()], std::slice::from_ref(&zip_path), "run it yourself");
    cache::with_index_dir(idx.clone(), || {
        let probe = std::sync::Arc::new(crate::progress::tests::Counted { after_checks: Some(0), ..Default::default() });
        let _probe = crate::progress::install(Some(probe.clone()));
        let refused = crate::open_guard::with_guard(Some(guard), || ShpSource::open_zip_member(&zip_path, "sq.shp", None, None));
        assert!(matches!(refused, Err(ref e) if !matches!(e, crate::DataError::Cancelled)), "{:?}", refused.err());
        assert_eq!((probe.checks.load(std::sync::atomic::Ordering::Relaxed), unpacked(&idx)), (0, 0));
    });
}

/// Too little free space, the folder's limit, a write that fails partway and no cache folder
/// outside the temporary one each read the zip as before, with a notice, and leave nothing behind.
/// `stream: false`, and a zip below [`UNPACK_ABOVE`] unless asked, read whole without one.
#[test]
fn a_zipped_shapefile_that_cant_be_unpacked_is_read_whole_with_a_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    let zip_path = tmp.path().join("sq.zip");
    std::fs::write(&zip_path, zip_shapefile(&shp_path, "sq")).unwrap();
    let whole = |stream: Option<bool>| {
        let Some(crate::io::ZipLayerRead::Whole(layer)) = read_in_place(&zip_path, stream).unwrap().into_iter().next() else {
            panic!("not read whole")
        };
        assert_eq!(layer.dataset.features.len(), 10);
        layer.report.messages.iter().find(|m| m.text.contains("not read in place")).map(|m| m.text.clone())
    };
    let members: u64 = ["shp", "shx", "dbf"].iter().map(|e| std::fs::metadata(shp_path.with_extension(e)).unwrap().len()).sum();
    cache::with_index_dir(idx.clone(), || {
        let low = crate::dirs::with_disk_space((10 << 20, 100 << 20), || whole(Some(true))).unwrap();
        assert!(low.contains("MiB free") && low.contains("zip-shp"), "{low}");
        let limit = unpack::with_limits(1 << 20, u64::MAX, || whole(Some(true))).unwrap();
        assert!(limit.contains("of a limit of") && limit.contains("zip-shp"), "{limit}");
        let full = unpack::with_limits(u64::MAX, 100, || whole(Some(true))).unwrap();
        assert!(full.contains("disk full"), "{full}");
        // The members written, then its index not: the copy dropped too.
        let index = unpack::with_limits(u64::MAX, members, || whole(Some(true))).unwrap();
        assert!(index.contains("disk full") && index.contains("zip-shp"), "{index}");
        assert_eq!(unpacked(&idx), 0);
        assert_eq!(whole(Some(false)), None);
        assert_eq!(whole(None), None);
        // Another unpack under way, its 9 GiB planned and none of it written yet, counts for the
        // limit and for the disk.
        let root = idx.join("zip-shp");
        let busy = root.join(format!("zip-shp-{}-busy", 9u64 << 30));
        std::fs::create_dir_all(&busy).unwrap();
        let lock = cache::lease_file(&busy.join("owner.lock"), true).unwrap();
        lock.lock().unwrap();
        assert!(whole(Some(true)).unwrap().contains("of a limit of 8.0 GiB"));
        let gib = 1u64 << 30;
        let disk = unpack::with_limits(u64::MAX, u64::MAX, || crate::dirs::with_disk_space((5 * gib, 100 * gib), || whole(Some(true))));
        assert!(disk.unwrap().contains("GiB free"));
        drop(lock);
        let _ = std::fs::remove_dir_all(&busy);
        // Past the count, what the folders hold is unknown: read whole. Other entries don't count.
        for i in 0..=4096 {
            std::fs::create_dir(root.join(format!("zip-shp-0-{i}"))).unwrap();
            std::fs::write(root.join(format!("other-{i}")), b"").unwrap();
        }
        assert!(whole(Some(true)).unwrap().contains("unpacked copies to count"));
        // Those looked at were removed; the last goes at the next read, in place.
        assert!(matches!(read_in_place(&zip_path, Some(true)).unwrap().first(), Some(crate::io::ZipLayerRead::Streamed(_))));
    });
    cache::with_index_dir(cache::index_fallback_dir(), || {
        assert!(whole(Some(true)).unwrap().contains("temporary folder"));
    });
}

/// A zip put in place of the one opened, before it is read, is refused, not taken for it.
#[cfg(unix)]
#[test]
fn a_zip_replaced_once_opened_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    let (zip_path, other) = (tmp.path().join("sq.zip"), tmp.path().join("other.zip"));
    std::fs::write(&zip_path, zip_shapefile(&shp_path, "sq")).unwrap();
    std::fs::write(&other, zip_shapefile(&shp_path, "other")).unwrap();
    cache::with_index_dir(tmp.path().join("idx"), || {
        let file = crate::provenance::open(&zip_path).unwrap();
        std::fs::rename(&other, &zip_path).unwrap();
        let opts = crate::io::ZipStreamOptions { stream: Some(true), stream_above: 100_000, pick: None };
        let read = crate::io::read_zip_layers_file_in_place(&zip_path, &file, &crate::io::CsvOptions::default(), None, opts);
        let e = read.map(|_| ()).expect_err("replaced").to_string();
        assert!(e.contains("the archive changed while it was read"), "{e}");
        assert_eq!(unpacked(&tmp.path().join("idx")), 0);
    });
}

/// What an ended process left is removed; a running one's folder stays; a start doesn't wait for
/// the folder.
#[test]
fn unpacked_copies_an_ended_process_left_are_removed_and_live_ones_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let idx = tmp.path().join("idx");
    let shp_path = tmp.path().join("sq.shp");
    squares(&shp_path);
    let zip_path = tmp.path().join("sq.zip");
    std::fs::write(&zip_path, zip_shapefile(&shp_path, "sq")).unwrap();
    cache::with_index_dir(idx.clone(), || {
        let crate::io::ZipLayerRead::Streamed(live) = read_in_place(&zip_path, Some(true)).unwrap().remove(0) else { panic!("read whole") };
        let live_dir = live.source.workspace_dir().unwrap().to_path_buf();
        // One whose owner ended after locking it (its marker not written), one that ended before.
        let root = idx.join("zip-shp");
        let ended = root.join("zip-shp-ended");
        std::fs::create_dir(&ended).unwrap();
        std::fs::write(ended.join("owner.lock"), b"").unwrap();
        std::fs::write(ended.join("layer.shp"), b"partial").unwrap();
        std::fs::create_dir(root.join("zip-shp-unlocked")).unwrap();
        {
            // Held by another (a start never waits on it): nothing swept, at once.
            let _held = cache::directory_lock(&root).unwrap();
            assert_eq!(unpack::cleanup_abandoned_in(&root).unwrap(), 0);
        }
        assert_eq!(unpack::cleanup_abandoned_in(&root).unwrap(), 2);
        assert_eq!(unpacked(&idx), 1);
        assert_eq!(crate::source::materialize(&live.source).unwrap().0.features.len(), 10);
        // The next unpack sweeps too.
        std::fs::create_dir(root.join("zip-shp-unlocked")).unwrap();
        let second = read_in_place(&zip_path, Some(true)).unwrap();
        assert_eq!(unpacked(&idx), 2);
        drop((live, second));
        assert!(!live_dir.exists());
        assert_eq!(unpacked(&idx), 0);
    });
}

/// Visual FoxPro's binary columns have the same values read in place and whole: a double, a
/// currency (ten-thousandths) and a date-time, blank ones empty. A column read in place without its
/// values is said (#2008).
#[test]
fn binary_columns_are_read_alike_or_said() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("fox.shp");
    let mut ds = Dataset::new("fox", GeometryType::Point, vec![]);
    for x in [10.0, 11.0, 12.0] {
        ds.push(Some(Geometry::Point(Coord::new(x, 20.0))), vec![]);
    }
    write_shapefile(&ds, &path);
    let table = |columns: &[(&str, u8)], rows: &[Vec<[u8; 8]>]| {
        let (header, row) = (32 + 32 * columns.len() + 1, 1 + 8 * columns.len());
        let mut dbf = vec![0u8; 32];
        dbf[..4].copy_from_slice(&[0x03, 126, 1, 1]);
        dbf[4..8].copy_from_slice(&(rows.len() as u32).to_le_bytes());
        dbf[8..10].copy_from_slice(&(header as u16).to_le_bytes());
        dbf[10..12].copy_from_slice(&(row as u16).to_le_bytes());
        for (name, ty) in columns {
            let mut d = [0u8; 32];
            d[..name.len()].copy_from_slice(name.as_bytes());
            (d[11], d[16]) = (*ty, 8);
            dbf.extend(d);
        }
        dbf.push(0x0D);
        for values in rows {
            dbf.push(b' ');
            dbf.extend(values.concat());
        }
        std::fs::write(path.with_extension("dbf"), dbf).unwrap();
    };
    let at = |day: i32, ms: i32| -> [u8; 8] { [day.to_le_bytes(), ms.to_le_bytes()].concat().try_into().unwrap() };
    let columns = [("HEIGHT", b'B'), ("PRICE", b'Y'), ("SEEN", b'T')];
    // 2026-03-05 is Julian day 2461105.
    let rows = [
        vec![2.5f64.to_le_bytes(), 1_234_567i64.to_le_bytes(), at(2_461_105, 52_200_500)],
        vec![0f64.to_le_bytes(), (-1i64).to_le_bytes(), [0; 8]],
        vec![(-1f64).to_le_bytes(), [b' '; 8], [b' '; 8]],
    ];
    table(&columns, &rows);
    let when = Value::parse("2026-03-05T14:30:00.5", FieldType::DateTime);
    assert!(matches!(when, Value::DateTime(_)));
    let expected = [
        vec![Value::Float(2.5), Value::Float(123.4567), when],
        vec![Value::Float(0.0), Value::Float(-0.0001), Value::Null],
        vec![Value::Float(-1.0), Value::Null, Value::Null],
    ];
    let source = ShpSource::open_path(&path, "fox").unwrap();
    let (whole, report) = crate::io::read_path(&path).unwrap();
    let in_place = source.read(&Request::all()).unwrap().features;
    let types = |fields: &[Field]| fields.iter().map(|f| f.ty).collect::<Vec<_>>();
    assert_eq!(types(&source.info().fields), [FieldType::Double, FieldType::Double, FieldType::DateTime]);
    assert_eq!(types(&whole.fields), types(&source.info().fields));
    for (k, row) in expected.iter().enumerate() {
        assert_eq!(&in_place[k].attrs, row, "in place, row {k}");
        assert_eq!(&whole.features[k].attrs, row, "whole, row {k}");
    }
    let dropped = |notes: &[crate::loss::Note]| {
        notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedColumn)).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    assert!(dropped(&source.info().notes).is_empty() && dropped(&report.messages).is_empty());

    // Both readers leave a memo or picture empty and say so, and still read the rest.
    let memo = [*b"       1", *b"        "];
    let price = 15_000i64.to_le_bytes();
    table(
        &[("NOTE", b'M'), ("PHOTO", b'G'), ("PRICE", b'Y')],
        &[vec![memo[0], [1; 8], price], vec![memo[1], [1; 8], price], vec![memo[0], [1; 8], price]],
    );
    let source = ShpSource::open_path(&path, "fox").unwrap();
    let (whole, report) = crate::io::read_path(&path).unwrap();
    let in_place = source.read(&Request::all()).unwrap().features;
    assert_eq!((in_place.len(), whole.features.len()), (3, 3));
    let row = vec![Value::Null, Value::Null, Value::Float(1.5)];
    for k in 0..3 {
        assert_eq!((&in_place[k].attrs, &whole.features[k].attrs), (&row, &row), "row {k}");
        assert!(whole.features[k].geometry.is_some());
    }
    for said in [dropped(&source.info().notes), dropped(&report.messages)] {
        assert!(
            matches!(said.as_slice(), [one] if one.contains("2 columns aren't read") && one.contains("NOTE (memo), PHOTO (binary)")),
            "{said:?}"
        );
    }

    // Both readers turn a non-finite Visual FoxPro double into Null and report it.
    table(&[("HEIGHT", b'B')], &[vec![1.5f64.to_le_bytes()], vec![f64::NAN.to_le_bytes()], vec![f64::INFINITY.to_le_bytes()]]);
    let source = ShpSource::open_path(&path, "fox").unwrap();
    let (whole, report) = crate::io::read_path(&path).unwrap();
    let batch = source.read(&Request::all()).unwrap();
    let expected = [vec![Value::Float(1.5)], vec![Value::Null], vec![Value::Null]];
    for (k, row) in expected.iter().enumerate() {
        assert_eq!((&batch.features[k].attrs, &whole.features[k].attrs), (row, row), "non-finite row {k}");
    }
    let nonfinite = |notes: &[crate::loss::Note]| {
        notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedValue)).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    for said in [nonfinite(&batch.notes), nonfinite(&report.messages)] {
        assert!(matches!(said.as_slice(), [one] if one.contains("2 numbers aren't finite") && one.contains("HEIGHT")), "{said:?}");
    }
}
