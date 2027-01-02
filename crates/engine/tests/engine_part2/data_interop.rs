//! Converting whole sources, preserving values, and reporting conversion losses.

use crate::common::gpkg_regression_fixture::GpkgRegressionFixture;
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Conversion reads the source even when the current view contains no features; the explicit
/// format wins over the filename. Text-only conversion must not return a partial view.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn data_interop_reads_the_whole_source() {
    let fixture = GpkgRegressionFixture::new("interop");
    let mut s = new_session(Project::default());
    let loaded = s.run("layer.addData", &json!({"path": fixture.path(), "stream": true})).unwrap();
    let id = loaded["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().is_streamed());
    s.map_mut().layer_mut(id).unwrap().dataset.features.truncate_rows(0);
    for format in ["geojson", "csv", "kml", "gpx", "wkt"] {
        let path = fixture.dir.join(format!("{format}.txt"));
        let mark = s.notice_mark();
        let answer = s.run("data.convert", &json!({"layer": id, "format": format, "path": path, "nameField": "lanes"})).unwrap();
        assert_eq!(s.notices_since(mark).iter().filter(|n| n.text == format!("Exported {}", path.display())).count(), 1, "{format}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(answer["bytes"].as_u64(), Some(text.len() as u64));
        let count = match format {
            "geojson" => serde_json::from_str::<Value>(&text).unwrap()["features"].as_array().unwrap().len(),
            "kml" => {
                assert!(text.contains("<name>2</name>"));
                text.matches("<Placemark>").count()
            }
            "gpx" => {
                assert!(text.contains("<name>2</name>"));
                text.matches("<wpt ").count()
            }
            _ => text.lines().count() - 1,
        };
        assert_eq!(count, 3, "{format}: conversion lost source features");
    }
    let error = s.run("data.convert", &json!({"layer": id, "format": "geojson"})).unwrap_err();
    assert!(error.contains("path"), "{error}");
}

/// A conversion to a file refuses a non-text `nameField` before it reads or writes anything, also
/// for a streamed layer's chunked GeoJSON and CSV, which never name features.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn data_convert_to_a_file_refuses_a_non_text_name_field() {
    let fixture = GpkgRegressionFixture::new("interop-name-field");
    let mut s = new_session(Project::default());
    let id = s.run("layer.addData", &json!({"path": fixture.path(), "stream": true})).unwrap()["layer"].clone();
    for format in ["geojson", "csv", "kml", "gpx", "wkt"] {
        for bad in [json!(5), json!(true)] {
            let path = fixture.dir.join(format!("{format}-{bad}.txt"));
            let error = s.run("data.convert", &json!({"layer": id, "format": format, "path": path, "nameField": bad})).unwrap_err();
            assert!(error.contains(&format!("[error.invalid-parameter] nameField must be text, not {bad}")), "{format}: {error}");
            assert!(!path.exists(), "{format}: a refused conversion wrote {}", path.display());
        }
        let path = fixture.dir.join(format!("{format}-null.txt"));
        s.run("data.convert", &json!({"layer": id, "format": format, "path": path, "nameField": Value::Null})).unwrap();
        assert!(path.exists(), "{format}");
    }
}

/// A streamed point layer converted to CSV in chunks says, as a whole conversion does, when its
/// fields take every name reading takes for a longitude or latitude; a plain one doesn't.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn streamed_csv_conversion_says_coordinate_columns_reading_wouldnt_take() {
    let fixture = GpkgRegressionFixture::new("interop-coordinates");
    let said = |name: &str| {
        let mut s = new_session(Project::default());
        let id = s.run("layer.addData", &json!({"path": fixture.path(), "stream": true})).unwrap()["layer"].clone();
        assert!(s.map().layer(id.as_u64().unwrap() as u32).unwrap().is_streamed());
        let mark = s.notice_mark();
        s.run("data.convert", &json!({"layer": id, "format": "csv", "path": fixture.dir.join(name)})).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("every name read as a longitude or latitude")).count()
    };
    assert_eq!(said("plain.csv"), 0);
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    for column in ["longitude", "lon", "lng", "long", "lon_dd", "longitude_dd", "stop_lon"].iter().chain(&[
        "latitude",
        "lat",
        "lat_dd",
        "latitude_dd",
        "stop_lat",
    ]) {
        db.execute_batch(&format!("ALTER TABLE roads ADD COLUMN \"{column}\" TEXT DEFAULT 'a';")).unwrap();
    }
    assert_eq!(said("named.csv"), 1);
}

/// A non-finite REAL survives source reading but becomes JSON null: both whole and chunked
/// conversion report the count after success, and a clean conversion gives no such notice.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn data_interop_reports_non_finite_numbers() {
    let fixture = GpkgRegressionFixture::new("interop-numbers");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    db.execute_batch("ALTER TABLE roads ADD COLUMN reading REAL; UPDATE roads SET reading = 1e999 WHERE fid IN (1, 2);").unwrap();
    for stream in [false, true] {
        let mut s = new_session(Project::default());
        let id = s.run("layer.addData", &json!({"path": fixture.path(), "stream": stream})).unwrap()["layer"].clone();
        let mark = s.notice_mark();
        let path = fixture.dir.join(format!("numbers-{stream}.json"));
        s.run("data.convert", &json!({"layer": id, "format": "geojson", "path": path})).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert_eq!(text.matches("\"reading\":null").count(), 3);
        let notes: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("aren't finite numbers")).collect();
        assert_eq!(notes.len(), 1, "stream {stream}: {:?}", s.notices_since(mark));
        assert!(notes[0].text.contains("2 attribute value(s)"), "{}", notes[0].text);
        if !stream {
            let mark = s.notice_mark();
            s.run("data.convert", &json!({"layer": id, "format": "geojson"})).unwrap();
            assert!(s.notices_since(mark).iter().any(|n| n.text.contains("2 attribute value(s)")));
        }
    }
    db.execute_batch("UPDATE roads SET reading = 1.5;").unwrap();
    let mut s = new_session(Project::default());
    let id = s.run("layer.addData", &json!({"path": fixture.path(), "stream": true})).unwrap()["layer"].clone();
    let mark = s.notice_mark();
    s.run("data.convert", &json!({"layer": id, "format": "geojson", "path": fixture.dir.join("clean.json")})).unwrap();
    assert_eq!(
        s.notices_since(mark).iter().map(|n| n.text.as_str()).collect::<Vec<_>>(),
        [format!("Exported {}", fixture.dir.join("clean.json").display())],
        "a clean conversion reports completion without loss notices"
    );
}

/// Date parsing can empty a value outside the loaded view. Both source-read paths report
/// that loss once, while a valid date produces no unread-date notice.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn data_interop_reports_unread_dates_from_the_whole_source() {
    let fixture = GpkgRegressionFixture::new("interop-dates");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    db.execute_batch("ALTER TABLE roads ADD COLUMN issued DATE; UPDATE roads SET issued = '2026-01-01' WHERE fid = 1;").unwrap();
    for valid in [false, true] {
        db.execute("UPDATE roads SET issued = ?1 WHERE fid = 2", [if valid { "2026-02-02" } else { "not-a-date" }]).unwrap();
        for format in ["geojson", "kml"] {
            let mut s = new_session(Project::default());
            let added = s.run("layer.addData", &json!({"path": fixture.path(), "stream": true})).unwrap();
            let id = added["layer"].as_u64().unwrap() as u32;
            assert!(s.map().layer(id).unwrap().is_streamed());
            s.map_mut().layer_mut(id).unwrap().dataset.features.truncate_rows(0);
            let path = fixture.dir.join(format!("dates-{valid}.{format}"));
            let mark = s.notice_mark();
            s.run("data.convert", &json!({"layer": id, "format": format, "path": path})).unwrap();
            let notes: Vec<_> =
                s.notices_since(mark).iter().filter(|n| n.text.contains("read as empty") && n.text.contains("issued")).collect();
            assert_eq!(notes.len(), usize::from(!valid), "{format} valid {valid}: {:?}", s.notices_since(mark));
            if !valid {
                assert!(notes[0].text.contains("1 value isn't a date"), "{}", notes[0].text);
            }
            if format == "geojson" {
                let out: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
                let row = out["features"].as_array().unwrap().iter().find(|f| f["id"] == 2).unwrap();
                assert_eq!(row["properties"]["issued"].is_null(), !valid);
            }
        }
    }
}

/// Each serializer observes Cancel during its work and preserves the previous destination.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn data_interop_cancels_every_format_before_replacing_the_file() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::exports::export_start;
    let fixture = GpkgRegressionFixture::new("interop-cancel");
    let mut s = world();
    for format in ["geojson", "csv", "kml", "gpx", "wkt"] {
        let path = fixture.dir.join(format!("{format}.txt"));
        std::fs::write(&path, "previous file").unwrap();
        let run = export_start(&mut s, "data.convert", &json!({"layer": "Cities", "format": format, "path": path})).unwrap();
        let control = Control::cancelled_once_started();
        let error = run.run(&control).err().unwrap();
        assert!(control.looked() > 0, "{format}: serializer did not check Cancel");
        assert!(error.contains("cancelled"), "{format}: {error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "previous file");
    }
}

/// A streamed layer's export says how many of its source's rows couldn't be read, written a
/// chunk at a time (GeoJSON) or from a whole read (KML) alike.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_streamed_export_counts_the_rows_it_could_not_read() {
    let fixture = GpkgRegressionFixture::new("unread-rows");
    let path = fixture.path();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("INSERT INTO roads (fid, geom, name) VALUES (4, X'4750000300000000DEAD', 'bad');").unwrap();
    drop(db);
    let mut s = new_session(Project::default());
    let loaded = s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
    let id = loaded["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().is_streamed());
    for ext in ["geojson", "kml"] {
        let mark = s.notice_mark();
        let exported = s.run("share.exportLayer", &json!({"layer": id, "path": fixture.dir.join(format!("out.{ext}"))})).unwrap();
        assert_eq!(exported["features"].as_u64(), Some(3), "{ext}");
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        assert!(
            notices
                .iter()
                .any(|(n, loss)| n.contains("1 row couldn't be read") && *loss == Some(rustgis_data::loss::LossCode::DroppedFeature)),
            "{ext}: {notices:?}"
        );
    }
}

/// A GeoPackage past the count limit is read whole within the memory budget, not refused or
/// sampled (#1108, #1111), and exported a chunk at a time.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_past_the_count_limit_streams_exports_and_reads_whole() {
    use rustgis_data::{Geometry, source::MAX_LIMIT};

    let fixture = GpkgRegressionFixture::new("whole-read-limit");
    let path = fixture.path();
    let count = MAX_LIMIT + 1;
    let db = rusqlite::Connection::open(&path).unwrap();
    // A single SQLite statement generates the rows without keeping millions of features in Rust.
    // The compact, valid point blob omits the optional envelope to keep this fixture small.
    let mut blob = b"GP\x00\x01".to_vec();
    blob.extend_from_slice(&4326i32.to_le_bytes());
    blob.extend(rustgis_data::wkb::encode(&Geometry::Point(rustgis_geom::Coord::new(1.0, 20.0))));
    db.execute_batch(
        "DELETE FROM roads;
         UPDATE gpkg_contents SET min_x=1, max_x=1, min_y=20, max_y=20 WHERE table_name='roads';",
    )
    .unwrap();
    assert_eq!(
        db.execute(
            "WITH RECURSIVE rows(fid) AS (SELECT 1 UNION ALL SELECT fid+1 FROM rows WHERE fid<?1)
             INSERT INTO roads(fid, geom, name) SELECT fid, ?2, 'road ' || fid FROM rows",
            rusqlite::params![count as i64, blob],
        )
        .unwrap(),
        count
    );
    drop(db);
    let mut s = new_session(Project::default());
    let loaded = s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
    assert_eq!(loaded["features"].as_u64(), Some(count as u64));
    let id = loaded["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().is_streamed());
    let resident = s.map().layer(id).unwrap().dataset.features.len();
    assert!(resident < count);
    // Exported a chunk at a time, past the limit a whole read has.
    let output = fixture.dir.join("whole.csv");
    let exported = s.run("share.exportLayer", &json!({"layer": id, "path": output})).unwrap();
    assert_eq!(exported["features"].as_u64(), Some(count as u64));
    // A header, then every row once and in order (the road's name after its coordinates).
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(std::fs::File::open(&output).unwrap()));
    assert!(lines.next().unwrap().unwrap().starts_with("longitude,latitude,name"));
    let mut rows = 0;
    for (k, line) in lines.enumerate() {
        let line = line.unwrap();
        assert_eq!(line.split(',').nth(2), Some(format!("road {}", k + 1).as_str()), "row {k}: {line}");
        rows += 1;
    }
    assert_eq!(rows, count, "every row");
    // A whole read is bounded by memory, not by the count.
    s.run("layer.loadAll", &json!({"layer": id})).unwrap();
    assert!(!s.map().layer(id).unwrap().is_streamed());
    assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), count);
}

/// A feature table that can't be opened is skipped and said; the others are added (#6021).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geopackage_view_that_cant_be_read_doesnt_stop_the_others() {
    let path = std::env::temp_dir().join(format!("rustgis-gpkg-views-{}.gpkg", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut cities = rustgis_data::Dataset::new("cities", rustgis_data::GeometryType::Point, Vec::new());
    cities.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
    rustgis_data::source::gpkg::write(&cities, &path).unwrap();
    let add = |s: &mut Session| s.run("layer.addData", &json!({ "path": path.to_str().unwrap() }));
    let skipped = |s: &Session| {
        s.notices
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };

    let mut clean = new_session(Project::default());
    add(&mut clean).unwrap();
    assert!(skipped(&clean).is_empty());

    let writer = rusqlite::Connection::open(&path).unwrap();
    // A readable view, and one whose first column repeats.
    for (view, select) in
        [("view_fid", "SELECT fid, geom FROM cities"), ("a_bad", "SELECT 1 AS fid, geom FROM cities UNION ALL SELECT 1, geom FROM cities")]
    {
        writer
            .execute_batch(&format!(
                "CREATE VIEW {view} AS {select};
                 INSERT INTO gpkg_contents (table_name, data_type, identifier, srs_id) VALUES ('{view}', 'features', '{view}', 4326);
                 INSERT INTO gpkg_geometry_columns VALUES ('{view}', 'geom', 'POINT', 4326, 0, 0);"
            ))
            .unwrap();
    }
    drop(writer);

    let mut s = new_session(Project::default());
    let out = add(&mut s).unwrap();
    assert_eq!(out["layers"].as_array().unwrap().len(), 2, "{out}");
    let said = skipped(&s);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("1 feature table(s)") && said[0].contains("a_bad"), "{}", said[0]);

    // An upload read in place keeps the name of the table it took when a view was passed over.
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&path).unwrap());
    let mut uploaded = new_session(Project::default());
    uploaded.run("layer.addDataBytes", &json!({ "fileName": "views.gpkg", "data": data, "stream": true })).unwrap();
    let saved: Vec<_> = uploaded.map().layers.iter().filter_map(|l| l.source.as_ref()?.table.clone()).collect();
    assert_eq!(saved, ["cities"]);
    let _ = std::fs::remove_file(&path);
}
