use super::*;
use crate::source::{Batch, Request, SourceInfo, open_path};
use crate::{Coord, Field, FieldType, Geometry, GeometryType, Value};
use std::path::PathBuf;

/// A new, empty folder for one test's files.
fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rustgis-export-tests-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Squares over Europe with every kind of attribute, and a row without geometry.
fn squares() -> Dataset {
    let fields = vec![
        Field::new("name", FieldType::Text),
        Field::new("count", FieldType::Integer),
        Field::new("share", FieldType::Double),
        Field::new("open", FieldType::Boolean),
    ];
    let mut ds = Dataset::new("squares", GeometryType::Polygon, fields);
    for i in 0..300 {
        let (x, y) = (-10.0 + (i % 30) as f64, 40.0 + (i / 30) as f64);
        let ring = vec![Coord::new(x, y), Coord::new(x + 0.5, y), Coord::new(x + 0.5, y + 0.5), Coord::new(x, y + 0.5), Coord::new(x, y)];
        let name = if i % 7 == 0 { Value::Null } else { Value::Text(format!("square {i}")) };
        let attrs = vec![name, Value::Int(i), Value::Float(i as f64 / 3.0), Value::Bool(i % 2 == 0)];
        ds.push_next(Some(Geometry::Polygon(vec![vec![ring]])), attrs);
    }
    ds.push_next(None, vec![Value::Text("no geometry".into()), Value::Int(-1), Value::Null, Value::Null]);
    ds
}

/// What a file holds, read back whole.
fn read_back(path: &Path) -> Dataset {
    crate::io::read_path(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).0
}

/// A layer's features handed over `per` at a time, whatever the byte budget: for exports whose
/// later features contradict what the first ones suggest.
struct Runs {
    info: SourceInfo,
    features: Vec<Feature>,
    per: usize,
    /// Fails the traversal on its run numbered `fail_after` (counted from 0), on the traversal
    /// numbered `fail_pass` if set, or on every traversal.
    fail_after: Option<usize>,
    fail_pass: Option<usize>,
    passes: std::sync::atomic::AtomicUsize,
    /// Whether it can be read a chunk at a time.
    chunks: bool,
    /// Rows it reports as unreadable, as a GeoPackage's bad rows are.
    unreadable: usize,
    /// The system it gives its features in.
    held: Crs,
}

impl Runs {
    /// A source of `ds`'s features, `per` a run, that can be read a chunk at a time.
    fn new(ds: &Dataset, per: usize) -> Self {
        let info = SourceInfo {
            name: ds.name.clone(),
            format: "test",
            geometry_type: ds.geometry_type,
            fields: ds.fields.clone(),
            extent: ds.extent(),
            count: Some(ds.features.len() as u64),
            crs: "EPSG:4326".into(),
            indexed: false,
            notes: Default::default(),
            zm_dropped: false,
            crs_block: None,
        };
        Runs {
            info,
            features: ds.features.to_vec(),
            per,
            fail_after: None,
            fail_pass: None,
            passes: Default::default(),
            chunks: true,
            unreadable: 0,
            held: Crs::LonLat,
        }
    }
}

impl FeatureSource for Runs {
    fn info(&self) -> &SourceInfo {
        &self.info
    }
    fn coord_crs(&self) -> Crs {
        self.held
    }
    fn read(&self, _: &Request) -> Result<Batch> {
        Ok(Batch {
            features: self.features.clone(),
            matched: self.features.len() as u64,
            complete: true,
            skipped: 0,
            unread_dates: Vec::new(),
            rounded_dates: Vec::new(),
            null_text: Vec::new(),
            notes: Default::default(),
            not_utf8: Vec::new(),
            every_row: None,
        })
    }
    fn visits_chunks(&self) -> bool {
        self.chunks
    }
    fn visit_chunks(&self, _: Option<rustgis_geom::Extent>, _: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        let pass = self.passes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for (n, run) in self.features.chunks(self.per).enumerate() {
            if self.fail_after == Some(n) && self.fail_pass.is_none_or(|p| p == pass) {
                return Err(DataError::Format("the source failed".into()));
            }
            visit(run.to_vec())?;
        }
        Ok(Batch { complete: true, matched: self.features.len() as u64, skipped: self.unreadable, ..Batch::default() })
    }
}

/// An explicit mixed-case format selects its text writer even when the path says otherwise.
#[test]
fn an_explicit_export_format_ignores_case_and_the_filename() {
    let d = folder("explicit-format");
    let mut ds = Dataset::new("places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("place".into())]);
    let src = Runs::new(&ds, 1);
    for format in ["CSV", "GeOjSoN"] {
        let path = d.join(format!("{format}.bin"));
        assert_eq!(write_source_as_in(&src, &ds, &path, Crs::LonLat, format).unwrap().written, 1);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("place"), "{format}: {text}");
        if format == "GeOjSoN" {
            assert_eq!(serde_json::from_str::<serde_json::Value>(&text).unwrap()["features"].as_array().unwrap().len(), 1);
        } else {
            assert_eq!(text, crate::io::to_csv(&ds).unwrap());
        }
    }
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn shapefile_export_rejects_sidecar_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let mut ds = Dataset::new("roads", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("road".into())]);
    let src = Runs::new(&ds, 1);
    for ext in ["dbf", "ShX", "qix"] {
        let path = dir.path().join(format!("roads.{ext}"));
        std::fs::write(&path, b"existing sidecar").unwrap();
        assert!(write_source_as_in(&src, &ds, &path, Crs::LonLat, "SHP").unwrap_err().to_string().contains("sidecar"));
        assert_eq!(std::fs::read(&path).unwrap(), b"existing sidecar");
        std::fs::remove_file(path).unwrap();
    }
    assert_eq!(src.passes.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    let path = dir.path().join("roads.shp");
    assert_eq!(write_source_as_in(&src, &ds, &path, Crs::LonLat, "SHP").unwrap().written, 1);
    assert_eq!(read_back(&path).features.len(), 1);
}

#[test]
fn a_streamed_csv_counts_guarded_values_across_chunks() {
    let d = folder("csv-guarded");
    let mut ds = Dataset::new("places", GeometryType::None, vec![Field::new("value", FieldType::Text)]);
    for value in ["-007", "-093.1445780", "=SUM(A1)"] {
        ds.push_next(None, vec![Value::Text(value.into())]);
    }
    let path = d.join("places.csv");
    let exported = write_chunks_in(&Runs::new(&ds, 1), &ds, &path, Crs::LonLat, 1).unwrap();
    assert_eq!(exported.csv.guarded, [2]);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "value\n'-007\n-093.1445780\n'=SUM(A1)\n");
    std::fs::remove_dir_all(d).unwrap();
}

/// An export in Web Mercator written a chunk at a time counts the vertices beyond 85.05° it
/// writes at 85.05°, as it writes them: from a source that declares no extent, whose features
/// beyond aren't in its first chunk. In longitude/latitude, or within 85.05°, it counts none.
#[test]
fn a_streamed_web_mercator_export_counts_what_it_writes_at_85_degrees() {
    let d = folder("merc");
    let mut ds = Dataset::new("polar", GeometryType::Point, vec![]);
    for (x, y) in [(0.0, 0.0), (1.0, 10.0), (2.0, 89.0), (3.0, -90.0), (4.0, 60.0), (5.0, 86.0)] {
        ds.push_next(Some(Geometry::Point(Coord::new(x, y))), vec![]);
    }
    ds.push_next(None, vec![]);
    let mut src = Runs::new(&ds, 2);
    src.info.extent = rustgis_geom::Extent::EMPTY;
    for ext in ["gpkg", "fgb"] {
        for (crs, n) in [(Crs::WebMercator, 3), (Crs::LonLat, 0)] {
            let path = d.join(format!("polar-{}.{ext}", crs.epsg()));
            let e = write_chunks_in(&src, &ds, &path, crs, 1).unwrap();
            assert_eq!(e.beyond_web_mercator, n, ".{ext} in {}", crs.label());
            // As many as the file holds at 85.05°.
            let mut at_edge = 0;
            let back = read_back(&path);
            for g in back.in_lonlat().unwrap().features.iter().filter_map(|f| f.geometry.as_ref()) {
                g.for_each_coord(|c| at_edge += usize::from((c.y.abs() - rustgis_geom::MAX_LAT).abs() < 1e-6));
            }
            assert_eq!(at_edge, n, ".{ext} in {}", crs.label());
        }
    }
    assert_eq!(
        crate::web_mercator_moved_note("polar.gpkg", "polar", 3),
        Some(crate::loss::Note::loss(
            crate::loss::LossCode::ChangedPosition,
            "polar.gpkg: 3 vertices of polar are beyond 85.05° north or south, and written at 85.05°, where Web Mercator ends"
        ))
    );
    assert_eq!(crate::web_mercator_moved_note("polar.gpkg", "polar", 0), None);
    let _ = std::fs::remove_dir_all(d);
}

/// Every streamed format, from a source read in place a few features a chunk, holds what the
/// same export of the whole layer holds, in longitude/latitude and in a projected system.
#[test]
fn a_streamed_export_writes_what_a_whole_export_writes() {
    let d = folder("parity");
    let ds = squares();
    let mut sources: Vec<Box<dyn FeatureSource>> = Vec::new();
    for ext in ["gpkg", "fgb", "parquet", "shp"] {
        let p = d.join(format!("source.{ext}"));
        crate::io::write_path(&ds, &p).unwrap();
        sources.push(open_path(&p, None).unwrap());
    }
    for src in &sources {
        let (whole, _) = crate::source::materialize(src.as_ref()).unwrap();
        let mut layer = Dataset::new(whole.name.clone(), whole.geometry_type, whole.fields.clone());
        layer.crs = whole.crs;
        let format = src.info().format;
        for ext in STREAMED {
            let systems: &[Crs] = if crate::io::holds_a_system(ext) { &[Crs::LonLat, Crs::WebMercator] } else { &[Crs::LonLat] };
            for &crs in systems {
                let (a, b) =
                    (d.join(format!("{format}-streamed-{}.{ext}", crs.epsg())), d.join(format!("{format}-whole-{}.{ext}", crs.epsg())));
                let streamed = write_chunks_in(src.as_ref(), &layer, &a, crs, 2048).unwrap();
                let what = format!("{format} to .{ext} in {}", crs.label());
                if matches!(ext, "shp" | "kml" | "kmz" | "gpx") {
                    let (written, lonlat_extent) =
                        crate::io::write_path_placed(&whole, &b, crs, &GpkgTable::default(), Default::default()).unwrap();
                    let target = a.to_string_lossy();
                    let whole_target = b.to_string_lossy();
                    let mut format_notes =
                        crate::io::export_losses_notes_in(&whole, ext, crate::io::name_field(&whole), &target, crs).unwrap();
                    format_notes.extend(
                        written.notes.into_iter().map(|note| note.map_text(|text| text.replacen(whole_target.as_ref(), &target, 1))),
                    );
                    let expected = Exported {
                        written: whole.features.len() - written.left_out,
                        left_out: written.left_out,
                        not_utf8_in: src.text_encoding(),
                        format_notes,
                        lonlat_extent: Some(lonlat_extent),
                        declaration_changes: written.declaration_changes,
                        read_notes: src.info().notes.clone(),
                        written_geometry: Some(whole.geometry_type),
                        ..Default::default()
                    };
                    assert_eq!(streamed, expected, "{what}");
                    let parts: &[_] = if ext == "shp" { &["shp", "shx", "dbf", "prj", "cpg"] } else { &[ext] };
                    for part in parts {
                        let a = std::fs::read(a.with_extension(part)).unwrap();
                        let b = std::fs::read(b.with_extension(part)).unwrap();
                        assert!(a == b, "{what}: {part}");
                    }
                    continue;
                }
                let left_out = crate::io::write_path_in(&whole, &b, crs).unwrap();
                let unfit = streamed.unfit.clone();
                assert!(unfit.iter().all(|n| *n == 0), "{what}: {unfit:?}");
                let utc_dates = streamed.utc_dates.clone();
                assert!(utc_dates.iter().all(|n| *n == 0), "{what}: {utc_dates:?}");
                let expected = Exported {
                    written: whole.features.len() - left_out,
                    left_out,
                    query: Default::default(),
                    skipped: 0,
                    null_numbers: 0,
                    unfit,
                    beyond_web_mercator: 0,
                    unplaced: 0,
                    // Counted over the chunks as the whole layer counts it.
                    csv: if ext == "csv" {
                        crate::io::CsvLosses::of(whole.features.rows(), whole.geometry_type, &whole.fields).unwrap()
                    } else {
                        Default::default()
                    },
                    text: if ext == "csv" {
                        crate::io::TextLosses::of(whole.features.rows(), &whole.fields, whole.geometry_type, ext, None)
                    } else {
                        Default::default()
                    },
                    unread_dates: Vec::new(),
                    rounded_dates: Vec::new(),
                    null_text: Vec::new(),
                    not_utf8: Vec::new(),
                    not_utf8_in: src.text_encoding(),
                    utc_dates,
                    fine_dates: if ext == "gpkg" { crate::io::fine_dates(whole.features.rows(), &whole.fields) } else { Vec::new() },
                    text_in_dates: if ext == "gpkg" { crate::io::text_in_dates(whole.features.rows(), &whole.fields) } else { Vec::new() },
                    unheld_yes_no: if ext == "gpkg" { crate::io::unheld_yes_no(&whole) } else { Vec::new() },
                    written_values: if ext == "fgb" { crate::io::written_values(whole.features.rows(), &whole.fields) } else { Vec::new() },
                    rounded_numbers: if ext == "fgb" {
                        vec![0; whole.fields.len()]
                    } else {
                        crate::io::rounded_whole_numbers(whole.features.rows(), &whole.fields, ext).unwrap()
                    },
                    date_messages: Vec::new(),
                    written_geometry: Some(whole.geometry_type),
                    ..Default::default()
                };
                assert_eq!(streamed, expected, "{what}");
                let (a, b) = (read_back(&a), read_back(&b));
                assert_eq!((&a.fields, a.geometry_type, a.crs), (&b.fields, b.geometry_type, b.crs), "{what}");
                assert_eq!(a.features, b.features, "{what}");
                assert!(!a.features.is_empty(), "{what}");
            }
        }
    }
}

/// Both writers report the input's geographic extent even when projection drops a geometry.
#[test]
fn projected_shapefile_export_reports_the_same_extent_and_losses_in_chunks() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("places.shp");
    let target = path.to_str().unwrap();
    let crs = Crs::from_epsg(32631).unwrap();
    let mut ds = Dataset::new("places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    ds.push_next(Some(Geometry::Point(Coord::new(2.0, 48.0))), vec![Value::Text("kept".into())]);
    ds.push_next(Some(Geometry::Point(Coord::new(3.0, 100.0))), vec![Value::Text("unplaceable".into())]);
    let src = Runs::new(&ds, 1);
    let streamed = write_chunks_in(&src, &ds, &path, crs, 1).unwrap();
    let parts = ["shp", "shx", "dbf", "prj", "cpg"];
    let bytes = parts.map(|ext| std::fs::read(path.with_extension(ext)).unwrap());
    let (whole, extent) = crate::io::write_path_placed(&ds, &path, crs, &GpkgTable::default(), Default::default()).unwrap();
    assert_eq!(extent.max_y, 100.0);
    assert_eq!(whole.left_out, 1);
    assert_eq!(bytes, parts.map(|ext| std::fs::read(path.with_extension(ext)).unwrap()));
    assert_eq!(
        streamed,
        Exported {
            written: ds.features.len() - whole.left_out,
            left_out: whole.left_out,
            unplaced: 1,
            not_utf8_in: src.text_encoding(),
            lonlat_extent: Some(extent),
            written_geometry: Some(GeometryType::Point),
            ..Default::default()
        }
    );
    let mut streamed_notes = crate::export_notes([(&ds, streamed.lonlat_extent.unwrap())], target, crs);
    streamed_notes.extend(crate::io::unplaced_export_note(target, &ds.name, streamed.unplaced, crs));
    streamed_notes.extend(streamed.format_notes);
    let mut whole_notes = crate::export_notes([(&ds, extent)], target, crs);
    assert!(whole_notes.texts().any(|text| text.contains("coordinates of places aren't longitude/latitude")));
    assert_eq!(whole.notes.len(), 1);
    assert_eq!(whole.notes[0].loss, Some(crate::loss::LossCode::DroppedGeometry));
    whole_notes.extend(whole.notes);
    assert_eq!(streamed_notes, whole_notes);
}

#[test]
fn shape_and_xml_exports_count_source_notices_and_kept_geometry_separately() {
    let dir = tempfile::tempdir().unwrap();
    let held = Crs::Epsg(32632);
    let project = Crs::LonLat.to(held).unwrap();
    let mut ds = Dataset::new("places", GeometryType::Point, vec![Field::new("keep", FieldType::Integer)]);
    for (x, y, keep) in [(9.0, 60.0, 1), (10.0, 86.0, 1), (11.0, 89.0, 0)] {
        ds.push_next(Some(Geometry::Point(project.point(Coord::new(x, y)).unwrap())), vec![Value::Int(keep)]);
    }
    let unplaceable = Coord::new(f64::MAX, f64::MAX);
    assert!(held.to(Crs::LonLat).unwrap().point(unplaceable).is_none());
    ds.push_next(Some(Geometry::Point(unplaceable)), vec![Value::Int(0)]);
    let src = Runs { held, ..Runs::new(&ds, 3) };
    // XML only exports in longitude/latitude, so reprojection supplies its extent.
    for (name, format, crs, query, counts, max_x, max_y) in [
        ("kept.shp", "shp", Crs::WebMercator, Some("keep = 1"), (2, 2, 1, 0), 10.0, 86.0),
        ("all.shp", "shp", Crs::WebMercator, None, (3, 0, 2, 1), 11.0, 89.0),
        ("kept.kml", "kml", Crs::LonLat, Some("keep = 1"), (2, 2, 0, 0), 10.0, 86.0),
    ] {
        let exported = write_source_as_filtered(&src, &ds, &dir.path().join(name), crs, format, query).unwrap();
        assert_eq!((exported.written, exported.query.filtered, exported.beyond_web_mercator, exported.unplaced), counts, "{name}");
        let extent = exported.lonlat_extent.unwrap();
        for (actual, expected) in [(extent.min_x, 9.0), (extent.min_y, 60.0), (extent.max_x, max_x), (extent.max_y, max_y)] {
            assert!((actual - expected).abs() < 1e-6, "{name}: {extent:?}");
        }
        let said = crate::io::kept_unplaced_note("features", 1, false, held).unwrap();
        assert_eq!(said.loss, Some(crate::loss::LossCode::DroppedGeometry));
        assert_eq!(exported.read_notes, [said]);
    }
}

/// Row positions span chunks, even when an entire chunk is filtered out.
#[test]
fn streamed_export_counts_query_omissions_across_chunks() {
    let d = folder("query");
    let ds = squares();
    let src = Runs::new(&ds, 3);
    let layer = Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
    let (query, _) = Matcher::new(Some("@row_number BETWEEN 5 AND 7").into(), &layer);
    let path = d.join("export.geojson");
    let (exported, _) = write_chunks_to(&src, &layer, &path, Crs::LonLat, &GpkgTable::default(), CHUNK_BYTES, query.as_ref()).unwrap();
    assert_eq!((exported.written, exported.query.filtered, exported.left_out), (3, ds.features.len() - 3, 0));
    let written = read_back(&path);
    let count_field = written.field_index("count").unwrap();
    let counts = (0..written.features.len()).map(|row| written.value(row, count_field).to_value()).collect::<Vec<_>>();
    assert_eq!(counts, [Value::Int(4), Value::Int(5), Value::Int(6)]);
    std::fs::remove_dir_all(d).unwrap();
}

/// An export of a selection writes the features with its ids that the definition query keeps, a
/// chunk at a time or whole, `@row_number` still the row's place in the layer. A selection gone
/// from the source, or that the query leaves out whole, is refused and writes nothing.
#[test]
fn exports_of_chosen_ids_keep_to_them_and_the_query() {
    let d = folder("ids");
    let ds = squares();
    let id = |row: usize| ds.features.row(row).unwrap().id();
    let src = Runs::new(&ds, 3);
    let layer = Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
    let chosen = HashSet::from([id(1), id(4), id(6)]);
    let all = |query| Keep { query, ids: Some(&chosen), unread: 0 };
    let target = |name: &str| d.join(name);
    for ext in ["geojson", "gpkg", "fgb", "parquet", "shp", "csv"] {
        for (query, rows, filtered) in [(None, 3, 0), (Some("@row_number >= 5"), 2, 1)] {
            let path = target(&format!("{filtered}.{ext}"));
            let (gpkg, layout) = (GpkgTable::default(), ParquetLayout::default());
            let (exported, _) = write_source_filtered(&src, &layer, &path, Crs::LonLat, &gpkg, layout, all(query)).unwrap();
            assert_eq!((exported.written, exported.query.filtered), (rows, filtered), "{ext} {query:?}");
            let mut whole = Cow::Borrowed(&ds);
            assert_eq!(filter_dataset(&mut whole, all(query)).unwrap().filtered, filtered);
            let kept: Vec<u64> = whole.features.rows().map(|f| f.id()).collect();
            assert_eq!(kept, [id(1), id(4), id(6)][filtered..], "{query:?}");
        }
    }
    let gone = HashSet::from([id(1), u64::MAX]);
    let hidden = Keep { query: Some("@row_number = 1"), ids: Some(&chosen), unread: 0 };
    for (keep, why) in
        [(Keep { query: None, ids: Some(&gone), unread: 0 }, "no longer in the source"), (hidden, "leaves out every selected feature")]
    {
        let write = |path: &Path, gpkg: &GpkgTable| {
            let refused = write_source_filtered(&src, &layer, path, Crs::LonLat, gpkg, ParquetLayout::default(), keep);
            let refused = refused.unwrap_err().to_string();
            assert!(refused.contains(why), "{}: {refused}", path.display());
        };
        let files = || std::fs::read_dir(&d).unwrap().map(|f| f.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>();
        let before = files();
        for ext in ["geojson", "gpkg", "fgb", "parquet", "shp", "csv"] {
            write(&target(&format!("refused.{ext}")), &GpkgTable::default());
            assert_eq!(files(), before, "{ext}");
        }
        // Into a GeoPackage that exists: its tables stay as they were.
        let county = target("0.gpkg");
        let tables = crate::source::layers(&county).unwrap();
        for (mode, name) in [(crate::io::GpkgMode::AddTable, "more"), (crate::io::GpkgMode::ReplaceTable, tables[0].as_str())] {
            write(&county, &GpkgTable { mode, name: Some(name.into()) });
            assert_eq!(crate::source::layers(&county).unwrap(), tables);
            assert_eq!(read_back(&county).features.len(), 3);
        }
        assert!(filter_dataset(&mut Cow::Borrowed(&ds), keep).unwrap_err().to_string().contains(why));
    }
    // When a whole read skipped unreadable rows, a missing selected id reports unreadable rows
    // rather than falsely claiming the feature is no longer in the source.
    let unread_keep = Keep { query: None, ids: Some(&gone), unread: 2 };
    let unread_err = filter_dataset(&mut Cow::Borrowed(&ds), unread_keep).unwrap_err().to_string();
    assert!(unread_err.contains("2 feature(s) in the source could not be read"), "{unread_err}");
    assert!(!unread_err.contains("no longer in the source"), "{unread_err}");
    std::fs::remove_dir_all(d).unwrap();
}

/// Duplicate property names change once per schema, however many chunks the layer takes.
#[test]
fn geojson_reports_the_same_renames_for_whole_and_chunked_exports() {
    let dir = tempfile::tempdir().unwrap();
    for duplicate in [false, true] {
        let names = if duplicate { ["v", "v"] } else { ["v", "V"] };
        let fields = names.map(|name| Field::new(name, FieldType::Integer)).to_vec();
        let mut ds = Dataset::new("points", GeometryType::Point, fields);
        for n in [3, 5] {
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(n), Value::Int(n + 1)]);
        }
        for ext in ["geojson", "json"] {
            let path = dir.path().join(format!("points.{ext}"));
            let exported = write_chunks_in(&Runs::new(&ds, 1), &ds, &path, Crs::LonLat, 2048).unwrap();
            let notes = crate::io::export_losses_notes(&ds, ext, None, &path.to_string_lossy()).unwrap();
            assert_eq!(notes, exported.format_notes);
            assert_eq!(notes.len(), usize::from(duplicate));
            if duplicate {
                assert_eq!(notes[0].loss, Some(crate::loss::LossCode::ChangedFieldName));
                assert!(notes[0].text.contains("1 field name was changed"));
                assert!(notes[0].text.ends_with("'v' → 'v_1'"));
            }
            let back = read_back(&path);
            assert_eq!(back.fields[0].name, "v");
            assert_eq!(back.fields[1].name, if duplicate { "v_1" } else { "V" });
            assert_eq!((back.value(0, 0), back.value(0, 1)), (crate::ValueRef::Int(3), crate::ValueRef::Int(4)));
            assert_eq!((back.value(1, 0), back.value(1, 1)), (crate::ValueRef::Int(5), crate::ValueRef::Int(6)));
        }
    }
}

/// Every chunk contributes to the loss count; a finite export remains quiet.
#[test]
fn nonfinite_numbers_are_counted_across_export_chunks() {
    let d = folder("nonfinite");
    for ext in ["geojson", "gpkg"] {
        for lossy in [false, true] {
            let mut ds = squares();
            if lossy {
                ds.features.set_value(0, 2, Value::Float(f64::NAN));
                ds.features.set_value(1, 2, Value::Float(f64::INFINITY));
            }
            let src = Runs::new(&ds, 1);
            let out = d.join(format!("numbers-{lossy}.{ext}"));
            let exported = write_chunks_in(&src, &ds, &out, Crs::LonLat, 2048).unwrap();
            assert_eq!(exported.null_numbers, if lossy { 2 } else { 0 });
            let read = read_back(&out);
            let share = read.field_index("share").unwrap();
            if lossy {
                assert_eq!(read.features[0].attrs[share], Value::Null);
                assert_eq!(read.features[1].attrs[share], Value::Null);
            } else {
                assert_eq!(read.features[0].attrs[share], ds.features[0].attrs[2]);
            }
        }
    }
}

/// A GeoPackage export decides its table from the features so far and starts again when a later
/// one contradicts it, giving the file a whole export gives.
#[test]
fn a_streamed_geopackage_starts_again_when_later_features_need_another_table() {
    let d = folder("redo");
    let fields = vec![Field::new("n", FieldType::Integer)];
    // Points, then a multipoint: a MULTIPOINT table.
    let mut points = Dataset::new("points", GeometryType::Point, fields.clone());
    for i in 0..20 {
        let c = Coord::new(i as f64, 1.0);
        let g = if i == 15 { Geometry::MultiPoint(vec![c, Coord::new(i as f64, 2.0)]) } else { Geometry::Point(c) };
        points.push_next(Some(g), vec![Value::Int(i)]);
    }
    // An id used twice: SQLite numbers every row, as for the whole layer.
    let mut repeated = Dataset::new("repeated", GeometryType::Point, fields);
    for i in 0..20 {
        repeated.push_next(Some(Geometry::Point(Coord::new(i as f64, 1.0))), vec![Value::Int(i)]);
    }
    let first = repeated.features.first().map(|f| f.id).unwrap();
    repeated.features.edit_rows(|rows| {
        if let Some(f) = rows.get_mut(12) {
            f.id = first;
        }
    });
    // Both: a multipoint, then a repeated id, so the export is written three times.
    let mut both = points.clone();
    both.name = "both".into();
    let first = both.features.first().map(|f| f.id).unwrap();
    both.features.edit_rows(|rows| {
        if let Some(f) = rows.get_mut(18) {
            f.id = first;
        }
    });
    for ds in [points, repeated, both] {
        let (a, b) = (d.join(format!("{}-streamed.gpkg", ds.name)), d.join(format!("{}-whole.gpkg", ds.name)));
        let layer = Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
        write_chunks_in(&Runs::new(&ds, 4), &layer, &a, Crs::LonLat, 1).unwrap();
        crate::io::write_path(&ds, &b).unwrap();
        let types = |p: &Path| {
            let c = rusqlite::Connection::open(p).unwrap();
            c.query_row("SELECT geometry_type_name FROM gpkg_geometry_columns", [], |r| r.get::<_, String>(0)).unwrap()
        };
        assert_eq!(types(&a), types(&b), "{}", ds.name);
        assert_eq!(read_back(&a).features, read_back(&b).features, "{}", ds.name);
    }
}

/// A GeoPackage export whose source fails as it starts again leaves no file behind, from either
/// pass.
#[test]
fn a_geopackage_export_failing_as_it_starts_again_leaves_nothing_behind() {
    let d = folder("redo-failed");
    let mut points = Dataset::new("points", GeometryType::Point, vec![]);
    for i in 0..20 {
        let c = Coord::new(i as f64, 1.0);
        points.push_next(Some(if i == 15 { Geometry::MultiPoint(vec![c]) } else { Geometry::Point(c) }), vec![]);
    }
    let layer = Dataset::new("points", GeometryType::Point, vec![]);
    let mut src = Runs::new(&points, 4);
    (src.fail_after, src.fail_pass) = (Some(2), Some(1));
    assert!(write_chunks_in(&src, &layer, &d.join("points.gpkg"), Crs::LonLat, 1).is_err());
    assert_eq!(src.passes.load(std::sync::atomic::Ordering::Relaxed), 2, "the multipoint starts the export again, which then fails");
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
}

/// A layer that declares no geometry type is written with its first geometry's, as a whole read
/// gives it: a point layer's CSV has coordinate columns.
#[test]
fn a_layer_without_a_declared_type_takes_its_first_geometrys() {
    let d = folder("untyped");
    let mut points = Dataset::new("points", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    points.push_next(None, vec![Value::Int(0)]);
    for i in 1..5 {
        points.push_next(Some(Geometry::Point(Coord::new(i as f64, 2.0))), vec![Value::Int(i)]);
    }
    let layer = Dataset::new("points", GeometryType::None, points.fields.clone());
    let e = write_chunks_in(&Runs::new(&points, 2), &layer, &d.join("points.csv"), Crs::LonLat, 1).unwrap();
    let text = std::fs::read_to_string(d.join("points.csv")).unwrap();
    assert!(text.starts_with("longitude,latitude,n"), "{text}");
    // The export says so, for the notice of the system its columns are in (`share.exportLayer`).
    assert!(e.csv.points);
}

/// Rows a source couldn't read are counted, so an export can say how many it left out; a clean
/// source counts none.
#[test]
fn rows_a_source_couldnt_read_are_counted() {
    let d = folder("unreadable");
    let ds = squares();
    let layer = Dataset::new("squares", ds.geometry_type, ds.fields.clone());
    let mut src = Runs::new(&ds, 40);
    let clean = write_chunks_in(&src, &layer, &d.join("clean.csv"), Crs::LonLat, 2048).unwrap();
    assert_eq!(clean.skipped, 0);
    src.unreadable = 3;
    let lossy = write_chunks_in(&src, &layer, &d.join("lossy.csv"), Crs::LonLat, 2048).unwrap();
    assert_eq!(lossy.skipped, 3);
    assert_eq!(lossy.written, clean.written);
}

/// A failed export leaves no file, and no temporary one, behind; a file it would have replaced
/// stays as it was.
#[test]
fn a_failed_streamed_export_leaves_nothing_behind() {
    let d = folder("failed");
    let ds = squares();
    let layer = Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
    let mut src = Runs::new(&ds, 10);
    src.fail_after = Some(3);
    std::fs::write(d.join("kept.geojson"), "{}").unwrap();
    for name in ["new.gpkg", "new.fgb", "new.parquet", "new.csv", "kept.geojson"] {
        let path = d.join(name);
        assert!(write_chunks_in(&src, &layer, &path, Crs::LonLat, 1).is_err(), "{name}");
    }
    let mut left: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, vec!["kept.geojson".to_string()]);
    assert_eq!(std::fs::read_to_string(d.join("kept.geojson")).unwrap(), "{}");
}

/// Formats written from a whole layer, systems a format can't say, and sources that can't be
/// read a chunk at a time are refused before anything is written.
#[test]
fn streamed_exports_refuse_what_they_cant_write() {
    let d = folder("refused");
    let ds = squares();
    let layer = Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
    let src = Runs::new(&ds, 10);
    // GeoParquet says a system by its EPSG code only: one without is refused.
    let gnomonic = Crs::parse("+proj=gnom +lat_0=51 +lon_0=9 +datum=WGS84 +units=m +no_defs").unwrap();
    for (name, crs) in
        [("out.zip", Crs::LonLat), ("out.geojson", Crs::WebMercator), ("out.kml", Crs::WebMercator), ("out.parquet", gnomonic)]
    {
        assert!(write_source_in(&src, &layer, &d.join(name), crs).is_err(), "{name}");
    }
    let whole_only = Runs { chunks: false, ..Runs::new(&ds, 10) };
    assert!(write_source_in(&whole_only, &layer, &d.join("out.csv"), Crs::LonLat).is_err());
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
}

/// A writer that panics leaves no temporary file behind either.
#[test]
fn a_panicking_writer_leaves_nothing_behind() {
    let d = folder("panic");
    let path = d.join("out.csv");
    let r = std::panic::catch_unwind(|| crate::io::write_atomic_with(&path, |_| -> Result<()> { panic!("the writer failed") }));
    assert!(r.is_err());
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
}

/// Streamed into an existing GeoPackage, an export that starts again (a multipoint, then a
/// repeated id) rolls back what it wrote and writes the table once, as a whole export would; one
/// whose source fails leaves the file's bytes as they were.
#[test]
fn a_streamed_export_into_an_existing_geopackage_starts_again_inside_its_transaction() {
    let d = folder("redo-existing");
    let county = d.join("county.gpkg");
    let mut parcels = Dataset::new("parcels", GeometryType::Point, vec![]);
    parcels.push_next(Some(Geometry::Point(Coord::new(5.0, 5.0))), vec![]);
    crate::io::write_path(&parcels, &county).unwrap();
    let fields = vec![Field::new("n", FieldType::Integer)];
    let mut both = Dataset::new("both", GeometryType::Point, fields.clone());
    for i in 0..20 {
        let c = Coord::new(i as f64, 1.0);
        let g = if i == 15 { Geometry::MultiPoint(vec![c, Coord::new(i as f64, 2.0)]) } else { Geometry::Point(c) };
        both.push_next(Some(g), vec![Value::Int(i)]);
    }
    let first = both.features.first().map(|f| f.id).unwrap();
    both.features.edit_rows(|rows| {
        if let Some(f) = rows.get_mut(18) {
            f.id = first;
        }
    });
    let layer = Dataset::new("both", GeometryType::Point, fields);
    let add = GpkgTable { mode: crate::io::GpkgMode::AddTable, name: None };
    let src = Runs::new(&both, 4);
    let (e, table) = write_chunks_to(&src, &layer, &county, Crs::LonLat, &add, 1, None).unwrap();
    assert_eq!(src.passes.load(std::sync::atomic::Ordering::Relaxed), 3, "written three times");
    assert_eq!(
        (e.written, table),
        (
            20,
            Some(GpkgWritten {
                table: "both".into(),
                replaced: false,
                dependents: vec![],
                declaration_changes: Default::default(),
                dropped: Default::default()
            })
        )
    );
    let whole = d.join("whole.gpkg");
    crate::io::write_path(&both, &whole).unwrap();
    let read = |p: &Path, t: &str| {
        crate::source::open_path(p, Some(t)).unwrap().read(&Request { extent: None, limit: 100, own: None }).unwrap().features
    };
    assert_eq!(read(&county, "both"), read(&whole, "both"));
    assert_eq!(read(&county, "parcels").len(), 1);
    let c = rusqlite::Connection::open(&county).unwrap();
    let kind: String =
        c.query_row("SELECT geometry_type_name FROM gpkg_geometry_columns WHERE table_name = 'both'", [], |r| r.get(0)).unwrap();
    assert_eq!(kind, "MULTIPOINT");
    drop(c);
    // A source failing on the second pass: nothing of the table is left.
    let before = std::fs::read(&county).unwrap();
    let mut layer2 = layer.clone();
    layer2.name = "again".into();
    let mut failing = Runs::new(&both, 4);
    (failing.fail_after, failing.fail_pass) = (Some(2), Some(1));
    assert!(write_chunks_to(&failing, &layer2, &county, Crs::LonLat, &add, 1, None).is_err());
    assert_eq!(std::fs::read(&county).unwrap(), before);
}

/// A GeoParquet export writes a value its column's type can't hold as null and counts it per
/// field, streamed or whole, and one notice names the fields; clean values give none.
#[test]
fn geoparquet_counts_values_written_as_null() {
    let d = folder("parquet-unfit");
    let mut ds = squares();
    // Two values the Integer column can't hold, one the Boolean column can't, one text cell
    // (always kept) and a null (not a loss).
    ds.features.set_value(1, 1, Value::Float(2.5));
    ds.features.set_value(2, 1, Value::Text("many".into()));
    ds.features.set_value(3, 3, Value::Text("yes".into()));
    ds.features.set_value(4, 0, Value::Int(4));
    ds.features.set_value(5, 1, Value::Null);
    ds.features.set_value(6, 2, Value::Float(f64::NAN));
    let layer = Dataset::new("squares", ds.geometry_type, ds.fields.clone());
    let streamed = write_chunks_in(&Runs::new(&ds, 40), &layer, &d.join("lossy.parquet"), Crs::LonLat, 2048).unwrap();
    assert_eq!(streamed.unfit, vec![0, 2, 1, 1]);
    let note = crate::source::parquet::unfit_note(&layer.fields, &streamed.unfit, "lossy.parquet").unwrap();
    assert_eq!(
        note.as_str(),
        "lossy.parquet: 4 values couldn't be written as their columns' types and were written as null, in 'count', 'share', 'open'"
    );
    assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedValue));
    assert_eq!(crate::source::parquet::values_note(&ds, "lossy.parquet").as_ref().map(crate::loss::Note::as_str), Some(note.as_str()));
    let back = read_back(&d.join("lossy.parquet"));
    assert_eq!((&back.features[1].attrs[1], &back.features[3].attrs[3]), (&Value::Null, &Value::Null));

    let clean = squares();
    let streamed = write_chunks_in(&Runs::new(&clean, 40), &layer, &d.join("clean.parquet"), Crs::LonLat, 2048).unwrap();
    assert_eq!(streamed.unfit, vec![0; 4]);
    assert_eq!(crate::source::parquet::unfit_note(&layer.fields, &streamed.unfit, "clean.parquet"), None);
    assert_eq!(crate::source::parquet::values_note(&clean, "clean.parquet"), None);
    // Other formats count nothing.
    let csv = write_chunks_in(&Runs::new(&ds, 40), &layer, &d.join("lossy.csv"), Crs::LonLat, 2048).unwrap();
    assert!(csv.unfit.is_empty());
    // Names and the target are flattened and bounded, so the notice stays one line in order.
    let fields = vec![Field::new("a\u{202E}b\nc", FieldType::Integer), Field::new("x".repeat(60), FieldType::Integer)];
    let note = crate::source::parquet::unfit_note(&fields, &[1, 1], "out\u{2028}.parquet").unwrap();
    let want = "out .parquet: 2 values couldn't be written as their columns' types and were written as null, in 'a b c'";
    assert_eq!(note.as_str(), format!("{want}, '{}…'", "x".repeat(40)));
    let _ = std::fs::remove_dir_all(d);
}

/// A streamed GeoPackage export of a layer holding another kind of geometry than its own writes
/// every feature in a GEOMETRY column, as the export of the whole layer does, even when the
/// other kind comes only in a late chunk (the export starts again for it): squares with points
/// among them, a few features a chunk, give the same table.
#[test]
fn a_streamed_geopackage_of_a_mixed_layer_keeps_every_kind() {
    let d = folder("mixed-kinds");
    let mut mixed = squares();
    mixed.name = "mixed".into();
    for i in [0usize, 5, 6, 299] {
        mixed.features.edit_rows(|rows| {
            if let Some(f) = rows.get_mut(i) {
                f.geometry = Some(Geometry::Point(Coord::new(i as f64, 1.0)));
            }
        });
    }
    let layer = Dataset::new(mixed.name.clone(), mixed.geometry_type, mixed.fields.clone());
    let (a, b) = (d.join("streamed.gpkg"), d.join("whole.gpkg"));
    let streamed = write_chunks_in(&Runs::new(&mixed, 4), &layer, &a, Crs::LonLat, 1).unwrap();
    assert_eq!((streamed.left_out, streamed.written), (0, 301));
    assert_eq!(crate::io::write_path(&mixed, &b).unwrap(), 0);
    let table = |p: &Path| {
        let c = rusqlite::Connection::open(p).unwrap();
        let kind = c.query_row("SELECT geometry_type_name FROM gpkg_geometry_columns", [], |r| r.get::<_, String>(0)).unwrap();
        let blobs = c
            .query_row("SELECT count(*) FROM mixed WHERE geom IS NOT NULL AND substr(hex(geom), 1, 4) = '4750'", [], |r| r.get::<_, i64>(0))
            .unwrap();
        (kind, blobs)
    };
    // Every geometry row is a GeoPackage blob: the 296 squares and the 4 points.
    assert_eq!(table(&a), ("GEOMETRY".to_string(), 300));
    assert_eq!(table(&b), ("GEOMETRY".to_string(), 300));
    assert_eq!(read_back(&a).features, read_back(&b).features);
    let points = read_back(&a).features.iter().filter(|f| matches!(f.geometry, Some(Geometry::Point(_)))).count();
    assert_eq!(points, 4);
    // A multipoint among them comes back a multipoint, with its members, streamed and whole.
    let pair = Geometry::MultiPoint(vec![Coord::new(1.5, 2.5), Coord::new(3.5, 4.5)]);
    mixed.features.edit_rows(|rows| {
        if let Some(f) = rows.get_mut(10) {
            f.geometry = Some(pair.clone());
        }
    });
    let (c, e) = (d.join("streamed-multi.gpkg"), d.join("whole-multi.gpkg"));
    write_chunks_in(&Runs::new(&mixed, 4), &layer, &c, Crs::LonLat, 1).unwrap();
    crate::io::write_path(&mixed, &e).unwrap();
    for p in [&c, &e] {
        let back = read_back(p);
        let multis: Vec<_> =
            back.features.iter().filter_map(|f| f.geometry.as_ref()).filter(|g| matches!(g, Geometry::MultiPoint(_))).collect();
        assert_eq!(multis, [&pair], "{}", p.display());
    }
}

/// A layer that declares no geometry type but carries geometry exports to the same GeoPackage
/// streamed as whole: a table of its geometry's kind when it holds one, a GEOMETRY table when it
/// holds several, nothing left out either way.
#[test]
fn a_typeless_layer_exports_the_same_geopackage_streamed_or_whole() {
    let d = folder("typeless");
    let mut ds = squares();
    ds.name = "typeless".into();
    ds.geometry_type = GeometryType::None;
    let kind = |p: &Path| {
        let c = rusqlite::Connection::open(p).unwrap();
        c.query_row("SELECT geometry_type_name FROM gpkg_geometry_columns", [], |r| r.get::<_, String>(0)).unwrap()
    };
    let layer = Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
    for (with_point, want) in [(false, "MULTIPOLYGON"), (true, "GEOMETRY")] {
        ds.features.edit_rows(|rows| {
            if with_point && let Some(f) = rows.get_mut(3) {
                f.geometry = Some(Geometry::Point(Coord::new(3.0, 1.0)));
            }
        });
        let (a, b) = (d.join(format!("streamed-{with_point}.gpkg")), d.join(format!("whole-{with_point}.gpkg")));
        assert_eq!(write_chunks_in(&Runs::new(&ds, 4), &layer, &a, Crs::LonLat, 1).unwrap().left_out, 0);
        assert_eq!(crate::io::write_path(&ds, &b).unwrap(), 0);
        assert_eq!((kind(&a), kind(&b)), (want.to_string(), want.to_string()));
        assert_eq!(read_back(&a).features, read_back(&b).features);
        // Every square and the feature without geometry, which a GeoPackage keeps.
        assert_eq!(read_back(&a).features.len(), 301);
    }
}

/// A projected streamed GeoPackage export of a mixed layer writes every feature, projected, in a
/// GEOMETRY column, as the whole export does.
#[test]
fn a_projected_streamed_geopackage_of_a_mixed_layer_keeps_every_kind() {
    let d = folder("mixed-projected");
    let mut mixed = squares();
    mixed.name = "mixed".into();
    for i in [2usize, 7] {
        mixed.features.edit_rows(|rows| {
            if let Some(f) = rows.get_mut(i) {
                f.geometry = Some(Geometry::Point(Coord::new(3.0, 1.0)));
            }
        });
    }
    let utm = Crs::from_epsg(32631).unwrap();
    let layer = Dataset::new(mixed.name.clone(), mixed.geometry_type, mixed.fields.clone());
    let (a, b) = (d.join("streamed.gpkg"), d.join("whole.gpkg"));
    let streamed = write_chunks_in(&Runs::new(&mixed, 4), &layer, &a, utm, 1).unwrap();
    assert_eq!((streamed.left_out, streamed.written), (0, 301));
    assert_eq!(crate::io::write_path_in(&mixed, &b, utm).unwrap(), 0);
    assert_eq!(read_back(&a).features, read_back(&b).features);
    // Every feature, the one without geometry included.
    assert_eq!(read_back(&a).features.len(), 301);
}

/// A mixed layer added as a table to an existing GeoPackage, streamed or whole, gets a GEOMETRY
/// column holding every feature, the file's other table left as it was.
#[test]
fn a_mixed_layer_added_to_a_geopackage_keeps_every_kind() {
    let d = folder("mixed-added");
    let mut mixed = squares();
    mixed.name = "mixed".into();
    for i in [1usize, 298] {
        mixed.features.set_geometry(i, Some(Geometry::Point(Coord::new(i as f64, 1.0))), &mut crate::ZmDrops::default());
    }
    let layer = Dataset::new(mixed.name.clone(), mixed.geometry_type, mixed.fields.clone());
    let add = GpkgTable { mode: crate::io::GpkgMode::AddTable, name: None };
    let mut other = squares();
    other.name = "other".into();
    other.features.truncate_rows(3);
    for (i, streamed) in [false, true].into_iter().enumerate() {
        let path = d.join(format!("county-{i}.gpkg"));
        crate::io::write_path(&other, &path).unwrap();
        if streamed {
            let (e, _) = write_chunks_to(&Runs::new(&mixed, 4), &layer, &path, Crs::LonLat, &add, 1, None).unwrap();
            assert_eq!((e.left_out, e.written), (0, 301));
        } else {
            assert_eq!(crate::io::write_path_to(&mixed, &path, Crs::LonLat, &add).unwrap().0, 0);
        }
        let c = rusqlite::Connection::open(&path).unwrap();
        let kind = |t: &str| {
            c.query_row("SELECT geometry_type_name FROM gpkg_geometry_columns WHERE table_name = ?1", [t], |r| r.get::<_, String>(0))
                .unwrap()
        };
        assert_eq!((kind("mixed"), kind("other")), ("GEOMETRY".to_string(), "MULTIPOLYGON".to_string()));
        let rows: i64 = c.query_row("SELECT count(*) FROM mixed WHERE geom IS NOT NULL", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 300);
    }
}

/// A source that gives its features in its own system (UTM 32N here; every source gives
/// longitude/latitude until #2032 C2) is exported a chunk at a time from it: a GeoJSON in
/// longitude/latitude, a GeoPackage in its own system and one in Web Mercator, which counts places
/// past where Web Mercator ends by their latitude (a square's 5 vertices at 86° N), not by the
/// source's northings.
#[test]
fn a_streamed_export_is_written_from_the_system_its_source_gives() {
    let d = folder("held");
    let mut lonlat = squares();
    let ring = vec![Coord::new(9.0, 86.0), Coord::new(9.5, 86.0), Coord::new(9.5, 86.5), Coord::new(9.0, 86.5), Coord::new(9.0, 86.0)];
    lonlat.push_next(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Null, Value::Int(-2), Value::Null, Value::Null]);
    let utm = Crs::Epsg(32632);
    let ds = crate::io::project(&lonlat, utm).unwrap();
    let layer = Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
    let src = Runs { held: utm, ..Runs::new(&ds, 10) };
    let first = |ds: &Dataset| match &ds.features[0].geometry {
        Some(Geometry::Polygon(p)) => p[0][0][0],
        g => panic!("{g:?}"),
    };
    let want = first(&lonlat);
    for (name, crs, beyond) in [("out.geojson", Crs::LonLat, 0), ("own.gpkg", utm, 0), ("merc.gpkg", Crs::WebMercator, 5)] {
        let e = write_source_in(&src, &layer, &d.join(name), crs).unwrap();
        assert_eq!(e.written, 302, "{name}");
        // Northings in the millions: only the square at 86° N is past 85.05°.
        assert_eq!(e.beyond_web_mercator, beyond, "{name}");
        let p = first(&read_back(&d.join(name)).in_lonlat().unwrap());
        assert!((p.x - want.x).abs() < 1e-7 && (p.y - want.y).abs() < 1e-7, "{name}: {p:?} {want:?}");
    }
}

/// A source read a chunk at a time, written to a system it holds a place that can't be given in:
/// the feature is written without its geometry and counted, rather than failing the export; one
/// whose places all convert counts none (#2032 C2f-4b).
#[test]
fn a_streamed_export_writes_a_feature_it_cant_place_without_its_geometry_and_counts_it() {
    let d = folder("unplaced");
    let utm = Crs::from_epsg(32631).unwrap();
    let line = |a: (f64, f64), b: (f64, f64)| Some(Geometry::Line(vec![vec![Coord::new(a.0, a.1), Coord::new(b.0, b.1)]]));
    for (far, want) in [(false, 0), (true, 1)] {
        let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        ds.push_next(line((451_000.0, 5_411_000.0), (452_000.0, 5_412_000.0)), vec![Value::Text("paris".into())]);
        if far {
            // Its measures, which GeoJSON has no place for, are counted though its geometry goes too.
            let far_east = line((451_500.0, 5_411_500.0), (1e9, 5_411_500.0));
            ds.push_next(far_east.clone(), vec![Value::Text("far east".into())]);
            let zm = crate::Zm::new(None, Some(vec![1.0, 2.0])).unwrap();
            let measured = crate::Shape::with_zm(far_east.unwrap(), zm).unwrap();
            ds.features.set_shape(1, Some(measured), &mut crate::ZmDrops::default());
        }
        ds.held_in = utm;
        let mut src = Runs::new(&ds, 1);
        src.held = utm;
        let path = d.join(format!("lines-{far}.geojson"));
        let e = write_source_in(&src, &ds, &path, Crs::LonLat).unwrap();
        assert_eq!((e.written, e.unplaced), (ds.features.len(), want));
        assert_eq!(e.format_notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).count(), want);
        let (back, _) = crate::io::read_path(&path).unwrap();
        assert_eq!(back.features.iter().filter(|f| f.geometry.is_none()).count(), want);
        // In its own system nothing is converted, and nothing is counted.
        let e = write_source_in(&src, &ds, &d.join(format!("lines-{far}.fgb")), utm).unwrap();
        assert_eq!((e.left_out, e.unplaced), (0, 0));
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Later chunks determine the dBase precision, text width and Point/MultiPoint decision.
#[test]
fn streamed_shapefile_matches_whole_writer_and_counts_losses() {
    use crate::loss::LossCode::ChangedCut;
    let dir = folder("shapefile");
    let fields =
        vec![Field::new("long_label_name", FieldType::Text), Field::new("number", FieldType::Double), Field::new("width", FieldType::Text)];
    let mut ds = Dataset::new("places", GeometryType::Point, fields);
    for (geometry, number, width) in [
        (Geometry::Point(Coord::new(10.0, 56.0)), 0.123_456_789_123_456, "short"),
        (Geometry::MultiPoint(vec![Coord::new(11.0, 56.0), Coord::new(12.0, 56.0)]), 123_456_789_123_456.0, "late column width"),
    ] {
        ds.push_next(Some(geometry), vec![Value::Text("é".repeat(150)), Value::Float(number), Value::Text(width.to_string())]);
    }
    // This row doesn't affect the numeric precision, but the DBF writer leaves it out.
    ds.push_next(None, vec![Value::Null, Value::Float(1e36), Value::Null]);
    let crs = Crs::WebMercator;
    let src = Runs::new(&ds, 1);
    let whole = dir.join("whole.shp");
    let stream = dir.join("stream.shp");
    let (left_out, _, _) = crate::io::write_path_to(&ds, &whole, crs, &GpkgTable::default()).unwrap();
    let exported = write_source_in(&src, &ds, &stream, crs).unwrap();
    assert_eq!((exported.written, exported.left_out, left_out), (2, 1, 1));
    assert_eq!(src.passes.load(std::sync::atomic::Ordering::Relaxed), 2);
    for ext in ["shp", "shx", "dbf", "prj", "cpg"] {
        assert!(std::fs::read(whole.with_extension(ext)).unwrap() == std::fs::read(stream.with_extension(ext)).unwrap(), "{ext}");
    }
    let cut: Vec<_> = exported.format_notes.iter().filter(|n| n.loss == Some(ChangedCut)).collect();
    assert_eq!(cut.len(), 1);
    assert!(cut[0].contains("2 text values") && cut[0].contains("long_label_name"), "{cut:?}");

    // Fail on the write pass, after one record was staged. An existing set stays byte-for-byte.
    let mut failing = Runs::new(&ds, 1);
    failing.fail_pass = Some(1);
    failing.fail_after = Some(1);
    let files = || {
        let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        files.into_iter().map(|p| (std::fs::read(&p).unwrap(), p)).collect::<Vec<_>>()
    };
    let before = files();
    assert!(write_source_in(&failing, &ds, &stream, crs).unwrap_err().to_string().contains("the source failed"));
    assert!(before == files());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Interleaved tracks and waypoints keep their GPX order. Large KML crosses the ZIP input
/// buffer boundary. Text and geometry notices are compared across all the chunks.
#[test]
fn streamed_xml_matches_whole_writer_and_counts_losses() {
    let dir = folder("streamed-xml");
    let mut ds = squares();
    ds.fields.push(Field::new(" ", FieldType::Text));
    ds.push_next(Some(Geometry::Point(Coord::new(10.0, 40.0))), vec![Value::Text(" last point ".into())]);
    ds.push_next(Some(Geometry::Point(Coord::new(11.0, 40.0))), vec![Value::Text("another".into())]);
    let name = crate::io::name_field(&ds);
    for ext in ["kml", "kmz", "gpx"] {
        let src = Runs::new(&ds, 7);
        let path = dir.join(format!("stream.{ext}"));
        let (whole, left_out) = crate::io::write_bytes(&ds, ext).unwrap();
        let exported = write_source_in(&src, &ds, &path, Crs::LonLat).unwrap();
        assert!(std::fs::read(&path).unwrap() == whole, "{ext}");
        assert_eq!(exported.left_out, left_out, "{ext}");
        assert_eq!(src.passes.load(std::sync::atomic::Ordering::Relaxed), 1, "{ext}");
        let notes = crate::io::export_losses_notes(&ds, ext, name, &path.to_string_lossy()).unwrap();
        assert_eq!(exported.format_notes, notes, "{ext}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// However many chunks a KML is written in, its first placemark alone names the columns it has no
/// value for, even after a chunk with nothing to draw; with no placemark at all, a `Schema` does.
#[test]
fn a_kml_written_in_chunks_names_its_empty_columns_once() {
    let dir = folder("kml-empty-columns");
    let fields = vec![Field::new("n", FieldType::Integer), Field::new("never", FieldType::Text)];
    let mut ds = Dataset::new("t", GeometryType::Point, fields);
    for i in 0..9i64 {
        ds.push((i >= 3).then(|| Geometry::Point(Coord::new(i as f64, 40.0))), vec![Value::Int(i), Value::Null]);
    }
    let path = dir.join("t.kml");
    let written = |ds: &Dataset| {
        write_source_in(&Runs::new(ds, 2), ds, &path, Crs::LonLat).unwrap();
        let xml = std::fs::read_to_string(&path).unwrap();
        (xml.matches("<Data name=\"never\"/>").count(), xml.matches("<SimpleField").count())
    };
    assert_eq!(written(&ds), (1, 0));
    ds.features.edit_rows(|rows| rows.truncate(3));
    assert_eq!(written(&ds), (0, 2));
    std::fs::remove_dir_all(dir).unwrap();
}

/// `write_dataset_filtered` streams an in-memory dataset without cloning it, matching the rows
/// and `@row_number` semantics of `filter_dataset` + `write_path_placed` while preserving
/// GeoPackage `text_in_dates` and `unheld_yes_no` counts.
#[test]
fn write_dataset_filtered_matches_whole_filter_and_gpkg_losses() {
    let dir = folder("dataset-filtered");
    let mut ds = Dataset::new(
        "Pts",
        GeometryType::Point,
        vec![Field::new("n", FieldType::Integer), Field::new("when", FieldType::Date), Field::new("flag", FieldType::Boolean)],
    );
    for i in 0..5i64 {
        let when = if i == 2 { Value::Text("not-a-date".into()) } else { Value::Text("2025-01-01".into()) };
        let flag = if i == 4 { Value::Text("maybe".into()) } else { Value::Bool(true) };
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 10.0))), vec![Value::Int(i), when, flag]);
    }
    let query = Some("@row_number >= 2");
    let csv_stream = dir.join("stream.csv");
    let csv_whole = dir.join("whole.csv");
    let (exported, _) = write_dataset_filtered(&ds, &csv_stream, Crs::LonLat, &GpkgTable::default(), Default::default(), query).unwrap();
    let mut whole = std::borrow::Cow::Borrowed(&ds);
    let report = filter_dataset(&mut whole, query).unwrap();
    crate::io::write_path_placed(&whole, &csv_whole, Crs::LonLat, &GpkgTable::default(), Default::default()).unwrap();
    assert_eq!(exported.query, report);
    assert_eq!(exported.written, 4);
    assert_eq!(std::fs::read_to_string(&csv_stream).unwrap(), std::fs::read_to_string(&csv_whole).unwrap());

    let gpkg_path = dir.join("stream.gpkg");
    let (gpkg_exp, _) = write_dataset_filtered(&ds, &gpkg_path, Crs::LonLat, &GpkgTable::default(), Default::default(), query).unwrap();
    assert_eq!(gpkg_exp.written, 4);
    assert_eq!(gpkg_exp.text_in_dates, vec![0, 1, 0]);
    assert_eq!(gpkg_exp.unheld_yes_no, vec![0, 0, 1]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A GeoParquet in spatial order: a layer held in memory is written with its rows reordered by
/// location, whole or through a definition query, and in the layer's order when that is asked.
#[test]
fn geoparquet_rows_reordered_by_location() {
    use crate::source::parquet::{GeoParquetVersion, ParquetLayout, ParquetSource};
    let dir = folder("spatial-order");
    let mut ds = Dataset::new("p", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..40i64 {
        // Rows alternate between two places far apart.
        let x = if i % 2 == 0 { 0.0 } else { 100.0 } + i as f64 * 0.01;
        ds.push(Some(Geometry::Point(Coord::new(x, x))), vec![Value::Int(i)]);
    }
    let v2 = ParquetLayout { version: GeoParquetVersion::V2_0, ..Default::default() };
    let ns = |path: &Path| -> Vec<i64> {
        let src = ParquetSource::open_path(path, "p").unwrap();
        let batch = src.read(&Request::all()).unwrap();
        batch
            .features
            .into_iter()
            .map(|f| match f.into_parts().2.first() {
                Some(Value::Int(n)) => *n,
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let sides = |n: &[i64]| n.windows(2).filter(|w| w[0] % 2 != w[1] % 2).count();
    let whole = dir.join("whole.parquet");
    crate::io::write_path_placed(&ds, &whole, Crs::LonLat, &GpkgTable::default(), v2).unwrap();
    let n = ns(&whole);
    assert_eq!((n.len(), sides(&n)), (40, 1), "{n:?}");
    let queried = dir.join("queried.parquet");
    write_dataset_filtered(&ds, &queried, Crs::LonLat, &GpkgTable::default(), v2, Some("n >= 10")).unwrap();
    let n = ns(&queried);
    assert_eq!((n.len(), sides(&n)), (30, 1), "{n:?}");
    let kept = dir.join("kept.parquet");
    crate::io::write_path_placed(&ds, &kept, Crs::LonLat, &GpkgTable::default(), ParquetLayout { spatial_order: Some(false), ..v2 })
        .unwrap();
    assert_eq!(ns(&kept), (0..40).collect::<Vec<_>>());
    // A query that picks rows by their place in the layer keeps the layer's order.
    let numbered = dir.join("numbered.parquet");
    write_dataset_filtered(&ds, &numbered, Crs::LonLat, &GpkgTable::default(), v2, Some("@row_number <= 10")).unwrap();
    assert_eq!(ns(&numbered), (0..10).collect::<Vec<_>>());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn xml_export_heights_streamed_and_whole_preserve_numbers_in_feet() {
    use crate::loss::LossCode;
    use crate::{Shape, Zm, ZmDrops};
    let dir = folder("xml-export-heights");
    let mut ds = Dataset::new("heights", GeometryType::Polyline, vec![]);
    let utm = Crs::from_epsg(26911).unwrap();
    ds.held_in = utm;
    ds.crs = Some(utm);
    ds.crs_block = Some(crate::crs_block::CrsBlock::of_epsg(6360).unwrap());
    let line = Geometry::Line(vec![vec![Coord::new(300_000.0, 4_200_000.0), Coord::new(300_050.0, 4_200_030.0)]]);
    let point = Geometry::Point(Coord::new(300_000.0, 4_200_000.0));
    for (row, (geometry, z, m)) in [(line, vec![f64::NAN, 12.5], Some(vec![8.0, 9.0])), (point, vec![0.0], None)].into_iter().enumerate() {
        ds.push(Some(geometry.clone()), vec![]);
        let shape = Shape::with_zm(geometry, Zm::new(Some(z), m).unwrap()).unwrap();
        ds.features.set_shape(row, Some(shape), &mut ZmDrops::default());
    }
    let mut source = Runs::new(&ds, 1);
    source.held = utm;
    for ext in ["kml", "kmz", "gpx"] {
        let path = dir.join(format!("streamed.{ext}"));
        let streamed = write_chunks_in(&source, &ds, &path, Crs::LonLat, 1).unwrap();
        let (whole, _) = crate::io::write_bytes_in(&ds, ext, Crs::LonLat).unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(bytes, whole, "{ext}");
        let notes = streamed.format_notes;
        assert!(
            notes
                .iter()
                .any(|note| note.loss == Some(LossCode::DroppedVerticalCrs) && note.text.contains("ftUS") && note.text.contains("metres")),
            "{notes:?}"
        );
        assert!(notes.iter().any(|note| note.loss == Some(LossCode::DroppedZm) && note.text.contains("1 feature(s)")), "{notes:?}");
        assert_eq!(notes.iter().filter(|note| note.text.contains("read as 0")).count(), usize::from(ext != "gpx"));
        if ext != "kmz" {
            let text = String::from_utf8(bytes).unwrap();
            assert!(text.contains(if ext == "gpx" { "<ele>12.5</ele>" } else { ",12.5</coordinates>" }), "{text}");
            let converted = crate::io::text_bytes_in_lonlat_within(&ds, ext, None, &crate::capped::Limit::none()).unwrap();
            assert!(String::from_utf8(converted.bytes).unwrap().contains("12.5"));
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}
