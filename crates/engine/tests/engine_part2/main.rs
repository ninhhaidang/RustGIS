//! Consolidated engine integration tests (engine_part2).
#![expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]

#[path = "../common/mod.rs"]
mod common;
#[cfg(not(target_arch = "wasm32"))]
mod data_interop;
#[cfg(not(target_arch = "wasm32"))]
mod geopackage_edits;
mod raster_grid_tools;
mod source_read_ahead;
use common::*;
use rustgis_engine::{Project, Session, sample};
use serde_json::{Value, json};

mod arc_grid;
mod arcgis_pro;
mod block_cell;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../../../../tests/support/busy_server.rs"]
mod busy_server;
mod city_model_group;
mod elevation_tiles;
#[cfg(not(target_arch = "wasm32"))]
mod export_own_source;
#[cfg(not(target_arch = "wasm32"))]
mod export_selected;
mod formats_out;
mod frame_export_limits;
mod grads;
mod graphics_delete;
#[cfg(not(target_arch = "wasm32"))]
mod hdf4;
#[cfg(not(target_arch = "wasm32"))]
mod held_databases;
mod label_keys;
mod mercator_terrain;
mod mosaic_operator;
#[path = "../../../../tests/support/ogc_server.rs"]
mod ogc_server;
mod own_grid_edits;
mod own_segments;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../common/process_fixture.rs"]
mod process_fixture;
mod qgis_atlas;
mod qgis_services;
#[path = "../common/range_server_fixture.rs"]
mod range_server_fixture;
mod raster_io;
mod raster_mask;
mod raster_relief;
#[cfg(not(target_arch = "wasm32"))]
mod remembered_database_packets;
mod reverse_geocode;
mod scaled_tiles;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../common/scene_export_fixture.rs"]
mod scene_export_fixture;
#[cfg(not(target_arch = "wasm32"))]
mod scene_losses;
mod service_discovery;
mod service_feature_reads;
#[cfg(not(target_arch = "wasm32"))]
mod service_waits;
#[cfg(not(target_arch = "wasm32"))]
mod sources_own;
#[path = "../common/symbology_dem.rs"]
mod symbology_dem;
mod terrain_edges;
mod tile_fetch_error;
mod tile_json_zoom;
mod transparent_export;
mod unplaced_read_coded;
#[cfg(not(target_arch = "wasm32"))]
mod web_map_page;
#[cfg(not(target_arch = "wasm32"))]
mod wfs_cut_answers;
mod zip_geotiff;
mod zm_exports;

#[test]
fn area_rules_refuse_ambiguous_geometry_during_edits() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let c = Coord::new;
    let clean = Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)]]]);
    let mut data = Dataset::new(
        "Area rules",
        GeometryType::Polygon,
        vec![Field::new("value", FieldType::Double), Field::new("measured", FieldType::Double)],
    );
    for _ in 0..2 {
        data.push(Some(clean.clone()), vec![Value::Float(1.0), Value::Float(0.0)]);
    }
    let mut session = new_session(Project::default());
    let id = session.map_mut().add_dataset(data);
    session
        .run(
            "data.attributeRule",
            &json!({"layer":"Area rules","name":"Area calculation","kind":"calculation","field":"measured","expression":"$area"}),
        )
        .unwrap();
    session
        .run(
            "data.attributeRule",
            &json!({"layer":"Area rules","name":"Area constraint","kind":"constraint","expression":"value > 0 AND $area > 0"}),
        )
        .unwrap();
    session.map_mut().layer_mut(id).unwrap().dataset.features.edit_rows(|rows| {
        rows[0].geometry = Some(Geometry::Polygon(vec![vec![vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)]]]));
    });
    session.run("edit.setValue", &json!({"layer":"Area rules","row":1,"field":"value","value":2})).unwrap();
    assert!(session.map().layer(id).unwrap().dataset.value(1, 1).as_f64().is_some_and(|area| area > 0.0));
    let negative = session.run("edit.setValue", &json!({"layer":"Area rules","row":1,"field":"value","value":-1}));
    assert!(negative.is_err_and(|error| error.to_string().contains("breaks the rule")), "the constraint must still run for clean rows");
    let result = session.run("edit.setValue", &json!({"layer":"Area rules","row":0,"field":"value","value":2}));
    assert!(result.is_err_and(|e| e.to_string().contains("Area rules") && e.to_string().contains("1 ring(s) in 1 feature(s)")));
    assert_eq!(session.map().layer(id).unwrap().dataset.value(0, 0), &Value::Float(1.0));
    assert_eq!(session.map().layer(id).unwrap().dataset.value(1, 0), &Value::Float(2.0));
}

#[test]
fn area_tabulation_omits_shapeless_features_before_checking_unused_holes() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let c = Coord::new;
    let clean = vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 1.0), c(0.0, 0.0)];
    let mut zones = Dataset::new("Zones", GeometryType::Polygon, vec![Field::new("zone", FieldType::Integer)]);
    zones.push(
        Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0); 3], vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)]]])),
        vec![Value::Int(1)],
    );
    zones.push(Some(Geometry::Polygon(vec![vec![clean.clone()]])), vec![Value::Int(2)]);
    let mut classes = Dataset::new("Classes", GeometryType::Polygon, vec![]);
    classes.push(Some(Geometry::Polygon(vec![vec![clean]])), vec![]);
    let mut session = new_session(Project::default());
    session.map_mut().add_dataset(zones);
    session.map_mut().add_dataset(classes);
    let result = session
        .run("gp.run", &json!({"tool":"tabulateIntersection","params":{"zones":"Zones","zoneFields":"zone","classes":"Classes"}}))
        .unwrap();
    assert!(result.get("table").is_some());
    assert_eq!(session.notices.iter().filter(|notice| notice.text.contains("1 zone feature has no polygon and was left out")).count(), 1);
}

#[test]
fn raster_measure_refuses_ambiguous_polar_area_instead_of_null() {
    let mut s = new_session(Project::default());
    let bad = json!([[-180, 90], [180, 90], [-90, -90], [90, -80]]);
    let error = s.run("raster.measure", &json!({"kind":"area", "points":bad})).unwrap_err().to_string();
    assert!(error.contains("area is ambiguous") && error.contains("1 ring"), "{error}");
    let distance = s.run("raster.measure", &json!({"kind":"distance", "points":bad})).unwrap();
    assert!(distance["metres"].as_f64().is_some_and(|d| d.is_finite() && d > 0.0));
    let mut closed = bad.as_array().unwrap().clone();
    closed.push(closed[0].clone());
    let perimeter = s.run("raster.measure", &json!({"kind":"distance","points":closed})).unwrap();
    assert!(perimeter["metres"].as_f64().is_some_and(|value| value.is_finite() && value > distance["metres"].as_f64().unwrap()));
    let world = s.run("raster.measure", &json!({"kind":"area", "points":[[-180,-90],[180,-90],[180,90],[-180,90]]})).unwrap();
    assert!(world["squareMetres"].as_f64().is_some_and(|area| area.is_finite() && area > 5e14));
}

#[test]
fn notices_since_survives_the_cap() {
    let mut s = new_session(Project::default());
    for i in 0..250 {
        s.notify(format!("n{i}"), false);
    }
    let mark = s.notice_mark();
    assert!(s.notices_since(mark).is_empty());
    s.notify("last", false);
    assert_eq!(s.notices_since(mark).iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["last"]);
    assert_eq!(s.notices_since(0).len(), 200);
}

#[test]
fn service_command_keeps_missing_layer_reason_and_scrubs_every_known_address() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service><Capability>
<Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><Title>Root</Title>
<Layer><Name>roads</Name><Title>Roads</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
    let mut s = new_session(Project::default());
    for suffix in ["?token=service-secret", "#service-secret", "?token=service-secret secret-tail", "#service-secret secret-tail"] {
        let url = format!("https://maps.example.com/wms{suffix}");
        let missing = format!("{url} again {url}");
        let mark = s.notice_mark();
        let error = s.run("service.add", &json!({"url": url, "type": "wms", "layer": missing, "text": WMS})).unwrap_err();
        if suffix.contains(' ') {
            // Invalid addresses are refused before capabilities are read.
            assert!(error.contains("the address has spaces in it"), "{error}");
        } else {
            assert!(error.contains("no layer '") && error.ends_with("(service.layers lists them)"), "{error}");
            assert_eq!(error.matches("maps.example.com/wms").count(), 3, "{error}");
        }
        assert!(!error.contains("service-secret") && !error.contains("secret-tail"), "{error}");
        assert_eq!(Session::redacted(&error).as_str(), error);
        assert_eq!(s.notices_since(mark).iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), [error.as_str()]);
        assert!(s.diagnostics.records().iter().any(|r| r.source == "service.add" && r.message == error));
    }
    let report = s.diagnostics.report(rustgis_data::diagnostics::Filter::All);
    assert!(!report.contains("service-secret") && !report.contains("secret-tail"), "{report}");
}

#[test]
fn diagnostics_capture_notices_without_an_open_pane_or_project_persistence() {
    use rustgis_data::diagnostics::{Filter, MAX_DETAILS_BYTES, MAX_MESSAGE_BYTES, Severity};
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.notify("diagnostics-session-only information", false);
    s.warn("diagnostics-session-only warning");
    s.notify("diagnostics-session-only error Authorization: Bearer never-retain-this", true);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 3);
    assert!(!notices[0].error && !notices[1].error && notices[2].error);
    assert!(!notices[2].text.contains("never-retain-this"));
    let records: Vec<_> = s.diagnostics.records().into_iter().filter(|r| r.message.starts_with("diagnostics-session-only")).collect();
    assert_eq!(records.iter().map(|r| r.severity).collect::<Vec<_>>(), [Severity::Info, Severity::Warning, Severity::Error]);
    assert!(records.iter().all(|r| r.source == "Application" && r.timestamp_ms > 0));
    assert!(!s.diagnostics.report(Filter::All).contains("never-retain-this"));
    // A project's saved text holds none of the history (the docs promise it).
    let saved = serde_json::to_string(&s.project).unwrap();
    assert!(!saved.contains("diagnostics-session-only"));
    s.notify("界".repeat(3000), false);
    // The notice keeps its words to redaction's own bound (8 KiB, an ellipsis at the cut), not
    // the record's 2 KiB; only the history's record copy takes the message bound.
    let notice = &s.notices.last().unwrap().text;
    assert!(notice.len() <= MAX_DETAILS_BYTES && notice.ends_with('…'), "{}", notice.len());
    let last = s.diagnostics.records();
    let record = last.last().unwrap();
    assert!(record.message.len() <= MAX_MESSAGE_BYTES && record.message.ends_with('…'), "{}", record.message.len());
    s.run("project.new", &json!({})).unwrap();
    let records = s.diagnostics.records();
    assert!(records.iter().any(|r| r.message == "diagnostics-session-only information"));
    assert!(records.iter().any(|r| r.message == "diagnostics-session-only warning"));
}

#[test]
fn exporting_features_refuses_to_replace_an_existing_geopackage() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-gpkg-preserve-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("county.gpkg");
    let mut s = world();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": path})).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE zoning (name TEXT);
         INSERT INTO zoning VALUES ('residential');
         INSERT INTO gpkg_contents (table_name, data_type, identifier) VALUES ('zoning', 'attributes', 'zoning');",
    )
    .unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();
    let error = s.run("share.exportLayer", &json!({"layer": "Countries", "path": path})).unwrap_err();
    assert!(error.to_string().contains("Choose a new filename"), "{error}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

/// `geoparquet` writes GeoParquet 2.0, which reads back as the layer, without the bbox column
/// unless `covering` keeps it; a layer read in place, or through a query reading `@row_number`, keeps
/// its order, which the export says unless `spatialOrder` is off; a layer without geometry says the
/// options don't apply; they are refused for another format, and a version not written.
#[test]
fn a_layer_exports_as_geoparquet_2() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-geoparquet2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    /// Removes the folder, however the test ends.
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    let mut s = world();
    let count = s.map().layers.iter().find(|l| l.name == "Cities").unwrap().dataset.features.len();
    for (name, covering) in [("plain.parquet", None), ("covered.parquet", Some(true))] {
        let path = dir.join(name);
        let mut p = json!({"layer": "Cities", "path": path, "geoparquet": "2.0"});
        if let Some(c) = covering {
            p["covering"] = json!(c);
        }
        s.run("share.exportLayer", &p).unwrap();
        let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        assert!(text.contains(r#""version":"2.0.0""#), "{name}");
        assert_eq!(text.contains(r#""covering""#), covering == Some(true), "{name}");
        use rustgis_engine::data::source::FeatureSource;
        let back = rustgis_engine::data::source::parquet::ParquetSource::open_path(&path, name).unwrap();
        assert_eq!(back.info().count, Some(count as u64), "{name}");
        assert!(back.info().notes.is_empty(), "{name}: {:?}", back.info().notes);
    }
    // A layer read in place is written in the order it is read, which the export says.
    s.run("layer.addData", &json!({"path": dir.join("plain.parquet"), "stream": true})).unwrap();
    let streamed = s.map().layer(s.active_layer.unwrap()).unwrap();
    assert!(streamed.is_streamed());
    let streamed = streamed.name.clone();
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().filter(|n| n.text.contains("not reordered by location")).count();
    for (order, expected) in [(None, 1), (Some(false), 0)] {
        let mut p = json!({"layer": streamed, "path": dir.join("streamed.parquet"), "geoparquet": "2.0"});
        if let Some(o) = order {
            p["spatialOrder"] = json!(o);
        }
        let mark = s.notice_mark();
        s.run("share.exportLayer", &p).unwrap();
        assert_eq!(said(&s, mark), expected, "{order:?}: {:?}", s.notices_since(mark));
        std::fs::remove_file(dir.join("streamed.parquet")).unwrap();
    }
    // A definition query that reads `@row_number` keeps the layer's order, which the export says.
    s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "@row_number <= 5"})).unwrap();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": dir.join("numbered.parquet"), "geoparquet": "2.0"})).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));
    s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": ""})).unwrap();
    // A layer without geometry is written as plain Parquet, which says the options don't apply.
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    let mut table = Dataset::new("no places", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
    table.push(None, vec![rustgis_data::Value::Int(1)]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, table);
    for (name, key, expected) in [
        ("table2.parquet", Some(("geoparquet", json!("2.0"))), 1),
        ("table3.parquet", Some(("spatialOrder", json!(true))), 1),
        ("table11.parquet", Some(("geoparquet", json!("1.1"))), 1),
        ("table.parquet", None, 0),
    ] {
        let mut p = json!({"layer": "no places", "path": dir.join(name)});
        if let Some((k, v)) = key {
            p[k] = v;
        }
        let mark = s.notice_mark();
        s.run("share.exportLayer", &p).unwrap();
        let plain = s.notices_since(mark).iter().filter(|n| n.text.contains("written as plain Parquet")).count();
        assert_eq!(plain, expected, "{name}: {:?}", s.notices_since(mark));
    }
    // A standalone table is written as plain Parquet, so its export refuses the options.
    let mut totals = Dataset::new("totals", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
    totals.push(None, vec![rustgis_data::Value::Int(1)]);
    s.project.add_table(totals);
    let e = s.run("share.exportTable", &json!({"table": "totals", "path": dir.join("totals.parquet"), "geoparquet": "2.0"})).unwrap_err();
    assert!(e.to_string().contains("a table is written as plain Parquet"), "{e}");
    // Nor has it a selection to write alone: refused, not written whole.
    let e = s.run("share.exportTable", &json!({"table": "totals", "path": dir.join("totals.csv"), "selectedOnly": true})).unwrap_err();
    assert!(e.to_string().contains("selectedOnly is for a layer's export"), "{e}");
    let mut refused = |p: Value| s.run("share.exportLayer", &p).unwrap_err().to_string();
    let geojson = dir.join("cities.geojson");
    assert!(refused(json!({"layer": "Cities", "path": geojson, "geoparquet": "2.0"})).contains("for a GeoParquet"));
    assert!(refused(json!({"layer": "Cities", "path": geojson, "covering": false})).contains("for a GeoParquet"));
    assert!(refused(json!({"layer": "Cities", "path": geojson, "spatialOrder": true})).contains("for a GeoParquet"));
    let parquet = dir.join("cities.parquet");
    assert!(refused(json!({"layer": "Cities", "path": parquet, "geoparquet": "3.0"})).contains("unknown geoparquet '3.0'"));
    assert!(refused(json!({"layer": "Cities", "path": parquet, "covering": "yes"})).contains("covering must be true or false"));
    assert!(!parquet.exists());
}

/// A new GeoPackage whose asked-for table name is reserved says what the table is called
/// instead; one written under the name asked for says nothing of it.
#[test]
fn a_new_geopackage_says_when_its_table_name_was_changed() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-gpkg-rename-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().filter(|n| n.text.contains("instead of")).count();
    let mark = s.notice_mark();
    let path = dir.join("reserved.gpkg");
    let out = s.run("share.exportLayer", &json!({"layer": "Cities", "path": path, "tableName": "gpkg_cities"})).unwrap();
    assert_eq!(out["table"].as_str(), Some("layer_gpkg_cities"), "{out}");
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));
    let both = |s: &Session, mark: u64| {
        s.notices_since(mark).iter().any(|n| n.text.contains("wrote the table layer_gpkg_cities instead of 'gpkg_cities'"))
    };
    assert!(both(&s, mark), "{:?}", s.notices_since(mark));
    // The default name, the layer's, is said the same way when it is changed.
    s.run("layer.rename", &json!({"layer": "Cities", "name": "gpkg_cities"})).unwrap();
    let mark = s.notice_mark();
    let path = dir.join("default.gpkg");
    let out = s.run("share.exportLayer", &json!({"layer": "gpkg_cities", "path": path})).unwrap();
    assert_eq!(out["table"].as_str(), Some("layer_gpkg_cities"), "{out}");
    assert!(both(&s, mark), "{:?}", s.notices_since(mark));
    s.run("layer.rename", &json!({"layer": "gpkg_cities", "name": "Cities"})).unwrap();
    // A control character in the name asked for is dropped, and shown escaped in the notice.
    let mark = s.notice_mark();
    let path = dir.join("control.gpkg");
    let out = s.run("share.exportLayer", &json!({"layer": "Cities", "path": path, "tableName": "road\nnetwork"})).unwrap();
    assert_eq!(out["table"].as_str(), Some("roadnetwork"), "{out}");
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("instead of 'road\\nnetwork'")), "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    let path = dir.join("plain.gpkg");
    let out = s.run("share.exportLayer", &json!({"layer": "Cities", "path": path, "tableName": "towns"})).unwrap();
    assert_eq!(out["table"].as_str(), Some("towns"), "{out}");
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));
    drop(s);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Export Features adds a layer to an existing GeoPackage as one more table, or replaces one of
/// its tables, saying which; a layer read in place from that GeoPackage can go back into it (its
/// filtered copy as another table). `mode` and `tableName` are for GeoPackages only.
#[test]
fn exporting_features_adds_or_replaces_a_table_in_an_existing_geopackage() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-gpkg-add-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("county.gpkg");
    let mut s = world();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": path})).unwrap();
    let mark = s.notice_mark();
    let out = s.run("share.exportLayer", &json!({"layer": "Countries", "path": path, "mode": "addTable"})).unwrap();
    assert_eq!((out["table"].as_str(), out["replaced"].as_bool()), (Some("Countries"), Some(false)));
    let texts: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(texts.iter().any(|t| t.ends_with("added the table Countries")), "{texts:?}");
    let tables = rustgis_data::source::layers(&path).unwrap();
    assert_eq!(tables, ["Cities", "Countries"]);
    // Taken: refused, unless replacing.
    let e = s.run("share.exportLayer", &json!({"layer": "Cities", "path": path, "mode": "addTable"})).unwrap_err();
    assert!(e.to_string().contains("already has a table Cities"), "{e}");
    let cities = s.map().layer_by_name("Cities").map(|l| l.dataset.features.len()).unwrap();
    let mark = s.notice_mark();
    let out =
        s.run("share.exportLayer", &json!({"layer": "Countries", "path": path, "mode": "replaceTable", "tableName": "Cities"})).unwrap();
    assert_eq!(out["replaced"].as_bool(), Some(true));
    // The old table had nothing the new one is made without, so replacing it is no loss.
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect();
    assert!(said.iter().any(|(loss, t)| loss.is_none() && t.ends_with("replaced its table Cities")), "{said:?}");
    let detail = Some(rustgis_data::loss::LossCode::DroppedTableDetail);
    assert!(said.iter().all(|(loss, _)| *loss != detail), "{said:?}");
    let countries = s.map().layer_by_name("Countries").map(|l| l.dataset.features.len()).unwrap();
    let count = |t: &str| rustgis_data::source::open_path(&path, Some(t)).unwrap().info().count;
    assert_eq!(count("Cities"), Some(countries as u64));
    assert_ne!(cities, countries);
    // Read in place from the GeoPackage, then exported back into it.
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "Countries", "stream": true, "name": "InPlace"})).unwrap();
    s.run("share.exportLayer", &json!({"layer": "InPlace", "path": path, "mode": "addTable", "tableName": "copy"})).unwrap();
    assert_eq!(count("copy"), Some(countries as u64));
    // Replacing the table a layer reads in place makes it read the new table, and says so.
    let kind =
        |s: &Session| s.map().layer_by_name("InPlace").and_then(|l| l.source.as_ref()).and_then(|src| src.info()).map(|i| i.geometry_type);
    s.map_mut().layers.iter_mut().for_each(|l| {
        l.sync_source(&rustgis_geom::Extent::new(-20.0, -20.0, 20.0, 20.0), true);
    });
    assert_eq!(kind(&s), Some(rustgis_data::GeometryType::Polygon));
    let in_place = s.map_mut().layers.iter_mut().find(|layer| layer.name == "InPlace").unwrap();
    let moved = rustgis_map::symbology::MovedLabel { id: in_place.dataset.features.row(0).unwrap().id(), at: [4.0, 5.0], line: None };
    in_place.labels.default.moved.push(moved);
    let mut class = in_place.labels.default.clone();
    class.name = "Subset".into();
    in_place.labels.classes.push(class);
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": path, "mode": "replaceTable", "tableName": "Countries"})).unwrap();
    assert_eq!(kind(&s), Some(rustgis_data::GeometryType::Point), "the new table's");
    assert!(s.map().layer_by_name("InPlace").unwrap().labels.in_order().all(|class| class.moved.is_empty()));
    assert_eq!(
        s.notices_since(mark)
            .iter()
            .filter(|note| note.text == "InPlace: 2 saved label move(s) reset: replacement data may reuse feature ids")
            .count(),
        1,
        "the replacement command says the reset without requiring a render frame"
    );
    let read = s.map().layer_by_name("InPlace").map(|l| l.load_all().map(|ds| ds.features.len()));
    assert_eq!(read, Some(Ok(cities)), "its features are the new table's");
    assert!(s.notices_since(mark).iter().any(|n| n.text.ends_with("1 layer reads Countries in place, now the new table")));
    // A layer loaded for editing from a replaced table keeps its rows and edits, and is named.
    s.run("gpkg.addLayer", &json!({"path": path, "table": "Cities", "name": "Editing"})).unwrap();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "Countries", "path": path, "mode": "replaceTable", "tableName": "Cities"})).unwrap();
    assert!(
        s.notices_since(mark)
            .iter()
            .any(|n| n.text.contains("1 layer loaded for editing from Cities still shows") && n.text.ends_with(": Editing")),
        "{:?}",
        s.notices_since(mark)
    );
    // A standalone table goes in as an attribute table.
    s.run("layer.addDataText", &json!({"fileName": "owners.csv", "text": "name,n\nShelby,1\n"})).unwrap();
    let table = s.project.tables.last().map(|t| t.id).unwrap();
    let out = s.run("share.exportTable", &json!({"table": table, "path": path, "mode": "addTable"})).unwrap();
    assert_eq!(out["table"].as_str(), Some("owners"));
    let c = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        c.query_row("SELECT data_type FROM gpkg_contents WHERE table_name = 'owners'", [], |r| r.get::<_, String>(0)).unwrap(),
        "attributes"
    );
    drop(c);
    // Other formats take neither; a mode not known is refused.
    let geojson = dir.join("x.geojson");
    for p in [json!({"mode": "addTable"}), json!({"tableName": "x"})] {
        let mut p = p;
        p["path"] = json!(geojson);
        assert!(s.run("share.exportLayer", &p).unwrap_err().to_string().contains("GeoPackage"), "{p}");
    }
    assert!(s.run("share.exportLayer", &json!({"path": path, "mode": "append"})).is_err());
    // Not strings: refused, not taken for the default.
    for p in [json!({"mode": 1}), json!({"mode": "addTable", "tableName": ["x"]})] {
        let mut p = p;
        p["path"] = json!(path);
        assert!(s.run("share.exportLayer", &p).unwrap_err().to_string().contains("must be a string"), "{p}");
    }
    assert!(!geojson.exists());
    // The layer read in place holds the file open, which Windows won't remove.
    drop(s);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rounded_raster_values_are_said_on_import_and_export() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-rounded-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let grid = |name: &str, values: &str| {
        let path = dir.join(name);
        std::fs::write(&path, format!("ncols 2\nnrows 2\nxllcorner 10\nyllcorner 40\ncellsize 1\n{values}")).unwrap();
        path
    };
    let mut s = new_session(Project::default());
    for (path, rounded) in
        [(grid("ids.asc", "16777217 100000001\n1234567.891 7"), true), (grid("clean.asc", "16777216 12.3\n123.4567 7"), false)]
    {
        let mark = s.notice_mark();
        let id = s.run("layer.addData", &json!({"path": path})).unwrap()["layer"].as_u64().unwrap();
        let said = |s: &Session, mark, text: &str| s.notices_since(mark).iter().any(|n| n.text.contains(text));
        assert_eq!(said(&s, mark, "3 values were rounded as the file was read"), rounded, "{:?}", s.notices_since(mark));
        let mark = s.notice_mark();
        let out = dir.join(format!("out-{id}.tif"));
        s.run("share.exportRaster", &json!({"layer": id, "path": out})).unwrap();
        assert_eq!(said(&s, mark, "3 values in it were rounded to 32-bit floats"), rounded, "{:?}", s.notices_since(mark));
        // The exported file holds the values as they were held: 16777217 is 16777216.
        assert_eq!(rustgis_data::raster::read_path(&out).unwrap().value(0, 0, 0), Some(16_777_216.0));
        // A fresh candidate discloses the new file's losses, not the previous pixels' report.
        let values = if rounded { "9 2\n3 4" } else { "16777217 100000001\n1234567.891 7" };
        std::fs::write(&path, format!("ncols 2\nnrows 2\nxllcorner 10\nyllcorner 40\ncellsize 1\n{values}")).unwrap();
        let mark = s.notice_mark();
        s.run("layer.reloadData", &json!({"layer": id})).unwrap();
        assert_eq!(said(&s, mark, "3 values were rounded as the file was read"), !rounded, "{:?}", s.notices_since(mark));
        let pixel = s.map().layer(id as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().value(0, 0, 0);
        assert_eq!(pixel, Some(if rounded { 9.0 } else { 16_777_216.0 }));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Downloads and files made by mosaic/warp report the rounded values they actually write.
#[test]
fn raster_download_mosaic_and_warp_report_export_losses() {
    let dir = std::env::temp_dir().join(format!("rustgis-raster-export-notes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, values, rounded) in [("rounded", "16777217 100000001\n1234567.891 7", true), ("clean", "1 2\n3 4", false)] {
        let mut s = new_session(Project::default());
        let path = dir.join(format!("{name}.asc"));
        std::fs::write(&path, format!("ncols 2\nnrows 2\nxllcorner 10\nyllcorner 40\ncellsize 1\n{values}")).unwrap();
        let id = s.run("layer.addData", &json!({"path": path, "name": name})).unwrap()["layer"].as_u64().unwrap();
        for cog in [false, true] {
            let mark = s.notice_mark();
            let (_, bytes) = rustgis_engine::cmd::raster::geotiff_bytes(&mut s, &json!({"layer": id, "cog": cog})).unwrap();
            assert_eq!(rustgis_data::raster::read_bytes("download.tif", &bytes).unwrap().width, 2);
            let notes = s.notices_since(mark);
            assert_eq!(
                notes.iter().filter(|n| n.text.contains("3 values in it were rounded to 32-bit floats")).count(),
                usize::from(rounded),
                "download, cog={cog}: {notes:?}"
            );
        }
        let points = [[0, 0, 10, 42], [2, 0, 12, 42], [0, 2, 10, 40]];
        for (command, mut params) in [
            ("raster.mosaic", json!({"inputs": [name, name], "name": "mosaic"})),
            ("raster.georeference", json!({"layer": name, "transform": "affine", "points": points, "name": "warped"})),
        ] {
            let output = dir.join(format!("{name}-{command}.tif"));
            params["path"] = json!(output);
            let mark = s.notice_mark();
            s.run(command, &params).unwrap();
            assert!(rustgis_data::raster::read_path(&output).is_ok());
            let notes = s.notices_since(mark);
            assert_eq!(
                notes.iter().filter(|n| n.text.contains("some values in it may have been rounded to 32-bit floats")).count(),
                usize::from(rounded),
                "{command}: {notes:?}"
            );
            assert!(!notes.iter().any(|n| n.text.contains("3 values in it")), "{command}: {notes:?}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Given both an extent and a cellSize, Project Raster takes the grid as given: a source whose
/// footprint can't be placed whole in the output's system (the whole world in the south polar
/// stereographic one, which can't hold the North Pole) is projected onto it, where without them it
/// is refused for want of a footprint.
#[test]
fn raster_project_takes_a_given_grid_without_the_sources_footprint() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let mut s = new_session(Project::default());
    let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new("World", 36, 18, vec![vec![1.0; 36 * 18]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let bytes = rustgis_data::raster::geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "World", rustgis_map::RasterLayer::from_bytes(r, "World.tif".to_string(), bytes))
        .unwrap();
    let e = s.run("raster.project", &json!({"layer": "World", "crs": 3031})).unwrap_err();
    assert!(e.contains("can't be placed in"), "{e}");
    let v = s.run("raster.project", &json!({"layer": "World", "crs": 3031, "extent": [-180, -90, 180, -60], "cellSize": 500_000})).unwrap();
    assert!(v["width"].as_u64().is_some_and(|w| w > 0), "{v}");
    // An extent layer read in place (only the part in view) is refused, as for Polygons to Raster.
    let mut part = Dataset::new("part", GeometryType::Polygon, vec![]);
    part.push(
        Some(Geometry::Polygon(vec![vec![vec![
            Coord::new(0.0, -80.0),
            Coord::new(10.0, -80.0),
            Coord::new(10.0, -70.0),
            Coord::new(0.0, -80.0),
        ]]])),
        vec![],
    );
    part.windowed = true;
    rustgis_engine::cmd::layer::add_dataset(&mut s, part);
    let e = s.run("raster.project", &json!({"layer": "World", "crs": 3031, "extent": "part", "cellSize": 500_000})).unwrap_err();
    assert!(e.contains("part: load all its features first"), "{e}");
    // The whole world reaches every cell of the grid, as projected: each takes its value.
    let id = v["layer"].as_u64().unwrap() as u32;
    let out = s.map().layer(id).and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture").cloned()).unwrap();
    assert_eq!(out.crs, rustgis_data::raster::Crs::from_epsg(3031).unwrap());
    assert!(out.bands[0].data.iter().all(|c| *c == 1.0), "{:?}", &out.bands[0].data[..8]);
}

#[test]
fn raster_export_review_tool_notice_preserves_path_and_band_guidance() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let dir = std::env::temp_dir().join(format!("rustgis-mosaic-band-guidance-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let filename = if cfg!(target_os = "windows") { "mosaic.tif" } else { "give \"band\" for another.tif" };
    let path = dir.join(filename);
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new(
        "Multi",
        2,
        2,
        vec![vec![1.0, 2.0, 3.0, 4.0], vec![5.0, 6.0, 7.0, 8.0]],
        gt,
        Crs::LonLat,
        None,
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let bytes = geotiff::write(&r, 0).unwrap();
    let mut s = new_session(Project::default());
    rustgis_engine::cmd::raster::add_raster(&mut s, "Multi", rustgis_map::RasterLayer::from_bytes(r, "multi.tif", bytes)).unwrap();
    let mark = s.notice_mark();
    s.run("raster.mosaic", &json!({"inputs":["Multi","Multi"],"name":"Mosaic","path":path})).unwrap();
    assert!(path.is_file());
    let notes = s.notices_since(mark);
    let note = &notes.iter().find(|n| n.text.starts_with("Exported ")).unwrap().text;
    assert!(note.starts_with(&format!("Exported {}", path.display())), "{note}");
    assert!(note.contains("1 of its 2 bands written"), "{note}");
    let instruction = "export the resulting layer with share.exportRaster and give \"band\" for another, or \"all\"";
    assert_eq!(note.matches(instruction).count(), 1, "{note}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A raster clipped, resampled, mosaicked, warped or pixel-edited from one with values rounded when it
/// was read keeps a mark
/// of them, with no count (it holds an unknown share), and its export says so; one made from a
/// clean raster says nothing of rounding (#1614).
#[test]
fn rasters_made_from_rounded_ones_keep_the_rounded_note() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-rounded-part-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    const SOME: &str = "some values in it may have been rounded to 32-bit floats";
    let raster =
        |s: &Session, name: &str| s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
    let mut s = new_session(Project::default());
    for (file, values, rounded) in
        [("ids.asc", "16777217 100000001\n1234567.891 7", true), ("clean.asc", "16777216 12.3\n123.4567 7", false)]
    {
        let path = dir.join(file);
        std::fs::write(&path, format!("ncols 2\nnrows 2\nxllcorner 10\nyllcorner 40\ncellsize 1\n{values}")).unwrap();
        let id = s.run("layer.addData", &json!({"path": path})).unwrap()["layer"].as_u64().unwrap();
        let name = s.map().layer(id as u32).unwrap().name.clone();
        let clip = format!("{name}_part");
        s.run("raster.process", &json!({"layer": name, "operation": "clip", "extent": [10.2, 41.2, 10.8, 41.8], "name": clip})).unwrap();
        let clipped = raster(&s, &clip);
        assert_eq!((clipped.width, clipped.height, clipped.rounded.is_empty()), (1, 1, true), "{file}");
        assert_eq!(clipped.rounded_some, if rounded { vec![true] } else { vec![] }, "{file}");
        let (half, joined) = (format!("{name}_half"), format!("{name}_joined"));
        s.run("raster.process", &json!({"layer": name, "operation": "resample", "factor": 2, "name": half})).unwrap();
        s.run("raster.mosaic", &json!({"inputs": [clip, name], "name": joined})).unwrap();
        let warped = format!("{name}_warped");
        let points = [[0, 0, 10, 42], [2, 0, 12, 42], [0, 2, 10, 40]];
        let fit = json!({"layer": name, "transform": "affine", "crs": 4326, "pointsCrs": 4326, "points": points, "name": warped});
        s.run("raster.georeference", &fit).unwrap();
        let projected = format!("{name}_projected");
        let projected_file = format!("{name}_projected_file");
        for (output, file) in [(&projected, false), (&projected_file, true)] {
            let mut p = json!({"layer":name, "crs":4326, "extent":[10,40,12,42], "cellSize":0.5, "name":output});
            if file {
                p["path"] = json!(dir.join(format!("{output}.tif")));
            }
            let mark = s.notice_mark();
            s.run("raster.project", &p).unwrap();
            assert_eq!(
                s.notices_since(mark).iter().any(|n| n.text.contains(SOME)),
                file && rounded,
                "{output}: {:?}",
                s.notices_since(mark)
            );
        }
        s.run(
            "raster.editPixels",
            &json!({"layer": name, "polygon": [[10.1, 40.1], [10.9, 40.1], [10.9, 40.9], [10.1, 40.9]], "value": 1}),
        )
        .unwrap();
        for layer in
            [clip.as_str(), half.as_str(), joined.as_str(), warped.as_str(), projected.as_str(), projected_file.as_str(), name.as_str()]
        {
            let mark = s.notice_mark();
            s.run("share.exportRaster", &json!({"layer": layer, "path": dir.join(format!("{layer}_export.tif"))})).unwrap();
            let notes = s.notices_since(mark);
            assert_eq!(notes.iter().any(|n| n.text.contains(SOME)), rounded, "{layer}: {notes:?}");
            // No count is given: the whole file's would be wrong for a part of it.
            assert!(!notes.iter().any(|n| n.text.contains("3 values in it")), "{layer}: {notes:?}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A resample's factor is a whole number from 2 to 64: one given outside that, or with a fraction,
/// or not a number, is refused and makes no layer, not resampled by 2 or 64 without a word
/// (#4238). An omitted or null factor is 2; a whole number as a float or as text is taken.
#[test]
fn a_resample_factor_that_is_not_a_whole_number_from_2_to_64_is_refused() {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_000_000.0, pixel_width: 1.0, pixel_height: -1.0 };
    let cells = vec![(0..10_000).map(|i| i as f32).collect()];
    let r = Raster::new("grid", 100, 100, cells, gt, Crs::from_epsg(32633).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "grid.tif", "data": data})).unwrap();
    let layers = s.map().layers.len();
    let e = s.run("raster.process", &json!({"layer": "grid", "operation": "resample", "factor": 1.25})).unwrap_err();
    assert_eq!(e, "factor 1.25: resample takes a whole number from 2 to 64; for another cell size use raster.project with cellSize");
    let refused = [json!(1.25), json!(2.5), json!(1), json!(0.5), json!(-3), json!(0), json!(65), json!(100), json!(1e20)];
    let not_numbers = [json!("abc"), json!("2.5"), json!(""), json!("inf"), json!("NaN"), json!(true), json!([4]), json!({"k": 4})];
    for factor in refused.into_iter().chain(not_numbers) {
        let e = s.run("raster.process", &json!({"layer": "grid", "operation": "resample", "factor": factor})).unwrap_err();
        let want =
            format!("factor {factor}: resample takes a whole number from 2 to 64; for another cell size use raster.project with cellSize");
        assert_eq!(e, want);
        assert_eq!(s.map().layers.len(), layers, "factor {factor}: no layer made");
    }
    let size = |s: &Session, name: &str| {
        let r = s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
        (r.width, r.height, r.transform.pixel_width)
    };
    let taken = [
        (None, (50, 50, 2.0)),
        (Some(Value::Null), (50, 50, 2.0)),
        (Some(json!(2)), (50, 50, 2.0)),
        (Some(json!(3.0)), (33, 33, 3.0)),
        (Some(json!(" 3 ")), (33, 33, 3.0)),
        (Some(json!(64)), (1, 1, 64.0)),
    ];
    for (i, (factor, want)) in taken.into_iter().enumerate() {
        let name = format!("r{i}");
        let mut p = json!({"layer": "grid", "operation": "resample", "name": name});
        if let Some(f) = &factor {
            p["factor"] = f.clone();
        }
        s.run("raster.process", &p).unwrap_or_else(|e| panic!("factor {factor:?}: {e}"));
        assert_eq!(size(&s, &name), want, "factor {factor:?}");
    }
}

/// A raster derived from a multiband grey one (resampled, clipped, pixel-edited) keeps every band
/// in the project: saved and reopened, its bands are as they were.
#[test]
fn derived_multiband_rasters_keep_every_band_in_the_project() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let dir = std::env::temp_dir().join(format!("rustgis-engine-derived-bands-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 0.5, pixel_height: -0.5 };
    let bands = vec![(0..16).map(|i| i as f32).collect(), (0..16).map(|i| 100.0 + i as f32).collect()];
    let r = Raster::new("two", 4, 4, bands, gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let path = dir.join("two.tif");
    std::fs::write(&path, geotiff::write_all(&r).unwrap()).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    s.run("raster.process", &json!({"layer": "two", "operation": "resample", "factor": 2, "name": "half"})).unwrap();
    s.run("raster.process", &json!({"layer": "two", "operation": "clip", "extent": [10.0, 40.0, 11.0, 41.0], "name": "part"})).unwrap();
    s.run("raster.editPixels", &json!({"layer": "two", "polygon": [[10.1, 41.6], [10.4, 41.6], [10.4, 41.9], [10.1, 41.9]], "value": 1}))
        .unwrap();
    let bands = |s: &Session, name: &str| {
        let r = s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
        r.bands.iter().map(|b| b.data.iter().map(|v| v.to_bits()).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    let before: Vec<_> = ["half", "part", "two"].iter().map(|name| bands(&s, name)).collect();
    assert!(before.iter().all(|b| b.len() == 2));
    // Each derived band comes from its own source band: the first's values are under 16, the
    // second's 100 or more (NaN where a cell has none).
    for (name, bands) in ["half", "part"].iter().zip(&before) {
        let values = |b: usize| bands[b].iter().map(|v| f32::from_bits(*v)).filter(|v| v.is_finite()).collect::<Vec<_>>();
        assert!(!values(1).is_empty() && values(0).iter().all(|v| *v < 16.0) && values(1).iter().all(|v| *v >= 100.0), "{name}");
        // Clipping and resampling are linear, so each derived cell keeps band 2 = band 1 + 100.
        let (first, second) = (&bands[0], &bands[1]);
        assert!(
            first.iter().zip(second).all(|(a, b)| {
                let (a, b) = (f32::from_bits(*a), f32::from_bits(*b));
                (a.is_nan() && b.is_nan()) || (b - a - 100.0).abs() < 1e-3
            }),
            "{name}"
        );
    }
    // The edit set its pixel (the top-left one) in both bands and left the next one alone.
    let pixel = |band: usize, i: usize| before[2][band][i];
    assert_eq!([pixel(0, 0), pixel(1, 0), pixel(1, 1)], [1.0f32, 1.0, 101.0].map(f32::to_bits));
    let proj = dir.join("bands.rgis");
    s.run("project.saveAs", &json!({"path": proj})).unwrap();
    s.run("project.open", &json!({"path": proj})).unwrap();
    for (name, before) in ["half", "part", "two"].iter().zip(before) {
        assert_eq!(bands(&s, name), before, "{name}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Equidistant Cylindrical typed as WKT, on a layer's inputs (Define Projection, a CSV's `crs`,
/// an export), says which formula it is read with, once; typed by its EPSG code it says nothing.
#[test]
fn projection_review_typed_layer_inputs_report_the_formula_choice() {
    let wkt = include_str!("../../../data/src/raster/wkt2_corpus.tsv")
        .lines()
        .find(|row| row.starts_with("EPSG:4087\t"))
        .unwrap()
        .split('\t')
        .nth(5)
        .unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-typed-eqc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (definition, expected) in [(wkt, 1), ("EPSG:4087", 0)] {
        for mode in ["define", "csv", "export"] {
            let mut session = world();
            let mark = session.notice_mark();
            match mode {
                "define" => {
                    session.run("layer.defineProjection", &json!({"layer":"Cities","crs":definition})).unwrap();
                }
                "csv" => {
                    let path = dir.join("point.csv");
                    std::fs::write(&path, "e,n\n0,4984944.377977743\n").unwrap();
                    let result = session.run("layer.addData", &json!({"path":path,"x":"e","y":"n","crs":definition})).unwrap();
                    let layer = session.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
                    let lonlat = layer.dataset.in_lonlat().unwrap();
                    assert!((lonlat.features[0].geometry.as_ref().unwrap().label_point().unwrap().y - 45.0).abs() < 1e-9);
                }
                _ => {
                    session
                        .run(
                            "share.exportLayer",
                            &json!({"layer":"Cities","path":dir.join(format!("export-{expected}.shp")),"crs":definition}),
                        )
                        .unwrap();
                }
            }
            assert_eq!(
                session.notices_since(mark).iter().filter(|notice| notice.text.contains("EPSG method 1028")).count(),
                expected,
                "{mode}: {:?}",
                session.notices_since(mark)
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A grid typed WKT gives (UTM zone 17N on NAD 27, bound to WGS 84 by the NTv2 grid `conus`, as
/// PROJ 9.8.1 writes it) isn't applied, which a CSV's `crs`, Define Projection and an export's
/// `crs` each say; a code (EPSG:32617) says nothing of it (#1678).
#[test]
fn a_typed_crs_says_its_grid_isnt_applied() {
    let bound = r#"BOUNDCRS[SOURCECRS[PROJCRS["unknown",BASEGEOGCRS["unknown",DATUM["North American Datum 1927",ELLIPSOID["Clarke 1866",6378206.4,294.978698213898,LENGTHUNIT["metre",1]],ID["EPSG",6267]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8901]]],CONVERSION["UTM zone 17N",METHOD["Transverse Mercator",ID["EPSG",9807]],PARAMETER["Latitude of natural origin",0,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8801]],PARAMETER["Longitude of natural origin",-81,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8802]],PARAMETER["Scale factor at natural origin",0.9996,SCALEUNIT["unity",1],ID["EPSG",8805]],PARAMETER["False easting",500000,LENGTHUNIT["metre",1],ID["EPSG",8806]],PARAMETER["False northing",0,LENGTHUNIT["metre",1],ID["EPSG",8807]],ID["EPSG",16017]],CS[Cartesian,2],AXIS["(E)",east,ORDER[1],LENGTHUNIT["metre",1,ID["EPSG",9001]]],AXIS["(N)",north,ORDER[2],LENGTHUNIT["metre",1,ID["EPSG",9001]]]]],TARGETCRS[GEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],CS[ellipsoidal,2],AXIS["latitude",north,ORDER[1],ANGLEUNIT["degree",0.0174532925199433]],AXIS["longitude",east,ORDER[2],ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG",4326]]],ABRIDGEDTRANSFORMATION["unknown to WGS84",METHOD["NTv2",ID["EPSG",9615]],PARAMETERFILE["Latitude and longitude difference file","conus",ID["EPSG",8656]]]]"#;
    let said =
        "crs: the definition's NTv2 transformation to WGS 84 (conus) isn't applied, so positions may be off by as much as that shift";
    let dir = std::env::temp_dir().join(format!("rustgis-typed-grid-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv = dir.join("point.csv");
    std::fs::write(&csv, "e,n\n500000,4800000\n").unwrap();
    for (definition, expected) in [(bound, 1), ("EPSG:32617", 0)] {
        let mut s = new_session(Project::default());
        // The notice, and every notice of a transformation not applied or missing: only it, or none.
        let count = |s: &Session, mark| {
            let notices = s.notices_since(mark);
            let of = |text: &str| notices.iter().filter(|n| n.text.contains(text)).count();
            let shifts = notices.iter().filter(|n| n.text.contains("isn't applied") || n.text.contains("has no transformation")).count();
            (of(said), shifts)
        };
        let mark = s.notice_mark();
        let added = s.run("layer.addData", &json!({"path": csv, "x": "e", "y": "n", "crs": definition})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        // On UTM zone 17N's central meridian, 81°W.
        let at = s.map().layer(id).unwrap().dataset.in_lonlat().unwrap().features[0].geometry.as_ref().unwrap().label_point().unwrap();
        assert!((at.x + 81.0).abs() < 1e-3, "{at:?}");
        assert_eq!(count(&s, mark), (expected, expected), "csv {definition}: {:?}", s.notices_since(mark));
        let mark = s.notice_mark();
        s.run("layer.defineProjection", &json!({"layer": id, "crs": definition})).unwrap();
        assert_eq!(count(&s, mark), (expected, expected), "define {definition}: {:?}", s.notices_since(mark));
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": dir.join(format!("out-{expected}.shp")), "crs": definition})).unwrap();
        assert_eq!(count(&s, mark), (expected, expected), "export {definition}: {:?}", s.notices_since(mark));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn projection_review_layout_grid_reports_the_formula_choice() {
    let wkt = include_str!("../../../data/src/raster/wkt2_corpus.tsv")
        .lines()
        .find(|row| row.starts_with("EPSG:4087\t"))
        .unwrap()
        .split('\t')
        .nth(5)
        .unwrap();
    for (definition, expected) in [(wkt, 1), ("EPSG:4087", 0)] {
        let mut session = world();
        session.run("layout.new", &json!({"template":"map"})).unwrap();
        let frame = session.project.layouts[0].elements.iter().find(|element| element.kind.code() == "mapFrame").unwrap().id;
        for (command, params) in [
            ("layout.addElement", json!({"kind":"grid","type":"measured","crs":definition})),
            ("layout.update", json!({"element":frame,"grid":{"type":"measured","crs":definition}})),
        ] {
            let mark = session.notice_mark();
            session.run(command, &params).unwrap();
            assert_eq!(
                session.notices_since(mark).iter().filter(|notice| notice.text.contains("EPSG method 1028")).count(),
                expected,
                "{command}"
            );
        }
    }
}

#[test]
fn projection_review_ascii_grid_keeps_its_datum_notice() {
    let dir = std::env::temp_dir().join(format!("rustgis-ascii-datum-note-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("nad27.asc");
    std::fs::write(&path, "ncols 1\nnrows 1\nxllcorner -80\nyllcorner 40\ncellsize 1\n7\n").unwrap();
    // A datum no one knows a shift of (NAD 27 itself is transformed by its name, as PROJ 9.8.1 does).
    std::fs::write(path.with_extension("prj"), r#"GEOGCS["GCS_Local",DATUM["D_Local_Survey",SPHEROID["Clarke_1866",6378206.4,294.9786982]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#).unwrap();
    let mut session = new_session(Project::default());
    session.run("layer.addData", &json!({"path":path})).unwrap();
    assert_eq!(session.notices.iter().filter(|notice| notice.text.contains("has no conversion to WGS 84")).count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ascii_grid_reports_declared_method_1028_compatibility() {
    let dir = std::env::temp_dir().join(format!("rustgis-ascii-eqc-note-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let projected = include_str!("../../../data/src/raster/wkt2_corpus.tsv")
        .lines()
        .find(|row| row.starts_with("EPSG:4087\t"))
        .unwrap()
        .split('\t')
        .nth(5)
        .unwrap();
    let geographic = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
    for (name, wkt, y, expected) in [("projected", projected, 4_984_944.377_977_743, 1), ("geographic", geographic, 40.0, 0)] {
        let path = dir.join(format!("{name}.asc"));
        std::fs::write(&path, format!("ncols 1\nnrows 1\nxllcorner 0\nyllcorner {y}\ncellsize 1\n7\n")).unwrap();
        std::fs::write(path.with_extension("prj"), wkt).unwrap();
        let mut session = new_session(Project::default());
        session.run("layer.addData", &json!({"path":path})).unwrap();
        let notices = session.notices.iter().filter(|notice| notice.text.contains("EPSG method 1028")).collect::<Vec<_>>();
        assert_eq!(notices.len(), expected, "{name}: {:?}", session.notices);
        assert!(notices.iter().all(|notice| notice.text.contains("the .prj file") && !notice.text.contains("read as longitude/latitude")));
        if expected > 0 {
            let raster = rustgis_data::raster::read_path(&path).unwrap();
            let point = raster.crs.transformer().unwrap().to_lonlat(rustgis_data::Coord::new(0.0, y)).unwrap();
            assert!((point.y - 45.0).abs() < 1e-9);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// An ASCII grid whose `.prj` can't be read is added in longitude/latitude, and adding it says so;
/// one whose `.prj` is read says nothing of it.
#[test]
fn an_ascii_grid_s_unread_prj_is_said_when_added() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-asc-prj-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = new_session(Project::default());
    for (name, prj, said) in [
        (
            "geocentric",
            r#"GEOCCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["metre",1]]"#,
            true,
        ),
        (
            "wgs84",
            r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#,
            false,
        ),
    ] {
        let path = dir.join(format!("{name}.asc"));
        std::fs::write(&path, "ncols 2\nnrows 2\nxllcorner 10\nyllcorner 40\ncellsize 1\n1 2\n3 4\n").unwrap();
        std::fs::write(dir.join(format!("{name}.prj")), prj).unwrap();
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path})).unwrap();
        let notes: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|t| t.contains("the .prj file")).collect();
        assert_eq!(notes.len(), usize::from(said), "{name}: {:?}", s.notices_since(mark));
        assert!(notes.iter().all(|n| n.contains(name)), "{notes:?}");
        if said {
            assert!(notes[0].contains("GEOCCS") && notes[0].contains("WGS 84"), "{notes:?}");
            assert!(!notes[0].contains("it doesn't say its coordinate system"), "{notes:?}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn layers_export_to_geopackage_geoparquet_shapefile_and_kmz() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    let want = s.map().layers.iter().find(|l| l.name == "Countries").unwrap().dataset.features.len();
    for ext in ["gpkg", "parquet", "shp", "kmz", "zip"] {
        let path = dir.join(format!("countries.{ext}")).display().to_string();
        let r = s.run("share.exportLayer", &json!({"layer": "Countries", "path": path})).unwrap();
        assert_eq!((r["features"].as_u64(), r["leftOut"].as_u64()), (Some(want as u64), Some(0)), "{ext}");
        if matches!(ext, "kmz" | "zip") {
            assert!(std::fs::metadata(&path).unwrap().len() > 0);
            continue;
        }
        // Added back, drawn and saved in a project that reopens.
        let r = s.run("layer.addData", &json!({"path": path})).unwrap();
        let id = r["layer"].as_u64().unwrap() as u32;
        let l = s.map().layer(id).unwrap();
        let n = if l.is_streamed() { l.load_all().unwrap().features.len() } else { l.dataset.features.len() };
        assert_eq!(n, want, "{ext}");
    }
    let project = dir.join("p.rgis").display().to_string();
    s.run("project.saveAs", &json!({"path": project})).unwrap();
    s.run("project.open", &json!({"path": project})).unwrap();
    s.run("share.exportMap", &json!({"path": dir.join("m.png").display().to_string()})).unwrap();
    // Not a format it writes.
    assert!(s.run("share.exportLayer", &json!({"layer": "Countries", "path": dir.join("x.dwg").display().to_string()})).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layers_export_in_the_system_they_were_read_in() {
    // Issue #514: squares in ETRS89 / UTM zone 32N came out of every export in EPSG:4326.
    let dir = std::env::temp_dir().join(format!("rustgis-engine-export-crs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv = dir.join("squares.csv");
    std::fs::write(&csv, "side;wkt\n1 km;POLYGON ((500000 5700000, 501000 5700000, 501000 5701000, 500000 5701000, 500000 5700000))\n")
        .unwrap();
    let mut s = new_session(Project::default());
    let add = json!({"path": csv.display().to_string(), "name": "squares", "wkt": "wkt", "crs": "EPSG:25832", "delimiter": ";"});
    s.run("layer.addData", &add).unwrap();
    let path = |name: &str| dir.join(name).display().to_string();
    for (file, crs, want) in [
        ("out.gpkg", None, "EPSG:25832"),
        ("out.shp", None, "EPSG:25832"),
        ("out.fgb", None, "EPSG:25832"),
        ("out4647.gpkg", Some("EPSG:4647"), "EPSG:4647"),
        ("out4326.shp", Some("EPSG:4326"), "EPSG:4326"),
        ("out.geojson", None, "EPSG:4326"),
    ] {
        let mut p = json!({"layer": "squares", "path": path(file)});
        if let Some(c) = crs {
            p["crs"] = json!(c);
        }
        let r = s.run("share.exportLayer", &p).unwrap();
        assert_eq!(r["crs"], want, "{file}");
        // Added back, it is in the same place and remembers its system.
        let r = s.run("layer.addData", &json!({"path": path(file)})).unwrap();
        let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        let ds = if l.is_streamed() { l.load_all().unwrap() } else { l.dataset.clone() };
        assert_eq!(ds.crs.map(|c| c.label()).unwrap_or_else(|| "EPSG:4326".into()), want, "{file}");
        let e = ds.lonlat_extent();
        assert!((e.min_x - 9.0).abs() < 1e-6 && (e.min_y - 51.451_18).abs() < 1e-5 && e.width() > 0.0139, "{file}: {e:?}");
    }
    // The .prj says the system, by its parameters and its code.
    let prj = std::fs::read_to_string(dir.join("out.prj")).unwrap();
    assert!(prj.contains("PARAMETER[\"central_meridian\",9]") && prj.contains("AUTHORITY[\"EPSG\",\"25832\"]"), "{prj}");
    // GeoJSON is longitude/latitude only; an unknown system is an error.
    assert!(s.run("share.exportLayer", &json!({"layer": "squares", "path": path("x.geojson"), "crs": "EPSG:25832"})).is_err());
    assert!(s.run("share.exportLayer", &json!({"layer": "squares", "path": path("x.gpkg"), "crs": "EPSG:1"})).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Shapefile whose `.prj` names its system without an EPSG code (State Plane by its parameters)
/// exports to GeoPackage and FlatGeobuf in that system, as the guide says; a system with no WKT
/// form is written in WGS 84, and a notice names it. Reads the files back for where they are.
#[test]
fn a_system_without_an_epsg_code_is_exported_in_its_own_system() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-export-prj-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |name: &str| dir.join(name).display().to_string();
    // A point in Memphis, written to a Shapefile in EPSG:2274, whose `.prj` is then the text
    // for NAD83 / Tennessee (ftUS) that has no `AUTHORITY`.
    let prj = r#"PROJCS["NAD_1983_StatePlane_Tennessee_FIPS_4100_Feet",GEOGCS["GCS_North_American_1983",DATUM["D_North_American_1983",SPHEROID["GRS_1980",6378137.0,298.257222101]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Lambert_Conformal_Conic"],PARAMETER["False_Easting",1968500.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-86.0],PARAMETER["Standard_Parallel_1",35.25],PARAMETER["Standard_Parallel_2",36.41666666666666],PARAMETER["Latitude_Of_Origin",34.33333333333334],UNIT["Foot_US",0.3048006096012192]]"#;
    std::fs::write(dir.join("sites.csv"), "name,longitude,latitude\nMemphis,-90.049,35.1495\n").unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path("sites.csv"), "name": "seed"})).unwrap();
    s.run("share.exportLayer", &json!({"layer": "seed", "path": path("sites.shp"), "crs": "EPSG:2274"})).unwrap();
    std::fs::write(dir.join("sites.prj"), prj).unwrap();
    s.run("layer.addData", &json!({"path": path("sites.shp"), "name": "sites"})).unwrap();
    let own = s.map().layers.iter().find(|l| l.name == "sites").and_then(|l| l.dataset.crs).unwrap();
    assert_eq!(own.epsg(), 0, "the .prj has no authority: {}", own.label());
    for file in ["sites.gpkg", "sites.fgb", "again.shp"] {
        let mark = s.notice_mark();
        let r = s.run("share.exportLayer", &json!({"layer": "sites", "path": path(file)})).unwrap();
        assert_eq!(r["crs"], own.label(), "{file}");
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| !t.starts_with("Exported ")).collect();
        assert!(said.is_empty(), "{file}: {said:?}");
        // Added back, the point is where it was and the layer is in the same system.
        let r = s.run("layer.addData", &json!({"path": path(file)})).unwrap();
        let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        let ds = if l.is_streamed() { l.load_all().unwrap() } else { l.dataset.clone() };
        assert_eq!(ds.crs.map(|c| c.label()), Some(own.label()), "{file}");
        let at = ds.in_lonlat().unwrap().features[0].geometry.as_ref().unwrap().extent();
        assert!((at.min_x + 90.049).abs() < 1e-6 && (at.min_y - 35.1495).abs() < 1e-6, "{file}: {at:?}");
    }
    // A system WKT1 has no name for can't be written into either: WGS 84, and the notice says so.
    let gnomonic = "+proj=gnom +lat_0=35 +lon_0=-90 +datum=WGS84 +units=m +no_defs";
    s.run("layer.addData", &json!({"path": path("sites.csv"), "name": "far", "x": "longitude", "y": "latitude", "crs": gnomonic})).unwrap();
    for file in ["far.gpkg", "far.fgb"] {
        let mark = s.notice_mark();
        let r = s.run("share.exportLayer", &json!({"layer": "far", "path": path(file)})).unwrap();
        assert_eq!(r["crs"], "EPSG:4326", "{file}");
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("WGS 84") && t.contains(file) && t.contains("far")), "{file}: {said:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn application_gml_members_leave_other_zip_layers_available() {
    use base64::Engine;
    use std::fmt::Write;
    let mut gml = r#"<a:Set xmlns:a="urn:test" xmlns:gml="http://www.opengis.net/gml/3.2">"#.to_string();
    for i in 0..40 {
        write!(gml, "<a:kMember><a:K{i}><a:shape><gml:Point><gml:pos>1 2</gml:pos></gml:Point></a:shape></a:K{i}></a:kMember>").unwrap();
    }
    gml.push_str("</a:Set>");
    let geojson = br#"{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[5,52]}}"#;
    let zip = rustgis_data::zip::write(&[("a.gml".into(), gml.into_bytes()), ("z.geojson".into(), geojson.to_vec())]).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(zip);
    for pick in [false, true] {
        let mut s = new_session(Project::default());
        let mut params = json!({"fileName": "mixed.zip", "data": data});
        if pick {
            params["layer"] = json!("z");
        }
        s.run("layer.addDataBytes", &params).unwrap();
        assert_eq!(s.map().layers.len(), 1);
        assert_eq!(s.map().layers[0].name, "z");
    }
}

#[test]
fn zipped_shapefiles_add_as_layers() {
    use base64::Engine;
    // The sample's countries and cities as Shapefiles in one zip, under a folder.
    let dir = std::env::temp_dir().join(format!("rustgis-engine-zip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut entries = Vec::new();
    for (name, text) in [("countries", rustgis_engine::sample::countries()), ("cities", rustgis_engine::sample::CITIES)] {
        let (ds, _) = rustgis_data::io::read_bytes(&format!("{name}.geojson"), text.as_bytes()).unwrap();
        let (zipped, _) = rustgis_data::io::write_bytes(&ds, "shp").unwrap();
        for (n, b) in rustgis_data::zip::read(&zipped).unwrap() {
            entries.push((format!("world/{n}"), b));
        }
    }
    let zip = rustgis_data::zip::write(&entries).unwrap();
    // Uploaded (the web app).
    let mut s = new_session(Project::default());
    let data = base64::engine::general_purpose::STANDARD.encode(&zip);
    let r = s.run("layer.addDataBytes", &json!({"fileName": "world.zip", "data": data})).unwrap();
    assert_eq!(r["layers"].as_array().map(Vec::len), Some(2), "{r}");
    let names: Vec<&str> = s.map().layers.iter().map(|l| l.name.as_str()).collect();
    assert!(names.contains(&"cities") && names.contains(&"countries"), "{names:?}");
    // From disk (the desktop app), saved and reopened with the project.
    let path = dir.join("world.zip");
    std::fs::write(&path, &zip).unwrap();
    let mut s = new_session(Project::default());
    let r = s.run("layer.addData", &json!({"path": path.display().to_string(), "name": "Towns"})).unwrap();
    assert!(r["features"].as_u64().unwrap() > 10, "{r}");
    assert_eq!(s.map().layers.iter().filter(|l| l.name == "Towns").count(), 1);
    let project = dir.join("p.rgis").display().to_string();
    s.run("project.saveAs", &json!({"path": project})).unwrap();
    s.run("project.open", &json!({"path": project})).unwrap();
    assert_eq!(s.map().layers.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Export Map's PDF, which Print Map prints, keeps a map within the vector budget as vectors and says nothing, a
/// colour-vision view too (exports don't simulate it, so it needn't be a picture).
#[test]
fn the_map_pdf_keeps_vectors_and_says_nothing_with_or_without_colour_vision() {
    let mut s = new_session(rustgis_engine::sample::world_project());
    let path = std::env::temp_dir().join(format!("rustgis-map-vectors-{}.pdf", std::process::id()));
    for mode in ["normal", "deuteranopia"] {
        s.run("map.colorVision", &json!({"mode": mode})).unwrap();
        let mark = s.notice_mark();
        s.run("share.exportMap", &json!({"path": path, "dpi": 96})).unwrap();
        let pdf = std::fs::read(&path).unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(!said.iter().any(|t| t.contains("one picture")), "{mode}: {said:?}");
        let text = String::from_utf8_lossy(&pdf);
        assert!(!text.contains("/Subtype /Image"), "{mode}: the map as vectors, not a picture");
    }
    let _ = std::fs::remove_file(path);
}

/// Status is per source row, including duplicate, empty and unfound addresses; colliding input
/// columns keep their names and values, and the unmatched notice still counts rows, not queries.
#[test]
fn geocoding_match_status_preserves_fields_and_unmatched_notice() {
    let mut s = new_session(Project::default());
    let csv = "id,address,geocoded,MATCH_STATUS,match_status_\n1,A,old one,reviewed,kept\n2,A,old two,reviewed,kept\n3,B,old three,reviewed,kept\n4,,old four,reviewed,kept\n";
    s.run("layer.addDataText", &json!({"fileName":"addresses.csv", "text":csv})).unwrap();
    for (name, b, statuses, unmatched) in [
        ("mixed", Value::Null, ["matched", "matched", "unmatched", "unmatched"], 2),
        ("clean", json!({"lon":-77.1,"lat":38.1,"name":"B"}), ["matched", "matched", "matched", "unmatched"], 1),
    ] {
        let mark = s.notice_mark();
        let result = s
            .run(
                "layer.geocode",
                &json!({"table":"addresses", "address":"address", "name":name,
            "places":{"A":{"lon":-77.0,"lat":38.0,"name":""}, "B":b}}),
            )
            .unwrap();
        assert_eq!(result["unmatched"], unmatched);
        let ds = &s.map().layer_by_name(name).unwrap().dataset;
        let names: Vec<_> = ds.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["id", "address", "geocoded", "MATCH_STATUS", "match_status_", "geocoded_", "match_status__"]);
        assert_eq!(ds.features.len(), 4);
        for (r, status) in statuses.iter().enumerate() {
            assert_eq!(ds.value(r, 6).to_string(), *status);
            assert_eq!(ds.features[r].geometry.is_some(), *status == "matched");
            for c in 0..5 {
                assert_eq!(ds.value(r, c), s.project.tables[0].dataset.value(r, c));
            }
        }
        // A usable point counts as a match even if the provider gave no display name.
        assert_eq!(ds.value(0, 5), &rustgis_data::Value::Text(String::new()));
        let notices = s.notices_since(mark);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].text, format!("{unmatched} of 4 rows weren't found; they are in the table without a point"));
    }
    let mark = s.notice_mark();
    s.run(
        "layer.geocode",
        &json!({"table":"addresses", "address":"id", "name":"all matched",
        "places":{"1":{"lon":1,"lat":1}, "2":{"lon":2,"lat":2}, "3":{"lon":3,"lat":3}, "4":{"lon":4,"lat":4}}}),
    )
    .unwrap();
    assert!(s.notices_since(mark).is_empty());
}

/// Applying supplied answers does not require a network-capable Census endpoint, including
/// in the browser where the public server lacks CORS.
#[test]
fn geocoding_census_supplied_answers_need_no_fetch() {
    let mut s = new_session(Project::default());
    s.run("layer.addDataText", &json!({"fileName":"addresses.csv", "text":"address\nA\n"})).unwrap();
    let result = s
        .run(
            "layer.geocode",
            &json!({"provider":"census", "table":"addresses", "address":"address",
        "places":{"A":{"lon":-77.0,"lat":38.0,"name":"A"}}}),
        )
        .unwrap();
    assert_eq!(result["matched"], 1);
}

/// The SQL workspace's commands: a query's first rows without a layer, and a database's columns
/// (through DuckDB when it is installed; without it, they say how to get it).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn sql_workspace_rows_and_schema() {
    let mut s = new_session(Project::default());
    assert!(s.run("sql.query", &json!({})).is_err());
    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        assert!(s.run("sql.query", &json!({"sql": "SELECT 1"})).unwrap_err().contains("need DuckDB"));
        return;
    }
    let before = s.map().layers.len();
    let r = s.run("sql.query", &json!({"sql": "SELECT i AS n, ST_Point(i, 0) AS geom FROM range(150) t(i)"})).unwrap();
    assert_eq!(r["rows"].as_array().map(Vec::len), Some(100), "the default limit");
    assert_eq!((r["geometry"].as_bool(), r["more"].as_bool()), (Some(true), Some(true)));
    assert_eq!(r["columns"][0]["name"], "n");
    assert_eq!(r["rows"][2][1], "POINT (2 0)");
    // A result the app ran is added only for the query it came from, and kept until it is.
    let q = "SELECT 'a' AS name, ST_Point(1, 2) AS geom";
    let out = rustgis_data::source::duckdb::run(&rustgis_data::source::duckdb::Query { sql: q, ..Default::default() }).unwrap();
    let id = s.sql_ran(q, None, out);
    assert!(s.run("layer.addSql", &json!({"sql": "SELECT 2 AS x", "ran": id})).unwrap_err().contains("another query"));
    let r = s.run("layer.addSql", &json!({"sql": q, "ran": id, "name": "Ran"})).unwrap();
    assert_eq!(r["features"], 1);
    assert!(s.run("layer.addSql", &json!({"sql": q, "ran": id})).unwrap_err().contains("no longer kept"));
    s.run("layer.remove", &json!({"layer": "Ran"})).unwrap();
    assert_eq!(s.map().layers.len(), before, "no layer is added");
    let r = s.run("sql.query", &json!({"sql": "SELECT 'a' AS x", "limit": 5000})).unwrap();
    assert_eq!((r["geometry"].as_bool(), r["more"].as_bool()), (Some(false), Some(false)));
    assert!(s.run("sql.query", &json!({"sql": "SELECT * FROM nowhere"})).unwrap_err().contains("nowhere"));
    // A database's tables and their columns.
    let dir = std::env::temp_dir().join(format!("rustgis-engine-sqlws-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("towns.duckdb");
    let ok = std::process::Command::new(rustgis_data::source::duckdb::program().unwrap())
        .arg(&db)
        .arg("-c")
        .arg("CREATE TABLE towns AS SELECT 'x' AS name, 3 AS pop;")
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let r = s.run("sql.schema", &json!({"database": db.display().to_string()})).unwrap();
    assert_eq!(r["tables"]["towns"], json!(["name", "pop"]));
    let r = s.run("sql.query", &json!({"sql": "SELECT pop FROM towns", "database": db.display().to_string()})).unwrap();
    assert_eq!(r["rows"], json!([[3]]));
    let _ = std::fs::remove_dir_all(dir);
}

/// A search's `"bbox": "view"` is the map's view in any case or spacing, as the trend and the data
/// cube read it; any other text is refused, never read as no area at all.
#[test]
fn a_stac_search_takes_view_in_any_case() {
    let s = world();
    let search = |bbox: &str| rustgis_engine::cmd::stac::search_params(&s, &json!({"bbox": bbox})).unwrap().bbox;
    assert!(search("view").is_some());
    assert_eq!(search(" VIEW "), search("view"));
    for bad in [json!("nowhere"), json!(7), json!({"w": 1}), json!([10, 45, 11, 46, "extra"]), json!([10, 45, 11, "46"])] {
        let e = rustgis_engine::cmd::stac::search_params(&s, &json!({"bbox": bad})).unwrap_err();
        assert!(e.contains("bbox is"), "{bad}: {e}");
    }
    assert!(rustgis_engine::cmd::stac::search_params(&s, &json!({})).unwrap().bbox.is_none(), "no bbox, no area");
}

/// A trend given `"bbox": " VIEW "` searches the map's view: its search request carries the box
/// the trend reads, not no area at all.
#[test]
fn a_stac_trend_searches_the_view_it_reads() {
    use std::io::{Read, Write};
    let mut s = world();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}/v1", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = asked.clone();
    std::thread::spawn(move || {
        for mut c in listener.incoming().take(4).flatten() {
            let mut buf = [0u8; 8192];
            let n = c.read(&mut buf).unwrap_or(0);
            let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
            seen.lock().unwrap().push(line);
            let body = r#"{"type": "FeatureCollection", "features": []}"#;
            let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let p = json!({"url": api, "collection": "mod", "asset": "NDVI", "bbox": " VIEW ", "start": "2024", "end": "2024"});
    let e = s.run("cube.trend", &p).unwrap_err();
    assert!(e.contains("no item"), "the search was made and found nothing: {e}");
    let lines = asked.lock().unwrap().clone();
    let search = lines.iter().find(|l| l.contains("/search")).unwrap_or_else(|| panic!("{lines:?}"));
    let query = search.split(['?', ' ']).nth(2).unwrap_or_default();
    let bbox = query.split('&').find_map(|kv| kv.strip_prefix("bbox=")).unwrap_or_else(|| panic!("no bbox in {search}"));
    // The commas as sent, or percent-encoded in either case.
    let asked: Vec<f64> = bbox.replace("%2C", ",").replace("%2c", ",").split(',').map(|v| v.parse().unwrap()).collect();
    let view = rustgis_engine::cmd::stac::search_params(&s, &json!({"bbox": "view"})).unwrap().bbox.unwrap();
    assert_eq!(asked.len(), 4, "{search}");
    for (a, v) in asked.iter().zip(view) {
        assert!((a - v).abs() < 1e-6, "{search} against the view {view:?}");
    }
}

/// A plugin's command in the app (`leave_downloads`) runs on the frame: a dated GeoTIFF's first
/// file isn't waited for, and the answer says the map wasn't moved to it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_plugins_dated_cog_is_added_without_waiting() {
    // A server that takes the connection and never answers: a probe would wait its minute.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let mut s = new_session(Project::default());
    let start = std::time::Instant::now();
    let r = s
        .run_leaving_downloads(
            "layer.addUrl",
            &json!({"url": format!("{base}/{{date:YYYY}}.tif?token=RGSYNTH_dated_cog"), "start": 2020, "end": 2021}),
        )
        .unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "waited {:?}", start.elapsed());
    assert_eq!(r["inPlace"], true, "{r}");
    assert!(r["warning"].as_str().is_some_and(|w| w.contains("wasn't moved")), "{r}");
    let tile = &s.map().tiles[r["index"].as_u64().unwrap() as usize];
    assert!(
        tile.url.contains(".tif?token=RGSYNTH_dated_cog") && !tile.url.contains("{date"),
        "the live tile keeps the effective private address"
    );
    let clean = ["warning", "url"].map(|key| r[key].as_str().is_some_and(|text| !text.contains("RGSYNTH_dated_cog")));
    assert_eq!(clean, [true, true], "both public warning and URL must omit credentials");
    drop(server);
}

/// An in-place address a project keeps is checked as a tile layer's is before anything is asked
/// for: a hand-edited one that isn't http(s) or s3 is refused, and said, on opening and on adding.
#[test]
fn an_unchecked_in_place_address_is_refused() {
    use rustgis_map::raster::RasterLayer;
    let bad = "ftp://127.0.0.1/scene.tif";
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("Odd".to_string(), RasterLayer::unread_in_place(bad));
    let text = serde_json::to_string(&s.project).unwrap();
    let mut s = new_session(Project::default());
    s.run("project.openText", &json!({"text": text})).unwrap();
    let rl = s.map().layers.iter().find(|l| l.name == "Odd").and_then(|l| l.raster.as_ref()).unwrap();
    assert!(rl.data.is_none() && rl.error.as_deref().is_some_and(|e| e.contains("tile addresses start with")), "{:?}", rl.error);
    let notices: Vec<_> = s
        .notices
        .iter()
        .filter(|n| {
            (n.error || n.loss() == Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer))
                && n.text.contains("Odd: couldn't be read in place")
        })
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].loss() == Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer) && !notices[0].error, "{notices:?}");
    // Added directly (the browser's path), refused before the reader is asked.
    let added = RasterLayer::opening_in_place(bad);
    assert!(added.error.is_some() && added.data.is_none());
}

/// A PNG export of a raster read in place whose image can't be read (its tiles, past the overview
/// it holds) is refused, not written from the overview.
#[test]
fn a_png_export_of_an_unreadable_in_place_layer_is_refused() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let mut overview = Raster::new(
        "gone",
        4,
        4,
        vec![(0..16).map(|v| v as f32).collect()],
        GeoTransform { origin_x: -180.0, origin_y: 80.0, pixel_width: 90.0, pixel_height: -40.0 },
        Crs::LonLat,
        None,
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    overview.overview = Some((4096, 4096));
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("Gone".to_string(), rustgis_map::raster::RasterLayer::in_place(overview, "http://127.0.0.1:9/gone.tif"));
    // Zoomed in far past the overview: the image's tiles are needed, and can't be read.
    s.map_mut().camera.center = rustgis_geom::Coord::new(0.0, 0.0);
    s.map_mut().camera.res = 25.0;
    s.view_size = (64.0, 64.0);
    let png = std::env::temp_dir().join(format!("rustgis-in-place-refused-{}.png", std::process::id()));
    let e = s.run("share.exportMap", &json!({"path": png.to_string_lossy(), "width": 64, "height": 64})).unwrap_err();
    assert!(e.contains("isn't written") || e.contains("still on their way"), "{e}");
    assert!(!png.exists());
}

/// A layer read in place that can't be read says so, once, as its project opens.
#[test]
fn an_in_place_layer_that_cant_be_read_says_so() {
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("Gone".to_string(), rustgis_map::raster::RasterLayer::unread_in_place("http://127.0.0.1:9/gone.tif"));
    let text = serde_json::to_string(&s.project).unwrap();
    let mut s = new_session(Project::default());
    s.run("project.openText", &json!({"text": text})).unwrap();
    fn said(s: &Session) -> Vec<&rustgis_engine::Notice> {
        s.notices
            .iter()
            .filter(|n| {
                (n.error || n.loss() == Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer))
                    && n.text.contains("Gone: couldn't be read in place")
            })
            .collect()
    }
    let notices = said(&s);
    assert_eq!(notices.len(), 1, "{:?}", s.notices.last());
    assert!(notices[0].loss() == Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer) && !notices[0].error, "{notices:?}");
    s.run("map.zoomIn", &Value::Null).unwrap();
    let notices = said(&s);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].loss() == Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer) && !notices[0].error, "{notices:?}");
}

/// A project saved before RustGIS applied band scales (its raster layer has no `scaled` key, its
/// embedded GeoTIFF a scale of 0.1 in its GDAL metadata) opens with the values as stored, so its
/// stretch still fits, and says the scale isn't applied (#3882).
#[test]
fn a_project_saved_before_scales_opens_with_stored_values() {
    let text = include_str!("../../../../schema/fixtures/raster_scale_stored.rgis");
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": text})).unwrap();
    let r = s.map().layer_by_name("aeti").unwrap().raster.as_ref().unwrap();
    let d = r.preview_ok("test fixture").cloned().unwrap();
    // Pixel (x, y) is (x + y) % 256, as stored.
    assert!(!r.scaled && d.data_type == "UInt8" && d.bands[0].data[3] == 3.0, "{:?}", &d.bands[0].data[..4]);
    assert!(s.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedScale)));
}

/// A project with a raster in physical units requires `raster-scaled`, so an older RustGIS, which
/// would read its stored values under a stretch in physical units and save it without `scaled`,
/// refuses it; one in stored values, one whose file gives no scale, and one saved before scales
/// were applied don't. This
/// version opens the fixture, with its values scaled (#3882).
#[test]
fn a_scaled_raster_requires_raster_scaled() {
    use base64::Engine;
    use rustgis_data::raster::cog::{Example, example_with};
    let requires =
        |s: &Session| serde_json::to_value(&s.project).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("raster-scaled")));
    let bytes = example_with(&Example { size: 32, tile: 16, no_overviews: true, scaled: true, ..Example::default() });
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "kept.tif", "data": data, "scaled": false})).unwrap();
    assert!(!requires(&s));
    // A raster whose file gives no scale reads the same in an older reader.
    let plain = example_with(&Example { size: 32, tile: 16, no_overviews: true, ..Example::default() });
    s.run("layer.addDataBytes", &json!({"fileName": "plain.tif", "data": base64::engine::general_purpose::STANDARD.encode(&plain)}))
        .unwrap();
    assert!(s.map().layer_by_name("plain").unwrap().raster.as_ref().unwrap().scaled);
    assert!(!requires(&s));
    s.run("layer.addDataBytes", &json!({"fileName": "cube.tif", "data": data})).unwrap();
    assert!(requires(&s));
    let mut before = new_session(Project::default());
    before.run("project.openText", &json!({"text": include_str!("../../../../schema/fixtures/raster_scale_stored.rgis")})).unwrap();
    assert!(!requires(&before));
    let text = include_str!("../../../../schema/fixtures/raster_scaled.rgis");
    let p = Project::from_json(text).unwrap();
    assert_eq!(serde_json::to_value(&p).unwrap()["requires"], json!(["raster-scaled"]));
    let mut again = new_session(Project::default());
    again.run("project.openText", &json!({"text": text})).unwrap();
    let r = again.map().layer_by_name("aeti").unwrap().raster.as_ref().unwrap();
    let d = r.preview_ok("test fixture").cloned().unwrap();
    // Pixel (x, y) is (x + y) % 256, scaled by 0.1.
    assert!(r.scaled && d.data_type == "Float32" && d.bands[0].data[3] == 0.3, "{:?}", &d.bands[0].data[..4]);
    assert!(requires(&again));
}

/// A file's contents (the browser's upload) have their scale applied as a file read by path does.
#[test]
fn a_raster_uploaded_is_in_physical_units() {
    use base64::Engine;
    use rustgis_data::raster::cog::{Example, example_with};
    let bytes = example_with(&Example { size: 32, tile: 16, no_overviews: true, scaled: true, ..Example::default() });
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "cube.tif", "data": data})).unwrap();
    let r = s.map().layer_by_name("cube").unwrap().raster.as_ref().unwrap();
    let d = r.preview_ok("test fixture").cloned().unwrap();
    // Pixel (x, y) is (x + y) % 256, scaled by 0.1.
    assert!(r.scaled && d.data_type == "Float32" && d.bands[0].data[3] == 0.3, "{:?}", &d.bands[0].data[..4]);
    s.run("layer.addDataBytes", &json!({"fileName": "kept.tif", "data": data, "scaled": false})).unwrap();
    let kept = s.map().layer_by_name("kept").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!((kept.data_type.as_str(), kept.bands[0].data[3]), ("UInt8", 3.0));
}

/// A summary takes a cube a trend can't: two dates are enough for a mean or a maximum, while a
/// trend still asks for its few, and each says which it is.
#[test]
fn a_short_cube_is_summarised_but_not_trended() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = new_session(Project::default());
    let gt = GeoTransform { origin_x: -44.0, origin_y: -7.0, pixel_width: 0.01, pixel_height: -0.01 };
    let mut names = Vec::new();
    for (k, d) in ["2020-03-01", "2021-03-01"].iter().enumerate() {
        let name = format!("ndvi_{d}");
        let r = Raster::new(&name, 1, 1, vec![vec![k as f32 * 4.0 + 1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let bytes = geotiff::write(&r, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(&mut s, &name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes))
            .unwrap();
        names.push(name);
    }
    for (stat, want) in [("mean", 3.0), ("max", 5.0)] {
        let r = s.run("cube.reduce", &json!({"layers": names, "stat": stat})).unwrap();
        let id = r["layers"][0].as_u64().unwrap() as u32;
        assert_eq!(
            s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data[0],
            want,
            "{stat}"
        );
    }
    let e = s.run("cube.trend", &json!({"layers": names})).unwrap_err();
    assert!(e.contains("trend") && !e.contains("summary"), "{e}");
    // One date has nothing to summarise.
    let e = s.run("cube.reduce", &json!({"layers": [names[0]], "stat": "mean"})).unwrap_err();
    assert!(e.contains("summary's stack needs 2 layers"), "{e}");
}

/// A Zarr store in a folder: its variables listed (with time labels), a slice added by command
/// and by Add Data, saved by folder and selection and read again when the project opens; a slice
/// the app read itself handed over by id.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn zarr_stores_in_folders_and_handed_over() {
    let dir = std::env::temp_dir().join(format!("rustgis-zarr-{}", std::process::id()));
    let store = dir.join("air.zarr");
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["t", "lat", "lon", "time"] {
        std::fs::create_dir_all(store.join(d)).unwrap();
    }
    let arr = |shape: &str, chunks: &str, dtype: &str| {
        serde_json::from_str::<Value>(&format!(
            r#"{{"shape":{shape},"chunks":{chunks},"dtype":"{dtype}","compressor":null,"fill_value":null,"filters":null,"order":"C","zarr_format":2}}"#
        ))
        .unwrap()
    };
    let meta = json!({"metadata": {
        ".zgroup": {"zarr_format": 2},
        "t/.zarray": arr("[2,3,4]", "[1,3,4]", "<f4"),
        "t/.zattrs": {"_ARRAY_DIMENSIONS": ["time","lat","lon"], "units": "K"},
        "lat/.zarray": arr("[3]", "[3]", "<f4"),
        "lat/.zattrs": {"_ARRAY_DIMENSIONS": ["lat"], "units": "degrees_north"},
        "lon/.zarray": arr("[4]", "[4]", "<f4"),
        "lon/.zattrs": {"_ARRAY_DIMENSIONS": ["lon"], "units": "degrees_east"},
        "time/.zarray": arr("[2]", "[2]", "<i4"),
        "time/.zattrs": {"_ARRAY_DIMENSIONS": ["time"], "units": "days since 2001-01-01"},
    }, "zarr_consolidated_format": 1});
    std::fs::write(store.join(".zmetadata"), meta.to_string()).unwrap();
    std::fs::write(store.join(".zgroup"), r#"{"zarr_format":2}"#).unwrap();
    let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    std::fs::write(store.join("lat/0"), f32s(&[10.0, 20.0, 30.0])).unwrap();
    std::fs::write(store.join("lon/0"), f32s(&[1.0, 2.0, 3.0, 4.0])).unwrap();
    std::fs::write(store.join("time/0"), [0i32, 31].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    for t in 0..2 {
        let v: Vec<f32> = (0..12).map(|i| (t * 100 + i) as f32).collect();
        std::fs::write(store.join(format!("t/{t}.0.0")), f32s(&v)).unwrap();
    }
    let path = store.display().to_string();
    let mut s = new_session(Project::default());
    let info = s.run("raster.zarrInfo", &json!({"path": path})).unwrap();
    assert_eq!(info["count"], 1);
    assert_eq!(info["variables"][0]["dims"][0]["labels"], json!(["2001-01-01", "2001-02-01"]));
    let r = s.run("layer.addZarr", &json!({"path": path, "variable": "t", "index": {"time": 1}})).unwrap();
    assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(4), Some(3)), "{r}");
    let id = r["layer"].as_u64().unwrap() as u32;
    let ras = s.map().layer(id).unwrap().raster.clone().unwrap();
    assert_eq!(ras.subdataset.as_deref(), Some("t[time=1]"));
    let data = ras.preview_ok("test fixture").cloned().unwrap();
    // North up: the last latitude row (30°N) first.
    assert_eq!(data.bands[0].data[..4], [108.0, 109.0, 110.0, 111.0]);
    // The project names the folder and the slice, and reads it again.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let again = t
        .map()
        .layers
        .iter()
        .find(|l| l.is_raster())
        .and_then(|l| l.raster.as_ref())
        .and_then(|r| r.preview_ok("test fixture").cloned())
        .unwrap();
    assert_eq!(again.bands[0].data[..4], [108.0, 109.0, 110.0, 111.0]);
    // Add Data on the folder: the first variable, first step.
    let r = s.run("layer.addData", &json!({"path": path})).unwrap();
    let first = s
        .map()
        .layer(r["layer"].as_u64().unwrap() as u32)
        .and_then(|l| l.raster.as_ref())
        .and_then(|r| r.preview_ok("test fixture").cloned())
        .unwrap();
    assert_eq!(first.bands[0].data[0], 8.0);
    // A slice the app read: its GeoTIFF handed over by id, named by its store and selection.
    let tif = rustgis_data::raster::geotiff::write(&again, 0).unwrap();
    let id = s.download_started();
    assert!(s.download_landed(id, tif.clone()));
    let r = s
        .run("layer.addZarr", &json!({"url": "https://example.org/data/air.zarr", "variable": "t", "index": {"time": 1}, "ran": id}))
        .unwrap();
    let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
    assert!(l.name.starts_with("air t[time=1]"), "{}", l.name);
    assert!(s.run("layer.addZarr", &json!({"url": "https://example.org/a.zarr", "ran": id})).is_err(), "used once");
    // A slice keeps the system given for its store; a summary, which has no series, doesn't (#5540).
    for (summary, kept) in [(false, Some("EPSG:4326")), (true, None)] {
        let id = s.download_started();
        assert!(s.download_landed(id, tif.clone()));
        let p = json!({"url": "https://example.org/a.zarr", "variable": "t", "crs": "EPSG:4326", "summary": summary, "ran": id});
        let layer = s.run("layer.addZarr", &p).unwrap()["layer"].as_u64().unwrap() as u32;
        let raster = s.map().layer(layer).unwrap().raster.as_ref().unwrap();
        assert_eq!((raster.crs.as_deref(), raster.subdataset.is_some()), (kept, !summary));
    }
    for bad in [
        json!({}),
        json!({"path": path, "variable": "nope"}),
        json!({"path": path, "variable": "t", "index": {"time": 9}}),
        json!({"path": "/nowhere/x.zarr"}),
    ] {
        assert!(s.run("layer.addZarr", &bad).is_err(), "{bad}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// On the app's window thread a step can't wait for an area read: refused before anything is
/// fetched (the address answers nothing), so the window is never held.
#[test]
fn area_import_step_is_refused_on_the_window_thread() {
    let import = json!({"url": "http://127.0.0.1:1/points.fgb", "bbox": [0, 0, 2, 2], "name": "Area"});
    let mut s = new_session(Project::default());
    s.vector_area_off_frame = true;
    s.on_window_thread = true;
    s.run("task.new", &json!({"name": "Import", "steps": [{"title": "Import", "command": "layer.addUrl", "params": import}]})).unwrap();
    s.run("notebook.new", &json!({"name": "Import"})).unwrap();
    let cell = s.run("notebook.addCell", &json!({"source": format!("layer.addUrl {import}")})).unwrap()["cell"].clone();
    for (command, p) in [("task.run", json!({"task": "Import"})), ("script.run", json!({"script": format!("layer.addUrl {import}")}))] {
        let error = s.run(command, &p).unwrap_err();
        assert!(error.contains("can't wait for"), "{command}: {error}");
    }
    // A notebook keeps its cell's error as the cell's output.
    assert_eq!(s.run("notebook.run", &json!({"cell": cell})).unwrap()["error"], cell);
    let at = usize::try_from(cell.as_u64().unwrap()).unwrap();
    assert!(s.project.notebooks[0].cells[at].output.as_deref().is_some_and(|text| text.contains("can't wait for")));
    assert!(s.map().layer_by_name("Area").is_none());
    assert!(s.take_url_requests().is_empty());
    // Run on its own, the app reads it off the window.
    assert_eq!(s.run("layer.addUrl", &import).unwrap()["pending"], true);
}

/// A data cube saved with one range for all its dates opens with that range, and saving it says
/// nothing about keys. A key among its addresses goes and is counted, and only that one.
#[test]
fn saved_cubes_keep_their_look() {
    let mut s = new_session(Project::default());
    let mut cube = rustgis_map::TileLayer::new("Cube", rustgis_map::TileKind::Cog, "https://h.example/2021.tif#range=0,1000");
    cube.time_urls = vec![(1.0, "https://h.example/2020.tif#range=0,1000".into()), (2.0, "https://h.example/2021.tif#range=0,1000".into())];
    let expected = (cube.url.clone(), cube.time_urls.clone());
    s.map_mut().tiles.push(cube);
    let dir = std::env::temp_dir().join(format!("rustgis-cube-look-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cube.rgis");

    // Clean: nothing was taken out, so nothing is said.
    let saved = s.run("project.saveAs", &json!({"path": path})).unwrap();
    assert_eq!(saved["stripped"], 0, "{saved}");
    assert!(!s.notices.iter().any(|n| n.text.contains("saved without their keys")));
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path})).unwrap();
    let opened = &t.map().tiles[0];
    assert_eq!((opened.url.clone(), opened.time_urls.clone()), expected);

    // Lossy: one date's token goes and is counted; its look stays; the open project keeps it all.
    let with_key = "https://h.example/2020.tif?token=s3cret#range=0,1000";
    s.map_mut().tiles[0].time_urls[0].1 = with_key.into();
    let saved = s.run("project.saveAs", &json!({"path": path})).unwrap();
    assert_eq!(saved["stripped"], 1, "{saved}");
    assert!(s.notices.iter().any(|n| n.text.contains("1 layer address(es) were saved without their keys")));
    assert_eq!(s.map().tiles[0].time_urls[0].1, with_key);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("s3cret") && text.contains("https://h.example/2020.tif#range=0,1000"), "{text}");
    // Opened again before RustGIS closes, it has its token back, with its look.
    t.run("project.open", &json!({"path": path})).unwrap();
    assert_eq!(t.map().tiles[0].time_urls[0].1, with_key);

    // A cube of one file: its address is all that keeps it a tile layer when its project opens.
    let one_file = "https://h.example/2020.tif#range=0,1000&cube=1";
    let mut one = new_session(Project::default());
    one.map_mut().tiles.push(rustgis_map::TileLayer::new("One date", rustgis_map::TileKind::Cog, one_file));
    let saved = one.run("project.saveAs", &json!({"path": path})).unwrap();
    assert_eq!(saved["stripped"], 0, "{saved}");
    t.run("project.open", &json!({"path": path})).unwrap();
    assert_eq!(t.map().tiles[0].url, one_file);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn database_authorization_failures_do_not_wait_for_password() {
    use std::io::{Read, Write};
    for (name, message) in [("HBA blocked", "no pg_hba.conf entry for host"), ("Missing role", "role \"missing\" does not exist")] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut length = [0; 4];
            stream.read_exact(&mut length).unwrap();
            let n = u32::from_be_bytes(length);
            assert!((4..=65536).contains(&n));
            stream.read_exact(&mut vec![0; (n - 4) as usize]).unwrap();
            let body = format!("SFATAL\0VFATAL\0C28000\0M{message}\0\0");
            stream.write_all(b"E").unwrap();
            stream.write_all(&((body.len() + 4) as u32).to_be_bytes()).unwrap();
            stream.write_all(body.as_bytes()).unwrap();
        });
        let dsn = format!("postgres:host=127.0.0.1 port={port} dbname=review_auth user=missing sslmode=disable");
        let mut project = world().project;
        project.map_mut().layers[0].source =
            Some(serde_json::from_value(json!({"postgis":{"database":dsn,"table":"roads","family":"Lines"}})).unwrap());
        let mut s = new_session(Project::default());
        s.run("connection.new", &json!({"kind":"postgres","name":name,"address":dsn})).unwrap();
        s.run("project.openText", &json!({"text":serde_json::to_string(&project).unwrap()})).unwrap();
        server.join().unwrap();
        let source = s.map().layers[0].source.as_ref().unwrap();
        assert!(source.error.as_deref().unwrap().contains(message));
        assert!(!source.login, "{message} cannot be fixed by a password");
        assert!(!s.notices.iter().any(|n| n.text.contains(name)));
        assert!(s.run("connection.list", &Value::Null).unwrap()["connections"][0].get("waiting").is_none());
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn database_layers_wait_for_their_connection_login() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().take(16).flatten() {
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut length = [0; 4];
            if stream.read_exact(&mut length).is_err() {
                continue;
            }
            let n = u32::from_be_bytes(length);
            if !(4..=65536).contains(&n) {
                continue;
            }
            let mut startup = vec![0; (n - 4) as usize];
            if stream.read_exact(&mut startup).is_err() || stream.write_all(b"R\0\0\0\x08\0\0\0\x03").is_err() {
                continue;
            }
            let mut kind = [0];
            if stream.read_exact(&mut kind).is_err() || kind[0] != b'p' || stream.read_exact(&mut length).is_err() {
                continue;
            }
            let n = u32::from_be_bytes(length);
            if !(4..=65536).contains(&n) {
                continue;
            }
            let mut password = vec![0; (n - 4) as usize];
            if stream.read_exact(&mut password).is_err() {
                continue;
            }
            let body = b"SFATAL\0VFATAL\0C28P01\0Mpassword authentication failed for user \"me\"\0\0";
            let _ = stream.write_all(b"E");
            let _ = stream.write_all(&((body.len() + 4) as u32).to_be_bytes());
            let _ = stream.write_all(body);
        }
    });
    let dsn = format!("postgres:host=127.0.0.1 port={port} dbname=waiting_login user=me sslmode=disable");
    let down = "postgres:host=127.0.0.1 port=1 dbname=waiting_down user=me sslmode=disable";
    let mut s = world();
    for (layer, database) in s.map_mut().layers.iter_mut().zip([dsn.as_str(), dsn.as_str(), down]) {
        layer.source = Some(serde_json::from_value(json!({"postgis":{"database":database,"table":"roads","family":"Lines"}})).unwrap());
    }
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.run("connection.new", &json!({"kind":"postgres","name":"Production GIS","address":dsn})).unwrap();
    t.run("connection.new", &json!({"kind":"postgres","name":"Down","address":down})).unwrap();
    t.run("project.openText", &json!({"text":text})).unwrap();
    for layer in t.map().layers.iter().take(2) {
        // No password has been given: this exercises tokio-postgres's client-side config error,
        // before the later login attempts exercise the server's 28P01 response.
        assert!(layer.source.as_ref().unwrap().error.as_deref().unwrap().contains("password missing"));
        assert!(layer.source.as_ref().unwrap().login);
        assert_eq!(t.connections.for_layer(layer).unwrap().name, "Production GIS");
    }
    assert!(t.map().layers.iter().skip(3).all(|l| t.connections.for_layer(l).is_none()));
    let third = t.map().layers[2].source.as_ref().unwrap();
    assert!(third.error.is_some() && !third.login);
    assert!(t.notices.iter().any(|n| n.text.contains("2 layer(s)") && n.text.contains("Production GIS")));
    assert!(!t.notices.iter().any(|n| n.text.contains("Down")));
    let listed = t.run("connection.list", &Value::Null).unwrap();
    assert_eq!(listed["connections"][0]["waiting"], 2);
    assert!(listed["connections"][1].get("waiting").is_none());
    let result = t.run("connection.login", &json!({"id":"Production GIS","password":"wrong"})).unwrap();
    assert_eq!(result["reopened"], 0);
    assert_eq!(result["failed"], 2);
    assert!(t.map().layers.iter().take(2).all(|l| l.source.as_ref().unwrap().login));
    assert_eq!(t.run("connection.list", &Value::Null).unwrap()["connections"][0]["waiting"], 2);
    // Duplicate addresses have no inferred connection identity; either can be selected explicitly.
    t.run("connection.new", &json!({"kind":"postgres","name":"Same database","address":dsn})).unwrap();
    assert!(t.connections.for_layer(&t.map().layers[0]).is_none());
    let result = t.run("connection.login", &json!({"id":"Same database","password":"wrong"})).unwrap();
    assert_eq!(result["failed"], 2);
}

/// An autosaved recovery copy (#873) leaves out layer secrets as a save does, from a copy of the
/// project (the open one keeps them), and isn't registered as a file this process wrote: frequent
/// copies don't evict saved snapshots, and opening a copy's text restores no secret.
#[test]
fn recovery_copies_keep_no_layer_tokens_and_restore_none() {
    let mut s = world();
    let url = "https://gis.example/arcgis/rest/services/a/MapServer/tile/{z}/{y}/{x}?token=s3cret";
    s.run("map.addTiles", &json!({"url":url,"name":"Secured"})).unwrap();
    let text = s.project.clone().recovery_text().unwrap();
    assert!(!text.contains("s3cret") && text.contains("MapServer/tile/{z}/{y}/{x}"));
    assert!(s.map().tiles.iter().any(|t| t.url == url), "the open project keeps its token");
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text":text})).unwrap();
    assert!(t.map().tiles.iter().any(|t| t.url.contains("MapServer/tile")));
    assert!(!serde_json::to_string(&t.project).unwrap().contains("s3cret"));
}

#[test]
fn saved_projects_keep_no_layer_tokens() {
    let mut s = world();
    let url = "https://gis.example/arcgis/rest/services/a/MapServer/tile/{z}/{y}/{x}?token=s3cret-tile";
    // Its legend, built from the service's address, with the key in it too.
    let legend = "https://gis.example/wms?key=l3g-secret&SERVICE=WMS&REQUEST=GetLegendGraphic&LAYER=a";
    s.run("map.addTiles", &json!({"url":url,"name":"Secured","legend":legend})).unwrap();
    let layer = s.map().layers[0].id;
    s.map_mut().layers[0].dataset.source = Some("https://u:pw-secret@gis.example/f?f=json&access_token=tok2-secret".into());
    s.map_mut().service_groups.push(rustgis_map::ServiceGroup {
        id: 123,
        name: "Protected service".into(),
        url: "https://gis.example/wfs?key=k3y-secret&map=m".into(),
        kind: "wfs".into(),
        anonymous: false,
        expanded: true,
        children: vec![rustgis_map::ServiceChild {
            layer,
            collection: "roads".into(),
            source_url: "https://gis.example/roads?sig=x-secret&sv=1".into(),
        }],
    });
    let path = std::env::temp_dir().join(format!("rustgis-token-audit-{}.rgis", std::process::id()));
    let result = s.run("project.saveAs", &json!({"path":path})).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    for secret in ["s3cret-tile", "pw-secret@", "tok2-secret", "k3y-secret", "sig=x-secret", "l3g-secret"] {
        assert!(!text.contains(secret), "{secret} leaked into the file");
    }
    assert!(text.contains("MapServer/tile/{z}/{y}/{x}") && text.contains("map=m") && text.contains("REQUEST=GetLegendGraphic"));
    assert!(result["stripped"].as_u64().unwrap() >= 4);
    assert!(s.notices.iter().any(|n| n.text.contains("saved without their keys")));
    assert!(s.map().tiles.iter().any(|t| t.url == url));
    // Every kind of item file, each with something in the project to write.
    s.run("style.new", &json!({"layer": "Cities", "name": "Cities"})).unwrap();
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100}})).unwrap();
    s.run("task.new", &Value::Null).unwrap();
    s.run("model.new", &json!({"fromHistory": true})).unwrap();
    s.run("report.new", &json!({"layer": "Cities"})).unwrap();
    s.run("presentation.new", &Value::Null).unwrap();
    s.run("notebook.new", &Value::Null).unwrap();
    // Kinds that hold no layer addresses, or need more than the sample gives.
    let exempt = [
        ("ramps", "colour ramps hold no addresses"),
        ("dlPackage", "a trained model holds no addresses"),
        ("hostedImagery", "tiles rendered from a raster layer: pictures, not addresses"),
        ("linkChart", "needs relationships the sample lacks"),
        ("toneCurve", "a raster layer's tone curve: numbers, not addresses"),
    ];
    let mut report = Vec::new();
    for &(kind, _, _) in rustgis_engine::cmd::items::ITEMS {
        if exempt.iter().any(|(k, _)| *k == kind) {
            continue;
        }
        let bytes = match rustgis_engine::cmd::items::item_bytes(&mut s, kind, &Value::Null) {
            Ok((_, bytes)) => bytes,
            Err(e) => {
                report.push(format!("{kind}: {e}"));
                continue;
            }
        };
        let packaged = if bytes.starts_with(b"PK") {
            rustgis_data::zip::read_matching(&bytes, |_| true)
                .unwrap()
                .into_iter()
                .map(|(_, b)| String::from_utf8_lossy(&b).into_owned())
                .collect::<String>()
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        };
        for secret in ["s3cret-tile", "pw-secret@", "tok2-secret", "k3y-secret", "sig=x-secret", "l3g-secret"] {
            if packaged.contains(secret) {
                report.push(format!("{kind}: leaked {secret}"));
            }
        }
        if kind == "projectPackage" {
            // Even a hostile archive carrying the exact registered JSON must not restore it.
            let hostile = rustgis_data::zip::write(&[("exact.rgis".into(), text.as_bytes().to_vec())]).unwrap();
            let package_path = path.with_extension("rgispkg");
            std::fs::write(&package_path, hostile).unwrap();
            let mut opened = new_session(Project::default());
            opened.run("project.open", &json!({"path":package_path})).unwrap();
            assert!(!serde_json::to_string(&opened.project).unwrap().contains("s3cret-tile"));
            opened.run("project.openText", &json!({"text":text,"package":true})).unwrap();
            assert!(!serde_json::to_string(&opened.project).unwrap().contains("s3cret-tile"));
            std::fs::remove_file(package_path).unwrap();
        }
    }
    assert!(report.is_empty(), "{report:#?}");
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path":path})).unwrap();
    assert!(t.map().tiles.iter().any(|t| t.url == url));
    assert!(t.map().layers[0].dataset.source.as_deref().unwrap().contains("tok2-secret"));
    let modified = text.replace("\"name\":\"Secured\"", "\"name\":\"Secures\"");
    assert_ne!(text, modified);
    t.run("project.openText", &json!({"text":modified})).unwrap();
    let live = serde_json::to_string(&t.project).unwrap();
    for secret in ["s3cret-tile", "pw-secret@", "tok2-secret", "k3y-secret", "sig=x-secret"] {
        assert!(!live.contains(secret), "{secret} restored into a modified hostile file");
    }
    let public = url.split('?').next().unwrap();
    let mut hand = world();
    hand.run("map.addTiles", &json!({"url":public,"name":"Hand made"})).unwrap();
    t.run("project.openText", &json!({"text":serde_json::to_string(&hand.project).unwrap()})).unwrap();
    assert!(t.map().tiles.iter().any(|t| t.url == public));
    assert!(!serde_json::to_string(&t.project).unwrap().contains("s3cret-tile"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn connection_test_expands_xyz_templates() {
    let mut s = new_session(Project::default());
    for (kind, address, expected, zoom) in [
        ("service", "https://tiles.example/vt/lyrs=s&x={x}&y={y}&z={z}", "https://tiles.example/vt/lyrs=s&x=0&y=0&z=0", 0),
        ("wmts", "https://tiles.example/{z}/{x}/{y}.png", "https://tiles.example/0/0/0.png", 0),
        ("ogcapi", "https://tiles.example/tile.png?z={z}&x={x}&y={y}", "https://tiles.example/tile.png?z=0&x=0&y=0", 0),
        ("service", "https://{s}.tiles.example/{zoom}/{x}/{-y}.png", "https://a.tiles.example/0/0/0.png", 0),
        ("service", "https://tiles.example/{q}.jpg", "https://tiles.example/0.jpg", 1),
        ("service", "https://tiles.example/tile.jpg?tile={quadkey}", "https://tiles.example/tile.jpg?tile=0", 1),
    ] {
        let result = s.run("connection.test", &json!({"kind":kind,"address":address,"probe":true})).unwrap();
        assert_eq!(result["fetch"], expected, "{kind}");
        assert_eq!(result["tile"]["zoom"], zoom);
    }
    let ordinary = json!({"kind":"ogcapi","address":"https://tiles.example/collections#{z}/{x}/{y}","probe":true});
    assert_eq!(s.run("connection.test", &ordinary).unwrap()["fetch"], "https://tiles.example/collections?f=json");
}

#[test]
fn connection_xyz_kind_is_saved_detected_and_checked() {
    use rustgis_engine::connections::XYZ_ADDRESS;
    let mut s = new_session(Project::default());
    let url = "https://tiles.example/{z}/{x}/{y}.png";
    let added = s.run("connection.new", &json!({"kind":"xyz","address":url})).unwrap();
    assert_eq!(
        (added["kind"].as_str(), added["name"].as_str(), added["address"].as_str()),
        (Some("xyz"), Some("tiles.example"), Some(url))
    );
    // Detection: a service address that is a tile template is an XYZ connection; another isn't.
    let detected = s.run("connection.new", &json!({"kind":"service","address":"https://relief.example/{z}/{x}/{-y}.jpg"})).unwrap();
    assert_eq!(detected["kind"], "xyz");
    let quadkeys = s.run("connection.new", &json!({"kind":"service","address":"https://aerial.example/t/{q}.jpg"})).unwrap();
    assert_eq!(quadkeys["kind"], "xyz");
    let capabilities = s.run("connection.new", &json!({"kind":"service","address":"https://maps.example/wms"})).unwrap();
    assert_eq!(capabilities["kind"], "service");
    // An address that isn't a tile template is refused, on saving and on editing.
    for address in ["https://maps.example/wms", "https://tiles.example/{z}/{x}.png"] {
        assert_eq!(s.run("connection.new", &json!({"kind":"xyz","address":address})).unwrap_err(), XYZ_ADDRESS, "{address}");
    }
    let ftp = s.run("connection.new", &json!({"kind":"xyz","address":"ftp://tiles.example/{z}/{x}/{y}.png"})).unwrap_err();
    assert!(ftp.contains("http:// or https://"), "{ftp}");
    let edited = s.run("connection.edit", &json!({"id":added["id"],"address":"https://maps.example/wms"})).unwrap_err();
    assert_eq!(edited, XYZ_ADDRESS);
    assert_eq!(s.connections.find(added["id"].as_str().unwrap()).unwrap().address, url, "a refused edit changes nothing");
    let listed = s.run("connection.list", &json!({"kind":"xyz"})).unwrap();
    assert_eq!(listed["connections"].as_array().unwrap().len(), 3);
    // A query login's key is left out of the template and given to connection.login, as for a service.
    let keyed = s
        .run("connection.new", &json!({"kind":"xyz","address":"https://keyed.example/{z}/{x}/{y}.png?api_key=zqxyzsecret757","auth":"query","keyName":"api_key"}))
        .unwrap();
    assert_eq!(keyed["address"], "https://keyed.example/{z}/{x}/{y}.png");
    assert!(!s.connections.to_json().contains("zqxyzsecret757"));
}

#[test]
fn connection_xyz_decodes_percent_encoded_placeholders_with_a_notice() {
    use rustgis_engine::connections::XYZ_ADDRESS;
    let mut s = new_session(Project::default());

    // Encoded OSM template for kind xyz → stored decoded, one factual notice, not marked stripped.
    let mark = s.notice_mark();
    let encoded = "https://tile.openstreetmap.org/%7Bz%7D/%7Bx%7D/%7By%7D.png";
    let added = s.run("connection.new", &json!({"kind": "xyz", "address": encoded, "name": "OSM"})).unwrap();
    assert_eq!(added["kind"], "xyz");
    assert_eq!(added["address"], "https://tile.openstreetmap.org/{z}/{x}/{y}.png");
    assert!(added.get("stripped").is_none());
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(!notices[0].error);
    assert_eq!(notices[0].text, "'OSM': read %7Bz%7D/%7Bx%7D/%7By%7D in the address as {z}/{x}/{y}");

    // Query string percent-encoding is preserved when decoding braces.
    let mark = s.notice_mark();
    let with_query = "https://tiles.example/%7bz%7d/%7bx%7d/%7by%7d.png?style=a%2Bb";
    let kept = s.run("connection.new", &json!({"kind": "xyz", "address": with_query, "name": "Styled"})).unwrap();
    assert_eq!(kept["address"], "https://tiles.example/{z}/{x}/{y}.png?style=a%2Bb");
    assert_eq!(s.notices_since(mark).len(), 1);

    // Auto-detected `service` kind with encoded XYZ placeholders becomes `xyz` with decoded address.
    let mark = s.notice_mark();
    let detected =
        s.run("connection.new", &json!({"kind": "service", "address": "https://relief.example/%7Bz%7D/%7Bx%7D/%7B-y%7D.jpg"})).unwrap();
    assert_eq!(detected["kind"], "xyz");
    assert_eq!(detected["address"], "https://relief.example/{z}/{x}/{-y}.jpg");
    assert_eq!(s.notices_since(mark).len(), 1);

    // Clean template → no notice.
    let mark = s.notice_mark();
    s.run("connection.new", &json!({"kind": "xyz", "address": "https://clean.example/{z}/{x}/{y}.png"})).unwrap();
    assert!(s.notices_since(mark).is_empty());

    // Mixed literal `{z}` and `%7B`, or incomplete encoded template → refused with XYZ_ADDRESS and no decode notice.
    for bad in ["https://tiles.example/{z}/%7Bx%7D/%7By%7D.png", "https://tiles.example/%7Bz%7D/%7Bx%7D.png"] {
        let mark = s.notice_mark();
        assert_eq!(s.run("connection.new", &json!({"kind": "xyz", "address": bad})).unwrap_err(), XYZ_ADDRESS, "{bad}");
        assert!(s.notices_since(mark).iter().all(|n| n.error), "{:?}", s.notices_since(mark));
    }

    // Non-xyz connection leaves `%7B…%7D` untouched with no notice.
    let mark = s.notice_mark();
    let wms_url = "https://maps.example/wms?tag=%7Bz%7D";
    let wms = s.run("connection.new", &json!({"kind": "wms", "address": wms_url})).unwrap();
    assert_eq!(wms["address"], wms_url);
    assert!(s.notices_since(mark).is_empty());

    // Editing an xyz connection with encoded braces also decodes and notifies once.
    let mark = s.notice_mark();
    let edited = s.run("connection.edit", &json!({"id": added["id"], "address": "https://aerial.example/%7Bq%7D.jpg"})).unwrap();
    assert_eq!(edited["address"], "https://aerial.example/{q}.jpg");
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].text, "'OSM': read %7Bq%7D in the address as {q}");

    // Unsaved `connection.test` probe expands an encoded xyz template cleanly.
    let probed = s.run("connection.test", &json!({"kind": "xyz", "address": encoded, "probe": true})).unwrap();
    assert_eq!(probed["fetch"], "https://tile.openstreetmap.org/0/0/0.png");
}

#[test]
fn connection_xyz_browses_to_its_tiles_and_adds_them_with_its_login() {
    let mut s = new_session(Project::default());
    let url = "https://keyed.example/{z}/{x}/{y}.png";
    let c = s.run("connection.new", &json!({"kind":"xyz","address":url,"name":"Relief","auth":"query","keyName":"api_key"})).unwrap();
    let id = c["id"].as_str().unwrap().to_string();
    let mark = s.notice_mark();
    // Browsing reads nothing: the app has no address to fetch.
    let probe = s.run("connection.browse", &json!({"id":id,"probe":true})).unwrap();
    assert_eq!(probe["fetch"], Value::Null);
    let listed = s.run("connection.browse", &json!({"id":id})).unwrap();
    let children = listed["children"].as_array().unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!((children[0]["name"].as_str(), children[0]["what"].as_str()), (Some("Relief"), Some("map")));
    let add = &children[0]["add"];
    assert_eq!(add["command"], "map.addTiles");
    assert_eq!(add["params"], json!({"url":url,"name":"Relief","overlay":true,"connection":id}));
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    // An XYZ connection has no other node.
    let node = json!({"id":id,"node":"service:auto:https://keyed.example/wms"});
    assert!(s.run("connection.browse", &node).is_err());
    // Without a login it adds nothing; logged in, its add command adds the tiles, recording the
    // connection whose login reads them (the key stays out of the layer).
    let before = s.map().tiles.len();
    assert!(s.run("map.addTiles", &add["params"]).unwrap_err().contains("login is required"));
    assert_eq!(s.map().tiles.len(), before);
    s.run("connection.login", &json!({"id":id,"apiKey":"zqxyzkey757"})).unwrap();
    s.run("map.addTiles", &add["params"]).unwrap();
    assert_eq!(s.map().tiles.len(), before + 1);
    let t = s.map().tiles.iter().find(|t| t.name == "Relief").unwrap();
    assert!(t.url.ends_with(&format!(":{url}")), "read through the connection's login: {}", t.url);
    assert_eq!((t.connection.as_str(), t.overlay), (id.as_str(), true));
    assert!(!s.run("map.tiles", &json!({})).unwrap().to_string().contains("zqxyzkey757"));
    // Vector tiles are listed as such.
    let vector = s.run("connection.new", &json!({"kind":"xyz","address":"https://vt.example/{z}/{x}/{y}.pbf"})).unwrap();
    let listed = s.run("connection.browse", &json!({"id":vector["id"]})).unwrap();
    assert_eq!(listed["children"][0]["what"], "vectorTiles");
}

#[test]
fn connection_with_a_tile_template_browses_to_its_tiles_whatever_its_kind() {
    let mut s = new_session(Project::default());
    let url = "https://tiles.example/wmts/{z}/{x}/{y}.png";
    // A WMTS connection given its tiles' address, and one saved as a detected service before the
    // xyz kind: neither asks a tile template for a capabilities document.
    let wmts = s.run("connection.new", &json!({"kind":"wmts","address":url})).unwrap();
    let (legacy, _) = s
        .connections
        .add(rustgis_engine::connections::Connection { kind: "service".into(), address: url.into(), ..Default::default() }, false)
        .unwrap();
    assert_eq!(legacy.kind, "service", "a saved definition keeps its kind");
    for id in [wmts["id"].as_str().unwrap(), legacy.id.as_str()] {
        assert_eq!(s.run("connection.browse", &json!({"id":id,"probe":true})).unwrap()["fetch"], Value::Null);
        let listed = s.run("connection.browse", &json!({"id":id})).unwrap();
        assert_eq!(listed["children"][0]["add"]["params"]["url"], url);
    }
    // Clean input browses as before: a capabilities address is read for a WMTS connection.
    let plain = s.run("connection.new", &json!({"kind":"wmts","address":"https://tiles.example/wmts"})).unwrap();
    let probe = s.run("connection.browse", &json!({"id":plain["id"],"probe":true})).unwrap();
    assert!(probe["fetch"].as_str().unwrap().contains("GetCapabilities"), "{probe}");
}

#[test]
fn connection_xyz_default_name_and_path_key_notice() {
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    let url = "https://tiles.example/{z}/{x}/{y}.png";
    let added = s.run("connection.new", &json!({"kind":"service","address":url})).unwrap();
    assert_eq!(added["name"], "tiles.example");
    let subdomains = "https://{s}.basemaps.example/{z}/{x}/{y}.png";
    let added = s.run("connection.new", &json!({"kind":"service","address":subdomains})).unwrap();
    assert_eq!(added["name"], "basemaps.example");
    assert_eq!(added["address"], subdomains);
    assert!(s.notices_since(mark).is_empty());
    let with_key = "https://tiles.example/services;key=fixture/tiles/{z}/{x}/{y}.png";
    let added = s.run("connection.new", &json!({"kind":"service","address":with_key,"name":"Relief"})).unwrap();
    assert_eq!(added["name"], "Relief");
    assert_eq!(added["address"], with_key);
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.text.contains("URL path is saved as typed")));
    assert!(notices.iter().all(|n| !n.text.contains("fixture")));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn connection_test_fetches_one_xyz_tile_with_the_selected_login() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let png = tiny_skia::Pixmap::new(1, 1).unwrap().encode_png().unwrap();
    for (status, body, expected) in [
        ("200 OK", png.as_slice(), Ok("received")),
        ("204 No Content", &[][..], Ok("missing")),
        ("404 Not Found", &[][..], Ok("missing")),
        ("401 Unauthorized", &[][..], Err("http status: 401")),
        ("200 OK", b"<html>Login required</html>", Err("not a usable tile")),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = body.to_vec();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let (stream, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(2)); // test-wait: pace accepts until the fixture deadline
                    }
                    Err(e) => panic!("sample request did not reach the fixture: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() != 0 && line != "\r\n" {
                line.clear();
            }
            let mut stream = reader.into_inner();
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(&body).unwrap();
            request
        });
        let mut s = new_session(Project::default());
        let url = format!("http://127.0.0.1:{port}/services;key=xyz-path-fixture/{{z}}/{{x}}/{{y}}.png");
        let c = s.run("connection.new", &json!({"kind":"service","address":url,"auth":"query","keyName":"rg_xyz_key"})).unwrap();
        let params = json!({"id":c["id"],"apiKey":"sample+key","allowInsecure":true});
        let mark = s.notice_mark();
        let result = s.run("connection.test", &params);
        match expected {
            Ok(expected) => assert_eq!(result.unwrap()["result"], json!({"kind":"xyz","tile":[0,0,0],"status":expected})),
            Err(expected) => {
                let error = result.unwrap_err();
                assert!(error.contains(expected) && !error.contains("sample") && !error.contains("xyz-path-fixture"), "{error}");
                let history = s.diagnostics.report(rustgis_data::diagnostics::Filter::All);
                assert!(history.contains(expected), "{history}");
                for key in ["xyz-path-fixture", "sample+key", "sample%2Bkey"] {
                    assert!(!history.contains(key), "{history}");
                }
            }
        }
        for notice in s.notices_since(mark) {
            for key in ["xyz-path-fixture", "sample+key", "sample%2Bkey"] {
                assert!(!notice.text.contains(key), "{notice:?}");
            }
        }
        assert_eq!(server.join().unwrap(), "GET /services;key=xyz-path-fixture/0/0/0.png?rg_xyz_key=sample%2Bkey HTTP/1.1\r\n");
    }
}

#[test]
fn connection_xyz_test_refuses_a_text_answer_and_an_unexpanded_placeholder() {
    use rustgis_engine::connections::tile_test::{TEXT_ANSWER, UNEXPANDED};
    let mut s = new_session(Project::default());
    let answer = json!({"kind":"service","address":"https://tiles.example/{z}/{x}/{y}.png","answer":"<html></html>"});
    let text = s.run("connection.test", &answer).unwrap_err();
    assert_eq!(text, TEXT_ANSWER);
    let unknown = json!({"kind":"service","address":"https://tiles.example/{z}/{x}/{y}/{foo}.png","probe":true});
    let unexpanded = s.run("connection.test", &unknown).unwrap_err();
    assert_eq!(unexpanded, UNEXPANDED);
    // Clean input still passes: the same template without the unknown placeholder probes.
    let clean = json!({"kind":"service","address":"https://tiles.example/{z}/{x}/{y}.png","probe":true});
    assert_eq!(s.run("connection.test", &clean).unwrap()["tile"]["zoom"], 0);
}

/// A DXF drawing through the commands: read natively (not through GDAL) by path and upload, its
/// own layers listed and picked with "layer", and its coordinates converted with "crs".
#[test]
fn dxf_drawings_by_path_and_upload() {
    use base64::Engine;
    let pairs: &[(i32, &str)] = &[
        (0, "SECTION"),
        (2, "ENTITIES"),
        (0, "LINE"),
        (8, "Roads"),
        (10, "500000"),
        (20, "4649776"),
        (11, "500100"),
        (21, "4649776"),
        (0, "POINT"),
        (8, "Wells"),
        (10, "500050"),
        (20, "4649800"),
        (0, "TEXT"),
        (8, "Wells"),
        (10, "500050"),
        (20, "4649800"),
        (1, "W1"),
        (0, "ENDSEC"),
        (0, "EOF"),
    ];
    let text: String = pairs.iter().map(|(c, v)| format!("{c:>3}\n{v}\n")).collect();
    assert!(!rustgis_data::source::gdal::is_gdal_name("site.dxf"));
    let dir = std::env::temp_dir().join(format!("rustgis-dxf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("site.dxf");
    std::fs::write(&path, &text).unwrap();
    let path = path.display().to_string();
    let mut s = new_session(Project::default());
    let listed = s.run("info.fileLayers", &json!({"path": path})).unwrap();
    assert_eq!(listed, json!({"count": 2, "layers": ["Roads", "Wells"]}));
    // Converted from UTM 33N: the line runs east from 15° E, 42° N.
    let r = s.run("layer.addData", &json!({"path": path, "crs": "EPSG:32633"})).unwrap();
    let mut names: Vec<String> = s.map().layers.iter().map(|l| l.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["site lines", "site points"], "{r}");
    let e = s.map().layer_by_name("site lines").unwrap().extent();
    assert!((e.min_x - 15.0).abs() < 1e-6 && (e.min_y - 42.0).abs() < 0.01, "{e:?}");
    // The desktop read-ahead consumes the same options and lands the parsed layers.
    let mut ahead_session = new_session(Project::default());
    let params = json!({"path": path, "crs": "EPSG:32633", "layer": "roads", "blocks": false});
    let ahead = rustgis_engine::cmd::reads::read_ahead(&mut ahead_session, "layer.addData", &params).unwrap();
    assert!(ahead.reads());
    let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
    rustgis_engine::cmd::reads::read_land(&mut ahead_session, read).unwrap();
    assert_eq!(ahead_session.map().layers.len(), 1);
    assert_eq!(ahead_session.map().layers[0].extent(), e);
    // One DXF layer, by its name.
    let mut t = new_session(Project::default());
    t.run("layer.addData", &json!({"path": path, "layer": "wells", "crs": "EPSG:32633"})).unwrap();
    let only: Vec<String> = t.map().layers.iter().map(|l| l.name.clone()).collect();
    assert_eq!(only, ["site points"]);
    assert_eq!(t.map().layers[0].dataset.features.len(), 2);
    assert!(t.run("layer.addData", &json!({"path": path, "layer": "nope"})).unwrap_err().contains("nothing drawn on layer 'nope'"));
    // Without "crs" the coordinates are kept, and the user is told.
    let mut u = new_session(Project::default());
    u.run("layer.addDataBytes", &json!({"fileName": "upload.dxf", "data": base64::engine::general_purpose::STANDARD.encode(&text)}))
        .unwrap();
    assert_eq!(u.map().layers.len(), 2);
    assert!(u.notices.iter().any(|n| n.text.contains("doesn't say its coordinate system")), "{:?}", u.notices);
    assert!(u.run("layer.addDataBytes", &json!({"fileName": "bad.dxf", "data": "AAAA"})).is_err());
    // Blocks (图块) are drawn unless "blocks" says not to: what is left out is counted.
    let blocked = "  0\nSECTION\n  2\nBLOCKS\n  0\nBLOCK\n  2\nB\n  0\nPOINT\n 10\n1\n 20\n1\n  0\nENDBLK\n  0\nENDSEC\n  0\nSECTION\n  2\nENTITIES\n  0\nINSERT\n  2\nB\n 10\n5\n 20\n5\n  0\nLINE\n  8\nRoads\n 10\n0\n 20\n0\n 11\n1\n 21\n0\n  0\nENDSEC\n  0\nEOF\n";
    let mut v = new_session(Project::default());
    v.run("layer.addDataText", &json!({"fileName": "blocks.dxf", "text": blocked})).unwrap();
    assert_eq!(v.map().layers.len(), 2, "the block's point and the line");
    let mut w = new_session(Project::default());
    w.run("layer.addDataText", &json!({"fileName": "blocks.dxf", "text": blocked, "blocks": false})).unwrap();
    let names: Vec<String> = w.map().layers.iter().map(|l| l.name.clone()).collect();
    assert_eq!(names, ["blocks lines"], "the line only");
    assert!(w.notices.iter().any(|n| n.text.contains("1 inserted blocks")), "{:?}", w.notices);
    // The text adapter must reject oversized drawings before parsing their records.
    let oversized = " ".repeat(1 << 20);
    let error = rustgis_data::io::with_max_bytes(1 << 19, || {
        s.run("layer.addDataText", &json!({"fileName": "large.dxf", "text": oversized})).unwrap_err()
    });
    assert!(error.contains("too large"), "{error}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Overture and Source Cooperative refuse what they can't read before asking anything of the
/// network (their answers are read by the catalog modules' own tests).
#[test]
fn catalog_commands_refuse_bad_parameters() {
    let mut s = new_session(Project::default());
    for bad in [
        json!({}),
        json!({"theme": "roads"}),
        json!({"theme": "buildings", "type": "segment"}),
        json!({"theme": "buildings", "release": "../x"}),
        json!({"theme": "buildings", "bbox": [1, 2, 3]}),
        json!({"theme": "buildings", "bbox": [10, 50, 0, 40]}),
        json!({"theme": "buildings", "bbox": "everywhere"}),
    ] {
        assert!(s.run("overture.add", &bad).is_err(), "{bad}");
    }
    for bad in [
        json!({}),
        json!({"account": "giswqs"}),
        json!({"account": "../etc", "product": "p"}),
        json!({"account": "a", "product": "p", "path": "../../x/"}),
    ] {
        assert!(s.run("sourcecoop.list", &bad).is_err(), "{bad}");
    }
    assert!(s.run("sourcecoop.products", &json!({"account": "a/b"})).is_err());
    assert!(s.map().layers.is_empty() && s.map().tiles.is_empty());
}

/// A plugin's command in the app leaves each Overture file to the app (`layer.addUrl`'s pending
/// answer): `overture.add` says so, instead of answering an empty list of layers (#2677).
#[test]
fn overture_files_a_plugin_command_leaves_to_the_app_answer_pending() {
    let home = "https://overturemaps-us-west-2.s3.amazonaws.com/release/2026-11-18.0/theme=buildings/type=building";
    let urls = [format!("{home}/part-0.parquet"), format!("{home}/part-1.parquet")];
    let mut s = new_session(Project::default());
    let r = s.run_leaving_downloads("overture.add", &json!({"theme": "buildings", "files": urls})).unwrap();
    assert_eq!(r["pending"], true, "{r}");
    assert_eq!((&r["files"], &r["layers"]), (&json!(2), &json!([])), "{r}");
    assert!(s.map().layers.is_empty());
    // Both files are asked for, named as the synchronous add names them; nothing was fetched.
    let asked = s.take_url_requests();
    let named: Vec<(&str, &str)> =
        asked.iter().map(|q| (q.params()["url"].as_str().unwrap_or_default(), q.params()["name"].as_str().unwrap_or_default())).collect();
    assert_eq!(named, [(urls[0].as_str(), "Overture building (1/2)"), (urls[1].as_str(), "Overture building (2/2)")]);
}

/// World files (#2075): a JPEG a `.jgw` and a `.prj` place opens as a placed raster, not a photo;
/// a camera JPEG with a stray world file and no `.prj` stays a photo; `"as": "scan"` ignores the
/// world file, and a scan reopened from a project stays one.
#[test]
fn a_jpeg_with_a_world_file_opens_placed_not_as_a_photo() {
    use rustgis_data::photo;
    let dir = std::env::temp_dir().join(format!("rustgis-jgw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = |f: &str| dir.join(f).display().to_string();
    image::RgbImage::from_pixel(8, 4, image::Rgb([200, 100, 50])).save(dir.join("aerial.jpg")).unwrap();
    std::fs::write(dir.join("aerial.jgw"), "0.25\n0\n0\n-0.25\n-96.875\n33.125\n").unwrap();
    std::fs::write(
        dir.join("aerial.prj"),
        r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#,
    )
    .unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path("aerial.jpg")})).unwrap();
    assert!(s.map().layer_by_name("Photos").is_none());
    let l = s.map().layer_by_name("aerial").unwrap();
    let r = l.raster.as_ref().and_then(|r| r.preview_ok("test fixture")).unwrap();
    assert!(r.georeferenced);
    let e = r.extent();
    assert!((e.min_x + 97.0).abs() < 1e-9 && (e.max_y - 33.25).abs() < 1e-9, "{e:?}");

    // A camera's photo with a stray world file and no `.prj` stays a photo, at its GPS position.
    std::fs::write(dir.join("camera.jpg"), photo::example(true, (43.4674, "N"), (11.8851, "E"))).unwrap();
    std::fs::write(dir.join("camera.wld"), "1\n0\n0\n-1\n0\n0\n").unwrap();
    s.run("layer.addData", &json!({"path": path("camera.jpg")})).unwrap();
    assert_eq!(s.map().layer_by_name("Photos").map(|l| l.dataset.features.len()), Some(1));

    // As a scan, the world file is passed over; the project reopens it as one.
    let mut t = new_session(Project::default());
    t.run("layer.addData", &json!({"path": path("aerial.jpg"), "as": "scan", "name": "scan"})).unwrap();
    // (Laid over a placement, and georeferenced or not.)
    let scan = |t: &Session| {
        t.map()
            .layer_by_name("scan")
            .and_then(|l| l.raster.as_ref())
            .map(|r| (r.placement.is_some(), r.preview_ok("test fixture").map(|d| d.georeferenced)))
    };
    assert_eq!(scan(&t), Some((true, Some(false))));
    let text = serde_json::to_string(&t.project).unwrap();
    let mut u = new_session(Project::default());
    u.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(scan(&u), Some((true, Some(false))));

    // A picture that opened without coordinates for want of a .prj reopens as it was added, laid
    // over the view: a .prj that turns up later doesn't move it (the notice says to add it again).
    image::GrayImage::from_pixel(4, 2, image::Luma([7])).save(dir.join("plan.png")).unwrap();
    std::fs::write(dir.join("plan.pgw"), "0.5\n0\n0\n-0.5\n10.25\n49.75\n").unwrap();
    let mut v = new_session(Project::default());
    v.run("layer.addData", &json!({"path": path("plan.png")})).unwrap();
    let plan = |v: &Session| {
        v.map()
            .layer_by_name("plan")
            .and_then(|l| l.raster.as_ref())
            .map(|r| (r.placement.is_some(), r.preview_ok("test fixture").map(|d| d.georeferenced)))
    };
    assert_eq!(plan(&v), Some((true, Some(false))));
    assert!(v.notices.iter().any(|n| n.text.contains("add it again")), "the missing .prj is said");
    let text = serde_json::to_string(&v.project).unwrap();
    std::fs::copy(dir.join("aerial.prj"), dir.join("plan.prj")).unwrap();
    let mut w = new_session(Project::default());
    w.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(plan(&w), Some((true, Some(false))));
    // Added now, it is placed; a project that kept it placed still opens it when the .prj is
    // gone, and says it has no coordinates now, rather than drawing it near 0°, 0° without a word.
    let mut z = new_session(Project::default());
    z.run("layer.addData", &json!({"path": path("plan.png")})).unwrap();
    assert_eq!(plan(&z), Some((false, Some(true))));
    let text = serde_json::to_string(&z.project).unwrap();
    std::fs::remove_file(dir.join("plan.prj")).unwrap();
    let mut gone = new_session(Project::default());
    gone.run("project.openText", &json!({"text": text})).unwrap();
    let lost =
        gone.map().layer_by_name("plan").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture")).map(|d| d.lost.clone());
    assert!(lost.as_ref().is_some_and(|l| l.iter().any(|m| m.contains("no coordinates now"))), "{lost:?}");
    std::fs::copy(dir.join("aerial.prj"), dir.join("plan.prj")).unwrap();

    // A GeoTIFF added as a scan reopens as one, without its own coordinates.
    let placed = rustgis_data::raster::read_path(&dir.join("plan.png")).unwrap();
    rustgis_data::raster::cogwrite::write_file(&placed, 0, &dir.join("tagged.tif")).unwrap();
    let mut x = new_session(Project::default());
    x.run("layer.addData", &json!({"path": path("tagged.tif"), "as": "scan"})).unwrap();
    let tagged = |x: &Session| {
        x.map().layer_by_name("tagged").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture")).map(|d| d.georeferenced)
    };
    assert_eq!(tagged(&x), Some(false));
    let text = serde_json::to_string(&x.project).unwrap();
    let mut y = new_session(Project::default());
    y.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(tagged(&y), Some(false));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Geotagged photos: a folder of them becomes a point layer with each photo's time, camera and
/// thumbnail; photos without a position are named, not added; an upload joins the Photos layer;
/// a project keeps the thumbnails.
#[test]
fn geotagged_photos_become_a_photo_layer() {
    use base64::Engine;
    use rustgis_data::photo;
    let dir = std::env::temp_dir().join(format!("rustgis-photos-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.jpg"), photo::example(true, (43.4674, "N"), (11.8851, "E"))).unwrap();
    std::fs::write(dir.join("b.JPEG"), photo::example(false, (43.4671, "N"), (11.8853, "E"))).unwrap();
    // A JPEG without EXIF, and a file that isn't a photo.
    std::fs::write(dir.join("plain.jpg"), b"\xFF\xD8\xFF\xD9").unwrap();
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();
    let mut s = new_session(Project::default());
    let r = s.run("layer.addPhotos", &json!({"folder": dir.display().to_string()})).unwrap();
    assert_eq!((r["photos"].as_u64(), r["skipped"].as_u64()), (Some(2), Some(1)), "{r}");
    assert!(s.notices.iter().any(|n| n.text.contains("plain.jpg")), "the photo without EXIF is named");
    let l = s.map().layer_by_name("Photos").unwrap();
    assert!(photo::is_photo_layer(&l.dataset));
    let f = &l.dataset.features[0];
    assert_eq!(f.attrs[0], rustgis_data::Value::Text("a".into()));
    assert_eq!(f.attrs[2], rustgis_data::Value::Text("2008-10-22 16:29:49".into()));
    assert!(matches!(&f.attrs[6], rustgis_data::Value::Text(t) if t.starts_with("data:image/jpeg;base64,")));
    // An upload (the web app's way, one file at a time) joins the Photos layer.
    let one = base64::engine::general_purpose::STANDARD.encode(photo::example(true, (43.468, "N"), (11.881, "E")));
    s.run("layer.addDataBytes", &json!({"fileName": "c.jpg", "data": one})).unwrap();
    assert_eq!(s.map().layers.iter().filter(|l| l.name == "Photos").count(), 1);
    assert_eq!(s.map().layer_by_name("Photos").unwrap().dataset.features.len(), 3);
    // So does a photo added by its path.
    s.run("layer.addData", &json!({"path": dir.join("a.jpg").display().to_string()})).unwrap();
    assert_eq!(s.map().layer_by_name("Photos").unwrap().dataset.features.len(), 4);
    // The project keeps them, thumbnails and all.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let again = t.map().layer_by_name("Photos").unwrap();
    assert_eq!(again.dataset.features.len(), 4);
    assert!(photo::is_photo_layer(&again.dataset));
    // Nothing to add: an error, and nothing added.
    assert!(s.run("layer.addPhotos", &json!({})).is_err());
    assert!(s.run("layer.addPhotos", &json!({"paths": [dir.join("plain.jpg").display().to_string()]})).is_err());
    // Joining a layer one photo short of full: the first photo by name is added, the rest are
    // left out (and never read), and the map zooms to the photo added, not the far-off one.
    let near = dir.join("near-full");
    std::fs::create_dir_all(&near).unwrap();
    std::fs::write(near.join("b-far.jpg"), photo::example(true, (10.0, "S"), (50.0, "W"))).unwrap();
    std::fs::write(near.join("a-near.jpg"), photo::example(true, (43.4674, "N"), (11.8851, "E"))).unwrap();
    let id = s.map().layer_by_name("Photos").unwrap().id;
    let l = s.map_mut().layer_mut(id).unwrap();
    let first = l.dataset.features[0].clone();
    while l.dataset.features.len() < photo::MAX_PHOTOS - 1 {
        l.dataset.push(first.geometry.clone(), first.attrs.clone());
    }
    let r = s.run("layer.addPhotos", &json!({"folder": near.display().to_string()})).unwrap();
    assert_eq!((r["photos"].as_u64(), r["skipped"].as_u64()), (Some(1), Some(1)), "{r}");
    let l = s.map().layer_by_name("Photos").unwrap();
    assert_eq!(l.dataset.features.len(), photo::MAX_PHOTOS);
    assert_eq!(l.dataset.features.last().unwrap().attrs[0], rustgis_data::Value::Text("a-near".into()));
    let c = rustgis_geom::merc_to_lonlat(s.map().camera.center);
    assert!((c.x - 11.8851).abs() < 0.01 && (c.y - 43.4674).abs() < 0.01, "zoomed to {c:?}");
    // Full: nothing more is added, and that's said.
    let r = s.run("layer.addPhotos", &json!({"folder": near.display().to_string()}));
    assert!(r.is_err_and(|e| e.contains("up to")));
    assert_eq!(s.map().layer_by_name("Photos").unwrap().dataset.features.len(), photo::MAX_PHOTOS);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn adding_a_photo_upgrades_an_older_photo_layer_and_undo_restores_it() {
    use base64::Engine;
    use rustgis_data::photo;

    let upload = |name: &str, le: bool| {
        let data = base64::engine::general_purpose::STANDARD.encode(photo::example(le, (43.4674, "N"), (11.8851, "E")));
        json!({"fileName": name, "data": data})
    };
    let mut original = new_session(Project::default());
    original.run("layer.addDataBytes", &upload("first.jpg", true)).unwrap();
    let layer_id = original.map().layer_by_name("Photos").unwrap().id;
    let ds = &mut original.map_mut().layer_mut(layer_id).unwrap().dataset;
    for column in (7..ds.fields.len()).rev() {
        ds.features.remove_column(column);
        ds.fields.pop();
    }
    let legacy_fields = ds.fields.clone();
    let text = serde_json::to_string(&original.project).unwrap();
    let mut s = new_session(Project::default());
    s.run("project.openText", &json!({"text": text})).unwrap();
    let previous = &s.map().layer(layer_id).unwrap().dataset;
    assert_eq!(previous.fields, legacy_fields);
    assert!(photo::is_photo_layer(previous), "the old schema still identifies Photos");
    let old_row = previous.features.row(0).unwrap().to_feature();

    let undo_before = s.undo_depth();
    s.run("layer.addDataBytes", &upload("next.jpg", false)).unwrap();
    assert_eq!(s.undo_depth(), undo_before + 1, "schema upgrade and added photo make one Undo step");
    let layer = s.map().layer(layer_id).unwrap();
    assert_eq!(layer.dataset.fields, photo::fields());
    assert_eq!(layer.dataset.features.len(), 2);
    let kept = layer.dataset.features.row(0).unwrap().to_feature();
    assert_eq!(kept.id, old_row.id);
    assert_eq!(kept.geometry, old_row.geometry);
    assert_eq!(kept.attrs.get(..7), old_row.attrs.get(..7));
    assert_eq!(kept.attrs.get(7), Some(&rustgis_data::Value::Null));
    assert_eq!(kept.attrs.get(8), Some(&rustgis_data::Value::Null));

    s.run("edit.undo", &json!({})).unwrap();
    let undone = s.map().layer(layer_id).unwrap();
    assert_eq!(undone.dataset.fields, legacy_fields);
    assert_eq!(undone.dataset.features.len(), 1);
    assert_eq!(undone.dataset.features.row(0).unwrap().to_feature(), old_row);

    s.run("edit.redo", &json!({})).unwrap();
    let restored = &s.map().layer(layer_id).unwrap().dataset;
    assert_eq!(restored.fields, photo::fields());
    assert_eq!(restored.features.len(), 2);
    assert_eq!(restored.features.row(0).unwrap().to_feature(), kept);
}

#[test]
fn needs_input_reads_descriptions() {
    use rustgis_engine::needs_input;
    assert!(!needs_input("{}"));
    assert!(!needs_input(r#"{"layer"?, "name"?: text}"#));
    assert!(needs_input(r#"{"layer": raster, "points"?: [[column, row, lon, lat], …]}"#));
    assert!(needs_input(r#"{"path": folder | "url": "https://…", "name"?: text}"#));
    assert!(needs_input(r#"{"url": "https://…/x.json?f=json"}"#));
    assert!(!needs_input(r#"{"steps"?: [{"required": value}], "url"?: "https://…/?q=x"}"#));
    assert!(needs_input("a GeoJSON text: {type: …}"));
    assert!(!needs_input("a GeoJSON text"));
    assert!(needs_input("a service URL: https://…/query?f=json"));
    let s = new_session(Project::default());
    assert!(s.registry.get("raster.georeference").is_some_and(rustgis_engine::CommandSpec::needs_input));
    assert!(s.registry.get("map.zoomIn").is_some_and(|c| !c.needs_input()));
    // One of the two it takes, so a shortcut alone can't run it.
    assert!(s.registry.get("layer.blend").is_some_and(rustgis_engine::CommandSpec::needs_input));
}

/// A description splits into one entry per parameter, for help that lists them (#662): commas
/// inside quotes, parentheses, brackets or braces stay in their entry.
#[test]
fn param_list_splits_a_description_into_entries() {
    use rustgis_engine::{Param, param_list};
    let desc =
        r#"{"layer"?, "class"?: name (none: the Default class, by whatever name it has), "steps"?: [{"tool": id}, …], "where": "a, b"}"#;
    let list = param_list(desc).unwrap();
    let keys: Vec<(&str, bool)> = list.iter().map(|p| (p.key, p.optional)).collect();
    assert_eq!(keys, [("layer", true), ("class", true), ("steps", true), ("where", false)]);
    assert_eq!(list[1].text, r#""class"?: name (none: the Default class, by whatever name it has)"#);
    assert_eq!(param_list("{}"), Some(Vec::<Param>::new()));
    // An escaped quote (a plugin's description may have one) doesn't end a value early.
    let escaped = param_list(r#"{"title"?: "a \"quoted, word\"", "n": number}"#).unwrap();
    assert_eq!(escaped.iter().map(|p| p.key).collect::<Vec<_>>(), ["title", "n"]);
    // Nor a key early: it's the whole key, as `param_keys` reads it.
    let key = param_list(r#"{"a\"b"?: text}"#).unwrap();
    assert_eq!(key.iter().map(|p| (p.key, p.optional)).collect::<Vec<_>>(), [(r#"a\"b"#, true)]);
    assert_eq!(rustgis_engine::param_keys(r#"{"a\"b"?: text}"#), Some(vec![r#"a\"b"#]));
    assert_eq!(param_list("a GeoJSON text"), None);
    // Every command's description splits into entries, each led by a key `param_keys` finds: one
    // cut in the wrong place (an unclosed bracket or quote in its prose) would lead with another.
    let s = new_session(Project::default());
    for c in &s.registry.commands {
        let list = param_list(c.params).unwrap_or_else(|| panic!("{}: {}", c.id, c.params));
        let keys = c.param_keys().unwrap_or_default();
        for p in &list {
            assert!(keys.contains(&p.key), "{}: entry {:?} in {}", c.id, p.text, c.params);
        }
    }
}

/// Quoted text is read as JSON has it (#741): strings and their quotes aren't code, and a
/// backslash escapes the char after it only in a string.
#[test]
fn quotes_read_text_as_json_does() {
    use rustgis_engine::{Quotes, string_end};
    let code = |s: &str| {
        let (mut q, mut out) = (Quotes::default(), String::new());
        for c in s.chars() {
            if q.read(c) {
                out.push(c);
            }
        }
        out
    };
    assert_eq!(code(r#"{"a": "b,c", "d": 1}"#), "{: , : 1}");
    assert_eq!(code(r#"{"a\"b": 1}"#), "{: 1}", "an escaped quote");
    assert_eq!(code(r#"{"a\\": 1}"#), "{: 1}", "an escaped backslash");
    assert_eq!(code(r#"x \"a" y"#), r#"x \ y"#, "a backslash outside a string escapes nothing");
    assert_eq!(code("ñ \"é\" ü"), "ñ  ü", "chars, not bytes");
    let mut q = Quotes::default();
    for c in r#"{"a": "b"#.chars() {
        q.read(c);
    }
    assert!(q.quoted(), "ends in a string");
    assert_eq!(string_end(r#"a\"b", 1"#), Some(4));
    assert_eq!(string_end("é\""), Some(2), "a byte index");
    assert_eq!(string_end(r#"a\""#), None, "nothing closes it");
    assert_eq!(string_end(""), None);
}

#[test]
fn param_keys_reads_descriptions() {
    use rustgis_engine::param_keys;
    assert_eq!(param_keys("{}"), Some(vec![]));
    assert_eq!(param_keys(r#"{"layer"?, "name": string}"#), Some(vec!["layer", "name"]));
    // Values, nested objects and prose are not keys.
    assert_eq!(
        param_keys(r#"{"mode": "a"|"b", "steps"?: [{"tool": id}], "extent"?: [w, s, e, n] (clip, "view")}"#),
        Some(vec!["mode", "steps", "extent"])
    );
    // Alternatives.
    assert_eq!(param_keys(r#"{"path": folder | "url": "https://…", "name"?: text}"#), Some(vec!["path", "url", "name"]));
    assert_eq!(param_keys(r#"{"lon" | "x": number, "lat" | "y": number}"#), Some(vec!["lon", "x", "lat", "y"]));
    assert_eq!(param_keys(r##"{"color": "#RRGGBB"|"#RRGGBBAA"}"##), Some(vec!["color"]));
    // A quote after a backslash doesn't end a string (a Script line's value may have one); one
    // after an escaped backslash does.
    assert_eq!(param_keys(r#"{"lon": 2, "note": "a\"b", "lat": 3, ""#), Some(vec!["lon", "note", "lat"]));
    assert_eq!(param_keys(r#"{"a": "x\\", "b": 1}"#), Some(vec!["a", "b"]));
    assert_eq!(param_keys(r#"{"a": "x\"#), Some(vec!["a"]), "an unclosed string");
    assert_eq!(param_keys("a GeoJSON text"), None);
    // Every command's description reads as keys, and names a key once.
    for c in &new_session(Project::default()).registry.commands {
        let keys = c.param_keys().unwrap_or_else(|| panic!("{}: params {} are not an object", c.id, c.params));
        let mut unique = keys.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), keys.len(), "{}: {}", c.id, c.params);
    }
}

/// The keys that take an expression say so by their type, `sql` or `expression`, which the Script
/// reads to complete them; quoted prose for another language (a database's, a service's) isn't
/// one. Every command whose expression it reads is listed, so a description losing the word, or a
/// new expression key, shows here.
#[test]
fn expression_keys_are_marked_by_their_type() {
    use rustgis_engine::expression_keys;
    assert_eq!(expression_keys(r#"{"layer"?, "where": sql, "mode"?: "new"|"add"}"#), vec!["where"]);
    assert_eq!(expression_keys(r#"{"size"?: expression|null (points), "fill"?: expression|null}"#), vec!["size", "fill"]);
    assert_eq!(expression_keys(r#"{"where": "an SQL condition on the table's columns"}"#), Vec::<&str>::new(), "prose");
    assert_eq!(expression_keys(r#"{"db"?: sqlite file, "list"?: expressions}"#), Vec::<&str>::new(), "a longer word");
    assert_eq!(expression_keys("a GeoJSON text"), Vec::<&str>::new());
    let mut marked: Vec<String> = new_session(Project::default())
        .registry
        .commands
        .iter()
        .flat_map(|c| expression_keys(c.params).into_iter().map(move |k| format!("{} {k}", c.id)))
        .collect();
    marked.sort_unstable();
    let expected = [
        "data.attributeRule expression",
        "edit.calculateField expression",
        "labels.by angle",
        "labels.by color",
        "labels.by size",
        "labels.by text",
        "labels.class.add where",
        "labels.class.update where",
        "labels.placement priorityField",
        "layer.addDownload where",
        "layer.addUrl where",
        "layer.aggregation weight",
        "layer.definitionQuery where",
        "layer.symbolBy angle",
        "layer.symbolBy fill",
        "layer.symbolBy gradientFrom",
        "layer.symbolBy gradientTo",
        "layer.symbolBy size",
        "layer.symbolBy stroke",
        "layer.symbolBy strokeWidth",
        "layer.symbology expression",
        "layout.addElement where",
        "report.new where",
        "report.update where",
        "select.byAttributes where",
    ];
    assert_eq!(marked, expected);
}

/// A STAC trend's keys are cube.trend's own: given, none is said to be ignored (they sat inside
/// the description's "collection" note, where the key reader doesn't look).
#[test]
fn a_stac_trends_keys_are_read() {
    let mut s = world();
    let keys = s.registry.get("cube.trend").and_then(|c| c.param_keys()).unwrap();
    for k in ["collection", "url", "asset", "bbox", "maxCloud", "cellSize", "resampling", "start", "end"] {
        assert!(keys.contains(&k), "{k}: {keys:?}");
    }
    let mark = s.notice_mark();
    // A cell size of 0: refused before any search, so nothing reaches the network, after the keys
    // are read.
    let p = json!({"collection": "c", "url": "http://127.0.0.1:9/v1", "asset": "NDVI", "bbox": [0, 0, 1, 1], "maxCloud": 20, "cellSize": 0, "resampling": "average", "start": "2020", "end": "2021"});
    let e = s.run("cube.trend", &p).unwrap_err();
    assert!(e.contains("cellSize"), "{e}");
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert!(said.iter().all(|t| !t.contains("ignores")), "{said:?}");
}

#[test]
fn unknown_params_are_said() {
    let mut s = world();
    let mark = s.notice_mark();
    s.run("layer.moveDown", &json!({"layer": "Cities", "steps": 13})).unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, ["layer.moveDown ignores 'steps' (it reads layer)"]);
    // Known keys, and commands that take none, say nothing more.
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": "Cities", "name": "Towns"})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    s.run("layout.close", &json!({"x": 1})).unwrap();
    assert_eq!(s.notices_since(mark).first().map(|n| n.text.as_str()), Some("layout.close ignores 'x' (it reads no parameters)"));
    // Many or long keys are said briefly.
    let mut junk = serde_json::Map::new();
    for i in 0..1000 {
        junk.insert(format!("{i:04}{}", "k".repeat(500)), Value::Null);
    }
    let mark = s.notice_mark();
    s.run("layout.close", &Value::Object(junk)).unwrap();
    let said = s.notices_since(mark).first().map(|n| n.text.clone()).unwrap_or_default();
    assert!(said.len() < 500 && said.contains("995 more"), "{said}");
}

#[test]
fn task_reports_ignored_step_options_once() {
    let mut s = world();
    let clean = json!({"layer": "Cities"});
    let future = json!({"layer": "Cities", "paddingFromTheFuture": 3});
    let mark = s.notice_mark();
    s.run("layer.zoomTo", &future).unwrap();
    let direct = s.notices_since(mark);
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].text, "layer.zoomTo ignores 'paddingFromTheFuture' (it reads layer)");

    let task = json!({
        "name": "Saved zoom",
        "description": "",
        "steps": [
            {"title": "Basic zoom", "command": "layer.zoomTo", "params": clean},
            {"title": "Zoom with padding", "command": "layer.zoomTo", "params": future},
            {"title": "Repeat zoom with padding", "command": "layer.zoomTo", "params": future}
        ]
    });
    s.run("task.import", &json!({"text": task.to_string()})).unwrap();

    let mark = s.notice_mark();
    s.run("task.run", &json!({"task": "Saved zoom", "step": 0})).unwrap();
    assert!(s.notices_since(mark).is_empty());

    let mark = s.notice_mark();
    let result = s.run("script.run", &json!({"script": r#"task.run {"task": "Saved zoom"}"#})).unwrap();
    assert_eq!(result["ran"][0]["result"]["ran"].as_array().unwrap().len(), 3);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    let warning = &notices[0];
    assert_eq!(warning.text, "layer.zoomTo ignores 'paddingFromTheFuture' (it reads layer) (in 2 steps)");
    let record = s.diagnostics.records().into_iter().find(|record| Some(record.id) == warning.record()).unwrap();
    assert_eq!(record.severity, rustgis_data::diagnostics::Severity::Warning);
    assert_eq!(warning.loss(), None);
}

/// A model's call with a key the command or tool doesn't read is refused and changes nothing, at
/// any access level; a script's lines are checked whole before line 1 runs, so an earlier file
/// write or Undo never runs. Saved tasks and the user's own scripts still run without the key and
/// say so.
#[test]
fn a_models_unknown_params_are_refused() {
    use rustgis_engine::policy::{AgentAccess, AssistantAccess, Call, Effects, Outcome, Revocation, Scope};
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let live = || std::sync::Arc::new(Live);
    let mut s = world();
    let order = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let (before, depth, layers) = (order(&s), s.undo_depth(), s.map().layers.len());
    let move_down = Call::command("layer.moveDown", json!({"layer": "Cities", "steps": 13}));
    let dir = std::env::temp_dir().join(format!("rustgis-strict-keys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let saved = dir.join("should-not-write.rgis");
    let script =
        format!("project.saveAs {}\nlayer.rename {{\"layer\": \"Rivers\", \"name\": \"Streams\", \"colour\": 1}}", json!({"path": saved}));
    let batch = Call::command("gp.batch", json!({"tool": "buffer", "inputs": ["Cities"], "params": {"distance": 20, "unit": "Miles"}}));
    // One that would ask before an edit or file write is refused before it would ask.
    let review = Scope::agent(AgentAccess::Review, false, "strict-review", None, live());
    assert!(matches!(s.review(&review, &move_down), Outcome::Refused(why) if why.contains("doesn't read 'steps'")));
    assert!(matches!(
        s.review(&review, &Call::script(&script)),
        Outcome::Refused(why) if why.contains("line 2") && why.contains("layer.rename doesn't read 'colour'")
    ));
    assert!(matches!(
        s.review(&review, &batch),
        Outcome::Refused(why) if why.contains("Buffer doesn't read 'unit'")
    ));
    let ask_assistant = Scope::assistant(6, live()).with_access(AssistantAccess::Ask);
    let script_cmd = Call::command("script.run", json!({"script": &script}));
    assert!(matches!(
        s.review(&ask_assistant, &script_cmd),
        Outcome::Refused(why) if why.contains("line 2") && why.contains("layer.rename doesn't read 'colour'")
    ));
    let full_assistant_script = Scope::assistant(6, live()).with_access(AssistantAccess::Full);
    let e = s.run_scoped(full_assistant_script, &script_cmd).unwrap_err().to_string();
    assert!(e.contains("line 2") && e.contains("layer.rename doesn't read 'colour'"), "{e}");
    assert!(!saved.exists(), "script.run line 1 wrote {} before line 2 was refused", saved.display());
    let scopes = [
        Scope::agent(AgentAccess::Full, false, "strict", None, live()),
        Scope::agent(AgentAccess::Level(AssistantAccess::Full), true, "strict-relay", None, live()),
        Scope::assistant(7, live()).with_access(AssistantAccess::Full),
    ];
    for scope in scopes {
        // Refused before anyone would be asked about it.
        let Outcome::Refused(why) = s.review(&scope, &move_down) else { panic!("not refused in review") };
        assert!(why.contains("doesn't read 'steps'") && why.contains("its parameters:"), "{why}");
        let e = s.run_scoped(scope.clone(), &move_down).unwrap_err().to_string();
        assert!(e.starts_with("[error.invalid-parameter] layer.moveDown doesn't read 'steps', so nothing was run"), "{e}");
        assert!(e.contains("its parameters: {"), "{e}");
        // A script is checked whole before line 1 runs: the file on line 1 is never written.
        let Outcome::Refused(why) = s.review(&scope, &Call::script(&script)) else { panic!("script not refused in review") };
        assert!(why.contains("line 2") && why.contains("layer.rename doesn't read 'colour'"), "{why}");
        let e = s.run_scoped(scope.clone(), &Call::script(&script)).unwrap_err().to_string();
        assert!(e.contains("line 2") && e.contains("layer.rename doesn't read 'colour'"), "{e}");
        assert!(!saved.exists(), "line 1 wrote {} before line 2 was refused", saved.display());
        // A batch tool run with an unread tool key is refused before it runs.
        let Outcome::Refused(why) = s.review(&scope, &batch) else { panic!("batch not refused in review") };
        assert!(why.contains("Buffer doesn't read 'unit'"), "{why}");
        let e = s.run_scoped(scope.clone(), &batch).unwrap_err().to_string();
        assert!(e.contains("Buffer doesn't read 'unit', so nothing was run; its parameters: input, distance, units"), "{e}");
        // A tool's parameter it doesn't read: no buffer is made in kilometers.
        let buffer = Call::tool("buffer", json!({"input": "Cities", "distance": 20, "unit": "Miles"}));
        let e = s.run_scoped(scope, &buffer).unwrap_err().to_string();
        assert!(e.contains("Buffer doesn't read 'unit', so nothing was run; its parameters: input, distance, units"), "{e}");
        assert_eq!((order(&s), s.undo_depth(), s.map().layers.len()), (before.clone(), depth, layers));
    }
    // Line 1 edit.undo + line 2 unread key leaves both Undo and Redo untouched.
    s.run("layer.moveDown", &json!({"layer": "Cities"})).unwrap();
    let (depth_after_edit, redo_before) = (s.undo_depth(), s.redo_label());
    let undo_script = "edit.undo {}\nlayer.rename {\"layer\": \"Rivers\", \"name\": \"Streams\", \"colour\": 1}";
    let full_agent = Scope::agent(AgentAccess::Full, false, "strict-undo", None, live());
    let e = s.run_scoped(full_agent, &Call::script(undo_script)).unwrap_err().to_string();
    assert!(e.contains("line 2") && e.contains("layer.rename doesn't read 'colour'"), "{e}");
    assert_eq!((s.undo_depth(), s.redo_label()), (depth_after_edit, redo_before));
    // A trusted user-authored task whose step runs script.run keeps warning behaviour, even when
    // started by a Full Assistant.
    s.run(
        "task.new",
        &json!({
            "name": "Saved rename",
            "steps": [{"title": "Run", "command": "script.run", "params": {"script": "layer.rename {\"layer\": \"Rivers\", \"name\": \"Streams\", \"colour\": 1}"}}]
        }),
    )
    .unwrap();
    let mark = s.notice_mark();
    let full_assistant = Scope::assistant(8, live()).with_access(AssistantAccess::Full);
    s.run_scoped(full_assistant, &Call::command("task.run", json!({"task": "Saved rename"}))).unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert!(said.contains(&"layer.rename ignores 'colour' (it reads layer, name)"), "{said:?}");
    assert!(s.map().layer_by_name("Streams").is_some());
    // The user's own script runs its line without the key, and says so.
    let mark = s.notice_mark();
    s.run("script.run", &json!({"script": "layer.rename {\"layer\": \"Streams\", \"name\": \"Rivers\", \"colour\": 1}"})).unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert!(said.contains(&"layer.rename ignores 'colour' (it reads layer, name)"), "{said:?}");
    assert!(s.map().layer_by_name("Rivers").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A GeometryCollection of several members is refused by what is wrong with it.
#[test]
fn a_geometry_collection_of_several_is_refused_as_such() {
    use rustgis_data::{Coord, Geometry};
    let mut s = world();
    let point = json!({"type": "Point", "coordinates": [1, 2]});
    let two = json!({"type": "GeometryCollection", "geometries": [point, point]});
    let nested = json!({"type": "GeometryCollection", "geometries": [two]});
    let empty = json!({"type": "GeometryCollection", "geometries": []});
    for cmd in ["edit.addFeature", "edit.setGeometry"] {
        for g in [&two, &nested, &empty] {
            let e = s.run(cmd, &json!({"layer": "Cities", "row": 0, "geometry": g})).unwrap_err();
            assert!(e.contains("a GeometryCollection must hold exactly one geometry"), "{cmd}: {e}");
        }
        let e = s.run(cmd, &json!({"layer": "Cities", "row": 0, "geometry": {"type": "Blob"}})).unwrap_err();
        assert!(e.contains("geometry must be a GeoJSON geometry"), "{cmd}: {e}");
    }
    // One member, at any depth, is the geometry.
    let one = json!({"type": "GeometryCollection", "geometries": [{"type": "GeometryCollection", "geometries": [point]}]});
    let before = s.map().layer_by_name("Cities").unwrap().dataset.features.len();
    let added = s.run("edit.addFeature", &json!({"layer": "Cities", "geometry": one})).unwrap();
    let row = added["row"].as_u64().unwrap() as usize;
    assert_eq!((row, s.map().layer_by_name("Cities").unwrap().dataset.features.len()), (before, before + 1));
    s.run("edit.setGeometry", &json!({"layer": "Cities", "row": 0, "geometry": one})).unwrap();
    let cities = &s.map().layer_by_name("Cities").unwrap().dataset;
    for r in [row, 0] {
        assert_eq!(cities.features[r].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))), "row {r}");
    }
}

#[test]
fn geojson_collection_import_reports_loss_even_without_surviving_geometry() {
    let collection = json!({"type":"GeometryCollection", "geometries":[
        {"type":"Point", "coordinates":[1,2]},
        {"type":"Polygon", "coordinates":[[[0,0],["x",0],[4,4],[0,0]]]}
    ]});
    let mut s = new_session(Project::default());
    s.run("layer.addDataText", &json!({"fileName":"collection.geojson", "text":collection.to_string()})).unwrap();
    let dropped = rustgis_data::loss::LossCode::DroppedFeature;
    assert_eq!(s.notices.iter().filter(|n| n.loss() == Some(dropped) && n.text.contains("1 feature had unreadable geometry")).count(), 1);
    assert!(s.map().layers.is_empty(), "a partial geometry must never become a layer");

    let mut clean = new_session(Project::default());
    clean.run("layer.addDataText", &json!({"fileName":"point.geojson", "text":r#"{"type":"Point","coordinates":[1,2]}"#})).unwrap();
    assert!(!clean.notices.iter().any(|n| n.loss() == Some(dropped)));
}

/// A PostGIS layer in a project names its connection without the password, and opening the
/// project never sends the user's own credentials. A refused transport is reported without
/// password advice; a login refusal retains its separate recovery guidance.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn postgis_layers_reopen_without_secrets() {
    // Nothing listens on port 1: the connection is refused at once.
    let mut s = new_session(Project::default());
    let mut src: rustgis_map::source::SourceLayer = serde_json::from_value(json!({
        "postgis": {"database": "postgres:host=127.0.0.1 port=1 dbname=gis user=me", "table": "roads", "family": "Lines"}
    }))
    .unwrap();
    let e = src.open().unwrap_err();
    assert!(e.to_ascii_lowercase().contains("refused"), "{e}");
    assert!(!e.contains("giving its password"), "a transport refusal is not a password refusal: {e}");
    assert!(!src.is_open());
    // Saved again, it keeps its table and never a password.
    let saved = serde_json::to_string(&src).unwrap();
    assert!(saved.contains("\"table\":\"roads\"") && !saved.contains("password"), "{saved}");
    // A connection that isn't there fails as an error, never a panic, and adds nothing.
    let before = s.map().layers.len();
    let e = s.run("layer.addDatabase", &json!({"database": "postgres:host=127.0.0.1 port=1 dbname=gis", "password": "pw"})).unwrap_err();
    assert!(e.starts_with("gis: ") && !e.contains("pw"), "{e}");
    let e = s.run("info.databaseTables", &json!({"database": "postgresql://u:pw@127.0.0.1:1/gis"})).unwrap_err();
    assert!(!e.contains(":pw"), "{e}");
    assert_eq!(s.map().layers.len(), before);
}

/// A live PostGIS database through the commands: `RUSTGIS_TEST_POSTGIS="postgres:host=… dbname=…
/// user=… password=…"` names one with PostGIS's `us_cities`-style tables (any will do); every
/// table is added, drawn, saved and opened again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with geometry tables in RUSTGIS_TEST_POSTGIS"]
fn postgis_live_end_to_end() {
    let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
    let mut s = new_session(Project::default());
    let listed = s.run("info.databaseTables", &json!({"database": dsn})).unwrap();
    let names: Vec<String> = listed["layers"].as_array().unwrap().iter().filter_map(|v| v.as_str()).map(str::to_string).collect();
    assert!(!names.is_empty());
    let r = s.run("layer.addDatabase", &json!({"database": dsn, "layer": names[0]})).unwrap();
    assert!(r["features"].as_u64().unwrap() > 0, "{r}");
    // Streamed when asked: saved without its features or the password, read again when opened.
    let r = s.run("layer.addDatabase", &json!({"database": dsn, "layer": names[0], "stream": true, "name": "live"})).unwrap();
    assert_eq!(r["streamed"], true);
    let id = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().source.as_ref().unwrap().postgis.is_some());
    let dir = std::env::temp_dir().join(format!("rustgis-engine-postgis-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("map.png");
    s.run("share.exportMap", &json!({"path": png.display().to_string()})).unwrap();
    assert!(std::fs::metadata(&png).unwrap().len() > 1000);
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(!text.contains("password"), "the project keeps no password");
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let l = t.map().layer_by_name("live").unwrap();
    assert!(l.source.as_ref().unwrap().is_open(), "{:?}", l.source.as_ref().unwrap().error);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A MySQL or MariaDB layer in a project names its connection without the password, and opening
/// the project never sends one it wasn't given this session (`MYSQL_PWD` included).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mysql_layers_reopen_without_secrets() {
    let mut s = new_session(Project::default());
    let mut src: rustgis_map::source::SourceLayer = serde_json::from_value(json!({
        "mysql": {"database": "mysql://me@127.0.0.1:1/gis?ssl-mode=DISABLED", "table": "roads", "family": "Lines"}
    }))
    .unwrap();
    let e = src.open().unwrap_err();
    assert!(e.to_ascii_lowercase().contains("refused"), "{e}");
    assert!(!e.contains("giving its password"), "a transport refusal is not a password refusal: {e}");
    assert!(!src.is_open());
    let saved = serde_json::to_string(&src).unwrap();
    assert!(saved.contains("\"mysql\":{") && saved.contains("\"table\":\"roads\"") && !saved.contains("password"), "{saved}");
    // A connection that isn't there fails as an error, never a panic, and adds nothing; the
    // password, in the address or given beside it, is in no message.
    let before = s.map().layers.len();
    let e = s.run("layer.addDatabase", &json!({"database": "mysql://me:s3cret@127.0.0.1:1/gis", "password": "pw"})).unwrap_err();
    assert!(e.starts_with("gis: ") && !e.contains("s3cret") && !e.contains("pw"), "{e}");
    let e = s.run("info.databaseTables", &json!({"database": "mariadb://u:s3cret@127.0.0.1:1"})).unwrap_err();
    assert!(e.starts_with("mysql: ") && !e.contains("s3cret"), "{e}");
    // An address that can't be read is said so.
    let e = s.run("layer.addDatabase", &json!({"database": "mysql://h:port/gis"})).unwrap_err();
    assert!(e.contains("port 'port'"), "{e}");
    // SQL queries don't run on one.
    let e = s.run("layer.addSql", &json!({"sql": "SELECT 1", "database": "mysql://h/gis"})).unwrap_err();
    assert!(e.contains("MySQL"), "{e}");
    assert_eq!(s.map().layers.len(), before);
}

/// A live MySQL or MariaDB database through the commands: `RUSTGIS_TEST_MYSQL="mysql://user:
/// password@host:port/database"` names one with tables of geometry (any will do); every table is
/// added, drawn, saved and opened again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live MySQL or MariaDB database with geometry tables in RUSTGIS_TEST_MYSQL"]
fn mysql_live_end_to_end() {
    let Ok(address) = std::env::var("RUSTGIS_TEST_MYSQL") else { return };
    let mut s = new_session(Project::default());
    let listed = s.run("info.databaseTables", &json!({"database": address})).unwrap();
    let names: Vec<String> = listed["layers"].as_array().unwrap().iter().filter_map(|v| v.as_str()).map(str::to_string).collect();
    assert!(!names.is_empty());
    // Every table: a column of mixed types becomes a layer per type.
    let r = s.run("layer.addDatabase", &json!({"database": address})).unwrap();
    assert!(r["layers"].as_array().unwrap().len() >= names.len(), "{r}");
    assert!(r["features"].as_u64().unwrap() > 0, "{r}");
    // Streamed when asked: saved without its features or the password, read again when opened.
    let r = s.run("layer.addDatabase", &json!({"database": address, "layer": names[0], "stream": true, "name": "live"})).unwrap();
    assert_eq!(r["streamed"], true);
    let id = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().source.as_ref().unwrap().mysql.is_some());
    let dir = std::env::temp_dir().join(format!("rustgis-engine-mysql-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("map.png");
    s.run("share.exportMap", &json!({"path": png.display().to_string()})).unwrap();
    assert!(std::fs::metadata(&png).unwrap().len() > 1000);
    let text = serde_json::to_string(&s.project).unwrap();
    let password = address.split_once("://").and_then(|(_, r)| r.split_once('@')).and_then(|(u, _)| u.split_once(':')).map(|(_, p)| p);
    assert!(password.is_none_or(|p| !text.contains(&format!(":{p}@"))), "the project keeps no password");
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let l = t.map().layer_by_name("live").unwrap();
    assert!(l.source.as_ref().unwrap().is_open(), "{:?}", l.source.as_ref().unwrap().error);
    let _ = std::fs::remove_dir_all(&dir);
}

/// SQL Server project reopening and failed commands never expose credentials or add layers.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn sqlserver_layers_reopen_without_secrets() {
    let mut s = new_session(Project::default());
    let mut src: rustgis_map::source::SourceLayer = serde_json::from_value(json!({
        "sqlserver": {"database": "mssql://me@127.0.0.1:1/gis?encrypt=false", "table": "roads", "family": "Lines"}
    }))
    .unwrap();
    let e = src.open().unwrap_err();
    assert!(e.to_ascii_lowercase().contains("refused"), "{e}");
    assert!(!e.contains("giving its password"), "a transport refusal is not a password refusal: {e}");
    assert!(!src.is_open());
    let saved = serde_json::to_string(&src).unwrap();
    assert!(saved.contains("\"sqlserver\":{") && saved.contains("\"table\":\"roads\"") && !saved.contains("password"), "{saved}");
    let before = s.map().layers.len();
    let e = s.run("layer.addDatabase", &json!({"database": "mssql://me:s3cret@127.0.0.1:1/gis", "password": "pw"})).unwrap_err();
    assert!(e.starts_with("gis: ") && !e.contains("s3cret") && !e.contains("pw"), "{e}");
    let e = s.run("layer.addDatabase", &json!({"database": "mssql://h:port/gis"})).unwrap_err();
    assert!(e.contains("port 'port'"), "{e}");
    let e = s.run("layer.addSql", &json!({"sql": "SELECT 1", "database": "mssql://h/gis"})).unwrap_err();
    assert!(e.contains("SQL Server"), "{e}");
    #[cfg(not(windows))]
    {
        let e = s.run("info.databaseTables", &json!({"database": "mssql://127.0.0.1:1/gis"})).unwrap_err();
        assert!(e.contains("give a SQL Server login"), "{e}");
    }
    assert_eq!(s.map().layers.len(), before);
}

/// `RUSTGIS_TEST_MSSQL` names a live database: add every table, stream one, draw, save and reopen.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live SQL Server database with geometry tables in RUSTGIS_TEST_MSSQL"]
fn sqlserver_live_end_to_end() {
    let Ok(address) = std::env::var("RUSTGIS_TEST_MSSQL") else { return };
    let mut s = new_session(Project::default());
    let listed = s.run("info.databaseTables", &json!({"database": address})).unwrap();
    let names: Vec<String> = listed["layers"].as_array().unwrap().iter().filter_map(|v| v.as_str()).map(str::to_string).collect();
    assert!(!names.is_empty());
    let r = s.run("layer.addDatabase", &json!({"database": address})).unwrap();
    assert!(r["layers"].as_array().unwrap().len() >= names.len(), "{r}");
    assert!(r["features"].as_u64().unwrap() > 0, "{r}");
    let r = s.run("layer.addDatabase", &json!({"database": address, "layer": names[0], "stream": true, "name": "live"})).unwrap();
    assert_eq!(r["streamed"], true);
    let id = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().source.as_ref().unwrap().sqlserver.is_some());
    let dir = std::env::temp_dir().join(format!("rustgis-engine-sqlserver-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string()})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let password = rustgis_data::source::msconn::split_password(&address).and_then(|(_, p)| p);
    assert!(password.is_none_or(|p| !text.contains(&p)), "the project keeps no password");
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let l = t.map().layer_by_name("live").unwrap();
    assert!(l.source.as_ref().unwrap().is_open(), "{:?}", l.source.as_ref().unwrap().error);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Deleting a map or layout other than the one in view (a tab's close button) keeps that view;
/// deleting the one in view falls back to the first map; the last map stays.
#[test]
fn removing_another_map_or_layout_keeps_the_one_in_view() {
    let mut s = world();
    for n in ["B", "C"] {
        s.run("map.new", &json!({"name": n})).unwrap();
    }
    let active = |s: &Session| s.map().name.clone();
    assert_eq!(active(&s), "C");
    s.run("map.remove", &json!({"name": "B"})).unwrap();
    assert_eq!(active(&s), "C", "a map before the active one");
    s.run("map.new", &json!({"name": "D"})).unwrap();
    s.run("map.activate", &json!({"name": "C"})).unwrap();
    s.run("map.remove", &json!({"name": "D"})).unwrap();
    assert_eq!(active(&s), "C", "a map after the active one");
    let first = s.project.maps[0].name.clone();
    s.run("map.remove", &json!({"name": "C"})).unwrap();
    assert_eq!((active(&s), s.project.maps.len()), (first.clone(), 1), "the active map itself");
    assert!(s.run("map.remove", &json!({"name": first})).is_err(), "the last map");
    assert_eq!(s.project.maps.len(), 1);

    for n in ["L1", "L2", "L3"] {
        s.run("layout.new", &json!({"name": n})).unwrap();
    }
    let open = |s: &Session| s.active_layout.and_then(|i| s.project.layouts.get(i)).map(|l| l.name.clone());
    s.run("layout.activate", &json!({"name": "L2"})).unwrap();
    s.run("layout.remove", &json!({"name": "L1"})).unwrap();
    assert_eq!(open(&s).as_deref(), Some("L2"), "a layout before the open one");
    s.run("layout.remove", &json!({"name": "L3"})).unwrap();
    assert_eq!(open(&s).as_deref(), Some("L2"), "a layout after the open one");
    s.run("layout.remove", &json!({"name": "L2"})).unwrap();
    assert_eq!((open(&s), s.project.layouts.len()), (None, 0), "the open layout itself");
    s.run("layout.new", &json!({"name": "L4"})).unwrap();
    s.run("layout.close", &Value::Null).unwrap();
    s.run("layout.remove", &json!({"name": "L4"})).unwrap();
    assert_eq!(open(&s), None, "with the map in view, it stays in view");
}

/// Moving a map changes the project's order of maps (their tabs and the Browser's list) in one
/// undo step, with the map in view kept in view; a move to where it is leaves no step (#2802).
#[test]
fn map_move_reorders_maps_keeping_the_one_in_view() {
    let mut s = world();
    for n in ["B", "C"] {
        s.run("map.new", &json!({"name": n})).unwrap();
    }
    let first = s.project.maps[0].name.clone();
    let names = |s: &Session| s.project.maps.iter().map(|m| m.name.clone()).collect::<Vec<_>>();
    let order = |v: [&str; 3]| v.map(String::from).to_vec();
    let active = |s: &Session| s.map().name.clone();
    s.run("map.activate", &json!({"name": "B"})).unwrap();
    s.mark_saved();
    let depth = s.undo_depth();
    // To the front: the map in view moves with the order.
    s.run("map.move", &json!({"name": "c", "to": 0})).unwrap();
    assert_eq!(names(&s), order(["C", &first, "B"]));
    assert_eq!((active(&s), s.undo_depth()), ("B".to_string(), depth + 1));
    assert!(s.dirty());
    // The map in view itself, and past the end is the back.
    s.run("map.move", &json!({"name": "B", "to": 0})).unwrap();
    assert_eq!(names(&s), order(["B", "C", &first]));
    s.run("map.move", &json!({"name": "B", "to": 99})).unwrap();
    assert_eq!(names(&s), order(["C", &first, "B"]));
    assert_eq!(active(&s), "B");
    // Where it already is: no change, no undo step.
    let depth = s.undo_depth();
    for p in [json!({"name": "C", "to": 0}), json!({"name": "B", "to": 2}), json!({"name": "B", "to": 99})] {
        s.run("map.move", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!((names(&s), s.undo_depth()), (order(["C", &first, "B"]), depth), "{p}");
    }
    // A missing or junk position and an unknown map fail and change nothing.
    for p in [
        json!({"name": "B"}),
        json!({"name": "B", "to": -1}),
        json!({"name": "B", "to": 1.5}),
        json!({"name": "B", "to": "x"}),
        json!({"name": "Nope", "to": 0}),
        json!({"to": 0}),
    ] {
        assert!(s.run("map.move", &p).is_err(), "{p}");
    }
    assert_eq!((names(&s), s.undo_depth()), (order(["C", &first, "B"]), depth));
    // Undo and redo bring the order back with the same map in view.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!((names(&s), active(&s)), (order(["B", "C", &first]), "B".to_string()));
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!((names(&s), active(&s)), (order(["C", &first, "B"]), "B".to_string()));
    // The order is saved with the project.
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": serde_json::to_string(&s.project).unwrap()})).unwrap();
    assert_eq!((names(&t), active(&t)), (names(&s), "B".to_string()));
    // A project of one map: moving it is a no-op.
    let mut one = world();
    let only = one.project.maps[0].name.clone();
    let depth = one.undo_depth();
    one.run("map.move", &json!({"name": only, "to": 5})).unwrap();
    assert_eq!(one.undo_depth(), depth);
}

/// Moving a layout changes the order of layouts in one undo step, with the open layout kept open
/// whichever moves; a move to where it is leaves no step (#2802).
#[test]
fn layout_move_reorders_layouts_keeping_the_open_one() {
    let mut s = world();
    for n in ["L1", "L2", "L3"] {
        s.run("layout.new", &json!({"name": n})).unwrap();
    }
    let names = |s: &Session| s.project.layouts.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let open = |s: &Session| s.active_layout.and_then(|i| s.project.layouts.get(i)).map(|l| l.name.clone());
    s.run("layout.activate", &json!({"name": "L2"})).unwrap();
    let depth = s.undo_depth();
    s.run("layout.move", &json!({"name": "l3", "to": 0})).unwrap();
    assert_eq!(names(&s), ["L3", "L1", "L2"]);
    assert_eq!((open(&s).as_deref(), s.undo_depth()), (Some("L2"), depth + 1));
    s.run("layout.move", &json!({"name": "L2", "to": 0})).unwrap();
    assert_eq!((names(&s), open(&s)), (vec!["L2".to_string(), "L3".into(), "L1".into()], Some("L2".to_string())));
    s.run("layout.move", &json!({"name": "L2", "to": 99})).unwrap();
    assert_eq!((names(&s), open(&s)), (vec!["L3".to_string(), "L1".into(), "L2".into()], Some("L2".to_string())));
    let depth = s.undo_depth();
    for p in [json!({"name": "L3", "to": 0}), json!({"name": "L2", "to": 99})] {
        s.run("layout.move", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!(s.undo_depth(), depth, "{p}");
    }
    for p in [json!({"name": "L1"}), json!({"name": "L1", "to": -1}), json!({"name": "L1", "to": "x"}), json!({"name": "Nope", "to": 0})] {
        assert!(s.run("layout.move", &p).is_err(), "{p}");
    }
    assert_eq!((names(&s), s.undo_depth()), (vec!["L3".to_string(), "L1".into(), "L2".into()], depth));
    // With the map in view, none opens.
    s.run("layout.close", &Value::Null).unwrap();
    s.run("layout.move", &json!({"name": "L1", "to": 0})).unwrap();
    assert_eq!(open(&s), None);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(names(&s), ["L3", "L1", "L2"]);
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": serde_json::to_string(&s.project).unwrap()})).unwrap();
    assert_eq!(names(&t), names(&s));
}

/// A map's name finds one map (tabs, Browser, map frames): renaming to another map's name adds a
/// number, and a map keeps its own name in another case.
#[test]
fn map_rename_keeps_map_names_unique() {
    let mut s = world();
    let first = s.map().name.clone();
    s.run("map.new", &json!({"name": "B"})).unwrap();
    let r = s.run("map.rename", &json!({"name": first.to_uppercase()})).unwrap();
    assert_eq!(r["name"], format!("{} 2", first.to_uppercase()));
    s.run("map.new", &json!({"name": "C"})).unwrap();
    assert_eq!(s.run("map.rename", &json!({"name": format!("{} 2", first)})).unwrap()["name"], format!("{first} 2 2"));
    let own = format!("{} 2 2", first.to_lowercase());
    assert_eq!(s.run("map.rename", &json!({"name": own})).unwrap()["name"], own.as_str(), "its own name, in another case");
    let names: Vec<String> = s.project.maps.iter().map(|m| m.name.to_lowercase()).collect();
    let mut unique = names.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), names.len(), "{names:?}");
    for p in [json!({}), json!({"name": "  "}), json!({"name": 3})] {
        assert!(s.run("map.rename", &p).is_err(), "{p}");
    }
    // A name at the limit keeps to 200 characters, number included.
    let long = "é".repeat(200);
    s.run("map.rename", &json!({"name": long})).unwrap();
    s.run("map.new", &Value::Null).unwrap();
    let r = s.run("map.rename", &json!({"name": long})).unwrap();
    let name = r["name"].as_str().unwrap_or_default();
    assert_eq!((name.chars().count(), name.ends_with(" 2")), (200, true), "{name}");
}

#[test]
fn bookmarks_export_and_import_across_projections() {
    let mut s = new_session(sample::world_project());
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 50.0, "scale": 5_000_000})).unwrap();
    s.run("bookmark.add", &json!({"name": "Here"})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-bookmarks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("marks.rgisbookmarks").display().to_string();
    s.run("bookmark.save", &json!({"path": file})).unwrap();
    let before = s.map().bookmarks.len();
    s.run("bookmark.remove", &json!({"name": "Here"})).unwrap();
    assert_eq!(s.map().bookmarks.len(), before - 1);
    // Imported into a map in another projection, the bookmark still shows the same place.
    s.run("map.projection", &json!({"type": "europeEqualArea"})).unwrap();
    let r = s.run("bookmark.import", &json!({"path": file})).unwrap();
    // Places a Europe-only projection can't show are left out; same-named bookmarks are replaced.
    let added = r["added"].as_array().unwrap();
    assert!(added.iter().any(|n| n == "Here") && !added.iter().any(|n| n == "Americas"), "{added:?}");
    assert_eq!(s.map().bookmarks.len(), before);
    // Re-importing replaces bookmarks where they are, and names each once.
    let order: Vec<String> = s.map().bookmarks.iter().map(|b| b.name.clone()).collect();
    let twice = json!({"bookmarks": [{"name": "Europe", "lon": 10, "lat": 50, "metresPerPixel": 1000}, {"name": "europe", "lon": 11, "lat": 50, "metresPerPixel": 1000}]});
    let r = s.run("bookmark.import", &json!({"text": twice.to_string()})).unwrap();
    assert_eq!(r["added"], json!(["Europe"]));
    assert_eq!(s.map().bookmarks.iter().map(|b| b.name.clone()).collect::<Vec<_>>(), order);
    s.run("bookmark.go", &json!({"name": "Here"})).unwrap();
    let c = s.map().center_lonlat();
    assert!((c.x - 10.0).abs() < 1e-6 && (c.y - 50.0).abs() < 1e-6, "{c:?}");
    assert!((s.scale() / 5_000_000.0 - 1.0).abs() < 0.02, "{}", s.scale());
    // Junk is refused, and junk entries are skipped.
    assert!(s.run("bookmark.import", &json!({"text": "{}"})).is_err());
    let junk = json!({"bookmarks": [{"name": "Bad", "lon": 500, "lat": 0, "metresPerPixel": 1}, {"name": "", "lon": 0, "lat": 0, "metresPerPixel": 1}]});
    assert!(s.run("bookmark.import", &json!({"text": junk.to_string()})).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A layout reference follows only the map its frame shows; a project-wide reference without
/// a map stays put, with a notice, when the old name also exists in a second map.
#[test]
fn layer_rename_keeps_references_in_their_maps() {
    use rustgis_map::layout::ElementKind;
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries"})).unwrap();
    s.run("layout.series", &json!({"layer": "Countries", "nameField": "name"})).unwrap();
    s.run("report.new", &json!({"layer": "Countries", "name": "Report", "fields": ["name"]})).unwrap();
    let mut second = s.map().clone();
    second.name = "Second".into();
    s.project.maps.push(second);
    let mut second_layout = s.project.layouts[0].clone();
    second_layout.name = "Second layout".into();
    for element in &mut second_layout.elements {
        if let ElementKind::MapFrame { map, .. } = &mut element.kind {
            *map = "Second".into();
        }
    }
    s.project.layouts.push(second_layout);
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    for (layout, expected) in s.project.layouts.iter().zip(["Nations", "Countries"]) {
        assert_eq!(layout.series.as_ref().unwrap().layer, expected);
        for element in &layout.elements {
            if let ElementKind::Table { layer, .. } = &element.kind {
                assert_eq!(layer, expected);
            }
        }
    }
    assert_eq!(s.project.reports[0].layer, "Countries");
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("another map has a layer of the old or new name")));
}

#[test]
fn layout_elements_are_brought_to_the_front_and_sent_to_the_back() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "Order"})).unwrap();
    let li = s.active_layout.unwrap();
    let l = &s.project.layouts[li];
    let frame = l.first_frame().unwrap();
    let legend = l.elements.iter().find(|e| e.name == "Legend").unwrap().clone();
    let order = |s: &Session, id: u32| s.project.layouts[li].draw_order(id).unwrap();
    let n = order(&s, frame).1;
    // The legend moved over the map frame: where they overlap it's drawn on top and is picked.
    s.run("layout.update", &json!({"element": legend.id, "x": 30, "y": 30})).unwrap();
    s.run("layout.arrange", &json!({"element": frame, "to": "front"})).unwrap();
    assert_eq!(order(&s, frame), (n - 1, n));
    assert_eq!(s.project.layouts[li].hit(31.0, 31.0), Some(frame), "the frame, on top, covers the legend");
    let r = s.run("layout.arrange", &json!({"element": legend.id, "to": "front"})).unwrap();
    assert_eq!((r["index"].as_u64(), r["of"].as_u64()), (Some(n as u64 - 1), Some(n as u64)));
    assert_eq!(s.project.layouts[li].hit(31.0, 31.0), Some(legend.id), "the legend over the map");
    // One place at a time, and to the bottom.
    s.run("layout.arrange", &json!({"element": legend.id, "to": "backward"})).unwrap();
    assert_eq!(order(&s, legend.id).0, n - 2);
    s.run("layout.arrange", &json!({"element": legend.id, "to": "back"})).unwrap();
    assert_eq!(order(&s, legend.id).0, 0);
    s.run("layout.arrange", &json!({"element": legend.id, "to": "forward"})).unwrap();
    assert_eq!(order(&s, legend.id).0, 1);
    // Bad values, and a locked element, change nothing.
    for bad in [json!({"element": legend.id, "to": "top"}), json!({"element": legend.id}), json!({"element": 999_999, "to": "front"})] {
        assert!(s.run("layout.arrange", &bad).is_err(), "{bad}");
    }
    s.run("layout.update", &json!({"element": legend.id, "locked": true})).unwrap();
    assert!(s.run("layout.arrange", &json!({"element": legend.id, "to": "front"})).is_err());
    assert_eq!(order(&s, legend.id).0, 1);
    // Each move is an undo step.
    s.run("edit.undo", &Value::Null).unwrap(); // the lock
    s.run("edit.undo", &Value::Null).unwrap(); // forward
    assert_eq!(order(&s, legend.id).0, 0);
    // A move that changes nothing (back, for the element already at the bottom) succeeds but is
    // no step to undo.
    let depth = s.undo_depth();
    let r = s.run("layout.arrange", &json!({"element": legend.id, "to": "back"})).unwrap();
    assert_eq!(r["index"].as_u64(), Some(0));
    assert_eq!(s.undo_depth(), depth, "no empty undo step");
}

#[test]
fn layout_elements_duplicate_offset_on_top_and_undo() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "D"})).unwrap();
    let li = s.active_layout.unwrap();
    let legend = s.project.layouts[li].elements.iter().find(|e| e.name == "Legend").unwrap().clone();
    let r = s.run("layout.duplicateElement", &json!({"element": legend.id})).unwrap();
    let id = r["element"].as_u64().unwrap() as u32;
    let l = &s.project.layouts[li];
    let copy = l.element(id).unwrap();
    // A new id and name, the same kind and size, offset 5 mm, drawn on top.
    assert_ne!(id, legend.id);
    assert_eq!((copy.name.as_str(), copy.x, copy.y, copy.w, copy.h), ("Legend 2", legend.x + 5.0, legend.y + 5.0, legend.w, legend.h));
    assert_eq!(copy.kind, legend.kind);
    assert_eq!(l.elements.last().map(|e| e.id), Some(id));
    // A given offset; the next copy takes the next free name.
    let r = s.run("layout.duplicateElement", &json!({"element": legend.id, "dx": 0, "dy": -20})).unwrap();
    assert_eq!(r["name"], "Legend 3");
    let third_id = r["element"].as_u64().unwrap() as u32;
    let third = s.project.layouts[li].element(third_id).unwrap();
    assert_eq!((third.x, third.y), (legend.x, legend.y - 20.0));
    for bad in [json!({}), json!({"element": 9999}), json!({"element": legend.id, "dx": 1e9})] {
        assert!(s.run("layout.duplicateElement", &bad).is_err(), "{bad}");
    }
    s.run("edit.undo", &Value::Null).unwrap();
    let l = &s.project.layouts[li];
    assert!(l.element(third_id).is_none() && l.element(id).is_some(), "one undo removes the last copy only");
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.project.layouts[li].element(id).is_none(), "undone");
}

/// A layout element's soft shadow from `layout.update` (#3458): the defaults from an empty box, a
/// key changed alone keeping the others, taken away with null, one undo step each, and refused out
/// of range, with an unknown key, and on a kind that doesn't draw one yet (a line).
#[test]
fn layout_element_shadows_from_commands() {
    use rustgis_map::Rgba;
    use rustgis_map::layout::Shadow;
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let li = s.active_layout.unwrap();
    let shadow = |s: &Session, id: u32| s.project.layouts[li].element(id).unwrap().shadow;
    let add = |s: &mut Session, kind: &str| {
        let added = s.run("layout.addElement", &json!({"kind": kind, "x": 10, "y": 10, "w": 40, "h": 20})).unwrap();
        added["element"].as_u64().unwrap() as u32
    };
    let rect = add(&mut s, "rectangle");
    assert_eq!(shadow(&s, rect), None);
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": rect, "shadow": {}})).unwrap();
    assert_eq!(shadow(&s, rect), Some(Shadow::default()));
    assert_eq!(Shadow::default(), Shadow { dx: 1.5, dy: 2.0, blur: 3.0, color: Rgba::rgb(0, 0, 0), opacity: 0.35 });
    s.run("layout.update", &json!({"element": rect, "shadow": {"blur": 5, "color": "#203040"}})).unwrap();
    assert_eq!(shadow(&s, rect), Some(Shadow { blur: 5.0, color: Rgba::rgb(0x20, 0x30, 0x40), ..Shadow::default() }));
    assert_eq!(s.undo_depth(), depth + 2);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(shadow(&s, rect), Some(Shadow::default()));
    s.run("layout.update", &json!({"element": rect, "shadow": null})).unwrap();
    assert_eq!(shadow(&s, rect), None);
    s.run("layout.update", &json!({"element": rect, "shadow": {"dx": 3}})).unwrap();
    // On a shadow already there, `{}` keeps its values.
    s.run("layout.update", &json!({"element": rect, "shadow": {}})).unwrap();
    let kept = shadow(&s, rect);
    assert_eq!(kept, Some(Shadow { dx: 3.0, ..Shadow::default() }));
    // Refused, changing nothing.
    let line = add(&mut s, "line");
    for (id, bad, says) in [
        (rect, json!({"dx": 26}), "a shadow's dx and dy are -25 to 25 millimetres"),
        (rect, json!({"blur": -1}), "a shadow's blur is 0 to 12 millimetres"),
        (rect, json!({"opacity": 2}), "a shadow's opacity is 0 to 1"),
        (rect, json!({"spread": 1}), "shadow takes dx, dy, blur, color and opacity, not 'spread'"),
        (rect, json!(5), "shadow is an object of dx, dy, blur, color and opacity, or null for none"),
        (line, json!({}), "only a rectangle, an ellipse, a map frame, a picture or a text with a background casts a shadow"),
    ] {
        let depth = s.undo_depth();
        let e = s.run("layout.update", &json!({"element": id, "shadow": bad})).unwrap_err();
        assert!(e.to_string().contains(says), "{bad}: {e}");
        assert_eq!((shadow(&s, rect), shadow(&s, line), s.undo_depth()), (kept, None, depth), "{bad}");
    }
    // An ellipse casts one too.
    let ellipse = add(&mut s, "ellipse");
    s.run("layout.update", &json!({"element": ellipse, "shadow": {}})).unwrap();
    assert_eq!(shadow(&s, ellipse), Some(Shadow::default()));
    // A duplicate keeps it, and a saved project names it, so an older RustGIS says it can't draw it.
    let copy = s.run("layout.duplicateElement", &json!({"element": rect})).unwrap()["element"].as_u64().unwrap() as u32;
    assert_eq!(shadow(&s, copy), kept);
    let requires = serde_json::to_value(&s.project).unwrap()["requires"].clone();
    assert!(requires.as_array().is_some_and(|r| r.contains(&json!("layout-element-shadow"))), "{requires}");
    // A locked element keeps it, removing it included.
    s.run("layout.update", &json!({"element": rect, "locked": true})).unwrap();
    assert!(s.run("layout.update", &json!({"element": rect, "shadow": null})).is_err());
    assert_eq!(shadow(&s, rect), kept);
    // Read from a file on a kind that doesn't cast one, it goes, and that is said; a clean file
    // says nothing.
    let mut file = serde_json::to_value(&s.project.layouts[li]).unwrap();
    let quiet = s.notices.len();
    s.run("layout.import", &json!({"text": file.to_string()})).unwrap();
    assert_eq!(s.notices.len(), quiet, "{:?}", s.notices);
    let on_line = file["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(line)).unwrap();
    on_line["shadow"] = json!({});
    s.run("layout.import", &json!({"text": file.to_string()})).unwrap();
    let said = s.notices.iter().filter(|n| n.text.contains("a shadow on an element that casts none")).count();
    assert_eq!(said, 1, "{:?}", s.notices);
    assert!(s.project.layouts.last().unwrap().elements.iter().all(|e| e.casts_shadow() || e.shadow.is_none()));
}

/// `layout.addElement` gives a new element its soft shadow (#3458): a rectangle, a circle, a
/// picture, and a text given a background in the same call, in one undo step; a line, a legend
/// and a text without a background are refused, adding nothing. A map frame takes one with
/// `layout.update`, and a picture too.
#[test]
fn layout_add_element_gives_a_shadow() {
    use rustgis_map::layout::Shadow;
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let li = s.active_layout.unwrap();
    let shadow = |s: &Session, id: u32| s.project.layouts[li].element(id).unwrap().shadow;
    let count = |s: &Session| s.project.layouts[li].elements.len();
    let pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let given = Shadow { dx: 2.0, opacity: 0.5, ..Shadow::default() };
    for p in [
        json!({"kind": "rectangle", "shadow": {"dx": 2, "opacity": 0.5}}),
        json!({"kind": "circle", "x": 10, "y": 10, "w": 20, "h": 20, "shadow": {"dx": 2, "opacity": 0.5}}),
        json!({"kind": "picture", "image": pixel, "shadow": {"dx": 2, "opacity": 0.5}}),
        json!({"kind": "text", "text": "Title", "background": {}, "shadow": {"dx": 2, "opacity": 0.5}}),
    ] {
        let depth = s.undo_depth();
        let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap() as u32;
        assert_eq!(shadow(&s, id), Some(given), "{p}");
        assert_eq!(s.undo_depth(), depth + 1, "{p}");
    }
    for (p, says) in [
        (json!({"kind": "line", "shadow": {}}), "only a rectangle, an ellipse, a map frame, a picture or a text with a background"),
        (json!({"kind": "legend", "shadow": {}}), "only a rectangle, an ellipse, a map frame, a picture or a text with a background"),
        (json!({"kind": "text", "text": "Bare", "shadow": {}}), "a text casts the shadow of its background"),
        (json!({"kind": "rectangle", "shadow": {"blur": 99}}), "a shadow's blur is 0 to 12 millimetres"),
    ] {
        let (n, depth) = (count(&s), s.undo_depth());
        let e = s.run("layout.addElement", &p).unwrap_err();
        assert!(e.to_string().contains(says), "{p}: {e}");
        assert_eq!((count(&s), s.undo_depth()), (n, depth), "{p}");
    }
    // `null` gives none.
    let id = s.run("layout.addElement", &json!({"kind": "rectangle", "shadow": null})).unwrap()["element"].as_u64().unwrap() as u32;
    assert_eq!(shadow(&s, id), None);
    // A map frame takes one with layout.update.
    let frame = s.project.layouts[li].first_frame().unwrap();
    s.run("layout.update", &json!({"element": frame, "shadow": {}})).unwrap();
    assert_eq!(shadow(&s, frame), Some(Shadow::default()));
}

/// A text casts the shadow of its background (#3458): `layout.update` refuses a shadow on a text
/// without one unless the same call gives it, and taking the background away takes the shadow too
/// and says so, in one undo step that gives both back; a call that also gives the shadow is refused.
#[test]
fn a_texts_shadow_goes_with_its_background() {
    use rustgis_map::layout::Shadow;
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let li = s.active_layout.unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "text", "text": "Title"})).unwrap()["element"].as_u64().unwrap() as u32;
    let state = |s: &Session| {
        let e = s.project.layouts[li].element(id).unwrap();
        (e.background.is_some(), e.shadow)
    };
    let depth = s.undo_depth();
    let e = s.run("layout.update", &json!({"element": id, "shadow": {}})).unwrap_err();
    assert!(e.to_string().contains("a text casts the shadow of its background"), "{e}");
    assert_eq!((state(&s), s.undo_depth()), ((false, None), depth));
    s.run("layout.update", &json!({"element": id, "background": {}, "shadow": {}})).unwrap();
    assert_eq!(state(&s), (true, Some(Shadow::default())));
    // Both away with the background, in one call, refused.
    let e = s.run("layout.update", &json!({"element": id, "background": null, "shadow": {"dx": 1}})).unwrap_err();
    assert!(e.to_string().contains("a text casts the shadow of its background"), "{e}");
    assert_eq!(state(&s), (true, Some(Shadow::default())));
    // Its background taken away takes its shadow, and says so.
    let (said, depth) = (s.notices.len(), s.undo_depth());
    s.run("layout.update", &json!({"element": id, "background": null})).unwrap();
    assert_eq!(state(&s), (false, None));
    assert_eq!(s.undo_depth(), depth + 1);
    let told: Vec<_> = s.notices[said..].iter().filter(|n| n.text.contains("its shadow was removed with its background")).collect();
    assert_eq!(told.len(), 1, "{:?}", s.notices);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(state(&s), (true, Some(Shadow::default())));
    // Another change says nothing of a shadow.
    let said = s.notices.len();
    s.run("layout.update", &json!({"element": id, "background": {"fill": "#FFEEDD"}})).unwrap();
    assert!(s.notices[said..].iter().all(|n| !n.text.contains("shadow")), "{:?}", s.notices);
    assert_eq!(state(&s), (true, Some(Shadow::default())));
}

/// An element's background (#2257) from commands: given when added, its keys changed one at a time
/// (the others kept), copied with the element, taken away with null, and refused on a map frame,
/// a grid or an extent indicator, on a locked element, and when it isn't a box of known keys.
#[test]
fn layout_element_backgrounds_from_commands() {
    use rustgis_map::Rgba;
    use rustgis_map::layout::Background;
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let li = s.active_layout.unwrap();
    let frame = s.project.layouts[li].first_frame().unwrap();
    let background = |s: &Session, id: u32| s.project.layouts[li].element(id).unwrap().background;
    let added = s
        .run(
            "layout.addElement",
            &json!({"kind": "text", "text": "Title", "x": 10, "y": 10, "background": {"fill": "#FFFFFFCC", "padding": 1.5}}),
        )
        .unwrap();
    let title = added["element"].as_u64().unwrap() as u32;
    assert_eq!(background(&s, title), Some(Background { padding: 1.5, ..Background::filled(Rgba::new(255, 255, 255, 204)) }));
    // A key changed alone keeps the others; an empty box is the default one.
    s.run("layout.update", &json!({"element": title, "background": {"outline": "#000000", "width": 0.5, "radius": 2}})).unwrap();
    let b = background(&s, title).unwrap();
    assert_eq!((b.fill, b.outline, b.width, b.radius, b.padding), (Rgba::new(255, 255, 255, 204), Rgba::rgb(0, 0, 0), 0.5, 2.0, 1.5));
    let legend = s.project.layouts[li].elements.iter().find(|e| e.name == "Legend").unwrap().id;
    s.run("layout.update", &json!({"element": legend, "background": {}})).unwrap();
    assert_eq!(background(&s, legend), Some(Background::filled(Rgba::rgb(255, 255, 255))));
    // Past their limits, the numbers are held to them.
    s.run("layout.update", &json!({"element": legend, "background": {"padding": 1e9}})).unwrap();
    assert_eq!(background(&s, legend).unwrap().padding, rustgis_map::layout::MAX_BACKGROUND_PADDING);
    // A copy keeps it; null takes it away, and undo brings it back.
    let copy = s.run("layout.duplicateElement", &json!({"element": title})).unwrap()["element"].as_u64().unwrap() as u32;
    assert_eq!(background(&s, copy), background(&s, title));
    s.run("layout.update", &json!({"element": title, "background": null})).unwrap();
    assert_eq!(background(&s, title), None);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(background(&s, title), Some(b));
    // A map frame takes none, so taking it away changes nothing.
    s.run("layout.update", &json!({"element": frame, "background": null})).unwrap();
    assert_eq!(background(&s, frame), None);
    // Refused, and nothing changes.
    let before = s.project.layouts[li].clone();
    for (p, said) in [
        (json!({"element": frame, "background": {"fill": "#FFFFFF"}}), "map frame"),
        (json!({"element": title, "background": "#FFFFFF"}), "an object"),
        (json!({"element": title, "background": {"colour": "#FFFFFF"}}), "'colour'"),
        (json!({"element": title, "background": {"fill": "white"}}), "fill must be"),
        (json!({"element": title, "background": {"padding": -1}}), "padding is millimetres"),
        (json!({"element": title, "background": {"width": "thick"}}), "width is points"),
    ] {
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.contains(said), "{p}: {err}");
    }
    for kind in [json!({"kind": "grid"}), json!({"kind": "extentIndicator", "of": frame})] {
        let mut p = kind.clone();
        p["background"] = json!({"fill": "#FFFFFF"});
        let err = s.run("layout.addElement", &p).unwrap_err();
        assert!(err.contains("map frame"), "{p}: {err}");
    }
    assert_eq!(s.project.layouts[li], before);
    // Locked, its background is a change like any other, null too.
    s.run("layout.update", &json!({"element": title, "locked": true})).unwrap();
    for p in [json!({"element": title, "background": {"fill": "#000000"}}), json!({"element": title, "background": null})] {
        assert!(s.run("layout.update", &p).is_err_and(|e| e.contains("locked")), "{p}");
    }
    assert_eq!(background(&s, title), Some(b));
    // A hand-edited file with a background on its map frame says it was taken off; a clean one
    // says nothing.
    let mut file = serde_json::to_value(&s.project.layouts[li]).unwrap();
    let said = |s: &Session| s.notices.iter().filter(|n| n.text.contains("a background on a map frame")).count();
    let quiet = s.notices.len();
    s.run("layout.import", &json!({"text": file.to_string()})).unwrap();
    assert_eq!(s.notices.len(), quiet, "{:?}", s.notices);
    let held = file["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(frame)).unwrap();
    held["background"] = json!({"fill": [255, 255, 255, 255]});
    s.run("layout.import", &json!({"text": file.to_string()})).unwrap();
    assert_eq!(said(&s), 1, "{:?}", s.notices);
    assert!(s.project.layouts.last().unwrap().elements.iter().all(|e| e.kind.takes_background() || e.background.is_none()));
}

/// A legend, colorbar, table or chart takes an ink (#2257): added with it, changed, given the
/// default again with null, undone and kept by a copy and a save; a bad colour is refused with
/// nothing changed, and on a locked element a null is a change too.
#[test]
fn layout_element_inks_from_commands() {
    use rustgis_map::Rgba;
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let li = s.active_layout.unwrap();
    let ink = |s: &Session, id: u32| s.project.layouts[li].element(id).unwrap().kind.ink();
    let white = Rgba::rgb(255, 255, 255);
    let mut added = Vec::new();
    for p in [
        json!({"kind": "legend", "color": "#FFFFFF"}),
        json!({"kind": "colorbar", "color": "#FFFFFF"}),
        json!({"kind": "table", "layer": "Countries", "color": "#FFFFFF"}),
        json!({"kind": "chart", "layer": "Countries", "field": "pop_est", "color": "#FFFFFF"}),
    ] {
        let id = s.run("layout.addElement", &p).unwrap_or_else(|e| panic!("{p}: {e}"))["element"].as_u64().unwrap() as u32;
        assert_eq!(ink(&s, id), Some(white), "{p}");
        added.push(id);
    }
    // None given, or null: the default dark grey.
    for p in [json!({"kind": "legend"}), json!({"kind": "table", "layer": "Countries", "color": null})] {
        let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap() as u32;
        assert_eq!(ink(&s, id), None, "{p}");
    }
    let legend = added[0];
    s.run("layout.update", &json!({"element": legend, "color": "#33445580"})).unwrap();
    assert_eq!(ink(&s, legend), Some(Rgba::new(0x33, 0x44, 0x55, 0x80)));
    // A change of something else keeps it; a copy and a save keep it.
    s.run("layout.update", &json!({"element": legend, "title": "Key"})).unwrap();
    assert_eq!(ink(&s, legend), Some(Rgba::new(0x33, 0x44, 0x55, 0x80)));
    let copy = s.run("layout.duplicateElement", &json!({"element": legend})).unwrap()["element"].as_u64().unwrap() as u32;
    assert_eq!(ink(&s, copy), ink(&s, legend));
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[li]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[li]);
    // null gives the default again, and undo brings the ink back.
    s.run("layout.update", &json!({"element": legend, "color": null})).unwrap();
    assert_eq!(ink(&s, legend), None);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(ink(&s, legend), Some(Rgba::new(0x33, 0x44, 0x55, 0x80)));
    // Refused, and nothing changes.
    let before = s.project.layouts[li].clone();
    for (cmd, p) in [
        ("layout.update", json!({"element": added[2], "color": "white"})),
        ("layout.update", json!({"element": added[3], "color": 7, "x": 1})),
        ("layout.addElement", json!({"kind": "colorbar", "color": "#12"})),
    ] {
        let err = s.run(cmd, &p).unwrap_err();
        assert!(err.contains("color must be"), "{p}: {err}");
    }
    assert_eq!(s.project.layouts[li], before);
    // Locked, a colour and a null are both changes.
    s.run("layout.update", &json!({"element": legend, "locked": true})).unwrap();
    for p in [json!({"element": legend, "color": "#000000"}), json!({"element": legend, "color": null})] {
        assert!(s.run("layout.update", &p).is_err_and(|e| e.contains("locked")), "{p}");
    }
}

/// A layout text's layer statistics (#2853) are said when the text is added or its text changed
/// with a token that has no figure, each with what it misses; one with a figure, or another
/// change to the text's element, says nothing.
#[test]
fn layout_text_statistics_without_a_figure_are_said() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let run = |s: &mut Session, id: &str, p: Value| {
        let mark = s.notice_mark();
        let out = s.run(id, &p).unwrap();
        let said: Vec<String> =
            s.notices_since(mark).iter().map(|n| n.text.as_str().to_string()).filter(|t| t.contains("shows as written")).collect();
        (out, said)
    };
    let (out, said) = run(&mut s, "layout.addElement", json!({"kind": "text", "text": "{count:Countries} countries", "x": 10, "y": 10}));
    assert_eq!(said, Vec::<String>::new());
    let text = out["element"].clone();
    let (_, said) = run(&mut s, "layout.update", json!({"element": text, "text": "{count:Countries} of {sum:Nowhere:pop}"}));
    assert_eq!(said, ["{sum:Nowhere:pop} shows as written: the map of the layout's first frame has no layer named 'Nowhere'"]);
    let (_, said) = run(&mut s, "layout.update", json!({"element": text, "x": 20}));
    assert_eq!(said, Vec::<String>::new(), "a move doesn't say it again");
    let (_, said) = run(&mut s, "layout.addElement", json!({"kind": "text", "text": "{max:Countries:nosuch}", "x": 10, "y": 40}));
    assert_eq!(said, ["{max:Countries:nosuch} shows as written: 'Countries' has no field named 'nosuch'"]);
    // A publication layout's texts are checked as an added text is.
    let (_, said) = run(
        &mut s,
        "layout.publication",
        json!({"extent": [-46.8, -11.6, -38.5, -2.2], "title": "{count:Nowhere}", "sources": ["{count:Countries}"]}),
    );
    assert_eq!(said, ["{count:Nowhere} shows as written: the map of the layout's first frame has no layer named 'Nowhere'"]);
    // The first frame's map decides every text's figures: another map, which lacks the layer, says
    // what the layout's texts lose, and another change to the frame says nothing.
    s.run("map.new", &json!({"name": "Empty"})).unwrap();
    s.active_layout = Some(0);
    let frame = s.project.layouts[0].first_frame().unwrap();
    let rustgis_map::layout::ElementKind::MapFrame { map: home, .. } = s.project.layouts[0].element(frame).unwrap().kind.clone() else {
        panic!("the first frame is a map frame")
    };
    let (_, said) = run(&mut s, "layout.update", json!({"element": frame, "x": 12}));
    assert_eq!(said, Vec::<String>::new());
    let (_, said) = run(&mut s, "layout.update", json!({"element": frame, "map": "Empty"}));
    assert_eq!(
        said,
        [
            "{count:Countries} shows as written: the map of the layout's first frame has no layer named 'Countries'",
            "{sum:Nowhere:pop} shows as written: the map of the layout's first frame has no layer named 'Nowhere'",
            "{max:Countries:nosuch} shows as written: the map of the layout's first frame has no layer named 'Countries'",
        ]
    );
    let (_, said) = run(&mut s, "layout.update", json!({"element": frame, "map": "Empty"}));
    assert_eq!(said, Vec::<String>::new(), "the same map again says nothing");
    let (_, said) = run(&mut s, "layout.update", json!({"element": frame, "map": home}));
    assert_eq!(
        said,
        [
            "{sum:Nowhere:pop} shows as written: the map of the layout's first frame has no layer named 'Nowhere'",
            "{max:Countries:nosuch} shows as written: 'Countries' has no field named 'nosuch'",
        ],
        "the texts' figures are back, but the two tokens that never had one are said again"
    );
    // So are those of an imported layout, a copy of the first one here.
    let copy = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let (_, said) = run(&mut s, "layout.import", json!({"text": copy}));
    assert_eq!(
        said,
        [
            "{sum:Nowhere:pop} shows as written: the map of the layout's first frame has no layer named 'Nowhere'",
            "{max:Countries:nosuch} shows as written: 'Countries' has no field named 'nosuch'",
        ]
    );
}

/// The first map frame decides every text's figures (#2853), so what changes which frame is first
/// says what the texts lose: deleting it, or drawing another frame under it.
#[test]
fn layout_text_statistics_are_said_when_the_first_frame_changes() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "text", "text": "{count:Countries} countries", "x": 10, "y": 10})).unwrap();
    s.run("map.new", &json!({"name": "Empty"})).unwrap();
    let li = s.active_layout.unwrap();
    let first = s.project.layouts[li].first_frame().unwrap();
    let said = |s: &mut Session, id: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(id, &p).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.as_str().to_string()).filter(|t| t.contains("shows as written")).collect::<Vec<_>>()
    };
    // A second frame, of a map with no such layer, drawn first: the first frame is the one that was.
    let other = s.run("layout.addFrame", &json!({"map": "Empty", "x": 10, "y": 100, "w": 50, "h": 50})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    assert_eq!(s.project.layouts[li].first_frame(), Some(first));
    assert_eq!(
        said(&mut s, "layout.arrange", json!({"element": other, "to": "back"})),
        ["{count:Countries} shows as written: the map of the layout's first frame has no layer named 'Countries'"]
    );
    assert_eq!(s.project.layouts[li].first_frame(), Some(other));
    // Another change of order that leaves the first frame alone says nothing.
    assert_eq!(said(&mut s, "layout.arrange", json!({"element": first, "to": "front"})), Vec::<String>::new());
    // The last frame deleted: no map for the figures at all.
    s.run("layout.removeElement", &json!({"element": other})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.removeElement", &json!({"element": first})).unwrap();
    let told: Vec<String> =
        s.notices_since(mark).iter().map(|n| n.text.as_str().to_string()).filter(|t| t.contains("shows as written")).collect();
    assert_eq!(told, ["{count:Countries} shows as written: the layout has no map frame whose map it would read"]);
}

/// A layout text's layer statistics (#2853) name their layer, so renaming the layer carries them
/// along as it does a chart's or table's layer, in the layouts whose first frame shows that map;
/// another layer's token, and the field, stay as they are.
#[test]
fn renaming_a_layer_renames_it_in_layout_text_statistics() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let text = |s: &mut Session, t: &str| {
        s.run("layout.addElement", &json!({"kind": "text", "text": t, "x": 10, "y": 10})).unwrap()["element"].as_u64().unwrap() as u32
    };
    let first = text(&mut s, "{count:Countries} in {sum:countries:pop_est}; {count:Rivers} {scale} {count:Countries:pop_est}");
    let plain = text(&mut s, "Countries");
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    let li = s.active_layout.unwrap();
    let said = |s: &Session, id: u32| match &s.project.layouts[li].element(id).unwrap().kind {
        rustgis_map::layout::ElementKind::Text { text, .. } => text.clone(),
        _ => panic!("a text"),
    };
    // A count's layer is all that follows its colon, so `Countries:pop_est` is another layer's name.
    assert_eq!(said(&s, first), "{count:Nations} in {sum:Nations:pop_est}; {count:Rivers} {scale} {count:Countries:pop_est}");
    assert_eq!(said(&s, plain), "Countries", "a text with no token is left alone");
}

/// A presentation's map page draws its title over its own map, where a layer statistic is filled
/// in (#2853), so renaming a layer of that map renames it in the title; a page of another map, or
/// with no map frame, keeps its title.
#[test]
fn renaming_a_layer_renames_it_in_a_presentation_map_page_title() {
    let mut s = world();
    s.run("presentation.new", &json!({"name": "P"})).unwrap();
    s.run("presentation.mapPage", &json!({"title": "{count:Countries} countries"})).unwrap();
    s.run("presentation.blankPage", &json!({"title": "{count:Countries} on a blank page"})).unwrap();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    let titles: Vec<String> = s.project.presentations[0].pages.iter().map(|p| p.title.clone()).collect();
    // The first page is the title page a new presentation starts with.
    assert_eq!(titles, ["World Atlas", "{count:Nations} countries", "{count:Countries} on a blank page"]);
    // A title that the new name would take past what a title holds keeps the old name.
    let long = format!("{}{{count:Nations}}", "x".repeat(480));
    s.run("presentation.mapPage", &json!({"title": long})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": "Nations", "name": "The Nations of the whole wide world"})).unwrap();
    let titles: Vec<String> = s.project.presentations[0].pages.iter().map(|p| p.title.clone()).collect();
    assert_eq!(titles[1], "{count:The Nations of the whole wide world} countries");
    assert_eq!(titles[3], long, "past the limit it keeps the old name");
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.as_str().to_string()).collect();
    assert!(said.iter().any(|n| n.contains("1 presentation title(s) keep the old layer name") && n.contains("500")), "{said:?}");
}

/// A presentation map page's title fills its layer statistics (#2853) from the page's map, so a
/// title set or imported with one that has no figure says what it misses (#2999); a page with no
/// map frame, which never fills one in, says nothing.
#[test]
fn a_map_page_title_statistic_without_a_figure_is_said() {
    let mut s = world();
    let home = s.map().name.clone();
    s.run("presentation.new", &json!({"name": "P"})).unwrap();
    let run = |s: &mut Session, id: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(id, &p).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.as_str().to_string()).filter(|t| t.contains("shows as written")).collect::<Vec<_>>()
    };
    let nowhere = "{count:Nowhere} shows as written: the page's map has no layer named 'Nowhere'";
    for title in ["{count:Countries} countries", "{scale} {foo}"] {
        assert_eq!(run(&mut s, "presentation.mapPage", json!({"title": title})), Vec::<String>::new(), "{title}");
    }
    assert_eq!(run(&mut s, "presentation.mapPage", Value::Null), Vec::<String>::new(), "the map's name as the title");
    assert_eq!(run(&mut s, "presentation.mapPage", json!({"title": "{count:Nowhere} and {count:Nowhere}", "at": 0})), [nowhere]);
    assert_eq!(
        run(&mut s, "presentation.mapPage", json!({"title": "{max:Countries:nosuch} {sum:Countries}"})),
        [
            "{max:Countries:nosuch} shows as written: 'Countries' has no field named 'nosuch'",
            "{sum:Countries} shows as written: a sum takes a field: write {sum:Countries:field}",
        ]
    );
    // The page's own map is read, not the active one.
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    s.run("map.activate", &json!({"name": home})).unwrap();
    assert_eq!(
        run(&mut s, "presentation.mapPage", json!({"map": "Other", "title": "{count:Countries}"})),
        ["{count:Countries} shows as written: the page's map has no layer named 'Countries'"]
    );
    // A new title on a map page says it; another change to the page doesn't.
    assert_eq!(run(&mut s, "presentation.updatePage", json!({"page": 0, "title": "{count:Nowhere}"})), [nowhere]);
    for change in [json!({"page": 0, "notes": "n"}), json!({"page": 0, "seconds": 9}), json!({"page": 0, "moveTo": 1})] {
        assert_eq!(run(&mut s, "presentation.updatePage", change.clone()), Vec::<String>::new(), "{change}");
    }
    // A page moved in the same change is still the one read.
    assert_eq!(run(&mut s, "presentation.updatePage", json!({"page": 1, "title": "{count:Nowhere}", "moveTo": 0})), [nowhere]);
    assert_eq!(run(&mut s, "edit.undo", Value::Null), Vec::<String>::new(), "undo says nothing");
    // A blank page draws its title with no map frame.
    let blank = s.project.presentations[0].pages.len();
    s.run("presentation.blankPage", &Value::Null).unwrap();
    assert_eq!(run(&mut s, "presentation.updatePage", json!({"page": blank, "title": "{count:Nowhere}"})), Vec::<String>::new());
    // An imported presentation says each warning once, with how many map pages it is for when
    // more than one.
    s.run("presentation.new", &json!({"name": "Q", "title": "{count:Nowhere}"})).unwrap();
    for title in ["{count:Nowhere}", "{count:Nowhere} {count:Elsewhere}"] {
        s.run("presentation.mapPage", &json!({"title": title})).unwrap();
    }
    let text = serde_json::to_string(&s.project.presentations[1]).unwrap();
    assert_eq!(
        run(&mut s, "presentation.import", json!({"text": text})),
        [
            format!("{nowhere} (in 2 map pages)"),
            "{count:Elsewhere} shows as written: the page's map has no layer named 'Elsewhere'".to_string(),
        ]
    );
}

/// The map of a layout's first frame decides its texts' figures (#2853), so a map deleted that a
/// layout's first frame shows says what its texts lose, as it does for `{map}`; a map no first
/// frame shows says nothing.
#[test]
fn layout_text_statistics_are_said_when_the_first_frames_map_is_deleted() {
    let mut s = world();
    s.run("map.new", &json!({"name": "Detail"})).unwrap();
    s.run("map.new", &json!({"name": "Spare"})).unwrap();
    s.run("map.activate", &json!({"name": "Detail"})).unwrap();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "text", "text": "{count:Countries} countries", "x": 10, "y": 10})).unwrap();
    let said = |s: &mut Session, name: &str| {
        let mark = s.notice_mark();
        s.run("map.remove", &json!({"name": name})).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.as_str().to_string()).filter(|t| t.contains("shows as written")).collect::<Vec<_>>()
    };
    assert_eq!(said(&mut s, "Spare"), Vec::<String>::new());
    assert_eq!(said(&mut s, "Detail"), ["{count:Countries} shows as written: the map of the layout's first frame is not in the project"]);
}

/// A publication's texts are stored with the line breaks the sheet draws them in, but a layer
/// statistic (#2853) whose layer has a space in its name must not be broken at it: a text too wide
/// for its box is kept whole and wrapped when it is drawn, as a `{map}` one is, so every token
/// stays one and the page fills it in.
#[test]
fn a_publications_wrapped_text_keeps_its_statistic_tokens_whole() {
    use rustgis_map::layout::ElementKind;
    let mut s = world();
    let extent = json!([-46.8, -11.6, -38.5, -2.2]);
    let title = "{count:World Countries} ".repeat(12);
    s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": extent, "title": title.trim()})).unwrap();
    let li = s.active_layout.unwrap();
    let Some(ElementKind::Text { text, wrap, .. }) =
        s.project.layouts[li].elements.iter().find(|e| e.name == "Title").map(|e| e.kind.clone())
    else {
        panic!("a title text")
    };
    assert_eq!(text.matches("{count:World Countries}").count(), 12, "{text:?}");
    assert!(wrap, "the page wraps it when it draws");
}

/// A figure's width is only known when the page is drawn, so a publication text with a statistic is
/// always kept whole and wrapped by the page, even one that fits its box as measured (#2853).
#[test]
fn a_publications_text_with_a_statistic_is_wrapped_by_the_page() {
    use rustgis_map::layout::ElementKind;
    let mut s = world();
    let extent = json!([-46.8, -11.6, -38.5, -2.2]);
    s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": extent, "title": "Area {sum:Countries:pop_est}"})).unwrap();
    let li = s.active_layout.unwrap();
    let Some(ElementKind::Text { text, wrap, .. }) =
        s.project.layouts[li].elements.iter().find(|e| e.name == "Title").map(|e| e.kind.clone())
    else {
        panic!("a title text")
    };
    assert_eq!(text, "Area {sum:Countries:pop_est}");
    assert!(wrap, "its figure is as wide as its data makes it, so the page wraps it");
}

/// A publication measures its texts as the page draws them (#2853): a layer statistic by the figure it
/// will show, as `{map}` is by the map's name, so the box is the one a text with that figure written
/// out gets, whatever the token's length.
#[test]
fn a_publication_measures_a_statistic_as_its_figure() {
    let mut s = world();
    let extent = json!([-46.8, -11.6, -38.5, -2.2]);
    let token = "{count:Countries}";
    let figure = rustgis_engine::render::layout::statistic_figures(s.map(), false, &[token]).remove(0).1;
    let height = |s: &mut Session, title: &str| {
        s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": extent, "title": title, "style": "banner"})).unwrap();
        let li = s.active_layout.unwrap();
        s.project.layouts[li].elements.iter().find(|e| e.name == "Title").map(|e| e.h).unwrap()
    };
    // A line of many figures, so what each is measured as decides how many lines the title takes.
    let words = "population of the countries ";
    let with_token = height(&mut s, &format!("{}{token} total", format!("{words}{token} ").repeat(6)));
    let literal = height(&mut s, &format!("{}{figure} total", format!("{words}{figure} ").repeat(6)));
    assert_eq!(with_token, literal, "a token is measured as the {figure} it draws");
}

/// A layer renamed to a longer name must not take a text past the characters a text holds
/// (#2853): the file would cut its tail when read again, so that text keeps the old name and the
/// rename says so; a text that stays within the limit follows.
#[test]
fn renaming_a_layer_leaves_a_statistic_text_that_would_outgrow_its_limit() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let add = |s: &mut Session, text: String| {
        s.run("layout.addElement", &json!({"kind": "text", "text": text, "x": 10, "y": 10})).unwrap()["element"].as_u64().unwrap() as u32
    };
    let full = format!("{}{{count:Countries}}", "x".repeat(4980));
    let small = add(&mut s, "{count:Countries}".into());
    let near = add(&mut s, full.clone());
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "The Countries of the whole wide world"})).unwrap();
    let li = s.active_layout.unwrap();
    let text = |s: &Session, id: u32| match &s.project.layouts[li].element(id).unwrap().kind {
        rustgis_map::layout::ElementKind::Text { text, .. } => text.clone(),
        _ => panic!("a text"),
    };
    assert_eq!(text(&s, small), "{count:The Countries of the whole wide world}");
    assert_eq!(text(&s, near), full, "past the limit it keeps the old name");
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.as_str().to_string()).collect();
    assert!(said.iter().any(|n| n.contains("1 layout text(s) keep the old layer name") && n.contains("5000")), "{said:?}");
}

/// A layout with no map frame has its texts' figures drawn as written; the first frame added is the
/// map they read from, so what it lacks is said (#2853).
#[test]
fn layout_text_statistics_are_said_when_a_first_frame_is_added() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "text", "text": "{count:Nowhere} places", "x": 10, "y": 10})).unwrap();
    let li = s.active_layout.unwrap();
    let frame = s.project.layouts[li].first_frame().unwrap();
    s.run("layout.removeElement", &json!({"element": frame})).unwrap();
    let said = |s: &mut Session, id: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(id, &p).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.as_str().to_string()).filter(|t| t.contains("shows as written")).collect::<Vec<_>>()
    };
    assert_eq!(
        said(&mut s, "layout.addFrame", json!({})),
        ["{count:Nowhere} shows as written: the map of the layout's first frame has no layer named 'Nowhere'"]
    );
    // A second frame is not the first: nothing changes for the texts.
    assert_eq!(said(&mut s, "layout.addFrame", json!({})), Vec::<String>::new());
}

/// A layer renamed to a name a token can't hold (a brace ends it) must not be written into the
/// statistics that name it: they would read another layer, or none (#2853).
#[test]
fn renaming_a_layer_to_a_name_with_braces_leaves_its_statistics() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let id = s
        .run("layout.addElement", &json!({"kind": "text", "text": "{count:Countries} {sum:Countries:pop_est}", "x": 10, "y": 10}))
        .unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    s.run("presentation.new", &json!({"name": "P"})).unwrap();
    s.run("presentation.mapPage", &json!({"title": "{count:Countries} places"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Cities}"})).unwrap();
    let li = s.active_layout.unwrap();
    let text = match &s.project.layouts[li].element(id).unwrap().kind {
        rustgis_map::layout::ElementKind::Text { text, .. } => text.clone(),
        _ => panic!("a text"),
    };
    assert_eq!(text, "{count:Countries} {sum:Countries:pop_est}");
    assert_eq!(s.project.presentations[0].pages[1].title, "{count:Countries} places");
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.as_str().to_string()).collect();
    assert!(said.iter().any(|n| n.contains("1 layout text(s) keep the old layer name") && n.contains("brace")), "{said:?}");
    assert!(said.iter().any(|n| n.contains("1 presentation title(s) keep the old layer name") && n.contains("brace")), "{said:?}");
}

#[test]
fn locked_layout_elements_take_no_change_until_unlocked() {
    use rustgis_map::layout::ElementKind;
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let li = s.active_layout.unwrap();
    let frame = s.project.layouts[li].first_frame().unwrap();
    let legend = s.project.layouts[li].elements.iter().find(|e| e.name == "Legend").unwrap().id;
    let title = s.run("layout.addElement", &json!({"kind": "text", "text": "Title", "x": 10, "y": 10})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    s.run("layout.update", &json!({"element": title, "locked": true})).unwrap();
    let before = s.project.layouts[li].element(title).unwrap().clone();
    assert!(before.locked);
    // Every change is refused, and the element stays as it was.
    for bad in [
        json!({"x": 50}),
        json!({"w": 80, "h": 20}),
        json!({"text": "Oops"}),
        json!({"name": "T"}),
        json!({"visible": false}),
        json!({"locked": true, "x": 1}),
    ] {
        let mut p = bad.clone();
        p["element"] = json!(title);
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.contains("locked"), "{bad}: {err}");
    }
    assert_eq!(s.project.layouts[li].element(title), Some(&before));
    assert!(s.run("layout.removeElement", &json!({"element": title})).is_err_and(|e| e.contains("locked")));
    assert!(s.project.layouts[li].element(title).is_some());
    // Locking it again, or a null value, changes nothing and isn't refused.
    s.run("layout.update", &json!({"element": title, "locked": true, "x": null})).unwrap();
    // A copy can be made, and it isn't locked.
    let copy = s.run("layout.duplicateElement", &json!({"element": title})).unwrap()["element"].as_u64().unwrap() as u32;
    assert!(!s.project.layouts[li].element(copy).unwrap().locked);
    // Unlocking may come with other changes.
    s.run("layout.update", &json!({"element": title, "locked": false, "x": 50})).unwrap();
    let e = s.project.layouts[li].element(title).unwrap();
    assert_eq!((e.locked, e.x), (false, 50.0));
    // Locking and moving at once: it moves, then locks.
    s.run("layout.update", &json!({"element": title, "x": 60, "locked": true})).unwrap();
    let e = s.project.layouts[li].element(title).unwrap();
    assert_eq!((e.locked, e.x), (true, 60.0));
    // Undone, the lock goes back as any other change does.
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(!s.project.layouts[li].element(title).unwrap().locked);

    // A locked map frame keeps its extent and gets no grid or extent indicator…
    s.run("layout.update", &json!({"element": frame, "locked": true})).unwrap();
    let kind = s.project.layouts[li].element(frame).unwrap().kind.clone();
    assert!(s.run("layout.frameZoom", &json!({"element": frame, "to": "full"})).is_err_and(|e| e.contains("locked")));
    assert!(s.run("layout.update", &json!({"element": frame, "scale": 1_000_000})).is_err_and(|e| e.contains("locked")));
    assert!(s.run("layout.addElement", &json!({"kind": "grid", "frame": frame})).is_err_and(|e| e.contains("locked")));
    let inset = s.run("layout.addFrame", &json!({"x": 150, "y": 150, "w": 40, "h": 40})).unwrap()["element"].as_u64().unwrap() as u32;
    assert!(
        s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": inset})).is_err_and(|e| e.contains("locked"))
    );
    assert_eq!(s.project.layouts[li].element(frame).unwrap().kind, kind);
    // …but a map series still turns its pages.
    s.run("layout.update", &json!({"element": frame, "locked": false})).unwrap();
    s.run("layout.series", &json!({"layer": "Lakes", "frame": frame})).unwrap();
    s.run("layout.update", &json!({"element": frame, "locked": true})).unwrap();
    let center = |s: &Session| match &s.project.layouts[li].element(frame).unwrap().kind {
        ElementKind::MapFrame { center, .. } => *center,
        _ => panic!("not a frame"),
    };
    let first = center(&s);
    s.run("layout.seriesPage", &json!({"page": "next"})).unwrap();
    assert_ne!(center(&s), first, "the series moved the locked frame");

    // A frame whose surround is locked isn't deleted: the surround would go with it.
    s.run("layout.update", &json!({"element": frame, "locked": false})).unwrap();
    s.run("layout.update", &json!({"element": legend, "locked": true})).unwrap();
    let err = s.run("layout.removeElement", &json!({"element": frame})).unwrap_err();
    assert!(err.contains("Legend"), "{err}");
    assert!(s.project.layouts[li].element(frame).is_some() && s.project.layouts[li].element(legend).is_some());

    // Saved with the lock, and a layout from before locks loads unlocked.
    let saved = serde_json::to_value(&s.project.layouts[li]).unwrap();
    let back: rustgis_map::layout::Layout = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!(back, s.project.layouts[li]);
    let old = saved["elements"].as_array().unwrap().iter().find(|e| e["id"] == json!(copy)).unwrap();
    assert!(old.get("locked").is_none(), "an unlocked element doesn't write the field");
    let mut older = saved.clone();
    for e in older["elements"].as_array_mut().unwrap() {
        e.as_object_mut().unwrap().remove("locked");
    }
    let back: rustgis_map::layout::Layout = serde_json::from_value(older).unwrap();
    assert!(back.elements.iter().all(|e| !e.locked));
}

#[test]
fn layout_shapes_are_added_restyled_and_saved() {
    use rustgis_map::layout::{ElementKind, LineDir};
    let mut s = world();
    s.run("layout.new", &json!({"name": "Shapes", "template": "blank"})).unwrap();
    let li = s.active_layout.unwrap();
    let add = |s: &mut Session, p: Value| s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap() as u32;
    let rect = add(&mut s, json!({"kind": "rectangle", "x": 20, "y": 20, "w": 60, "h": 30}));
    let circle = add(&mut s, json!({"kind": "circle"}));
    let ellipse = add(&mut s, json!({"kind": "ellipse", "fill": "#FF000080"}));
    let line = add(&mut s, json!({"kind": "line", "dir": "vertical", "width": 3}));
    let l = &s.project.layouts[li];
    let e = |id: u32| l.element(id).unwrap();
    // A rectangle given a box is a shape; without one it's still the page's neatline.
    assert_eq!((e(rect).name.as_str(), e(rect).x, e(rect).w), ("Rectangle", 20.0, 60.0));
    assert!(matches!(e(rect).kind, ElementKind::Rectangle { .. }));
    assert_eq!(e(circle).name, "Circle");
    assert_eq!(e(circle).w, e(circle).h, "a circle's box is square");
    assert!(e(ellipse).w > e(ellipse).h);
    assert!(matches!(e(ellipse).kind, ElementKind::Ellipse { fill, .. } if fill.a() == 0x80));
    assert!(matches!(e(line).kind, ElementKind::Line { dir: LineDir::Vertical, width, .. } if width == 3.0));
    assert!(e(line).h > e(line).w, "a vertical line's box is tall");

    // Restyled through layout.update; the outline is "outline" or "color".
    s.run("layout.update", &json!({"element": circle, "fill": "#00FF00", "color": "#0000FF", "width": 0})).unwrap();
    s.run("layout.update", &json!({"element": line, "dir": "rising", "color": "#123456"})).unwrap();
    let l = &s.project.layouts[li];
    match &l.element(circle).unwrap().kind {
        ElementKind::Ellipse { fill, outline, width, .. } => {
            assert_eq!((fill.hex(), outline.hex(), *width), ("#00FF00".into(), "#0000FF".into(), 0.0))
        }
        k => panic!("{k:?}"),
    }
    match &l.element(line).unwrap().kind {
        ElementKind::Line { color, width, dir, .. } => assert_eq!((color.hex(), *width, *dir), ("#123456".into(), 3.0, LineDir::Rising)),
        k => panic!("{k:?}"),
    }
    // Bad values change nothing.
    for bad in [
        json!({"kind": "line", "dir": "sideways"}),
        json!({"kind": "line", "dir": 3}),
        json!({"kind": "line", "width": "thick"}),
        json!({"kind": "circle", "fill": "red"}),
        json!({"kind": "ellipse", "width": true}),
    ] {
        assert!(s.run("layout.addElement", &bad).is_err(), "{bad}");
    }
    for bad in [
        json!({"element": line, "dir": "up"}),
        json!({"element": line, "dir": 1}),
        json!({"element": circle, "width": "thick"}),
        json!({"element": rect, "outline": "#XYZ"}),
    ] {
        assert!(s.run("layout.update", &bad).is_err(), "{bad}");
    }
    assert!(matches!(s.project.layouts[li].element(line).unwrap().kind, ElementKind::Line { dir: LineDir::Rising, .. }));
    // A null width or direction is left as it is.
    s.run("layout.update", &json!({"element": line, "width": null, "dir": null})).unwrap();
    assert!(matches!(s.project.layouts[li].element(line).unwrap().kind,
        ElementKind::Line { dir: LineDir::Rising, width, .. } if width == 3.0));
    // Any part of a box makes a rectangle a shape, not the page's neatline.
    let partial = add(&mut s, json!({"kind": "rectangle", "x": 30, "y": 40, "h": 10}));
    let e = s.project.layouts[li].element(partial).unwrap();
    assert_eq!((e.name.as_str(), e.x, e.y, e.h), ("Rectangle 2", 30.0, 40.0, 10.0));
    for (p, name) in [(json!({"kind": "rectangle"}), "Neatline"), (json!({"kind": "rectangle", "x": null, "w": null}), "Neatline 2")] {
        let neat = add(&mut s, p);
        assert_eq!(s.project.layouts[li].element(neat).unwrap().name, name);
    }
    // Saved and read back.
    let back: rustgis_map::layout::Layout = serde_json::from_value(serde_json::to_value(&s.project.layouts[li]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[li]);
}

#[test]
fn layout_arrows_point_turn_and_keep_their_length() {
    use rustgis_map::layout::{ElementKind, LineHead, line_angle, line_length};
    let mut s = world();
    s.run("layout.new", &json!({"name": "Arrows", "template": "blank"})).unwrap();
    let li = s.active_layout.unwrap();
    // The angle, length, heads and name of a line element.
    let read = |s: &Session, id: u32| {
        let e = s.project.layouts[li].element(id).unwrap();
        match e.kind {
            ElementKind::Line { dir, head, .. } => {
                let r = (e.x, e.y, e.w, e.h);
                (line_angle(r, dir, head), line_length(r, dir), head, e.name.clone(), (e.x + e.w / 2.0, e.y + e.h / 2.0))
            }
            ref k => panic!("{k:?}"),
        }
    };
    let id = s.run("layout.addElement", &json!({"kind": "arrow", "angle": 45, "length": 50})).unwrap()["element"].as_u64().unwrap() as u32;
    let (a, len, head, name, centre) = read(&s, id);
    assert!((a - 45.0).abs() < 1e-9 && (len - 50.0).abs() < 1e-9, "{a}° {len} mm");
    assert_eq!((head, name.as_str()), (LineHead::End, "Arrow"));

    // Turned to point left: the head moves to the line's start; length and centre stay.
    s.run("layout.update", &json!({"element": id, "angle": 180})).unwrap();
    let (a, len, head, _, c) = read(&s, id);
    assert!((a.abs() - 180.0).abs() < 1e-9 && (len - 50.0).abs() < 1e-9, "{a}° {len} mm");
    assert_eq!(head, LineHead::Start);
    assert!((c.0 - centre.0).abs() < 1e-9 && (c.1 - centre.1).abs() < 1e-9);
    // Made longer, it keeps pointing the same way.
    s.run("layout.update", &json!({"element": id, "length": 80})).unwrap();
    let (a, len, ..) = read(&s, id);
    assert!((a.abs() - 180.0).abs() < 1e-9 && (len - 80.0).abs() < 1e-9);
    // Two heads, then none: a plain line.
    s.run("layout.update", &json!({"element": id, "head": "both"})).unwrap();
    assert_eq!(read(&s, id).2, LineHead::Both);

    // A plain line takes an angle too; other elements don't.
    let line = s.run("layout.addElement", &json!({"kind": "line", "angle": -30})).unwrap()["element"].as_u64().unwrap() as u32;
    assert_eq!(read(&s, line).3, "Line");
    let rect = s.run("layout.addElement", &json!({"kind": "rectangle", "w": 20, "h": 20})).unwrap()["element"].as_u64().unwrap() as u32;
    for bad in [
        json!({"element": rect, "angle": 10}),
        json!({"element": id, "head": "sideways"}),
        json!({"element": id, "angle": "steep"}),
        json!({"element": id, "length": 0}),
        json!({"element": id, "length": -5}),
    ] {
        assert!(s.run("layout.update", &bad).is_err(), "{bad}");
    }
    assert!(s.run("layout.addElement", &json!({"kind": "arrow", "head": "up"})).is_err());
    assert_eq!(read(&s, id).2, LineHead::Both, "bad values changed nothing");
    // Undo turns it back.
    s.run("edit.undo", &Value::Null).unwrap(); // the rectangle
    s.run("edit.undo", &Value::Null).unwrap(); // the line
    s.run("edit.undo", &Value::Null).unwrap(); // both heads
    s.run("edit.undo", &Value::Null).unwrap(); // the length
    let (a, len, ..) = read(&s, id);
    assert!((a.abs() - 180.0).abs() < 1e-9 && (len - 50.0).abs() < 1e-9);
}

#[test]
fn layout_arrows_keep_shallow_and_steep_angles_exactly() {
    use rustgis_map::layout::{ElementKind, line_angle, line_length};
    let mut s = world();
    s.run("layout.new", &json!({"name": "Arrows", "template": "blank"})).unwrap();
    let li = s.active_layout.unwrap();
    let read = |s: &Session, id: u32| {
        let e = s.project.layouts[li].element(id).unwrap();
        match e.kind {
            ElementKind::Line { dir, head, .. } => {
                let r = (e.x, e.y, e.w, e.h);
                (line_angle(r, dir, head), line_length(r, dir), (e.x, e.y))
            }
            ref k => panic!("{k:?}"),
        }
    };
    let add = |s: &mut Session, p: Value| s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap() as u32;
    // A box under 5 mm one way is not stretched to the minimum a dragged element gets.
    for (angle, length) in [(3.0, 60.0), (85.0, 50.0), (-2.0, 40.0)] {
        let id = add(&mut s, json!({"kind": "arrow", "angle": angle, "length": length}));
        let (a, len, _) = read(&s, id);
        assert!((a - angle).abs() < 1e-9 && (len - length).abs() < 1e-9, "{angle}°: {a}° {len} mm");
    }
    // x and y move an angled line without bending it, when added or turned.
    let id = add(&mut s, json!({"kind": "arrow", "angle": 30, "length": 40, "x": 12, "y": 34}));
    assert_eq!(read(&s, id).2, (12.0, 34.0));
    s.run("layout.update", &json!({"element": id, "angle": 60, "x": 50})).unwrap();
    let (a, len, (x, _)) = read(&s, id);
    assert!((a - 60.0).abs() < 1e-9 && (len - 40.0).abs() < 1e-9 && x == 50.0, "{a}° {len} mm at {x}");
    // A length is more than 0 when added too, and a dir doesn't come with an angle or a length.
    assert!(s.run("layout.addElement", &json!({"kind": "arrow", "angle": 10, "length": 0})).is_err());
    assert!(s.run("layout.addElement", &json!({"kind": "line", "angle": 10, "dir": "falling"})).is_err());
    for bad in [json!({"element": id, "dir": "rising", "angle": 10}), json!({"element": id, "dir": "falling", "length": 30})] {
        assert!(s.run("layout.update", &bad).is_err(), "{bad}");
    }
}

#[test]
fn merged_undo_steps_undo_as_one() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "Merge"})).unwrap();
    let li = s.active_layout.unwrap();
    let title = s.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().clone();
    let at = |s: &Session| s.project.layouts[li].element(title.id).map(|e| (e.x, e.y)).unwrap();
    let nudge = |s: &mut Session, key: &str, x: f64| {
        s.merge_undo(key);
        s.run("layout.update", &json!({"element": title.id, "x": x})).unwrap();
    };
    let depth = s.undo_depth();
    // A run under one key is one step.
    for x in [10.0, 11.0, 12.0] {
        nudge(&mut s, "a", x);
    }
    assert_eq!(s.undo_depth(), depth + 1);
    // A change in between starts a new step, even under the same key; so does another key.
    s.run("layout.update", &json!({"element": title.id, "y": 5.0})).unwrap();
    nudge(&mut s, "a", 13.0);
    nudge(&mut s, "b", 14.0);
    assert_eq!(s.undo_depth(), depth + 4);
    // Undoing a run goes back to before its first change.
    for _ in 0..4 {
        s.run("edit.undo", &Value::Null).unwrap();
    }
    assert_eq!(at(&s), (title.x, title.y));
    // After an undo the same key starts afresh, not merging into the step before.
    nudge(&mut s, "a", 20.0);
    nudge(&mut s, "a", 21.0);
    assert_eq!(s.undo_depth(), depth + 1);
    // A key asked for by a command that failed is gone after it: the next change is its own step.
    s.merge_undo("a");
    assert!(s.run("layout.update", &json!({"element": 999_999, "x": 1})).is_err());
    s.run("layout.update", &json!({"element": title.id, "x": 30.0})).unwrap();
    assert_eq!(s.undo_depth(), depth + 2);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(at(&s).0, 21.0);
    // So is one asked for by a command refused before it ran (unknown, blocked).
    nudge(&mut s, "c", 40.0);
    s.merge_undo("c");
    assert!(s.run("no.such.command", &Value::Null).is_err());
    let before = s.undo_depth();
    s.run("layout.update", &json!({"element": title.id, "x": 41.0})).unwrap();
    assert_eq!(s.undo_depth(), before + 1);

    // Failed admission, including the plugin branch, also consumes the next-command merge key.
    let mut refused_merges = Vec::new();
    for (index, id) in ["map.addTiles", "plugin:missing-merge-test"].into_iter().enumerate() {
        let x = 50.0 + index as f64 * 10.0;
        nudge(&mut s, "refused", x);
        s.merge_undo("refused");
        let denied = s
            .with_scope(rustgis_engine::policy::Scope::peer(), |s| {
                s.run(id, &json!({"url":"https://merge-refusal.invalid/{z}/{x}/{y}.png"}))
            })
            .unwrap();
        assert!(denied.is_err(), "the command must be refused before its handler runs");
        let before = s.undo_depth();
        s.run("layout.update", &json!({"element":title.id,"x":x+1.0})).unwrap();
        let separate = s.undo_depth() == before + 1;
        s.run("edit.undo", &Value::Null).unwrap();
        refused_merges.push((id, separate, at(&s).0 == x));
    }
    assert!(
        refused_merges.iter().all(|(_, separate, restored)| *separate && *restored),
        "failed admission reused its merge key: {refused_merges:?}"
    );
}

#[test]
fn layout_guides_are_set_kept_and_undone() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "G"})).unwrap();
    let li = s.active_layout.unwrap();
    let r = s.run("layout.guides", &json!({"x": [20, 148.5], "y": [30]})).unwrap();
    assert_eq!(r, json!({"x": [20.0, 148.5], "y": [30.0]}));
    // A list given replaces that direction only.
    s.run("layout.guides", &json!({"y": [10, 40]})).unwrap();
    let g = s.project.layouts[li].guides.clone();
    assert_eq!((g.x, g.y), (vec![20.0, 148.5], vec![10.0, 40.0]));
    // Bad positions change nothing.
    for bad in [json!({"x": [1, "a"]}), json!({"x": [1e9]}), json!({"y": 5}), json!({"x": vec![1.0; 65]})] {
        assert!(s.run("layout.guides", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.project.layouts[li].guides.y, vec![10.0, 40.0]);
    // Saved with the layout, and only when there are some.
    let saved = serde_json::to_value(&s.project.layouts[li]).unwrap();
    assert_eq!(saved["guides"]["x"], json!([20.0, 148.5]));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.layouts[li].guides.y, vec![30.0], "undo restores the guides before");
    s.run("layout.guides", &json!({"clear": true})).unwrap();
    assert!(s.project.layouts[li].guides.is_empty());
    assert!(serde_json::to_value(&s.project.layouts[li]).unwrap().get("guides").is_none());
}

#[test]
fn layout_names_keep_to_200_characters_with_their_number() {
    let mut s = world();
    let long = "é".repeat(200);
    s.run("layout.new", &json!({"name": long})).unwrap();
    let r = s.run("layout.new", &json!({"name": long})).unwrap();
    let name = r["name"].as_str().unwrap_or_default().to_string();
    assert_eq!((name.chars().count(), name.ends_with(" 2")), (200, true), "{name}");
    s.run("layout.new", &json!({"name": "Other"})).unwrap();
    let r = s.run("layout.rename", &json!({"name": "Other", "newName": long})).unwrap();
    let name = r["name"].as_str().unwrap_or_default();
    assert_eq!((name.chars().count(), name.ends_with(" 3")), (200, true), "{name}");
}

#[test]
fn map_duplicate_copies_a_map_beside_it_and_leaves_layouts_alone() {
    use rustgis_map::layout::ElementKind;
    let mut s = world();
    let first = s.map().name.clone();
    let layers = s.map().layers.len();
    s.run("layout.new", &json!({"page": "a4"})).unwrap();
    s.run("select.byAttributes", &json!({"layer": "Cities", "where": "name = 'Paris'"})).unwrap();
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    // A map out of view, copied beside it and brought into view.
    let r = s.run("map.duplicate", &json!({"map": first})).unwrap();
    let copy = format!("{first} copy");
    assert_eq!(r["name"], copy.as_str());
    let names: Vec<&str> = s.project.maps.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, [first.as_str(), copy.as_str(), "Second"]);
    assert_eq!((s.project.active_map, s.map().layers.len()), (1, layers));
    assert_eq!(s.active_layer, s.map().layers.first().map(|l| l.id));
    // The copy's own: no selection, and changing it leaves the original alone.
    assert_eq!(s.map().selection_count(), 0);
    assert!(s.project.maps[0].selection_count() > 0);
    s.map_mut().layers[0].name = "Changed".into();
    s.map_mut().layers[0].dataset.features.truncate_rows(0);
    assert_ne!(s.project.maps[0].layers[0].name, "Changed");
    assert!(!s.project.maps[0].layers[0].dataset.features.is_empty());
    // Layouts keep showing the original.
    let frames: Vec<&str> = s.project.layouts[0]
        .elements
        .iter()
        .filter_map(|e| match &e.kind {
            ElementKind::MapFrame { map, .. } => Some(map.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(frames, [first.as_str()]);
    // Copying again numbers the name; a given name is used; one undo removes a copy.
    assert_eq!(s.run("map.duplicate", &json!({"map": first})).unwrap()["name"], format!("{copy} 2"));
    assert_eq!(s.run("map.duplicate", &json!({"name": " Atlas "})).unwrap()["name"], "Atlas");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.maps.len(), 4);
    for m in [json!(0), json!("Nowhere")] {
        assert!(s.run("map.duplicate", &json!({"map": m})).is_err(), "{m}");
    }
    // A name at the limit keeps to 200 characters with " copy".
    s.run("map.rename", &json!({"name": "é".repeat(200)})).unwrap();
    let name = s.run("map.duplicate", &Value::Null).unwrap()["name"].as_str().unwrap_or_default().to_string();
    assert_eq!((name.chars().count(), name.ends_with(" copy")), (200, true), "{name}");
}

#[test]
fn layout_duplicate_copies_every_element_and_opens_the_copy() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "Europe", "page": "a4"})).unwrap();
    s.run("layout.new", &json!({"name": "Other"})).unwrap();
    let r = s.run("layout.duplicate", &json!({"layout": "europe"})).unwrap();
    assert_eq!((r["name"].as_str(), r["layout"].as_u64()), (Some("Europe copy"), Some(1)));
    let names: Vec<&str> = s.project.layouts.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Europe", "Europe copy", "Other"]);
    assert_eq!(s.active_layout, Some(1));
    let (a, b) = (&s.project.layouts[0], &s.project.layouts[1]);
    assert_eq!((&a.elements, a.width, a.height), (&b.elements, b.width, b.height));
    s.project.layouts[1].elements.clear();
    assert!(!s.project.layouts[0].elements.is_empty());
    // The open layout by default, with a given name; one undo removes it.
    assert_eq!(s.run("layout.duplicate", &json!({"newName": "Print"})).unwrap()["name"], "Print");
    assert_eq!(s.active_layout, Some(2));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.layouts.len(), 3);
    // Undo takes the copy away, so the layout open before it opens again, not whatever sits at
    // the copy's old position; an open layout the undo keeps stays open (redo).
    let open = |s: &Session| s.project.layouts.get(s.active_layout.unwrap_or(usize::MAX)).map(|l| l.name.clone());
    assert_eq!(open(&s).as_deref(), Some("Europe copy"));
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!((open(&s).as_deref(), s.project.layouts[2].name.as_str()), (Some("Europe copy"), "Print"));
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("layout.activate", &json!({"name": "Other"})).unwrap();
    s.run("layout.duplicate", &json!({"layout": "Europe"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(open(&s).as_deref(), Some("Other"));
    // Undoing a change made on the map leaves the layout opened since then open, and the map
    // view stays the map view.
    s.run("layout.close", &Value::Null).unwrap();
    s.run("map.rename", &json!({"name": "Atlas"})).unwrap();
    s.run("layout.activate", &json!({"name": "Europe"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(open(&s).as_deref(), Some("Europe"));
    s.run("layout.close", &Value::Null).unwrap();
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(s.active_layout, None);
    // A selector that is neither a name nor an index never falls back to the open layout.
    for l in [json!("Nowhere"), json!(false), json!(-1), json!(9), json!(["Europe"])] {
        assert!(s.run("layout.duplicate", &json!({"layout": l})).is_err(), "{l}");
    }
    assert_eq!(s.project.layouts.len(), 3);
    assert!(s.run("layout.duplicate", &json!({"layout": 0.0})).is_ok(), "an index sent as a float (forms)");
}

/// Text graphics can be bold (#516): added, styled or edited so; a graphics layer made before the
/// field reads as not bold and gains the field when one is made bold.
#[test]
fn text_graphics_can_be_bold() {
    use rustgis_map::graphics;
    let mut s = world();
    let a = s.run("graphics.add", &json!({"shape": "text", "points": [[10, 50]], "text": "A", "bold": true})).unwrap();
    let id = a["layer"].as_u64().unwrap() as u32;
    let b = s.run("graphics.add", &json!({"shape": "text", "points": [[20, 40]], "text": "B", "layer": id})).unwrap();
    let (ra, rb) = (a["row"].as_u64().unwrap() as usize, b["row"].as_u64().unwrap() as usize);
    let ds = |s: &Session| s.map().layer(id).unwrap().dataset.clone();
    assert!(graphics::bold(&ds(&s), ra) && !graphics::bold(&ds(&s), rb));
    s.run("graphics.edit", &json!({"layer": id, "row": rb, "bold": true})).unwrap();
    assert!(graphics::bold(&ds(&s), rb));
    s.run("select.rows", &json!({"layer": id, "rows": [ra]})).unwrap();
    s.run("graphics.style", &json!({"bold": false})).unwrap();
    assert!(!graphics::bold(&ds(&s), ra));
    // A layer from before the field: not bold, until made so.
    let l = s.map_mut().layer_mut(id).unwrap();
    let fi = l.dataset.field_index("bold").unwrap();
    l.dataset.fields.remove(fi);
    l.dataset.features.edit_rows(|rows| {
        rows.iter_mut().for_each(|f| {
            f.attrs.remove(fi);
        });
    });
    assert!(!graphics::bold(&ds(&s), rb));
    s.run("graphics.edit", &json!({"layer": id, "row": rb, "bold": true})).unwrap();
    assert!(graphics::bold(&ds(&s), rb) && !graphics::bold(&ds(&s), ra));
}

/// Text graphics take italic, alignment and letter spacing (#535) as a layout's text does: added,
/// styled or edited so, checked and limited the same; a layer made before the fields reads as
/// plain text and gains each field when it is first set; one typed wrong in the attribute table
/// reads as plain too.
#[test]
fn text_graphics_take_italic_alignment_and_letter_spacing() {
    use rustgis_map::graphics;
    use rustgis_map::layout::TextAlign;
    let mut s = world();
    let a = s
        .run(
            "graphics.add",
            &json!({"shape": "text", "points": [[10, 50]], "text": "A\nB", "italic": true, "align": "center", "letterSpacing": 3}),
        )
        .unwrap();
    let id = a["layer"].as_u64().unwrap() as u32;
    let b = s.run("graphics.add", &json!({"shape": "text", "points": [[20, 40]], "text": "B", "layer": id})).unwrap();
    let (ra, rb) = (a["row"].as_u64().unwrap() as usize, b["row"].as_u64().unwrap() as usize);
    let ds = |s: &Session| s.map().layer(id).unwrap().dataset.clone();
    let style = |s: &Session, r| (graphics::italic(&ds(s), r), graphics::align(&ds(s), r), graphics::letter_spacing(&ds(s), r));
    assert_eq!(style(&s, ra), (true, TextAlign::Center, 3.0));
    assert_eq!(style(&s, rb), (false, TextAlign::Left, 0.0), "not given: plain");
    // Edited, styled and limited as a layout's text is.
    s.run("graphics.edit", &json!({"layer": id, "row": rb, "align": "Right", "letterSpacing": 900})).unwrap();
    assert_eq!(style(&s, rb), (false, TextAlign::Right, 50.0));
    s.run("graphics.edit", &json!({"layer": id, "row": rb, "letterSpacing": -40})).unwrap();
    assert_eq!(style(&s, rb).2, -5.0);
    s.run("select.rows", &json!({"layer": id, "rows": [ra]})).unwrap();
    s.run("graphics.style", &json!({"italic": false})).unwrap();
    assert_eq!(style(&s, ra), (false, TextAlign::Center, 3.0), "only what is given changes");
    // Wrong values are refused, and change nothing; the message names the parameter.
    for (bad, name) in
        [(json!({"align": "up"}), "alignment"), (json!({"italic": "maybe"}), "italic"), (json!({"letterSpacing": "wide"}), "letterSpacing")]
    {
        let mut p = bad.clone();
        p["layer"] = json!(id);
        p["row"] = json!(ra);
        let err = s.run("graphics.edit", &p).unwrap_err();
        assert!(err.contains(name), "{bad}: {err}");
        let mut p = bad;
        p["shape"] = json!("text");
        p["points"] = json!([[0, 0]]);
        p["text"] = json!("C");
        assert!(s.run("graphics.add", &p).is_err());
    }
    assert_eq!(style(&s, ra), (false, TextAlign::Center, 3.0));
    assert!(s.run("graphics.style", &json!({})).unwrap_err().contains("letterSpacing"), "the style's own words list them");
    // Placed again with a style: both happen; with a bad style, neither (the session puts back a
    // command that fails); with only nulls for a style, it is just placed.
    let at = |s: &Session| ds(s).features[ra].geometry.clone();
    let before = at(&s);
    for bad in [json!({"align": "up"}), json!({"fill": "red"})] {
        let mut p = bad;
        p["layer"] = json!(id);
        p["row"] = json!(ra);
        p["points"] = json!([[11, 50]]);
        assert!(s.run("graphics.edit", &p).is_err());
        assert_eq!(at(&s), before, "placed again though its style was refused");
    }
    s.run("graphics.edit", &json!({"layer": id, "row": ra, "points": [[12, 50]], "italic": null, "fill": null})).unwrap();
    let nulls = at(&s);
    assert!(nulls != before && !graphics::italic(&ds(&s), ra), "nulls are no style: placed, style kept");
    s.run("graphics.edit", &json!({"layer": id, "row": ra, "points": [[11, 50]], "italic": true})).unwrap();
    assert!(graphics::italic(&ds(&s), ra) && at(&s) != nulls);
    // A layer from before the fields: plain, until each is set.
    let l = s.map_mut().layer_mut(id).unwrap();
    for name in ["italic", "align", "letter_spacing"] {
        let fi = l.dataset.field_index(name).unwrap();
        l.dataset.fields.remove(fi);
        l.dataset.features.edit_rows(|rows| {
            rows.iter_mut().for_each(|f| {
                f.attrs.remove(fi);
            });
        });
    }
    assert_eq!(style(&s, ra), (false, TextAlign::Left, 0.0));
    s.run("graphics.edit", &json!({"layer": id, "row": ra, "align": "center"})).unwrap();
    assert_eq!(style(&s, ra), (false, TextAlign::Center, 0.0));
    assert!(ds(&s).field_index("align").is_some() && ds(&s).field_index("italic").is_none(), "only the field set is gained");
    // Typed wrong in the attribute table: read as plain, within range.
    let l = s.map_mut().layer_mut(id).unwrap();
    let (fa, fs) = (
        l.dataset.ensure_field("align", rustgis_data::FieldType::Text),
        l.dataset.ensure_field("letter_spacing", rustgis_data::FieldType::Double),
    );
    l.dataset.features.set_value(ra, fa, rustgis_data::Value::Text("sideways".into()));
    l.dataset.features.set_value(ra, fs, rustgis_data::Value::Float(f64::NAN));
    assert_eq!(style(&s, ra), (false, TextAlign::Left, 0.0));
}

/// Text graphics pasted into a graphics layer made before their style fields keep their style
/// (#583): the layer gains the fields they carry, from the session's clipboard and from GeoJSON
/// text alike; features that aren't graphics add none, even with a field of the same name.
#[test]
fn pasted_graphics_keep_their_style_in_an_older_graphics_layer() {
    use rustgis_map::graphics;
    use rustgis_map::layout::TextAlign;
    let mut s = world();
    let a = s
        .run(
            "graphics.add",
            &json!({"shape": "text", "points": [[10, 50]], "text": "Styled", "bold": true, "italic": true, "align": "right", "letterSpacing": 4}),
        )
        .unwrap();
    let (from, row) = (a["layer"].as_u64().unwrap() as u32, a["row"].as_u64().unwrap() as usize);
    // A graphics layer from before the style fields.
    let old = |s: &mut Session, name: &str| {
        let id = s.run("graphics.newLayer", &json!({"name": name})).unwrap()["layer"].as_u64().unwrap() as u32;
        let l = s.map_mut().layer_mut(id).unwrap();
        for f in ["bold", "italic", "align", "letter_spacing"] {
            let fi = l.dataset.field_index(f).unwrap();
            l.dataset.fields.remove(fi);
            l.dataset.features.edit_rows(|rows| {
                rows.iter_mut().for_each(|ft| {
                    ft.attrs.remove(fi);
                });
            });
        }
        id
    };
    let style = |s: &Session, id: u32| {
        let ds = &s.map().layer(id).unwrap().dataset;
        let r = ds.features.len() - 1;
        (graphics::bold(ds, r), graphics::italic(ds, r), graphics::align(ds, r), graphics::letter_spacing(ds, r))
    };
    s.run("select.rows", &json!({"layer": from, "rows": [row]})).unwrap();
    let text = s.run("edit.copy", &Value::Null).unwrap()["text"].as_str().unwrap().to_string();
    // From the session's clipboard (the Paste command) and from its GeoJSON (Ctrl+V in the app).
    for via_text in [false, true] {
        let to = old(&mut s, "Older");
        let mut p = json!({"layer": to});
        if via_text {
            p["text"] = json!(text);
        }
        s.run("edit.paste", &p).unwrap();
        assert_eq!(style(&s, to), (true, true, TextAlign::Right, 4.0), "via text: {via_text}");
    }
    // Features that aren't graphics add no field, though one is named as a style: with no `kind`,
    // or with a `kind` of their own that isn't a graphic's.
    for properties in [r#"{"align":"N"}"#, r#"{"kind":"inspection","align":"center"}"#] {
        let to = old(&mut s, "Notes");
        let plain = format!(
            r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","geometry":{{"type":"Point","coordinates":[1,2]}},"properties":{properties}}}]}}"#
        );
        s.run("edit.paste", &json!({"layer": to, "text": plain})).unwrap();
        assert!(s.map().layer(to).unwrap().dataset.field_index("align").is_none(), "{properties}");
    }
    // Pasted together, a graphic with no alignment and another feature with one: the feature's
    // value doesn't make the layer gain the field.
    let to = old(&mut s, "Mixed");
    let mixed = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{"kind":"text","text":"A"}},
        {"type":"Feature","geometry":{"type":"Point","coordinates":[3,4]},"properties":{"kind":"inspection","align":"center"}}]}"#;
    s.run("edit.paste", &json!({"layer": to, "text": mixed})).unwrap();
    assert!(s.map().layer(to).unwrap().dataset.field_index("align").is_none());
}

/// A text graphic is placed again by its points (dragged on the map, #516), as one undo step;
/// other shapes move with `edit.move`.
#[test]
fn a_text_graphic_is_placed_again_by_its_points() {
    let mut s = world();
    let t = s.run("graphics.add", &json!({"shape": "text", "points": [[10, 50]], "text": "A"})).unwrap();
    let id = t["layer"].as_u64().unwrap() as u32;
    let row = t["row"].as_u64().unwrap() as usize;
    let at = |s: &Session| s.map().layer(id).unwrap().dataset.features[row].geometry.as_ref().unwrap().label_point().unwrap();
    s.run("graphics.edit", &json!({"layer": id, "row": row, "points": [[12, 48]]})).unwrap();
    assert_eq!((at(&s).x, at(&s).y), (12.0, 48.0));
    assert_eq!(s.undo_label(), Some("Edit Graphic"));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!((at(&s).x, at(&s).y), (10.0, 50.0));
    let r = s.run("graphics.add", &json!({"shape": "rectangle", "points": [[0, 0], [5, 5]], "layer": id})).unwrap();
    assert!(s.run("graphics.edit", &json!({"layer": id, "row": r["row"], "points": [[1, 1]]})).is_err());
}

/// A point, a text graphic's too, turns and scales on itself: Rotate and Scale leave it out, and
/// with nothing else selected they change nothing and leave no undo step (#516).
#[test]
fn rotating_or_scaling_a_text_changes_nothing() {
    let mut s = world();
    let t = s.run("graphics.add", &json!({"shape": "text", "points": [[10, 50]], "text": "A"})).unwrap();
    let layer = t["layer"].as_u64().unwrap();
    s.run("select.rows", &json!({"layer": layer, "rows": [t["row"]]})).unwrap();
    let label = s.undo_label();
    assert!(s.run("edit.rotate", &json!({"angle": 34})).is_err());
    assert!(s.run("edit.scale", &json!({"factor": 2})).is_err());
    assert_eq!(s.undo_label(), label, "no undo step");
    // With a shape beside it, the shape turns.
    let r = s.run("graphics.add", &json!({"shape": "rectangle", "points": [[0, 0], [5, 5]], "layer": layer})).unwrap();
    s.run("select.rows", &json!({"layer": layer, "rows": [t["row"], r["row"]]})).unwrap();
    assert_eq!(s.run("edit.rotate", &json!({"angle": 34})).unwrap()["modified"], 1);
}

#[test]
fn copied_history_replays_public_structured_parameters_without_changing_results() {
    let mut s = new_session(Project::default());
    s.run(
        "layer.addDataText",
        &json!({
            "fileName":"Words.geojson",
            "text":r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{"word":"A"}},
            {"type":"Feature","geometry":{"type":"Point","coordinates":[1,1]},"properties":{"word":"B"}}
        ]}"#,
        }),
    )
    .unwrap();
    for separator in ["<div> https://example.org </div>", r#"{"label":"public","link":"https://example.org?format=json"}"#] {
        s.run(
            "gp.run",
            &json!({
                "tool":"summaryStatistics",
                "params":{"input":"Words","statistics":[{"field":"word","statistic":"CONCATENATE"}],"separator":separator}
            }),
        )
        .unwrap();
        let run = s.project.gp_history.len() - 1;
        let copied = s.run("gp.historyCode", &json!({"run":run,"as":"command"})).unwrap();
        let (command, params) = copied["code"].as_str().unwrap().split_once(' ').unwrap();
        let params: Value = serde_json::from_str(params).unwrap();
        s.run(command, &params).unwrap();
        let replayed = s.project.tables.last().unwrap();
        assert_eq!(
            replayed.value(0, replayed.field_index("CONCATENATE_word").unwrap()),
            &rustgis_data::Value::Text(format!("A{separator}B"))
        );
    }
}

#[test]
fn ogc_discovery_preserves_all_offers_within_the_collection_limit() {
    let collections: Vec<Value> = (0..1001)
        .map(|i| {
            json!({
                "id": format!("collection-{i}"),
                "links": [
                    {"rel":"tilesets-map", "href":format!("/tiles/{i}")},
                    {"rel":"items", "type":"application/geo+json", "href":format!("/items/{i}")}
                ]
            })
        })
        .collect();
    let mut session = new_session(Project::default());
    let listing = session
        .run("service.layers", &json!({"url":"https://example.org/collections","text":json!({"collections":collections}).to_string()}))
        .unwrap();
    assert_eq!(listing["count"], 2002);
    assert_eq!(listing["layers"][2001]["name"], "collection-1000");
    assert_eq!(listing["layers"][2001]["offer"]["type"], "features");
}

#[test]
fn ogc_discovery_keeps_features_whose_id_matches_a_generated_tile_name() {
    let doc = json!({"collections":[
        {"id":"roads", "links":[{"rel":"tilesets-map","href":"/tiles/roads"}]},
        {"id":"roads (map tiles)", "links":[{"rel":"items","type":"application/geo+json","href":"/items/other"}]}
    ]});
    let mut session = new_session(Project::default());
    let listing = session.run("service.layers", &json!({"url":"https://example.org/collections","text":doc.to_string()})).unwrap();
    assert_eq!(listing["count"], 2);
    assert_eq!(listing["layers"][0]["name"], listing["layers"][1]["name"]);
    assert_eq!(listing["layers"][0]["offer"]["type"], "tiles");
    assert_eq!(listing["layers"][1]["offer"]["type"], "features");
    assert_eq!(listing["layers"][1]["offer"]["url"], "https://example.org/items/other?limit=10000");
}

#[test]
fn layer_color_honours_an_explicit_fill_alpha() {
    let mut s = world();
    let alpha = |s: &Session| s.map().layer_by_name("Countries").unwrap().renderer.base_symbol().fill.a();
    for a in ["00", "40", "FF"] {
        s.run("layer.color", &json!({"layer": "Countries", "color": format!("#336699{a}")})).unwrap();
        assert_eq!(alpha(&s), u8::from_str_radix(a, 16).unwrap(), "alpha {a} from the colour picker is kept");
    }
    // A plain #RRGGBB keeps the layer's translucent fill.
    s.run("layer.color", &json!({"layer": "Countries", "color": "#336699C8"})).unwrap();
    s.run("layer.color", &json!({"layer": "Countries", "color": "#996633"})).unwrap();
    assert_eq!(alpha(&s), 0xC8);
    // It never makes the fill fainter than the floor `with_fill` gives a polygon.
    s.run("layer.color", &json!({"layer": "Countries", "color": "#33669940"})).unwrap();
    s.run("layer.color", &json!({"layer": "Countries", "color": "#996633"})).unwrap();
    assert_eq!(alpha(&s), 150);
}

#[test]
fn layer_color_leaves_the_outline_alone() {
    let mut s = world();
    let symbol = |s: &Session| s.map().layer_by_name("Countries").unwrap().renderer.base_symbol();
    let rgb = |c: rustgis_map::Rgba| (c.r(), c.g(), c.b());
    // An outline that was never set stays as it was too.
    let default_stroke = symbol(&s).stroke;
    s.run("layer.color", &json!({"layer": "Countries", "color": "#336699"})).unwrap();
    assert_eq!(symbol(&s).stroke, default_stroke, "a default outline is not re-derived from the new fill");
    // A chosen outline survives a fill change.
    s.run("layer.outline", &json!({"layer": "Countries", "color": "#00FF00"})).unwrap();
    let before = symbol(&s).stroke;
    s.run("layer.color", &json!({"layer": "Countries", "color": "#996633"})).unwrap();
    assert_eq!(symbol(&s).stroke, before, "changing the fill must not change a chosen outline");
    assert_eq!(rgb(symbol(&s).fill), (0x99, 0x66, 0x33), "changing the fill must set the requested RGB");
}

/// No Fill preserves renderer classes and outlines across persistence and one-step undo/redo.
#[test]
fn polygon_no_fill_keeps_classes_and_outlines_and_undoes_as_one_step() {
    use rustgis_map::Symbol;

    for kind in ["single", "unique", "graduated"] {
        let mut s = world();
        let field = if kind == "unique" { "continent" } else { "pop_est" };
        s.run("layer.symbology", &json!({"layer": "Countries", "type": kind, "field": field})).unwrap();
        s.run("layer.outline", &json!({"layer": "Countries", "color": "#2376A9CC", "width": 2.5})).unwrap();
        let renderer = |s: &Session| s.map().layer_by_name("Countries").unwrap().renderer.clone();
        let before = renderer(&s);
        // The named polygon layer works even while a point layer is active.
        s.run("layer.select", &json!({"layer": "Cities"})).unwrap();
        s.run("layer.noFill", &json!({"layer": "Countries"})).unwrap();
        let after = renderer(&s);
        assert_eq!(after.kind_label(), before.kind_label(), "{kind}: classification stays in place");
        let (old, new) = (before.legend(), after.legend());
        assert_eq!(new.len(), old.len());
        for (old, new) in old.iter().zip(&new) {
            assert_eq!(new.label, old.label);
            assert_eq!(new.symbol, Symbol { fill: old.symbol.fill.with_alpha(0), ..old.symbol });
        }
        let reopened = Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
        assert_eq!(reopened.map().layer_by_name("Countries").unwrap().renderer, after);
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(renderer(&s), before, "{kind}: one undo restores every symbol");
        s.run("edit.redo", &Value::Null).unwrap();
        assert_eq!(renderer(&s), after);
        s.run("layer.noFill", &json!({"layer": "Countries"})).unwrap();
        assert_eq!(renderer(&s), after, "No Fill is idempotent");
    }
}

/// Polygon styling follows the actual GeoJSON features, not just their dominant family.
#[test]
fn mixed_geometry_no_fill_preserves_other_symbols_classes_and_undo() {
    use rustgis_data::GeometryType;

    let state = |project: &Project| {
        let mut value = serde_json::to_value(project).unwrap();
        // Opening and undo/redo bump derived geometry revisions, independently of saved styles.
        for map in value["maps"].as_array_mut().unwrap() {
            for layer in map["layers"].as_array_mut().unwrap() {
                layer.as_object_mut().unwrap().remove("geometry_rev");
            }
        }
        value
    };
    let geometries = [
        json!({"type": "Point", "coordinates": [-2, 0]}),
        json!({"type": "LineString", "coordinates": [[1.5, -0.5], [2.5, 0.5]]}),
        json!({"type": "Polygon", "coordinates": [[[-0.5,-0.5],[0.5,-0.5],[0.5,0.5],[-0.5,0.5],[-0.5,-0.5]]]}),
    ];
    for (dominant, kind) in [GeometryType::Point, GeometryType::Polyline, GeometryType::Polygon].into_iter().enumerate() {
        for renderer in ["single", "unique", "graduated"] {
            let features: Vec<Value> = [0, 1, 2, dominant, dominant]
                .into_iter()
                .enumerate()
                .map(|(i, g)| json!({"type":"Feature", "geometry":geometries[g], "properties":{"class":i % 2, "value":i}}))
                .collect();
            let mut s = new_session(Project::default());
            s.run(
                "layer.addDataText",
                &json!({"fileName":"mixed.geojson", "text":json!({"type":"FeatureCollection", "features":features}).to_string()}),
            )
            .unwrap();
            let id = s.active_layer.unwrap();
            assert_eq!(s.map().layer(id).unwrap().geometry_type(), kind);
            s.run("layer.symbology", &json!({"type":renderer, "field":if renderer == "unique" { "class" } else { "value" }, "classes":2}))
                .unwrap();
            // Both layer-wide and class-specific fills must stop drawing, while shared
            // symbols (point interiors, line markers, outlines) keep their original colours.
            s.run("layer.outline", &json!({"color":"#234567", "width":2.5})).unwrap();
            s.run("layer.fillLayers", &json!({"fills":[{"color":"#FF0000"}]})).unwrap();
            if renderer != "single" {
                let mut p = json!({"fills":[{"color":"#00FF00"}]});
                if renderer == "unique" {
                    p["value"] = json!(0);
                } else {
                    p["index"] = json!(0);
                }
                s.run("layer.fillLayers", &p).unwrap();
            }
            let view = rustgis_engine::render::View {
                width: 400.0,
                height: 150.0,
                pixels_per_point: 1.0,
                sky: false,
                camera: rustgis_map::Camera { center: rustgis_geom::Coord::new(0.0, 0.0), res: 2000.0, bearing: 0.0, pitch: 0.0 },
            };
            s.map_mut().basemap = rustgis_map::Basemap::Blank;
            let drawn_before = (kind == GeometryType::Point && renderer == "single")
                .then(|| rustgis_engine::render::render(s.map_mut(), &view).unwrap().pixmap);
            let before = state(&s.project);
            let symbols: Vec<_> = (0..features.len()).map(|row| s.map().layer(id).unwrap().symbol(row)).collect();
            s.run("layer.noFill", &json!({"layer":id})).unwrap();
            let l = s.map().layer(id).unwrap();
            for (row, symbol) in symbols.iter().enumerate() {
                assert_eq!(&l.symbol(row), symbol, "{kind:?}/{renderer}: shared symbols stay intact");
                assert!(l.fills(row).iter().all(|f| !f.draws(symbol.fill)), "{kind:?}/{renderer}: polygon fills are transparent");
            }
            if let Some(drawn_before) = drawn_before {
                let drawn_after = rustgis_engine::render::render(s.map_mut(), &view).unwrap().pixmap;
                assert_ne!(drawn_before.pixel(200, 75), drawn_after.pixel(200, 75), "the polygon interior changes");
                let middle = drawn_after.pixel(200, 75).unwrap();
                assert_eq!((middle.red(), middle.green(), middle.blue()), (255, 255, 255), "the polygon interior reveals the basemap");
                for y in 0..150 {
                    for x in (0..165).chain(235..400) {
                        assert_eq!(drawn_before.pixel(x, y), drawn_after.pixel(x, y), "points and lines stay unchanged at {x},{y}");
                    }
                }
                let edge = drawn_after.pixel(172, 75).unwrap();
                assert!(edge.red() < 250 || edge.green() < 250 || edge.blue() < 250, "the polygon outline remains visible");
            }
            let after = state(&s.project);
            let reopened = Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
            assert_eq!(state(&reopened), after);
            s.run("edit.undo", &Value::Null).unwrap();
            assert_eq!(state(&s.project), before);
            s.run("edit.redo", &Value::Null).unwrap();
            assert_eq!(state(&s.project), after);
            s.run("layer.noFill", &Value::Null).unwrap();
            assert_eq!(state(&s.project), after, "No Fill is idempotent");
            // Removing the polygon-only override restores fills without touching other symbols.
            s.run("layer.fillLayers", &json!({"fills":[]})).unwrap();
            assert!(s.map().layer(id).unwrap().fills(2).is_empty());
            assert_eq!(s.map().layer(id).unwrap().symbol(0), symbols[0]);
        }
    }
}

/// #1299: Restore Fill puts back what No Fill hid, as it was: each fill's opacity, a fill made
/// transparent before No Fill, a class's own fills and the layer's, for Unique Values and
/// Graduated Colors (with a class's label and strokes), also after the project is saved and opened
/// again, saying nothing; a colour chosen while No Fill is on stays. A project that kept nothing
/// says what it couldn't put back. Off, it changes nothing.
#[test]
fn restore_fill_puts_back_what_no_fill_hid() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    use rustgis_map::symbology::ClassRef;
    for (mixed, unique) in [(false, true), (true, true), (false, false), (true, false)] {
        let case = format!("mixed {mixed}, unique {unique}");
        let mut ds =
            Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("kind", FieldType::Text), Field::new("n", FieldType::Integer)]);
        for (i, kind) in ["a", "b", "c"].into_iter().enumerate() {
            let x = i as f64 * 2.0;
            let ring = vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0), Coord::new(x + 1.0, 1.0), Coord::new(x, 0.0)];
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Attr::Text(kind.into()), Attr::Int(i as i64)]);
        }
        if mixed {
            ds.push(Some(Geometry::Point(Coord::new(10.0, 0.5))), vec![Attr::Text("a".into()), Attr::Int(1)]);
        }
        let mut s = new_session(Project::default());
        let id = s.map_mut().add_dataset(ds);
        s.active_layer = Some(id);
        let class = |i: usize, with: Value| {
            let value = ["a", "b", "c"][i];
            let mut p = if unique { json!({"value": value}) } else { json!({"index": i}) };
            p.as_object_mut().unwrap().extend(with.as_object().unwrap().clone());
            p
        };
        if unique {
            s.run("layer.symbology", &json!({"type": "unique", "field": "kind"})).unwrap();
        } else {
            s.run("layer.symbology", &json!({"type": "graduated", "field": "n", "classes": 3, "method": "equalInterval"})).unwrap();
            let r = &mut s.map_mut().layer_mut(id).unwrap().renderer;
            r.set_class_strokes(&ClassRef::Index(1), vec![rustgis_map::LineStroke::default()]).unwrap();
        }
        s.run("layer.classStyle", &class(0, json!({"color": "#33669964", "label": "first"}))).unwrap();
        s.run("layer.classStyle", &class(1, json!({"color": "#33669900"}))).unwrap();
        s.run("layer.fillLayers", &class(0, json!({"fills": [{"pattern": "hatch", "angle": 45}]}))).unwrap();
        s.run("layer.fillLayers", &json!({"fills": [{"pattern": "hatch", "angle": 135}]})).unwrap();
        let before = s.map().layer(id).unwrap().clone();
        // Off, it is refused before it runs: no undo step, so the redo one stays.
        s.run("layer.outline", &json!({"color": "#000000"})).unwrap();
        s.run("edit.undo", &Value::Null).unwrap();
        assert!(s.run("layer.restoreFill", &Value::Null).is_err(), "{case}: off");
        s.run("edit.redo", &Value::Null).unwrap();
        s.run("edit.undo", &Value::Null).unwrap();
        s.run("layer.noFill", &Value::Null).unwrap();
        // Again changes nothing it keeps.
        s.run("layer.noFill", &Value::Null).unwrap();
        // Saved and opened again: once as this version saves it, once as an earlier one did.
        let saved = serde_json::to_value(&s.project).unwrap();
        let mut earlier = saved.clone();
        earlier["maps"][0]["layers"].as_array_mut().unwrap().iter_mut().for_each(|l| {
            l.as_object_mut().unwrap().remove("hidden_fills");
        });
        let mut s = new_session(serde_json::from_value(saved).unwrap());
        s.active_layer = Some(id);
        let mark = s.notice_mark();
        s.run("layer.restoreFill", &Value::Null).unwrap();
        assert!(s.notices_since(mark).is_empty(), "{case}: {:?}", s.notices_since(mark));
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.renderer, before.renderer, "{case}: the classes as they were");
        assert_eq!(l.fill_layers, before.fill_layers, "{case}: the layer's fills");
        assert!(l.no_fill.is_none() && l.hidden_fills.is_none(), "{case}: off");
        assert!(s.run("layer.restoreFill", &Value::Null).is_err(), "{case}: off again");
        // A class made transparent while No Fill is on stays so; the others come back.
        s.run("layer.noFill", &Value::Null).unwrap();
        s.run("layer.classStyle", &class(2, json!({"color": "#11223300"}))).unwrap();
        s.run("layer.restoreFill", &Value::Null).unwrap();
        let mut now = Vec::new();
        s.map_mut().layer_mut(id).unwrap().renderer.map_symbols(|sym| now.push(*sym));
        let mut was = Vec::new();
        before.renderer.clone().map_symbols(|sym| was.push(*sym));
        assert_eq!(now[2].fill.a(), 0, "{case}: the third class stays transparent");
        assert_eq!(now[..2], was[..2], "{case}: the others as they were");
        // Kept by nothing: what it couldn't put back is said.
        let mut s = new_session(serde_json::from_value(earlier).unwrap());
        s.active_layer = Some(id);
        let mark = s.notice_mark();
        s.run("layer.restoreFill", &Value::Null).unwrap();
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        // Every symbol No Fill made transparent: Unique Values' <all other values> too.
        let what = if mixed { "fill layers".to_string() } else { format!("{} fill(s) at the default opacity", if unique { 4 } else { 3 }) };
        assert!(said.len() == 1 && said[0].contains(&what), "{case}: {said:?}");
    }
}

/// No Fill again, on a layer it already hides (here one with points, so a transparent fill over
/// its symbols), changes nothing: a class's fills set while it is on stay, and Restore Fill puts
/// back what it hid, with no notice when nothing was changed since.
#[test]
fn no_fill_again_keeps_what_was_set_while_it_is_on() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    use rustgis_map::symbology::ClassRef;
    let mut ds = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("kind", FieldType::Text)]);
    for (i, kind) in ["a", "b"].into_iter().enumerate() {
        let x = i as f64 * 2.0;
        let ring = vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0), Coord::new(x + 1.0, 1.0), Coord::new(x, 0.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Attr::Text(kind.into())]);
    }
    ds.push(Some(Geometry::Point(Coord::new(10.0, 0.5))), vec![Attr::Text("a".into())]);
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    s.run("layer.symbology", &json!({"type": "unique", "field": "kind"})).unwrap();
    s.run("layer.noFill", &Value::Null).unwrap();
    s.run("layer.fillLayers", &json!({"value": "a", "fills": [{"pattern": "hatch"}]})).unwrap();
    s.run("layer.noFill", &Value::Null).unwrap();
    let a = ClassRef::Value("a".into());
    // No Fill on again hides the hatch too, keeping it for Restore Fill.
    assert!(s.map().layer(id).unwrap().renderer.class_fills(&a).unwrap().is_empty(), "the class's hatch is hidden");
    let mark = s.notice_mark();
    s.run("layer.restoreFill", &Value::Null).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    assert_eq!(s.map().layer(id).unwrap().renderer.class_fills(&a).unwrap().len(), 1, "the class's hatch after Restore Fill");
    assert!(s.map().layer(id).unwrap().no_fill.is_none(), "No Fill is off");
}

/// Restore Fill says when a class's hidden fills can't go back because the class has fills of its
/// own since No Fill, once, with the count; the classes it could put back come back.
#[test]
fn restore_fill_says_when_a_class_was_given_fills_since() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    use rustgis_map::symbology::ClassRef;
    let mut ds = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("kind", FieldType::Text)]);
    for (i, kind) in ["a", "b"].into_iter().enumerate() {
        let x = i as f64 * 2.0;
        let ring = vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0), Coord::new(x + 1.0, 1.0), Coord::new(x, 0.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Attr::Text(kind.into())]);
    }
    ds.push(Some(Geometry::Point(Coord::new(10.0, 0.5))), vec![Attr::Text("a".into())]);
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    s.run("layer.symbology", &json!({"type": "unique", "field": "kind"})).unwrap();
    s.run("layer.fillLayers", &json!({"value": "a", "fills": [{"pattern": "hatch"}]})).unwrap();
    s.run("layer.noFill", &Value::Null).unwrap();
    // Class a has fills of its own again, so its hidden hatch can't go back over them.
    s.run("layer.fillLayers", &json!({"value": "a", "fills": [{"pattern": "dots"}]})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.restoreFill", &Value::Null).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.len() == 1 && said[0].contains("1 class"), "{said:?}");
    let own = s.map().layer(id).unwrap().renderer.class_fills(&ClassRef::Value("a".into())).unwrap();
    assert!(
        matches!(own, [f] if matches!(f.pattern, rustgis_map::fills::FillPattern::Dots { .. })),
        "class a keeps its own dots, not the hatch No Fill hid: {own:?}"
    );
}

/// #1456: a definition query on a streamed source the view filters as it reads (FlatGeobuf)
/// says nothing, nor on one only filtering what each view reads (GeoJSON read in place) when it
/// holds no more than a view reads; past that, or when the view read is already a sample, or for
/// a row number (which no view is walked with), it says the view may be a sample.
#[test]
fn definition_query_on_a_streamed_layer_says_when_it_filters_a_sample() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let mut ds = Dataset::new("sites", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![V::Int(1)]);
    ds.push(Some(Geometry::Point(Coord::new(2.0, 2.0))), vec![V::Int(2)]);
    let dir = std::env::temp_dir().join(format!("rustgis-engine-{}-query-sample", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fgb = dir.join("sites.fgb");
    std::fs::write(&fgb, rustgis_data::source::fgb::write(&ds).unwrap()).unwrap();
    let geojson = dir.join("sites.geojson");
    std::fs::write(&geojson, rustgis_data::io::to_geojson(&ds).to_string()).unwrap();
    let mut s = new_session(Project::default());
    let view = rustgis_geom::Extent::new(0.0, 0.0, 3.0, 3.0);
    // The view's limit: 0 is the default, more than the two features; 1 is fewer. A sample
    // already read (a view of more bytes than it holds) counts, whatever the source's count.
    let cases = [
        (&fgb, 1, false, "n = 1", false),
        (&fgb, 1, false, "@row_number = 1", true),
        (&geojson, 0, false, "n = 1", false),
        (&geojson, 1, false, "n = 1", true),
        (&geojson, 0, true, "n = 1", true),
    ];
    for (path, limit, read_sample, query, sampled) in cases {
        s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
        let id = s.active_layer.unwrap();
        let l = s.map_mut().layer_mut(id).unwrap();
        if read_sample {
            l.source.as_mut().unwrap().limit = 1;
            l.sync_source(&view, true);
        }
        l.source.as_mut().unwrap().limit = limit;
        let mark = s.notice_mark();
        s.run("layer.definitionQuery", &json!({"where": query})).unwrap();
        let said = s.notices_since(mark).iter().any(|n| n.text.contains("a sample where a view holds more"));
        assert_eq!(said, sampled, "{} reading {limit}, {query}: {:?}", path.display(), s.notices_since(mark));
        // How much: the most a view reads of the layer's features.
        if sampled {
            let most = if limit == 0 { rustgis_map::source::VIEW_LIMIT } else { limit };
            assert!(s.notices_since(mark).iter().any(|n| n.text.contains(&format!("at most {most} of the layer's 2 features"))));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Other families can be outside a streamed polygon layer's current view when No Fill runs.
#[test]
fn mixed_geometry_no_fill_preserves_unloaded_point_symbols() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let mut ds = Dataset::new("mixed", GeometryType::Polygon, vec![]);
    let polygon =
        Geometry::Polygon(vec![vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)]]]);
    ds.push(Some(polygon.clone()), vec![]);
    ds.push(Some(polygon), vec![]);
    ds.push(Some(Geometry::Point(Coord::new(100.0, 30.0))), vec![]);
    let path = std::env::temp_dir().join(format!("rustgis-engine-{}-mixed-no-fill.geojson", std::process::id()));
    std::fs::write(&path, rustgis_data::io::to_geojson(&ds).to_string()).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path":path.to_string_lossy(), "stream":true})).unwrap();
    let id = s.active_layer.unwrap();
    let l = s.map_mut().layer_mut(id).unwrap();
    assert!(l.is_streamed());
    l.dataset.features.truncate_rows(0);
    let renderer = l.renderer.clone();
    s.run("layer.noFill", &Value::Null).unwrap();
    s.run("layer.loadAll", &Value::Null).unwrap();
    let l = s.map().layer(id).unwrap();
    assert_eq!(l.renderer, renderer, "the later point keeps its filled symbol");
    assert!(l.symbol(2).fill.a() > 0);
    assert!(!l.fills(0).is_empty());
    assert!(l.fills(0).iter().all(|f| !f.draws(l.symbol(0).fill)));
    let _ = std::fs::remove_file(path);
}

#[test]
fn buffer_point_adds_only_the_buffer() {
    let mut s = world();
    let before = s.map().layers.len();
    let v =
        s.run("gp.bufferPoint", &json!({"lon": 2.35, "lat": 48.85, "distance": 1, "units": "Kilometers", "name": "Buffer 1 km"})).unwrap();
    assert_eq!(s.map().layers.len(), before + 1, "the clicked point isn't added");
    let l = s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap();
    assert_eq!(l.name, "Buffer 1 km");
    let e = l.dataset.extent();
    assert!((e.max_y - e.min_y - 2.0 / 111.2).abs() < 0.002, "a 1 km radius: {e:?}");
    assert!(s.run("gp.bufferPoint", &json!({"lon": 200, "lat": 0, "distance": 1})).is_err());
    assert!(s.run("gp.bufferPoint", &json!({"lon": 0, "lat": 0})).is_err());
}

#[test]
fn layer_groups_hold_related_layers_together() {
    use rustgis_engine::render::View;
    let mut s = four_layer_world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    let depth = s.undo_depth();
    let r = s.run("group.add", &json!({"name": "Places", "layers": ["Lakes", "Cities"]})).unwrap();
    let g = r["group"].as_u64().unwrap() as u32;
    assert_eq!(s.undo_depth(), depth + 1);
    // Gathered at the topmost, in their order.
    assert_eq!(names(&s), ["Cities", "Lakes", "Rivers", "Countries"]);
    let id = |s: &Session, n: &str| s.map().layer_by_name(n).unwrap().id;
    assert_eq!(s.map().group(g).unwrap().children, [id(&s, "Cities"), id(&s, "Lakes")]);
    assert!(s.map().layer(g).is_none(), "a group's id is no layer's");
    // Hiding the group hides its layers on the map (their own boxes stay ticked).
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 48.0, "scale": 20_000_000})).unwrap();
    let png = |s: &mut Session| {
        let v = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
        rustgis_engine::render::render(s.map_mut(), &v).unwrap().pixmap.data().to_vec()
    };
    let shown = png(&mut s);
    for n in ["Cities", "Lakes"] {
        s.run("layer.visibility", &json!({"layer": n, "visible": false})).unwrap();
    }
    let without = png(&mut s);
    assert_ne!(shown, without);
    for n in ["Cities", "Lakes"] {
        s.run("layer.visibility", &json!({"layer": n, "visible": true})).unwrap();
    }
    s.run("group.set", &json!({"group": "places", "visible": false})).unwrap();
    assert!(s.map().layer_by_name("Cities").unwrap().visible);
    assert!(!s.map().shows(s.map().layer_by_name("Cities").unwrap()));
    assert_eq!(png(&mut s), without);
    // Toggled back with no other property.
    assert_eq!(s.run("group.set", &json!({"group": g})).unwrap()["visible"], true);
    assert_eq!(png(&mut s), shown);
    // Its scale range applies on top of the layers' own: out beyond 1:1,000,000 at 1:20,000,000.
    s.run("group.scaleRange", &json!({"group": g, "min": 1_000_000})).unwrap();
    assert_eq!(png(&mut s), without);
    s.run("group.scaleRange", &json!({"group": g})).unwrap();
    // Fully see-through draws nothing; half see-through draws something in between.
    s.run("group.set", &json!({"group": g, "transparency": 100})).unwrap();
    assert_eq!(png(&mut s), without);
    s.run("group.set", &json!({"group": g, "transparency": 50})).unwrap();
    let half = png(&mut s);
    assert!(half != shown && half != without);
    s.run("group.set", &json!({"group": g, "transparency": 0, "name": "Water and towns"})).unwrap();
    // Folding is a view change: no undo step. A visibility that isn't a bool is an error, not a toggle.
    let before = s.undo_depth();
    s.run("group.expand", &json!({"group": g})).unwrap();
    assert_eq!(s.undo_depth(), before);
    assert!(!s.map().group(g).unwrap().expanded);
    assert!(s.run("group.set", &json!({"group": g, "visible": "no"})).is_err());
    assert!(s.run("group.set", &json!({"group": g, "name": 5})).is_err());
    assert!(s.map().group(g).unwrap().visible);
    // Identify and the map's selection skip a hidden group's layers.
    s.run("group.set", &json!({"group": g, "visible": false})).unwrap();
    let held = s.map().held_by_group(s.map().scale());
    assert!(held.contains(&id(&s, "Cities")) && !held.contains(&id(&s, "Rivers")));
    s.run("group.set", &json!({"group": g, "visible": true})).unwrap();
    // Listed for scripts and the MCP server.
    let info = s.run("info.project", &Value::Null).unwrap();
    assert_eq!(info["groups"][0]["name"], "Water and towns");
    assert_eq!(info["groups"][0]["layers"].as_array().unwrap().len(), 2);
    // A layer moves in next to the others, and out again.
    s.run("layer.group", &json!({"layer": "Countries", "group": g})).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes", "Countries", "Rivers"]);
    s.run("layer.group", &json!({"layer": "Countries", "group": null})).unwrap();
    assert_eq!(s.map().group(g).unwrap().children.len(), 2);
    assert!(s.run("layer.group", &json!({"layer": "Countries", "group": "nope"})).is_err());
    assert!(s.run("layer.group", &json!({"layer": "Countries"})).is_err());
    // A group's layer moves only within it; another layer moves past the group.
    assert!(s.run("layer.moveDown", &json!({"layer": "Lakes"})).is_err());
    s.run("layer.moveUp", &json!({"layer": "Lakes"})).unwrap();
    assert_eq!(names(&s), ["Lakes", "Cities", "Countries", "Rivers"]);
    assert!(s.run("layer.move", &json!({"layer": "Cities", "to": 3})).is_err());
    s.run("layer.moveUp", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(names(&s), ["Countries", "Lakes", "Cities", "Rivers"]);
    s.run("layer.move", &json!({"layer": "Countries", "to": 1})).unwrap();
    assert_eq!(names(&s), ["Lakes", "Cities", "Countries", "Rivers"]);
    // The group moves as a whole.
    s.run("group.move", &json!({"group": g, "to": 1})).unwrap();
    assert_eq!(names(&s), ["Countries", "Lakes", "Cities", "Rivers"]);
    s.run("group.move", &json!({"group": g, "to": 1e9})).unwrap();
    assert_eq!(names(&s), ["Countries", "Rivers", "Lakes", "Cities"]);
    s.run("group.move", &json!({"group": g, "to": 0})).unwrap();
    assert!(s.run("group.move", &json!({"group": g})).is_err());
    // Saved and opened again, with no dataset of its own.
    let dir = std::env::temp_dir().join(format!("rustgis-groups-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("groups.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let tg = t.map().group(g).unwrap();
    assert_eq!((tg.name.as_str(), tg.expanded, tg.children.len()), ("Water and towns", false, 2));
    std::fs::remove_dir_all(&dir).ok();
    // Removing a layer takes it out of its group.
    s.run("layer.remove", &json!({"layer": "Lakes"})).unwrap();
    assert_eq!(s.map().group(g).unwrap().children, [id(&s, "Cities")]);
    // Ungrouping keeps the layers; removing the group removes them.
    s.run("group.ungroup", &json!({"group": g})).unwrap();
    assert!(s.map().groups.is_empty() && s.map().layer_by_name("Cities").is_some());
    let g = s.run("group.add", &json!({"layers": ["Cities", "Rivers"]})).unwrap()["group"].as_u64().unwrap();
    assert_eq!(s.map().groups[0].name, "New Group");
    s.run("group.remove", &json!({"group": g})).unwrap();
    assert_eq!(names(&s), ["Countries"]);
    // Undo brings everything back.
    while s.undo_depth() > depth {
        s.run("edit.undo", &Value::Null).unwrap();
    }
    assert!(s.map().groups.is_empty());
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
}

#[test]
fn hand_edited_layer_groups_open_bounded_and_unambiguous() {
    let mut s = four_layer_world();
    s.run("group.add", &json!({"name": "A", "layers": ["Cities"]})).unwrap();
    let mut v: Value = serde_json::from_str(&serde_json::to_string(&s.project).unwrap()).unwrap();
    let map = &mut v["maps"][0];
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let lakes = s.map().layer_by_name("Lakes").unwrap().id;
    // A group with no dataset parses; a child twice, a missing child, a layer's id, a zero id,
    // junk numbers and a group without children.
    map["groups"] = json!([
        {"id": 900, "name": "Water", "children": [lakes, cities, 12345], "transparency": 1e9, "min_scale": -5.0},
        {"id": 901, "name": "Again", "children": [lakes]},
        {"id": cities, "name": "Clash", "children": []},
        {"id": 0, "name": "Zero", "children": []},
        {"id": 902, "name": "Empty"}
    ]);
    let p = Project::from_json(&v.to_string()).unwrap();
    let m = p.maps.first().unwrap();
    let names: Vec<&str> = m.groups.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["Water", "Again", "Empty"]);
    let water = &m.groups[0];
    assert_eq!(water.children, [lakes, cities]);
    assert_eq!((water.transparency, water.min_scale, water.visible), (100.0, None, true));
    assert!(m.groups[1].children.is_empty());
    // Gathered: Lakes moved up under Cities, past Rivers.
    let order: Vec<&str> = m.layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(order, ["Cities", "Lakes", "Rivers", "Countries"]);
}

#[test]
fn a_new_layer_goes_above_a_group_rather_than_into_it() {
    let mut s = four_layer_world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    // A group at the top of the drawing order: a new layer goes on top (#808), above the group.
    s.run("group.add", &json!({"name": "Base", "layers": ["Cities", "Rivers"]})).unwrap();
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    let square = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "p.geojson", "text": square, "name": "Square"})).unwrap();
    assert_eq!(names(&s), ["Square", "Cities", "Rivers", "Lakes", "Countries"]);
    assert!(s.map().groups[0].children.iter().all(|c| s.map().layer(*c).is_some_and(|l| l.name != "Square")));
}

#[test]
fn a_layer_drops_into_and_out_of_a_group_at_a_place() {
    let mut s = four_layer_world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let g = s.run("group.add", &json!({"name": "Water", "layers": ["Rivers", "Lakes"]})).unwrap()["group"].clone();
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    let members = |s: &Session| {
        let g = &s.map().groups[0];
        s.map().layers.iter().filter(|l| g.children.contains(&l.id)).map(|l| l.name.clone()).collect::<Vec<_>>()
    };
    let depth = s.undo_depth();
    // Into the group, between its layers: one step.
    s.run("layer.group", &json!({"layer": "Countries", "group": g, "before": "Lakes"})).unwrap();
    assert_eq!(names(&s), ["Cities", "Rivers", "Countries", "Lakes"]);
    assert_eq!(members(&s), ["Rivers", "Countries", "Lakes"]);
    assert_eq!(s.undo_depth(), depth + 1);
    // Out of it, to the top.
    s.run("layer.group", &json!({"layer": "Rivers", "group": null, "before": "Cities"})).unwrap();
    assert_eq!(names(&s), ["Rivers", "Cities", "Countries", "Lakes"]);
    assert_eq!(members(&s), ["Countries", "Lakes"]);
    // Out of a group to a place inside another group's run: above that group.
    s.run("layer.group", &json!({"layer": "Cities", "group": g, "before": "Countries"})).unwrap();
    s.run("layer.group", &json!({"layer": "Cities", "group": null, "before": "Lakes"})).unwrap();
    assert_eq!(names(&s), ["Rivers", "Cities", "Countries", "Lakes"]);
    // Out of a group, staying where it is, when no place is given.
    s.run("layer.group", &json!({"layer": "Lakes", "group": null})).unwrap();
    assert_eq!(names(&s), ["Rivers", "Cities", "Countries", "Lakes"]);
    // A place in the group must be one of its layers, and not the layer itself.
    assert!(s.run("layer.group", &json!({"layer": "Rivers", "group": g, "before": "Cities"})).is_err());
    assert!(s.run("layer.group", &json!({"layer": "Rivers", "group": null, "before": "Rivers"})).is_err());
    assert_eq!(members(&s), ["Countries"]);
}

#[test]
fn a_layer_drops_at_the_end_with_explicit_null_before() {
    for in_group in [false, true] {
        let mut s = four_layer_world();
        let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
        let g = s.run("group.add", &json!({"name": "Water", "layers": ["Rivers", "Lakes"]})).unwrap()["group"].clone();
        let group = if in_group { g } else { Value::Null };
        let original = names(&s);
        // Omitting before keeps the nearest-end behavior used by the group's context menu.
        s.run("layer.group", &json!({"layer": "Cities", "group": group})).unwrap();
        assert_eq!(names(&s), original);
        let members = s.map().groups[0].children.clone();
        let depth = s.undo_depth();
        s.run("layer.group", &json!({"layer": "Cities", "group": group, "before": null})).unwrap();
        let expected = if in_group { ["Rivers", "Lakes", "Cities", "Countries"] } else { ["Rivers", "Lakes", "Countries", "Cities"] };
        assert_eq!(names(&s), expected);
        assert_eq!(s.undo_depth(), depth + 1);
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(names(&s), original);
        assert_eq!(s.map().groups[0].children, members);
        s.run("edit.redo", &Value::Null).unwrap();
        assert_eq!(names(&s), expected);
        assert!(s.run("layer.group", &json!({"layer": ["Cities", "Countries"], "group": group, "before": null})).is_err());
    }
}

#[test]
fn a_moved_group_never_lands_inside_another() {
    let mut s = four_layer_world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    s.run("group.add", &json!({"name": "A", "layers": ["Cities"]})).unwrap();
    s.run("group.add", &json!({"name": "B", "layers": ["Lakes", "Countries"]})).unwrap();
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    // Position 2 among the others (Rivers, Lakes, Countries) is between Lakes and Countries.
    s.run("group.move", &json!({"group": "A", "to": 2})).unwrap();
    assert_eq!(names(&s), ["Rivers", "Cities", "Lakes", "Countries"]);
}

#[test]
fn a_layer_leaving_a_group_never_splits_it() {
    let mut s = four_layer_world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    s.run("group.add", &json!({"name": "A", "layers": ["Rivers", "Lakes", "Countries"]})).unwrap();
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    // Out of the middle: above the group.
    s.run("layer.group", &json!({"layer": "Lakes", "group": null})).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes", "Rivers", "Countries"]);
    s.run("layer.group", &json!({"layer": "Lakes", "group": "A", "before": "Countries"})).unwrap();
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    // Into the group it is in: nothing moves.
    s.run("layer.group", &json!({"layer": "Lakes", "group": "A"})).unwrap();
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    // A bad scale is an error, not a cleared bound.
    s.run("group.scaleRange", &json!({"group": "A", "min": 1e6, "max": 1e3})).unwrap();
    for bad in [json!({"group": "A", "min": -4}), json!({"group": "A", "max": "big"})] {
        assert!(s.run("group.scaleRange", &bad).is_err());
    }
    assert_eq!(s.map().groups[0].min_scale, Some(1e6));
    // Into an empty group, and into a new group: the same.
    s.run("group.add", &json!({"name": "Empty"})).unwrap();
    s.run("layer.group", &json!({"layer": "Lakes", "group": "Empty"})).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes", "Rivers", "Countries"]);
    s.run("layer.group", &json!({"layer": "Lakes", "group": "A", "before": "Countries"})).unwrap();
    s.run("group.add", &json!({"name": "B", "layers": ["Lakes"]})).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes", "Rivers", "Countries"]);
}

#[test]
fn hostile_group_params_never_panic() {
    let junk = [
        json!({"group": 1, "to": 1e30, "before": 99999, "min": "x", "max": -1, "transparency": 1e300}),
        json!({"group": "A", "to": -1, "before": "A", "layers": [1, 2, 2, "nope"], "visible": 3, "on": "yes"}),
        json!({"group": "A", "layer": "Cities", "before": "Cities", "transparency": "half", "min": 1e308, "max": 1e-308}),
        json!({"group": null, "layer": "Rivers", "before": "Lakes", "name": "", "to": 0}),
        json!({"group": [1], "layer": {"x": 1}, "layers": "Cities", "to": 2.5}),
        json!({"group": "A", "to": 1e9, "name": "x".repeat(10_000)}),
        // Nesting (#836): into itself, its subgroup, nothing, junk, before its own layer.
        json!({"group": "A", "parent": "A"}),
        json!({"group": "A", "parent": "C", "before": "Rivers"}),
        json!({"group": "C", "parent": "B", "before": "Countries"}),
        json!({"group": "B", "parent": 99999, "before": [], "layer": "Lakes"}),
        json!({"group": "C", "parent": {"x": 1}, "before": "A", "layers": ["Countries"]}),
        json!({"group": "C", "parent": null, "before": null, "layer": "Countries"}),
    ];
    let ids = [
        "group.add",
        "group.set",
        "group.expand",
        "group.scaleRange",
        "group.move",
        "group.setParent",
        "group.indent",
        "group.outdent",
        "group.ungroup",
        "group.remove",
        "layer.group",
        "layer.indent",
        "layer.outdent",
        "layer.moveUp",
        "layer.moveDown",
    ];
    // A panic `Session::run` caught is an error or notice that names its incident: listed, all of them.
    let mut panics = Vec::new();
    for id in ids {
        for p in &junk {
            let mut s = world();
            s.run("group.add", &json!({"name": "A", "layers": ["Rivers", "Lakes"]})).unwrap();
            s.run("group.add", &json!({"name": "B"})).unwrap();
            s.run("group.add", &json!({"name": "C", "parent": "A", "layers": ["Lakes"]})).unwrap();
            let mark = s.notice_mark();
            let error = s.run(id, p).err();
            let notices = s.notices_since(mark).iter().map(|n| n.text.as_str());
            for caught in error.as_deref().into_iter().chain(notices).filter_map(rustgis_data::incident::caught_in) {
                panics.push(format!("{id} with {p}: {caught}"));
            }
            // The groups stay whole: each group's layers, its subgroups' too, sit together in
            // the drawing order, and no group is in itself.
            let m = s.map();
            for g in &m.groups {
                let members = m.group_layers(g.id);
                let at: Vec<usize> = m.layers.iter().enumerate().filter(|(_, l)| members.contains(&l.id)).map(|(i, _)| i).collect();
                assert!(at.windows(2).all(|w| w[1] == w[0] + 1), "{id} {p}: {at:?}");
                assert!(g.children.iter().all(|c| m.layer(*c).is_some()), "{id} {p}");
                assert!(g.name.chars().count() <= 200 && (0.0..=100.0).contains(&g.transparency));
                assert!(g.parent.is_none_or(|p| p != g.id && m.group(p).is_some()), "{id} {p}");
                assert!(m.group_chain(g.id).last().is_some_and(|top| top.parent.is_none()), "{id} {p}: a loop");
            }
        }
    }
    assert!(panics.is_empty(), "{} panic(s) caught:\n{}", panics.len(), panics.join("\n"));
}

#[test]
fn hand_edited_group_parents_open_without_loops_or_too_many_levels() {
    let mut s = four_layer_world();
    s.run("group.add", &json!({"name": "A", "layers": ["Cities"]})).unwrap();
    let mut v: Value = serde_json::from_str(&serde_json::to_string(&s.project).unwrap()).unwrap();
    let id = |n: &str| s.map().layer_by_name(n).unwrap().id;
    // A loop, a parent of its own, a missing parent, a chain ten deep, and a subgroup whose layers
    // are far from its group's.
    let mut groups = vec![
        json!({"id": 900, "name": "Loop1", "parent": 901, "children": []}),
        json!({"id": 901, "name": "Loop2", "parent": 900, "children": []}),
        json!({"id": 902, "name": "Self", "parent": 902, "children": []}),
        json!({"id": 903, "name": "Orphan", "parent": 12345, "children": []}),
        json!({"id": 910, "name": "Outer", "children": [id("Cities")]}),
        json!({"id": 911, "name": "Inner", "parent": 910, "children": [id("Countries")]}),
    ];
    for k in 0..10u32 {
        groups.push(json!({"id": 920 + k, "name": format!("D{k}"), "parent": if k == 0 { Value::Null } else { json!(919 + k) }}));
    }
    v["maps"][0]["groups"] = json!(groups);
    let p = Project::from_json(&v.to_string()).unwrap();
    let m = p.maps.first().unwrap();
    for g in &m.groups {
        assert!(m.group_depth(g.id) <= rustgis_map::MAX_GROUP_DEPTH, "{}", g.name);
        assert!(m.group_chain(g.id).last().is_some_and(|top| top.parent.is_none()), "{}", g.name);
    }
    let parent = |n: &str| m.groups.iter().find(|g| g.name == n).and_then(|g| g.parent);
    assert_eq!((parent("Self"), parent("Orphan"), parent("Inner")), (None, None, Some(910)));
    assert!(parent("Loop1").is_none() || parent("Loop2").is_none());
    assert_eq!(parent("D7"), Some(926));
    assert_eq!(parent("D8"), None);
    // The subgroup's layer gathered under its group's.
    let order: Vec<&str> = m.layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(order, ["Cities", "Countries", "Rivers", "Lakes"]);
    // Saved, a group at the top level writes no parent, so older versions read the same file.
    let text = serde_json::to_string(m.groups.iter().find(|g| g.name == "Outer").unwrap()).unwrap();
    assert!(!text.contains("parent"));
}

#[test]
fn a_copied_group_pastes_with_its_subgroups() {
    let mut s = world();
    s.run("group.add", &json!({"name": "Base", "layers": ["Rivers", "Lakes", "Countries"]})).unwrap();
    s.run("group.add", &json!({"name": "Water", "parent": "Base", "layers": ["Rivers", "Lakes"]})).unwrap();
    s.run("group.add", &json!({"name": "Target", "layers": ["Cities"]})).unwrap();
    s.run("layer.copy", &json!({"group": "Base"})).unwrap();
    s.run("layer.paste", &json!({"group": "Target"})).unwrap();
    let m = s.map();
    let target = m.groups.iter().find(|g| g.name == "Target").unwrap().id;
    let base = m.groups.iter().find(|g| g.name != "Base" && g.name.starts_with("Base")).unwrap();
    let water = m.groups.iter().find(|g| g.name != "Water" && g.name.starts_with("Water")).unwrap();
    assert_eq!((base.parent, water.parent), (Some(target), Some(base.id)));
    assert_eq!(m.group_layers(water.id).len(), 2);
    assert_eq!(m.group_layers(target).len(), 4);
}

/// Pasting a group (or adding a group's layer file) keeps the drawing order when a subgroup sits
/// between the parent's own layers (#3353): adding the parent first gathered its layers before the
/// subgroup existed, dropping the subgroup's layers below the parent's later ones.
#[test]
fn a_pasted_group_keeps_its_layers_in_drawing_order_around_a_subgroup() {
    let mut s = world();
    // The sample has four layers: a fifth, a copy of one, for the deeper arrangement.
    let mut extra = s.map().layers[0].clone();
    extra.name = "Extra".into();
    extra.dataset.name = "Extra".into();
    s.map_mut().add_layer(extra);
    let n: Vec<String> = s.map().layers.iter().map(|l| l.name.clone()).take(5).collect();
    assert_eq!(n.len(), 5);
    let names = |m: &rustgis_map::Map| m.layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let members = |m: &rustgis_map::Map, g: &str| -> Vec<String> {
        let id = m.groups.iter().find(|x| x.name == g).map(|x| x.id).unwrap();
        m.group_layers(id).iter().filter_map(|l| m.layer(*l)).map(|l| l.name.clone()).collect()
    };
    let nested = |s: &mut Session| {
        s.run("group.add", &json!({"name": "P", "layers": [&n[0], &n[1], &n[2], &n[3], &n[4]]})).unwrap();
        s.run("group.add", &json!({"name": "Q", "parent": "P", "layers": [&n[1], &n[2], &n[3]]})).unwrap();
        s.run("group.add", &json!({"name": "R", "parent": "Q", "layers": [&n[2]]})).unwrap();
    };
    // The issue's arrangement: P holds A, Q (with B) and C.
    s.run("group.add", &json!({"name": "P", "layers": [&n[0], &n[1], &n[2]]})).unwrap();
    s.run("group.add", &json!({"name": "Q", "parent": "P", "layers": [&n[1]]})).unwrap();
    s.run("layer.copy", &json!({"group": "P"})).unwrap();
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    let r = s.run("layer.paste", &Value::Null).unwrap();
    assert_eq!(names(s.map()), n[..3], "pasted in the copied order");
    assert_eq!(r["layers"].as_array().map(Vec::len), Some(3));
    let m = s.map();
    assert_eq!((m.groups.len(), members(m, "P")), (2, n[..3].to_vec()));
    assert_eq!(members(m, "Q"), [n[1].clone()]);
    // One undo step takes the paste back.
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layers.is_empty());
    // A deeper arrangement: a subgroup inside the subgroup, between two layers of each level.
    let mut s = world();
    let mut extra = s.map().layers[0].clone();
    extra.name = "Extra".into();
    extra.dataset.name = "Extra".into();
    s.map_mut().add_layer(extra);
    nested(&mut s);
    assert_eq!(names(s.map())[..5], n[..]);
    s.run("layer.copy", &json!({"group": "P"})).unwrap();
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    let m = s.map();
    assert_eq!(names(m), n[..]);
    assert_eq!(members(m, "P"), n[..]);
    assert_eq!(members(m, "Q"), n[1..4]);
    assert_eq!(members(m, "R"), [n[2].clone()]);
    // A group file added back, which places the same way.
    let path = std::env::temp_dir().join(format!("rustgis-3353-{}.rgislyr", std::process::id()));
    let at = path.to_string_lossy().to_string();
    s.run("map.activate", &json!({"name": s.project.maps[0].name.clone()})).unwrap();
    s.run("layer.save", &json!({"group": "P", "path": at})).unwrap();
    s.run("map.new", &json!({"name": "Third"})).unwrap();
    s.run("layer.addLayerFile", &json!({"path": at})).unwrap();
    let _ = std::fs::remove_file(&path);
    let m = s.map();
    assert_eq!(names(m), n[..]);
    assert_eq!((members(m, "Q"), members(m, "R")), (n[1..4].to_vec(), vec![n[2].clone()]));
}

/// A layer pasted into a group that has layers of its own goes in at the group's top, above them;
/// a clipboard that holds a group's layers apart (only a hand-built one can) is gathered (#3353).
#[test]
fn a_paste_gathers_a_group_a_foreign_layer_splits_and_goes_in_at_the_top_of_a_group() {
    let mut s = world();
    let m = s.map();
    let (a, x, b) = (m.layers[0].name.clone(), m.layers[1].name.clone(), m.layers[2].name.clone());
    let names =
        |m: &rustgis_map::Map, ids: &[u32]| m.layers.iter().filter(|l| ids.contains(&l.id)).map(|l| l.name.clone()).collect::<Vec<_>>();
    // Into a group with layers of its own: above them, in the order copied.
    s.run("group.add", &json!({"name": "G", "layers": [&b]})).unwrap();
    s.run("layer.copy", &json!({"layer": [&a, &x]})).unwrap();
    s.run("layer.paste", &json!({"group": "G"})).unwrap();
    let m = s.map();
    let g = m.groups.iter().find(|g| g.name == "G").map(|g| g.id).unwrap();
    let inside = names(m, &m.group_layers(g));
    assert_eq!(inside, [format!("{a} copy"), format!("{x} copy"), b.clone()]);
    // A clipboard with a group's layers apart: P holds the first and last, the middle one is its own.
    let mut s = world();
    s.run("group.add", &json!({"name": "P", "layers": [&a, &b]})).unwrap();
    s.run("layer.copy", &json!({"group": "P", "layer": [&x]})).unwrap();
    if let Some(clip) = s.layer_clipboard.as_mut() {
        let at = |clip: &rustgis_engine::cmd::layer_copy::LayerClip, n: &str| clip.layers.iter().position(|l| l.name == n).unwrap();
        let (mid, last) = (at(clip, &x), at(clip, &b));
        clip.layers.swap(mid, last);
        let order: Vec<&str> = clip.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(order, [a.as_str(), x.as_str(), b.as_str()]);
    }
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    let m = s.map();
    let p = m.groups.iter().find(|g| g.name == "P").map(|g| g.id).unwrap();
    let spots: Vec<usize> = m.layers.iter().enumerate().filter(|(_, l)| m.group_layers(p).contains(&l.id)).map(|(i, _)| i).collect();
    assert_eq!(spots.len(), 2);
    assert_eq!(
        spots.last().copied(),
        spots.first().map(|i| i + 1),
        "P's layers stay together: {:?}",
        m.layers.iter().map(|l| &l.name).collect::<Vec<_>>()
    );
}

/// A graph passed to a model command says what reading it left out (one notice per kind, with a
/// count); a clean graph says nothing.
#[test]
fn model_graph_drops_are_noticed() {
    let mut s = world();
    let clean = json!({
        "nodes": [
            {"id": "i1", "kind": "input", "x": 0, "y": 0, "layer": "Cities"},
            {"id": "o1", "kind": "output", "x": 240, "y": 0, "name": "Kept"}
        ],
        "edges": [{"from": "i1", "fromPort": "out", "to": "o1", "toPort": "in"}]
    });
    let said = |s: &Session, mark: u64, what: &str| s.notices_since(mark).iter().filter(|n| n.text.contains(what)).count();
    let mark = s.notice_mark();
    s.run("model.new", &json!({"name": "Clean", "graph": clean})).unwrap();
    s.run("model.save", &json!({"name": "Clean", "graph": clean})).unwrap();
    s.run("model.validate", &json!({"graph": clean})).unwrap();
    assert_eq!(said(&s, mark, "model graph"), 0, "{:?}", s.notices_since(mark));

    let lossy = json!({
        "nodes": [
            {"id": "i1", "kind": "input", "x": 0, "y": 0, "layer": "Cities"},
            {"id": "i1", "kind": "input", "x": 10, "y": 0, "layer": "Countries"},
            {"id": "  ", "kind": "input", "x": 20, "y": 0, "layer": "Cities"},
            {"kind": 7},
            {"id": "o1", "kind": "output", "x": 240, "y": 0, "name": "Kept"},
            {"id": " i2 ", "kind": "input", "x": 5e7, "y": 0, "layer": "Cities", "params": "not an object"},
            // Repeats " i2 " once trimmed: left out, and so is the connection naming it.
            {"id": "i2", "kind": "input", "x": 30, "y": 0, "layer": "Countries"}
        ],
        "edges": [
            {"from": "i1", "fromPort": "out", "to": "o1", "toPort": "in"},
            {"from": "i1", "fromPort": "out", "to": "missing", "toPort": "in"},
            {"from": "o1", "fromPort": "out", "to": "o1", "toPort": "in"},
            {"from": "i1", "fromPort": "out", "to": "o1", "toPort": ""},
            // Names the node by the id it was given: it follows the trimmed id, so it is kept.
            {"from": " i2 ", "fromPort": "out", "to": "o1", "toPort": "in"},
            {"from": "i2", "fromPort": "out", "to": "o1", "toPort": "in"},
            "not an edge"
        ]
    });
    for (cmd, params) in [
        ("model.new", json!({"name": "Lossy", "graph": lossy})),
        ("model.save", json!({"name": "Lossy", "graph": lossy})),
        ("model.validate", json!({"graph": lossy})),
        ("model.export", json!({"graph": lossy})),
    ] {
        let mark = s.notice_mark();
        s.run(cmd, &params).unwrap();
        assert_eq!(said(&s, mark, "4 node(s) left out"), 1, "{cmd}: {:?}", s.notices_since(mark));
        assert_eq!(said(&s, mark, "5 connection(s) left out"), 1, "{cmd}: {:?}", s.notices_since(mark));
        assert_eq!(said(&s, mark, "1 node id(s) changed"), 1, "{cmd}: {:?}", s.notices_since(mark));
        assert_eq!(said(&s, mark, "1 node position(s) changed"), 1, "{cmd}: {:?}", s.notices_since(mark));
        assert_eq!(said(&s, mark, "1 node(s) had parameters"), 1, "{cmd}: {:?}", s.notices_since(mark));
    }
    // A command that fails says nothing about the graph it was passed.
    let mark = s.notice_mark();
    assert!(s.run("model.save", &json!({"name": "Lossy", "rename": "Clean", "graph": lossy})).is_err());
    // A path under a regular file can't be written.
    let blocker = std::env::temp_dir().join(format!("rustgis-model-export-{}", std::process::id()));
    std::fs::write(&blocker, b"not a folder").unwrap();
    let unwritable = blocker.join("lossy.model.json");
    assert!(s.run("model.export", &json!({"graph": lossy, "path": unwritable.to_string_lossy()})).is_err());
    let _ = std::fs::remove_file(&blocker);
    assert_eq!(said(&s, mark, "model graph"), 0, "{:?}", s.notices_since(mark));
    let saved = s.project.models.iter().find(|m| m.name == "Lossy").and_then(|m| m.graph.as_ref()).map(|g| g.edges.len());
    assert_eq!(saved, Some(2), "the connection naming \" i2 \" follows its trimmed id");
}

#[test]
fn imported_history_with_null_steps_does_not_make_a_trusted_model() {
    let mut s = world();
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100}})).unwrap();
    s.history_from_file = 1;
    for (name, null_steps) in [("Omitted steps", false), ("Null steps", true)] {
        let mut params = json!({"name": name, "fromHistory": true});
        if null_steps {
            params["steps"] = Value::Null;
        }
        s.run("model.new", &params).unwrap();
        assert!(!s.item_trusted("model", name), "a history model remains imported with null_steps={null_steps}");
    }
    s.history_from_file = 0;
    s.run("model.new", &json!({"name": "Local history", "fromHistory": true, "steps": null})).unwrap();
    assert!(s.item_trusted("model", "Local history"));
}

#[test]
fn unreadable_model_nodes_do_not_redirect_their_connections() {
    for unreadable_first in [false, true] {
        let kept = json!({"id": " A ", "kind": "input", "layer": "Cities"});
        let unreadable = json!({"id": "A", "kind": "unknown"});
        let mut nodes = if unreadable_first { vec![unreadable, kept] } else { vec![kept, unreadable] };
        nodes.push(json!({"id": "out", "kind": "output", "name": "Result"}));
        let (graph, dropped) = rustgis_engine::model::graph_from_json_counted(&json!({
            "nodes": nodes,
            "edges": [
                {"from": "A", "fromPort": "out", "to": "out", "toPort": "in"},
                {"from": " A ", "fromPort": "out", "to": "out", "toPort": "in"}
            ]
        }))
        .unwrap();
        assert_eq!(dropped.nodes, 1);
        assert_eq!(dropped.edges, 1, "the unreadable node's connection must be omitted");
        assert_eq!(graph.edges.len(), 1, "the valid node's original ID still resolves");
        assert_eq!(graph.edges[0].from, "A");
    }
    // A readable node with the exact same original ID still owns its connections.
    let (graph, dropped) = rustgis_engine::model::graph_from_json_counted(&json!({
        "nodes": [
            {"id": "A", "kind": "unknown"},
            {"id": "A", "kind": "input", "layer": "Cities"},
            {"id": "out", "kind": "output", "name": "Result"}
        ],
        "edges": [{"from": "A", "fromPort": "out", "to": "out", "toPort": "in"}]
    }))
    .unwrap();
    assert_eq!(dropped.nodes, 1);
    assert_eq!(dropped.edges, 0);
    assert_eq!(graph.edges.len(), 1);
}

/// Project info holds everything an agent needs about the open project in one call: the view's
/// extent, the active layer, each layer's group, source, extent, definition query and labels,
/// and the layouts with their map frames; sources lose their passwords, and the options filter
/// layers by name and leave fields out.
#[test]
fn project_info_describes_the_whole_project() {
    let mut s = world();
    s.view_size = (1000.0, 600.0);
    s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "pop_max > 1000000"})).unwrap();
    s.run("layout.new", &json!({"name": "Wall map"})).unwrap();
    if let Some(l) = s.map_mut().layers.iter_mut().find(|l| l.name == "Rivers") {
        l.dataset.source = Some("postgresql://mapper:hunter2@db.example.com/gis".into());
    }
    let info = s.run("info.project", &json!({})).unwrap();
    assert_eq!(info["unsaved"], true, "{info}");
    let e = info["extent"].as_array().unwrap();
    assert!(e.len() == 4 && e[0].as_f64() < e[2].as_f64() && e[1].as_f64() < e[3].as_f64(), "{info}");
    assert_eq!(info["activeLayer"]["name"], "Countries", "{info}");
    let layer = |name: &str| info["layers"].as_array().unwrap().iter().find(|l| l["name"] == name).cloned().unwrap();
    assert_eq!(layer("Cities")["definitionQuery"], "pop_max > 1000000");
    assert_eq!(layer("Countries")["labels"], "name");
    assert_eq!(layer("Countries")["extent"][0], -180.0);
    assert!(layer("Countries")["fields"].as_array().is_some_and(|f| !f.is_empty()));
    let source = layer("Rivers")["source"].as_str().unwrap().to_string();
    assert!(source.contains("db.example.com") && !source.contains("hunter2"), "{source}");
    let layouts = info["layouts"].as_array().unwrap();
    assert_eq!(layouts.len(), 1, "{info}");
    assert_eq!(layouts[0]["name"], "Wall map");
    assert_eq!(layouts[0]["mapFrames"][0]["map"], "World", "{info}");
    let page = s.project.layouts.first().map(|l| (l.width, l.height)).unwrap();
    assert_eq!((&layouts[0]["width"], &layouts[0]["height"]), (&json!(page.0), &json!(page.1)), "{info}");
    assert!(page.0 > 0.0 && page.1 > 0.0);
    if let Some(l) = s.map_mut().layers.iter_mut().find(|l| l.name == "Cities") {
        l.transparency = 25.0;
    }
    let again = s.run("info.project", &json!({})).unwrap();
    let cities = again["layers"].as_array().unwrap().iter().find(|l| l["name"] == "Cities").cloned().unwrap();
    assert_eq!(cities["transparency"], 25.0, "{again}");

    let some = s.run("info.project", &json!({"nameFilter": "CIT", "includeFields": false})).unwrap();
    let layers = some["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 1, "{some}");
    assert_eq!(layers[0]["name"], "Cities");
    assert!(layers[0].get("fields").is_none(), "{some}");
}

/// A script refuses scripts, notebooks and `ui.*` commands, by the one rule the Script pane marks
/// its lines with (#653).
#[test]
fn scripts_refuse_scripts_notebooks_and_ui_commands() {
    use rustgis_engine::cmd::workflows::{refused_in_script, script_commands};
    for id in ["script.run", "ui.pane.labeling", "notebook.run"] {
        assert!(refused_in_script(id), "{id}");
        let e = script_commands(&format!("map.zoomFull\n{id} {{}}")).unwrap_err();
        assert!(e.contains("line 2") && e.contains("can't run in a script"), "{e}");
    }
    assert!(!refused_in_script("map.zoomFull") && !refused_in_script("notebook.new"));
}

/// Text elements take italic, alignment and letter spacing (#213, point c): set when added or
/// later, kept through a save, plain by default and not written until changed; a bad value is an
/// error that changes nothing.
#[test]
fn text_elements_take_italic_alignment_and_spacing() {
    use rustgis_map::layout::{ElementKind, MAX_LETTER_SPACING, TextAlign};
    let mut s = new_session(sample::world_project());
    s.run("layout.new", &json!({"name": "Type"})).unwrap();
    let style = |s: &Session, id: u32| match s.project.layouts[0].element(id).map(|e| &e.kind) {
        Some(ElementKind::Text { italic, align, letter_spacing, .. }) => (*italic, *align, *letter_spacing),
        _ => panic!("a text element"),
    };
    let plain = s.run("layout.addElement", &json!({"kind": "text", "text": "Brasil"})).unwrap()["element"].as_u64().unwrap() as u32;
    assert_eq!(style(&s, plain), (false, TextAlign::Left, 0.0));
    let saved = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(!saved.contains("italic") && !saved.contains("letter_spacing") && !saved.contains("align"), "defaults aren't written");
    let ocean = s
        .run(
            "layout.addElement",
            &json!({"kind": "text", "text": "OCEANO ATLÂNTICO", "italic": true, "align": "center", "letterSpacing": 4}),
        )
        .unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    assert_eq!(style(&s, ocean), (true, TextAlign::Center, 4.0));
    let dynamic =
        s.run("layout.addElement", &json!({"kind": "dynamicText", "align": "Right"})).unwrap()["element"].as_u64().unwrap() as u32;
    assert_eq!(style(&s, dynamic).1, TextAlign::Right);
    // One value changed keeps the others; spacing is clamped.
    s.run("layout.update", &json!({"element": ocean, "letterSpacing": 999})).unwrap();
    assert_eq!(style(&s, ocean), (true, TextAlign::Center, MAX_LETTER_SPACING));
    s.run("layout.update", &json!({"element": ocean, "italic": false, "align": "centre"})).unwrap();
    assert_eq!(style(&s, ocean), (false, TextAlign::Center, MAX_LETTER_SPACING));
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert!(back.element(ocean).is_some_and(
        |e| matches!(&e.kind, ElementKind::Text { align: TextAlign::Center, letter_spacing, .. } if *letter_spacing == MAX_LETTER_SPACING)
    ));
    // A bad value names itself and changes nothing.
    for (bad, field) in [
        (json!({"align": "middle"}), "unknown alignment"),
        (json!({"align": 3}), "align"),
        (json!({"italic": "very"}), "italic"),
        (json!({"letterSpacing": "wide"}), "letterSpacing"),
    ] {
        let mut p = bad.clone();
        p["element"] = json!(ocean);
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.starts_with(field), "{err}");
        let mut add = bad;
        add["kind"] = json!("text");
        assert!(s.run("layout.addElement", &add).is_err());
    }
    assert_eq!(style(&s, ocean), (false, TextAlign::Center, MAX_LETTER_SPACING));
}

/// Lines, arrows and the outlines of rectangles, ellipses and circles take a `dash` (#1763), read
/// as a line layer's stroke reads one: kept through a save, `[]` or `null` solid again, refused
/// when it isn't a pattern or for an element that draws no line, with nothing changed.
#[test]
fn lines_and_outlines_take_a_dash() {
    use rustgis_map::layout::ElementKind;
    let mut s = new_session(sample::world_project());
    s.run("layout.new", &json!({"name": "Dashes"})).unwrap();
    let dash = |s: &Session, id: u32| match s.project.layouts[0].element(id).map(|e| &e.kind) {
        Some(ElementKind::Line { dash, .. } | ElementKind::Rectangle { dash, .. } | ElementKind::Ellipse { dash, .. }) => {
            dash.map(|d| d.steps().to_vec())
        }
        _ => panic!("a line or a shape"),
    };
    let add = |s: &mut Session, p: Value| s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap() as u32;
    let arrow = add(&mut s, json!({"kind": "arrow", "dash": [4, 2]}));
    let study = add(&mut s, json!({"kind": "rectangle", "x": 20, "y": 20, "w": 40, "h": 30, "dash": [3]}));
    let circle = add(&mut s, json!({"kind": "circle", "dash": [1, 2]}));
    let plain = add(&mut s, json!({"kind": "line"}));
    assert_eq!(
        (dash(&s, arrow), dash(&s, study), dash(&s, circle), dash(&s, plain)),
        (Some(vec![4.0, 2.0]), Some(vec![3.0]), Some(vec![1.0, 2.0]), None)
    );
    let saved = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let back: rustgis_map::layout::Layout = serde_json::from_str(&saved).unwrap();
    assert_eq!(back, s.project.layouts[0]);
    // Changed, made solid with [] or null, and left alone by an update that doesn't give it.
    s.run("layout.update", &json!({"element": plain, "dash": [4, 2, 1, 2]})).unwrap();
    assert_eq!(dash(&s, plain), Some(vec![4.0, 2.0, 1.0, 2.0]));
    s.run("layout.update", &json!({"element": plain, "width": 3})).unwrap();
    assert_eq!(dash(&s, plain), Some(vec![4.0, 2.0, 1.0, 2.0]));
    s.run("layout.update", &json!({"element": plain, "dash": []})).unwrap();
    s.run("layout.update", &json!({"element": circle, "dash": null})).unwrap();
    assert_eq!((dash(&s, plain), dash(&s, circle)), (None, None));
    // Not a pattern: refused, said, nothing changed.
    for bad in [json!("4 2"), json!(["a"]), json!([-1]), json!([0, 0]), json!([1, 1, 1, 1, 1, 1, 1, 1, 1]), json!([501])] {
        let err = s.run("layout.update", &json!({"element": study, "dash": bad, "width": 5})).unwrap_err();
        assert!(err.starts_with("dash is a list"), "{bad}: {err}");
        assert!(s.run("layout.addElement", &json!({"kind": "line", "dash": bad})).is_err());
    }
    assert_eq!(dash(&s, study), Some(vec![3.0]));
    // Only lines and shapes draw one.
    let text = add(&mut s, json!({"kind": "text", "text": "Área de estudo"}));
    assert!(s.run("layout.update", &json!({"element": text, "dash": [4, 2]})).unwrap_err().contains("dash"));
    assert!(s.run("layout.addElement", &json!({"kind": "northArrow", "dash": [4, 2]})).unwrap_err().contains("dash"));
    // Solid asked for with null is refused there too, not ignored.
    assert!(s.run("layout.update", &json!({"element": text, "dash": null})).unwrap_err().contains("dash"));
    assert!(s.run("layout.addElement", &json!({"kind": "text", "dash": null})).unwrap_err().contains("dash"));
    // Locked, even a solid one asked for with null is refused.
    s.run("layout.update", &json!({"element": arrow, "locked": true})).unwrap();
    assert!(s.run("layout.update", &json!({"element": arrow, "dash": null})).unwrap_err().contains("locked"));
    assert_eq!(dash(&s, arrow), Some(vec![4.0, 2.0]));
}

/// Text elements turn by `rotation` (#1763): in degrees clockwise, kept within -180 to 180, not
/// written when 0; a value that isn't a number is refused and changes nothing, as is a turn for a
/// line.
#[test]
fn text_elements_take_a_rotation() {
    use rustgis_map::layout::Element;
    let mut s = new_session(sample::world_project());
    s.run("layout.new", &json!({"name": "Turned"})).unwrap();
    let turn = |s: &Session, id: u32| s.project.layouts[0].element(id).map(Element::rotation).unwrap();
    let add = |s: &mut Session, p: Value| s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap() as u32;
    let plain = add(&mut s, json!({"kind": "text", "text": "Brasil"}));
    assert_eq!(turn(&s, plain), 0.0);
    assert!(!serde_json::to_string(&s.project.layouts[0]).unwrap().contains("rotation"), "an upright text writes no turn");
    let source = add(&mut s, json!({"kind": "text", "text": "Fonte: IBGE", "rotation": -90}));
    assert_eq!(turn(&s, source), -90.0);
    let dynamic = add(&mut s, json!({"kind": "dynamicText", "rotation": "90"}));
    assert_eq!(turn(&s, dynamic), 90.0);
    s.run("layout.update", &json!({"element": plain, "rotation": 450})).unwrap();
    assert_eq!(turn(&s, plain), 90.0);
    s.run("layout.update", &json!({"element": plain, "rotation": -270})).unwrap();
    assert_eq!(turn(&s, plain), 90.0);
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back.element(source).map(Element::rotation), Some(-90.0));
    // Not a number: refused, said, and nothing changes.
    let err = s.run("layout.update", &json!({"element": plain, "rotation": "x", "text": "Changed"})).unwrap_err();
    assert!(err.contains("rotation"), "{err}");
    assert_eq!(turn(&s, plain), 90.0);
    assert!(
        matches!(&s.project.layouts[0].element(plain).unwrap().kind, rustgis_map::layout::ElementKind::Text { text, .. } if text == "Brasil")
    );
    assert!(s.run("layout.addElement", &json!({"kind": "text", "rotation": [90]})).unwrap_err().contains("rotation"));
    // A line doesn't turn.
    let line = add(&mut s, json!({"kind": "line", "x": 10, "y": 10, "w": 20, "h": 20}));
    assert!(s.run("layout.update", &json!({"element": line, "rotation": 45})).unwrap_err().contains("rotation"));
    assert!(s.run("layout.addElement", &json!({"kind": "line", "rotation": 45})).unwrap_err().contains("rotation"));
    // null leaves it as it is.
    s.run("layout.update", &json!({"element": plain, "rotation": null})).unwrap();
    assert_eq!(turn(&s, plain), 90.0);
}

/// Text elements wrap to their box with `wrap` (#2346): off by default and not written then, on
/// when added or updated, kept through a save; a value that isn't true or false is refused and
/// changes nothing, as is `wrap` for an element that isn't a text; null leaves it as it is.
#[test]
fn text_elements_take_wrap() {
    use rustgis_map::layout::ElementKind;
    let mut s = new_session(sample::world_project());
    s.run("layout.new", &json!({"name": "Notes"})).unwrap();
    let wraps = |s: &Session, id: u32| match s.project.layouts[0].element(id).map(|e| &e.kind) {
        Some(ElementKind::Text { wrap, .. }) => *wrap,
        _ => panic!("a text element"),
    };
    let add = |s: &mut Session, p: Value| s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap() as u32;
    let plain = add(&mut s, json!({"kind": "text", "text": "Fonte: IBGE"}));
    assert!(!wraps(&s, plain));
    assert!(!serde_json::to_string(&s.project.layouts[0]).unwrap().contains("wrap"), "an unwrapped text writes nothing");
    let note = add(&mut s, json!({"kind": "text", "text": "A long note", "wrap": true}));
    assert!(wraps(&s, note));
    let dynamic = add(&mut s, json!({"kind": "dynamicText", "wrap": "yes"}));
    assert!(wraps(&s, dynamic));
    s.run("layout.update", &json!({"element": plain, "wrap": true})).unwrap();
    assert!(wraps(&s, plain));
    s.run("layout.update", &json!({"element": dynamic, "wrap": false})).unwrap();
    assert!(!wraps(&s, dynamic));
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert!(matches!(back.element(note).map(|e| &e.kind), Some(ElementKind::Text { wrap: true, .. })));
    // Neither true nor false: refused, said, and nothing changes.
    let err = s.run("layout.update", &json!({"element": plain, "wrap": "sometimes", "text": "Changed"})).unwrap_err();
    assert!(err.contains("wrap"), "{err}");
    assert!(wraps(&s, plain));
    assert!(matches!(&s.project.layouts[0].element(plain).unwrap().kind, ElementKind::Text { text, .. } if text == "Fonte: IBGE"));
    assert!(s.run("layout.addElement", &json!({"kind": "text", "wrap": [true]})).unwrap_err().contains("wrap"));
    // Only a text wraps.
    let rect = add(&mut s, json!({"kind": "rectangle", "x": 10, "y": 10, "w": 20, "h": 20}));
    assert!(s.run("layout.update", &json!({"element": rect, "wrap": true})).unwrap_err().contains("wrap"));
    assert!(s.run("layout.addElement", &json!({"kind": "legend", "wrap": false})).unwrap_err().contains("wrap"));
    // null leaves it as it is.
    s.run("layout.update", &json!({"element": plain, "wrap": null})).unwrap();
    assert!(wraps(&s, plain));
}

/// `layout.addElement` and `layout.update` say how many lines of a text don't fit its box when
/// they set what it breaks into or its room, or show it, wrapped or not (#2346); a move says
/// nothing, nor a hidden text, nor a text that fits.
#[test]
fn text_elements_say_the_lines_left_out_of_their_box() {
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "blank", "width": 120, "height": 90})).unwrap();
    let said = |s: &mut Session, cmd: &str, p: Value| {
        s.notices.clear();
        let out = s.run(cmd, &p).unwrap();
        let said: Vec<String> = s.notices.iter().filter(|n| n.text.contains("fit its box")).map(|n| n.text.clone()).collect();
        (out, said)
    };
    let (out, notes) = said(&mut s, "layout.addElement", json!({"kind":"text", "text":"one\ntwo\nthree", "x":10, "y":10, "w":60, "h":2}));
    let id = out["element"].as_u64().unwrap();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].starts_with(&format!("2 lines of the text \"Text\" ({id}) don't fit its box")), "{notes:?}");
    // Moved, it loses the same lines: not said again.
    assert!(said(&mut s, "layout.update", json!({"element": id, "x": 20})).1.is_empty());
    // Hidden, it loses nothing on the page; shown again, it says what it loses.
    assert!(said(&mut s, "layout.update", json!({"element": id, "visible": false})).1.is_empty());
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "visible": true})).1.len(), 1);
    // Without ink it shows nothing; given ink again, it says what it loses, and another colour after
    // that (each step of a pick) says nothing more.
    assert!(said(&mut s, "layout.update", json!({"element": id, "color": "#00000000"})).1.is_empty());
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "color": "#1F2937"})).1.len(), 1);
    assert!(said(&mut s, "layout.update", json!({"element": id, "color": "#374151"})).1.is_empty());
    // Room for them all: nothing to say.
    assert!(said(&mut s, "layout.update", json!({"element": id, "h": 40})).1.is_empty());
    // Wrapped in a narrow box, its sentence breaks into more lines than the box holds.
    let sentence = "Population counts from the 2020 census; boundaries simplified for print";
    let (_, notes) = said(&mut s, "layout.update", json!({"element": id, "text": sentence, "w": 20, "h": 6, "wrap": true}));
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains(&format!("of the text \"Text\" ({id}) don't fit its box")), "{notes:?}");
    // A text that fits, added: nothing said.
    assert!(said(&mut s, "layout.addElement", json!({"kind":"text", "text":"Source", "x":10, "y":60, "w":60, "h":10})).1.is_empty());
}

/// `layout.addElement` and `layout.update` say a text whose ink crosses the page's edge when they
/// add it, move it (`x`, `y`), turn it or change what it breaks into, as they say a scale bar's
/// labels off the page; one notice of each kind, so a text cut below its box and past the edge is
/// told both; a text inside the page, moved back inside or turned within it says nothing (#2703).
#[test]
fn text_elements_say_what_runs_off_the_page() {
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "blank", "width": 120, "height": 90})).unwrap();
    // The notices of the command: (past the edge, lines left out).
    let said = |s: &mut Session, cmd: &str, p: Value| {
        s.notices.clear();
        let out = s.run(cmd, &p).unwrap();
        let edge: Vec<String> = s.notices.iter().filter(|n| n.text.contains("runs off the page")).map(|n| n.text.clone()).collect();
        let lines: Vec<String> = s.notices.iter().filter(|n| n.text.contains("fit its box")).map(|n| n.text.clone()).collect();
        (out, edge, lines)
    };
    let off = |s: &Session, id: u64| {
        let name = s.project.layouts[0].element(id as u32).map(|e| e.name.clone()).unwrap_or_default();
        format!(
            "The text \"{name}\" ({id}) runs off the page, so part of it isn't drawn; move it inside the page, resize it or reduce its size"
        )
    };
    // Added inside the page: nothing. Added past an edge: told, once.
    let (_, edge, lines) = said(&mut s, "layout.addElement", json!({"kind":"text", "text":"Note", "x":10, "y":10, "w":30, "h":10}));
    assert!(edge.is_empty() && lines.is_empty(), "{edge:?} {lines:?}");
    let (out, edge, _) = said(&mut s, "layout.addElement", json!({"kind":"text", "text":"Note", "x":118, "y":10, "w":30, "h":10}));
    let past = out["element"].as_u64().unwrap();
    assert_eq!(edge, vec![off(&s, past)]);
    // A text moved past each side is told, once; moved back inside, it isn't.
    let (out, ..) = said(&mut s, "layout.addElement", json!({"kind":"text", "text":"Note", "x":10, "y":40, "w":30, "h":10}));
    let id = out["element"].as_u64().unwrap();
    for (key, past_it) in [("x", 118), ("y", 89), ("x", -30), ("y", -8)] {
        let (_, edge, lines) = said(&mut s, "layout.update", json!({"element": id, key: past_it}));
        assert_eq!((edge, lines.len()), (vec![off(&s, id)], 0), "{key} {past_it}");
        let back = if key == "x" { 10 } else { 40 };
        let (_, edge, _) = said(&mut s, "layout.update", json!({"element": id, key: back}));
        assert!(edge.is_empty(), "{key} back inside: {edge:?}");
    }
    // Moved on, still past the edge: told again, once a command; both places given: once.
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "x": 118})).1.len(), 1);
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "x": 119, "y": 41})).1, vec![off(&s, id)]);
    assert!(said(&mut s, "layout.update", json!({"element": id, "x": 10, "y": 40})).1.is_empty());
    // Turned about its box's centre: inside the page nothing, across its edge told.
    assert!(said(&mut s, "layout.update", json!({"element": id, "rotation": 90})).1.is_empty());
    assert!(said(&mut s, "layout.update", json!({"element": id, "rotation": null})).1.is_empty());
    said(&mut s, "layout.update", json!({"element": id, "rotation": 0, "x": 106, "y": 40, "w": 20}));
    assert!(said(&mut s, "layout.update", json!({"element": id, "x": 106})).1.is_empty(), "unturned, inside");
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "rotation": 180})).1, vec![off(&s, id)]);
    said(&mut s, "layout.update", json!({"element": id, "rotation": 0, "x": 10, "w": 30}));
    // Cut below its box and past the edge: the move says the edge only (its lines were said), a resize
    // or an edit says each, one notice of each kind.
    let (out, edge, lines) =
        said(&mut s, "layout.addElement", json!({"kind":"text", "text":"one\ntwo\nthree", "x":10, "y":10, "w":30, "h":2}));
    let cut = out["element"].as_u64().unwrap();
    assert!(edge.is_empty() && lines.len() == 1, "{edge:?} {lines:?}");
    let (_, edge, lines) = said(&mut s, "layout.update", json!({"element": cut, "x": 118}));
    assert!(edge == vec![off(&s, cut)] && lines.is_empty(), "{edge:?} {lines:?}");
    let (_, edge, lines) = said(&mut s, "layout.update", json!({"element": cut, "x": 117, "w": 31}));
    assert_eq!((edge.len(), lines.len()), (1, 1), "{edge:?} {lines:?}");
    assert!(lines[0].starts_with("2 lines of the text \"") && lines[0].contains(&format!("({cut}) don't fit its box")), "{lines:?}");
    // Hidden, without ink or empty: nothing to see off the page; shown or inked again, it is told.
    let (_, edge, _) = said(&mut s, "layout.update", json!({"element": id, "x": 118, "visible": false}));
    assert!(edge.is_empty(), "{edge:?}");
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "visible": true})).1, vec![off(&s, id)]);
    assert!(said(&mut s, "layout.update", json!({"element": id, "color": "#00000000"})).1.is_empty());
    assert!(said(&mut s, "layout.update", json!({"element": id, "x": 119})).1.is_empty(), "no ink");
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "color": "#1F2937"})).1, vec![off(&s, id)]);
    assert!(said(&mut s, "layout.update", json!({"element": id, "text": ""})).1.is_empty(), "no letter");
    // Another element moved past the edge isn't a text.
    let rect =
        said(&mut s, "layout.addElement", json!({"kind":"rectangle", "x":10, "y":10, "w":20, "h":20})).0["element"].as_u64().unwrap();
    assert!(said(&mut s, "layout.update", json!({"element": rect, "x": 118})).1.is_empty());
    // A place or size no page holds is held to its limits: told once, no panic.
    let (_, edge, _) = said(&mut s, "layout.update", json!({"element": cut, "x": 1e300, "y": -1e300}));
    assert_eq!(edge.len(), 1, "{edge:?}");
    s.notices.clear();
    let _ = s.run("layout.update", &json!({"element": cut, "size": 1e300}));
    assert!(s.notices.iter().filter(|n| n.text.contains("runs off the page")).count() <= 1);
}

/// A copy of a text that lands past the page's edge, by the default offset or a `dx`, `dy` of its
/// own, is told as a move is: the edge only, the lines it loses being the original's to say, once.
/// A copy inside the page says nothing, nor does a rectangle's (#2703).
#[test]
fn a_copied_text_that_lands_off_the_page_is_told() {
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "blank", "width": 120, "height": 90})).unwrap();
    let add = |s: &mut Session, p: Value| s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    // The copy's notices: (past the edge, lines left out).
    let copied = |s: &mut Session, p: Value| {
        s.notices.clear();
        let out = s.run("layout.duplicateElement", &p).unwrap();
        let edge: Vec<String> = s.notices.iter().filter(|n| n.text.contains("runs off the page")).map(|n| n.text.clone()).collect();
        let lines = s.notices.iter().filter(|n| n.text.contains("fit its box")).count();
        (out["element"].as_u64().unwrap(), edge, lines)
    };
    let off = |s: &Session, id: u64| {
        let name = s.project.layouts[0].element(id as u32).map(|e| e.name.clone()).unwrap_or_default();
        format!(
            "The text \"{name}\" ({id}) runs off the page, so part of it isn't drawn; move it inside the page, resize it or reduce its size"
        )
    };
    let note = add(&mut s, json!({"kind":"text", "text":"Note", "x":10, "y":10, "w":30, "h":10}));
    let (_, edge, lines) = copied(&mut s, json!({"element": note}));
    assert!(edge.is_empty() && lines == 0, "inside the page: {edge:?}");
    let (copy, edge, _) = copied(&mut s, json!({"element": note, "dx": 108}));
    assert_eq!(edge, vec![off(&s, copy)], "past the right edge");
    let (copy, edge, _) = copied(&mut s, json!({"element": note, "dy": 79}));
    assert_eq!(edge, vec![off(&s, copy)], "past the bottom");
    let (copy, edge, _) = copied(&mut s, json!({"element": note, "dx": -50}));
    assert_eq!(edge, vec![off(&s, copy)], "past the left edge");
    // By the default offset: a text a few millimetres from the edge.
    let near = add(&mut s, json!({"kind":"text", "text":"Note", "x":109, "y":10, "w":30, "h":10}));
    let (copy, edge, _) = copied(&mut s, json!({"element": near}));
    assert_eq!(edge, vec![off(&s, copy)], "the default offset");
    // Cut below its box and past the edge: the copy says the edge only.
    let cut = add(&mut s, json!({"kind":"text", "text":"one\ntwo\nthree", "x":10, "y":10, "w":30, "h":2}));
    let (copy, edge, lines) = copied(&mut s, json!({"element": cut, "dx": 108}));
    assert_eq!((edge, lines), (vec![off(&s, copy)], 0));
    // A hidden text copied past the edge draws nothing; a rectangle isn't a text.
    s.run("layout.update", &json!({"element": note, "visible": false})).unwrap();
    assert!(copied(&mut s, json!({"element": note, "dx": 108})).1.is_empty());
    let rect = add(&mut s, json!({"kind":"rectangle", "x":10, "y":10, "w":20, "h":20}));
    assert!(copied(&mut s, json!({"element": rect, "dx": 108})).1.is_empty());
}

/// A text turned by a rotation that isn't a number (a layout file can hold one) draws as it
/// always has: measured without a panic, and told nothing off the page (#2703).
#[test]
fn a_text_with_a_rotation_that_is_not_a_number_says_nothing_off_the_page() {
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "blank", "width": 120, "height": 90})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind":"text", "text":"Note", "x":10, "y":10, "w":30, "h":10})).unwrap()["element"]
        .as_u64()
        .unwrap();
    if let Some(rustgis_map::layout::ElementKind::Text { rotation, .. }) = s.project.layouts[0].element_mut(id as u32).map(|e| &mut e.kind)
    {
        *rotation = f64::NAN;
    }
    s.notices.clear();
    s.run("layout.update", &json!({"element": id, "x": 118})).unwrap();
    s.run("layout.update", &json!({"element": id, "y": 10, "rotation": null})).unwrap();
    assert!(s.notices.iter().all(|n| !n.text.contains("runs off the page")), "{:?}", s.notices.iter().map(|n| &n.text).collect::<Vec<_>>());
}

/// A layout chart groups, orders and cuts its bars by the options of `layout.addElement` and
/// `layout.update`, writes none of them at their defaults, refuses a bad one (changing nothing)
/// and refuses them for other kinds; it says what it leaves out: bars past its limit, features
/// with no number, a label or group field its new layer hasn't.
#[test]
fn layout_charts_group_order_cut_and_say_what_they_leave_out() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
    use rustgis_map::layout::{ChartOrder, ElementKind};
    use rustgis_map::report::StatKind;
    let mut s = new_session(sample::world_project());
    let mut ds = Dataset::new(
        "Places",
        GeometryType::Point,
        vec![Field::new("name", FieldType::Text), Field::new("region", FieldType::Text), Field::new("people", FieldType::Double)],
    );
    for i in 0..25 {
        let people = if i % 12 == 5 { Value::Null } else { Value::Float(i as f64) };
        ds.push(None, vec![Value::Text(format!("P{i}")), Value::Text(["N", "S", "E", "W", "C"][i % 5].into()), people]);
    }
    s.map_mut().add_dataset(ds);
    s.run("layout.new", &json!({"name": "Charts"})).unwrap();
    let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let mark = s.notice_mark();
    let chart = s.run("layout.addElement", &json!({"kind": "chart", "layer": "Places"})).unwrap()["element"].as_u64().unwrap() as u32;
    let told = said(&s, mark);
    assert!(told.iter().any(|t| t.contains("draws 20 of 23 bars: 3 left out")), "{told:?}");
    assert!(told.iter().any(|t| t.contains("2 features of Places with no number in people")), "{told:?}");
    let options = |s: &Session| match s.project.layouts[0].element(chart).map(|e| &e.kind) {
        Some(ElementKind::Chart { field, label, group, statistic, order, bars, other, .. }) => {
            (field.clone(), label.clone(), group.clone(), *statistic, *order, *bars, *other)
        }
        _ => panic!("a chart"),
    };
    assert_eq!(options(&s), ("people".into(), None, None, StatKind::Sum, ChartOrder::Descending, 20, false));
    let saved = serde_json::to_string(&s.project.layouts[0]).unwrap();
    for key in ["group", "statistic", "order", "bars", "other"] {
        assert!(!saved.contains(&format!("\"{key}\"")), "{key} isn't written at its default");
    }
    // Grouped and counted: five bars, nothing left out, and a count reads no number.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "group": "REGION", "statistic": "count", "order": "category"})).unwrap();
    assert_eq!(options(&s), ("people".into(), None, Some("region".into()), StatKind::Count, ChartOrder::Category, 20, false));
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
    s.run("layout.update", &json!({"element": chart, "statistic": "sum", "bars": 3, "other": true, "label": "name"})).unwrap();
    assert_eq!(options(&s), ("people".into(), Some("name".into()), Some("region".into()), StatKind::Sum, ChartOrder::Category, 3, true));
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back.element(chart).map(|e| &e.kind), s.project.layouts[0].element(chart).map(|e| &e.kind));
    // A bad option is refused, naming it, and nothing changes.
    let before = options(&s);
    for (bad, key) in [
        (json!({"group": "gone"}), "group by"),
        (json!({"label": "gone"}), "label the bars"),
        (json!({"group": 7}), "group"),
        (json!({"statistic": "median"}), "statistic"),
        (json!({"order": "random"}), "order"),
        (json!({"bars": 0}), "bars"),
        (json!({"bars": 101}), "bars"),
        (json!({"bars": 2.5}), "bars"),
        (json!({"other": "maybe"}), "other"),
    ] {
        let mut p = bad.clone();
        p["element"] = json!(chart);
        p["x"] = json!(99);
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.contains(key), "{bad}: {err}");
        let mut add = bad.clone();
        add["kind"] = json!("chart");
        add["layer"] = json!("Places");
        assert!(s.run("layout.addElement", &add).unwrap_err().contains(key), "{bad}");
    }
    assert_eq!(options(&s), before);
    assert!(s.project.layouts[0].element(chart).is_some_and(|e| e.x != 99.0));
    // Only a chart takes them.
    let rect =
        s.run("layout.addElement", &json!({"kind": "rectangle", "x": 1, "y": 1, "w": 5, "h": 5})).unwrap()["element"].as_u64().unwrap();
    for key in ["label", "group", "statistic", "order", "bars", "other"] {
        let mut p = json!({"element": rect});
        p[key] = json!("x");
        assert!(s.run("layout.update", &p).unwrap_err().contains("only charts"), "{key}");
        let mut p = json!({"kind": "table", "layer": "Places"});
        p[key] = json!("x");
        assert!(s.run("layout.addElement", &p).unwrap_err().contains("only charts"), "{key}");
    }
    // A text field is measured only by a count; "" takes the group away.
    let err = s.run("layout.addElement", &json!({"kind": "chart", "layer": "Places", "field": "region"})).unwrap_err();
    assert!(err.contains("isn't a numeric field"), "{err}");
    let counted = s
        .run("layout.addElement", &json!({"kind": "chart", "layer": "Places", "field": "region", "group": "region", "statistic": "count"}))
        .unwrap()["element"]
        .as_u64()
        .unwrap();
    let counted = counted as u32;
    // Ungrouped, a statistic isn't read: a count doesn't take a text field then.
    let err =
        s.run("layout.addElement", &json!({"kind": "chart", "layer": "Places", "field": "region", "statistic": "count"})).unwrap_err();
    assert!(err.contains("isn't a numeric field"), "{err}");
    // Named, a text field the chart can't measure is refused; not named, it gives way to the
    // layer's first numeric field, which is said.
    let err = s.run("layout.update", &json!({"element": counted, "statistic": "mean", "field": "name"})).unwrap_err();
    assert!(err.contains("no numeric field 'name'"), "{err}");
    let field = |s: &Session, id: u32| match s.project.layouts[0].element(id).map(|e| &e.kind) {
        Some(ElementKind::Chart { field, .. }) => field.clone(),
        _ => panic!("a chart"),
    };
    assert_eq!(field(&s, counted), "region");
    for change in [json!({"statistic": "mean"}), json!({"group": ""})] {
        s.run("layout.update", &json!({"element": counted, "field": "region", "group": "region", "statistic": "count"})).unwrap();
        let mark = s.notice_mark();
        let mut p = change.clone();
        p["element"] = json!(counted);
        s.run("layout.update", &p).unwrap();
        assert_eq!(field(&s, counted), "people", "{change}");
        let told = said(&s, mark);
        assert!(told.iter().any(|t| t.contains("'region' isn't a number: the chart now measures people")), "{change}: {told:?}");
    }
    // Named with its own layer, the field is picked by the layer's rule, and said as well.
    s.run("layout.update", &json!({"element": counted, "field": "region", "group": "region", "statistic": "count"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": counted, "layer": "Places", "statistic": "sum"})).unwrap();
    assert_eq!(field(&s, counted), "people");
    let told = said(&s, mark);
    assert!(told.iter().any(|t| t.contains("Places has no field 'region' the chart can measure: it now measures people")), "{told:?}");
    s.run("layout.update", &json!({"element": chart, "group": "", "label": ""})).unwrap();
    assert_eq!((options(&s).1, options(&s).2), (None, None));
    // Moved to a layer without its group field: the group is let go, and said.
    s.run("layout.update", &json!({"element": chart, "group": "region"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "layer": "Countries"})).unwrap();
    let told = said(&s, mark);
    assert!(told.iter().any(|t| t.contains("Countries has no field 'region': the chart no longer groups by it")), "{told:?}");
    assert_eq!(options(&s).2, None);
    // A counting chart moved to a layer without its field takes the layer's first numeric field,
    // not its first field, which is a text.
    s.run("layout.update", &json!({"element": counted, "field": "region", "group": "region", "statistic": "count"})).unwrap();
    s.run("layout.update", &json!({"element": counted, "layer": "Countries"})).unwrap();
    let to = field(&s, counted);
    let countries = s.map().layers.iter().find(|l| l.name == "Countries").map(|l| &l.dataset).unwrap();
    let first_numeric = countries.fields.iter().find(|f| f.ty.is_numeric()).unwrap();
    assert!(countries.fields.first().is_some_and(|f| !f.ty.is_numeric()), "Countries starts with a text field");
    assert_eq!(to, first_numeric.name);
    // Moved and ungrouped in one update, nothing is said to be lost.
    s.run("layout.update", &json!({"element": chart, "layer": "Places", "group": "region"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "layer": "Countries", "group": ""})).unwrap();
    let told = said(&s, mark);
    assert!(!told.iter().any(|t| t.contains("no longer")), "{told:?}");
    assert_eq!(options(&s).2, None);
}

/// A chart's look (#2487): columns, values and their decimals, its own title or none, a bar
/// colour and labels against the bars, taken by `layout.addElement` and `layout.update`, written
/// only when set, given back their defaults with null (title, bar colour), "auto" (decimals) or
/// "left" (labels), refused when bad (changing nothing) and for other kinds; a look change says
/// nothing of what the chart leaves out, and a chart whose layer is gone still takes one.
#[test]
fn layout_charts_take_a_look() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
    use rustgis_map::layout::{ElementKind, Orientation, TextAlign};
    let mut s = new_session(sample::world_project());
    let mut ds =
        Dataset::new("Places", GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("people", FieldType::Double)]);
    for i in 0..25 {
        ds.push(None, vec![Value::Text(format!("P{i}")), Value::Float(i as f64 * 1000.5)]);
    }
    s.map_mut().add_dataset(ds);
    s.run("layout.new", &json!({"name": "Charts"})).unwrap();
    let r = s
        .run(
            "layout.addElement",
            &json!({"kind": "chart", "layer": "Places", "orientation": "vertical", "values": true, "decimals": 1, "title": "People", "barColor": "#C2185B", "labelAlign": "right"}),
        )
        .unwrap();
    let chart = r["element"].as_u64().unwrap() as u32;
    let look = |s: &Session| match s.project.layouts[0].element(chart).map(|e| &e.kind) {
        Some(ElementKind::Chart { orientation, values, decimals, title, bar_color, label_align, .. }) => {
            (*orientation, *values, *decimals, title.clone(), bar_color.map(|c| c.hex()), *label_align)
        }
        _ => panic!("a chart"),
    };
    assert_eq!(look(&s), (Orientation::Vertical, true, Some(1), Some("People".into()), Some("#C2185B".into()), TextAlign::Right));
    // Back to the defaults: none of them written then.
    s.run(
        "layout.update",
        &json!({"element": chart, "orientation": "horizontal", "values": false, "decimals": "auto", "title": null, "barColor": null, "labelAlign": "left"}),
    )
    .unwrap();
    assert_eq!(look(&s), (Orientation::Horizontal, false, None, None, None, TextAlign::Left));
    // The chart's own keys: the layout's legend has a title of its own.
    let saved = serde_json::to_string(&s.project.layouts[0].element(chart).unwrap().kind).unwrap();
    for key in ["orientation", "values", "decimals", "title", "bar_color", "label_align"] {
        assert!(!saved.contains(&format!("\"{key}\"")), "{key} isn't written at its default");
    }
    // A look change says nothing of the bars it leaves out; a title of "" is none.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "title": "", "values": true})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
    assert_eq!(look(&s).3, Some(String::new()));
    // A bad one is refused, naming it, and nothing changes.
    let before = look(&s);
    for (bad, key) in [
        (json!({"orientation": "diagonal"}), "orientation"),
        (json!({"values": "maybe"}), "values"),
        (json!({"decimals": 7}), "decimals"),
        (json!({"decimals": -1}), "decimals"),
        (json!({"title": 5}), "title"),
        (json!({"title": "x".repeat(201)}), "title"),
        (json!({"barColor": "pink"}), "barColor"),
        (json!({"labelAlign": "center"}), "labelAlign"),
    ] {
        let mut p = bad.clone();
        p["element"] = json!(chart);
        p["x"] = json!(99);
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.contains(key), "{bad}: {err}");
        let mut add = bad.clone();
        add["kind"] = json!("chart");
        add["layer"] = json!("Places");
        assert!(s.run("layout.addElement", &add).unwrap_err().contains(key), "{bad}");
    }
    assert_eq!(look(&s), before);
    assert!(s.project.layouts[0].element(chart).is_some_and(|e| e.x != 99.0));
    // An over-long title is refused as a chart's.
    let err = s.run("layout.update", &json!({"element": chart, "title": "x".repeat(201)})).unwrap_err();
    assert!(err.contains("chart's title"), "{err}");
    // Only a chart takes those of its own; a legend keeps its title.
    let rect =
        s.run("layout.addElement", &json!({"kind": "rectangle", "x": 1, "y": 1, "w": 5, "h": 5})).unwrap()["element"].as_u64().unwrap();
    for key in ["values", "decimals", "barColor", "labelAlign"] {
        let mut p = json!({"element": rect});
        p[key] = json!("x");
        assert!(s.run("layout.update", &p).unwrap_err().contains("only charts"), "{key}");
        let mut p = json!({"kind": "table", "layer": "Places"});
        p[key] = json!("x");
        assert!(s.run("layout.addElement", &p).unwrap_err().contains("only charts"), "{key}");
    }
    let legend = s.run("layout.addElement", &json!({"kind": "legend", "title": "Key"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run("layout.update", &json!({"element": legend, "title": "Places"})).unwrap();
    assert!(matches!(s.project.layouts[0].element(legend).map(|e| &e.kind), Some(ElementKind::Legend { title, .. }) if title == "Places"));
    // A locked chart takes no null either: it is a change.
    s.run("layout.update", &json!({"element": chart, "title": "People", "locked": true})).unwrap();
    assert!(s.run("layout.update", &json!({"element": chart, "title": null})).is_err());
    assert_eq!(look(&s).3, Some("People".into()));
    // Its layer gone, the chart is drawn as a placeholder and still takes a look, not data.
    s.run("layout.update", &json!({"element": chart, "locked": false})).unwrap();
    s.run("layer.remove", &json!({"layer": "Places"})).unwrap();
    s.run("layout.update", &json!({"element": chart, "barColor": "#00796B", "title": null, "orientation": "vertical"})).unwrap();
    assert_eq!(look(&s), (Orientation::Vertical, true, None, None, Some("#00796B".into()), TextAlign::Left));
    assert!(s.run("layout.update", &json!({"element": chart, "group": "name"})).is_err());
}

/// A chart faces another (#2487 part 4): `mirror`, a fixed `max` and `hideLabels`, set when it is
/// added or updated, kept when its layer changes, undone in one step, left out at their defaults
/// (`null` or `"auto"` giving `max` back to its bars), refused when bad (changing nothing) and for
/// other kinds. A bar past the maximum is said, by count; none past it, nothing.
#[test]
fn layout_charts_face_each_other() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
    use rustgis_map::layout::ElementKind;
    let mut s = new_session(sample::world_project());
    for name in ["Places", "Towns"] {
        let mut ds =
            Dataset::new(name, GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("people", FieldType::Double)]);
        for i in 0..5 {
            ds.push(None, vec![Value::Text(format!("P{i}")), Value::Float(i as f64 * 30.0)]);
        }
        s.map_mut().add_dataset(ds);
    }
    s.run("layout.new", &json!({"name": "Charts"})).unwrap();
    let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let mark = s.notice_mark();
    let r = s
        .run(
            "layout.addElement",
            &json!({"kind": "chart", "layer": "Places", "field": "people", "mirror": true, "max": 100, "hideLabels": true}),
        )
        .unwrap();
    // 120 is past 100; 0, 30, 60 and 90 aren't.
    assert_eq!(said(&s, mark), vec!["1 bar of the chart runs past its maximum of 100: drawn to the end of its bars' room"]);
    let chart = r["element"].as_u64().unwrap() as u32;
    let facing = |s: &Session| match s.project.layouts[0].element(chart).map(|e| &e.kind) {
        Some(ElementKind::Chart { mirror, max, hide_labels, .. }) => (*mirror, *max, *hide_labels),
        _ => panic!("a chart"),
    };
    assert_eq!(facing(&s), (true, Some(100.0), true));
    // A lower maximum says how many bars pass it; one above them all says nothing.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "max": 50})).unwrap();
    // 60, 90 and 120 are past 50.
    assert_eq!(said(&s, mark), vec!["3 bars of the chart run past its maximum of 50: drawn to the end of its bars' room"]);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "max": 500})).unwrap();
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
    // On a new layer the chart keeps them.
    s.run("layout.update", &json!({"element": chart, "layer": "Towns"})).unwrap();
    assert_eq!(facing(&s), (true, Some(500.0), true));
    // Back to the defaults in one step, none written then; undone in one step.
    s.run("layout.update", &json!({"element": chart, "mirror": false, "max": null, "hideLabels": false})).unwrap();
    assert_eq!(facing(&s), (false, None, false));
    let saved = serde_json::to_string(&s.project.layouts[0].element(chart).unwrap().kind).unwrap();
    for key in ["mirror", "max", "hide_labels"] {
        assert!(!saved.contains(&format!("\"{key}\"")), "{key} isn't written at its default");
    }
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(facing(&s), (true, Some(500.0), true));
    // A locked chart takes no null maximum either: it gives the bars their own scale back.
    s.run("layout.update", &json!({"element": chart, "locked": true})).unwrap();
    assert!(s.run("layout.update", &json!({"element": chart, "max": null})).is_err());
    assert_eq!(facing(&s).1, Some(500.0));
    s.run("layout.update", &json!({"element": chart, "locked": false})).unwrap();
    s.run("layout.update", &json!({"element": chart, "max": "auto"})).unwrap();
    assert_eq!(facing(&s).1, None);
    // A bad one is refused, naming it, and nothing changes.
    let before = facing(&s);
    for (bad, key) in [
        (json!({"mirror": "maybe"}), "mirror"),
        (json!({"max": 0}), "max"),
        (json!({"max": -5}), "max"),
        (json!({"max": "big"}), "max"),
        (json!({"hideLabels": "x"}), "hideLabels"),
    ] {
        let mut p = bad.clone();
        p["element"] = json!(chart);
        p["x"] = json!(99);
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.contains(key), "{bad}: {err}");
        let mut add = bad.clone();
        add["kind"] = json!("chart");
        add["layer"] = json!("Places");
        assert!(s.run("layout.addElement", &add).unwrap_err().contains(key), "{bad}");
    }
    assert_eq!(facing(&s), before);
    assert!(s.project.layouts[0].element(chart).is_some_and(|e| e.x != 99.0));
    // Only a chart takes them.
    let rect =
        s.run("layout.addElement", &json!({"kind": "rectangle", "x": 1, "y": 1, "w": 5, "h": 5})).unwrap()["element"].as_u64().unwrap();
    for (key, value) in [("mirror", json!(true)), ("max", json!(10)), ("hideLabels", json!(true))] {
        let mut p = json!({"element": rect});
        p[key] = value.clone();
        assert!(s.run("layout.update", &p).unwrap_err().contains("only charts"), "{key}");
        let mut p = json!({"kind": "table", "layer": "Places"});
        p[key] = value;
        assert!(s.run("layout.addElement", &p).unwrap_err().contains("only charts"), "{key}");
    }
}

/// A line round a chart's bars (#2487 part 4b): set when the chart is added or updated, each key
/// not given keeping the outline's (or the one it is first given), a width past 5 points held to
/// it and said, kept when its layer changes, undone in one step, taken away by null or a width of
/// 0 (none written then), refused when bad (changing nothing) and for other kinds, and a null
/// refused on a locked chart like any change.
#[test]
fn layout_charts_draw_a_line_round_their_bars() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
    use rustgis_map::Rgba;
    use rustgis_map::layout::{ChartOutline, ElementKind};
    let mut s = new_session(sample::world_project());
    for name in ["Places", "Towns"] {
        let mut ds =
            Dataset::new(name, GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("people", FieldType::Double)]);
        ds.push(None, vec![Value::Text("P".into()), Value::Float(10.0)]);
        s.map_mut().add_dataset(ds);
    }
    s.run("layout.new", &json!({"name": "Charts"})).unwrap();
    let r = s.run("layout.addElement", &json!({"kind": "chart", "layer": "Places", "field": "people", "barOutline": {}})).unwrap();
    let chart = r["element"].as_u64().unwrap() as u32;
    let outline = |s: &Session| match s.project.layouts[0].element(chart).map(|e| &e.kind) {
        Some(ElementKind::Chart { bar_outline, .. }) => *bar_outline,
        _ => panic!("a chart"),
    };
    let dark = Rgba::rgb(0x22, 0x22, 0x22);
    assert_eq!(outline(&s), Some(ChartOutline { color: dark, width: 0.5 }), "first given in dark grey, half a point");
    // The keys not given keep the outline's.
    s.run("layout.update", &json!({"element": chart, "barOutline": {"color": "#C2185B"}})).unwrap();
    let pink = Rgba::rgb(0xC2, 0x18, 0x5B);
    assert_eq!(outline(&s), Some(ChartOutline { color: pink, width: 0.5 }));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "barOutline": {"width": 2}})).unwrap();
    assert_eq!(outline(&s), Some(ChartOutline { color: pink, width: 2.0 }));
    let said = s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    assert!(!said.iter().any(|t| t.contains("held to")), "a width within the limits is not held: {said:?}");
    // Past 5 points it is held to them, and said.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "barOutline": {"width": 9}})).unwrap();
    assert_eq!(outline(&s).map(|o| o.width), Some(5.0));
    let said = s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    assert!(said.iter().any(|t| t.contains("barOutline width 9 held to 5")), "{said:?}");
    // Given as text, as forms send numbers, the same.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "barOutline": {"width": "8"}})).unwrap();
    assert_eq!(outline(&s).map(|o| o.width), Some(5.0));
    let said = s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    assert!(said.iter().any(|t| t.contains("barOutline width 8 held to 5")), "{said:?}");
    // On a new layer the chart keeps it.
    s.run("layout.update", &json!({"element": chart, "layer": "Towns"})).unwrap();
    assert_eq!(outline(&s), Some(ChartOutline { color: pink, width: 5.0 }));
    // Null takes it away, in one step undone, and a width of 0 too; none written then.
    s.run("layout.update", &json!({"element": chart, "barOutline": null})).unwrap();
    assert_eq!(outline(&s), None);
    let saved = serde_json::to_string(&s.project.layouts[0].element(chart).unwrap().kind).unwrap();
    assert!(!saved.contains("\"bar_outline\""), "{saved}");
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(outline(&s), Some(ChartOutline { color: pink, width: 5.0 }));
    s.run("layout.update", &json!({"element": chart, "barOutline": {"width": 0}})).unwrap();
    assert_eq!(outline(&s), None);
    s.run("layout.update", &json!({"element": chart, "barOutline": {"color": "#000000", "width": 1}})).unwrap();
    // A locked chart takes no null either: it is a change.
    s.run("layout.update", &json!({"element": chart, "locked": true})).unwrap();
    assert!(s.run("layout.update", &json!({"element": chart, "barOutline": null})).is_err());
    assert!(outline(&s).is_some());
    s.run("layout.update", &json!({"element": chart, "locked": false})).unwrap();
    // A bad one is refused, naming it, and nothing changes.
    let before = outline(&s);
    for (bad, said) in [
        (json!(true), "barOutline is an object"),
        (json!("#000000"), "barOutline is an object"),
        (json!({"color": "dark"}), "color must be #RRGGBB"),
        (json!({"width": "thick"}), "width must be a number"),
    ] {
        let p = json!({"element": chart, "x": 99, "barOutline": bad});
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.contains(said), "{bad}: {err}");
        let add = json!({"kind": "chart", "layer": "Places", "barOutline": bad});
        assert!(s.run("layout.addElement", &add).is_err(), "{bad}");
    }
    assert_eq!(outline(&s), before);
    assert!(s.project.layouts[0].element(chart).is_some_and(|e| e.x != 99.0));
    // Only a chart takes it.
    let rect =
        s.run("layout.addElement", &json!({"kind": "rectangle", "x": 1, "y": 1, "w": 5, "h": 5})).unwrap()["element"].as_u64().unwrap();
    assert!(s.run("layout.update", &json!({"element": rect, "barOutline": {}})).unwrap_err().contains("only charts"));
    let p = json!({"kind": "table", "layer": "Places", "barOutline": {}});
    assert!(s.run("layout.addElement", &p).unwrap_err().contains("only charts"));
    // A null asks for none, which another kind has: taken as not given, as every chart key's
    // null is and as the help says, and nothing changes.
    let before = s.project.layouts[0].element(rect as u32).cloned();
    s.run("layout.update", &json!({"element": rect, "barOutline": null})).unwrap();
    assert_eq!(s.project.layouts[0].element(rect as u32).cloned(), before);
    s.run("layout.addElement", &json!({"kind": "rectangle", "barOutline": null})).unwrap();
}

/// A stack field with more values than the key has colours gathers the rest in its Other, and
/// the chart says how many (#2487 part 3b); one that fits says nothing.
#[test]
fn a_stacked_charts_key_says_the_values_it_gathers() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType};
    let mut s = new_session(sample::world_project());
    let mut ds = Dataset::new(
        "Shops",
        GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Integer), Field::new("n", FieldType::Double)],
    );
    for k in 0..10 {
        ds.push(
            Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))),
            vec![rustgis_data::Value::Text("A".into()), rustgis_data::Value::Int(k), rustgis_data::Value::Float(1.0)],
        );
    }
    s.map_mut().add_dataset(ds);
    s.run("layout.new", &json!({"name": "Charts"})).unwrap();
    let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "chart", "layer": "Shops", "field": "n", "group": "region", "stack": "kind"})).unwrap();
    let text = "the chart's key names 7 of the 10 values of kind on its bars: 3 are gathered in its grey Other";
    assert!(said(&s, mark).iter().any(|t| t == text), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "chart", "layer": "Shops", "field": "n", "group": "kind", "stack": "region"})).unwrap();
    assert!(!said(&s, mark).iter().any(|t| t.contains("key names")), "{:?}", said(&s, mark));
    assert!(!said(&s, mark).iter().any(|t| t.contains("drawn whole")), "a finite stack: {:?}", said(&s, mark));
    // A stretch adding up past a number's range, the bar's total within it: the bar is drawn
    // whole, and the chart says so.
    let mut ds = Dataset::new(
        "Big",
        GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Text), Field::new("n", FieldType::Double)],
    );
    for (k, n) in [("x", 1e308), ("y", -1e308), ("x", 1e308)] {
        ds.push(
            Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))),
            vec![rustgis_data::Value::Text("A".into()), rustgis_data::Value::Text(k.into()), rustgis_data::Value::Float(n)],
        );
    }
    s.map_mut().add_dataset(ds);
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "chart", "layer": "Big", "field": "n", "group": "region", "stack": "kind"})).unwrap();
    let text = "1 bar of the chart is drawn whole, not stacked: its stretches add up past the largest number";
    assert!(said(&s, mark).iter().any(|t| t == text), "{:?}", said(&s, mark));
}

/// A stacked chart in a box too short for its title and key says it draws as a placeholder, when
/// added and when resized or retitled; one with room says nothing. Its stack field deleted, the
/// chart draws its bars whole, and the next change to what it draws lets the stack go and says so
/// (#2487 part 3b).
#[test]
fn a_stacked_chart_says_when_its_key_or_its_stack_field_leaves_it() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType};
    use rustgis_map::layout::ElementKind;
    let mut s = new_session(sample::world_project());
    let mut ds = Dataset::new(
        "Shops",
        GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Text), Field::new("n", FieldType::Double)],
    );
    for (r, k) in [("A", "x"), ("A", "y"), ("B", "x")] {
        ds.push(
            Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))),
            vec![rustgis_data::Value::Text(r.into()), rustgis_data::Value::Text(k.into()), rustgis_data::Value::Float(1.0)],
        );
    }
    s.map_mut().add_dataset(ds);
    s.run("layout.new", &json!({"name": "Charts"})).unwrap();
    let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let crowded = "the chart's title and key leave its bars no room: it draws as a placeholder until its box is taller";
    let mark = s.notice_mark();
    let out = s
        .run("layout.addElement", &json!({"kind": "chart", "layer": "Shops", "field": "n", "group": "region", "stack": "kind", "h": 8}))
        .unwrap();
    let id = out["element"].as_u64().unwrap();
    assert!(said(&s, mark).iter().any(|t| t == crowded), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "h": 60})).unwrap();
    assert!(!said(&s, mark).iter().any(|t| t == crowded), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "h": 8})).unwrap();
    assert!(said(&s, mark).iter().any(|t| t == crowded), "resized: {:?}", said(&s, mark));
    // Turned to columns, labelled and valued, a box with room across has none: the look says so.
    s.run("layout.update", &json!({"element": id, "h": 16})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "orientation": "vertical", "values": true})).unwrap();
    assert!(said(&s, mark).iter().any(|t| t == crowded), "restyled: {:?}", said(&s, mark));
    s.run("layout.update", &json!({"element": id, "orientation": "horizontal", "values": false})).unwrap();
    // Without a title it has room again; an unstacked chart never says it.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "title": "", "h": 12})).unwrap();
    assert!(!said(&s, mark).iter().any(|t| t == crowded), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "chart", "layer": "Shops", "field": "n", "group": "region", "h": 8})).unwrap();
    assert!(!said(&s, mark).iter().any(|t| t == crowded), "{:?}", said(&s, mark));
    // Its stack field deleted: the bars are drawn whole until the chart is next told what to draw.
    s.run("layout.update", &json!({"element": id, "h": 60})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Shops", "field": "kind"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "bars": 5})).unwrap();
    assert!(said(&s, mark).iter().any(|t| t == "Shops has no field 'kind': the chart no longer stacks by it"), "{:?}", said(&s, mark));
    let stack = s.project.layouts[0].element(id as u32).map(|e| matches!(&e.kind, ElementKind::Chart { stack: None, .. }));
    assert_eq!(stack, Some(true));
}

/// Stacked by a second field (#2487 part 3b), each bar of a chart that groups and sums or counts
/// is split by that field's values, its stretches adding up to it. A stack the chart can't draw
/// is refused when given (ungrouped, by the group field itself, a mean), and let go with a warning
/// when a later change leaves it unable to; coloured by classes, a value of the key whose features
/// have several colours keeps its palette colour, which a warning counts. It is written only
/// when set, and Undo takes it back.
#[test]
fn layout_charts_stack_by_a_second_field() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType};
    use rustgis_map::layout::ElementKind;
    let mut s = new_session(sample::world_project());
    let mut ds = Dataset::new(
        "Places",
        GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Text), Field::new("people", FieldType::Double)],
    );
    for (region, kind, people) in [("N", "town", 10.0), ("N", "town", 2.0), ("S", "city", 4.0), ("E", "city", 7.0), ("E", "town", 1.0)] {
        ds.push(
            Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))),
            vec![rustgis_data::Value::Text(region.into()), rustgis_data::Value::Text(kind.into()), rustgis_data::Value::Float(people)],
        );
    }
    s.map_mut().add_dataset(ds);
    s.run("layout.new", &json!({"name": "Charts"})).unwrap();
    let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let chart_p = |extra: Value| {
        let mut p = json!({"kind": "chart", "layer": "Places", "field": "people", "group": "region"});
        if let (Some(p), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        p
    };
    let r = s.run("layout.addElement", &chart_p(json!({"stack": "kind"}))).unwrap();
    let chart = r["element"].as_u64().unwrap() as u32;
    let data = |s: &Session| {
        let layer = s.map().layers.iter().find(|l| l.name == "Places").unwrap();
        s.project.layouts[0].element(chart).unwrap().kind.chart_data_of(layer, &rustgis_data::query::Env::default()).unwrap()
    };
    let key = |s: &Session| data(s).key.into_iter().map(|k| k.0).collect::<Vec<_>>();
    // Towns 13, cities 11: N 12 all towns, E 8 a town and a city, S 4 a city.
    assert_eq!(key(&s), ["town", "city"]);
    assert_eq!(data(&s).stretches, vec![vec![12.0, 0.0], vec![1.0, 7.0], vec![0.0, 4.0]]);
    let stack_of = |s: &Session| match s.project.layouts[0].element(chart).map(|e| &e.kind) {
        Some(ElementKind::Chart { stack, .. }) => stack.clone(),
        _ => None,
    };

    // Refused when given where it can't be drawn, and for other kinds; nothing is added.
    let elements = s.project.layouts[0].elements.len();
    for (p, why) in [
        (json!({"kind": "chart", "layer": "Places", "field": "people", "stack": "kind"}), "doesn't group"),
        (chart_p(json!({"stack": "region"})), "groups by that field"),
        (chart_p(json!({"stack": "kind", "statistic": "mean"})), "wouldn't add up"),
        (chart_p(json!({"stack": "gone"})), "no field 'gone' to stack by"),
        (json!({"kind": "legend", "stack": "kind"}), "only charts take"),
    ] {
        let e = s.run("layout.addElement", &p).unwrap_err().to_string();
        assert!(e.contains(why), "{p}: {e}");
    }
    assert_eq!(s.project.layouts[0].elements.len(), elements);
    let e = s.run("layout.update", &json!({"element": chart, "stack": "region"})).unwrap_err().to_string();
    assert!(e.contains("groups by that field"), "{e}");

    // A change that leaves it unable to stack lets it go, and says so.
    for change in [json!({"statistic": "mean"}), json!({"group": ""})] {
        s.run("layout.update", &json!({"element": chart, "stack": "kind", "group": "region", "statistic": "sum"})).unwrap();
        let mark = s.notice_mark();
        let mut p = change.clone();
        p["element"] = json!(chart);
        s.run("layout.update", &p).unwrap();
        assert_eq!(stack_of(&s), None, "{change}");
        assert!(said(&s, mark).iter().any(|t| t.contains("no longer stacks by 'kind'")), "{change}: {:?}", said(&s, mark));
    }
    // Counting stacks too; Undo takes the stack back off.
    s.run("layout.update", &json!({"element": chart, "group": "region", "statistic": "count"})).unwrap();
    s.run("layout.update", &json!({"element": chart, "stack": "kind"})).unwrap();
    assert_eq!(data(&s).stretches, vec![vec![2.0, 0.0], vec![1.0, 1.0], vec![0.0, 1.0]]);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(stack_of(&s), None);
    s.run("layout.update", &json!({"element": chart, "stack": "kind", "statistic": "sum"})).unwrap();

    // Coloured by classes of the stack field, the key takes the classes' colours; by another
    // field, both kinds have several and keep the palette's, which is said.
    s.run("layer.symbology", &json!({"layer": "Places", "type": "unique", "field": "kind"})).unwrap();
    s.run("layout.update", &json!({"element": chart, "classes": true})).unwrap();
    let layer_colour = |s: &Session, row: usize| s.map().layers.iter().find(|l| l.name == "Places").unwrap().symbol(row).fill;
    assert_eq!(data(&s).key.iter().map(|k| k.1).collect::<Vec<_>>(), vec![layer_colour(&s, 0), layer_colour(&s, 2)]);
    assert_eq!(data(&s).key_kept, 0);
    s.run("layer.symbology", &json!({"layer": "Places", "type": "unique", "field": "region"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "classes": true})).unwrap();
    assert!(said(&s, mark).iter().any(|t| t.contains("2 values of the chart's key keep their palette colour")), "{:?}", said(&s, mark));

    // Written only when set: "" takes it away.
    let saved = |s: &Session| serde_json::to_string(&s.project.layouts[0].element(chart).unwrap().kind).unwrap();
    assert!(saved(&s).contains("\"stack\":\"kind\""), "{}", saved(&s));
    s.run("layout.update", &json!({"element": chart, "stack": ""})).unwrap();
    assert!(!saved(&s).contains("\"stack\""), "{}", saved(&s));
}

/// A chart coloured by its layer's classes (#2487 part 3): grouped by the field the layer's Unique
/// Values class by, each bar takes its class's colour, and follows the symbology when it
/// changes; grouped otherwise, a bar whose features are in several classes keeps the bar colour,
/// which a warning counts, on `layout.addElement` and on `layout.update` alike. `classes` is
/// written only when on, refused when not a yes or no, and only charts take it.
#[test]
fn layout_charts_take_their_layers_classes() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_map::layout::ElementKind;
    let mut s = new_session(sample::world_project());
    let mut ds = Dataset::new(
        "Places",
        GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Text), Field::new("people", FieldType::Double)],
    );
    for (region, kind, people) in [("N", "town", 10.0), ("N", "town", 2.0), ("S", "city", 4.0), ("E", "city", 7.0), ("E", "town", 1.0)] {
        ds.push(
            Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))),
            vec![Value::Text(region.into()), Value::Text(kind.into()), Value::Float(people)],
        );
    }
    s.map_mut().add_dataset(ds);
    s.run("layer.symbology", &json!({"layer": "Places", "type": "unique", "field": "region"})).unwrap();
    s.run("layout.new", &json!({"name": "Charts"})).unwrap();
    let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let mark = s.notice_mark();
    let r = s
        .run("layout.addElement", &json!({"kind": "chart", "layer": "Places", "field": "people", "group": "region", "classes": true}))
        .unwrap();
    let chart = r["element"].as_u64().unwrap() as u32;
    assert!(!said(&s, mark).iter().any(|t| t.contains("bar colour")), "{:?}", said(&s, mark));
    let data = |s: &Session| {
        let layer = s.map().layers.iter().find(|l| l.name == "Places").unwrap();
        s.project.layouts[0].element(chart).unwrap().kind.chart_data_of(layer, &rustgis_data::query::Env::default()).unwrap()
    };
    let class_colour = |s: &Session, region: &str| {
        let layer = s.map().layers.iter().find(|l| l.name == "Places").unwrap();
        let fi = layer.dataset.field_index("region").unwrap();
        let row = (0..layer.dataset.features.len()).find(|r| layer.dataset.value(*r, fi).to_string() == region).unwrap();
        layer.symbol(row).fill
    };
    // N (12), E (8), S (4): each in its class's colour.
    let d = data(&s);
    assert_eq!(d.bars.iter().map(|b| b.1.as_str()).collect::<Vec<_>>(), ["N", "E", "S"]);
    let expected = ["N", "E", "S"].map(|r| Some(class_colour(&s, r)));
    assert!(expected[0] != expected[1] && expected[1] != expected[2], "{expected:?}");
    assert_eq!(d.colors, expected);
    assert_eq!(d.mixed, 0);
    // The layer drawn in a single symbol, every bar is in its colour.
    s.run("layer.symbology", &json!({"layer": "Places", "type": "single"})).unwrap();
    let single = Some(class_colour(&s, "N"));
    assert_eq!(data(&s).colors, vec![single; 3]);
    s.run("layer.symbology", &json!({"layer": "Places", "type": "unique", "field": "region"})).unwrap();
    // Grouped by kind, both kinds have features in several regions: both keep the bar colour.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "group": "kind"})).unwrap();
    assert_eq!(data(&s).colors, vec![None, None]);
    assert!(said(&s, mark).iter().any(|t| t.contains("2 bars keep the chart's bar colour")), "{:?}", said(&s, mark));
    // Turned on by an update alone, it says so too; turned off, it holds no colours and isn't written.
    s.run("layout.update", &json!({"element": chart, "classes": false})).unwrap();
    assert!(data(&s).colors.is_empty());
    let saved = serde_json::to_string(&s.project.layouts[0].element(chart).unwrap().kind).unwrap();
    assert!(!saved.contains("\"classes\""), "{saved}");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "classes": true})).unwrap();
    assert!(said(&s, mark).iter().any(|t| t.contains("keep the chart's bar colour")), "{:?}", said(&s, mark));
    assert!(matches!(s.project.layouts[0].element(chart).map(|e| &e.kind), Some(ElementKind::Chart { classes: true, .. })));
    // Added that way, it says so as it is added.
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "chart", "layer": "Places", "field": "people", "group": "kind", "classes": true})).unwrap();
    assert!(said(&s, mark).iter().any(|t| t.contains("2 bars keep the chart's bar colour")), "{:?}", said(&s, mark));
    // A colour that changes at the frame's own scale: the notice reads it at the scale the page
    // draws at (a little under the stored one), so East's city and town differ, as drawn.
    let Some(ElementKind::Chart { frame, .. }) = s.project.layouts[0].element(chart).map(|e| &e.kind) else { panic!("no chart") };
    let frame = *frame;
    let Some(ElementKind::MapFrame { scale: stored, .. }) = s.project.layouts[0].element(frame).map(|e| &e.kind) else {
        panic!("no frame")
    };
    let stored = *stored;
    s.map_mut().layers.iter_mut().find(|l| l.name == "Places").unwrap().symbol_by.fill =
        Some(format!("CASE WHEN @map_scale < {stored} AND kind = 'city' THEN '#ff0000' ELSE '#0000ff' END"));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "group": "region"})).unwrap();
    let (m, env) = rustgis_render::layout::frame_page_env(&s.project.layouts[0], &s.project.maps, frame).unwrap().unwrap();
    assert!(env.map_scale.is_some_and(|drawn| drawn < stored), "{env:?} {stored}");
    let places = m.layers.iter().find(|l| l.name == "Places").unwrap();
    assert_eq!(s.project.layouts[0].element(chart).unwrap().kind.chart_data_of(places, &env).unwrap().mixed, 1);
    assert!(
        said(&s, mark).iter().any(|t| t.contains("1 bar keeps the chart's bar colour: its features have several colours")),
        "{:?}",
        said(&s, mark)
    );
    s.map_mut().layers.iter_mut().find(|l| l.name == "Places").unwrap().symbol_by.fill = None;
    // Points drawn with nothing show no colour: every bar keeps the bar colour, and it says so.
    let l = s.map_mut().layers.iter_mut().find(|l| l.name == "Places").unwrap();
    let mut sym = l.renderer.base_symbol();
    sym.size = 0.0;
    l.renderer = rustgis_map::Renderer::Single(sym);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": chart, "group": "region"})).unwrap();
    assert_eq!(data(&s).colors, vec![None; 3]);
    let said = said(&s, mark);
    assert!(said.iter().any(|t| t.contains("3 bars keep the chart's bar colour: their features show no colour")), "{said:?}");
    assert!(!said.iter().any(|t| t.contains("several colours")), "{said:?}");
    // Not a yes or no: refused, naming it; only charts take it.
    let err = s.run("layout.update", &json!({"element": chart, "classes": "maybe"})).unwrap_err();
    assert!(err.contains("classes"), "{err}");
    let rect =
        s.run("layout.addElement", &json!({"kind": "rectangle", "x": 1, "y": 1, "w": 5, "h": 5})).unwrap()["element"].as_u64().unwrap();
    assert!(s.run("layout.update", &json!({"element": rect, "classes": true})).unwrap_err().contains("only charts"));
    assert!(s.run("layout.addElement", &json!({"kind": "table", "layer": "Places", "classes": true})).unwrap_err().contains("only charts"));
}

/// Text elements take a font family (#517): sans by default and not written then, serif when
/// added or later, kept through a save, sans again on request; a bad value is an error that
/// changes nothing. Where no serif is installed the text is drawn in the sans, and the command
/// says so.
#[test]
fn text_elements_take_a_font_family() {
    use rustgis_map::layout::{ElementKind, FontFamily};
    let mut s = new_session(sample::world_project());
    s.run("layout.new", &json!({"name": "Type"})).unwrap();
    let font = |s: &Session, id: u32| match s.project.layouts[0].element(id).map(|e| &e.kind) {
        Some(ElementKind::Text { font, .. }) => *font,
        _ => panic!("a text element"),
    };
    let plain = s.run("layout.addElement", &json!({"kind": "text", "text": "Brasil"})).unwrap()["element"].as_u64().unwrap() as u32;
    assert_eq!(font(&s, plain), FontFamily::Sans);
    assert!(!serde_json::to_string(&s.project.layouts[0]).unwrap().contains("font"), "the sans isn't written");
    let r = s.run("layout.addElement", &json!({"kind": "dynamicText", "font": "Serif"})).unwrap();
    let title = r["element"].as_u64().unwrap() as u32;
    assert_eq!(font(&s, title), FontFamily::Serif);
    // Said only where the text can't be drawn as asked.
    let installed = rustgis_render::fonts::serif_available();
    assert_eq!(r.get("warning").is_some(), !installed, "{r}");
    let r = s.run("layout.update", &json!({"element": plain, "font": "serif"})).unwrap();
    assert_eq!(font(&s, plain), FontFamily::Serif);
    assert_eq!(r.get("warning").is_some(), !installed, "{r}");
    // Another change leaves the family, and says nothing of it.
    let r = s.run("layout.update", &json!({"element": plain, "italic": true})).unwrap();
    assert_eq!((font(&s, plain), r.get("warning")), (FontFamily::Serif, None));
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert!(back.element(plain).is_some_and(|e| matches!(&e.kind, ElementKind::Text { font: FontFamily::Serif, .. })));
    s.run("layout.update", &json!({"element": plain, "font": "sans-serif"})).unwrap();
    assert_eq!(font(&s, plain), FontFamily::Sans);
    // Saved as the other layout enums are; the command's lowercase names read too (a layout
    // written by hand).
    assert!(serde_json::to_string(&s.project.layouts[0]).unwrap().contains(r#""font":"Serif""#));
    for (name, f) in [("\"serif\"", FontFamily::Serif), ("\"Serif\"", FontFamily::Serif), ("\"sans\"", FontFamily::Sans)] {
        assert_eq!(serde_json::from_str::<FontFamily>(name).unwrap(), f);
    }
    for bad in [json!("  "), json!(2), json!(["serif"])] {
        let err = s.run("layout.update", &json!({"element": title, "font": bad})).unwrap_err();
        assert!(err.contains("font"), "{err}");
        assert!(s.run("layout.addElement", &json!({"kind": "text", "font": bad})).is_err());
    }
    assert_eq!(font(&s, title), FontFamily::Serif);
    // Only a text, a north arrow or a scale bar takes a family: another element refuses it rather
    // than ignore it.
    let shape = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].clone();
    let err = s.run("layout.update", &json!({"element": shape, "font": "serif"})).unwrap_err();
    assert!(err.contains("only text elements"), "{err}");
    assert!(s.run("layout.addElement", &json!({"kind": "rectangle", "font": "serif"})).unwrap_err().contains("only text elements"));
    // The page draws either way.
    assert!(s.run("layout.update", &json!({"element": title, "text": "Mapa do Brasil", "bold": true, "italic": true})).is_ok());
    assert!(!rustgis_engine::cmd::layout::layout_bytes(&mut s, 0, false, 72.0, false).unwrap().is_empty());
}

/// A text element takes any installed font family by name (#762), kept by name with a generic
/// fallback: drawn in the family where it is installed, else in the fallback, and said so. The
/// name is written only when set; sans or serif clears it; a fallback goes with a name only.
#[test]
fn text_elements_take_an_installed_font_family_by_name() {
    use rustgis_map::layout::{ElementKind, FontFamily};
    let mut s = new_session(sample::world_project());
    s.run("layout.new", &json!({"name": "Type"})).unwrap();
    let font = |s: &Session, id: u32| match s.project.layouts[0].element(id).map(|e| &e.kind) {
        Some(ElementKind::Text { font, font_name, .. }) => (*font, font_name.clone()),
        _ => panic!("a text element"),
    };
    // A family this computer hasn't: kept as given, drawn in its fallback (the sans unless asked),
    // and said.
    let r = s.run("layout.addElement", &json!({"kind": "text", "text": "Brasil", "font": " No Such Family 762 "})).unwrap();
    let id = r["element"].as_u64().unwrap() as u32;
    assert_eq!(font(&s, id), (FontFamily::Sans, Some("No Such Family 762".to_string())));
    assert!(
        r["warning"].as_str().is_some_and(|w| w.starts_with("No Such Family 762 is not installed") && w.ends_with("sans-serif")),
        "{r}"
    );
    let r = s.run("layout.update", &json!({"element": id, "fallback": "serif"})).unwrap();
    assert_eq!(font(&s, id), (FontFamily::Serif, Some("No Such Family 762".to_string())));
    let drawn = if rustgis_render::fonts::serif_available() { "drawn in the serif" } else { "drawn in the sans-serif" };
    assert!(r["warning"].as_str().is_some_and(|w| w.ends_with(drawn)), "{r}");
    // A family not installed whose name says it is a serif falls back to the serif.
    let other =
        s.run("layout.addElement", &json!({"kind": "text", "font": "No Such Serif 762"})).unwrap()["element"].as_u64().unwrap() as u32;
    assert_eq!(font(&s, other).0, FontFamily::Serif);
    s.run("layout.update", &json!({"element": other, "font": "sans"})).unwrap();
    // Named again, it keeps that fallback; another change says nothing of it.
    s.run("layout.update", &json!({"element": id, "font": "No Such Family 762"})).unwrap();
    assert_eq!(font(&s, id).0, FontFamily::Serif);
    assert_eq!(s.run("layout.update", &json!({"element": id, "bold": true})).unwrap(), Value::Null);
    // Kept through a save, as a name; a layout saved before has none.
    let saved = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(saved.contains(r#""font_name":"No Such Family 762""#) && saved.contains(r#""font":"Serif""#), "{saved}");
    let back: rustgis_map::layout::Layout = serde_json::from_str(&saved).unwrap();
    assert!(back.element(id).is_some_and(|e| matches!(&e.kind, ElementKind::Text { font_name: Some(n), .. } if n == "No Such Family 762")));
    let old = saved.replace(r#","font_name":"No Such Family 762""#, "");
    let back: rustgis_map::layout::Layout = serde_json::from_str(&old).unwrap();
    assert!(back.element(id).is_some_and(|e| matches!(&e.kind, ElementKind::Text { font_name: None, .. })));
    // The page draws in the fallback, and the SVG names the family first.
    assert!(!rustgis_engine::cmd::layout::layout_bytes(&mut s, 0, false, 72.0, false).unwrap().is_empty());
    let svg = rustgis_render::svg::layout_svg(&s.project.layouts[0], &mut s.project.maps, 72.0, &Default::default()).unwrap().0;
    assert!(svg.contains(r#"font-family="&apos;No Such Family 762&apos;, serif""#), "{svg}");
    // A name's own quote and backslash are escaped for CSS, not dropped.
    s.run("layout.update", &json!({"element": id, "font": r"O'Brien\Sans", "fallback": "sans"})).unwrap();
    let svg = rustgis_render::svg::layout_svg(&s.project.layouts[0], &mut s.project.maps, 72.0, &Default::default()).unwrap().0;
    assert!(svg.contains(r#"font-family="&apos;O\&apos;Brien\\Sans&apos;, sans-serif""#), "{svg}");
    // A generic name with control characters around it is still the generic family.
    s.run("layout.update", &json!({"element": id, "font": "serif\u{0}"})).unwrap();
    assert_eq!(font(&s, id), (FontFamily::Serif, None));
    // A generic family clears the name; a fallback then has nothing to fall back from.
    s.run("layout.update", &json!({"element": id, "font": "sans"})).unwrap();
    assert_eq!(font(&s, id), (FontFamily::Sans, None));
    assert!(!serde_json::to_string(&s.project.layouts[0]).unwrap().contains("font"), "nothing written for the sans");
    for bad in [json!({"fallback": "serif"}), json!({"font": "serif", "fallback": "sans"}), json!({"font": "Arial", "fallback": "mono"})] {
        let mut p = bad.clone();
        p["element"] = json!(id);
        assert!(s.run("layout.update", &p).is_err(), "{bad}");
    }
    assert_eq!(font(&s, id), (FontFamily::Sans, None), "a refused call changes nothing");
    let shape = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].clone();
    assert!(s.run("layout.update", &json!({"element": shape, "fallback": "serif"})).unwrap_err().contains("only text elements"));
    // An installed family, where this computer has a small one (its file read whatever the
    // session's budget): kept as the font names it, its fallback its own class, and nothing said.
    let small = |f: &&rustgis_render::families::Family| {
        f.listed && f.faces.iter().all(|face| std::fs::metadata(&face.path).is_ok_and(|m| m.len() < 4 << 20))
    };
    if let Some(f) = rustgis_render::families::installed().iter().find(small) {
        let r = s.run("layout.update", &json!({"element": id, "font": f.name.to_uppercase()})).unwrap();
        let class = if f.serif { FontFamily::Serif } else { FontFamily::Sans };
        assert_eq!(font(&s, id), (class, Some(f.name.clone())));
        assert_eq!(r, Value::Null, "an installed family draws as asked");
        assert!(!rustgis_engine::cmd::layout::layout_bytes(&mut s, 0, false, 72.0, false).unwrap().is_empty());
    }
}

/// Each undo step remembers who made it, through undo and redo: the user (no actor) or the
/// agent the MCP relay named.
#[test]
fn undo_steps_remember_who_made_them() {
    let mut s = world();
    assert_eq!(s.undo_actor(), None);
    s.run("layer.rename", &json!({"layer": "Rivers", "name": "Streams"})).unwrap();
    assert_eq!(s.undo_actor(), Some(None));
    s.actor = Some("agent 1".into());
    s.run("layer.rename", &json!({"layer": "Lakes", "name": "Ponds"})).unwrap();
    s.actor = None;
    assert_eq!(s.undo_actor(), Some(Some("agent 1")));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!((s.undo_actor(), s.redo_actor()), (Some(None), Some(Some("agent 1"))));
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!((s.undo_actor(), s.redo_actor()), (Some(Some("agent 1")), None));
}

/// A legend can leave layers out though the map draws them: set when added or later, checked
/// against its frame's map, kept through a save (not written when empty), and following a
/// renamed layer.
#[test]
fn legends_leave_layers_out() {
    use rustgis_map::layout::ElementKind;
    let mut s = new_session(sample::world_project());
    s.run("layout.new", &json!({"name": "Legends"})).unwrap();
    let left_out = |s: &Session, id: u32| match s.project.layouts[0].element(id).map(|e| &e.kind) {
        Some(ElementKind::Legend { exclude, .. }) => exclude.clone(),
        _ => panic!("a legend"),
    };
    let plain = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap() as u32;
    assert!(left_out(&s, plain).is_empty());
    let saved = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(!saved.contains("exclude"), "an empty list isn't written");
    // Names as the map spells them, once each.
    let lakes = s.run("layout.addElement", &json!({"kind": "legend", "exclude": ["lakes", "LAKES", "Rivers"]})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    assert_eq!(left_out(&s, lakes), ["Lakes", "Rivers"]);
    s.run("layout.update", &json!({"element": lakes, "exclude": ["Rivers"]})).unwrap();
    assert_eq!(left_out(&s, lakes), ["Rivers"]);
    // A layer the map hasn't, or not a list of names, is an error that changes nothing; so is
    // `exclude` on another kind of element.
    for bad in [json!(["Atlantis"]), json!("Rivers"), json!([3]), json!([null]), json!([""]), json!([{"x": 1}]), json!(["Rivers", 7])] {
        assert!(s.run("layout.update", &json!({"element": lakes, "exclude": bad})).is_err(), "{bad}");
        assert!(s.run("layout.addElement", &json!({"kind": "legend", "exclude": bad})).is_err(), "{bad}");
    }
    assert_eq!(left_out(&s, lakes), ["Rivers"]);
    let title = s.project.layouts[0].elements.iter().find(|e| e.name == "Title").unwrap().id;
    assert!(s.run("layout.update", &json!({"element": title, "exclude": ["Rivers"]})).unwrap_err().contains("only legends"));
    assert!(s.run("layout.addElement", &json!({"kind": "northArrow", "exclude": ["Rivers"]})).unwrap_err().contains("only legends"));
    // Renaming the layer keeps it left out.
    s.run("layer.rename", &json!({"layer": "Rivers", "name": "Rios"})).unwrap();
    assert_eq!(left_out(&s, lakes), ["Rios"]);
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert!(back.element(lakes).is_some_and(|e| matches!(&e.kind, ElementKind::Legend { exclude, .. } if exclude == &["Rios"])));
    // Names may repeat. Renaming Lakes onto a name already left out keeps it once; with two
    // layers named Rios, removing one keeps the name left out for the other.
    s.run("layout.update", &json!({"element": lakes, "exclude": ["Rios", "Lakes"]})).unwrap();
    s.run("layer.rename", &json!({"layer": "Lakes", "name": "Rios"})).unwrap();
    assert_eq!(left_out(&s, lakes), ["Rios"], "once each");
    assert_eq!(s.map().layers.iter().filter(|l| l.name == "Rios").count(), 2);
    let first = s.map().layers.iter().find(|l| l.name == "Rios").unwrap().id;
    s.run("layer.remove", &json!({"layer": first})).unwrap();
    assert_eq!(left_out(&s, lakes), ["Rios"], "the other Rios is still left out");
    // Deleting the layer drops it from the list, so a later layer of that name is listed.
    s.run("layer.remove", &json!({"layer": "Rios"})).unwrap();
    assert!(left_out(&s, lakes).is_empty());
    // An empty list lists every layer again.
    s.run("layout.update", &json!({"element": lakes, "exclude": ["Countries"]})).unwrap();
    s.run("layout.update", &json!({"element": lakes, "exclude": []})).unwrap();
    assert!(left_out(&s, lakes).is_empty());
    // Removing a group with its layers drops them too.
    s.run("layout.update", &json!({"element": lakes, "exclude": ["Cities", "Countries"]})).unwrap();
    s.run("group.add", &json!({"name": "Places", "layers": ["Cities"]})).unwrap();
    s.run("group.remove", &json!({"group": "Places"})).unwrap();
    assert_eq!(left_out(&s, lakes), ["Countries"]);
    // A list past the cap is refused rather than cut short.
    let many = vec!["Countries"; rustgis_map::layout::MAX_LEGEND_EXCLUDED + 1];
    assert!(s.run("layout.update", &json!({"element": lakes, "exclude": many})).unwrap_err().contains("at most"));
    assert_eq!(left_out(&s, lakes), ["Countries"]);
    // A frame naming its map in another case (as an imported layout may) still takes a list and
    // follows renames, as the renderer finds the map.
    let lower = s.map().name.to_lowercase();
    assert_ne!(lower, s.map().name);
    for e in &mut s.project.layouts[0].elements {
        if let ElementKind::MapFrame { map, .. } = &mut e.kind {
            map.clone_from(&lower);
        }
    }
    s.run("layout.update", &json!({"element": lakes, "exclude": ["countries"]})).unwrap();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    assert_eq!(left_out(&s, lakes), ["Nations"]);
    // Renamed onto the name of a layer the legend lists, a layer left out is listed with it.
    s.run("layer.addSample", &json!({"name": "lakes"})).unwrap();
    s.run("layout.update", &json!({"element": lakes, "exclude": ["Lakes"]})).unwrap();
    s.run("layer.rename", &json!({"layer": "Nations", "name": "Countries"})).unwrap();
    s.run("layer.rename", &json!({"layer": "Lakes", "name": "Countries"})).unwrap();
    assert!(left_out(&s, lakes).is_empty(), "the other Countries isn't taken out");
    // A WMS or WMTS layer is left out by name too, and the name follows it: renamed, removed.
    let wms = json!({"url": "https://maps.example.org/wms/{bbox-epsg-3857}", "name": "Soils", "overlay": true, "legend": "https://maps.example.org/legend.png"});
    s.run("map.addTiles", &wms).unwrap();
    s.run("layout.update", &json!({"element": lakes, "exclude": ["soils"]})).unwrap();
    assert_eq!(left_out(&s, lakes), ["Soils"]);
    s.run("map.setTiles", &json!({"name": "Soils", "rename": "Soil map", "move": "bottom"})).unwrap();
    assert_eq!(left_out(&s, lakes), ["Soil map"]);
    s.run("map.removeTiles", &json!({"name": "Soil map"})).unwrap();
    assert!(left_out(&s, lakes).is_empty());
}

/// A legend given labels says when they don't fit its box, added or changed, in one column too
/// (#1654); labels that fit say nothing.
#[test]
fn a_legends_labels_say_when_they_dont_fit() {
    let mut s = new_session(sample::world_project());
    s.run("layout.new", &json!({"name": "Rótulos"})).unwrap();
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" | ");
    let cut = "the ends of long labels run past it";
    let box_ = json!({"kind": "legend", "x": 10, "y": 10, "w": 150, "h": 180});
    let with = |labels: Value| {
        let mut p = box_.clone();
        p["labels"] = labels;
        p
    };
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &with(json!({"Rivers": "Rios"}))).unwrap()["element"].as_u64().unwrap();
    assert_eq!(said(&s, mark), "");
    let long = "Rios principais da América do Sul ".repeat(5);
    let mark = s.notice_mark();
    s.run("layout.addElement", &with(json!({"Rivers": long}))).unwrap();
    assert!(said(&s, mark).contains(cut), "{}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "labels": {"Rivers": long}})).unwrap();
    assert!(said(&s, mark).contains(cut), "{}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "labels": {"Rivers": null}})).unwrap();
    assert_eq!(said(&s, mark), "");
}

#[test]
fn zoom_level_matches_the_map_link() {
    let mut s = new_session(Project::default());
    s.run("map.goToLink", &json!({"url": "#7.5/48/10"})).unwrap();
    let z = s.zoom().unwrap();
    assert!((z - 7.5).abs() < 0.01, "{z}");
}

/// The PostGIS editing commands need a connection first, and a connection that isn't there fails
/// as an error that never shows its password, leaving the session unconnected.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn postgis_tab_needs_a_connection() {
    let mut s = new_session(Project::default());
    assert_eq!(s.run("pg.status", &json!({})).unwrap()["connected"], false);
    for (id, p) in [("pg.tables", json!({})), ("pg.addLayer", json!({"table": "roads"})), ("pg.disconnect", json!({}))] {
        let e = s.run(id, &p).unwrap_err();
        assert!(e.contains("connect to a PostGIS database first"), "{id}: {e}");
    }
    let before = s.map().layers.len();
    let e =
        s.run("pg.connect", &json!({"host": "127.0.0.1", "port": 1, "database": "gis", "user": "me", "password": "s3cret"})).unwrap_err();
    assert!(e.starts_with("gis: ") && !e.contains("s3cret"), "{e}");
    let e = s.run("pg.connect", &json!({"connection": "postgresql://me:s3cret@127.0.0.1:1/gis"})).unwrap_err();
    assert!(!e.contains("s3cret"), "{e}");
    assert!(s.postgis.is_none());
    assert_eq!(s.map().layers.len(), before);
}

/// A live PostGIS database through the PostGIS editing commands: `RUSTGIS_TEST_POSTGIS` names one
/// (as for `postgis_live_end_to_end`) with a table that has an integer primary key.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS table with an integer primary key in RUSTGIS_TEST_POSTGIS"]
fn postgis_tab_live() {
    let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
    let mut s = new_session(Project::default());
    let dsn = dsn.trim_start_matches("postgres:").to_string();
    let r = s.run("pg.connect", &json!({"connection": dsn})).unwrap();
    assert_eq!(r["connected"], true);
    assert_eq!(s.run("pg.status", &json!({})).unwrap()["connected"], true);
    let listed = s.run("pg.tables", &json!({})).unwrap();
    let names: Vec<String> = listed["tables"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).map(str::to_string).collect();
    assert!(!names.is_empty());
    // The first table with an integer key loads whole, every row with its version.
    let r = names.iter().find_map(|n| s.run("pg.addLayer", &json!({"table": n, "limit": 500})).ok()).expect("a table with an integer key");
    let id = r["layers"][0].as_u64().unwrap() as u32;
    let l = s.map().layer(id).unwrap();
    assert!(!l.is_streamed() && !l.dataset.features.is_empty());
    let pg = l.postgis.as_ref().unwrap();
    assert_eq!(pg.versions.len(), l.dataset.features.len());
    assert!(l.dataset.features.iter().all(|f| pg.versions.get(f.id).is_some()));
    // Saved with the project (never with a password), and read back.
    let text = serde_json::to_string(l).unwrap();
    assert!(text.contains("\"versions\"") && !text.contains("password"), "{}", &text[..text.len().min(400)]);
    // A condition no row meets loads nothing, and a bad one is the server's error.
    let table = l.postgis.as_ref().unwrap().origin.table.clone();
    assert!(s.run("pg.addLayer", &json!({"table": table, "where": "1 = 1; DROP TABLE x"})).unwrap_err().contains("without ';'"));
    assert!(s.run("pg.addLayer", &json!({"table": table, "where": "no_such_column > 1"})).is_err());
    s.run("pg.disconnect", &json!({})).unwrap();
    assert!(s.postgis.is_none());
}

/// Dates in a live PostGIS table: `date`, `timestamp` and `timestamptz` read as dates whatever the
/// database's own `DateStyle` and `TimeZone`, what RustGIS can't hold (`infinity`, a year BC) is
/// read as empty and said, and saving says which offsets its columns don't keep.
/// `RUSTGIS_TEST_POSTGIS` names a database where the test may make and drop a table.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_dates_live() {
    use rustgis_data::{FieldType, Value as V};
    /// Drops the table, however the test ends.
    struct Cleanup(String, String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Ok(mut c) = postgres::Client::connect(&self.0, postgres::NoTls) {
                let _ = c.batch_execute(&format!("DROP TABLE IF EXISTS public.{}", self.1));
            }
        }
    }
    let Ok(url) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
    // Settings that would give other text, on every connection the test and RustGIS make:
    // RustGIS's own session doesn't follow them.
    let url = if url.contains("://") {
        let sep = if url.contains('?') { '&' } else { '?' };
        format!("{url}{sep}options=-c%20DateStyle%3DSQL%2CDMY%20-c%20TimeZone%3DAmerica%2FChicago")
    } else {
        format!("{} options='-c DateStyle=SQL,DMY -c TimeZone=America/Chicago'", url.trim_start_matches("postgres:"))
    };
    let mut db = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    let style: String = db.query_one("SHOW DateStyle", &[]).unwrap().get(0);
    assert_eq!(style, "SQL, DMY");
    let table = format!("rustgis_dates_test_{}", std::process::id());
    let _cleanup = Cleanup(url.clone(), table.clone());
    db.batch_execute(&format!(
        "CREATE TABLE public.{table} (id int PRIMARY KEY, d date, ts timestamp, tz timestamptz, geom geometry(Point, 4326));
         INSERT INTO public.{table} VALUES
           (1, '2026-03-05', '2026-03-05 14:30:00.25', '2026-03-05 14:30:00+02', ST_SetSRID(ST_MakePoint(1, 1), 4326)),
           (2, 'infinity', '0044-03-15 12:00:00 BC', NULL, ST_SetSRID(ST_MakePoint(2, 2), 4326));"
    ))
    .unwrap();

    let mut s = new_session(Project::default());
    s.run("pg.connect", &json!({"connection": url})).unwrap();
    let mark = s.notice_mark();
    let r = s.run("pg.addLayer", &json!({"table": format!("public.{table}"), "name": "D"})).unwrap();
    let id = r["layers"][0].as_u64().unwrap() as u32;
    let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(notices.iter().any(|n| n == "D: 2 values aren't dates and were read as empty, in 'd', 'ts'"), "{notices:?}");
    let l = s.map().layer(id).unwrap();
    let types: Vec<FieldType> = l.dataset.fields.iter().map(|f| f.ty).collect();
    assert_eq!(types, [FieldType::Integer, FieldType::Date, FieldType::DateTime, FieldType::DateTime]);
    let row_of = |s: &Session, key: u64| s.map().layer(id).unwrap().dataset.features.iter().position(|f| f.id == key).unwrap();
    let text = |s: &Session, row: usize, k: usize| s.map().layer(id).unwrap().dataset.value(row, k).to_string();
    let (one, two) = (row_of(&s, 1), row_of(&s, 2));
    assert_eq!([text(&s, one, 1), text(&s, one, 2), text(&s, one, 3)], ["2026-03-05", "2026-03-05T14:30:00.250", "2026-03-05T12:30:00Z"]);
    assert!((1..4).all(|k| s.map().layer(id).unwrap().dataset.value(two, k) == V::Null));
    // Read live (as a layer drawn from the table), the same, with the same count.
    {
        use rustgis_data::source::{FeatureSource, Request, postgis};
        let conn = postgis::connect(&url, false).unwrap();
        let t = postgis::find_table(&conn, &format!("public.{table}")).unwrap();
        let src = postgis::PostgisSource::open(conn, t, None, None).unwrap();
        let b = src.read(&Request { extent: None, limit: 100, own: None }).unwrap();
        let note = rustgis_data::source::unread_dates_note(&src.info().fields, &b.unread_dates);
        assert_eq!(note.as_ref().map(rustgis_data::loss::Note::as_str), Some("2 values aren't dates and were read as empty, in 'd', 'ts'"));
        let f = b.features.iter().find(|f| f.id == 1).unwrap();
        assert_eq!(f.attrs.get(3).map(ToString::to_string).as_deref(), Some("2026-03-05T12:30:00Z"));
    }

    // Edited and saved: the timestamptz keeps the instant in UTC, the timestamp the clock time,
    // each said; the row not edited keeps its `infinity`.
    s.map_mut().editing.settings.enabled = true;
    for (field, value) in [("d", "2027-01-02"), ("ts", "2026-03-06T09:00:00+05:00"), ("tz", "2026-03-06T09:00:00+05:00")] {
        s.run("edit.setValue", &json!({"layer": "D", "row": one, "field": field, "value": value})).unwrap();
    }
    let mark = s.notice_mark();
    assert_eq!(s.run("pg.saveEdits", &json!({"layer": "D"})).unwrap()["updated"], 1);
    let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    for note in [
        format!("D: {table}: 1 date-time was saved in UTC, without its offset (a timestamptz column holds only the moment), in 'tz'"),
        format!(
            "D: {table}: 1 date-time was saved at the clock time shown, without its offset (a timestamp column has no time zone), in 'ts'"
        ),
    ] {
        assert!(notices.contains(&note), "{notices:?}");
    }
    db.batch_execute("SET DateStyle = 'ISO, YMD'; SET TimeZone = 'UTC'").unwrap();
    let row = db.query_one(format!("SELECT d::text, ts::text, tz::text FROM public.{table} WHERE id = 1").as_str(), &[]).unwrap();
    assert_eq!(
        (row.get::<_, String>(0), row.get::<_, String>(1), row.get::<_, String>(2)),
        ("2027-01-02".into(), "2026-03-06 09:00:00".into(), "2026-03-06 04:00:00+00".into())
    );
    let row = db.query_one(format!("SELECT d::text, ts::text FROM public.{table} WHERE id = 2").as_str(), &[]).unwrap();
    assert_eq!((row.get::<_, String>(0), row.get::<_, String>(1)), ("infinity".into(), "0044-03-15 12:00:00 BC".into()));
    // A clean read says nothing of dates.
    db.batch_execute(&format!("DELETE FROM public.{table} WHERE id = 2")).unwrap();
    let mark = s.notice_mark();
    s.run("pg.discardEdits", &json!({"layer": "D"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("aren't dates") && !n.text.contains("isn't a date")));
}

#[test]
fn raster_clip_polygon_selection_semantics_and_partial_failure() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_geom::Coord;

    let mut s = world();

    // 10x10 raster: origin (0.0, 10.0), cell size (1.0, -1.0)
    let (w, h) = (10u32, 10u32);
    let mut data = Vec::with_capacity((w * h) as usize);
    for row in 0..h {
        for col in 0..w {
            data.push((col * 10 + row) as f32);
        }
    }
    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
    let raster = Raster::new("dem", w, h, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let raster_layer = rustgis_map::RasterLayer::from_path(raster, "dem.tif");
    s.map_mut().add_raster("dem", raster_layer);

    let sq = |x0: f64, y0: f64, x1: f64, y1: f64| {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x0, y0),
            Coord::new(x1, y0),
            Coord::new(x1, y1),
            Coord::new(x0, y1),
            Coord::new(x0, y0),
        ]]])
    };

    let mut poly_ds = Dataset::new("clip_zones", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    // Feature 0: [1.0, 7.0] to [3.0, 9.0]
    poly_ds.push(Some(sq(1.0, 7.0, 3.0, 9.0)), vec![Value::Text("Z1".into())]);
    // Feature 1: [2.0, 6.0] to [4.0, 8.0] (overlaps with Z1)
    poly_ds.push(Some(sq(2.0, 6.0, 4.0, 8.0)), vec![Value::Text("Z2".into())]);
    // Feature 2: [6.0, 1.0] to [8.0, 3.0] (separate area)
    poly_ds.push(Some(sq(6.0, 1.0, 8.0, 3.0)), vec![Value::Text("Z3".into())]);
    // Feature 3: Degenerate hole (< 3 coords) -> should trigger rejection of this feature
    let bad_hole_poly = Geometry::Polygon(vec![vec![
        vec![Coord::new(4.0, 4.0), Coord::new(6.0, 4.0), Coord::new(6.0, 6.0), Coord::new(4.0, 6.0), Coord::new(4.0, 4.0)],
        vec![Coord::new(4.5, 4.5), Coord::new(5.0, 5.0)], // invalid hole with only 2 points
    ]]);
    poly_ds.push(Some(bad_hole_poly), vec![Value::Text("Z4_bad".into())]);

    let poly_layer_id = s.map_mut().add_layer(rustgis_map::Layer::new(0, poly_ds));

    // Test 1: selectedOnly: "invalid" or non-boolean returns validation error
    let err_type = s.run(
        "raster.process",
        &json!({
            "layer": "dem",
            "operation": "clip",
            "polygon": "clip_zones",
            "selectedOnly": "yes",
        }),
    );
    assert!(err_type.is_err());
    assert!(err_type.unwrap_err().contains("must be a boolean"));

    // Test 2: selectedOnly: true with empty selection returns error
    let err_empty_sel = s.run(
        "raster.process",
        &json!({
            "layer": "dem",
            "operation": "clip",
            "polygon": "clip_zones",
            "selectedOnly": true,
        }),
    );
    assert!(err_empty_sel.is_err());
    assert!(err_empty_sel.unwrap_err().contains("no features are selected"));

    // Test 3: selectedOnly: true with Feature 0 selected
    {
        let l = s.map_mut().layer_mut(poly_layer_id).unwrap();
        l.selection = vec![0];
    }
    let res_sel = s.run(
        "raster.process",
        &json!({
            "layer": "dem",
            "operation": "clip",
            "polygon": "clip_zones",
            "selectedOnly": true,
            "name": "dem_sel_0",
        }),
    );
    assert!(res_sel.is_ok(), "clip selected failed: {res_sel:?}");
    let sel_layer = s.map().layer_by_name("dem_sel_0").expect("dem_sel_0 exists");
    let sel_raster = sel_layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    // Feature 0 covers x: [1.0, 3.0], y: [7.0, 9.0] -> 2 cols x 2 rows
    assert_eq!(sel_raster.width, 2);
    assert_eq!(sel_raster.height, 2);

    // Test 4: Overlapping polygons combined coverage (Features 0 and 1)
    {
        let l = s.map_mut().layer_mut(poly_layer_id).unwrap();
        l.selection = vec![0, 1];
    }
    let res_overlap = s.run(
        "raster.process",
        &json!({
            "layer": "dem",
            "operation": "clip",
            "polygon": "clip_zones",
            "selectedOnly": true,
            "name": "dem_overlap",
        }),
    );
    assert!(res_overlap.is_ok(), "clip overlap failed: {res_overlap:?}");
    let ov_layer = s.map().layer_by_name("dem_overlap").expect("dem_overlap exists");
    let ov_raster = ov_layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    // Features 0 & 1 union bounding box: x: [1.0, 4.0], y: [6.0, 9.0] -> 3 cols x 3 rows
    assert_eq!(ov_raster.width, 3);
    assert_eq!(ov_raster.height, 3);

    // Test 5: selectedOnly: false ignores active selection and clips using all valid features
    let res_all = s.run(
        "raster.process",
        &json!({
            "layer": "dem",
            "operation": "clip",
            "polygon": "clip_zones",
            "selectedOnly": false,
            "name": "dem_all",
        }),
    );
    assert!(res_all.is_ok(), "clip all failed: {res_all:?}");
    let all_layer = s.map().layer_by_name("dem_all").expect("dem_all exists");
    let all_raster = all_layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    // Features 0, 1, 2 bounding box spans x: [1.0, 8.0], y: [1.0, 9.0] -> 7 cols x 8 rows
    assert_eq!(all_raster.width, 7);
    assert_eq!(all_raster.height, 8);

    // Test 6: Partial failure reporting: Feature 0 (valid) + Feature 3 (invalid hole)
    // Feature 3 should be skipped with a warning, Feature 0 should succeed
    {
        let l = s.map_mut().layer_mut(poly_layer_id).unwrap();
        l.selection = vec![0, 3];
    }
    let res_partial = s.run(
        "raster.process",
        &json!({
            "layer": "dem",
            "operation": "clip",
            "polygon": "clip_zones",
            "selectedOnly": true,
            "name": "dem_partial",
        }),
    );
    let partial_result = res_partial.expect("clip partial should succeed for valid feature");
    let warning = partial_result["messages"][0].as_str().expect("partial failures must be visible in command output");
    assert!(warning.contains("skipped 1 feature(s)"), "{warning}");
    let partial_layer = s.map().layer_by_name("dem_partial").expect("dem_partial exists");
    let partial_raster = partial_layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!(partial_raster.width, 2);
    assert_eq!(partial_raster.height, 2);

    // Test 7: Total failure when all selected features fail validation (only Feature 3 selected)
    {
        let l = s.map_mut().layer_mut(poly_layer_id).unwrap();
        l.selection = vec![3];
    }
    let res_bad = s.run(
        "raster.process",
        &json!({
            "layer": "dem",
            "operation": "clip",
            "polygon": "clip_zones",
            "selectedOnly": true,
            "name": "dem_bad",
        }),
    );
    assert!(res_bad.is_err());
    let err_msg = res_bad.unwrap_err();
    assert!(err_msg.contains("has no valid polygon geometries"));
    assert!(err_msg.contains("feature 4"));
    assert!(err_msg.contains("hole 1 is invalid"));
}

#[test]
fn layer_selection_replaces_toggles_and_extends() {
    let mut s = world();
    let name = |s: &Session, id: u32| s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
    let picked = |s: &Session| s.selected_layers().into_iter().map(|id| name(s, id)).collect::<Vec<_>>();
    let id = |s: &Session, n: &str| s.map().layer_by_name(n).map(|l| l.id).unwrap();
    let depth = s.undo_depth();
    s.run("layer.select", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(picked(&s), ["Cities"]);
    // Toggled in, the layer becomes active; toggled out, another of the selection does.
    s.run("layer.select", &json!({"layer": "Lakes", "mode": "toggle"})).unwrap();
    assert_eq!(picked(&s), ["Cities", "Lakes"]);
    assert_eq!(s.active_layer, Some(id(&s, "Lakes")));
    s.run("layer.select", &json!({"layer": "Lakes", "mode": "toggle"})).unwrap();
    assert_eq!(picked(&s), ["Cities"]);
    assert_eq!(s.active_layer, Some(id(&s, "Cities")));
    // Extended by a list; the last of it is active. A plain select starts over.
    s.run("layer.select", &json!({"layer": ["Rivers", "Countries", "Rivers"], "mode": "extend"})).unwrap();
    assert_eq!(picked(&s), ["Cities", "Rivers", "Countries"]);
    assert_eq!(s.active_layer, Some(id(&s, "Countries")));
    s.run("layer.select", &json!({"layer": "Rivers"})).unwrap();
    assert_eq!(picked(&s), ["Rivers"]);
    // Choosing layers is not an undo step. A bad layer, mode or list changes nothing.
    assert_eq!(s.undo_depth(), depth);
    s.run("layer.select", &json!({"layer": ["Cities", "Lakes"]})).unwrap();
    for p in [
        json!({"layer": ["Cities", "Nope"]}),
        json!({"layer": [], "mode": "toggle"}),
        json!({"layer": [null]}),
        json!({"layer": [[1]]}),
        json!({"layer": "Cities", "mode": "sideways"}),
    ] {
        assert!(s.run("layer.select", &p).is_err(), "{p}");
    }
    assert_eq!(picked(&s), ["Cities", "Lakes"]);
    // Setting the active layer on its own (adding data, a removal) leaves the selection behind.
    s.active_layer = Some(id(&s, "Rivers"));
    assert_eq!(picked(&s), ["Rivers"]);
}

#[test]
fn layer_selection_survives_a_failed_project_open() {
    let mut s = world();
    s.run("layer.select", &json!({"layer": ["Cities", "Lakes"]})).unwrap();
    let before = s.selected_layers();
    // Another project replaces this one and fails: the selection comes back with it.
    let _ = s.run("project.openText", &json!({"text": "not a project"}));
    assert_eq!(s.selected_layers(), before);
}

#[test]
fn several_layers_move_to_the_top_with_one_in_a_group() {
    let mut s = four_layer_world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    s.run("group.add", &json!({"layers": ["Lakes", "Countries"]})).unwrap();
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    s.run("layer.select", &json!({"layer": ["Rivers", "Countries"]})).unwrap();
    // A layer out of a group goes to the map's top; one in a group, to its group's top.
    let depth = s.undo_depth();
    s.run("layer.move", &json!({"to": 0})).unwrap();
    assert_eq!(names(&s), ["Rivers", "Cities", "Countries", "Lakes"]);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("layer.move", &json!({"to": 1e9})).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes", "Countries", "Rivers"]);
    let group = |s: &Session, n: &str| s.map().layer_by_name(n).and_then(|l| s.map().group_of(l.id)).map(|g| g.name.clone());
    assert_eq!(group(&s, "Countries").as_deref(), Some("New Group"));
}

#[test]
fn several_layers_go_into_and_out_of_a_group_in_one_step() {
    let mut s = world();
    let group = |s: &Session, n: &str| s.map().layer_by_name(n).and_then(|l| s.map().group_of(l.id)).map(|g| g.name.clone());
    s.run("group.add", &json!({"name": "Water", "layers": ["Lakes"]})).unwrap();
    s.run("layer.select", &json!({"layer": ["Cities", "Rivers"]})).unwrap();
    let depth = s.undo_depth();
    s.run("layer.group", &json!({"group": "Water"})).unwrap();
    assert_eq!(group(&s, "Cities").as_deref(), Some("Water"));
    assert_eq!(group(&s, "Rivers").as_deref(), Some("Water"));
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("layer.group", &json!({"layer": ["Cities", "Rivers"], "group": null})).unwrap();
    assert_eq!(group(&s, "Cities"), None);
    assert_eq!(group(&s, "Rivers"), None);
    assert_eq!(group(&s, "Lakes").as_deref(), Some("Water"));
    // "before" places one layer; an unknown one fails the whole list.
    assert!(s.run("layer.group", &json!({"layer": ["Cities", "Rivers"], "group": "Water", "before": "Lakes"})).is_err());
    assert!(s.run("layer.group", &json!({"layer": ["Cities", "Nope"], "group": "Water"})).is_err());
    assert_eq!(group(&s, "Cities"), None);
}

#[test]
fn another_project_starts_with_no_layer_selection() {
    let mut s = world();
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let opened_active = t.active_layer.and_then(|id| t.map().layer(id)).map(|l| l.name.clone()).unwrap();
    // Picked around the layer the next project starts active on, with the same ids there.
    let other = if opened_active == "Lakes" { "Cities" } else { "Lakes" };
    s.run("layer.select", &json!({"layer": [other, opened_active.as_str()]})).unwrap();
    s.run("project.openText", &json!({"text": text})).unwrap();
    assert!(s.selected_layers().len() <= 1, "{:?}", s.selected_layers());
}

#[test]
fn a_layer_selection_left_behind_stays_gone() {
    let mut s = world();
    let id = |s: &Session, n: &str| s.map().layer_by_name(n).map(|l| l.id).unwrap();
    s.run("layer.select", &json!({"layer": ["Cities", "Lakes"]})).unwrap();
    let lakes = id(&s, "Lakes");
    // Another layer becomes active on its own (as adding data does), then Lakes again.
    s.active_layer = Some(id(&s, "Rivers"));
    s.run("layer.visibility", &json!({"layer": "Rivers", "visible": true})).unwrap();
    s.active_layer = Some(lakes);
    assert_eq!(s.selected_layers(), vec![lakes]);
}

#[test]
fn a_one_layer_list_names_that_layer_not_the_active_one() {
    let mut s = world();
    let group = |s: &Session, n: &str| s.map().layer_by_name(n).and_then(|l| s.map().group_of(l.id)).map(|g| g.name.clone());
    s.run("group.add", &json!({"name": "Water", "layers": ["Lakes"]})).unwrap();
    s.run("layer.select", &json!({"layer": "Rivers"})).unwrap();
    s.run("layer.group", &json!({"layer": ["Cities"], "group": "Water"})).unwrap();
    assert_eq!(group(&s, "Cities").as_deref(), Some("Water"));
    assert_eq!(group(&s, "Rivers"), None);
}

#[test]
fn a_layer_list_needs_no_active_layer() {
    let mut s = world();
    s.active_layer = None;
    s.run("layer.visibility", &json!({"layer": ["Cities", "Rivers"], "visible": false})).unwrap();
    s.run("layer.selectable", &json!({"layer": ["Cities"], "on": false})).unwrap();
    assert!(!s.map().layer_by_name("Rivers").unwrap().visible);
    assert!(!s.map().layer_by_name("Cities").unwrap().selectable);
}

#[test]
fn toggling_out_the_only_picked_layer_leaves_none_active() {
    let mut s = world();
    s.run("layer.select", &json!({"layer": "Cities"})).unwrap();
    s.run("layer.select", &json!({"layer": "Cities", "mode": "toggle"})).unwrap();
    assert_eq!(s.active_layer, None);
    assert!(s.selected_layers().is_empty());
    assert!(s.run("layer.remove", &Value::Null).is_err(), "nothing picked, nothing removed");
}

#[test]
fn a_layout_exports_to_svg_with_each_element_its_own_group() {
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape"})).unwrap();
    let title = s
        .run("layout.addElement", &json!({"kind": "text", "text": "Cities & rivers <2026>", "x": 20, "y": 10, "w": 150, "h": 15}))
        .unwrap()["element"]
        .as_u64()
        .unwrap();
    s.run("layout.addElement", &json!({"kind": "rectangle", "x": 5, "y": 5, "w": 40, "h": 20})).unwrap();
    let out = std::env::temp_dir().join(format!("rustgis-layout-{}.svg", std::process::id()));
    let mark = s.notice_mark();
    let r = s.run("layout.export", &json!({"path": out.to_string_lossy(), "dpi": 72})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("as pictures, not vectors")), "nothing too large for vectors");
    let svg = std::fs::read_to_string(&out).unwrap();
    let _ = std::fs::remove_file(&out);
    assert_eq!(r["bytes"].as_u64(), Some(svg.len() as u64));
    // A page in millimetres, as the layout is.
    assert!(
        svg.starts_with("<?xml") && svg.contains(r#"width="297mm" height="210mm" viewBox="0 0 297 210""#),
        "{}",
        svg.chars().take(300).collect::<String>()
    );
    let layout = &s.project.layouts[0];
    for e in layout.elements.iter().filter(|e| e.visible) {
        assert!(svg.contains(&format!(r#"<g id="element-{}""#, e.id)), "element {} ({}) has a group", e.id, e.name);
    }
    // Text stays text, escaped; shapes stay shapes; map frames and surrounds are vectors.
    assert!(svg.contains("Cities &amp; rivers &lt;2026&gt;</text>"), "the title is text");
    assert!(svg.contains(&format!(r#"<g id="element-{title}""#)));
    assert!(svg.contains("<rect"), "the rectangle is a shape");
    assert!(svg.contains(r#"<g clip-path="url(#clip"#) && svg.matches("<path ").count() > 50, "the map frame is vectors, cut to the frame");
    assert!(svg.contains("<use xlink:href=\"#glyph"), "its labels and the surrounds' text are glyphs");
    assert!(svg.trim_end().ends_with("</svg>"));
    // SVG exports only the current series page, even when allPages is supplied.
    s.run("layout.series", &json!({"layer": "Lakes", "nameField": "name"})).unwrap();
    s.run("layout.seriesPage", &json!({"page": "next"})).unwrap();
    s.run("layout.update", &json!({"element": title, "text": "Page {page} of {pages}: {pageName}"})).unwrap();
    let before = s.project.layouts[0].clone();
    s.run("layout.export", &json!({"path": out.to_string_lossy(), "dpi": 36, "allPages": true})).unwrap();
    let svg = std::fs::read_to_string(&out).unwrap();
    assert!(svg.contains("Page 2 of "));
    assert_eq!(s.project.layouts[0], before, "export keeps the selected page and frame");
    let _ = std::fs::remove_file(&out);
    // A required map-source failure is reported without leaving an incomplete file.
    let dir = std::env::temp_dir().join(format!("rustgis-svg-failure-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let missing = dir.join("missing.shp");
    let layer_name = s.map().layers[0].name.clone();
    let mut source = rustgis_map::source::SourceLayer::default();
    source.path = Some(missing.display().to_string());
    s.map_mut().layers[0].source = Some(source);
    // Use a world view so the missing layer is visible on the exported page.
    s.run("layout.frameZoom", &json!({"to": "full"})).unwrap();
    let error = s.run("layout.export", &json!({"path": out.to_string_lossy(), "dpi": 36})).unwrap_err();
    for detail in [layer_name.as_str(), missing.to_str().unwrap(), "Repair Data Source"] {
        assert!(error.contains(detail), "missing {detail:?} in {error:?}");
    }
    assert!(!out.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manual_breaks_are_the_ones_given() {
    use rustgis_map::{ClassMethod, Renderer};
    let mut s = world();
    let breaks = |s: &Session| match &s.map().layer_by_name("Countries").unwrap().renderer {
        Renderer::Graduated { breaks, method, .. } => (breaks.clone(), *method),
        r => panic!("{r:?}"),
    };
    let l = s.map().layer_by_name("Countries").unwrap();
    let fi = l.dataset.field_index("pop_est").unwrap();
    let max = (0..l.dataset.features.len()).filter_map(|r| l.dataset.value(r, fi).as_f64()).fold(f64::MIN, f64::max);
    let manual = |b: Value| json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "method": "manual", "breaks": b});
    // The bounds as typed; the field's maximum closes the last class, so every country has one.
    s.run("layer.symbology", &manual(json!([1e6, 1e7, 1e8]))).unwrap();
    assert_eq!(breaks(&s), (vec![1e6, 1e7, 1e8, max], ClassMethod::Manual));
    // Out of order or repeated, they come back sorted, once.
    s.run("layer.symbology", &manual(json!([5e7, 1e6, 5e7]))).unwrap();
    assert_eq!(breaks(&s).0, vec![1e6, 5e7, max]);
    // "breaks" alone means manual.
    let mut p = manual(json!([2e7]));
    p.as_object_mut().unwrap().remove("method");
    s.run("layer.symbology", &p).unwrap();
    assert_eq!(breaks(&s), (vec![2e7, max], ClassMethod::Manual));
    // Manual with no bounds keeps the layer's current ones, so switching to it changes nothing.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "method": "quantile", "classes": 4}))
        .unwrap();
    let q = breaks(&s).0;
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "method": "manual"})).unwrap();
    assert_eq!(breaks(&s), (q, ClassMethod::Manual));
    // Bounds with a method that works them out are refused rather than ignored.
    let mut p = manual(json!([2e7]));
    p["method"] = json!("quantile");
    assert!(s.run("layer.symbology", &p).is_err());
    // Not numbers, none, or more than twelve classes are refused, and the layer keeps its style.
    for bad in [json!([]), json!(["a lot"]), json!((1..=13).map(|i| i as f64 * 1e6).collect::<Vec<_>>())] {
        let before = breaks(&s);
        assert!(s.run("layer.symbology", &manual(bad.clone())).is_err(), "{bad}");
        assert_eq!(breaks(&s), before);
    }
}

/// Raster-side projection failures retain good multipart coverage and reach both command results.
#[test]
fn raster_projection_failures_are_reported_for_zonal_statistics_and_clipping() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_data::{Dataset, Geometry, GeometryType};
    use rustgis_geom::Coord;

    let mut s = world();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_500_000.0, pixel_width: 1_000.0, pixel_height: -1_000.0 };
    let mut raster = Raster::new("utm", 10, 10, vec![vec![7.0; 100]], gt, Crs::Epsg(32617), None, ColorHint::Gray, "Float32").unwrap();
    // What reading the raster left out, said when it was read, isn't said again of its clip.
    raster.lost.push(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedValue, "3 values past the range were left out"));
    let ring: Vec<_> = [(1.0, 1.0), (9.0, 1.0), (9.0, 9.0), (1.0, 9.0)]
        .into_iter()
        .map(|(x, y)| raster.transformer().to_lonlat(gt.to_world(x, y)).unwrap())
        .collect();
    let small: Vec<_> = [(2.0, 2.0), (4.0, 2.0), (4.0, 4.0), (2.0, 4.0)]
        .into_iter()
        .map(|(x, y)| raster.transformer().to_lonlat(gt.to_world(x, y)).unwrap())
        .collect();
    let invalid = vec![Coord::new(-81.0, 100.0), Coord::new(-80.0, 100.0), Coord::new(-80.0, 101.0)];
    assert!(raster.transformer().from_lonlat(invalid[0]).is_none());
    s.map_mut().add_raster("utm", rustgis_map::RasterLayer::from_path(raster, "utm.tif"));
    let mut zones = Dataset::new("parts", GeometryType::Polygon, vec![]);
    zones.push(Some(Geometry::Polygon(vec![vec![ring], vec![invalid]])), vec![]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, zones));

    s.run("gp.zonalStats", &json!({"raster": "utm", "polygons": "parts", "output": "stats"})).unwrap();
    let messages = &s.project.gp_history.last().unwrap().messages;
    assert!(messages.iter().any(|message| message.contains("1 polygon part(s) could not be projected")), "{messages:?}");
    let out = &s.map().layer_by_name("stats").unwrap().dataset;
    assert_eq!(out.value(0, out.field_index("utm_count").unwrap()), &rustgis_data::Value::Int(64));
    assert_eq!(out.value(0, out.field_index("utm_mean").unwrap()), &rustgis_data::Value::Float(7.0));

    use rustgis_data::loss::LossCode;
    let mark = s.notice_mark();
    let clip = s.run("raster.process", &json!({"layer": "utm", "operation": "clip", "polygon": "parts", "name": "clipped"})).unwrap();
    assert!(clip["messages"].to_string().contains("skipped 1 polygon part(s)"), "{clip}");
    // The same failures are said as notices with their codes; the raster's own loss isn't repeated.
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect();
    assert!(said.iter().any(|(code, t)| *code == Some(LossCode::DroppedGeometry) && t.contains("skipped 1 polygon part(s)")), "{said:?}");
    assert!(!said.iter().any(|(_, t)| t.contains("3 values past the range")), "{said:?}");
    // Features with no polygon to clip by are skipped, counted and said as dropped features.
    let mut mixed = Dataset::new("mixed", GeometryType::Polygon, vec![]);
    mixed.push(Some(Geometry::Polygon(vec![vec![small.clone()]])), vec![]);
    mixed.push(None, vec![]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, mixed));
    let mark = s.notice_mark();
    let clip = s.run("raster.process", &json!({"layer": "utm", "operation": "clip", "polygon": "mixed", "name": "clipped2"})).unwrap();
    assert!(clip["messages"].to_string().contains("skipped 1 feature(s)"), "{clip}");
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect();
    assert!(said.iter().any(|(c, t)| *c == Some(LossCode::DroppedFeature) && t.contains("skipped 1 feature(s)")), "{said:?}");
    // A clean clip says nothing of a skip.
    let mut clean = Dataset::new("clean", GeometryType::Polygon, vec![]);
    clean.push(Some(Geometry::Polygon(vec![vec![small.clone()]])), vec![]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, clean));
    let mark = s.notice_mark();
    let clip = s.run("raster.process", &json!({"layer": "utm", "operation": "clip", "polygon": "clean", "name": "clipped3"})).unwrap();
    assert!(clip.get("messages").is_none(), "{clip}");
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("skipped")), "{:?}", s.notices_since(mark));
    let data = s.map().layer_by_name("clipped").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!((data.width, data.height), (8, 8));
}

#[test]
fn publication_locator_keeps_small_islands_across_the_antimeridian() {
    use rustgis_data::{Dataset, Geometry, GeometryType};
    use rustgis_geom::Coord;
    for (lon, lat) in [(0.0_f64, -5.0), (180.0, -5.0), (-180.0, 70.0)] {
        let mut s = world();
        let ring: Vec<_> = [(-0.0005, 0.0), (0.0005, 0.0), (0.0005, 0.001), (-0.0005, 0.001), (-0.0005, 0.0)]
            .into_iter()
            .map(|(x, y)| Coord::new((lon + x + 180.0).rem_euclid(360.0) - 180.0, lat + y))
            .collect();
        let original = Geometry::Polygon(vec![vec![ring]]);
        let mut island = Dataset::new("island", GeometryType::Polygon, vec![]);
        island.push(Some(original.clone()), vec![]);
        s.map_mut().add_layer(rustgis_map::Layer::new(0, island));
        let r = s.run("layout.publication", &json!({"extent": [-46.8, -11.6, -38.5, -2.2]})).unwrap();
        let locator = s.project.maps.iter().find(|m| Some(m.name.as_str()) == r["locator"].as_str()).unwrap();
        let geometry = &locator.layer_by_name("island").unwrap().dataset.features[0].geometry;
        assert_eq!(geometry.as_ref(), Some(&original), "island at {lon}, {lat}");
    }
}

/// Reopening a replaced output is not an input read; the export worker's true source still is.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn session_log_export_inputs_exclude_output_reloads() {
    use rustgis_engine::cmd::exports::{export_land, export_start};
    let dir = std::env::temp_dir().join(format!("rustgis-log-exports-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("source.gpkg");
    let mut s = world();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": path})).unwrap();
    s.run("layer.addData", &json!({"path": path, "layer": "Cities", "stream": true, "name": "InPlace"})).unwrap();
    let copy = dir.join("copy.gpkg");
    let work = export_start(&mut s, "share.exportLayer", &json!({"layer": "InPlace", "path": copy})).unwrap();
    let started = work.started();
    let done = std::thread::spawn(move || work.run(&rustgis_analysis::control::Control::new())).join().unwrap();
    export_land(&mut s, started, done).unwrap();
    let inputs = &s.log.entries().last().unwrap().inputs;
    assert!(inputs.iter().any(|i| i.path == path.display().to_string()));
    assert!(!inputs.iter().any(|i| i.path == copy.display().to_string()));
    let params = json!({"layer": "Countries", "path": path, "mode": "replaceTable", "tableName": "Cities"});
    s.run("share.exportLayer", &params).unwrap();
    assert!(s.log.entries().last().unwrap().inputs.is_empty());
    let work = export_start(&mut s, "share.exportLayer", &params).unwrap();
    let started = work.started();
    let done = std::thread::spawn(move || work.run(&rustgis_analysis::control::Control::new())).join().unwrap();
    export_land(&mut s, started, done).unwrap();
    assert!(s.log.entries().last().unwrap().inputs.is_empty());
    assert_eq!(
        s.map().layer_by_name("InPlace").unwrap().load_all().unwrap().features.len(),
        s.map().layer_by_name("Countries").unwrap().dataset.features.len()
    );
    drop(s);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Plugins can neither empty the session log nor turn it off, nor push the user's entries out of
/// it; writing the log out, or reading it, reaches a file.
#[test]
fn plugins_can_neither_clear_the_session_log_nor_crowd_out_the_users_entries() {
    use rustgis_engine::project_log::LogEntry;
    // Plugins' commands keep at most their own share of the log: the user's entries stay.
    let mut log = rustgis_engine::project_log::SessionLog::default();
    let entry = |command: &str| LogEntry {
        at: 1,
        command: command.into(),
        params: Value::Null,
        ok: true,
        error: None,
        millis: 0,
        ..Default::default()
    };
    log.push(entry("layer.rename"));
    for _ in 0..rustgis_engine::project_log::LOG_PLUGIN_LIMIT + 5 {
        log.push(entry("plugin:p/flood"));
    }
    assert_eq!(log.len(), rustgis_engine::project_log::LOG_PLUGIN_LIMIT + 1);
    assert_eq!(log.entries().next().unwrap().command, "layer.rename");
    // A plugin never empties the log or turns it off; writing it out is reaching a file.
    assert!(rustgis_engine::cmd::plugins::user_only("project.clearLog") && rustgis_engine::cmd::plugins::user_only("project.logCommands"));
    {
        use rustgis_engine::cmd::plugins::{Reach, reaches};
        let export = rustgis_engine::cmd::all().into_iter().find(|c| c.id == "project.exportLog").unwrap();
        assert_eq!(reaches(&export, &json!({"path": "log.csv"})), Some(Reach::Files));
        // Reading it too: it names the files and addresses the user's commands used.
        let read = rustgis_engine::cmd::all().into_iter().find(|c| c.id == "project.log").unwrap();
        assert_eq!(reaches(&read, &json!({})), Some(Reach::Files));
    }
}

/// Importing a project must preserve the current map, styles, inherited opacity and undo.
#[test]
fn geolibre_import_inline_styles_groups_and_undo() {
    let mut s = world();
    let maps = s.project.maps.len();
    let original = s.map().name.clone();
    let feature = json!({"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{"kind":"a","value":10}}]});
    let text=json!({"version":"0.2.0","name":"Imported","mapView":{"center":[10,20],"zoom":5,"bearing":15},"basemapStyleUrl":"","layerGroups":[{"id":"g","name":"Half","opacity":0.5,"visible":false}],"layers":[{"id":"a","name":"Points","type":"geojson","geojson":feature,"groupId":"g","opacity":0.5,"style":{"vectorStyleMode":"categorized","vectorStyleProperty":"kind","vectorStyleStops":[{"value":"a","color":"#ff0000"}],"labels":{"enabled":true,"field":"kind"}}}],"bookmarks":[{"name":"Place","lng":1,"lat":2,"zoom":3}]}).to_string();
    let out = s.run("project.importGeolibre", &json!({"text":text})).unwrap();
    assert_eq!(out["layers"], json!(["Points"]));
    assert_eq!(s.project.maps.len(), maps + 1);
    let layer = &s.map().layers[0];
    assert!(layer.visible);
    assert_eq!(layer.transparency, 50.0);
    assert!(!s.map().groups[0].visible);
    assert_eq!(s.map().groups[0].transparency, 50.0);
    assert!(matches!(layer.renderer, rustgis_map::Renderer::Unique { .. }));
    assert!(layer.labels.enabled);
    assert_eq!(s.map().groups[0].children, vec![layer.id]);
    assert_eq!(s.map().bookmarks[0].name, "Place");
    assert_eq!(s.map().camera.bearing, 15.0);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project.maps.len(), maps);
    assert_eq!(s.map().name, original);
    assert!(rustgis_engine::cmd::plugins::user_only("project.importGeolibre"));
}

#[test]
fn geolibre_input_channels_missing_sources_and_malformed_data() {
    use base64::Engine;
    let text=json!({"version":"0.2.0","name":"Empty","mapView":{},"basemapStyleUrl":"","layers":[{"name":"Missing","type":"geojson","sourcePath":"/no/such/geolibre-data.geojson"},{"name":"Video","type":"video"}]}).to_string();
    for p in [json!({"text":text}), json!({"data":base64::engine::general_purpose::STANDARD.encode(&text)})] {
        let mut s = world();
        let out = s.run("project.importGeolibre", &p).unwrap();
        assert_eq!(out["layers"], json!([]));
        assert_eq!(out["notes"].as_array().unwrap().len(), 2);
    }
    let mut s = world();
    let maps = s.project.maps.len();
    for p in [json!({"text":"{"}), json!({"text":"null"}), json!({"data":"!!!!"}), json!({"url":"file:///etc/passwd"})] {
        assert!(s.run("project.importGeolibre", &p).is_err());
        assert_eq!(s.project.maps.len(), maps);
    }
}

#[test]
fn geolibre_moved_local_source_uses_project_directory() {
    let dir = std::env::temp_dir().join(format!("rustgis-geolibre-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = dir.join("points.geojson");
    std::fs::write(
        &data,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{}}]}"#,
    )
    .unwrap();
    let path = dir.join("map.geolibre");
    std::fs::write(&path,json!({"version":"0.2.0","name":"Moved","mapView":{},"basemapStyleUrl":"","layers":[{"name":"Points","type":"geojson","sourcePath":"C:/old/place/points.geojson"}]}).to_string()).unwrap();
    let mut s = world();
    let out = s.run("project.importGeolibre", &json!({"path":path})).unwrap();
    assert_eq!(out["layers"], json!(["Points"]));
    assert_eq!(s.map().layers[0].dataset.features.len(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn geolibre_download_finishes_in_its_original_map_and_position() {
    let mut s = world();
    let mut ds = rustgis_data::Dataset::new("Points", rustgis_data::GeometryType::Point, Vec::new());
    ds.source = Some("geolibre-pending:test".into());
    let target = s.project.active_map;
    let id = s.map_mut().add_dataset(ds);
    s.map_mut().layer_mut(id).unwrap().name = "Renamed while downloading".into();
    s.map_mut().layer_mut(id).unwrap().visible = false;
    s.map_mut().layer_mut(id).unwrap().transparency = 35.0;
    let camera = s.map().camera;
    s.run("map.new", &json!({"name":"Other"})).unwrap();
    let active = s.project.active_map;
    let download = s.download_started();
    s.download_landed(download,br#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{"value":1}}]}"#.to_vec());
    let out=s.run("layer.addDownload",&json!({"id":download,"url":"https://example.org/points.geojson","name":"Points","geolibreLayer":{"token":"geolibre-pending:test","record":{"style":{"circleRadius":9}}}})).unwrap();
    assert_eq!(out["layer"], id);
    assert_eq!(s.project.active_map, active);
    let map = &s.project.maps[target];
    let loaded = map.layer(id).unwrap();
    assert_eq!(loaded.dataset.features.len(), 1);
    assert_eq!(loaded.name, "Renamed while downloading");
    assert!(!loaded.visible);
    assert_eq!(loaded.transparency, 35.0);
    assert_eq!(loaded.dataset.name, loaded.name);
    assert_eq!(loaded.renderer.base_symbol().size, 18.0);
    assert_eq!(map.camera, camera);
    assert!(s.map().layers.is_empty());
    // Completion and an earlier map switch must not resurrect the consumed reservation.
    for _ in 0..2 {
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.project.saved_text(None).is_ok());
        assert!(s.project.maps.iter().all(|m| m.layers.iter().all(|l| l.dataset.source.as_deref() != Some("geolibre-pending:test"))));
    }
    for _ in 0..2 {
        s.run("edit.redo", &json!({})).unwrap();
        assert!(s.project.saved_text(None).is_ok());
    }
    assert_eq!(s.project.maps[target].layer(id).unwrap().dataset.features.len(), 1);
}

#[test]
fn geolibre_tile_sources_keep_visibility_opacity_and_order() {
    let mut s = world();
    let layers:Vec<_>=["xyz","wms","wmts","vector-tiles"].into_iter().enumerate().map(|(i,kind)|json!({"id":kind,"name":kind,"type":kind,"visible":false,"opacity":0.3,"source":{"tiles":[format!("https://example.org/{i}/{{z}}/{{x}}/{{y}}.png")]}})).collect();
    let out = s
        .run(
            "project.importGeolibre",
            &json!({"text":json!({"version":"0.2.0","name":"Tiles","mapView":{},"basemapStyleUrl":"","layers":layers}).to_string()}),
        )
        .unwrap();
    assert_eq!(out["layers"].as_array().unwrap().len(), 4);
    assert_eq!(s.map().tiles.len(), 4);
    assert!(s.map().tiles.iter().all(|t| !t.visible && t.opacity == 0.3));
    assert_eq!(s.map().tiles[0].name, "vector-tiles");
    assert_eq!(s.map().tiles[3].name, "xyz");
}

/// A file is let go of with its last layer, however that went (Windows won't move or delete a file
/// SQLite has open), and one still on a map keeps its connections for the next tile.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mbtiles_files_are_let_go_of_with_their_last_layer() {
    use rustgis_data::mbtiles::{close, is_open, tile_path};
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            // Also clean up if an assertion fails with the file still open.
            close(&self.0);
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let path = std::env::temp_dir().join(format!("rustgis-mbtiles-release-{}.mbtiles", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let _cleanup = Cleanup(path.clone());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE metadata(name TEXT,value TEXT); CREATE TABLE tiles(zoom_level INTEGER,tile_column INTEGER,tile_row INTEGER,tile_data BLOB); INSERT INTO metadata VALUES('format','png'),('minzoom','0'),('maxzoom','0'); INSERT INTO tiles VALUES(0,0,0,x'00');").unwrap();
    drop(db);
    let mut s = new_session(Project::default());
    s.run("map.addTiles", &json!({"url": path.display().to_string(), "kind": "mbtiles"})).unwrap();
    // The pool is the process's, and another test's command can close the file at any moment, so
    // this asks only that a command leave it open once: it fails if every command closes it.
    let stays_open = |s: &mut Session| {
        (0..100).any(|_| {
            tile_path(&path, 0, 0, 0).unwrap();
            s.run("map.graticule", &json!({})).unwrap();
            is_open(&path)
        })
    };
    assert!(stays_open(&mut s), "a layer on the map keeps its connections");
    s.run("map.addTiles", &json!({"url": path.display().to_string(), "kind": "mbtiles", "overlay": true})).unwrap();
    s.run("map.removeTiles", &json!({"index": 0})).unwrap();
    assert!(stays_open(&mut s), "the file's other layer keeps them");
    s.run("map.removeTiles", &json!({})).unwrap();
    assert!(!is_open(&path), "the layer removed");
    s.run("edit.undo", &json!({})).unwrap();
    assert!(stays_open(&mut s), "the layer back");
    s.run("project.new", &json!({})).unwrap();
    assert!(!is_open(&path), "the project closed");
    std::fs::remove_file(&path).unwrap();
}

/// A file replaced after its last layer went is read again: its metadata, the style made from them
/// and its tiles, not what was kept of the old one.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_replaced_mbtiles_file_is_read_again() {
    use rustgis_engine::render::rustgis_tiles::{cache, mbtiles, source};
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            rustgis_data::mbtiles::close(&self.0);
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let path = std::env::temp_dir().join(format!("rustgis-mbtiles-replaced-{}.mbtiles", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let _cleanup = Cleanup(path.clone());
    let write = |size: u32, max_zoom: u8| {
        if path.exists() {
            std::fs::remove_file(&path).unwrap();
        }
        let mut png = Vec::new();
        image::RgbaImage::new(size, size).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE metadata(name TEXT,value TEXT); CREATE TABLE tiles(zoom_level INTEGER,tile_column INTEGER,tile_row INTEGER,tile_data BLOB);").unwrap();
        db.execute("INSERT INTO metadata VALUES('format','png'),('minzoom','0'),('maxzoom',?1),('attribution',?1)", [max_zoom.to_string()])
            .unwrap();
        db.execute("INSERT INTO tiles VALUES(0,0,0,?1)", [png]).unwrap();
    };
    let url = path.display().to_string();
    let tile = mbtiles::template(&url).replace("{z}", "0").replace("{x}", "0").replace("{y}", "0");
    let tile_width = || {
        for _ in 0..1000 {
            match cache::get_tile(&tile, cache::Want::Image) {
                cache::State::Ready(payload) => match &*payload {
                    cache::Payload::Image(image) => return image.width(),
                    _ => panic!("not an image"),
                },
                cache::State::Failed(e) => panic!("{e}"),
                cache::State::Pending => std::thread::sleep(std::time::Duration::from_millis(10)), // test-wait: legacy polling for the legend image
            }
        }
        panic!("the tile never came");
    };
    let credits = |s: &Session| {
        for _ in 0..1000 {
            match source::resolve(&rustgis_engine::render::tile_spec(&s.map().tiles[0])) {
                source::Resolve::Ready(style) => return style.attribution.clone(),
                source::Resolve::Failed(e) => panic!("{e}"),
                _ => std::thread::sleep(std::time::Duration::from_millis(10)), // test-wait: legacy polling for tile source attribution
            }
        }
        panic!("the style never came");
    };
    let mut s = new_session(Project::default());
    write(2, 1);
    s.run("map.addTiles", &json!({"url": url, "kind": "mbtiles"})).unwrap();
    assert_eq!((mbtiles::info(&url).unwrap().max_zoom, credits(&s), tile_width()), (1, vec!["1".to_string()], 2));
    s.run("map.removeTiles", &json!({})).unwrap();
    write(4, 5);
    s.run("map.addTiles", &json!({"url": url, "kind": "mbtiles"})).unwrap();
    assert_eq!((mbtiles::info(&url).unwrap().max_zoom, credits(&s), tile_width()), (5, vec!["5".to_string()], 4));
}

#[test]
fn geolibre_saved_order_overrides_automatic_geometry_ranking() {
    let mut s = world();
    let features = [
        ("point", json!({"type":"Point","coordinates":[0,0]})),
        ("polygon", json!({"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]})),
    ];
    let layers:Vec<_>=features.into_iter().map(|(name,geometry)|json!({"id":name,"name":name,"type":"geojson","geojson":{"type":"FeatureCollection","features":[{"type":"Feature","geometry":geometry,"properties":{}}]}})).collect();
    s.run(
        "project.importGeolibre",
        &json!({"text":json!({"version":"0.2.0","name":"Order","mapView":{},"basemapStyleUrl":"","layers":layers}).to_string()}),
    )
    .unwrap();
    assert_eq!(s.map().layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), vec!["polygon", "point"]);
}

#[test]
fn geolibre_failed_download_discards_only_its_own_reservation() {
    let mut s = world();
    let original = s.map().layers.len();
    let mut ds = rustgis_data::Dataset::new("Pending", rustgis_data::GeometryType::Point, Vec::new());
    ds.source = Some("geolibre-pending:failure".into());
    let id = s.map_mut().add_dataset(ds);
    let mut group = rustgis_map::LayerGroup::new("Group");
    group.children.push(id);
    s.map_mut().add_group(group);
    s.run("map.new", &json!({"name":"Other"})).unwrap();
    rustgis_engine::cmd::geolibre::discard_pending(&mut s, &json!({"geolibreLayer":{"token":"geolibre-pending:failure"}}));
    assert_eq!(s.project.maps[0].layers.len(), original);
    assert!(s.project.maps[0].groups.iter().all(|g| !g.children.contains(&id)));
    assert_eq!(s.map().name, "Other");
}

#[test]
fn geolibre_group_without_id_does_not_claim_ungrouped_layers() {
    let mut s = world();
    let text = json!({"version":"0.2.0","name":"Groups","mapView":{"center":[0,0],"zoom":3},"basemapStyleUrl":"","layerGroups":[{"name":"Malformed","visible":false}],"layers":[{"id":"p","name":"Point","type":"geojson","geojson":{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{}}]}}]}).to_string();
    s.run("project.importGeolibre", &json!({"text":text})).unwrap();
    assert_eq!(s.map().layers.len(), 1);
    assert!(s.map().groups.iter().all(|g| g.children.is_empty()));
    let id = s.map().layers[0].id;
    assert!(s.map().group_of(id).is_none());
}

/// Declared COGs are raster layers read in place even without a TIFF suffix, kept when their server
/// can't be reached at import.
#[test]
fn geolibre_extensionless_cog_is_a_raster_read_in_place() {
    let mut s = world();
    let text = json!({"version":"0.2.0","name":"COG","mapView":{},"basemapStyleUrl":"","layerGroups":[{"id":"g","name":"Folder","opacity":0.5}],"layers":[{"id":"c","name":"Coverage","type":"cog","groupId":"g","opacity":0.6,"source":{"url":"http://127.0.0.1:9/extensionless-coverage"}}]}).to_string();
    let out = s.run("project.importGeolibre", &json!({"text":text})).unwrap();
    assert_eq!(out["layers"], json!(["Coverage"]), "{out}");
    // A raster layer read in place, kept although its server can't be reached now (it says why).
    assert!(s.map().tiles.is_empty());
    let l = s.map().layers.iter().find(|l| l.name == "Coverage").unwrap();
    let rl = l.raster.as_ref().unwrap();
    assert!(rl.in_place && rl.data.is_none() && rl.error.is_some(), "{:?}", rl.error);
    // Drawn at its own opacity in its folder's: 0.6 × 0.5.
    assert!((s.map().layer_opacity(l) - 0.3).abs() < 1e-6, "{}", s.map().layer_opacity(l));
    assert!(s.take_url_requests().is_empty());
}

/// Public fetches cannot smuggle importer callbacks past the dedicated user-only command.
#[test]
fn geolibre_callback_state_is_rejected_by_public_url_fetches() {
    let mut s = world();
    for key in ["geolibreProject", "geolibreLayer", "geolibreZarr"] {
        let mut p = json!({"url":"http://127.0.0.1:9/data.geojson"});
        p[key] = json!(true);
        assert!(s.run("layer.addUrl", &p).unwrap_err().contains("state is internal"));
    }
    assert!(rustgis_engine::cmd::plugins::user_only("layer.addDownload"));
    assert!(s.take_url_requests().is_empty());
}

/// A non-tiled TIFF must remain a grouped raster after the native COG probe falls back.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolibre_remote_plain_tiff_folder_opacity_is_not_baked_twice() {
    use std::io::{Read, Write};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let raster = rustgis_data::raster::ascii::read(
        "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2\n3 4\n",
        "plain",
        Some(rustgis_data::raster::Crs::LonLat),
    )
    .unwrap();
    let bytes = rustgis_data::raster::geotiff::write(&raster, 0).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/plain.tif", listener.local_addr().unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let server = std::thread::spawn(move || {
        while !shutdown.load(Ordering::Relaxed) {
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: pace nonblocking accepts so the fixture can stop
                    continue;
                }
                Err(_) => break,
            };
            // Windows hands out accepted sockets in the listener's nonblocking mode: the read
            // would come back at once, and closing on the unread request resets the connection.
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
            let mut input = [0; 8192];
            let n = stream.read(&mut input).unwrap_or(0);
            let request = String::from_utf8_lossy(&input[..n]).to_ascii_lowercase();
            let range = request.lines().find_map(|line| line.strip_prefix("range: bytes="));
            let (start, end) = range
                .and_then(|r| r.split_once('-'))
                .map(|(a, b)| (a.parse::<usize>().unwrap_or(0), b.parse::<usize>().unwrap_or(bytes.len() - 1).min(bytes.len() - 1)))
                .unwrap_or((0, bytes.len() - 1));
            let body = bytes.get(start..=end).unwrap_or_default();
            let status = if range.is_some() { "206 Partial Content" } else { "200 OK" };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nConnection: close\r\n\r\n",
                body.len(),
                bytes.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    let mut s = world();
    let text = json!({"version":"0.2.0","name":"Plain TIFF","mapView":{},"basemapStyleUrl":"","layerGroups":[{"id":"g","name":"Folder","opacity":0.5}],"layers":[{"id":"r","name":"Raster","type":"raster","groupId":"g","opacity":0.6,"source":{"url":url}}]}).to_string();
    let result = s.run("project.importGeolibre", &json!({"text":text}));
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    let out = result.unwrap();
    assert_eq!(out["layers"], json!(["Raster"]), "{out}");
    let layer = s.map().layer_by_name("Raster").unwrap();
    assert!(layer.is_raster());
    assert!((layer.transparency - 40.0).abs() < 1e-5);
    let group = s.map().group_of(layer.id).unwrap();
    assert_eq!(group.transparency, 50.0);
    assert!(s.map().tiles.is_empty());
}

/// Tile names need not be unique; parser notes on skipped sources must not inflate the count.
#[test]
fn geolibre_summary_counts_completed_records_instead_of_note_names() {
    let projects = [
        (
            json!([
                {"id":"a","name":"Same","type":"xyz","source":{"url":"https://example.org/a/{z}/{x}/{y}.png"}},
                {"id":"b","name":"Same","type":"xyz","source":{"url":"https://example.org/b/{z}/{x}/{y}.png"}}
            ]),
            "2 drawn differently, 0 left out",
        ),
        (
            json!([
                {"id":"good","name":"Good","type":"geojson","geojson":{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{}}]}},
                {"id":"bad","name":"Dropped","type":"deckgl-viz","beforeId":"unsupported-anchor"}
            ]),
            "0 drawn differently, 1 left out",
        ),
    ];
    for (layers, summary) in projects {
        let mut s = world();
        let text = json!({"version":"0.2.0","name":"Summary","mapView":{},"basemapStyleUrl":"","layers":layers}).to_string();
        let out = s.run("project.importGeolibre", &json!({"text":text})).unwrap();
        let expected = if summary.starts_with("2 ") { 2 } else { 1 };
        assert_eq!(out["layers"].as_array().unwrap().len(), expected, "{out}");
        let notices: Vec<_> = s.notices.iter().map(|n| n.text.as_str()).collect();
        assert!(notices.iter().any(|n| n.contains(summary)), "expected {summary}, got {notices:?}");
    }
}

#[test]
fn geolibre_pending_layers_cannot_be_saved_as_completed_data() {
    let mut s = world();
    let completed = s.map().layers.len();
    let mut ds = rustgis_engine::data::Dataset::new("Pending", rustgis_engine::data::GeometryType::Point, Vec::new());
    ds.source = Some("geolibre-pending:save-test".into());
    let id = s.map_mut().add_dataset(ds);
    assert!(s.project.saved_text(None).unwrap_err().contains("still downloading"));
    for command in ["project.package", "map.package"] {
        assert!(s.run(command, &json!({"path":"unused-pending-package.zip"})).unwrap_err().contains("still downloading"));
    }
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "template", &json!({})).unwrap_err().contains("still downloading"));
    let recovered = s.project.clone().recovery_text().unwrap();
    assert!(!recovered.contains("geolibre-pending:"));
    let recovered: rustgis_engine::project::Project = serde_json::from_str(&recovered).unwrap();
    assert_eq!(recovered.maps[recovered.active_map].layers.len(), completed);
    assert!(s.map().layer(id).is_some());
    s.map_mut().layer_mut(id).unwrap().dataset.source = None;
    assert!(s.project.saved_text(None).is_ok());
    assert!(s.project.clone().recovery_text().is_ok());
    let mut tile = rustgis_map::tiles::TileLayer::new("Pending archive", rustgis_map::tiles::TileKind::MbTiles, "upload:pending.mbtiles");
    tile.id = "geolibre-pending:tile-save-test".into();
    s.map_mut().tiles.push(tile);
    assert!(s.project.saved_text(None).unwrap_err().contains("still downloading"));
    for command in ["project.package", "map.package"] {
        assert!(s.run(command, &json!({"path":"unused-pending-package.zip"})).unwrap_err().contains("still downloading"));
    }
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "template", &json!({})).unwrap_err().contains("still downloading"));
    let recovered = s.project.clone().recovery_text().unwrap();
    assert!(!recovered.contains("geolibre-pending:"));
    let recovered: rustgis_engine::project::Project = serde_json::from_str(&recovered).unwrap();
    assert!(recovered.maps[recovered.active_map].tiles.iter().all(|tile| tile.name != "Pending archive"));
    assert!(s.map().tiles.iter().any(|tile| tile.id.starts_with("geolibre-pending:")));
}

#[test]
fn geolibre_text_cannot_read_local_files_without_explicit_directory() {
    let dir = std::env::temp_dir().join(format!("rustgis-geolibre-local-trust-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("local.geojson");
    std::fs::write(
        &path,
        br#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{}}]}"#,
    )
    .unwrap();
    let text = json!({"version":"0.2.0","name":"Trust","mapView":{},"basemapStyleUrl":"","layers":[{"name":"Local","type":"geojson","sourcePath":path}]}).to_string();
    let mut s = world();
    let out = s.run("project.importGeolibre", &json!({"text":text})).unwrap();
    assert_eq!(out["layers"], json!([]));
    let out = s.run("project.importGeolibre", &json!({"text":text,"dir":dir})).unwrap();
    assert_eq!(out["layers"], json!(["Local"]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolibre_archive_completion_preserves_pending_tile_edits() {
    let dir = std::env::temp_dir().join(format!("rustgis-geolibre-archive-edits-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("archive.mbtiles");
    let _ = std::fs::remove_file(&path);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob); INSERT INTO metadata VALUES ('format','png'),('minzoom','0'),('maxzoom','0');").unwrap();
    drop(db);
    let mut s = world();
    let token = "geolibre-pending:archive-edits";
    let mut tile = rustgis_map::tiles::TileLayer::new("Original", rustgis_map::tiles::TileKind::MbTiles, "upload:pending-edits.mbtiles");
    tile.id = token.into();
    tile.visible = true;
    tile.opacity = 0.5;
    s.map_mut().tiles.insert(0, tile);
    s.run("map.setTiles", &json!({"index":0,"visible":false,"opacity":0.25,"rename":"Edited","blend":"multiply"})).unwrap();
    let download = s.download_started();
    s.download_landed(download, std::fs::read(path).unwrap());
    let out = s.run("layer.addDownload", &json!({"id":download,"url":"https://example.org/archive.mbtiles","geolibreLayer":{"token":token,"record":{"type":"mbtiles","visible":true,"opacity":0.5}}})).unwrap();
    let tile = &s.map().tiles[out["index"].as_u64().unwrap() as usize];
    assert_eq!(tile.name, "Edited");
    assert!(!tile.visible);
    assert_eq!(tile.opacity, 0.25);
    assert_eq!(tile.blend.code(), "multiply");
    assert!(!tile.id.starts_with("geolibre-pending:"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn geolibre_item_exports_check_only_the_selected_map_or_layer() {
    let mut s = world();
    let clean = s.map().name.clone();
    s.run("map.new", &json!({"name":"Pending map"})).unwrap();
    let mut ds = rustgis_engine::data::Dataset::new("Pending", rustgis_engine::data::GeometryType::Point, Vec::new());
    ds.source = Some("geolibre-pending:export-test".into());
    let pending = s.map_mut().add_dataset(ds);
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "map", &json!({})).unwrap_err().contains("still downloading"));
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "layer", &json!({"layer":pending})).unwrap_err().contains("still downloading"));
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "map", &json!({"map":clean})).is_ok());
    s.project.active_map = 0;
    for kind in ["mapPackage", "mobilePackage"] {
        assert!(rustgis_engine::cmd::items::item_bytes(&mut s, kind, &json!({})).is_ok());
    }
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "projectPackage", &json!({})).unwrap_err().contains("still downloading"));
    s.project.active_map = 1;
    for kind in ["mapPackage", "mobilePackage"] {
        assert!(rustgis_engine::cmd::items::item_bytes(&mut s, kind, &json!({})).unwrap_err().contains("still downloading"));
    }
    s.map_mut().layer_mut(pending).unwrap().visible = false;
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "mobilePackage", &json!({})).is_ok());
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "mapPackage", &json!({})).is_err());
}

#[test]
fn geolibre_offline_snapshots_cannot_persist_or_restore_pending_downloads() {
    let mut s = world();
    s.run("offline.download", &json!({"name":"Completed","extent":[-180,-80,180,80]})).unwrap();
    let mut ds = rustgis_engine::data::Dataset::new("Pending", rustgis_engine::data::GeometryType::Point, Vec::new());
    ds.source = Some("geolibre-pending:offline-test".into());
    let id = s.map_mut().add_dataset(ds.clone());
    assert!(s.run("offline.download", &json!({"name":"Pending","extent":[-180,-80,180,80]})).unwrap_err().contains("still downloading"));
    assert_eq!(s.project.offline_areas.len(), 1);
    assert!(s.run("offline.sync", &json!({"name":"Completed"})).unwrap_err().contains("still downloading"));
    s.map_mut().layer_mut(id).unwrap().dataset.source = None;
    let area = &mut s.project.offline_areas[0];
    area.data.add_dataset(ds);
    let raw = serde_json::to_string(&s.project).unwrap();
    assert!(rustgis_engine::project::Project::from_json(&raw).is_err());
    assert!(s.project.saved_text(None).is_err());
    assert!(s.run("offline.open", &json!({"name":"Completed"})).is_err());
    let recovered: rustgis_engine::project::Project = serde_json::from_str(&s.project.clone().recovery_text().unwrap()).unwrap();
    assert!(recovered.offline_areas[0].data.layers.iter().all(|l| l.dataset.source.as_deref() != Some("geolibre-pending:offline-test")));
    assert!(!recovered.offline_areas[0].data.layers.is_empty());
}

#[test]
fn merge_file_inputs_use_the_existing_file_access_check() {
    let s = new_session(Project::default());
    for tool in ["merge", "Merge"] {
        let reach = rustgis_engine::cmd::plugins::reaches(
            s.registry.get("gp.run").unwrap(),
            &json!({"tool":tool,"params":{"inputs":["survey.geojson","observations.geojson"]}}),
        );
        assert_eq!(reach, Some(rustgis_engine::cmd::plugins::Reach::Files));
    }
}

#[test]
fn merge_keeps_import_warnings_from_direct_file_inputs() {
    let path = std::env::temp_dir().join(format!("rustgis-merge-warnings-{}.geojson", std::process::id()));
    std::fs::write(&path, r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{}},{"type":"Feature","geometry":{"type":"Point","coordinates":["bad",2]},"properties":{}}]}"#).unwrap();
    let mut s = new_session(Project::default());
    let mut ds = rustgis_data::Dataset::new("Other", rustgis_data::GeometryType::Point, vec![]);
    ds.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![]);
    s.map_mut().add_dataset(ds);
    let mark = s.notice_mark();
    let result = s.run("gp.run", &json!({"tool":"merge","params":{"inputs":[path.to_string_lossy(),"Other"]}})).unwrap();
    let id = result["layer"].as_u64().unwrap() as u32;
    assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 2);
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("unreadable geometry")));
    assert!(s.project.gp_history.last().unwrap().messages.iter().any(|s| s.contains("unreadable geometry")));
    std::fs::remove_file(path).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn merge_distinguishes_case_sensitive_file_paths() {
    let dir = std::env::temp_dir().join(format!("rustgis-merge-case-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.geojson");
    let b = dir.join("A.geojson");
    for (path, x) in [(&a, 1), (&b, 2)] {
        std::fs::write(path, json!({"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[x,0]},"properties":{}}]}).to_string()).unwrap();
    }
    let mut s = world();
    let result = s.run("gp.run", &json!({"tool":"merge","params":{"inputs":[a.to_string_lossy(),b.to_string_lossy()]}})).unwrap();
    let id = result["layer"].as_u64().unwrap() as u32;
    let ds = &s.map().layer(id).unwrap().dataset;
    let coordinates: Vec<f64> = ds
        .features
        .iter()
        .map(|f| match f.geometry.as_ref().unwrap() {
            rustgis_data::Geometry::Point(c) => c.x,
            _ => panic!("expected point"),
        })
        .collect();
    assert_eq!(coordinates, [1.0, 2.0]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Text and numeric dBase losses are counted only in rows the exported file holds.
#[test]
fn shapefile_value_losses_reach_export_notices() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    let dir = std::env::temp_dir().join(format!("rustgis-shp-value-notices-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut ds = Dataset::new(
        "Values",
        GeometryType::Point,
        vec![Field::new("description", FieldType::Text), Field::new("id", FieldType::Integer), Field::new("number", FieldType::Double)],
    );
    ds.push(
        Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))),
        vec![Attr::Text("é".repeat(150)), Attr::Int(9_007_199_254_740_993), Attr::Float(1.5e30)],
    );
    ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(3.0, 4.0))), vec![Attr::Text("fits".into()), Attr::Int(1), Attr::Float(1e-30)]);
    ds.push(None, vec![Attr::Text("x".repeat(300)), Attr::Int(i64::MAX), Attr::Float(1e-30)]);
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_dataset(ds.clone());
    s.project.add_table(ds);
    for command in ["share.exportLayer", "share.exportTable"] {
        for ext in ["shp", "zip"] {
            let path = dir.join(format!("{command}.{ext}"));
            let mark = s.notice_mark();
            let params =
                if command == "share.exportLayer" { json!({"layer":id,"path":path}) } else { json!({"table":"Values","path":path}) };
            s.run(command, &params).unwrap();
            let (back, _) = rustgis_data::io::read_path(&path).unwrap();
            assert_eq!(back.features.len(), 2);
            let field = |name: &str| back.fields.iter().position(|f| f.name == name).unwrap();
            assert_eq!(back.features[0].attrs[field("descriptio")], Attr::Text("é".repeat(127)));
            assert_eq!(back.features[0].attrs[field("id")], Attr::Null);
            assert_eq!(back.features[0].attrs[field("number")], Attr::Null);
            assert_eq!(back.features[1].attrs[field("number")], Attr::Null);
            let notices: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            assert!(
                notices.iter().any(|n| n.contains("1 text value") && n.contains("254 bytes") && n.contains("description")),
                "{command}: {notices:?}"
            );
            assert!(
                notices.iter().any(|n| n.contains("3 values") && n.contains("id") && n.contains("number") && n.contains("left empty")),
                "{command}: {notices:?}"
            );
            assert!(notices.iter().any(|n| n.contains("1 features left out of the Shapefile")), "{command}: {notices:?}");
        }
    }
    // A clean table gives neither loss notice; other formats keep the lossy attributes.
    let mut clean = s.project.tables[0].dataset.clone();
    clean.name = "Fits".into();
    clean.features.truncate_rows(1);
    clean.features.edit_rows(|rows| {
        rows[0].attrs = vec![Attr::Text("fits".into()), Attr::Int(1), Attr::Float(1.25)];
    });
    s.project.add_table(clean);
    for (table, ext) in [("Fits", "shp"), ("Fits", "zip"), ("Values", "geojson")] {
        let mark = s.notice_mark();
        s.run("share.exportTable", &json!({"table":table,"path":dir.join(format!("{table}.{ext}"))})).unwrap();
        assert!(
            !s.notices_since(mark).iter().any(|n| n.text.contains("254 bytes") || n.text.contains("left empty")),
            "{:?}",
            s.notices_since(mark)
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A GeoParquet export writes a value its column's type can't hold as null and says how many,
/// in which fields; a clean export says nothing of it.
#[test]
fn geoparquet_export_says_which_values_it_wrote_as_null() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    let dir = std::env::temp_dir().join(format!("rustgis-parquet-unfit-notices-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fields = vec![Field::new("id", FieldType::Integer), Field::new("open", FieldType::Boolean), Field::new("name", FieldType::Text)];
    let mut ds = Dataset::new("Values", GeometryType::Point, fields);
    let at = |x: f64| Some(Geometry::Point(rustgis_geom::Coord::new(x, 2.0)));
    ds.push(at(1.0), vec![Attr::Float(1.5), Attr::Text("yes".into()), Attr::Text("a".into())]);
    ds.push(at(2.0), vec![Attr::Text("two".into()), Attr::Bool(true), Attr::Int(2)]);
    ds.push(at(3.0), vec![Attr::Int(3), Attr::Null, Attr::Null]);
    let mut clean = ds.clone();
    clean.name = "Fits".into();
    clean.features.truncate_rows(1);
    clean.features.edit_rows(|rows| {
        rows[0].attrs = vec![Attr::Int(1), Attr::Bool(false), Attr::Text("a".into())];
    });
    let mut s = new_session(Project::default());
    let lossy_id = s.map_mut().add_dataset(ds.clone());
    let clean_id = s.map_mut().add_dataset(clean.clone());
    s.project.add_table(ds);
    s.project.add_table(clean);
    for command in ["share.exportLayer", "share.exportTable"] {
        for (layer, table, lossy) in [(lossy_id, "Values", true), (clean_id, "Fits", false)] {
            let path = dir.join(format!("{command}-{table}.parquet"));
            let mark = s.notice_mark();
            let params =
                if command == "share.exportLayer" { json!({"layer":layer,"path":path}) } else { json!({"table":table,"path":path}) };
            s.run(command, &params).unwrap();
            let notices: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            let said = notices.iter().any(|n| n.contains("written as null"));
            if lossy {
                assert!(
                    notices.iter().any(|n| n.contains("3 values") && n.contains("'id', 'open'") && n.contains("written as null")),
                    "{command}: {notices:?}"
                );
                let (back, _) = rustgis_data::io::read_path(&path).unwrap();
                assert_eq!(back.features[0].attrs[0], Attr::Null);
                assert_eq!(back.features[1].attrs[2], Attr::Text("2".into()));
            } else {
                assert!(!said, "{command}: {notices:?}");
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Exporting to Web Mercator says how many vertices beyond 85.05° it writes at 85.05°, where Web
/// Mercator ends: the World Atlas's countries reach the South Pole, and the file's stop at 85.05°
/// south. In longitude/latitude nothing is said of it.
#[test]
fn web_mercator_exports_say_what_they_write_at_85_degrees() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-merc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    let said = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("where Web Mercator ends")).map(|n| n.text.clone()).collect()
    };
    let south = |s: &Session, id: u32| s.map().layer(id).unwrap().dataset.lonlat_extent().min_y;
    let mut beyond = 0;
    for g in
        s.map().layers.iter().filter(|l| l.name == "Countries").flat_map(|l| l.dataset.features.iter()).filter_map(|f| f.geometry.as_ref())
    {
        g.for_each_coord(|c| beyond += usize::from(c.y.abs() > rustgis_geom::MAX_LAT));
    }
    assert!(beyond > 0);
    let out = dir.join("countries.shp").display().to_string();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "Countries", "path": out, "crs": "EPSG:3857"})).unwrap();
    assert_eq!(
        said(&s, mark),
        [format!("{out}: {beyond} vertices of Countries are beyond 85.05° north or south, and written at 85.05°, where Web Mercator ends")],
        "{:?}",
        s.notices_since(mark)
    );
    let back = s.run("layer.addData", &json!({"path": out})).unwrap()["layer"].as_u64().unwrap() as u32;
    assert!((south(&s, back) + rustgis_geom::MAX_LAT).abs() < 1e-6, "{}", south(&s, back));
    // In longitude/latitude, the layer's southern edge is kept as it is, and nothing is said of it.
    let source_south = s.map().layers.iter().find(|l| l.name == "Countries").unwrap().dataset.extent().min_y;
    assert!(source_south < -rustgis_geom::MAX_LAT, "{source_south}");
    let mark = s.notice_mark();
    let lonlat = dir.join("countries-4326.shp");
    s.run("share.exportLayer", &json!({"layer": "Countries", "path": lonlat, "crs": "EPSG:4326"})).unwrap();
    assert!(said(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    let back = s.run("layer.addData", &json!({"path": lonlat})).unwrap()["layer"].as_u64().unwrap() as u32;
    assert!((south(&s, back) - source_south).abs() < 1e-6, "{} for {source_south}", south(&s, back));
    // A raster layer reaching the poles writes no vertices: nothing is said of 85.05°.
    let world_tif = {
        use base64::Engine;
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 45.0, pixel_height: -45.0 };
        let bands = (0..3).map(|b| (0..32).map(|i| ((i * 7 + b * 40) % 256) as f32).collect()).collect();
        let r = Raster::new("globe", 8, 4, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
        base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap())
    };
    let globe = s.run("layer.addDataBytes", &json!({"fileName": "globe.tif", "data": world_tif})).unwrap()["layer"].as_u64().unwrap();
    assert!(s.map().layer(globe as u32).unwrap().is_raster());
    let mark = s.notice_mark();
    let out = dir.join("globe.gpkg").display().to_string();
    s.run("share.exportLayer", &json!({"layer": globe, "path": out, "crs": "EPSG:3857"})).unwrap();
    assert!(said(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    // Streamed, the countries are counted as they're written a chunk at a time (to a GeoPackage),
    // whatever extent the source declares, and read whole (for a Shapefile), from their features.
    let gpkg = dir.join("countries.gpkg").display().to_string();
    s.run("share.exportLayer", &json!({"layer": "Countries", "path": gpkg, "crs": "EPSG:4326"})).unwrap();
    s.run("layer.addData", &json!({"path": gpkg, "stream": true, "name": "Streamed"})).unwrap();
    let notice = format!("{beyond} vertices of Streamed are beyond 85.05° north or south, and written at 85.05°, where Web Mercator ends");
    for file in ["streamed.gpkg", "streamed.shp"] {
        let out = dir.join(file).display().to_string();
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": "Streamed", "path": out, "crs": "EPSG:3857"})).unwrap();
        assert_eq!(said(&s, mark), [format!("{out}: {notice}")], "{:?}", s.notices_since(mark));
    }
    // The streamed layer holds its GeoPackage open (Windows won't delete it till it's closed).
    drop(s);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_cancelled_tool_leaves_the_map_as_it_was_and_says_so_in_the_history() {
    let mut s = world();
    let layers = s.map().layers.len();
    let before = serde_json::to_value(&s.map().layers).unwrap();
    let control = rustgis_analysis::control::Control::new();
    control.cancel();
    let params = json!({"input": "Cities", "field": "pop_max", "pixelSize": 5.0});
    let e = rustgis_engine::cmd::gp::run_tool_with(&mut s, "idwInterpolation", &params, &control).err().unwrap_or_default();
    assert!(e.starts_with("[error.operation-cancelled] IDW Interpolation was cancelled"), "{e}");
    assert_eq!(s.map().layers.len(), layers, "nothing was added");
    assert_eq!(serde_json::to_value(&s.map().layers).unwrap(), before, "no layer changed");
    let last = s.project.gp_history.last().map(|r| (r.ok, r.messages.clone()));
    assert_eq!(last, Some((false, vec![e])));
    // Nothing is read for it either: a missing file among its inputs isn't reached.
    let missing = std::env::temp_dir().join(format!("rustgis-no-such-{}.geojson", std::process::id()));
    let merge = json!({"inputs": [missing.display().to_string(), "Cities"]});
    let e = rustgis_engine::cmd::gp::run_tool_with(&mut s, "merge", &merge, &control).err().unwrap_or_default();
    assert_eq!(e, "[error.operation-cancelled] Merge was cancelled before it started");
    let cancelled_code = rustgis_data::error::ErrorCode::from_message(&e).map(|c| c.spec().id);
    // Not cancelled, the missing file is read, and that is what fails.
    let e = rustgis_engine::cmd::gp::run_tool(&mut s, "merge", &merge).err().unwrap_or_default();
    assert!(e.starts_with(&missing.display().to_string()), "{e}");
    // The same run, not cancelled, adds its raster.
    rustgis_engine::cmd::gp::run_tool(&mut s, "idwInterpolation", &params).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.map().layers.len(), layers + 1);
    assert_eq!(cancelled_code, Some("error.operation-cancelled"));
}

#[test]
fn a_direct_tool_cancelled_while_reading_inputs_or_holding_outputs_is_coded() {
    use rustgis_analysis::control::Control;
    use rustgis_data::error::ErrorCode;

    // Cancelled while reading inputs (env_rows inside map_inputs): look 1 is the pre-start
    // probe in execute, look 2 is the first progress check in env_rows.
    let mut s = world();
    let layers = s.map().layers.len();
    s.run("gp.env", &json!({"extent": [-180.0, -90.0, 180.0, 90.0]})).unwrap();
    let params = json!({"input": "Cities"});
    let control = Control::cancelled_at_look(2);
    let e = rustgis_engine::cmd::gp::run_tool_with(&mut s, "featureToPoint", &params, &control).unwrap_err();
    assert_eq!(e, "[error.operation-cancelled] Feature To Point was cancelled while it read its inputs");
    assert_eq!(ErrorCode::from_message(&e), Some(ErrorCode::OperationCancelled));
    assert_eq!(s.map().layers.len(), layers);

    // Cancelled while converting output into the project's coordinate system (hold_results).
    let mut plain = world();
    let plain_probe = Control::cancelled_at_look(u64::MAX);
    rustgis_engine::cmd::gp::run_tool_with(&mut plain, "featureToPoint", &params, &plain_probe).unwrap();
    let tool_looks = plain_probe.looked();

    let projected_world = || {
        let mut s = world();
        s.run("project.coordinateSystem", &json!({"crs": "EPSG:3857"})).unwrap();
        s
    };
    let mut projected = projected_world();
    let full_probe = Control::cancelled_at_look(u64::MAX);
    rustgis_engine::cmd::gp::run_tool_with(&mut projected, "featureToPoint", &params, &full_probe).unwrap();
    assert!(full_probe.looked() > tool_looks, "output conversion must check progress");

    let mut projected = projected_world();
    let layers = projected.map().layers.len();
    let hold_cancel = Control::cancelled_at_look(tool_looks + 1);
    let e = rustgis_engine::cmd::gp::run_tool_with(&mut projected, "featureToPoint", &params, &hold_cancel).unwrap_err();
    assert_eq!(e, "[error.operation-cancelled] Feature To Point was cancelled");
    assert_eq!(ErrorCode::from_message(&e), Some(ErrorCode::OperationCancelled));
    assert_eq!(projected.map().layers.len(), layers);

    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_engine::cmd::gp::{tool_complete, tool_start};
        let mut bg = projected_world();
        let bg_probe = Control::cancelled_at_look(u64::MAX);
        let run = tool_start(&mut bg, "featureToPoint", &params).unwrap();
        let id = run.id;
        let done = run.run(&bg_probe);
        let bg_looks = bg_probe.looked();
        tool_complete(&mut bg, id, done).unwrap();
        bg.run("gp.finish", &json!({"id": id})).unwrap();

        let mut bg = projected_world();
        let layers = bg.map().layers.len();
        let bg_cancel = Control::cancelled_at_look(bg_looks);
        let run = tool_start(&mut bg, "featureToPoint", &params).unwrap();
        let id = run.id;
        let done = run.run(&bg_cancel);
        tool_complete(&mut bg, id, done).unwrap();
        let e = bg.run("gp.finish", &json!({"id": id})).unwrap_err();
        assert_eq!(e, "[error.operation-cancelled] Feature To Point was cancelled");
        assert_eq!(ErrorCode::from_message(&e), Some(ErrorCode::OperationCancelled));
        assert_eq!(bg.map().layers.len(), layers);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn built_in_tools_run_off_the_session() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::gp::{tool_abandon, tool_complete, tool_start, tool_waiting};
    fn sends<T: Send>(_: &T) {}
    let mut s = world();
    // Started: what it reads is taken now; it runs elsewhere while the project goes on.
    let run = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    assert_eq!(run.tool, "buffer");
    sends(&run);
    let id = run.id;
    assert!(tool_waiting(&s, id));
    let made = std::thread::spawn(move || run.run(&Control::new()));
    s.run("layer.remove", &json!({"layer": "Cities"})).unwrap();
    let done = made.join().unwrap();
    tool_complete(&mut s, id, done).unwrap();
    // Applied as gp.run applies a run: its layer, its history, undo.
    let before = s.map().layers.len();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    assert_eq!(s.map().layers.len(), before + 1);
    let h = s.project.gp_history.last().unwrap();
    assert!(h.ok && h.tool == "Buffer" && h.params["input"] == "Cities", "{h:?}");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layers.len(), before);
    // Cancelled before it starts (a cancel while it runs is the analysis crate's test): it fails,
    // saying so, and adds nothing (a failed command leaves the project as it was, as a failed
    // gp.run does).
    let mut s = world();
    let layers = s.map().layers.len();
    let run = tool_start(&mut s, "idwInterpolation", &json!({"input": "Cities", "field": "pop_max", "pixelSize": 5.0})).unwrap();
    let control = Control::new();
    control.cancel();
    let id = run.id;
    let done = run.run(&control);
    tool_complete(&mut s, id, done).unwrap();
    let e = s.run("gp.finish", &json!({"id": id})).unwrap_err();
    assert_eq!(e, "[error.operation-cancelled] IDW Interpolation was cancelled before it started");
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&e).map(|c| c.spec().id), Some("error.operation-cancelled"));
    assert_eq!(s.map().layers.len(), layers);
    // Inputs it can't read fail its run, in the history, rather than its start.
    let missing = std::env::temp_dir().join(format!("rustgis-no-such-bg-{}.geojson", std::process::id()));
    let run = tool_start(&mut s, "merge", &json!({"inputs": [missing.display().to_string(), "Cities"]})).unwrap();
    let id = run.id;
    let done = run.run(&Control::new());
    tool_complete(&mut s, id, done).unwrap();
    let e = s.run("gp.finish", &json!({"id": id})).unwrap_err();
    assert!(e.starts_with(&missing.display().to_string()), "{e}");
    // Parameters are checked when it starts; plugin tools start their own way; a run completes once.
    assert!(tool_start(&mut s, "buffer", &json!({})).err().unwrap().contains("required"));
    assert!(tool_start(&mut s, "plugin:none/x", &json!({})).err().unwrap().contains("no tool"));
    let again = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    let id = again.id;
    tool_complete(&mut s, id, again.run(&Control::new())).unwrap();
    let late = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    let done = late.run(&Control::new());
    assert!(tool_complete(&mut s, id, done).unwrap_err().contains("dropped"), "completed once");
    s.run("gp.finish", &json!({"id": id})).unwrap();
    // A run whose map is no longer the active one adds nothing to the one that is, and says so.
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    s.project.active_map = 0;
    let run = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    s.project.active_map = 1;
    let layers = s.map().layers.len();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    let e = s.run("gp.finish", &json!({"id": id})).unwrap_err();
    assert!(e.contains("no longer the active one"), "{e}");
    assert_eq!(s.map().layers.len(), layers);
    // A standalone table belongs to the project, so its owned result can land while another map is in view.
    s.project.active_map = 0;
    let run = tool_start(&mut s, "summaryStatistics", &json!({"input":"Cities","field":"pop_max"})).unwrap();
    s.project.active_map = 1;
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    let made = s.run("gp.finish", &json!({"id":id})).unwrap();
    assert_eq!(made["table"], "Cities_Statistics");
    assert!(s.project.tables.iter().any(|t| t.dataset.name == "Cities_Statistics"));
    assert_eq!(s.map().layers.len(), layers);
    // A tool that rewrites its layer applies when the layer is as it read it, and is refused when
    // it was edited meanwhile, even only in its fields (the rows, however many, aren't compared).
    let mut s = world();
    let run = tool_start(&mut s, "calculateGeometry", &json!({"input": "Countries"})).unwrap();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    // Renamed meanwhile, the layer it read is updated, under its new name.
    let run = tool_start(&mut s, "calculateGeometry", &json!({"input": "Countries"})).unwrap();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    let nations = s.map().layer_by_name("Nations").unwrap();
    assert_eq!(nations.dataset.name, "Nations");
    s.run("layer.rename", &json!({"layer": "Nations", "name": "Countries"})).unwrap();
    let run = tool_start(&mut s, "calculateGeometry", &json!({"input": "Countries"})).unwrap();
    let countries = s.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap();
    countries.dataset.fields[0].name = "renamed".into();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    let e = s.run("gp.finish", &json!({"id": id})).unwrap_err();
    assert!(e.contains("changed while"), "{e}");
    // Opening another project drops its runs; one whose thread couldn't start is forgotten.
    let run = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    s.run("project.new", &Value::Null).unwrap();
    assert!(!tool_waiting(&s, run.id));
    let mut s = world();
    let run = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    tool_abandon(&mut s, run.id);
    assert!(!tool_waiting(&s, run.id));
}

#[test]
fn validate_topology_says_which_checks_are_incomplete() {
    // A line 11 m from the North Pole winding round it some 19,000 times is measured coarsely, so
    // Must Not Have Dangles is incomplete and the validation says so; a plain line, nothing (#1033).
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let c = Coord::new;
    for (to, warned) in [(7_000_000.0, true), (1.0, false)] {
        let mut s = new_session(Project::default());
        let mut paths = Dataset::new("Paths", GeometryType::Polyline, vec![]);
        paths.push(Some(Geometry::Line(vec![vec![c(0.0, 89.9999), c(to, 89.9999)]])), vec![]);
        s.map_mut().add_dataset(paths);
        s.run("topology.rules", &json!({"add": {"rule": "mustNotHaveDangles", "layer": "Paths"}})).unwrap();
        let mark = s.notice_mark();
        let v = s.run("topology.validate", &Value::Null).unwrap();
        assert_eq!(v["incomplete"].as_array().map(Vec::len), Some(usize::from(warned)), "{v}");
        let said = s
            .notices_since(mark)
            .iter()
            .any(|n| n.text.contains("topology rule(s) weren't checked completely") && n.text.contains("Must Not Have Dangles"));
        assert_eq!(said, warned, "{:?}", s.notices_since(mark));
    }
}

#[test]
fn must_be_covered_by_says_which_polygons_it_left_out_at_a_pole() {
    // Around the South Pole, a cap from 20°E round to 10°E and the 10° between written a
    // billion degrees on: the check at the pole can't use that one, reports the point there and
    // warns why; with a whole cap it says nothing of the kind (#1033).
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let c = Coord::new;
    let ring = |w: f64, e: f64| Geometry::Polygon(vec![vec![vec![c(w, -85.0), c(e, -85.0), c(e, -90.0), c(w, -90.0), c(w, -85.0)]]]);
    for (caps, warned) in [(vec![ring(20.0, 370.0), ring(1e9 + 90.0, 1e9 + 100.0)], true), (vec![ring(-180.0, 180.0)], false)] {
        let mut s = new_session(Project::default());
        let mut by = Dataset::new("Caps", GeometryType::Polygon, vec![]);
        for g in caps {
            by.push(Some(g), vec![]);
        }
        let mut pts = Dataset::new("Pole", GeometryType::Point, vec![]);
        pts.push(Some(Geometry::Point(c(0.0, -90.0))), vec![]);
        s.map_mut().add_dataset(by);
        s.map_mut().add_dataset(pts);
        s.run("topology.rules", &json!({"add": {"rule": "mustBeCoveredBy", "layer": "Pole", "by": "Caps"}})).unwrap();
        let mark = s.notice_mark();
        let v = s.run("topology.validate", &Value::Null).unwrap();
        assert_eq!(v["errors"], u64::from(warned));
        assert_eq!(v["incomplete"].as_array().map(Vec::len), Some(usize::from(warned)));
        let said = s.notices_since(mark).iter().any(|n| {
            n.text.contains("Features not checked completely") && n.text.contains("Must Be Covered By on 'Pole': 1 feature(s) of 'Caps'")
        });
        assert_eq!(said, warned, "{:?}", s.notices_since(mark));
    }
}

/// A line with a vertex that isn't a number isn't checked completely by Must Not Self-Intersect,
/// and the validation says so in words that fit a line, not only a polygon at a pole; a whole line,
/// nothing.
#[test]
fn must_not_self_intersect_says_which_lines_it_left_out() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let c = Coord::new;
    for (middle, warned) in [(c(f64::NAN, 1.0), true), (c(1.0, 1.0), false)] {
        let mut s = new_session(Project::default());
        let mut lines = Dataset::new("Roads", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), middle, c(2.0, 0.0)]])), vec![]);
        s.map_mut().add_dataset(lines);
        s.run("topology.rules", &json!({"add": {"rule": "mustNotSelfIntersect", "layer": "Roads"}})).unwrap();
        let mark = s.notice_mark();
        s.run("topology.validate", &Value::Null).unwrap();
        let said = s.notices_since(mark).iter().any(|n| {
            n.text.contains("Features not checked completely (a coordinate missing or infinite")
                && n.text.contains("Must Not Self-Intersect on 'Roads': 1 feature(s) of 'Roads'")
        });
        assert_eq!(said, warned, "{:?}", s.notices_since(mark));
    }
}

/// A layout's PDF sets its text in its faces, embedded as subsets (#1815): a layout text and a
/// map's labels come out as Type 0 fonts over CID fonts, their text read back through each font's
/// map; `"pdf": {"text": "outlines"}` keeps the Type 3 outlines, and anything else is refused.
#[test]
fn a_layout_pdf_sets_its_text_in_its_fonts() {
    let mut s = world();
    s.run("labels.field", &json!({"layer": "Countries", "field": "name"})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "text", "text": "Ocupação do solo"})).unwrap();
    let path = std::env::temp_dir().join(format!("rustgis-fonts-{}.pdf", std::process::id()));
    // Removed however the test ends.
    struct Removed(std::path::PathBuf);
    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _removed = Removed(path.clone());
    let export = |s: &mut Session, p: Value| {
        let mark = s.notice_mark();
        let mut p = p;
        p["path"] = json!(path);
        p["dpi"] = json!(72);
        s.run("layout.export", &p).map(|_| {
            let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            (String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned(), said)
        })
    };
    let (pdf, said) = export(&mut s, json!({})).unwrap();
    assert!(pdf.contains("/Subtype /Type0") && pdf.contains("/Encoding /Identity-H"), "{said:?}");
    assert!(pdf.contains("/Subtype /CIDFontType2") || pdf.contains("/Subtype /CIDFontType0"));
    // Every face embedded, except where the bold title is a variable system font drawn at its
    // semibold weight (macOS's SF, #1922): an instance its file doesn't hold stays outlines, and
    // says so. The notice lists each face as "face (why)": every one it counts is such an
    // instance, and outlines come with it.
    let outlined: Vec<&String> = said.iter().filter(|t| t.contains("as outlines")).collect();
    for t in &outlined {
        let n: usize = t.split("sets the text of ").nth(1).and_then(|r| r.split(' ').next()).and_then(|n| n.parse().ok()).unwrap_or(0);
        let instances = t.matches("(it is drawn at another weight or width than its file's default)").count();
        assert!(n > 0 && instances == n, "{said:?}");
    }
    assert_eq!(pdf.contains("/Subtype /Type3"), !outlined.is_empty(), "every face embedded: {said:?}");
    // The text read back: the title's and the labels' characters are in the fonts' maps.
    let raw = std::fs::read(&path).unwrap();
    let maps: String = raw
        .windows(8)
        .enumerate()
        .filter(|(_, w)| w == b"\nstream\n")
        .filter_map(|(i, _)| miniz_oxide::inflate::decompress_to_vec_zlib(&raw[i + 8..]).ok())
        .map(|d| String::from_utf8_lossy(&d).into_owned())
        .filter(|d| d.contains("<0000> <FFFF>"))
        .collect();
    for ch in ['O', 'ç', 'ã'] {
        assert!(maps.contains(&format!("> <{:04X}>", ch as u32)), "{ch}");
    }
    let (outlines, said) = export(&mut s, json!({"pdf": {"text": "outlines"}})).unwrap();
    assert!(outlines.contains("/Subtype /Type3") && !outlines.contains("/Type0"), "{said:?}");
    export(&mut s, json!({"pdf": {"text": "fonts"}})).unwrap();
    assert!(std::fs::read(&path).unwrap() == raw, "\"fonts\" is the default, byte for byte");
    for bad in
        [json!({"pdf": {"text": "curves"}}), json!({"pdf": "outlines"}), json!({"pdf": {"text": 1}}), json!({"pdf": {"txt": "outlines"}})]
    {
        let err = export(&mut s, bad.clone()).unwrap_err();
        let said = ["\"fonts\" or \"outlines\"", "fonts\"|\"outlines", "pdf has no key \"txt\": its keys are layers, text"];
        assert!(said.iter().any(|s| err.contains(s)), "{bad}: {err}");
    }
}

/// A downloaded GRIB file is read off the frame, as a PDF's page is drawn: by its name, or by its
/// first bytes when the address has none; never as a scan.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_grib_download_is_read_off_the_frame() {
    use rustgis_engine::cmd::raster::download_page;
    let asked = json!({"url": "x"});
    // A GRIB1 message of 52 octets: "GRIB", its length, its edition.
    let message = b"GRIB\0\0\x34\x01";
    let found = download_page("https://example.org/bam/PREC.grb", &asked, message);
    assert_eq!(found, Some(("PREC.grb".to_string(), None, true, false)));
    let (sniffed, ..) = download_page("https://example.org/record?id=7", &asked, message).unwrap();
    assert!(rustgis_data::raster::grib::is_grib_name(&sniffed), "{sniffed}");
    assert!(download_page("https://example.org/PREC.grb", &json!({"as": "scan"}), message).is_none());
    assert!(download_page("https://example.org/a.tif", &asked, message).is_none());
}

/// Each page of a map series is georeferenced with its own view, not the first page's (#1191).
#[test]
fn a_map_series_pdf_georeferences_each_page_with_its_view() {
    let mut s = world();
    s.run("map.projection", &json!({"type": "EPSG:3857"})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let pages = s.run("layout.series", &json!({"layer": "Lakes", "nameField": "name"})).unwrap()["pages"].as_u64().unwrap();
    let path = std::env::temp_dir().join(format!("rustgis-geopdf-series-{}.pdf", std::process::id()));
    s.run("layout.export", &json!({"path": path, "dpi": 36})).unwrap();
    let pdf = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
    let _ = std::fs::remove_file(&path);
    let gpts: Vec<&str> = pdf.split("/GPTS [").skip(1).filter_map(|r| r.split(']').next()).collect();
    assert_eq!(gpts.len() as u64, pages, "one viewport a page");
    let mut distinct = gpts.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), gpts.len(), "no page has another's corners");
}

/// A PDF RustGIS wrote is added back as a raster (#2336): a GeoPDF where its map frame's corners
/// put it, a map series page by page with the others named and the page kept when the project
/// opens again, and a PDF without coordinates as a scan to georeference. `"as": "scan"` sets a
/// GeoPDF's coordinates aside. (The tests read with `rustgis-data`'s `pdf` feature.)
#[test]
fn a_pdf_is_added_back_as_a_raster() {
    let mut s = world();
    s.run("map.projection", &json!({"type": "EPSG:3857"})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let pages = s.run("layout.series", &json!({"layer": "Lakes", "nameField": "name"})).unwrap()["pages"].as_u64().unwrap();
    assert!(pages > 2, "{pages}");
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-pdf-read-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let (series, single, plain) = (dir.0.join("series.pdf"), dir.0.join("single.pdf"), dir.0.join("plain.pdf"));
    // Without PDF layers, which open as a group of their own (#3442).
    let no_layers = json!({"layers": false});
    s.run("layout.export", &json!({"path": series, "dpi": 36, "pdf": no_layers})).unwrap();
    s.run("layout.export", &json!({"path": single, "dpi": 36, "allPages": false, "pdf": no_layers})).unwrap();
    s.run("layout.export", &json!({"path": plain, "dpi": 36, "allPages": false, "georeference": false, "pdf": no_layers})).unwrap();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().clone();
    let added = |s: &mut Session, p: Value| {
        let mark = s.notice_mark();
        let r = s.run("layer.addData", &p).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        let data = l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
        (l.name.clone(), data.georeferenced, data.crs.epsg(), data.extent(), said)
    };
    // Each page lies where its frame's corners (its /GPTS, latitude then longitude) put it: the
    // raster takes them in, and spans the page as the frame spans its part of it.
    let pdf = String::from_utf8_lossy(&std::fs::read(&series).unwrap()).into_owned();
    let gpts: Vec<&str> = pdf.split("/GPTS [").skip(1).filter_map(|r| r.split(']').next()).collect();
    let on_its_corners = |s: &Session, page: usize, e: rustgis_geom::Extent| {
        let n: Vec<f64> = gpts[page].split_whitespace().map(|v| v.parse().unwrap()).collect();
        let corners: Vec<rustgis_geom::Coord> =
            n.chunks(2).map(|c| s.map().to_map(rustgis_geom::Coord::new(c[1], c[0])).unwrap()).collect();
        let map = |c: rustgis_geom::Coord| s.map().to_map(c).unwrap();
        let (lo, hi) = (map(rustgis_geom::Coord::new(e.min_x, e.min_y)), map(rustgis_geom::Coord::new(e.max_x, e.max_y)));
        let (west, east) = (corners.iter().map(|c| c.x).fold(f64::MAX, f64::min), corners.iter().map(|c| c.x).fold(f64::MIN, f64::max));
        let slack = (east - west) * 0.01;
        for c in &corners {
            assert!(c.x > lo.x - slack && c.x < hi.x + slack && c.y > lo.y - slack && c.y < hi.y + slack, "page {}: {c:?}", page + 1);
        }
        let ratio = (hi.x - lo.x) / (east - west) / (297.0 / frame.w);
        assert!((ratio - 1.0).abs() < 0.02, "page {}: {ratio}", page + 1);
    };
    {
        let (name, placed, epsg, first, said) = added(&mut s, json!({"path": series}));
        assert_eq!((name.as_str(), placed, epsg), ("series page 1", true, 3857));
        assert!(said.iter().any(|t| t.contains(&format!("it has {} more pages (2, 3", pages - 1))), "{said:?}");
        on_its_corners(&s, 0, first);
        let (name, placed, _, second, _) = added(&mut s, json!({"path": series, "layer": "2"}));
        assert_eq!((name.as_str(), placed), ("series page 2", true));
        on_its_corners(&s, 1, second);
        // One page: named as the file, nothing said of other pages or other frames.
        let (name, placed, _, _, said) = added(&mut s, json!({"path": single}));
        assert_eq!((name.as_str(), placed), ("single", true));
        assert!(!said.iter().any(|t| t.contains("more pages") || t.contains("map frames")), "{said:?}");
        // Without coordinates, or asked for as one: a scan to georeference.
        let (_, placed, ..) = added(&mut s, json!({"path": plain}));
        assert!(!placed);
        let (_, placed, ..) = added(&mut s, json!({"path": single, "as": "scan"}));
        assert!(!placed);
        assert!(s.run("layer.addData", &json!({"path": series, "layer": "999"})).unwrap_err().contains(&format!("from 1 to {pages}")));
        // A page given as a number is the same page; anything else is refused, not page 1.
        let (_, _, _, numbered, _) = added(&mut s, json!({"path": series, "layer": 2, "name": "numbered"}));
        assert_eq!(numbered, second);
        assert!(s.run("layer.addData", &json!({"path": series, "layer": [2]})).unwrap_err().contains("isn't a page number"));
        // A download's page, drawn off the frame by the app, is added as drawn.
        let bytes = std::fs::read(&series).unwrap();
        let url = "https://example.org/maps/atlas.pdf";
        let asked = json!({"url": url, "layer": "2"});
        let (name, page, place, layers) = rustgis_engine::cmd::raster::download_page(url, &asked, &bytes).unwrap();
        assert_eq!((name.as_str(), page.as_deref(), place), ("atlas.pdf", Some("2"), true));
        assert!(rustgis_engine::cmd::raster::download_page("https://example.org/a.tif", &asked, &bytes).is_none());
        // An address without a file name: a PDF by its contents.
        let (sniffed, ..) = rustgis_engine::cmd::raster::download_page("https://example.org/download?id=42", &asked, &bytes).unwrap();
        assert!(rustgis_data::raster::is_pdf_name(&sniffed), "{sniffed}");
        let drawn = rustgis_engine::cmd::raster::read_download_shared_page(
            &name,
            std::sync::Arc::new(bytes.clone()),
            page.as_deref(),
            place,
            layers,
            None,
            &Default::default(),
        )
        .unwrap();
        let id = s.download_started();
        assert!(s.download_landed_page(id, bytes, name, &asked, drawn));
        let r = s.run("layer.addDownload", &json!({"id": id, "url": url, "layer": "2"})).unwrap();
        let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        assert_eq!((l.name.as_str(), l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().extent()), ("atlas page 2", second));
        // Uploaded (or downloaded) contents read alike.
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&single).unwrap());
        let r = s.run("layer.addDataBytes", &json!({"fileName": "upload.pdf", "data": data})).unwrap();
        let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        assert!(l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().georeferenced, "{}", l.name);
        let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&series).unwrap());
        let r = s.run("layer.addDataBytes", &json!({"fileName": "pages.pdf", "data": data, "layer": 2})).unwrap();
        let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        assert_eq!((l.name.as_str(), l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().extent()), ("pages page 2", second));
        // Saved and opened again, page 2 is still page 2.
        let rgis = dir.0.join("pages.rgis");
        s.run("project.saveAs", &json!({"path": rgis.display().to_string()})).unwrap();
        let mut t = new_session(Project::default());
        t.run("project.open", &json!({"path": rgis.display().to_string()})).unwrap();
        // The file's page 2, and the uploaded copy's.
        for name in ["series page 2", "pages page 2"] {
            let page2 = t.map().layers.iter().find(|l| l.name == name).unwrap();
            let data = page2.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
            assert_eq!(data.extent(), second, "{name}");
        }
    }
}

/// A PDF with layers uploaded or downloaded opens as a group of them too, read again from its
/// copy: the downloaded one drawn off the frame by the app, as a page without layers is (#3442).
#[test]
fn an_uploaded_or_downloaded_pdf_with_layers_is_added_as_a_group_of_them() {
    use base64::Engine;
    let mut s = world();
    // A small page: the reader draws each layer at 150 dpi, so an A4 page costs a minute of tests.
    s.run("layout.new", &json!({"width": 50, "height": 50, "template": "map"})).unwrap();
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-pdf-layers-bytes-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("camadas.pdf");
    s.run("layout.export", &json!({"path": path, "dpi": 36})).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    // Each layer as the file's are, read from the copy.
    type Kept = (String, rustgis_geom::Extent, usize, Option<String>, Option<String>, bool);
    let kept = |t: &Session, id: u32| -> Kept {
        let l = t.map().layer(id).unwrap();
        let r = l.raster.as_ref().unwrap();
        let d = r.preview_ok("test fixture").unwrap();
        (l.name.clone(), d.extent(), d.band_count(), r.file_name.clone(), r.subdataset.clone(), l.visible)
    };
    let ids = |r: &Value| -> Vec<u32> { r["layers"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect() };
    let mut t = new_session(Project::default());
    let mut f = new_session(Project::default());
    let from_file = ids(&f.run("layer.addData", &json!({"path": path})).unwrap());
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let mark = t.notice_mark();
    let r = t.run("layer.addDataBytes", &json!({"fileName": "enviado.pdf", "data": data})).unwrap();
    let said: Vec<String> = t.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    let uploaded = ids(&r);
    assert_eq!(uploaded.len(), from_file.len(), "{r}");
    let group = t.map().groups.iter().find(|g| Some(u64::from(g.id)) == r["group"].as_u64()).unwrap();
    assert_eq!(group.name, "enviado");
    assert!(said.iter().any(|t| t.starts_with(&format!("enviado: added {} PDF layers (", uploaded.len()))), "{said:?}");
    let layers: Vec<Kept> = uploaded.iter().map(|id| kept(&t, *id)).collect();
    for ((n, e, b, file, sub, v), id) in layers.iter().zip(&from_file) {
        let (fname, fe, fb, _, fsub, fv) = kept(&f, *id);
        assert_eq!((n, e, b, file.as_deref(), sub, v), (&fname, &fe, &fb, Some("enviado.pdf"), &fsub, &fv));
    }
    // As one picture when asked.
    let r = t.run("layer.addDataBytes", &json!({"fileName": "enviado.pdf", "data": data, "pdfLayers": false})).unwrap();
    assert_eq!((r["bands"].as_u64(), r.get("group")), (Some(3), None));
    // Saved and opened again: the same layers, from the copy the project keeps, kept once (an
    // older RustGIS refuses the project by name rather than leave the other layers empty).
    let rgis = dir.0.join("enviado.rgis");
    t.run("project.saveAs", &json!({"path": rgis.display().to_string()})).unwrap();
    let saved = std::fs::read_to_string(&rgis).unwrap();
    assert_eq!(saved.matches(&data).count(), 2, "one copy for the group's {} layers, one for the picture", uploaded.len());
    assert!(saved.len() < 3 * data.len(), "{} bytes for a {}-byte PDF", saved.len(), data.len());
    let saved: Value = serde_json::from_str(&saved).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!("raster-shared-files")), "{}", saved["requires"]);
    let mut u = new_session(Project::default());
    u.run("project.open", &json!({"path": rgis.display().to_string()})).unwrap();
    for before in &layers {
        let l = u.map().layers.iter().find(|l| l.name == before.0).unwrap_or_else(|| panic!("no {}", before.0));
        assert_eq!(&kept(&u, l.id), before);
    }
    // A download: its layers read off the frame by the app, and added as read.
    let url = "https://example.org/mapas/baixado.pdf";
    let asked = json!({"url": url});
    let (name, page, place, layers_wanted) = rustgis_engine::cmd::raster::download_page(url, &asked, &bytes).unwrap();
    assert!(place && layers_wanted);
    let (.., one) = rustgis_engine::cmd::raster::download_page(url, &json!({"url": url, "pdfLayers": false}), &bytes).unwrap();
    assert!(!one);
    let read = rustgis_engine::cmd::raster::read_download_shared_page(
        &name,
        std::sync::Arc::new(bytes.clone()),
        page.as_deref(),
        place,
        layers_wanted,
        None,
        &Default::default(),
    )
    .unwrap();
    let mut d = new_session(Project::default());
    let id = d.download_started();
    assert!(d.download_landed_page(id, bytes.clone(), name, &asked, read));
    let r = d.run("layer.addDownload", &json!({"id": id, "url": url})).unwrap();
    let downloaded = ids(&r);
    assert_eq!(downloaded.len(), from_file.len(), "{r}");
    let group = d.map().groups.iter().find(|g| Some(u64::from(g.id)) == r["group"].as_u64()).unwrap();
    assert_eq!(group.name, "baixado");
    assert!(downloaded.iter().all(|id| kept(&d, *id).3.as_deref() == Some("baixado.pdf")));
}

/// A frame drawn over another (an inset on the main map) is cut out of the other's viewport, so
/// that a reader shows the main map's coordinates around the inset and not in it: none there when
/// the inset is left out of georeferencing (tilted), the inset's own when it isn't (#1191). No two
/// viewports overlap, and none goes without coordinates, which Acrobat Reader doesn't take.
#[test]
fn a_frame_drawn_over_another_is_cut_out_of_its_viewport() {
    let mut s = world();
    s.run("map.projection", &json!({"type": "EPSG:31983"})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().clone();
    s.run("layout.update", &json!({"element": frame.id, "center": [-45.0, -20.0], "scale": 2_000_000.0})).unwrap();
    // The inset shows the main map's place, as it is once moved there.
    let mut inset = s.project.layouts[0].elements.iter().find(|e| e.id == frame.id).unwrap().clone();
    inset.id = 9_001;
    inset.name = "Inset".into();
    (inset.x, inset.y, inset.w, inset.h) = (frame.x + 10.0, frame.y + 10.0, 40.0, 30.0);
    if let rustgis_map::layout::ElementKind::MapFrame { pitch, .. } = &mut inset.kind {
        *pitch = 30.0;
    }
    s.project.layouts[0].elements.push(inset);
    let inside = |v: &rustgis_render::pdf::Viewport, (x, y): (f64, f64)| {
        let [vx, vy, w, h] = v.rect_mm;
        x > vx && x < vx + w && y > vy && y < vy + h
    };
    let (in_inset, beside) = ((frame.x + 30.0, frame.y + 25.0), (frame.x + 5.0, frame.y + 5.0));
    let geo = rustgis_render::layout::frame_viewports(&s.project.layouts[0], &s.project.maps, 72.0);
    assert_eq!(geo.left_out.len(), 1, "{:?}", geo.left_out);
    assert_eq!(geo.viewports.len(), 4, "the main frame around the inset: above, below, left and right of it");
    assert!(geo.viewports.iter().all(|v| v.name == frame.name && v.measure.projected));
    assert!(!geo.viewports.iter().any(|v| inside(v, in_inset)) && geo.viewports.iter().any(|v| inside(v, beside)));
    // No two overlap.
    for (i, a) in geo.viewports.iter().enumerate() {
        for b in &geo.viewports[i + 1..] {
            let ([ax, ay, aw, ah], [bx, by, bw, bh]) = (a.rect_mm, b.rect_mm);
            let apart = ax + aw <= bx + 1e-9 || bx + bw <= ax + 1e-9 || ay + ah <= by + 1e-9 || by + bh <= ay + 1e-9;
            assert!(apart, "{:?} {:?}", a.rect_mm, b.rect_mm);
        }
    }
    let area: f64 = geo.viewports.iter().map(|v| v.rect_mm[2] * v.rect_mm[3]).sum();
    let whole = frame.w * frame.h - 40.0 * 30.0;
    assert!((area - whole).abs() < 0.02 * whole, "{area} {whole}");
    // Where the main map's pieces meet, they give the same place: the band above the inset ends
    // where the strip left of it starts.
    let (top, left) = (&geo.viewports[0], &geo.viewports[2]);
    let (a, b) = (top.measure.corners[3], left.measure.corners[0]);
    assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9, "{a:?} {b:?}");
    // An inset that is georeferenced has its own viewport, drawn last, over no other.
    let inset = s.project.layouts[0].elements.iter_mut().find(|e| e.id == 9_001).unwrap();
    if let rustgis_map::layout::ElementKind::MapFrame { pitch, .. } = &mut inset.kind {
        *pitch = 0.0;
    }
    let geo = rustgis_render::layout::frame_viewports(&s.project.layouts[0], &s.project.maps, 72.0);
    let names: Vec<&str> = geo.viewports.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, [frame.name.as_str(), frame.name.as_str(), frame.name.as_str(), frame.name.as_str(), "Inset"], "{:?}", geo.left_out);
    assert!(geo.left_out.is_empty() && inside(&geo.viewports[4], in_inset));
    // Exactly the frame without the inset, as both are placed on the page: the pieces fill the
    // frame's box less the inset's, none reaches into the inset, and none overlaps another (above).
    let [ix, iy, iw, ih] = geo.viewports[4].rect_mm;
    let main = &geo.viewports[..4];
    let (x0, y0) = main.iter().fold((f64::MAX, f64::MAX), |(x, y), v| (x.min(v.rect_mm[0]), y.min(v.rect_mm[1])));
    let (x1, y1) =
        main.iter().fold((f64::MIN, f64::MIN), |(x, y), v| (x.max(v.rect_mm[0] + v.rect_mm[2]), y.max(v.rect_mm[1] + v.rect_mm[3])));
    let area: f64 = main.iter().map(|v| v.rect_mm[2] * v.rect_mm[3]).sum();
    assert!((area - ((x1 - x0) * (y1 - y0) - iw * ih)).abs() < 1e-6, "{area}");
    for v in main {
        let [vx, vy, vw, vh] = v.rect_mm;
        assert!(vx + vw <= ix + 1e-9 || ix + iw <= vx + 1e-9 || vy + vh <= iy + 1e-9 || iy + ih <= vy + 1e-9, "{:?}", v.rect_mm);
    }
    // Their box is the frame's own, as it is placed with nothing over it.
    s.project.layouts[0].elements.iter_mut().find(|e| e.id == 9_001).unwrap().visible = false;
    let alone = rustgis_render::layout::frame_viewports(&s.project.layouts[0], &s.project.maps, 72.0);
    let [fx, fy, fw, fh] = alone.viewports[0].rect_mm;
    assert_eq!(alone.viewports.len(), 1);
    assert!([x0 - fx, y0 - fy, x1 - (fx + fw), y1 - (fy + fh)].iter().all(|d| d.abs() < 1e-9), "{:?}", (x0, y0, x1, y1));
    // A round inset over it is left out, and said: its box would give its places around the circle,
    // where the page shows the main map. The main map is still cut around that box.
    let inset = s.project.layouts[0].elements.iter_mut().find(|e| e.id == 9_001).unwrap();
    inset.visible = true;
    if let rustgis_map::layout::ElementKind::MapFrame { shape, .. } = &mut inset.kind {
        *shape = rustgis_map::layout::FrameShape::Circle;
    }
    let round = rustgis_render::layout::frame_viewports(&s.project.layouts[0], &s.project.maps, 72.0);
    assert!(round.viewports.iter().all(|v| v.name == frame.name) && round.viewports.len() == 4, "{:?}", round.left_out);
    assert!(round.left_out.iter().any(|(id, _, why)| *id == 9_001 && why.contains("isn't a rectangle")), "{:?}", round.left_out);
    // Covered all over by a frame drawn over it, it has no viewport, and that is said.
    let over = s.project.layouts[0].elements.iter_mut().find(|e| e.id == 9_001).unwrap();
    (over.visible, over.x, over.y, over.w, over.h) = (true, frame.x - 1.0, frame.y - 1.0, frame.w + 2.0, frame.h + 2.0);
    let covered = rustgis_render::layout::frame_viewports(&s.project.layouts[0], &s.project.maps, 72.0);
    assert!(covered.viewports.iter().all(|v| v.name == "Inset"), "{:?}", covered.viewports.len());
    assert!(
        covered.left_out.contains(&(frame.id, frame.name.clone(), "the frames drawn over it cover all of it")),
        "{:?}",
        covered.left_out
    );
}

#[test]
fn layer_invert_ramp_reverses_the_class_colors() {
    // #1355: Invert Color Ramp reverses the order of a layer's class colours.
    let mut s = world();
    let colors = |s: &Session| -> Vec<rustgis_map::Rgba> {
        match &s.map().layer_by_name("Countries").unwrap().renderer {
            rustgis_map::Renderer::Graduated { symbols, .. } => symbols.iter().map(|y| y.fill).collect(),
            rustgis_map::Renderer::Unique { classes, .. } => classes.iter().map(|c| c.1.fill).collect(),
            _ => vec![],
        }
    };
    // A single symbol has no color scheme to invert.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "single"})).unwrap();
    assert!(s.run("layer.invertRamp", &json!({"layer": "Countries"})).is_err());
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 5})).unwrap();
    let before = colors(&s);
    assert_eq!(before.len(), 5);
    let mark = s.notice_mark();
    s.run("layer.invertRamp", &json!({"layer": "Countries"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "nothing was left as it was, so nothing is said: {:?}", s.notices_since(mark));
    let mut reversed = before.clone();
    reversed.reverse();
    assert_eq!(colors(&s), reversed);
    // Twice is the original; one undo step undoes one inversion.
    s.run("layer.invertRamp", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(colors(&s), before);
    s.run("layer.invertRamp", &json!({"layer": "Countries"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(colors(&s), before);
    // Unique Values too.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "income_grp"})).unwrap();
    let before = colors(&s);
    s.run("layer.invertRamp", &json!({"layer": "Countries"})).unwrap();
    let mut reversed = before.clone();
    reversed.reverse();
    assert_eq!(colors(&s), reversed);
    assert!(s.run("layer.invertRamp", &json!({"layer": "Nope"})).is_err());

    // A colour set by hand travels with the reversal, and each polygon fill keeps its own opacity.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 5})).unwrap();
    s.run("layer.classStyle", &json!({"layer": "Countries", "index": 0, "color": "#11223344"})).unwrap();
    let before = colors(&s);
    s.run("layer.invertRamp", &json!({"layer": "Countries"})).unwrap();
    let after = colors(&s);
    assert_eq!(after.len(), 5);
    assert_eq!(after[4].with_alpha(0), before[0].with_alpha(0), "the edited colour moved to the other end");
    assert_eq!(after[4].a(), before[4].a(), "a fill keeps its own opacity");
    assert_eq!(after[0].a(), before[0].a());
    assert_eq!(before[0].a(), 0x44);

    // A class drawn with a stack of fills of its own is drawn instead of its symbol, so the
    // reversal can't reach it: it keeps its fills, and the command says so.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 5})).unwrap();
    s.run("layer.fillLayers", &json!({"layer": "Countries", "index": 0, "fills": [{"color": "#FF0000", "pattern": "solid"}]})).unwrap();
    let own = |s: &Session| match &s.map().layer_by_name("Countries").unwrap().renderer {
        rustgis_map::Renderer::Graduated { class_fills, .. } => class_fills.clone(),
        _ => Default::default(),
    };
    let mark = s.notice_mark();
    let before = colors(&s);
    let fills_before = own(&s);
    assert_eq!(fills_before.keys().copied().collect::<Vec<_>>(), vec![0]);
    s.run("layer.invertRamp", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(own(&s), fills_before, "the class keeps its own fills, as they were");
    // Class 0 keeps its colour, and the others reverse among themselves.
    let after = colors(&s);
    assert_eq!(after[0], before[0]);
    assert_eq!(after[1..], [before[4], before[3], before[2], before[1]]);
    let notices = s.notices_since(mark);
    assert!(
        notices.iter().any(|n| n.text.starts_with("1 class(es) drawn with fills or strokes of their own were left as they are")),
        "{notices:?}"
    );

    // A Stretch raster switches its invert option, and other rasters are refused.
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new("dem", 2, 2, vec![vec![1.0, 2.0, 3.0, 4.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    s.map_mut().add_raster("dem", rustgis_map::RasterLayer::from_path(r, "dem.tif"));
    s.run("raster.symbology", &json!({"layer": "dem", "type": "stretch", "ramp": "Terrain"})).unwrap();
    let inverted = |s: &Session| match s.map().layer_by_name("dem").and_then(|l| l.raster.as_ref()).map(|r| r.style.renderer.clone()) {
        Some(rustgis_map::RasterRenderer::Stretch { invert, .. }) => Some(invert),
        _ => None,
    };
    assert_eq!(inverted(&s), Some(false));
    s.run("layer.invertRamp", &json!({"layer": "dem"})).unwrap();
    assert_eq!(inverted(&s), Some(true));
    s.run("layer.invertRamp", &json!({"layer": "dem"})).unwrap();
    assert_eq!(inverted(&s), Some(false));
    s.run("raster.symbology", &json!({"layer": "dem", "type": "classify", "classes": 2, "method": "equalInterval"})).unwrap();
    assert!(s.run("layer.invertRamp", &json!({"layer": "dem"})).is_err(), "a classified raster has no invert option");
}

#[test]
fn raster_classify_checks_the_automatic_class_count() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_map::{RasterLayer, RasterRenderer};
    let mut s = new_session(Project::default());
    let gt = GeoTransform { origin_x: 0.0, origin_y: 8.0, pixel_width: 1.0, pixel_height: -1.0 };
    let values = (0..64).map(|i| i as f32).collect();
    let r = Raster::new("dem", 8, 8, vec![values], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let id = s.map_mut().add_raster("dem", RasterLayer::from_path(r, "dem.tif"));
    let style = |s: &Session| s.map().layer(id).unwrap().raster.as_ref().unwrap().style.clone();
    let classify = || json!({"layer": "dem", "type": "classify", "method": "equalInterval"});
    let before = style(&s);
    for bad in [
        json!(40),
        json!(2.6),
        json!(0),
        json!(-1),
        json!("abc"),
        json!("2.6"),
        json!(false),
        json!([5]),
        json!("NaN"),
        json!("inf"),
        json!(1e20),
    ] {
        let error = format!("classes {bad}: Classify takes a whole number of classes from 1 to 32");
        let mut p = classify();
        p["classes"] = bad;
        assert_eq!(s.run("raster.symbology", &p), Err(error), "{p}");
        assert_eq!(style(&s), before, "{p}");
    }
    for (asked, want) in [
        (Some(json!(1)), 1),
        (None, 5),
        (Some(json!(2)), 2),
        (Some(json!(5)), 5),
        (Some(json!(32)), 32),
        (Some(json!("5")), 5),
        (Some(json!(" 3 ")), 3),
        (Some(json!(4.0)), 4),
        (Some(Value::Null), 5),
    ] {
        let mut p = classify();
        if let Some(n) = asked {
            p["classes"] = n;
        }
        let mark = s.notice_mark();
        s.run("raster.symbology", &p).unwrap();
        let RasterRenderer::Classify { classes, breaks, .. } = style(&s).renderer else { panic!("{p}") };
        assert_eq!((classes, breaks.len()), (want, want), "{p}");
        assert!(s.notices_since(mark).is_empty(), "{p}");
    }
}

/// Classify with bounds typed by hand (#4074), as `layer.symbology` takes them for Graduated
/// Colors: the classes' upper bounds, closed by the band's largest value and labelled from them.
#[test]
fn raster_classify_takes_manual_breaks() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_map::{ClassMethod, RasterRenderer};
    let mut s = world();
    // Band 1 runs from 1 to 25, band 2 from 100 to 190.
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let one = vec![1.0, 3.0, 6.0, 8.0, 11.0, 13.0, 16.0, 18.0, 21.0, 25.0];
    let two = (0..10).map(|i| 100.0 + 10.0 * i as f32).collect();
    let r = Raster::new("pm25", 5, 2, vec![one, two], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    s.map_mut().add_raster("pm25", rustgis_map::RasterLayer::from_path(r, "pm25.tif"));
    let classes = |s: &Session| match s.map().layer_by_name("pm25").and_then(|l| l.raster.as_ref()).map(|r| r.style.renderer.clone()) {
        Some(RasterRenderer::Classify { band, method, breaks, classes, .. }) => (band, method, breaks, classes),
        r => panic!("{r:?}"),
    };
    let labels = |s: &Session| -> Vec<String> {
        s.map().layer_by_name("pm25").and_then(|l| l.raster.as_ref()).unwrap().class_rows().into_iter().map(|r| r.label).collect()
    };
    let manual = |b: Value| json!({"layer": "pm25", "type": "classify", "method": "manual", "breaks": b});
    // The bounds as typed, the band's largest value closing the last class; the first class's
    // legend row reads "≤" its bound, the band starting below it.
    s.run("raster.symbology", &manual(json!([5, 10, 12, 15, 17, 20]))).unwrap();
    assert_eq!(classes(&s), (0, ClassMethod::Manual, vec![5.0, 10.0, 12.0, 15.0, 17.0, 20.0, 25.0], 7));
    assert_eq!(labels(&s), ["≤ 5", "5 – 10", "10 – 12", "12 – 15", "15 – 17", "17 – 20", "20 – 25"]);
    // Out of order or repeated, they come back sorted, once; past the largest value, none is added,
    // and a first bound below the smallest value still reads "≤", never backwards.
    s.run("raster.symbology", &manual(json!([30, 0.5, 30]))).unwrap();
    assert_eq!(classes(&s).2, vec![0.5, 30.0]);
    assert_eq!(labels(&s), ["≤ 0.50", "0.50 – 30"]);
    // Pixels are f32: a decimal bound is taken at the f32 nearest it, so a pixel of 0.1 is at most
    // the bound "≤ 0.10" names, and not in the next class.
    s.run("raster.symbology", &manual(json!([0.1]))).unwrap();
    assert_eq!(classes(&s).2, vec![f64::from(0.1f32), 25.0]);
    // "breaks" alone means manual.
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "breaks": [10]})).unwrap();
    assert_eq!(classes(&s), (0, ClassMethod::Manual, vec![10.0, 25.0], 2));
    // A number of classes the bounds don't make is said to go unused; the one they make isn't.
    let ignored = "pm25: classes ignored, the manual breaks make 2 classes";
    for (asked, said) in [(5, vec![ignored]), (40, vec![ignored]), (2, vec![])] {
        let mark = s.notice_mark();
        let mut p = manual(json!([10]));
        p["classes"] = json!(asked);
        s.run("raster.symbology", &p).unwrap();
        assert_eq!(classes(&s), (0, ClassMethod::Manual, vec![10.0, 25.0], 2));
        assert_eq!(s.notices_since(mark).iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), said, "{asked}");
    }
    // Manual with no bounds keeps the layer's current ones on the same band, so switching to it
    // changes nothing; on another band there are none to keep, and it is refused.
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "method": "quantile", "classes": 4})).unwrap();
    let q = classes(&s).2;
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "method": "manual"})).unwrap();
    assert_eq!(classes(&s), (0, ClassMethod::Manual, q.clone(), q.len()));
    assert!(s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "method": "manual", "band": 2})).is_err());
    // On band 2 the bounds close at its largest value.
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "band": 2, "breaks": [150]})).unwrap();
    assert_eq!(classes(&s), (1, ClassMethod::Manual, vec![150.0, 190.0], 2));
    // Refused rather than ignored, and the layer keeps its style: bounds with a method that works
    // them out or another renderer, not numbers, none, or more than 32 classes.
    let before = classes(&s);
    let mut quantile = manual(json!([5]));
    quantile["method"] = json!("quantile");
    // (Above band 2's largest value, so none closes them.)
    let thirty_three = json!((201..=233).map(f64::from).collect::<Vec<_>>());
    for (bad, said) in [
        (quantile, "breaks go with the manual method, not Quantile"),
        (json!({"layer": "pm25", "type": "stretch", "breaks": [5]}), "breaks go with Classify (type classify)"),
        (manual(json!(["a lot"])), "breaks are numbers"),
        (manual(json!(5)), "breaks are a list of numbers"),
        (manual(json!([])), "manual breaks need at least one number"),
        (manual(thirty_three), "33 classes; Classify takes at most 32"),
        (manual(json!([5, 1e39])), "manual break 1e39 is beyond a raster's values (at most 3.4028235e38 either way)"),
    ] {
        assert_eq!(s.run("raster.symbology", &bad).unwrap_err(), said, "{bad}");
        assert_eq!(classes(&s), before, "{bad}");
    }
    // A mask keeps manual bounds as typed, even ones that equal the equal intervals a worked-out
    // Classify would take again over the pixels left.
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "band": 1, "breaks": [7, 13, 19]})).unwrap();
    s.run("raster.mask", &json!({"layer": "pm25", "min": 4})).unwrap();
    assert_eq!(classes(&s), (0, ClassMethod::Manual, vec![7.0, 13.0, 19.0, 25.0], 4));
    // Manual with no bounds keeps them as they are, not closed again at the band's largest value:
    // with the mask hiding the top, Equal Interval ends at the largest pixel shown, 21.
    s.run("raster.mask", &json!({"layer": "pm25", "max": 22})).unwrap();
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "method": "equalInterval", "classes": 2})).unwrap();
    let shown = classes(&s).2;
    assert_eq!(shown.last(), Some(&21.0));
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "method": "manual"})).unwrap();
    assert_eq!(classes(&s), (0, ClassMethod::Manual, shown.clone(), shown.len()));
    // Labels and colours set by hand stay while a bound moves and the classes stay as many, with
    // nothing said; with more or fewer classes, or other breaks worked out, they are dropped and
    // counted as a loss.
    let said = |s: &Session, mark: u64| -> Vec<(String, Option<rustgis_data::loss::LossCode>)> {
        s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect()
    };
    let dropped = |n: u32| {
        let text = match n {
            1 => "pm25: 1 class label or colour set by hand dropped, as the classes, the ramp or the renderer changed".to_string(),
            _ => format!("pm25: {n} class labels or colours set by hand dropped, as the classes, the ramp or the renderer changed"),
        };
        vec![(text, Some(rustgis_data::loss::LossCode::DroppedClassStyle))]
    };
    s.run("raster.symbology", &manual(json!([10]))).unwrap();
    s.run("layer.classStyle", &json!({"layer": "pm25", "index": 0, "label": "Good", "color": "#123456"})).unwrap();
    let mark = s.notice_mark();
    s.run("raster.symbology", &manual(json!([12]))).unwrap();
    assert_eq!(labels(&s), ["Good", "12 – 25"]);
    assert_eq!(said(&s, mark), []);
    // Another ramp replaces the colour set by hand, and that is said too; the label stays.
    s.run("layer.classStyle", &json!({"layer": "pm25", "index": 1, "color": "#654321"})).unwrap();
    let mark = s.notice_mark();
    let mut other_ramp = manual(json!([12]));
    other_ramp["ramp"] = json!("Viridis");
    s.run("raster.symbology", &other_ramp).unwrap();
    assert_eq!(labels(&s), ["Good", "12 – 25"]);
    assert_eq!(said(&s, mark), dropped(2));
    s.run("layer.classStyle", &json!({"layer": "pm25", "index": 0, "color": "#123456"})).unwrap();
    let mark = s.notice_mark();
    s.run("raster.symbology", &manual(json!([12, 20]))).unwrap();
    assert_eq!(labels(&s), ["≤ 12", "12 – 20", "20 – 25"]);
    assert_eq!(said(&s, mark), dropped(2));
    s.run("layer.classStyle", &json!({"layer": "pm25", "index": 1, "label": "Fair"})).unwrap();
    let mark = s.notice_mark();
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "method": "quantile", "classes": 3})).unwrap();
    assert_eq!(said(&s, mark), dropped(1));
    // Another band's classes are other classes too.
    s.run("layer.classStyle", &json!({"layer": "pm25", "index": 0, "label": "Low"})).unwrap();
    let mark = s.notice_mark();
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "band": 2, "method": "quantile", "classes": 3})).unwrap();
    assert_eq!(said(&s, mark), dropped(1));
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "band": 1, "method": "quantile", "classes": 3})).unwrap();
    // A method RustGIS doesn't know, or one that isn't text, is refused rather than taken as
    // another, here as in Graduated Colors; a blank one is the default.
    for (bad, err) in [
        (
            json!("manul"),
            "unknown method 'manul': use naturalBreaks, equalInterval, quantile, geometricInterval, standardDeviation, arithmeticProgression, headTailBreaks or manual",
        ),
        (json!(5), "method is text, such as \"quantile\""),
    ] {
        let raster = json!({"layer": "pm25", "type": "classify", "method": bad, "breaks": [5]});
        assert_eq!(s.run("raster.symbology", &raster).unwrap_err(), err, "{bad}");
        let vector = json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "method": bad});
        assert_eq!(s.run("layer.symbology", &vector).unwrap_err(), err, "{bad}");
    }
    // A renderer that doesn't class leaves the method alone, as before.
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "stretch", "method": "manul"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "single", "method": 5})).unwrap();
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "method": " ", "classes": 2})).unwrap();
    assert_eq!(classes(&s).1, ClassMethod::default());
    // Another Color Scheme replaces the colours set by hand, and a mask that works the breaks out
    // again drops the labels: both are said as here.
    s.run("layer.classStyle", &json!({"layer": "pm25", "index": 0, "label": "Low", "color": "#123456"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.ramp", &json!({"layer": "pm25", "ramp": "Ember"})).unwrap();
    assert_eq!(labels(&s)[0], "Low");
    assert_eq!(said(&s, mark), dropped(1));
    // The scheme it already has keeps them, with nothing said.
    s.run("layer.classStyle", &json!({"layer": "pm25", "index": 0, "color": "#123456"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.ramp", &json!({"layer": "pm25", "ramp": "Ember"})).unwrap();
    let colors = match s.map().layer_by_name("pm25").and_then(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(RasterRenderer::Classify { class_colors, .. }) => class_colors.len(),
        r => panic!("{r:?}"),
    };
    assert_eq!((colors, said(&s, mark)), (1, vec![]));
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "classify", "method": "equalInterval", "classes": 2})).unwrap();
    s.run("raster.mask", &json!({"layer": "pm25", "clear": true})).unwrap();
    s.run("layer.classStyle", &json!({"layer": "pm25", "index": 0, "label": "Low"})).unwrap();
    let mark = s.notice_mark();
    s.run("raster.mask", &json!({"layer": "pm25", "max": 22})).unwrap();
    assert_ne!(labels(&s)[0], "Low");
    assert_eq!(said(&s, mark), dropped(1));
    // Another renderer replaces Classify with its labels and colours.
    s.run("layer.classStyle", &json!({"layer": "pm25", "index": 1, "label": "High", "color": "#654321"})).unwrap();
    let mark = s.notice_mark();
    s.run("raster.symbology", &json!({"layer": "pm25", "type": "stretch"})).unwrap();
    assert_eq!(said(&s, mark), dropped(2));
    // So does a band combination.
    let three =
        Raster::new("rgb3", 1, 1, vec![vec![1.0], vec![2.0], vec![3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    s.map_mut().add_raster("rgb3", rustgis_map::RasterLayer::from_path(three, "rgb3.tif"));
    s.run("raster.symbology", &json!({"layer": "rgb3", "type": "classify", "breaks": [0.5]})).unwrap();
    s.run("layer.classStyle", &json!({"layer": "rgb3", "index": 0, "label": "Low"})).unwrap();
    let mark = s.notice_mark();
    s.run("raster.bands", &json!({"layer": "rgb3", "preset": "natural"})).unwrap();
    let text = "rgb3: 1 class label or colour set by hand dropped, as the classes, the ramp or the renderer changed";
    assert_eq!(said(&s, mark), [(text.to_string(), Some(rustgis_data::loss::LossCode::DroppedClassStyle))]);
    // The fixture, a task step with manual breaks, requires them by name.
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/raster_classify_manual.rgis")).unwrap();
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["raster-classify-manual"]));
}

#[test]
fn layer_invert_ramp_says_when_the_layers_own_stack_hides_the_colors() {
    // #1355: classes without a stack of their own are drawn from the layer's `line_strokes` or
    // `fill_layers`; when every layer of it sets its own color, the color scheme shows in none of
    // them, and the command says so (the colors are reversed all the same).
    let notices = |s: &mut Session, layer: &str| -> Vec<String> {
        let mark = s.notice_mark();
        s.run("layer.invertRamp", &json!({"layer": layer})).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
    };
    let mut s = world();
    // A line layer: strokes that all set a color hide the symbol; a core that follows the class doesn't.
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "graduated", "field": "scalerank", "classes": 4})).unwrap();
    assert!(notices(&mut s, "Rivers").is_empty(), "no stack, nothing to say");
    let own = json!([{"color": "#000000", "width": 5}, {"color": "#FFFFFF", "width": 2}]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": own})).unwrap();
    let said = notices(&mut s, "Rivers");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("The layer's stacked strokes set their own colors"), "{said:?}");
    let casing_and_core = json!([{"color": "#000000", "width": 5}, {"width": 2}]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": casing_and_core})).unwrap();
    assert!(notices(&mut s, "Rivers").is_empty(), "the core follows the class, so the scheme shows");
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": []})).unwrap();
    assert!(notices(&mut s, "Rivers").is_empty());
    // A polygon layer: its stacked fills.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 4})).unwrap();
    s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"color": "#00AA00", "pattern": "solid"}]})).unwrap();
    let said = notices(&mut s, "Countries");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("The layer's stacked fills set their own colors"), "{said:?}");
    s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"pattern": "solid"}]})).unwrap();
    assert!(notices(&mut s, "Countries").is_empty(), "a fill that follows the class shows the scheme");

    // The notice about the layer's stack comes only when some classes changed places: with every
    // class drawn from a stack of its own, none did, and the layer's stack is not what shows.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 2})).unwrap();
    s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"color": "#00AA00", "pattern": "solid"}]})).unwrap();
    for index in 0..2 {
        s.run("layer.fillLayers", &json!({"layer": "Countries", "index": index, "fills": [{"color": "#AA0000", "pattern": "solid"}]}))
            .unwrap();
    }
    let said = notices(&mut s, "Countries");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("2 class(es) drawn with fills or strokes of their own"), "{said:?}");

    // Their own stacks replace the layer's even where they follow the class, so the layer's stack
    // is not what shows and the command says nothing of it.
    for index in 0..2 {
        s.run("layer.fillLayers", &json!({"layer": "Countries", "index": index, "fills": [{"pattern": "solid"}]})).unwrap();
    }
    assert!(notices(&mut s, "Countries").is_empty(), "every class has a stack of its own");
    // One class left on the layer's stack is enough to say it.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 3})).unwrap();
    s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"color": "#00AA00", "pattern": "solid"}]})).unwrap();
    s.run("layer.fillLayers", &json!({"layer": "Countries", "index": 0, "fills": [{"pattern": "solid"}]})).unwrap();
    let said = notices(&mut s, "Countries");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("The layer's stacked fills set their own colors"), "{said:?}");
}

#[test]
fn layer_invert_ramp_says_when_symbol_by_expression_sets_colors() {
    // #1355: Symbol by Expression colors are drawn over the class colors, so the reversal shows only
    // where the expression gives none; with no color expression (a size one doesn't set colors) it is quiet.
    let notices = |s: &mut Session| -> Vec<String> {
        let mark = s.notice_mark();
        s.run("layer.invertRamp", &json!({"layer": "Countries"})).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
    };
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 4})).unwrap();
    assert!(notices(&mut s).is_empty());
    s.run("layer.symbolBy", &json!({"layer": "Countries", "strokeWidth": "2"})).unwrap();
    assert!(notices(&mut s).is_empty(), "a width is no color");
    s.run("layer.symbolBy", &json!({"layer": "Countries", "fill": "if(pop_est > 1e8, '#ff0000', NULL)"})).unwrap();
    let said = notices(&mut s);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("The layer's Symbol by Expression sets some features' colors"), "{said:?}");
    s.run("layer.symbolBy", &json!({"layer": "Countries", "fill": null, "stroke": "'#00ff00'"})).unwrap();
    assert_eq!(notices(&mut s).len(), 1, "a stroke color counts too");
}

#[test]
fn layer_invert_ramp_says_when_there_is_nothing_to_invert() {
    // #1355: with fewer than two classes showing the scheme, an inversion would change nothing, so
    // the command refuses rather than succeed silently. A raster's Invert is a switch and is no
    // class count, and a class kept for its own stack has its own notice.
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 1})).unwrap();
    let classes = |s: &Session| match &s.map().layer_by_name("Countries").unwrap().renderer {
        rustgis_map::Renderer::Graduated { symbols, .. } => symbols.len(),
        _ => 0,
    };
    assert_eq!(classes(&s), 1, "one class to invert");
    let err = s.run("layer.invertRamp", &json!({"layer": "Countries"})).unwrap_err();
    assert!(err.contains("nothing to invert"), "{err}");
    // Two classes reverse, with no notice.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 2})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.invertRamp", &json!({"layer": "Countries"})).unwrap();
    assert!(s.notices_since(mark).is_empty());
}

#[test]
fn layer_invert_ramp_refuses_a_graphics_layer() {
    // #1355: a graphics layer draws each feature in its own style, whatever its renderer holds, so
    // reversing the renderer's colors would change nothing and say nothing.
    let mut s = world();
    s.run("graphics.add", &json!({"shape": "rectangle", "points": [[0, 45], [10, 55]], "fill": "#FF000040"})).unwrap();
    let id = s.map().layers.iter().find(|l| l.graphics).map(|l| l.id).unwrap();
    let err = s.run("layer.invertRamp", &json!({"layer": id})).unwrap_err();
    assert!(err.contains("graphics layer"), "{err}");
}

#[test]
fn calculate_field_bulk_edit_keeps_validation_archive_and_undo() {
    use rustgis_data::Value as V;
    let mut s = new_session(Project::default());
    let points = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"n": 1, "legacy": 0}, "geometry": {"type": "Point", "coordinates": [0, 0]}},
        {"type": "Feature", "properties": {"n": 2, "legacy": 0}, "geometry": {"type": "Point", "coordinates": [1, 0]}},
        {"type": "Feature", "properties": {"n": 3, "legacy": 0}, "geometry": {"type": "Point", "coordinates": [2, 0]}}
    ]});
    s.run("layer.addDataText", &json!({"fileName": "calc.geojson", "text": points.to_string()})).unwrap();
    s.run("edit.addField", &json!({"layer": "calc", "name": "extra", "type": "long"})).unwrap();
    let ds = &s.map().layer_by_name("calc").unwrap().dataset;
    assert!(ds.features.iter().all(|row| row.attrs.capacity() < 4));
    s.run("data.domain", &json!({"layer": "calc", "field": "legacy", "min": 1, "max": 5, "force": true})).unwrap();
    s.run("data.domain", &json!({"layer": "calc", "field": "n", "min": 0, "max": 4})).unwrap();
    s.run("data.archive", &json!({"layer": "calc"})).unwrap();
    s.run("select.rows", &json!({"layer": "calc", "rows": [2, 0]})).unwrap();
    let params = |expr| json!({"layer": "calc", "field": "n", "expression": expr});
    let values = |s: &Session| {
        let ds = &s.map().layer_by_name("calc").unwrap().dataset;
        let n = ds.field_index("n").unwrap();
        [0, 1, 2].map(|r| ds.value(r, n).to_value())
    };
    let before = values(&s);
    assert!(s.run("edit.calculateField", &params("n + 2")).unwrap_err().contains("domain"));
    assert_eq!(values(&s), before);
    assert!(s.map().layer_by_name("calc").unwrap().design.archive.as_ref().unwrap().is_empty());
    assert_eq!(s.run("edit.calculateField", &params("n + 1")).unwrap()["rows"], 2);
    assert_eq!(values(&s), [V::Int(2), V::Int(2), V::Int(4)]);
    let layer = s.map().layer_by_name("calc").unwrap();
    let archive = layer.design.archive.as_ref().unwrap();
    let n = layer.dataset.field_index("n").unwrap();
    assert_eq!(archive.len(), 2);
    assert_eq!(
        archive
            .iter()
            .map(|entry| (entry.before.as_ref().unwrap().attrs[n].clone(), entry.after.as_ref().unwrap().attrs[n].clone()))
            .collect::<Vec<_>>(),
        [(V::Int(1), V::Int(2)), (V::Int(3), V::Int(4))]
    );
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(values(&s), before);
    assert!(s.map().layer_by_name("calc").unwrap().design.archive.as_ref().unwrap().is_empty());
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(values(&s), [V::Int(2), V::Int(2), V::Int(4)]);
}

/// Calculate Field records only the cell it changes (#2431), so the fields the layer's calculation
/// rules write are checked against their domains as a whole-row comparison checked them: a rule
/// writing a value its field's domain refuses refuses the edit, and a rule that leaves a field as
/// it was doesn't check a value set before its domain.
#[test]
fn calculate_field_checks_the_fields_its_calculation_rules_write() {
    use rustgis_data::Value as V;
    let mut s = new_session(Project::default());
    let features: Vec<Value> = [1, 2, 3]
        .map(|n| json!({"type": "Feature", "properties": {"n": n, "m": 0, "legacy": 9}, "geometry": {"type": "Point", "coordinates": [n, 0]}}))
        .to_vec();
    let points = json!({"type": "FeatureCollection", "features": features});
    s.run("layer.addDataText", &json!({"fileName": "calc.geojson", "text": points.to_string()})).unwrap();
    s.run("data.domain", &json!({"layer": "calc", "field": "m", "min": 0, "max": 25})).unwrap();
    s.run("data.attributeRule", &json!({"layer": "calc", "name": "Tens", "kind": "calculation", "field": "m", "expression": "n * 10"}))
        .unwrap();
    s.run("data.domain", &json!({"layer": "calc", "field": "legacy", "min": 1, "max": 5, "force": true})).unwrap();
    s.run(
        "data.attributeRule",
        &json!({"layer": "calc", "name": "Same", "kind": "calculation", "field": "legacy", "expression": "legacy"}),
    )
    .unwrap();
    let values = |s: &Session| {
        let ds = &s.map().layer_by_name("calc").unwrap().dataset;
        let (n, m) = (ds.field_index("n").unwrap(), ds.field_index("m").unwrap());
        [0, 1, 2].map(|r| (ds.value(r, n).to_value(), ds.value(r, m).to_value()))
    };
    let before = values(&s);
    s.run("select.rows", &json!({"layer": "calc", "rows": [0, 1]})).unwrap();
    let err = s.run("edit.calculateField", &json!({"layer": "calc", "field": "n", "expression": "n + 1"})).unwrap_err();
    assert_eq!(err, "30 isn't allowed in m (its domain)");
    assert_eq!(values(&s), before);
    s.run("select.rows", &json!({"layer": "calc", "rows": [0]})).unwrap();
    assert_eq!(s.run("edit.calculateField", &json!({"layer": "calc", "field": "n", "expression": "n + 1"})).unwrap()["rows"], 1);
    assert_eq!(values(&s)[0], (V::Int(2), V::Int(20)));
}

/// A row holding fewer cells than the layer has fields reads the missing ones as null. Calculate
/// Field on another field leaves such a cell missing even when a calculation rule writes its field,
/// so the cell isn't counted as changed, and an allowed combination it is part of isn't checked.
/// The result neither the rule nor Calculate Field could write there is said, with its row; a row
/// that holds the cell gives no such notice.
#[test]
fn calculate_field_leaves_a_missing_rule_written_cell_unchecked() {
    let mut s = new_session(Project::default());
    let point =
        json!({"type": "Feature", "properties": {"n": 1, "kind": "z", "tens": 0}, "geometry": {"type": "Point", "coordinates": [0, 0]}});
    let points = json!({"type": "FeatureCollection", "features": [point]});
    s.run("layer.addDataText", &json!({"fileName": "calc.geojson", "text": points.to_string()})).unwrap();
    s.run("data.attributeRule", &json!({"layer": "calc", "name": "Tens", "kind": "calculation", "field": "tens", "expression": "n * 10"}))
        .unwrap();
    s.run("data.contingentValues", &json!({"layer": "calc", "name": "Tens by kind", "fields": ["tens", "kind"], "combos": [[0, "a"]]}))
        .unwrap();
    let id = s.map().layer_by_name("calc").unwrap().id;
    let ds = &mut s.map_mut().layer_mut(id).unwrap().dataset;
    let m = ds.field_index("tens").unwrap();
    assert_eq!(m, ds.fields.len() - 1, "tens is the last field");
    ds.features.edit_rows(|rows| {
        rows.get_mut(0).unwrap().attrs.truncate(m);
    });
    let left_out = |s: &mut Session, field: &str| {
        let mark = s.notice_mark();
        let done = s.run("edit.calculateField", &json!({"layer": "calc", "field": field, "expression": "n + 1"})).unwrap();
        assert_eq!(done["rows"], 1);
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(left_out(&mut s, "n"), ["Attribute rule Tens: 1 row has no value for 'tens', so the result was left out there (row 1)"]);
    assert_eq!(
        left_out(&mut s, "tens"),
        [
            "Attribute rule Tens: 1 row has no value for 'tens', so the result was left out there (row 1)",
            "Calculate Field: 1 row has no value for 'tens', so the result was left out there (row 1)"
        ]
    );
    // The same on a layer that keeps an archive, which records whole rows.
    s.run("data.archive", &json!({"layer": "calc"})).unwrap();
    assert_eq!(left_out(&mut s, "tens").len(), 2);
    let ds = &s.map().layer_by_name("calc").unwrap().dataset;
    assert_eq!(ds.features.row(0).unwrap().values().len(), m);
    s.run("data.contingentValues", &json!({"layer": "calc", "name": "Tens by kind", "remove": true})).unwrap();
    let id = s.map().layer_by_name("calc").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().dataset.features.edit_rows(|rows| {
        rows.get_mut(0).unwrap().attrs.push(rustgis_data::Value::Int(0));
    });
    assert!(left_out(&mut s, "n").is_empty());
}

/// Calculate Field on a standalone table says a result left out of a row without the field's cell,
/// as it does on a layer.
#[test]
fn calculate_field_on_a_table_says_a_result_left_out() {
    let mut s = world();
    s.run("layer.addDataText", &json!({"fileName": "short.csv", "text": "id,visits\n1,3\n2,5\n"})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.active_layer = None;
    let i = s.project.tables.iter().position(|t| t.dataset.name == "short").unwrap();
    let visits = s.project.tables[i].dataset.field_index("visits").unwrap();
    // A field the rows hold no value for: every row has a value per column, so a field past the
    // columns is one no row holds.
    s.project.tables[i].dataset.fields.push(rustgis_data::Field::new("extra", rustgis_data::FieldType::Integer));
    let mark = s.notice_mark();
    s.run("edit.calculateField", &json!({"table": "short", "field": "extra", "expression": "visits * 2"})).unwrap();
    let said: Vec<String> = s
        .notices_since(mark)
        .iter()
        .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult))
        .map(|n| n.text.clone())
        .collect();
    assert_eq!(said, ["Calculate Field: 2 rows have no value for 'extra', so the result was left out there (rows 1, 2)"]);
    assert_eq!(s.project.tables[i].dataset.value(0, visits), &rustgis_data::Value::Int(3));
}

/// Calculate Field's preview refuses a row exactly when Calculate on that row alone is refused,
/// with its error word for word (#2837): a domain, an allowed combination and a constraint rule,
/// checked after the calculation rules (a rule writing a field the domain then refuses), and a rule
/// reading `@row_number`, which the preview's one-row copy reads as the layer's row. A field the
/// calculation doesn't change isn't checked against its domain, so a layer with only such a domain
/// refuses none.
#[test]
fn calculate_field_preview_refuses_what_calculate_refuses() {
    let layer = || {
        let mut s = new_session(Project::default());
        let features: Vec<Value> = [1, 2, 3]
            .map(|n| {
                json!({"type": "Feature", "properties": {"n": n, "m": 0, "kind": "a", "legacy": 9}, "geometry": {"type": "Point", "coordinates": [n, 0]}})
            })
            .to_vec();
        let points = json!({"type": "FeatureCollection", "features": features});
        s.run("layer.addDataText", &json!({"fileName": "calc.geojson", "text": points.to_string()})).unwrap();
        // A value set before its domain: not checked while the calculation leaves it alone.
        s.run("data.domain", &json!({"layer": "calc", "field": "legacy", "min": 1, "max": 5, "force": true})).unwrap();
        s
    };
    // Each case: its check, the expression, and the row index (0 to 2) it refuses, if any.
    let cases: Vec<(&str, Value, &str, Option<usize>)> = vec![
        ("untouched domain", Value::Null, "n + 10", None),
        ("domain", json!({"cmd": "data.domain", "p": {"layer": "calc", "field": "n", "min": 0, "max": 4}}), "n + 2", Some(2)),
        (
            "combination",
            json!({"cmd": "data.contingentValues", "p": {"layer": "calc", "name": "N by kind", "fields": ["n", "kind"], "combos": [[2, "a"], [4, "a"]]}}),
            "n + 1",
            Some(1),
        ),
        (
            "constraint",
            json!({"cmd": "data.attributeRule", "p": {"layer": "calc", "name": "Not two", "kind": "constraint", "expression": "n <> 2"}}),
            "n + 1",
            Some(0),
        ),
        (
            "row number",
            json!({"cmd": "data.attributeRule", "p": {"layer": "calc", "name": "Second", "kind": "constraint", "expression": "@row_number <> 2"}}),
            "n",
            Some(1),
        ),
    ];
    for (name, check, expression, refuses) in cases {
        let mut s = layer();
        if let Some(cmd) = check["cmd"].as_str() {
            s.run(cmd, &check["p"]).unwrap();
        }
        let id = s.map().layer_by_name("calc").unwrap().id;
        let l = s.map().layer(id).unwrap();
        let n = l.dataset.field_index("n").unwrap();
        let previewed = rustgis_engine::cmd::edit::preview_calculation(expression, &l.dataset, n, &[0, 1, 2], Some(&l.design)).unwrap();
        let refused: Vec<Option<String>> = previewed.into_iter().map(|p| p.refused).collect();
        let ran: Vec<Option<String>> = (0..3)
            .map(|row| {
                let mut s = layer();
                if let Some(cmd) = check["cmd"].as_str() {
                    s.run(cmd, &check["p"]).unwrap();
                }
                s.run("select.rows", &json!({"layer": "calc", "rows": [row]})).unwrap();
                s.run("edit.calculateField", &json!({"layer": "calc", "field": "n", "expression": expression})).err()
            })
            .collect();
        assert_eq!(refused, ran, "{name}");
        let refused_rows: Vec<usize> = (0..3).filter(|r| ran[*r].is_some()).collect();
        assert_eq!(refused_rows, refuses.into_iter().collect::<Vec<usize>>(), "{name}: the row refused");
    }
    // A calculation rule writing a field whose domain then refuses it: checked after the rule.
    let mut s = layer();
    s.run("data.domain", &json!({"layer": "calc", "field": "m", "min": 0, "max": 25})).unwrap();
    s.run("data.attributeRule", &json!({"layer": "calc", "name": "Tens", "kind": "calculation", "field": "m", "expression": "n * 10"}))
        .unwrap();
    let l = s.map().layer_by_name("calc").unwrap();
    let n = l.dataset.field_index("n").unwrap();
    let previewed = rustgis_engine::cmd::edit::preview_calculation("n + 1", &l.dataset, n, &[0, 1], Some(&l.design)).unwrap();
    assert_eq!(previewed[0].refused, None, "2 makes 20");
    s.run("select.rows", &json!({"layer": "calc", "rows": [1]})).unwrap();
    let ran = s.run("edit.calculateField", &json!({"layer": "calc", "field": "n", "expression": "n + 1"})).unwrap_err();
    assert_eq!(previewed[1].refused.as_deref(), Some(ran.as_str()), "3 makes 30");
    // A calculation rule reading `@row_number` reads the layer's row in the preview's copy too.
    let ruled = || {
        let mut s = layer();
        s.run("data.domain", &json!({"layer": "calc", "field": "m", "min": 0, "max": 15})).unwrap();
        s.run(
            "data.attributeRule",
            &json!({"layer": "calc", "name": "Place", "kind": "calculation", "field": "m", "expression": "@row_number * 10"}),
        )
        .unwrap();
        s
    };
    let s = ruled();
    let l = s.map().layer_by_name("calc").unwrap();
    let n = l.dataset.field_index("n").unwrap();
    let refused: Vec<Option<String>> = rustgis_engine::cmd::edit::preview_calculation("n", &l.dataset, n, &[0, 1], Some(&l.design))
        .unwrap()
        .into_iter()
        .map(|p| p.refused)
        .collect();
    let ran: Vec<Option<String>> = (0..2)
        .map(|row| {
            let mut s = ruled();
            s.run("select.rows", &json!({"layer": "calc", "rows": [row]})).unwrap();
            s.run("edit.calculateField", &json!({"layer": "calc", "field": "n", "expression": "n"})).err()
        })
        .collect();
    assert_eq!(refused, ran, "the rule reads the row's place");
    assert_eq!(ran.iter().map(Option::is_some).collect::<Vec<_>>(), [false, true], "row 1 makes 10, row 2 makes 20");
}

/// Calculate Field's preview shows the value the field holds after the layer's calculation rules
/// (#2884): a rule writing the field overwrites Calculate's result on the run, so the preview is the
/// rule's result, as the field holds it, with what writing that loses. It is what Calculate leaves in
/// each row, with a layer whose only design is calculation rules, with the later of two rules, and
/// with a rule on another field leaving the value alone.
#[test]
fn calculate_field_preview_shows_what_a_calculation_rule_leaves_in_the_field() {
    use rustgis_data::Value as V;
    use rustgis_data::query::Fault;
    use rustgis_engine::cmd::edit::{PreviewLoss, preview_calculation};
    let layer = |rules: &[(&str, &str, &str)]| {
        let mut s = new_session(Project::default());
        let features: Vec<Value> = [1, 2, 3]
            .map(|n| json!({"type": "Feature", "properties": {"n": n, "m": 0}, "geometry": {"type": "Point", "coordinates": [n, 0]}}))
            .to_vec();
        let points = json!({"type": "FeatureCollection", "features": features});
        s.run("layer.addDataText", &json!({"fileName": "calc.geojson", "text": points.to_string()})).unwrap();
        for (name, field, expression) in rules {
            if expression.contains("nosuch") {
                // The command refuses a rule that doesn't read; a hand-edited file or an earlier version may hold one.
                let id = s.map().layer_by_name("calc").unwrap().id;
                let rule = rustgis_map::design::AttributeRule {
                    name: name.to_string(),
                    kind: rustgis_map::design::RuleKind::Calculation,
                    field: field.to_string(),
                    expression: expression.to_string(),
                };
                s.map_mut().layer_mut(id).unwrap().design.rules.push(rule);
                continue;
            }
            s.run(
                "data.attributeRule",
                &json!({"layer": "calc", "name": name, "kind": "calculation", "field": field, "expression": expression}),
            )
            .unwrap();
        }
        s
    };
    // The preview's value and loss in each row, and what Calculate leaves there when it runs on that row alone.
    let both = |rules: &[(&str, &str, &str)], expression: &str| -> (Vec<(V, Option<PreviewLoss>)>, Vec<V>) {
        let s = layer(rules);
        let l = s.map().layer_by_name("calc").unwrap();
        let n = l.dataset.field_index("n").unwrap();
        let previewed = preview_calculation(expression, &l.dataset, n, &[0, 1, 2], Some(&l.design)).unwrap();
        let ran = (0..3)
            .map(|row| {
                let mut s = layer(rules);
                s.run("select.rows", &json!({"layer": "calc", "rows": [row]})).unwrap();
                s.run("edit.calculateField", &json!({"layer": "calc", "field": "n", "expression": expression})).unwrap();
                let l = s.map().layer_by_name("calc").unwrap();
                l.dataset.value(row, n).to_value()
            })
            .collect();
        (previewed.into_iter().map(|p| (p.value, p.lost)).collect(), ran)
    };
    let clean = |values: [i64; 3]| values.map(|v| (V::Int(v), None)).to_vec();
    // The rule's result, not the expression's, and the same as the run leaves; a layer with a rule
    // and no check at all gets it too.
    let (shown, ran) = both(&[("Tens", "n", "n * 10")], "n + 1");
    assert_eq!(shown, clean([20, 30, 40]));
    assert_eq!(ran, [V::Int(20), V::Int(30), V::Int(40)]);
    // The later of two rules writing the field wins.
    let (shown, ran) = both(&[("Tens", "n", "n * 10"), ("Five", "n", "n + 5")], "n + 1");
    assert_eq!(shown, clean([25, 35, 45]));
    assert_eq!(ran, [V::Int(25), V::Int(35), V::Int(45)]);
    // A rule on another field leaves the value, and what writing it loses, as they were.
    let (shown, ran) = both(&[("Place", "m", "n * 10")], "n + 1");
    assert_eq!(shown, clean([2, 3, 4]));
    assert_eq!(ran, [V::Int(2), V::Int(3), V::Int(4)]);
    // What the rule's own write loses is what the preview says: a fraction its whole-number field
    // drops (the second row: 3 * 0.5), and an error that made it null.
    let (shown, ran) = both(&[("Half", "n", "n * 0.5")], "n + 1");
    assert_eq!(shown, vec![(V::Int(1), None), (V::Int(1), Some(PreviewLoss::Fraction)), (V::Int(2), None)]);
    assert_eq!(ran, [V::Int(1), V::Int(1), V::Int(2)]);
    let (shown, ran) = both(&[("Zero", "n", "n / 0")], "n + 1");
    assert_eq!(shown, vec![(V::Null, Some(PreviewLoss::Error(Fault::DivisionByZero))); 3]);
    assert_eq!(ran, vec![V::Null; 3]);
    // A rule's clean result over Calculate's lossy one loses nothing in the field.
    let (shown, ran) = both(&[("Tens", "n", "n * 10")], "n + 0.5");
    assert_eq!(shown, clean([10, 20, 30]));
    assert_eq!(ran, [V::Int(10), V::Int(20), V::Int(30)]);
    // A rule reading `@row_number` reads the layer's row in the preview's copy: 1, 2, 3.
    let (shown, ran) = both(&[("Place", "n", "@row_number * 10")], "n + 1");
    assert_eq!(shown, clean([10, 20, 30]));
    assert_eq!(ran, [V::Int(10), V::Int(20), V::Int(30)]);
    // A rule that no longer reads is skipped, as the run skips it: the others still apply.
    let (shown, ran) = both(&[("Gone", "n", "nosuch + 1")], "n + 1");
    assert_eq!(shown, clean([2, 3, 4]));
    assert_eq!(ran, [V::Int(2), V::Int(3), V::Int(4)]);
    let (shown, ran) = both(&[("Gone", "n", "nosuch + 1"), ("Tens", "n", "n * 10")], "n + 1");
    assert_eq!(shown, clean([20, 30, 40]));
    assert_eq!(ran, [V::Int(20), V::Int(30), V::Int(40)]);
    // A rule on another field feeding a domain it breaks still refuses the row, as the run does.
    let mut with_domain = layer(&[("Place", "m", "n * 10")]);
    with_domain.run("data.domain", &json!({"layer": "calc", "field": "m", "min": 0, "max": 25})).unwrap();
    let l = with_domain.map().layer_by_name("calc").unwrap();
    let n = l.dataset.field_index("n").unwrap();
    let previewed = preview_calculation("n", &l.dataset, n, &[0, 1, 2], Some(&l.design)).unwrap();
    assert_eq!(previewed.iter().map(|p| p.refused.is_some()).collect::<Vec<_>>(), [false, false, true], "30 is past the domain");
    assert_eq!(previewed.iter().map(|p| p.value.clone()).collect::<Vec<_>>(), [V::Int(1), V::Int(2), V::Int(3)]);
    // No rule: the expression's value, as before; no rows: nothing previewed.
    let (shown, _) = both(&[], "n + 1");
    assert_eq!(shown, clean([2, 3, 4]));
    let s = layer(&[("Tens", "n", "n * 10")]);
    let l = s.map().layer_by_name("calc").unwrap();
    let n = l.dataset.field_index("n").unwrap();
    assert_eq!(preview_calculation("n + 1", &l.dataset, n, &[], Some(&l.design)).unwrap(), vec![]);
}

/// Calculate Field keeps a decimal result as it is in a decimal field, rather than rounding it to
/// the six places its text shows, and says what a whole-number field cuts: a fraction, or a number
/// past the 64-bit range (null). Results the field holds give no notice.
#[test]
fn calculate_field_keeps_decimals_and_says_what_whole_numbers_cut() {
    use rustgis_data::Value as V;
    let mut s = new_session(Project::default());
    let points = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"y": 2020, "t": "2.7"}, "geometry": {"type": "Point", "coordinates": [0, 0]}},
        {"type": "Feature", "properties": {"y": 14, "t": "12"}, "geometry": {"type": "Point", "coordinates": [1, 0]}},
        {"type": "Feature", "properties": {"y": -15, "t": "n/a"}, "geometry": {"type": "Point", "coordinates": [2, 0]}}]});
    s.run("layer.addDataText", &json!({"fileName": "calc.geojson", "text": points.to_string()})).unwrap();
    s.run("edit.addField", &json!({"layer": "calc", "name": "d", "type": "double"})).unwrap();
    s.run("edit.addField", &json!({"layer": "calc", "name": "i", "type": "long"})).unwrap();
    // Each run's notices, and the field's values after it.
    fn calc(s: &mut Session, field: &str, expression: &str) -> (Vec<String>, Vec<V>) {
        let mark = s.notice_mark();
        s.run("edit.calculateField", &json!({"layer": "calc", "field": field, "expression": expression})).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let ds = &s.map().layer_by_name("calc").unwrap().dataset;
        let fi = ds.field_index(field).unwrap();
        (notices, (0..3).map(|r| ds.value(r, fi).to_value()).collect::<Vec<V>>())
    }
    let none: Vec<String> = Vec::new();
    // Decimals as they are: a third, a billionth, and one past what six places times a million hold.
    let third = 1.0 / 3.0;
    assert_eq!(calc(&mut s, "d", "1 / 3"), (none.clone(), vec![V::Float(third); 3]));
    let billionths = [2020.0, 14.0, -15.0].map(|y: f64| V::Float(y * 0.000000001)).to_vec();
    assert_eq!(calc(&mut s, "d", "y * 0.000000001"), (none.clone(), billionths));
    assert_eq!(calc(&mut s, "d", "y * 1e300").1[0], V::Float(2020.0 * 1e300), "not infinite");
    assert_eq!(calc(&mut s, "d", "y / 2"), (none.clone(), vec![V::Float(1010.0), V::Float(7.0), V::Float(-7.5)]));
    // A whole-number field: 2020 / 7 and -15 / 7 lose their fraction (toward zero); 14 / 7 is 2.
    let cut = |n: &str| {
        let their = if n.starts_with("1 ") { "its" } else { "their" };
        format!("Calculate Field: 'i' holds whole numbers, so {n} lost {their} fraction")
    };
    assert_eq!(calc(&mut s, "i", "y / 7"), (vec![cut("2 results")], vec![V::Int(288), V::Int(2), V::Int(-2)]));
    assert_eq!(calc(&mut s, "i", "y * 2"), (none.clone(), vec![V::Int(4040), V::Int(28), V::Int(-30)]));
    // Past the 64-bit range: null, and said; 14e17 and -15e17 fit, exactly.
    let past = |n: &str| format!("Calculate Field: 'i' is null for {n} past the 64-bit integer range");
    let (notices, values) = calc(&mut s, "i", "y * 1e17");
    assert_eq!(notices, [past("1 result")]);
    assert_eq!(values, [V::Null, V::Int(1_400_000_000_000_000_000), V::Int(-1_500_000_000_000_000_000)]);
    assert_eq!(calc(&mut s, "i", "y * 1e18").0, [past("3 results")]);
    // The range's ends: -2^63 is i64::MIN; 2^63 is one past i64::MAX.
    assert_eq!(calc(&mut s, "i", "y * 0 - 9223372036854775808"), (none.clone(), vec![V::Int(i64::MIN); 3]));
    assert_eq!(calc(&mut s, "i", "y * 0 + 9223372036854775808"), (vec![past("3 results")], vec![V::Null; 3]));
    // Text written as a number: a decimal loses its fraction, a whole number is exact; text that
    // isn't a number is null, and said.
    let unread = "Calculate Field: 'i' is null in 1 row, whose result isn't a Long value".to_string();
    assert_eq!(calc(&mut s, "i", "t"), (vec![cut("1 result"), unread.clone()], vec![V::Int(2), V::Int(12), V::Null]));
    // Decimal text at the range's ends is read from its digits: i64::MAX written with ".0" fits,
    // and a fraction on i64::MIN is cut, not taken as one past the range.
    s.run("edit.addField", &json!({"layer": "calc", "name": "t2", "type": "text"})).unwrap();
    let texts = |s: &mut Session, values: [&str; 3]| {
        for (row, v) in values.iter().enumerate() {
            s.run("edit.setValue", &json!({"layer": "calc", "row": row, "field": "t2", "value": v})).unwrap();
        }
    };
    texts(&mut s, ["9223372036854775807.0", "-9223372036854775808.9", "-.5"]);
    assert_eq!(calc(&mut s, "i", "t2"), (vec![cut("2 results")], vec![V::Int(i64::MAX), V::Int(i64::MIN), V::Int(0)]));
    texts(&mut s, ["9223372036854775808.0", "12.000", "1.5e3"]);
    assert_eq!(calc(&mut s, "i", "t2"), (vec![past("1 result")], vec![V::Null, V::Int(12), V::Int(1500)]));
    // Whole-number text past the range is read from its digits too: just below i64::MIN is past
    // it, though as a decimal it rounds to -2^63, which is i64::MIN.
    texts(&mut s, ["-9223372036854775809", "-9223372036854775900", "+9223372036854775808"]);
    assert_eq!(calc(&mut s, "i", "t2"), (vec![past("3 results")], vec![V::Null; 3]));
    // Words the decimal reader takes aren't numbers written as text: null, said as not a number
    // or not finite, not as past the range; a number too large for a decimal is past it.
    texts(&mut s, ["NaN", "inf", "1e400"]);
    let not_numbers = "Calculate Field: 'i' is null for 1 result that isn't a number".to_string();
    let not_finite = "Calculate Field: 'i' is null for 1 result that isn't a finite number".to_string();
    assert_eq!(calc(&mut s, "i", "t2"), (vec![past("1 result"), not_numbers, not_finite], vec![V::Null; 3]));
    // With an exponent, text is read as a decimal: 0.25 loses its fraction, 3 is whole; "-" is
    // no number.
    texts(&mut s, ["2.5e-1", "3e0", "-"]);
    assert_eq!(calc(&mut s, "i", "t2"), (vec![cut("1 result"), unread.clone()], vec![V::Int(0), V::Int(3), V::Null]));
    // Other commands that write a number into a whole-number field keep their earlier conversion
    // past the range (the range's end): only Calculate Field and calculation rules say what they
    // cut, and make such a result null.
    s.run("edit.setValue", &json!({"layer": "calc", "row": 2, "field": "i", "value": 1e30})).unwrap();
    s.run("edit.setValue", &json!({"layer": "calc", "row": 1, "field": "d", "value": third})).unwrap();
    let ds = &s.map().layer_by_name("calc").unwrap().dataset;
    assert_eq!(ds.value(2, ds.field_index("i").unwrap()), &V::Int(i64::MAX));
    assert_eq!(ds.value(1, ds.field_index("d").unwrap()), &V::Float(third), "a decimal set as it is");
    // One fraction: the singular.
    s.run("select.byAttributes", &json!({"layer": "calc", "where": "y = 2020"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.calculateField", &json!({"layer": "calc", "field": "i", "expression": "y / 7"})).unwrap();
    let notices: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(notices, ["Calculate Field: 'i' holds whole numbers, so 1 result lost its fraction"]);

    // A data-design calculation rule writes through the same conversion, and says so on each edit
    // it cuts, once the edit is kept.
    s.run("select.clear", &json!({})).unwrap();
    let rule = json!({"layer": "calc", "name": "Seventh", "kind": "calculation", "field": "i", "expression": "y / 7"});
    s.run("data.attributeRule", &rule).unwrap();
    let edit = |s: &mut Session, y: i64| {
        let mark = s.notice_mark();
        s.run("edit.setValue", &json!({"layer": "calc", "row": 1, "field": "y", "value": y})).map(|_| ())?;
        let ds = &s.map().layer_by_name("calc").unwrap().dataset;
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        Ok::<_, String>((notices, ds.value(1, ds.field_index("i").unwrap()).to_value()))
    };
    let rule_cut = "Attribute rule Seventh: 'i' holds whole numbers, so 1 result lost its fraction".to_string();
    assert_eq!(edit(&mut s, 15), Ok((vec![rule_cut], V::Int(2))));
    assert_eq!(edit(&mut s, 21), Ok((none.clone(), V::Int(3))));
    let rule = json!({"layer": "calc", "name": "Huge", "kind": "calculation", "field": "d", "expression": "y / 3"});
    s.run("data.attributeRule", &rule).unwrap();
    let d = |s: &Session| {
        let ds = &s.map().layer_by_name("calc").unwrap().dataset;
        ds.value(1, ds.field_index("d").unwrap()).to_value()
    };
    edit(&mut s, 22).unwrap();
    assert_eq!(d(&s), V::Float(22.0 / 3.0), "a decimal rule's result as it is");
    // Each step says what it cut, even when a later rule writes the same field: the later rule may
    // read the cut value (here `i * 2` reads Seventh's 2, from 15 / 7).
    let rule = json!({"layer": "calc", "name": "Double", "kind": "calculation", "field": "i", "expression": "i * 2"});
    s.run("data.attributeRule", &rule).unwrap();
    let seventh = |n: &str| {
        let their = if n.starts_with("1 ") { "its" } else { "their" };
        format!("Attribute rule Seventh: 'i' holds whole numbers, so {n} lost {their} fraction")
    };
    assert_eq!(edit(&mut s, 15), Ok((vec![seventh("1 result")], V::Int(4))));
    // Calculate Field says what it cut too, after the rules that ran in its edit.
    let (notices, values) = calc(&mut s, "i", "y / 7");
    assert_eq!((notices, values[1].clone()), (vec![seventh("3 results"), cut("3 results")], V::Int(4)));
    s.run("data.attributeRule", &json!({"layer": "calc", "name": "Double", "remove": true})).unwrap();
    s.run("data.attributeRule", &json!({"layer": "calc", "name": "Seventh", "remove": true})).unwrap();
    // A rejected edit changes nothing, and says nothing of the rule.
    let limit = json!({"layer": "calc", "name": "Small", "kind": "constraint", "expression": "y < 100"});
    s.run("data.attributeRule", &limit).unwrap();
    let mark = s.notice_mark();
    assert!(s.run("edit.setValue", &json!({"layer": "calc", "row": 1, "field": "y", "value": 101})).is_err());
    assert!(s.notices_since(mark).iter().all(|n| !n.text.starts_with("Attribute rule")), "{:?}", s.notices_since(mark));
}

/// A whole number past what a pixel holds is refused with advice that applies: a numeric field can
/// be given as text instead, one `value` can't.
#[test]
fn a_whole_number_past_a_pixel_is_refused_with_advice_that_applies() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let mut s = world();
    let ring = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 1.0), Coord::new(0.0, 0.0)];
    let mut ids = Dataset::new("ids", GeometryType::Polygon, vec![Field::new("code", FieldType::Integer)]);
    ids.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![V::Int(20_000_001)]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, ids);
    let e = s.run("raster.rasterize", &json!({"layer": "ids", "value": 20_000_000, "cellSize": 1})).unwrap_err();
    assert_eq!(e, "ids: value 20000000 is more than a raster's pixels hold exactly (16777216)");
    let e = s.run("raster.rasterize", &json!({"layer": "ids", "field": "code", "cellSize": 1})).unwrap_err();
    assert_eq!(e, "ids: code 20000001 is more than a raster's pixels hold exactly (16777216); a text field gives codes instead");
}

/// A text field with more codes than the result lists: the first 256 there, all of them in the
/// table, `classCount` saying how many, and too many to draw with unique values.
#[test]
fn a_text_fields_codes_past_those_listed_are_all_in_its_table() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let mut s = world();
    let mut many = Dataset::new("many", GeometryType::Polygon, vec![Field::new("unit", FieldType::Text)]);
    for i in 0..257 {
        let (x0, x1) = (f64::from(i) * 0.1, f64::from(i + 1) * 0.1);
        let ring = vec![Coord::new(x0, 0.0), Coord::new(x1, 0.0), Coord::new(x1, 0.1), Coord::new(x0, 0.1), Coord::new(x0, 0.0)];
        many.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![V::Text(format!("u{i:03}"))]);
    }
    rustgis_engine::cmd::layer::add_dataset(&mut s, many);
    let v = s.run("raster.rasterize", &json!({"layer": "many", "field": "unit", "cellSize": 0.1})).unwrap();
    assert_eq!(
        (v["classCount"].as_u64(), v["classes"].as_array().map(Vec::len), v["dataType"].as_str()),
        (Some(257), Some(256), Some("UInt16"))
    );
    assert_eq!(v["classes"][255], json!({"code": 256, "value": "u255"}));
    let name = v["classTable"].as_str().unwrap();
    let table = s.project.tables.iter().find(|t| t.name == name).expect("the codes' table");
    assert_eq!(
        (table.features.len(), table.value(256, 0), table.value(256, 1)),
        (257, rustgis_data::ValueRef::Int(257), rustgis_data::ValueRef::Text("u256"))
    );
    assert!(!matches!(
        s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().style.renderer,
        rustgis_map::RasterRenderer::UniqueValues { .. }
    ));
}

/// The codes' table doesn't take the place of a table of the user's with its name.
#[test]
fn a_text_fields_codes_leave_a_table_of_that_name_alone() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let mut s = world();
    let mut soils = Dataset::new("soils", GeometryType::Polygon, vec![Field::new("unit", FieldType::Text)]);
    let ring = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 1.0), Coord::new(0.0, 0.0)];
    soils.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![V::Text("clay".into())]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, soils);
    let v = s.run("raster.rasterize", &json!({"layer": "soils", "field": "unit", "cellSize": 1, "name": "free"})).unwrap();
    assert_eq!(v["classTable"], "free classes", "no table has the name");

    let mut mine = Dataset::new("units classes", GeometryType::None, vec![Field::new("note", FieldType::Text)]);
    mine.push_next(None, vec![V::Text("mine".into())]);
    let id = s.project.add_table(mine);
    let v = s.run("raster.rasterize", &json!({"layer": "soils", "field": "unit", "cellSize": 1, "name": "units"})).unwrap();
    assert_eq!(s.project.table(id).expect("the user's table").value(0, 0), &V::Text("mine".into()));
    assert_eq!(v["classTable"], "units classes (2)");
    let table = s.project.tables.iter().find(|t| t.name == "units classes (2)").expect("the codes' table");
    assert_eq!(table.value(0, 1), &V::Text("clay".into()));
}

/// Mosaic Rasters made on another thread, as the app makes it (#2907): the cells, the answer, the
/// file and what it says are those of one made here, nothing is said and no file is put in place
/// before it lands, and it is refused with the same words, whether its start or its run refuses it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_mosaic_made_on_another_thread_is_the_one_made_here() {
    use rustgis_analysis::control::Control;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    use rustgis_engine::cmd::workflows::{raster_land, raster_start};
    let dir = std::env::temp_dir().join(format!("rustgis-mosaic-thread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let at = |file: &str| dir.join(file).display().to_string();
    // Two bands of 10 × 10 cells, `base` and up, with a hole at the top left.
    let tile = |name: &str, x0: f64, base: f32| {
        let band = |b: f32| (0..100).map(|i| if i == 0 { -9999.0 } else { base + b + i as f32 }).collect::<Vec<f32>>();
        let gt = GeoTransform { origin_x: x0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
        Raster::new(name, 10, 10, vec![band(0.0), band(0.5)], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap()
    };
    let mut s = new_session(Project::default());
    let mut over = tile("over", 0.5, 900.0);
    over.bands[0].name = "Altitude".into();
    over.copyright = Some("Someone".into());
    for r in [tile("west", 0.0, 100.0), over, tile("off", 0.55, 0.0)] {
        let (name, bytes) = (r.name.clone(), geotiff::write_all(&r).unwrap());
        rustgis_engine::cmd::raster::add_raster(&mut s, &name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes))
            .unwrap();
    }
    // A file that says what its reading left out, one that lies off the grid, and one that isn't a raster.
    for (file, r) in [("east.tif", tile("east", 1.0, 200.0)), ("astray.tif", tile("astray", 2.03, 0.0))] {
        std::fs::write(at(file), geotiff::write_all(&r).unwrap()).unwrap();
    }
    let sidecar = r#"<PAMDataset><PAMRasterBand band="1"><Offset>5</Offset></PAMRasterBand></PAMDataset>"#;
    std::fs::write(at("east.tif.aux.xml"), sidecar).unwrap();
    std::fs::write(at("broken.tif"), b"not a raster").unwrap();
    let cells = |s: &Session, v: &Value| {
        let l = s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap();
        let r = l.raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
        let bits: Vec<u32> = r.bands.iter().flat_map(|b| b.data.iter().map(|x| x.to_bits())).collect();
        let names: Vec<String> = r.bands.iter().map(|b| b.name.clone()).collect();
        (r.width, r.height, r.transform, r.nodata, names, bits)
    };
    let said = |s: &Session, mark: u64, path: &str| -> Vec<String> {
        s.notices_since(mark).iter().map(|n| n.text.replace(path, "PATH")).collect()
    };
    for (inputs, file, notices) in [
        // Where they overlap, the first wins.
        (json!(["west", "over"]), None, 2),
        (json!(["over", "west"]), None, 1),
        (json!(["west", at("east.tif"), "over"]), None, 3),
        (json!([at("east.tif"), "over", "west"]), Some("mosaic.tif"), 4),
    ] {
        let with = |name: &str| {
            let path = file.map(|f| at(&format!("{name}_{f}")));
            (json!({"inputs": inputs, "name": name, "path": path}), path.unwrap_or("(no file)".into()))
        };
        let (p, path_here) = with("here");
        let mark = s.notice_mark();
        let here = s.run("raster.mosaic", &p).unwrap();
        let said_here = said(&s, mark, &path_here);
        // What the file lost, the credits left out, the band names not kept, then the file written.
        assert_eq!(said_here.len(), notices, "{inputs}: {said_here:?}");
        let (p, path_there) = with("there");
        if file.is_some() {
            std::fs::write(&path_there, b"before").unwrap();
        }
        // Let go of once made, before it lands (a late Cancel, another project opened): the file
        // there stays, and no other is left.
        let files = || std::fs::read_dir(&dir).unwrap().count();
        let before = files();
        let run = raster_start(&mut s, "raster.mosaic", &p).unwrap();
        let dropped = run.id;
        let mark = s.notice_mark();
        let made = std::thread::spawn(move || run.run(&Control::new())).join().unwrap().unwrap();
        drop(made);
        rustgis_engine::cmd::workflows::raster_abandon(&mut s, dropped);
        assert!(file.is_none() || std::fs::read(&path_there).unwrap() == b"before", "{inputs}");
        assert_eq!(files(), before, "{inputs}: a staged file was left");
        let run = raster_start(&mut s, "raster.mosaic", &p).unwrap();
        let id = run.id;
        let made = std::thread::spawn(move || run.run(&Control::new())).join().unwrap().unwrap();
        assert!(s.notices_since(mark).is_empty(), "nothing is said before it lands: {:?}", s.notices_since(mark));
        assert!(file.is_none() || std::fs::read(&path_there).unwrap() == b"before", "{inputs}: in place before it lands");
        assert_eq!(raster_land(&mut s, id, made), Ok(true));
        let there = s.finish_raster("raster.mosaic", id, &p).unwrap();
        assert_eq!(said(&s, mark, &path_there), said_here, "{inputs}");
        assert_eq!(cells(&s, &there), cells(&s, &here), "{inputs}");
        assert!((here.get("path").is_some(), there.get("path").is_some()) == (file.is_some(), file.is_some()), "{here} {there}");
        for key in ["width", "height", "bands"] {
            assert_eq!(there[key], here[key], "{inputs}: {key}");
        }
        if file.is_some() {
            assert_eq!(std::fs::read(&path_there).unwrap(), std::fs::read(&path_here).unwrap(), "{inputs}");
        }
    }
    // Where it is refused first, whichever input: an error of an earlier input comes before a later
    // one's, and a file that can't be written says what the inputs had to say too.
    let nowhere = dir.join("no").join("such.tif").display().to_string();
    for (p, why, starts) in [
        (json!({"inputs": ["west"]}), "two or more", false),
        (json!({"inputs": ["west", "nowhere"]}), "no raster layer 'nowhere'", false),
        (json!({"inputs": ["west", "off", "nowhere"]}), "don't line up", false),
        (json!({"inputs": ["west", "over"], "name": "n".repeat(201)}), "name", false),
        (json!({"inputs": [at("gone.tif"), "nowhere"]}), "gone.tif", true),
        (json!({"inputs": [at("broken.tif"), "west"]}), "broken.tif", true),
        (json!({"inputs": ["west", at("east.tif"), "nowhere"]}), "no raster layer 'nowhere'", true),
        (json!({"inputs": ["west", at("astray.tif"), at("gone.tif")]}), "don't line up", true),
        (json!({"inputs": ["west", at("east.tif"), 3]}), "each input is a raster layer's name or a file path", true),
        (json!({"inputs": ["west", at("east.tif")], "path": nowhere}), "not applied", true),
    ] {
        let layers = s.map().layers.len();
        let here = s.run("raster.mosaic", &p).unwrap_err();
        assert!(here.contains(why), "{p}: {here}");
        let there = match raster_start(&mut s, "raster.mosaic", &p) {
            Err(e) => (e, false),
            Ok(run) => {
                let id = run.id;
                let e = std::thread::spawn(move || run.run(&Control::new())).join().unwrap().err().unwrap();
                // Forgotten, as the desktop forgets a run that failed.
                rustgis_engine::cmd::workflows::raster_abandon(&mut s, id);
                (e, true)
            }
        };
        assert_eq!(there, (here, starts), "{p}");
        assert_eq!(s.map().layers.len(), layers, "{p}");
    }
    // A file that can't be put in place (a folder is there) is refused as the raster is added, with
    // what the inputs had to say and not that it was exported.
    std::fs::create_dir(at("folder.tif")).unwrap();
    let p = json!({"inputs": ["west", at("east.tif")], "path": at("folder.tif")});
    let (layers, files) = (s.map().layers.len(), std::fs::read_dir(&dir).unwrap().count());
    let mark = s.notice_mark();
    let here = s.run("raster.mosaic", &p).unwrap_err();
    assert!(here.starts_with(&at("folder.tif")) && here.contains("not applied") && !here.contains("Exported"), "{here}");
    let run = raster_start(&mut s, "raster.mosaic", &p).unwrap();
    let id = run.id;
    let made = run.run(&Control::new()).unwrap();
    assert_eq!(raster_land(&mut s, id, made), Ok(true));
    assert_eq!(s.finish_raster("raster.mosaic", id, &p).unwrap_err(), here);
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("Exported")), "{:?}", s.notices_since(mark));
    assert_eq!((s.map().layers.len(), std::fs::read_dir(&dir).unwrap().count()), (layers, files));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stl_is_a_listed_item_kind() {
    assert!(rustgis_engine::cmd::items::ITEMS.contains(&("stl", "stl", "STL 3D model")));
}

/// A length over the surface says how many of its points have no elevation, where it takes the
/// ground as level, off the raster as on no-data, and is none where no point has any; a volume
/// says how many cells it leaves out. Ground with elevation throughout says nothing (#4838).
#[test]
fn a_surface_length_and_a_volume_say_what_has_no_elevation() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let mut s = new_session(Project::default());
    let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0055, pixel_width: 0.001, pixel_height: -0.001 };
    // A sawtooth of 100 m every 5 columns: whole, with no data in columns 20 to 79, ending at
    // column 50, and with no data at all.
    let mut add = |name: &str, width: u32, empty: std::ops::Range<u32>| {
        let z = (0..width * 11).map(|i| i % width).map(|c| if empty.contains(&c) { -9999.0 } else { (c / 5 % 2 * 100) as f32 }).collect();
        let r = Raster::new(name, width, 11, vec![z], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        s.map_mut().add_raster(name, rustgis_map::RasterLayer::from_path(r, format!("{name}.tif")));
    };
    add("saw", 100, 0..0);
    add("gap", 100, 20..80);
    add("half", 50, 0..0);
    add("void", 100, 0..100);
    // A world grid with both repeated edge columns (-180° and 180°) empty.
    let world_gt = GeoTransform { origin_x: -185.0, origin_y: 15.0, pixel_width: 10.0, pixel_height: -10.0 };
    let world_z: Vec<f32> = (0..37 * 3).map(|i| if matches!(i % 37, 0 | 36) { -9999.0 } else { 10.0 }).collect();
    let world = Raster::new("world_empty", 37, 3, vec![world_z], world_gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    s.map_mut().add_raster("world_empty", rustgis_map::RasterLayer::from_path(world, "world_empty.tif"));
    let mut measure = |layer: &str, kind: &str, points: Value| {
        let mark = s.notice_mark();
        let m = s.run("raster.measure", &json!({"layer": layer, "kind": kind, "points": points, "base": 0})).map_err(|e| e.to_string());
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect();
        (m, said)
    };
    let line = json!([[0.0005, 0.0], [0.0995, 0.0]]);
    let (whole, said) = measure("saw", "distance", line.clone());
    let whole = whole.unwrap();
    let (flat, over) = (whole["metres"].as_f64().unwrap(), whole["surfaceMetres"].as_f64().unwrap());
    assert!(over > flat + 600.0 && said.is_empty(), "{whole} {said:?}");
    let code = Some(LossCode::DroppedCalculationResult);
    for (layer, none) in [("gap", 302), ("half", 250)] {
        let (m, said) = measure(layer, "distance", line.clone());
        let m = m.unwrap();
        assert!(m["surfaceMetres"].as_f64().is_some_and(|l| l > flat && l < over), "{layer}: {m}");
        let text = format!(
            "raster.measure: {none} of 500 points along the line are off the elevation raster {layer} or on no-data, so they have no elevation, and the length over the surface takes the ground to and from them as level"
        );
        assert_eq!(said, [(code, text)], "{layer}");
    }
    // On no ground at all, no-data or off the raster: no length over it, as without a layer.
    for (layer, points) in [("void", line.clone()), ("saw", json!([[1.0, 1.0], [1.1, 1.0]]))] {
        let (m, said) = measure(layer, "distance", points);
        let m = m.unwrap();
        assert!(m["surfaceMetres"].is_null() && m["metres"].as_f64().is_some_and(|l| l > 10_000.0), "{layer}: {m}");
        let text = format!(
            "raster.measure: 500 of 500 points along the line are off the elevation raster {layer} or on no-data, so they have no elevation, and there is no length over the surface"
        );
        assert_eq!(said, [(code, text)], "{layer}");
    }
    // Columns 10 to 29 of 3 rows.
    let ring = json!([[0.01, -0.0016], [0.03, -0.0016], [0.03, 0.0014], [0.01, 0.0014]]);
    let (m, said) = measure("saw", "volume", ring.clone());
    assert!(m.as_ref().is_ok_and(|m| m["cells"] == 60) && said.is_empty(), "{m:?} {said:?}");
    let (m, said) = measure("gap", "volume", ring.clone());
    assert!(m.as_ref().is_ok_and(|m| m["cells"] == 30), "{m:?}");
    let text = "raster.measure: 30 of 60 cells of the elevation raster gap in the polygon have no data, so the volume leaves them out";
    assert_eq!(said, [(code, text.to_string())]);
    // Columns 19 and 20 of one row.
    let (m, said) = measure("gap", "volume", json!([[0.019, -0.0004], [0.021, -0.0004], [0.021, 0.0004], [0.019, 0.0004]]));
    assert!(m.as_ref().is_ok_and(|m| m["cells"] == 1), "{m:?}");
    let text = "raster.measure: 1 of 2 cells of the elevation raster gap in the polygon has no data, so the volume leaves it out";
    assert_eq!(said, [(code, text.to_string())]);
    let (m, said) = measure("void", "volume", ring);
    // Refused, with the error alone said.
    assert_eq!(m, Err("none of the 60 cells in the polygon has an elevation".to_string()));
    assert!(said.iter().all(|(code, _)| code.is_none()), "{said:?}");
    // A polygon spanning both empty repeated edge columns counts the shared ground once per row.
    let (m, said) = measure("world_empty", "volume", json!([[-181.0, -11.0], [181.0, -11.0], [181.0, 11.0], [-181.0, 11.0]]));
    // 3 rows × 35 valid interior columns = 105 cells; the repeated ±180° edge counts once per row (3 of 108).
    assert!(m.as_ref().is_ok_and(|m| m["cells"] == 105), "{m:?}");
    let text =
        "raster.measure: 3 of 108 cells of the elevation raster world_empty in the polygon have no data, so the volume leaves them out";
    assert_eq!(said, [(code, text.to_string())]);
}

/// A DEM in feet measures its volume in cubic metres, as the same ground in metres does: a box
/// 10 high on 10 × 10 cells of 10 US survey feet is 100 · 10 · 3.048² m³ (#3346).
#[test]
fn a_volume_on_a_dem_in_feet_is_in_cubic_metres() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let mut s = new_session(Project::default());
    let feet = Crs::Epsg(2263);
    let metre = feet.metres_per_unit();
    let mut volume = |name: &str, crs: Crs, cell: f64, x0: f64, y0: f64| {
        let gt = GeoTransform { origin_x: x0, origin_y: y0, pixel_width: cell, pixel_height: -cell };
        let z: Vec<f32> = (0..400).map(|i| if (5..15).contains(&(i % 20)) && (5..15).contains(&(i / 20)) { 10.0 } else { 0.0 }).collect();
        let r = Raster::new(name, 20, 20, vec![z], gt, crs, None, ColorHint::Gray, "Float32").unwrap();
        let ring: Vec<_> = [(0.25, 0.25), (19.75, 0.25), (19.75, 19.75), (0.25, 19.75)]
            .into_iter()
            .map(|(c, r_)| r.transformer().to_lonlat(gt.to_world(c, r_)).map(|ll| [ll.x, ll.y]).unwrap())
            .collect();
        s.map_mut().add_raster(name, rustgis_map::RasterLayer::from_path(r, format!("{name}.tif")));
        let m = s.run("raster.measure", &json!({"layer": name, "kind": "volume", "points": ring, "base": 0.0})).unwrap();
        assert_eq!(m["cells"], 400, "{m}");
        m["cubicMetresAbove"].as_f64().unwrap()
    };
    let in_feet = volume("feet", feet, 10.0, 980_000.0, 200_000.0);
    let in_metres = volume("metres", Crs::Epsg(32618), 10.0 * metre, 585_000.0, 4_510_000.0);
    let want = 100.0 * 10.0 * (10.0 * metre).powi(2);
    assert!((in_feet - want).abs() < 1e-6 * want && (in_metres - want).abs() < 1e-6 * want, "{in_feet} {in_metres} {want}");
}

/// A mosaic in degrees of an image in feet has the image's own pixel by default: 10 US survey
/// feet, 3.048 m, in degrees at its latitude, not 10 m (#3346).
#[test]
fn a_mosaic_in_degrees_of_an_image_in_feet_keeps_its_pixel() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    use rustgis_map::raster::RasterLayer;
    let mut s = new_session(Project::default());
    let feet = Crs::Epsg(2263);
    let gt = GeoTransform { origin_x: 980_000.0, origin_y: 200_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new("feet", 10, 10, vec![vec![1.0; 100]], gt, feet, None, ColorHint::Gray, "Float32").unwrap();
    let lat = r.extent().center().y.to_radians().cos();
    let bytes = geotiff::write(&r, 0).unwrap();
    s.map_mut().add_raster("feet", RasterLayer::from_bytes(r, "feet.tif", bytes));
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Feet", "images": ["feet"], "crs": "EPSG:4326"})).unwrap();
    let v = s.run("imagery.mosaic", &json!({"name": "Feet"})).unwrap();
    let mo =
        s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    let want = 10.0 * feet.metres_per_unit() / (111_320.0 * lat);
    assert_eq!(mo.crs, Crs::LonLat, "{v}");
    assert!((mo.transform.pixel_width / want - 1.0).abs() < 1e-9, "{} against {want}", mo.transform.pixel_width);
}

/// An ortho workspace's mosaic is made in the projected system its images share unless it sets
/// one, and says so; images in different systems, or a cell size in degrees, keep degrees and say
/// why; "EPSG:4326" asks for degrees, another geographic system is refused (#1743 step 3).
#[test]
fn ortho_mosaic_is_made_in_its_images_projected_system() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    use rustgis_map::raster::RasterLayer;
    let mut s = new_session(Project::default());
    let utm = Crs::Epsg(32616);
    let add = |s: &mut Session, name: &str, gt: GeoTransform, crs: Crs, value: f32| {
        let r = Raster::new(name, 10, 10, vec![vec![value; 100]], gt, crs, None, ColorHint::Gray, "Float32").unwrap();
        let bytes = geotiff::write(&r, 0).unwrap();
        s.map_mut().add_raster(name, RasterLayer::from_bytes(r, format!("{name}.tif"), bytes));
    };
    // Two 100 m squares side by side in UTM zone 16N, and one in degrees nearby.
    let at = |x: f64| GeoTransform { origin_x: x, origin_y: 3_900_100.0, pixel_width: 10.0, pixel_height: -10.0 };
    add(&mut s, "west", at(500_000.0), utm, 1.0);
    add(&mut s, "east", at(500_100.0), utm, 2.0);
    let degrees = GeoTransform { origin_x: -87.0, origin_y: 35.24, pixel_width: 0.0001, pixel_height: -0.0001 };
    add(&mut s, "nearby", degrees, Crs::LonLat, 3.0);
    let build = |s: &mut Session, name: &str| {
        let mark = s.notice_mark();
        let v = s.run("imagery.mosaic", &json!({"name": name})).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let r = s
            .map()
            .layer(v["layer"].as_u64().unwrap() as u32)
            .unwrap()
            .raster
            .as_ref()
            .unwrap()
            .preview_ok("test fixture")
            .cloned()
            .unwrap();
        (r, v, notices)
    };
    // The images' system: their cells exactly, and it is said.
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Fields", "images": ["west", "east"]})).unwrap();
    let (r, v, notices) = build(&mut s, "Fields");
    assert_eq!((r.crs, r.width, r.height, r.transform.pixel_width), (utm, 20, 10, 10.0), "{v}");
    assert_eq!((r.value(0, 0, 0), r.value(0, 15, 9)), (Some(1.0), Some(2.0)));
    let made = format!("made in {}, the coordinate system its images are in; set crs to EPSG:4326", utm.label());
    assert!(v["messages"][0].as_str().unwrap().contains(&made), "{v}");
    assert!(notices.iter().any(|n| n.starts_with("Fields: made in")), "{notices:?}");
    // A system set, with a cell size in its units: nothing assumed, nothing said.
    s.run("imagery.workspaceOptions", &json!({"name": "Fields", "crs": "EPSG:32616", "cellSize": 20})).unwrap();
    let (r, v, notices) = build(&mut s, "Fields");
    assert_eq!((r.crs, r.width, r.height), (utm, 10, 5), "{v}");
    assert!(v.get("messages").is_none() && notices.is_empty(), "{v} {notices:?}");
    // Degrees asked for by a definition that names a grid it doesn't apply: said, coded; by the
    // code, nothing.
    let wgs84 = r#"GEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],CS[ellipsoidal,2],AXIS["latitude",north,ORDER[1],ANGLEUNIT["degree",0.0174532925199433]],AXIS["longitude",east,ORDER[2],ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG",4326]]"#;
    let gridded = format!(
        r#"BOUNDCRS[SOURCECRS[{wgs84}],TARGETCRS[{wgs84}],ABRIDGEDTRANSFORMATION["t",METHOD["NTv2",ID["EPSG",9615]],PARAMETERFILE["Latitude and longitude difference file","conus",ID["EPSG",8656]]]]"#
    );
    let coded = |s: &mut Session, crs: &str| {
        let mark = s.notice_mark();
        s.run("imagery.workspaceOptions", &json!({"name": "Fields", "crs": crs, "cellSize": 0.0005})).unwrap();
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedTransformation)).count()
    };
    assert_eq!(coded(&mut s, &gridded), 1);
    assert_eq!(coded(&mut s, "EPSG:4326"), 0);
    // Degrees asked for: the degree cell size, nothing said.
    s.run("imagery.workspaceOptions", &json!({"name": "Fields", "crs": "EPSG:4326", "cellSize": 0.0005})).unwrap();
    let (r, v, notices) = build(&mut s, "Fields");
    assert_eq!(r.crs, Crs::LonLat);
    assert!(v.get("messages").is_none() && notices.is_empty(), "{v} {notices:?}");
    // Back to none, with that cell size in degrees: degrees, and why.
    s.run("imagery.workspaceOptions", &json!({"name": "Fields", "crs": null})).unwrap();
    let (r, v, _) = build(&mut s, "Fields");
    assert_eq!(r.crs, Crs::LonLat);
    assert!(v["messages"][0].as_str().unwrap().contains("as its cell size (0.0005) is in degrees"), "{v}");
    // Another system drops the projected cell size; a geographic one other than degrees is refused.
    s.run("imagery.workspaceOptions", &json!({"name": "Fields", "crs": "EPSG:32616", "cellSize": 20})).unwrap();
    s.run("imagery.workspaceOptions", &json!({"name": "Fields", "crs": 3857})).unwrap();
    let w = s.project.workspaces.iter().find(|w| w.name == "Fields").unwrap();
    assert_eq!((w.crs, w.projected_cell_size, w.cell_size), (Some(Crs::WebMercator), None, Some(0.0005)));
    // The degree size it keeps isn't used in that system, and that is said.
    let (r, v, _) = build(&mut s, "Fields");
    assert_eq!(r.crs, Crs::WebMercator);
    assert!(v["messages"][0].as_str().unwrap().contains("its cell size (0.0005) is in degrees"), "{v}");
    let e = s.run("imagery.workspaceOptions", &json!({"name": "Fields", "crs": "EPSG:4269"})).unwrap_err();
    assert!(e.contains("EPSG:4326 makes it in degrees"), "{e}");
    assert_eq!(s.project.workspaces.iter().find(|w| w.name == "Fields").unwrap().crs, Some(Crs::WebMercator));
    // Images in different systems: degrees, naming the projected one.
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Mixed", "images": ["west", "nearby"]})).unwrap();
    let (r, v, _) = build(&mut s, "Mixed");
    assert_eq!(r.crs, Crs::LonLat);
    let m = v["messages"][0].as_str().unwrap();
    assert!(m.contains("different coordinate systems") && m.contains(&utm.label()), "{m}");
    // A projected system set over them: the degree image is found through longitude/latitude,
    // over the west square it overlaps but for its eastern strip.
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Over", "images": ["nearby", "west"], "crs": "EPSG:32616"})).unwrap();
    let (r, v, notices) = build(&mut s, "Over");
    assert_eq!(r.crs, utm, "{v}");
    assert!(v.get("messages").is_none() && notices.is_empty(), "{v} {notices:?}");
    let values: Vec<f32> = r.bands[0].data.iter().copied().filter(|v| *v != rustgis_analysis::rasterops::NODATA).collect();
    assert!(values.contains(&3.0) && values.contains(&1.0), "{values:?}");
    // Images in another geographic system: WGS 84 degrees, and that is said.
    add(&mut s, "nad83", degrees, Crs::Epsg(4269), 4.0);
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Datum", "images": ["nad83"]})).unwrap();
    let (r, v, _) = build(&mut s, "Datum");
    assert_eq!(r.crs, Crs::LonLat);
    let m = v["messages"][0].as_str().unwrap();
    assert!(m.contains("made in WGS 84 degrees (EPSG:4326), though its images are in EPSG:4269"), "{m}");
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Datums", "images": ["nad83", "nearby"]})).unwrap();
    let (_, v, _) = build(&mut s, "Datums");
    assert!(v["messages"][0].as_str().unwrap().contains("different geographic systems (some in EPSG:4269)"), "{v}");
    // Projected and other geographic systems mixed: both named, and the degrees are WGS 84's.
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Both", "images": ["west", "nad83"]})).unwrap();
    let (_, v, _) = build(&mut s, "Both");
    let m = v["messages"][0].as_str().unwrap();
    assert!(m.contains("WGS 84 degrees") && m.contains(&utm.label()) && m.contains("EPSG:4269"), "{m}");
    // Images in degrees: degrees, nothing said.
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Plain", "images": ["nearby"]})).unwrap();
    let (r, v, notices) = build(&mut s, "Plain");
    assert_eq!(r.crs, Crs::LonLat);
    assert!(v.get("messages").is_none() && notices.is_empty(), "{v} {notices:?}");
    // A grid's corners fall on the finest image's in its system, however far off the others are,
    // and a whole number sent as a float is an EPSG code.
    let off = GeoTransform { origin_x: 499_993.7, origin_y: 3_900_103.0, pixel_width: 20.0, pixel_height: -20.0 };
    add(&mut s, "off", off, utm, 5.0);
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Snapped", "images": ["off", "west"], "crs": 32616.0})).unwrap();
    let (r, v, _) = build(&mut s, "Snapped");
    assert_eq!((r.crs, r.transform.pixel_width), (utm, 10.0), "{v}");
    let corner = (r.transform.origin_x - 500_000.0) / 10.0;
    assert!((corner - corner.round()).abs() < 1e-9 && r.transform.origin_x <= 499_993.7, "{:?}", r.transform);
    assert_eq!(
        r.value(0, ((500_005.0 - r.transform.origin_x) / 10.0) as i64, ((r.transform.origin_y - 3_900_095.0) / 10.0) as i64),
        Some(5.0)
    );
    let e = s.run("imagery.workspaceOptions", &json!({"name": "Snapped", "crs": "EPSG:4978"})).unwrap_err();
    assert!(!e.contains("EPSG:4326"), "{e}");
    // A cell size a damaged project holds is refused, not replaced.
    let at = s.project.workspaces.iter().position(|w| w.name == "Over").unwrap();
    s.project.workspaces[at].projected_cell_size = Some(-5.0);
    let e = s.run("imagery.mosaic", &json!({"name": "Over"})).unwrap_err();
    assert!(e.contains("cell size, -5, isn't a size above 0"), "{e}");
    // The system and its cell size save with the project.
    s.run("imagery.workspaceOptions", &json!({"name": "Fields", "cellSize": 30})).unwrap();
    let p = rustgis_engine::Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
    let w = p.workspaces.iter().find(|w| w.name == "Fields").unwrap();
    assert_eq!((w.crs, w.projected_cell_size, w.cell_size), (Some(Crs::WebMercator), Some(30.0), Some(0.0005)));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn prepared_reload_never_discards_geopackage_edits_or_baselines_changed_after_confirmation() {
    use rustgis_analysis::control::Control;
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell, raster::Crs, source::gpkg};
    for change in ["new edit", "schema", "baseline", "source"] {
        let path = std::env::temp_dir().join(format!("rustgis-prepared-gpkg-{}-{change}.gpkg", std::process::id()));
        let mut ds = Dataset::new("Rows", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(2.0, 48.0))), vec![Cell::Text("original".into())]);
        gpkg::write_in(&ds, &path, Crs::LonLat).unwrap();
        let mut s = new_session(Project::default());
        let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "Rows"})).unwrap()["layer"].as_u64().unwrap() as u32;
        s.run("edit.setValue", &json!({"layer": id, "row": 0, "field": "name", "value": "confirmed edit"})).unwrap();
        let p = json!({"layer": id, "discardEdits": true});
        let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "layer.reloadData", &p).unwrap().run(&Control::new()).unwrap();
        match change {
            "new edit" => {
                s.run("edit.setValue", &json!({"layer": id, "row": 0, "field": "name", "value": "unseen edit"})).unwrap();
            }
            "schema" => s.map_mut().layer_mut(id).unwrap().dataset.fields.push(Field::new("new_column", FieldType::Text)),
            "baseline" => {
                s.run("gpkg.discardEdits", &json!({"layer": id})).unwrap();
            }
            "source" => s.map_mut().layer_mut(id).unwrap().gpkg.as_mut().unwrap().table = "different".into(),
            _ => panic!("unexpected reload scenario"),
        }
        let before = s.map().layer(id).unwrap().dataset.clone();
        let edit = s.map().layer(id).unwrap().gpkg.clone();
        let bytes = std::fs::read(&path).unwrap();
        let depth = s.undo_depth();
        let error = rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap_err();
        assert!(error.contains("changed while reading") || error.contains("source or account changed"), "{change}: {error}");
        assert_eq!(s.map().layer(id).unwrap().dataset, before);
        assert_eq!(s.map().layer(id).unwrap().gpkg, edit);
        assert_eq!(s.undo_depth(), depth);
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "a stale confirmation never writes");
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn prepared_editable_reload_preserves_a_name_changed_while_reading() {
    use rustgis_analysis::control::Control;
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType, raster::Crs, source::gpkg};
    let path = std::env::temp_dir().join(format!("rustgis-prepared-reload-renamed-{}.gpkg", std::process::id()));
    let mut ds = Dataset::new("Rows", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(2.0, 48.0))), vec![]);
    gpkg::write_in(&ds, &path, Crs::LonLat).unwrap();
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "Rows"})).unwrap()["layer"].as_u64().unwrap() as u32;
    let read =
        rustgis_engine::cmd::reads::read_ahead(&mut s, "layer.reloadData", &json!({"layer": id})).unwrap().run(&Control::new()).unwrap();
    s.run("layer.rename", &json!({"layer": id, "name": "Renamed while reading"})).unwrap();

    rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap();

    let layer = s.map().layer(id).unwrap();
    assert_eq!(layer.name, "Renamed while reading");
    assert_eq!(layer.dataset.name, "Renamed while reading");
    assert_eq!(layer.dataset.features.len(), 1);
    drop(s);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn topology_validate_says_when_a_polar_check_is_incomplete() {
    // A line winding round the North Pole about 19,000 times: its dangle check measures it coarsely,
    // so the rule is reported as incomplete, once, in a notice.
    let c = rustgis_geom::Coord::new;
    let mut s = new_session(Project::default());
    let mut winding = rustgis_data::Dataset::new("Winding", rustgis_data::GeometryType::Polyline, vec![]);
    winding.push(Some(rustgis_data::Geometry::Line(vec![vec![c(0.0, 89.9999), c(7_000_000.0, 89.9999)]])), vec![]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, winding));
    s.run("topology.rules", &json!({"add": {"rule": "mustNotHaveDangles", "layer": "Winding"}})).unwrap();
    let mark = s.notice_mark();
    s.run("topology.validate", &json!({"toleranceM": 20})).unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said.iter().filter(|t| t.starts_with("1 topology rule(s) weren't checked completely")).count(), 1, "{said:?}");
    // A line measured as closely as it needs to be says nothing of the kind.
    s.run("topology.rules", &json!({"clear": true})).unwrap();
    let mut short = rustgis_data::Dataset::new("Short", rustgis_data::GeometryType::Polyline, vec![]);
    short.push(Some(rustgis_data::Geometry::Line(vec![vec![c(0.0, 89.9999), c(2_000.0, 89.9999)]])), vec![]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, short));
    s.run("topology.rules", &json!({"add": {"rule": "mustNotHaveDangles", "layer": "Short"}})).unwrap();
    let mark = s.notice_mark();
    s.run("topology.validate", &json!({"toleranceM": 20})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("weren't checked completely")));
}

#[test]
fn radius_commands_report_invalid_latitudes_and_missing_coordinates() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    for command in ["analysis.neighborhood", "select.byRadius"] {
        for bad in [true, false] {
            let mut s = new_session(Project::default());
            let mut data = Dataset::new("Input", GeometryType::Point, vec![]);
            data.push(Some(Geometry::Point(Coord::new(0.0, 85.0))), vec![]);
            if bad {
                data.push(Some(Geometry::Point(Coord::new(0.0, 95.0))), vec![]);
                data.push(Some(Geometry::MultiPoint(vec![Coord::new(f64::NAN, 86.0), Coord::new(0.0, 86.0)])), vec![]);
            }
            s.map_mut().add_dataset(data);
            let mark = s.notice_mark();
            s.run(command, &json!({"lon":0, "lat":84, "radius":50_000})).unwrap();
            let notices = s.notices_since(mark);
            assert_eq!(
                notices.iter().filter(|n| n.text.contains("latitude past ±90°")).count(),
                usize::from(bad),
                "{command}: {notices:?}"
            );
            assert_eq!(
                notices.iter().filter(|n| n.text.contains("missing or infinite coordinates")).count(),
                usize::from(bad),
                "{command}: {notices:?}"
            );
        }
    }
}

/// Cancel during the Neighborhood Explorer's search stops it before it selects from the empty report
/// a cancelled search gives: the selection it would have replaced stays (#3241).
#[test]
fn neighborhood_cancelled_in_its_search_leaves_the_selection() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let mut s = new_session(Project::default());
    let mut data = Dataset::new("Input", GeometryType::Point, vec![]);
    for x in 0..4 {
        data.push(Some(Geometry::Point(Coord::new(f64::from(x) * 0.001, 0.0))), vec![]);
    }
    let id = s.map_mut().add_dataset(data);
    s.run("select.rows", &json!({"layer": id, "rows": [3]})).unwrap();
    let control = rustgis_analysis::control::Control::cancelled_once_started();
    let p = json!({"lon": 0, "lat": 0, "radius": 10_000, "select": true});
    let res = rustgis_analysis::run_under("Neighborhood Explorer", &control, || s.run("analysis.neighborhood", &p));
    assert!(res.as_ref().is_err_and(|e| e.contains("cancelled")), "{res:?}");
    assert!(control.looked() > 0);
    assert_eq!(s.map().layer(id).unwrap().selection, [3], "a cancelled search replaced the selection");
    // Not cancelled, it selects what it found.
    s.run("analysis.neighborhood", &p).unwrap();
    assert_eq!(s.map().layer(id).unwrap().selection, [0, 1, 2, 3]);
}

#[test]
fn topology_refuses_latitudes_past_the_poles() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    for latitude in [89.0, 95.0] {
        let mut s = new_session(Project::default());
        let mut data = Dataset::new("Paths", GeometryType::Polyline, vec![]);
        data.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 88.0), Coord::new(0.0, latitude)]])), vec![]);
        s.map_mut().add_dataset(data);
        s.run("topology.rules", &json!({"add":{"rule":"mustNotHaveDangles", "layer":"Paths"}})).unwrap();
        let result = s.run("topology.validate", &Value::Null);
        if latitude > 90.0 {
            assert!(result.unwrap_err().contains("latitude past ±90°"));
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn importing_a_file_that_is_neither_map_nor_project_says_so() {
    // Neither a map nor a project: the refusal names what the import takes, not a failed project.
    let mut s = world();
    let e = s.run("map.import", &json!({"text": r#"{"name": 5, "layers": 3}"#})).unwrap_err();
    assert!(e.contains("not a RustGIS map file, project or package"), "{e}");
    // Text that isn't JSON at all is said to be none of them the same way.
    let e = s.run("map.import", &json!({"text": "not json"})).unwrap_err();
    assert!(e.contains("not a RustGIS map file, project or package"), "{e}");
    assert!(!e.contains("not a RustGIS project"), "{e}");
    let e = s.run("style.import", &json!({"text": r#"{"name": 5, "layers": 3}"#})).unwrap_err();
    assert!(e.contains("not a RustGIS layer file, map file or project"), "{e}");
    let e = s.run("style.import", &json!({"text": "not json"})).unwrap_err();
    assert!(e.contains("not a RustGIS layer file, map file or project"), "{e}");
    // A project from a newer RustGIS keeps its advice.
    let e = s.run("map.import", &json!({"text": r#"{"format": 99999, "maps": 3}"#})).unwrap_err();
    assert!(e.contains("Update RustGIS"), "{e}");
}

#[test]
fn project_reads_more_than_256_known_requirements() {
    let project = Project::from_json(include_str!("../../../../schema/fixtures/extended_requirements.rgis")).unwrap();
    assert_eq!(project.name, "Extended requirements");
}

/// A project of format 2 opens and is saved again in the format this RustGIS writes; one needing
/// an unknown capability is refused naming it, and a newer format is refused as before.
#[test]
fn format_2_is_read_unless_it_needs_what_this_rustgis_cannot_read() {
    let s = world();
    let as_format = |format: u64, requires: Option<Value>| {
        let mut v: Value = serde_json::to_value(&s.project).unwrap();
        v["format"] = json!(format);
        if let Some(r) = requires {
            v["requires"] = r;
        }
        v.to_string()
    };
    // Format 2, with no capabilities, an empty list or none: read whole, and written back in
    // the current format without inventing required capabilities.
    for requires in [None, Some(json!([])), Some(Value::Null)] {
        let p = Project::from_json(&as_format(2, requires.clone())).unwrap();
        assert_eq!(p.format, 2);
        assert_eq!(p.maps.len(), s.project.maps.len(), "{requires:?}");
        assert_eq!(p.map().layers.len(), s.map().layers.len(), "{requires:?}");
        let again: Value = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(again["format"], json!(rustgis_engine::project::FORMAT));
        assert!(again.get("requires").is_none());
    }
    // A capability this RustGIS doesn't know, in format 2 or a format 1 file that names one:
    // refused, named once, with the advice to update.
    for format in [1, 2] {
        let e = Project::from_json(&as_format(format, Some(json!(["z-values", "z-values"])))).unwrap_err();
        assert_eq!(e, "this project needs what this RustGIS can't read: z-values. Update RustGIS to open it.");
    }
    // A list that isn't one of names says so, whatever it holds instead.
    for requires in [json!("z-values"), json!([1]), json!(["a", [["deep"]]]), json!({"z": true}), json!(true)] {
        let e = Project::from_json(&as_format(2, Some(requires.clone()))).unwrap_err();
        assert!(
            e.contains("lists what it needs (`requires`) as something other than names") && e.contains("update RustGIS"),
            "{requires}: {e}"
        );
    }
    // Long names with line breaks and text-reordering characters, or none at all: five named, cut
    // short, flattened, and how many more.
    let mut many: Vec<String> = (0..20).map(|i| format!("cap{i}\n\u{202E}{}", "x".repeat(100))).collect();
    many.insert(0, "\u{2066}".into());
    let e = Project::from_json(&as_format(2, Some(json!(many)))).unwrap_err();
    assert!(e.contains("(unnamed), cap0") && e.contains("cap3") && !e.contains("cap4") && e.contains("and 16 more"), "{e}");
    assert!(!e.contains(['\n', '\u{202E}', '\u{2066}']) && e.contains("x…"), "{e}");
    // More names than a document may list: refused without reading them.
    let too_many: Vec<String> = (0..1000).map(|i| format!("c{i}")).collect();
    let e = Project::from_json(&as_format(2, Some(json!(too_many)))).unwrap_err();
    assert!(e.contains("lists more than 512 things it needs"), "{e}");
    // A name of a million characters is said cut short (`requires_tests` checks what is kept).
    let e = Project::from_json(&as_format(2, Some(json!(["y".repeat(1_000_000)])))).unwrap_err();
    assert!(e.len() < 400 && e.contains("yyy…"), "{}", e.len());
    // Names that look alike once flattened are said once.
    let e = Project::from_json(&as_format(2, Some(json!(["a\n", "a\r"])))).unwrap_err();
    assert!(e.contains("read: a. Update"), "{e}");
    // Format 3 is still from a newer RustGIS, before its capabilities are looked at.
    let e = Project::from_json(&as_format(3, Some(json!(["z-values"])))).unwrap_err();
    assert!(e.contains("saved by a newer RustGIS (format 3)"), "{e}");
    // Importing maps from a format 2 project reads it too.
    let mut t = world();
    let maps = t.project.maps.len();
    t.run("map.import", &json!({"text": as_format(2, None)})).unwrap();
    assert!(t.project.maps.len() > maps);
}

#[test]
fn model_import_refusals_name_their_cause() {
    let mut s = world();
    // A file that is no model or web tool is said to be one, not told to update RustGIS.
    for text in [r#"{"type": "FeatureCollection", "features": []}"#, r#"{"version": 99, "name": "x"}"#] {
        let e = s.run("model.import", &json!({"text": text})).unwrap_err();
        assert!(e.contains("not a RustGIS model or web tool (no graph or steps)"), "{e}");
    }
    // A model by its schema, or a web tool by its format, from a newer RustGIS that holds
    // something else is told to update.
    for text in [
        json!({"$schema": rustgis_engine::model::SCHEMA, "version": "2.0.0", "name": "New", "nodes": []}),
        json!({"format": "RustGIS web tool", "version": 2, "name": "New"}),
    ] {
        let e = s.run("model.import", &json!({"text": text.to_string()})).unwrap_err();
        assert!(e.contains("Update RustGIS"), "{e}");
    }
    // A model whose nodes would be dropped says the causes it may have.
    let graph = json!({"nodes": [{"id": "a", "kind": "input", "layer": "Cities"}, {"id": "a", "kind": "input", "layer": "Countries"}], "edges": []});
    let text = json!({"$schema": rustgis_engine::model::SCHEMA, "version": "1.0.0", "name": "Dup", "graph": graph}).to_string();
    let e = s.run("model.import", &json!({"text": text})).unwrap_err();
    assert!(e.contains("would discard 1 node(s)") && e.contains("repeated connections into a single-input port"), "{e}");
}

/// `analysis.interpolate` says how many features it leaves out, and why: those with no place to
/// stand for and those whose value isn't a number. A layer it reads whole says nothing.
#[test]
fn interpolation_says_the_features_it_leaves_out() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let mut s = world();
    let mut wells = Dataset::new("wells", GeometryType::Point, vec![Field::new("depth", FieldType::Double)]);
    for (i, depth) in [10.0, 20.0, 30.0].into_iter().enumerate() {
        wells.push(Some(Geometry::Point(Coord::new(i as f64, i as f64))), vec![V::Float(depth)]);
    }
    rustgis_engine::cmd::layer::add_dataset(&mut s, wells.clone());
    let mark = s.notice_mark();
    let v = s.run("analysis.interpolate", &json!({"layer": "wells", "field": "depth", "cellSize": 0.5})).unwrap();
    assert!(v.get("skipped").is_none(), "{v}");
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("left out")), "{:?}", s.notices_since(mark));

    wells.name = "lossy wells".into();
    wells.push(None, vec![V::Float(40.0)]);
    wells.push(Some(Geometry::Point(Coord::new(f64::NAN, 1.0))), vec![V::Float(50.0)]);
    wells.push(Some(Geometry::Point(Coord::new(1.5, 0.5))), vec![V::Null]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, wells);
    let mark = s.notice_mark();
    let v = s.run("analysis.interpolate", &json!({"layer": "lossy wells", "field": "depth", "cellSize": 0.5})).unwrap();
    assert_eq!(v["skipped"], json!({"noPoint": 2, "noValue": 1}), "{v}");
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("left out")).map(|n| (n.text.as_str(), n.loss())).collect();
    assert_eq!(
        said,
        [(
            "lossy wells: features left out of the surface: 2 with no geometry or no usable point, 1 whose depth isn't a number",
            Some(rustgis_data::loss::LossCode::DroppedFeature),
        )]
    );

    // A surface with no usable points left fails, and the error says what was left out.
    let mut bad = Dataset::new("bad wells", GeometryType::Point, vec![Field::new("depth", FieldType::Double)]);
    bad.push(Some(Geometry::Point(Coord::new(f64::NAN, 1.0))), vec![V::Float(1.0)]);
    bad.push(None, vec![V::Float(2.0)]);
    bad.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![V::Null]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, bad);
    let e = s.run("analysis.interpolate", &json!({"layer": "bad wells", "field": "depth", "cellSize": 0.5})).unwrap_err();
    assert!(e.contains("(2 features with no geometry or no usable point, 1 whose value isn't a number left out)"), "{e}");
}

/// `analysis.interpolate` says the cells its surface leaves without a value because they come out
/// past the range of 32-bit floats, once, with a count (the layer's notes, said as it is added);
/// a surface that fits says nothing of it.
#[test]
fn interpolation_says_the_cells_past_the_range_of_32_bit_floats() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let mut s = world();
    for (name, depth) in [("huge wells", 1e40), ("wells", 10.0)] {
        let mut wells = Dataset::new(name, GeometryType::Point, vec![Field::new("depth", FieldType::Double)]);
        for i in 0..3 {
            wells.push(Some(Geometry::Point(Coord::new(i as f64, i as f64))), vec![V::Float(depth)]);
        }
        rustgis_engine::cmd::layer::add_dataset(&mut s, wells);
        let mark = s.notice_mark();
        s.run("analysis.interpolate", &json!({"layer": name, "field": "depth", "cellSize": 0.5, "name": "surface"})).unwrap();
        let past: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("32-bit floats")).map(|n| n.text.clone()).collect();
        if depth > 1e38 {
            assert_eq!(past.len(), 1, "{past:?}");
            assert!(past[0].starts_with("surface: ") && past[0].contains("cells past the range"), "{past:?}");
        } else {
            assert!(past.is_empty(), "{past:?}");
        }
    }
}

/// The Geostatistical Wizard's surface stays within the poles (#4592): around points reaching
/// 89.9° N its box is padded up to the pole, not past it, so no cell is centred beyond; and an
/// environment extent reaching past Web Mercator's limit, for a surface made in it, says the
/// surface stops there.
#[test]
fn the_wizards_surface_stays_within_the_poles_and_says_where_it_is_cut() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let mut s = world();
    let mut arctic = Dataset::new("arctic", GeometryType::Point, vec![Field::new("v", FieldType::Double)]);
    for (x, y, v) in [(-20.0, 80.0, 1.0), (20.0, 88.0, 2.0), (0.0, 89.9, 3.0), (10.0, 84.0, 4.0)] {
        arctic.push(Some(Geometry::Point(Coord::new(x, y))), vec![V::Float(v)]);
    }
    rustgis_engine::cmd::layer::add_dataset(&mut s, arctic);
    let v = s
        .run("analysis.interpolate", &json!({"layer": "arctic", "field": "v", "crs": "EPSG:4326", "cellSize": 0.1, "name": "arctic_gw"}))
        .unwrap();
    let r =
        s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    let top = r.transform.to_world(0.5, 0.5).y;
    assert!(top <= 90.0, "the first row's centre is at {top}");

    s.run("gp.env", &json!({"extent": [-70.0, -20.0, -30.0, 89.0]})).unwrap();
    let mark = s.notice_mark();
    s.run("analysis.interpolate", &json!({"layer": "arctic", "field": "v", "crs": "EPSG:3857", "cellSize": 50000, "name": "merc_gw"}))
        .unwrap();
    let cut: Vec<_> =
        s.notices_since(mark).iter().filter(|n| n.text.contains("Web Mercator stops")).map(|n| (n.text.clone(), n.loss())).collect();
    assert_eq!(cut.len(), 1, "{:?}", s.notices_since(mark));
    assert!(cut[0].0.starts_with("merc_gw: the environment's extent reaches 20°S to 89°N"), "{cut:?}");
    // A loss, with its code, so --strict sees it.
    assert_eq!(cut[0].1, Some(rustgis_data::loss::LossCode::DroppedCells));

    // An extent wholly past the limit is refused, and the error still says what was left out of
    // the points, as any other surface that can't be made.
    let mut gaps = Dataset::new("gaps", GeometryType::Point, vec![Field::new("v", FieldType::Double)]);
    for (x, y, v) in [(-20.0, 80.0, 1.0), (20.0, 84.0, 2.0), (10.0, 82.0, 4.0)] {
        gaps.push(Some(Geometry::Point(Coord::new(x, y))), vec![V::Float(v)]);
    }
    gaps.push(None, vec![V::Float(5.0)]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, gaps);
    s.run("gp.env", &json!({"extent": [-10.0, 86.0, 10.0, 89.0]})).unwrap();
    let e = s.run("analysis.interpolate", &json!({"layer": "gaps", "field": "v", "crs": "EPSG:3857", "cellSize": 50000})).unwrap_err();
    assert!(e.starts_with("the environment's extent reaches 86°N to 89°N, wholly past Web Mercator's limit"), "{e}");
    assert!(e.ends_with("(1 features with no geometry or no usable point left out)"), "{e}");
}

/// `share.exportMap` to a `.tif` writes the view placed on the ground (#1561): in the map's
/// projection, each pixel where the view drew it, RGB; a turned view north up over its box, and
/// says so; a tilted view, the globe and junk refused.
#[test]
fn export_map_to_geotiff_places_the_view_on_the_ground() {
    use rustgis_data::raster::{Crs, geotiff};
    use rustgis_geom::{Coord, lonlat_to_merc};
    let mut s = world();
    s.map_mut().basemap = rustgis_map::Basemap::Blank;
    // The export's size is the view's, so its pixel is the camera's resolution.
    s.view_size = (400.0, 300.0);
    s.run("map.goToXY", &json!({"lon": 5.0, "lat": 47.0, "scale": 20_000_000})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-map-tif-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("view.tif");
    let read = |p: &std::path::Path| geotiff::read(std::io::Cursor::new(std::fs::read(p).unwrap()), "view").unwrap();
    let out = s.run("share.exportMap", &json!({"path": path.display().to_string(), "width": 400, "height": 300})).unwrap();
    assert_eq!((out["width"].as_u64(), out["height"].as_u64(), out["crs"].as_str()), (Some(400), Some(300), Some("EPSG:3857")));
    let r = read(&path);
    // RGB: a drawn view is opaque.
    assert_eq!((r.width, r.height, r.crs, r.bands.len()), (400, 300, Crs::WebMercator, 3));
    // Its grid is the view's: the centre in the middle, the camera's resolution a pixel.
    let cam = s.map().camera;
    let t = r.transform;
    assert!((t.pixel_width - cam.res).abs() < 1e-6 * cam.res && (t.pixel_height + cam.res).abs() < 1e-6 * cam.res, "{t:?}");
    assert!((t.origin_x + 200.0 * cam.res - cam.center.x).abs() < 1e-3 && (t.origin_y - 150.0 * cam.res - cam.center.y).abs() < 1e-3);
    // Land and sea where they are: the pixel at a place inland differs from one at sea.
    let at = |r: &rustgis_data::raster::Raster, lon: f64, lat: f64| {
        let m = lonlat_to_merc(Coord::new(lon, lat));
        let (c, row) = (
            ((m.x - r.transform.origin_x) / r.transform.pixel_width) as usize,
            ((m.y - r.transform.origin_y) / r.transform.pixel_height) as usize,
        );
        let i = row * r.width as usize + c;
        r.bands.iter().map(|b| b.data[i]).collect::<Vec<f32>>()
    };
    let (land, sea) = (at(&r, 10.0, 50.0), at(&r, -20.0, 45.0));
    assert_ne!(land, sea, "land {land:?}, sea {sea:?}");
    // The same view exported twice is the same picture: a turned one is a different grid.
    s.run("map.setBearing", &json!({"bearing": 30})).unwrap();
    let turned = dir.join("turned.tif");
    let out = s.run("share.exportMap", &json!({"path": turned.display().to_string(), "width": 400, "height": 300})).unwrap();
    let r2 = read(&turned);
    assert!(r2.width > 400 && r2.height > 300, "{} × {}", r2.width, r2.height);
    assert!(s.notices.iter().any(|n| n.text.contains("turned 30°")), "{out}");
    // North up over the box: the same place lands on the same ground.
    assert_eq!(at(&r2, 10.0, 50.0), land);
    assert!((r2.transform.pixel_width - cam.res).abs() < 1e-6 * cam.res);
    // At 100 DPI the box isn't a whole number of pixels: the picture still covers all of it.
    let at100 = dir.join("turned-100.tif");
    s.run("share.exportMap", &json!({"path": at100.display().to_string(), "width": 400, "height": 300, "dpi": 100})).unwrap();
    let r3 = read(&at100);
    let (bw, bh) = s.map().camera.rotated_size(400.0, 300.0);
    let cell = r3.transform.pixel_width;
    assert!(
        f64::from(r3.width) * cell >= bw * cam.res - 1e-6 && f64::from(r3.height) * cell >= bh * cam.res - 1e-6,
        "{} × {}",
        r3.width,
        r3.height
    );
    s.run("map.setBearing", &json!({"bearing": 0})).unwrap();
    // `cog` writes a cloud-optimised one; it's for a GeoTIFF only.
    let cog = dir.join("view-cog.tif");
    let out = s.run("share.exportMap", &json!({"path": cog.display().to_string(), "width": 400, "height": 300, "cog": true})).unwrap();
    assert!(out["bytes"].as_u64().unwrap() > 0);
    // Written by the tiled writer: its tiling is in the answer, as Export Raster gives it.
    assert!(out["cog"]["overviews"].is_u64() && out["cog"]["bigTiff"] == false, "{out}");
    assert_eq!(read(&cog).width, 400);
    let png = dir.join("view.png");
    let e = s.run("share.exportMap", &json!({"path": png.display().to_string(), "cog": true})).unwrap_err();
    assert!(e.contains("cog is for a GeoTIFF"), "{e}");
    let e = s.run("share.exportMap", &json!({"path": cog.display().to_string(), "cog": "yes"})).unwrap_err();
    assert!(e.contains("cog must be true or false"), "{e}");
    // A view past 8000 points (no size given) is cut to its middle, and says so, as a PNG does;
    // one that fits says nothing.
    let n = s.notices.len();
    s.run("share.exportMap", &json!({"path": path.display().to_string()})).unwrap();
    assert!(!s.notices[n..].iter().any(|x| x.text.contains("cut to its middle")));
    s.view_size = (9000.0, 300.0);
    for file in ["wide.tif", "wide.png"] {
        let n = s.notices.len();
        s.run("share.exportMap", &json!({"path": dir.join(file).display().to_string()})).unwrap();
        assert!(s.notices[n..].iter().any(|x| x.text.contains("9000 × 300 points") && x.text.contains("cut to its middle")), "{file}");
    }
    // A size given draws the whole view, so nothing is cut.
    let n = s.notices.len();
    s.run("share.exportMap", &json!({"path": dir.join("fit.tif").display().to_string(), "width": 4000})).unwrap();
    assert!(!s.notices[n..].iter().any(|x| x.text.contains("cut to its middle") || x.text.contains("points is more than")));
    // The whole 9000-point view in 4000 points: each pixel 2.25 of the camera's, the same centre.
    let fit = read(&dir.join("fit.tif"));
    let cam = s.map().camera;
    assert_eq!((fit.width, fit.height), (4000, 300));
    assert!((fit.transform.pixel_width - 2.25 * cam.res).abs() < 1e-6 * cam.res, "{:?}", fit.transform);
    assert!((fit.transform.origin_x + 2000.0 * fit.transform.pixel_width - cam.center.x).abs() < 1e-3);
    // Square pixels, and the centre down the middle too.
    assert!((fit.transform.pixel_height + fit.transform.pixel_width).abs() < 1e-9 * cam.res, "{:?}", fit.transform);
    assert!((fit.transform.origin_y + 150.0 * fit.transform.pixel_height - cam.center.y).abs() < 1e-3);
    s.view_size = (400.0, 300.0);
    // A size given past the limit is drawn at the limit, and says so.
    let n = s.notices.len();
    let out = s.run("share.exportMap", &json!({"path": dir.join("big.tif").display().to_string(), "width": 9000, "height": 150})).unwrap();
    assert_eq!(out["width"], 8000);
    assert!(
        s.notices[n..].iter().any(|x| x.text.contains("a width of 9000 points") && x.text.contains("drawn at 8000")),
        "{:?}",
        &s.notices[n..]
    );
    assert!(!s.notices[n..].iter().any(|x| x.text.contains("height of")));
    // `fit` lowers the DPI to what fits 8192 pixels a side, and says so; one that fits stays.
    let fitted = |s: &mut Session, file: &str| {
        let n = s.notices.len();
        let out = s.run("share.exportMap", &json!({"path": dir.join(file).display().to_string(), "dpi": 192, "fit": true})).unwrap();
        let lowered = |x: &&rustgis_engine::Notice| x.loss() == Some(rustgis_engine::data::loss::LossCode::ApproximatedResolution);
        let said = s.notices[n..]
            .iter()
            .filter(lowered)
            .find_map(|x| x.text.split("drawn at ").nth(1).and_then(|t| t.split(' ').next()).map(str::to_string));
        (out, said)
    };
    // The fit follows the long side: the views below are a few points high, so the pictures that
    // prove it stay small.
    s.view_size = (1200.0, 80.0);
    assert_eq!(fitted(&mut s, "small.tif").1, None);
    assert_eq!(fitted(&mut s, "small.png").1, None);
    s.view_size = (5000.0, 30.0);
    // 8192 × 96 / 5000 = 157.3: whole DPI, down.
    let (out, said) = fitted(&mut s, "wide.tif");
    assert_eq!((said.as_deref(), out["width"].as_u64()), (Some("157"), Some(8177)));
    assert_eq!(fitted(&mut s, "wide.png").1.as_deref(), Some("157"));
    // Past 8000 points the view is clamped first: 16000 wide fits 98 DPI.
    s.view_size = (16000.0, 30.0);
    assert_eq!(fitted(&mut s, "huge.tif").1.as_deref(), Some("98"));
    // 3000 points fit 192 DPI (6000 pixels).
    s.view_size = (3000.0, 30.0);
    assert_eq!(fitted(&mut s, "square.tif").1, None);
    // A GeoTIFF of a turned view counts its box, a PNG is drawn turned in the view's own size: 4095
    // × 100 points turned 1° is a box 4096.12 wide, 8192.24 pixels at 192 DPI, rounded out as
    // the GeoTIFF's canvas is (8193, one past the most): lowered to 191 DPI, and written. The PNG
    // is 8190 pixels, and fits.
    s.view_size = (4095.0, 100.0);
    s.run("map.setBearing", &json!({"bearing": 1})).unwrap();
    let (out, said) = fitted(&mut s, "edge.tif");
    assert_eq!(said.as_deref(), Some("191"), "{out}");
    assert!(out["bytes"].as_u64().is_some_and(|b| b > 0), "{out}");
    assert_eq!(fitted(&mut s, "edge.png").1, None);
    s.run("map.setBearing", &json!({"bearing": 0})).unwrap();
    // The app's download and clipboard copy (no size given) fit too: 5000 points at 192 DPI is
    // drawn at 157, and said.
    s.view_size = (5000.0, 30.0);
    let n = s.notices.len();
    let png = rustgis_engine::cmd::share::map_png_fitted(&mut s, 192.0).unwrap();
    assert_eq!(rustgis_render::decode_png(&png).map(|p| p.width()), Some(8177));
    let lowered = s.notices[n..].iter().find(|x| x.text.contains("drawn at 157 DPI")).unwrap();
    assert_eq!(lowered.loss(), Some(rustgis_engine::data::loss::LossCode::ApproximatedResolution));
    let n = s.notices.len();
    s.view_size = (400.0, 300.0);
    rustgis_engine::cmd::share::map_png_fitted(&mut s, 192.0).unwrap();
    assert!(!s.notices[n..].iter().any(|x| x.loss().is_some() || x.text.contains("DPI") || x.text.contains("cut")));
    // A view past 8000 points is cut to its middle, and said.
    s.view_size = (9000.0, 300.0);
    let n = s.notices.len();
    let png = rustgis_engine::cmd::share::map_png_fitted(&mut s, 96.0).unwrap();
    assert_eq!(rustgis_render::decode_png(&png).map(|p| (p.width(), p.height())), Some((8000, 300)));
    assert!(
        s.notices[n..].iter().any(|x| x.text.contains("cut to its middle") && x.text.contains("share.exportMap")),
        "{:?}",
        &s.notices[n..]
    );
    // A DPI below the least is drawn at 48 (export_view clamps it before the fit looks at it).
    s.view_size = (6000.0, 300.0);
    rustgis_engine::cmd::share::map_png_fitted(&mut s, 30.0).unwrap();
    s.view_size = (400.0, 300.0);
    let e = s.run("share.exportMap", &json!({"path": path.display().to_string(), "fit": "yes"})).unwrap_err();
    assert!(e.contains("fit must be true or false"), "{e}");
    // A size below 16 points, and a dpi outside 48 to 600, are drawn at the limit, and say so.
    let n = s.notices.len();
    let out = s
        .run("share.exportMap", &json!({"path": dir.join("tiny.tif").display().to_string(), "width": 5, "height": 100, "dpi": 30}))
        .unwrap();
    assert_eq!(out["width"], 8);
    let said: Vec<&str> = s.notices[n..].iter().map(|x| x.text.as_str()).collect();
    assert!(said.iter().any(|t| t.contains("a width of 5 points is less than the 16")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("a dpi of 30 is outside 48 to 600, so it is drawn at 48")), "{said:?}");
    assert!(!said.iter().any(|t| t.contains("height of")), "{said:?}");
    // 600 DPI is 6.25 pixels a point, as the command says, not cut to 576.
    let fine = dir.join("fine.tif");
    let out = s.run("share.exportMap", &json!({"path": fine.display().to_string(), "width": 100, "height": 100, "dpi": 600})).unwrap();
    assert_eq!((out["width"].as_u64(), out["height"].as_u64()), (Some(625), Some(625)));
    // A PNG past the canvas's 8192 pixels a side is refused too, not cut off at its top left.
    let e = s.run("share.exportMap", &json!({"path": dir.join("big.png").display().to_string(), "width": 5000, "dpi": 192})).unwrap_err();
    assert!(e.contains("10000") && e.contains("8192"), "{e}");
    // Too many pixels a side is refused, saying how many.
    let e = s.run("share.exportMap", &json!({"path": path.display().to_string(), "width": 8000, "dpi": 192})).unwrap_err();
    assert!(e.contains("16000") && e.contains("8192") && !e.contains("turned"), "{e}");
    // A tilted map and the globe are refused, and write nothing.
    let none = dir.join("none.tif");
    s.run("map.setPitch", &json!({"pitch": 40})).unwrap();
    let e = s.run("share.exportMap", &json!({"path": none.display().to_string()})).unwrap_err();
    assert!(e.contains("tilted 40°"), "{e}");
    s.run("map.setPitch", &json!({"pitch": 0})).unwrap();
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    let e = s.run("share.exportMap", &json!({"path": none.display().to_string()})).unwrap_err();
    assert!(e.contains("globe can't be saved as a GeoTIFF"), "{e}");
    s.run("map.projection", &json!({"type": "mercator"})).unwrap();
    // So is a map of another body, whose ground no Earth system holds.
    s.run("map.body", &json!({"name": "mars", "basemap": false})).unwrap();
    let e = s.run("share.exportMap", &json!({"path": none.display().to_string()})).unwrap_err();
    assert!(e.contains("a map of Mars can't be saved as a GeoTIFF"), "{e}");
    assert!(!none.exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// A map in an ESRI projection is saved in the system it is drawn in, not by the code's PROJ
/// definition, which places World Miller 21 km off and older datums by up to hundreds of metres
/// (#5474).
#[test]
fn export_map_to_geotiff_keeps_an_esri_projections_place() {
    use rustgis_data::raster::geotiff;
    use rustgis_geom::{Coord, wgs84_distance_m};
    let mut s = world();
    s.map_mut().basemap = rustgis_map::Basemap::Blank;
    let path = std::env::temp_dir().join(format!("rustgis-esri-map-{}.tif", std::process::id()));
    // World Miller, South America Albers and Korean 1985 Central Belt; World Robinson was right.
    for (code, lon, lat) in
        [("ESRI:54003", 20.0, 40.0), ("ESRI:102033", -60.0, -15.0), ("ESRI:102086", 127.5, 37.0), ("ESRI:54030", 20.0, 40.0)]
    {
        s.run("map.projection", &json!({"type": code})).unwrap();
        s.run("map.goToXY", &json!({"lon": lon, "lat": lat, "scale": 500})).unwrap();
        for cog in [false, true] {
            let out = s.run("share.exportMap", &json!({"path": path, "width": 64, "height": 64, "cog": cog})).unwrap();
            assert_eq!(out["crs"], code);
            let r = geotiff::read(std::io::Cursor::new(std::fs::read(&path).unwrap()), "map").unwrap();
            let t = r.transform;
            let middle = Coord::new(t.origin_x + 32.0 * t.pixel_width, t.origin_y + 32.0 * t.pixel_height);
            let at = r.crs.transformer().unwrap().to_lonlat(middle).unwrap();
            let off = wgs84_distance_m(at, Coord::new(lon, lat));
            assert!(off < 0.1, "{code}, cog {cog}: the file's centre is {off} m off, at {at:?}");
        }
    }
    std::fs::remove_file(&path).unwrap();
}

/// A GeoTIFF of a map in another projection is in that projection: an EPSG one by its code,
/// another by its definition; one the GeoTIFF keys can't say is refused.
#[test]
fn export_map_to_geotiff_keeps_the_maps_projection() {
    use rustgis_data::raster::{Crs, geotiff};
    let mut s = world();
    s.map_mut().basemap = rustgis_map::Basemap::Blank;
    s.run("map.goToXY", &json!({"lon": 7.45, "lat": 46.95, "scale": 2_000_000})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-map-tif-crs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let read = |p: &std::path::Path| geotiff::read(std::io::Cursor::new(std::fs::read(p).unwrap()), "view").unwrap();
    s.run("map.projection", &json!({"type": "EPSG:2056"})).unwrap();
    let lv95 = dir.join("lv95.tif");
    let out = s.run("share.exportMap", &json!({"path": lv95.display().to_string(), "width": 200, "height": 200})).unwrap();
    assert_eq!(out["crs"], "EPSG:2056");
    let r = read(&lv95);
    assert_eq!(r.crs, Crs::Epsg(2056));
    // Bern's centre in LV95 metres (about 2 600 000, 1 200 000) is near the middle of the image.
    let (cx, cy) = (r.transform.origin_x + 100.0 * r.transform.pixel_width, r.transform.origin_y + 100.0 * r.transform.pixel_height);
    assert!((cx - 2_600_000.0).abs() < 5_000.0 && (cy - 1_200_000.0).abs() < 5_000.0, "{cx} {cy}");
    // A code on another datum (US National Atlas Equal Area on NAD27, EPSG:9311): the view's
    // coordinates are where the reopened GeoTIFF's system puts each place, the map drawing with
    // the same datum transformation as data in the code.
    s.run("map.projection", &json!({"type": "EPSG:9311"})).unwrap();
    s.run("map.goToXY", &json!({"lon": -100.0, "lat": 40.0, "scale": 2_000_000})).unwrap();
    let laea = dir.join("laea.tif");
    s.run("share.exportMap", &json!({"path": laea.display().to_string(), "width": 200, "height": 200})).unwrap();
    let r = read(&laea);
    assert_eq!(r.crs, Crs::Epsg(9311));
    let projector = rustgis_map::projection::Projector::new("EPSG:9311").unwrap();
    for place in [rustgis_geom::Coord::new(-100.0, 40.0), rustgis_geom::Coord::new(-100.3, 40.2)] {
        let view = projector.forward(place).unwrap();
        let file = r.crs.transformer().unwrap().from_lonlat(place).unwrap();
        assert!((view.x - file.x).hypot(view.y - file.y) < 1e-3, "{view:?} {file:?}");
        // At the pixel the export put it.
        let (col, row) =
            ((file.x - r.transform.origin_x) / r.transform.pixel_width, (file.y - r.transform.origin_y) / r.transform.pixel_height);
        let (vcol, vrow) =
            ((view.x - r.transform.origin_x) / r.transform.pixel_width, (view.y - r.transform.origin_y) / r.transform.pixel_height);
        assert!(
            (col - vcol).abs() < 1e-6 && (row - vrow).abs() < 1e-6 && (0.0..200.0).contains(&col) && (0.0..200.0).contains(&row),
            "{col} {row}"
        );
    }
    // A local view (azimuthal equidistant about Bern) by its definition.
    s.run("map.projection", &json!({"type": "local:7.45,46.95"})).unwrap();
    let local = dir.join("local.tif");
    s.run("share.exportMap", &json!({"path": local.display().to_string(), "width": 200, "height": 200})).unwrap();
    let r = read(&local);
    assert!(r.crs.custom_def().is_some_and(|d| d.proj4.contains("+proj=aeqd")), "{:?}", r.crs);
    // One the GeoTIFF projection keys can't say (Mollweide) goes in an ESRI PE citation, as GDAL
    // 3.12.1 writes it, and reads back as that projection.
    s.run("map.projection", &json!({"type": "mollweide"})).unwrap();
    let moll = dir.join("moll.tif");
    s.run("share.exportMap", &json!({"path": moll.display().to_string(), "width": 200, "height": 100})).unwrap();
    let r = read(&moll);
    assert!(r.crs.custom_def().is_some_and(|d| d.proj4.starts_with("+proj=moll")), "{:?}", r.crs.custom_def());
    let bern = rustgis_geom::Coord::new(7.45, 46.95);
    let view = rustgis_map::projection::Projector::new("mollweide").unwrap().forward(bern).unwrap();
    let back = r.crs.transformer().unwrap().from_lonlat(bern).unwrap();
    assert!((view.x - back.x).hypot(view.y - back.y) < 1e-3, "{view:?} {back:?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A diagram on aggregated points or extruded polygons says when it won't show, once, naming the
/// layer, whichever of the two is set second; a diagram on a plain layer says nothing of the kind
/// (#1596).
#[test]
fn a_diagram_that_wont_show_says_why() {
    let mut s = world();
    // The diagram notices since `mark` are exactly one, about `layer`'s diagram for `why`.
    let said = |s: &Session, mark: u64, layer: &str, why: &str| {
        let about: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|t| t.contains("its diagram")).collect();
        about.len() == 1 && about.iter().all(|t| t.contains(&format!("Layer '{layer}'")) && t.contains(why))
    };
    let any = |s: &Session, mark: u64| s.notices_since(mark).iter().any(|n| n.text.contains("its diagram"));
    let (binned, tilted) = ("aggregated into bins", "when a flat map is tilted");
    // Plain layers: no notice.
    let mark = s.notice_mark();
    s.run("layer.diagram", &json!({"layer": "Cities", "kind": "pie", "fields": ["pop_max"], "size": 8})).unwrap();
    s.run("layer.diagram", &json!({"layer": "Countries", "kind": "pie", "fields": ["pop_est"], "size": 8})).unwrap();
    assert!(!any(&s, mark), "{:?}", s.notices_since(mark));
    // Aggregation after the diagram, and a diagram after aggregation.
    let mark = s.notice_mark();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "hexagon"})).unwrap();
    assert!(said(&s, mark, "Cities", binned), "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("layer.diagram", &json!({"layer": "Cities", "kind": "bar", "fields": ["pop_max"], "size": 8})).unwrap();
    assert!(said(&s, mark, "Cities", binned), "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "none"})).unwrap();
    assert!(!any(&s, mark), "aggregation off: {:?}", s.notices_since(mark));
    assert!(s.map().layer_by_name("Cities").is_some_and(|l| l.diagram.is_some() && l.aggregation.is_none()), "binning off, diagram kept");
    // Extrusion: not shown in a tilted flat map.
    let mark = s.notice_mark();
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "height", "height": 1000})).unwrap();
    assert!(said(&s, mark, "Countries", tilted), "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("layer.diagram", &json!({"layer": "Countries", "kind": "pie", "fields": ["pop_est"], "size": 8})).unwrap();
    assert!(said(&s, mark, "Countries", tilted), "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "none"})).unwrap();
    assert!(!any(&s, mark), "extrusion off: {:?}", s.notices_since(mark));
    assert!(
        s.map().layer_by_name("Countries").is_some_and(|l| l.diagram.is_some() && l.extrusion.is_none()),
        "extrusion off, diagram kept"
    );
    // A layer's first diagram, set after the effect, says so too.
    s.run("layer.clearDiagram", &json!({"layer": "Cities"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "square"})).unwrap();
    assert!(!any(&s, mark), "no diagram yet: {:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("layer.diagram", &json!({"layer": "Cities", "kind": "pie", "fields": ["pop_max"], "size": 8})).unwrap();
    assert!(said(&s, mark, "Cities", binned), "{:?}", s.notices_since(mark));
    s.run("layer.clearDiagram", &json!({"layer": "Countries"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "height", "height": 1000})).unwrap();
    assert!(!any(&s, mark), "no diagram yet: {:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("layer.diagram", &json!({"layer": "Countries", "kind": "pie", "fields": ["pop_est"], "size": 8})).unwrap();
    assert!(said(&s, mark, "Countries", tilted), "{:?}", s.notices_since(mark));
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "none"})).unwrap();
    // On the globe too: the map may be made flat and tilted later, and the notice says the globe
    // shows the chart.
    s.map_mut().projection = rustgis_map::Projection::Globe;
    let mark = s.notice_mark();
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "height", "height": 1000})).unwrap();
    assert!(said(&s, mark, "Countries", "on the globe"), "globe: {:?}", s.notices_since(mark));
}

/// `raster.spectral` reads several points (one off the raster said, its values null), and every
/// answer gives the bands' wavelengths in nanometres, read back from the GeoTIFF's GDAL metadata;
/// a raster whose file gives none has none.
#[test]
fn spectral_profiles_at_points_with_wavelengths() {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let tiff = |wavelengths: bool| {
        let gt = GeoTransform { origin_x: 10.0, origin_y: 45.0, pixel_width: 0.01, pixel_height: -0.01 };
        // Red, green, blue: 30 + i, 20 + i, 10 + i at pixel i.
        let bands = (0..3).map(|b| (0..16).map(|i| (30 - b * 10 + i) as f32).collect()).collect();
        let mut r = Raster::new("scene", 4, 4, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
        if wavelengths {
            for ((band, nm), name) in r.bands.iter_mut().zip([665.0, 560.0, 490.0]).zip(["Red", "Green", "Blue"]) {
                band.wavelength = Some(nm);
                band.name = name.to_string();
            }
        }
        base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap())
    };
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": tiff(true)})).unwrap();
    s.run("layer.addDataBytes", &json!({"fileName": "plain.tif", "data": tiff(false)})).unwrap();
    let mark = s.notice_mark();
    let v = s.run("raster.spectral", &json!({"layer": "scene", "points": [[10.005, 44.995], [10.015, 44.985], [20.0, 10.0]]})).unwrap();
    assert_eq!(v["wavelengths"], json!([665.0, 560.0, 490.0]), "{v}");
    assert_eq!(v["wavelengthUnit"], "nm");
    assert_eq!(v["bands"].as_array().map(Vec::len), Some(3));
    assert_eq!(v["profiles"][0]["pixel"], json!([0, 0]));
    assert_eq!(v["profiles"][0]["values"], json!([30.0, 20.0, 10.0]));
    assert_eq!(v["profiles"][1]["pixel"], json!([1, 1]));
    assert_eq!(v["profiles"][1]["values"], json!([35.0, 25.0, 15.0]));
    assert_eq!(v["profiles"][2]["pixel"], Value::Null);
    assert_eq!(v["profiles"][2]["values"], json!([null, null, null]));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said, ["scene: 1 of 3 points fall outside the raster: their values are null"]);
    // All inside: nothing said.
    let mark = s.notice_mark();
    s.run("raster.spectral", &json!({"layer": "scene", "points": [[10.005, 44.995]]})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    // One point and a zone give the wavelengths too; a file without them gives none.
    let one = s.run("raster.spectral", &json!({"layer": "scene", "lon": 10.005, "lat": 44.995})).unwrap();
    assert_eq!(one["wavelengths"], json!([665.0, 560.0, 490.0]));
    assert_eq!(one["values"], json!([30.0, 20.0, 10.0]));
    // A resampled raster keeps its bands' names and wavelengths.
    s.run("raster.process", &json!({"layer": "scene", "operation": "resample", "factor": 2, "name": "half"})).unwrap();
    let half = s.run("raster.spectral", &json!({"layer": "half", "lon": 10.005, "lat": 44.995})).unwrap();
    assert_eq!(half["wavelengths"], json!([665.0, 560.0, 490.0]));
    assert_eq!((&one["bands"], &half["bands"]), (&json!(["Red", "Green", "Blue"]), &json!(["Red", "Green", "Blue"])), "{half}");
    let plain = s.run("raster.spectral", &json!({"layer": "plain", "points": [[10.005, 44.995]]})).unwrap();
    assert!(plain.get("wavelengths").is_none(), "{plain}");
    // Points read before one point: the point left out is said.
    let mark = s.notice_mark();
    let both = s.run("raster.spectral", &json!({"layer": "scene", "lon": 10.015, "lat": 44.985, "points": [[10.005, 44.995]]})).unwrap();
    assert_eq!(both["profiles"][0]["pixel"], json!([0, 0]));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said, ["scene: lon and lat left out: points are read"]);
    // A zone is read before both, and says so.
    let ring = "[10.001, 44.999], [10.019, 44.999], [10.019, 44.981], [10.001, 44.981], [10.001, 44.999]";
    let zone = format!(r#"{{"type":"Feature","properties":{{}},"geometry":{{"type":"Polygon","coordinates":[[{ring}]]}}}}"#);
    s.run("layer.addDataText", &json!({"fileName": "zone.geojson", "text": zone})).unwrap();
    for (extra, left) in [
        (json!({"lon": 10.005, "lat": 44.995}), "lon and lat"),
        (json!({"points": [[10.005, 44.995]]}), "points"),
        (json!({"points": [[10.005, 44.995]], "lon": 10.005}), "points, lon and lat"),
    ] {
        let mut params = json!({"layer": "scene", "zone": "zone"});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let mark = s.notice_mark();
        let v = s.run("raster.spectral", &params).unwrap();
        assert!(v["pixels"].as_u64().is_some_and(|n| n > 0), "{v}");
        assert_eq!((&v["wavelengths"], &v["wavelengthUnit"]), (&json!([665.0, 560.0, 490.0]), &json!("nm")), "{v}");
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said, [format!("scene: {left} left out: the zone's mean is read")]);
    }
    // A run that fails says nothing of what it left out.
    let mark = s.notice_mark();
    s.run("raster.spectral", &json!({"layer": "scene", "lon": 10.005, "lat": 44.995, "points": [[20.0, 10.0]]})).unwrap_err();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said, ["the point is outside the raster"], "only the error is said");
    // Points that can't be read are errors.
    for (points, error) in [
        (json!([[20.0, 10.0], [30.0, 10.0]]), "every point is outside the raster"),
        (json!([[20.0, 10.0]]), "the point is outside the raster"),
        (json!([]), "points is empty"),
        (json!("10,45"), "points is a list"),
        (json!([[10.0, 45.0], [10.0]]), "point 2 isn't [lon, lat]"),
        (json!([[10.0, "45"]]), "point 1 isn't [lon, lat]"),
        (json!(vec![[10.005, 44.995]; 1001]), "at most 1000"),
    ] {
        let e = s.run("raster.spectral", &json!({"layer": "scene", "points": points})).unwrap_err();
        assert!(e.contains(error), "{e}");
    }
}

#[test]
fn area_display_expressions_survive_refused_geometry_edits() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    use rustgis_map::color::Ramp;
    use rustgis_map::symbology::Renderer;
    for config in 0..6 {
        let mut data = Dataset::new("Area display", GeometryType::Polygon, vec![]);
        data.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.0, 0.0),
                Coord::new(1.0, 1.0),
                Coord::new(0.0, 0.0),
            ]]])),
            vec![],
        );
        let mut session = new_session(Project::default());
        let id = session.map_mut().add_dataset(data);
        let layer = session.map_mut().layer_mut(id).unwrap();
        match config {
            0 => layer.definition_query = Some("$area > 0".into()),
            1 => layer.display_filters.push(rustgis_map::effects::DisplayFilter {
                name: "Area".into(),
                where_: "$area > 0".into(),
                min_scale: None,
                max_scale: None,
            }),
            2 => layer.renderer = Renderer::unique_by(&layer.dataset, &[], "$area", Ramp::default(), layer.renderer.base_symbol()).unwrap(),
            3 => layer.symbol_by.size = Some("$area".into()),
            4 => layer.labels.default.by.text = Some("$area".into()),
            _ => layer.labels.default.where_ = Some("$area > 0".into()),
        }
        let result = session.run("edit.addFeature", &json!({"layer":"Area display","geometry":{"type":"Polygon","coordinates":[[[-180,90],[180,90],[-90,-90],[90,-80],[-180,90]]]}}));
        assert!(result.is_err_and(|error| error.to_string().contains("area is ambiguous")), "configuration {config}");
        assert_eq!(session.map().layer(id).unwrap().dataset.features.len(), 1);
        assert_eq!(session.map().layer(id).unwrap().visible_rows(), [true]);
        session
            .run(
                "edit.addFeature",
                &json!({"layer":"Area display","geometry":{"type":"Polygon","coordinates":[[[2,0],[3,0],[3,1],[2,0]]]}}),
            )
            .unwrap();
        assert_eq!(session.map().layer(id).unwrap().dataset.features.len(), 2);
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn reload_streamed_unknown_geometry_gets_a_visible_default_and_known_geometry_keeps_style() {
    use rustgis_data::GeometryType;
    use rustgis_map::{Renderer, Symbol};
    for (known, styled) in [(false, false), (false, true), (true, true)] {
        let dir = std::env::temp_dir().join(format!("rustgis-reload-empty-stream-{}-{known}-{styled}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("points.geojson");
        let points = json!({
            "type": "FeatureCollection", "features": [{
                "type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1, 2]}
            }]
        });
        let initial = if known { points.clone() } else { json!({"type": "FeatureCollection", "features": []}) };
        std::fs::write(&path, initial.to_string()).unwrap();
        let mut s = new_session(Project::default());
        let id = s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
        let layer = s.map_mut().layer_mut(id).unwrap();
        assert!(layer.is_streamed());
        assert_eq!(layer.dataset.geometry_type, if known { GeometryType::Point } else { GeometryType::None });
        let mut custom = Symbol::default_for(layer.dataset.geometry_type, id);
        custom.size = 31.0;
        if styled {
            layer.renderer = Renderer::Single(custom);
        }
        let revision = layer.replacement_revision();
        std::fs::write(&path, points.to_string()).unwrap();
        s.run("layer.reloadData", &json!({"layer": id})).unwrap();
        let layer = s.map().layer(id).unwrap();
        assert_eq!(layer.dataset.geometry_type, GeometryType::Point);
        assert_ne!(layer.replacement_revision(), revision);
        let expected = if styled { custom } else { Symbol::default_for(GeometryType::Point, id) };
        assert_eq!(layer.renderer, Renderer::Single(expected));
        assert!(expected.size > 0.0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// A layer copied or added from a layer file gets a new id but keeps its renderer: an untouched
/// no-geometry default seeded by its old id still becomes a visible default on reload.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn reload_gives_a_visible_default_to_an_untyped_layer_whose_default_came_from_another_id() {
    use rustgis_data::GeometryType;
    use rustgis_map::{Renderer, Symbol};
    let dir = std::env::temp_dir().join(format!("rustgis-reload-reid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("points.geojson");
    std::fs::write(&path, json!({"type": "FeatureCollection", "features": []}).to_string()).unwrap();
    let mut s = new_session(Project::default());
    let id = s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
    let old_seed = id + 3;
    s.map_mut().layer_mut(id).unwrap().renderer = Renderer::Single(Symbol::default_for(GeometryType::None, old_seed));
    let points = json!({"type": "FeatureCollection", "features": [{
        "type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1, 2]}
    }]});
    std::fs::write(&path, points.to_string()).unwrap();
    s.run("layer.reloadData", &json!({"layer": id})).unwrap();
    let layer = s.map().layer(id).unwrap();
    assert_eq!(layer.renderer, Renderer::Single(Symbol::default_for(GeometryType::Point, old_seed)));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn reload_editable_unknown_geometry_gets_a_visible_default_and_known_geometry_keeps_style() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType, raster::Crs, source::gpkg};
    use rustgis_map::{Renderer, Symbol};
    for (known, styled) in [(false, false), (false, true), (true, true)] {
        let dir = std::env::temp_dir().join(format!("rustgis-reload-empty-editable-{}-{known}-{styled}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("points.gpkg");
        let mut data = Dataset::new("points", GeometryType::Point, vec![]);
        if known {
            data.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        }
        gpkg::write_in(&data, &path, Crs::LonLat).unwrap();
        if !known {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = 'GEOMETRY' WHERE table_name = 'points'", []).unwrap();
        }
        let mut s = new_session(Project::default());
        let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "points"})).unwrap()["layer"].as_u64().unwrap() as u32;
        let layer = s.map_mut().layer_mut(id).unwrap();
        assert_eq!(layer.dataset.geometry_type, if known { GeometryType::Point } else { GeometryType::None });
        let mut custom = Symbol::default_for(layer.dataset.geometry_type, id);
        custom.size = 31.0;
        if styled {
            layer.renderer = Renderer::Single(custom);
        }
        let revision = layer.replacement_revision();
        data.push(Some(Geometry::Point(Coord::new(3.0, 4.0))), vec![]);
        let replacement = dir.join("replacement.gpkg");
        gpkg::write_in(&data, &replacement, Crs::LonLat).unwrap();
        std::fs::copy(replacement, &path).unwrap();
        s.run("layer.reloadData", &json!({"layer": id})).unwrap();
        let layer = s.map().layer(id).unwrap();
        assert_eq!(layer.dataset.geometry_type, GeometryType::Point);
        assert_ne!(layer.replacement_revision(), revision);
        let expected = if styled { custom } else { Symbol::default_for(GeometryType::Point, id) };
        assert_eq!(layer.renderer, Renderer::Single(expected));
        assert!(expected.size > 0.0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn reload_failure_guidance_distinguishes_editable_geopackages_from_linked_files() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType, io, raster::Crs, source::gpkg};
    let dir = std::env::temp_dir().join(format!("rustgis-reload-failure-guidance-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for editable in [true, false] {
        let path = dir.join(format!("points-{editable}.gpkg"));
        let mut original = Dataset::new("points", GeometryType::Point, vec![]);
        original.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        gpkg::write_in(&original, &path, Crs::LonLat).unwrap();
        let mut s = new_session(Project::default());
        let command = if editable { "gpkg.addLayer" } else { "layer.addData" };
        let id = s.run(command, &json!({"path": path, "table": "points", "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
        assert_eq!(s.map().layer(id).unwrap().gpkg.is_some(), editable);
        let before = serde_json::to_value(s.map().layer(id).unwrap()).unwrap();
        let mut replacement = Dataset::new("points", GeometryType::Polyline, vec![]);
        replacement.push(Some(Geometry::Line(vec![vec![Coord::new(1.0, 2.0), Coord::new(3.0, 4.0)]])), vec![]);
        let target = io::GpkgTable { mode: io::GpkgMode::ReplaceTable, name: Some("points".into()) };
        gpkg::write_table_in(&replacement, &path, Crs::LonLat, &target).unwrap();
        let error = s.run("layer.reloadData", &json!({"layer": id})).unwrap_err();
        assert!(error.contains("reload failed; existing data and configuration retained"), "{error}");
        if editable {
            assert!(error.contains("Correct the file and retry Reload Data, or add the table again with Add Data."), "{error}");
            assert!(!error.contains("Repair Data Source"), "{error}");
        } else {
            assert!(error.contains("Retry Reload Data or use Repair Data Source."), "{error}");
        }
        assert_eq!(serde_json::to_value(s.map().layer(id).unwrap()).unwrap(), before);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn read_budget_outside_the_range_reports_the_bounds() {
    let mut s = new_session(Project::default());
    let max = rustgis_data::source::read_budget::MOST_MIB;
    let expected = format!("expected a whole number from 1 to {max} MiB");
    for mib in [json!(0), json!(-1), json!(u64::from(max) + 1), json!(1e30)] {
        let error = s.run("gp.readBudget", &json!({"mib": mib})).unwrap_err();
        assert_eq!(error, expected, "{mib}");
    }
}

/// Only the user changes the thread setting: the assistant asks, and agents, plugins and imported
/// items can't (`Reserved`), since it reaches every session of the process.
#[test]
fn the_thread_setting_is_reserved() {
    let spec = rustgis_engine::cmd::all().into_iter().find(|c| c.id == "gp.threads").unwrap();
    assert!(spec.effects.contains(rustgis_engine::policy::Effect::Reserved));
    assert!(!spec.mutates, "no undo step");
}

/// A grey image with alpha clipped to a polygon stays 8-bit with two bands: the cells outside are
/// see-through, 0 in both bands, and the cells inside keep their grey and alpha (#1731).
#[test]
fn a_clipped_grey_raster_with_alpha_stays_8_bit() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let utm = Crs::from_epsg(32611).unwrap();
    let (w, h) = (40u32, 40u32);
    let n = (w * h) as usize;
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_800_040.0, pixel_width: 1.0, pixel_height: -1.0 };
    let grey = |i: usize| (10 + (i * 7) % 240) as f32;
    let bands = vec![(0..n).map(grey).collect(), vec![255.0; n]];
    let r = Raster::new("grey", w, h, bands, gt, utm, None, ColorHint::GrayAlpha, "UInt8").unwrap();
    let mut s = new_session(Project::default());
    let bytes = geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "grey", rustgis_map::RasterLayer::from_bytes(r, "grey.tif", bytes)).unwrap();
    let tr = utm.transformer().unwrap();
    let ll = |x: f64, y: f64| {
        let c = tr.to_lonlat(rustgis_geom::Coord::new(x, y)).unwrap();
        json!([c.x, c.y])
    };
    // The same triangle as in `a_clipped_colour_raster_stays_8_bit`.
    s.run("layer.template", &json!({"template": "polygons", "name": "Boundary"})).unwrap();
    let ring = [ll(500_005.0, 4_800_035.0), ll(500_035.0, 4_800_035.0), ll(500_035.0, 4_800_005.0), ll(500_005.0, 4_800_035.0)];
    s.run("edit.addFeature", &json!({"layer": "Boundary", "geometry": {"type": "Polygon", "coordinates": [ring]}})).unwrap();
    s.run(
        "raster.process",
        &json!({"layer": "grey", "operation": "clip", "polygon": "Boundary", "selectedOnly": false, "name": "clipped"}),
    )
    .unwrap();
    let c = s.map().layer_by_name("clipped").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!((c.data_type.as_str(), c.nodata, c.bands.len()), ("UInt8", None, 2));
    assert_eq!(c.color, ColorHint::GrayAlpha);
    let cell = |row: u32, col: u32| c.bands.iter().map(|b| b.data[(row * c.width + col) as usize]).collect::<Vec<f32>>();
    assert_eq!(cell(c.height - 1, 0), vec![0.0, 0.0]);
    // The window starts 5 cells in: its upper right is the source's row 5, column 34.
    assert_eq!(cell(0, c.width - 1), vec![grey(5 * w as usize + 34), 255.0]);
}

/// An 8-bit colour orthophoto clipped to a polygon, as it is or projected (bilinear) first, stays
/// 8-bit, and its exports too, as a COG and a plain GeoTIFF: the cells outside the polygon are
/// see-through, 0 in every band, as Project Raster leaves the cells it has no value for. An RGB
/// image without no-data gains an alpha band for them; one with a no-data value bytes hold keeps it
/// and its three bands (#1731).
#[test]
fn a_clipped_colour_raster_stays_8_bit() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let utm = Crs::from_epsg(32611).unwrap();
    let (w, h) = (40u32, 40u32);
    let n = (w * h) as usize;
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_800_040.0, pixel_width: 1.0, pixel_height: -1.0 };
    let dir = std::env::temp_dir().join(format!("rustgis-clip-colour-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Colours 10–249, opaque.
    let value = |i: usize, b: usize| if b == 3 { 255.0 } else { (10 + (i * 7 + b * 60) % 240) as f32 };
    for (label, nb, color, nodata) in [
        ("rgba", 4usize, ColorHint::Rgb { alpha: true }, None),
        ("rgb", 3, ColorHint::Rgb { alpha: false }, None),
        ("rgb with no-data", 3, ColorHint::Rgb { alpha: false }, Some(0.0)),
    ] {
        let bands: Vec<Vec<f32>> = (0..nb).map(|b| (0..n).map(|i| value(i, b)).collect()).collect();
        let r = Raster::new("ortho", w, h, bands, gt, utm, nodata, color, "UInt8").unwrap();
        let mut s = new_session(Project::default());
        let bytes = geotiff::write(&r, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(&mut s, "ortho", rustgis_map::RasterLayer::from_bytes(r, "ortho.tif", bytes)).unwrap();
        let tr = utm.transformer().unwrap();
        let ll = |x: f64, y: f64| {
            let c = tr.to_lonlat(rustgis_geom::Coord::new(x, y)).unwrap();
            json!([c.x, c.y])
        };
        // A triangle over the upper right of a 30 m square: cells on and above its diagonal.
        s.run("layer.template", &json!({"template": "polygons", "name": "Boundary"})).unwrap();
        let ring = [ll(500_005.0, 4_800_035.0), ll(500_035.0, 4_800_035.0), ll(500_035.0, 4_800_005.0), ll(500_005.0, 4_800_035.0)];
        s.run("edit.addFeature", &json!({"layer": "Boundary", "geometry": {"type": "Polygon", "coordinates": [ring]}})).unwrap();
        s.run("raster.project", &json!({"layer": "ortho", "crs": 32611, "cellSize": 0.5, "resampling": "bilinear", "name": "projected"}))
            .unwrap();
        for (from, to) in [("ortho", "clipped"), ("projected", "projected clipped")] {
            s.run("raster.process", &json!({"layer": from, "operation": "clip", "polygon": "Boundary", "selectedOnly": false, "name": to}))
                .unwrap();
        }
        // Project Raster adds alpha to an RGB image without no-data, as Clip now does.
        let (bands_out, nodata_out) = if nodata.is_some() { (3, nodata) } else { (4, None) };
        for name in ["clipped", "projected clipped"] {
            let r = s.map().layer_by_name(name).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
            let what = format!("{label} {name}");
            assert_eq!((r.data_type.as_str(), r.nodata, r.bands.len()), ("UInt8", nodata_out, bands_out), "{what}");
            assert_eq!(r.color, ColorHint::Rgb { alpha: bands_out == 4 }, "{what}");
            // The lower left corner is outside the triangle: 0 in every band. The upper right is
            // inside: opaque.
            let cell = |row: u32, col: u32| r.bands.iter().map(|b| b.data[(row * r.width + col) as usize]).collect::<Vec<f32>>();
            assert_eq!(cell(r.height - 1, 0), vec![0.0; bands_out], "{what}");
            let inside = cell(0, r.width - 1);
            assert!(inside.iter().take(3).all(|v| (10.0..=249.0).contains(v)), "{what}: {inside:?}");
            if bands_out == 4 {
                assert_eq!(inside[3], 255.0, "{what}");
            }
            if bands_out == 4 && nb == 3 {
                assert_eq!(r.bands[3].name, "Alpha", "{what}");
            }
            if name == "clipped" {
                // The window starts 5 cells in: its upper right is the source's row 5, column 34.
                let i = 5 * w as usize + 34;
                assert_eq!(
                    inside.iter().take(3).copied().collect::<Vec<f32>>(),
                    (0..3).map(|b| value(i, b)).collect::<Vec<f32>>(),
                    "{what}"
                );
            }
            for cog in [true, false] {
                let path = dir.join(format!("{}-{cog}.tif", what.replace(' ', "_")));
                s.run("share.exportRaster", &json!({"layer": name, "path": path.display().to_string(), "cog": cog})).unwrap();
                let back = geotiff::read(std::io::Cursor::new(std::fs::read(&path).unwrap()), "back").unwrap();
                assert_eq!((back.data_type.as_str(), back.nodata, back.bands.len()), ("UInt8", nodata_out, bands_out), "{what} cog={cog}");
                assert!(back.bands.iter().all(|b| b.data.iter().all(|v| (0.0..=255.0).contains(v))), "{what} cog={cog}");
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// `layout.publication` itself lines the footer's right column up with a legend placed at the
/// right (#1379): with `"arrangement": "legendRight"` and a legend wide enough to start between
/// 45 % and 70 % of the frame's width, the Reference Box starts where the Legend Box does. The
/// sample's lakes stay listed (`"contextInLegend": true`): the legend's widths these names give
/// are measured with them.
#[test]
fn a_publication_footer_lines_up_with_its_legend() {
    let piaui = json!([-46.8, -11.6, -38.5, -2.2]);
    let mut seen = Vec::new();
    for name in [
        "Countries of the world",
        "Countries of the world, Natural Earth",
        "Countries of the world, Natural Earth data",
        "Countries of the world, Natural Earth 1:110m",
        "Countries of the world, Natural Earth 1:110m (public domain)",
    ] {
        let mut s = world();
        s.run("layer.rename", &json!({"layer": "Countries", "name": name})).unwrap();
        s.run(
            "layout.publication",
            &json!({"profile": "a4-portrait", "extent": piaui, "arrangement": "legendRight", "author": "", "sources": "Natural Earth", "contextInLegend": true}),
        )
        .unwrap();
        let l = s.project.layouts.last().unwrap();
        let named = |n: &str| l.elements.iter().find(|e| e.name == n).unwrap();
        let frame = l.elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap();
        let (legend, reference, sources) = (named("Legend Box"), named("Reference Box"), named("Sources Box"));
        let at = (legend.x - frame.x) / frame.w;
        let right = legend.x + legend.w >= frame.x + 0.9 * frame.w;
        seen.push((name, at, right, reference.x, legend.x));
        if (0.45..=0.70).contains(&at) && right {
            // A legend that starts within half a millimetre of the column leaves the footer as it
            // is (`align_footer`: "the move a real one"). Where it starts follows the fonts the
            // machine has, so a name may land there on one platform (macOS: 0.13 mm) and not on
            // another: the next name is tried.
            let off = (reference.x - legend.x).abs();
            if (1e-9..0.5).contains(&off) {
                continue;
            }
            assert!(off < 1e-9, "{name}: the Reference Box at {} mm, the legend at {} mm", reference.x, legend.x);
            assert!(sources.x + sources.w < reference.x && reference.x + reference.w <= frame.x + frame.w + 1e-9, "{name}");
            return;
        }
    }
    panic!("no legend fell between 45 % and 70 % of the frame at its right: {seen:?}");
}

/// The names and texts given to projects, layouts, reports, presentations and notebooks are
/// refused past their limits, not cut (#2044): the error gives the length and the limit, and nothing
/// changes. A value at its limit is taken whole, counted in characters.
#[test]
fn names_and_texts_over_their_limit_are_refused() {
    use rustgis_map::layout::ElementKind;
    use rustgis_map::presentation::{Page, PageKind};
    use rustgis_map::report::Section;
    let mut s = world();
    let at = |n: usize| "é".repeat(n);
    let refused = |r: Result<Value, String>, what: &str, n: usize, limit: usize| {
        let e = r.unwrap_err();
        assert!(e.contains(&format!("{n} characters")) && e.contains(&format!("at most {limit}")), "{what}: {e}");
    };
    // A project's name.
    let project = s.project.name.clone();
    refused(s.run("project.rename", &json!({"name": at(201)})), "project", 201, 200);
    assert_eq!(s.project.name, project);
    s.run("project.rename", &json!({"name": at(200)})).unwrap();
    assert_eq!(s.project.name, at(200));
    // A layout element's name, title and text, added and updated.
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let elements = |s: &Session| s.project.layouts[0].elements.len();
    let value = |s: &Session, id: u32| match &s.project.layouts[0].element(id).unwrap().kind {
        ElementKind::Legend { title, .. } | ElementKind::Colorbar { title, .. } => title.clone(),
        ElementKind::Text { text, .. } => text.clone(),
        _ => String::new(),
    };
    let mut added = Vec::new();
    for (kind, key, limit) in [("legend", "title", 200), ("colorbar", "title", 200), ("text", "text", 5000), ("dynamicText", "text", 5000)]
    {
        let before = elements(&s);
        refused(s.run("layout.addElement", &json!({"kind": kind, key: at(limit + 1)})), kind, limit + 1, limit);
        assert_eq!(elements(&s), before, "{kind}: no element added");
        let id = s.run("layout.addElement", &json!({"kind": kind, key: at(limit)})).unwrap()["element"].as_u64().unwrap() as u32;
        assert_eq!(value(&s, id), at(limit), "{kind}");
        added.push(id);
    }
    let (legend, text) = (added[0], added[2]);
    for (id, key, limit) in [(text, "name", 200), (text, "text", 5000), (legend, "title", 200)] {
        let before = s.project.layouts[0].element(id).cloned();
        // Refused with a change that comes before it in the element, which is left as it was.
        refused(s.run("layout.update", &json!({"element": id, key: at(limit + 1), "x": 1})), key, limit + 1, limit);
        assert_eq!(s.project.layouts[0].element(id).cloned(), before, "{key}: the element unchanged");
        s.run("layout.update", &json!({"element": id, key: at(limit)})).unwrap();
        let name = s.project.layouts[0].element(id).unwrap().name.clone();
        assert_eq!(if key == "name" { name } else { value(&s, id) }, at(limit), "{key}");
    }
    // A publication layout's texts, given as one or a list.
    let layouts = s.project.layouts.len();
    let extent = json!([-10, 35, 30, 60]);
    refused(s.run("layout.publication", &json!({"extent": extent, "title": at(2001)})), "publication title", 2001, 2000);
    refused(
        s.run("layout.publication", &json!({"extent": extent, "sources": ["Natural Earth", at(2001)]})),
        "publication source",
        2001,
        2000,
    );
    assert_eq!(s.project.layouts.len(), layouts, "no layout added");
    // A report's name and title, and a supplemental page's title and text.
    refused(s.run("report.new", &json!({"layer": "Cities", "name": at(201)})), "report name", 201, 200);
    refused(s.run("report.new", &json!({"layer": "Cities", "title": at(501)})), "report title", 501, 500);
    assert!(s.project.reports.is_empty(), "no report added");
    s.run("report.new", &json!({"layer": "Cities", "name": at(200), "title": at(500)})).unwrap();
    assert_eq!((s.project.reports[0].name.clone(), s.project.reports[0].title.clone()), (at(200), at(500)));
    refused(s.run("report.update", &json!({"name": format!("{}a", at(200))})), "report renamed", 201, 200);
    refused(s.run("report.update", &json!({"title": at(501)})), "report retitled", 501, 500);
    assert_eq!((s.project.reports[0].name.clone(), s.project.reports[0].title.clone()), (at(200), at(500)));
    let sections = s.project.reports[0].sections.len();
    refused(s.run("report.supplementalPage", &json!({"title": at(501)})), "page title", 501, 500);
    refused(s.run("report.supplementalPage", &json!({"text": at(100_001)})), "page text", 100_001, 100_000);
    assert_eq!(s.project.reports[0].sections.len(), sections, "no page added");
    s.run("report.supplementalPage", &json!({"title": at(500), "text": at(100_000)})).unwrap();
    assert!(
        matches!(s.project.reports[0].sections.last(), Some(Section::Page { title, text, .. }) if *title == at(500) && *text == at(100_000))
    );
    // A presentation's name and title page, and its pages' titles, texts, notes, captions and
    // video sources.
    refused(s.run("presentation.new", &json!({"name": at(201)})), "presentation name", 201, 200);
    refused(s.run("presentation.new", &json!({"title": at(501)})), "title page", 501, 500);
    assert!(s.project.presentations.is_empty(), "no presentation added");
    s.run("presentation.new", &json!({"name": at(200), "title": at(500)})).unwrap();
    assert_eq!((s.project.presentations[0].name.clone(), s.project.presentations[0].pages[0].title.clone()), (at(200), at(500)));
    s.run("project.thumbnail", &json!({"create": true})).unwrap();
    let png = s.project.thumbnail.clone().unwrap();
    let field = |page: &Page, key: &str| match (key, &page.kind) {
        ("title", _) => page.title.clone(),
        ("notes", _) => page.notes.clone(),
        ("text", PageKind::Blank { text, .. }) => text.clone(),
        ("caption", PageKind::Image { caption, .. } | PageKind::Video { caption, .. }) => caption.clone(),
        ("source", PageKind::Video { source, .. }) => source.clone(),
        _ => String::new(),
    };
    let new_pages = [
        ("presentation.mapPage", json!({}), "title", 500),
        ("presentation.blankPage", json!({}), "title", 500),
        ("presentation.blankPage", json!({}), "text", 20_000),
        ("presentation.imagePage", json!({"image": png}), "title", 500),
        ("presentation.imagePage", json!({"image": png}), "caption", 2000),
        ("presentation.videoPage", json!({"source": "walk.webm"}), "title", 500),
        ("presentation.videoPage", json!({"source": "walk.webm"}), "caption", 2000),
        ("presentation.videoPage", json!({}), "source", 4000),
    ];
    for (command, p, key, limit) in new_pages {
        let with = |n: usize| {
            let mut p = p.clone();
            p[key] = json!(at(n));
            p
        };
        let pages = s.project.presentations[0].pages.len();
        refused(s.run(command, &with(limit + 1)), command, limit + 1, limit);
        assert_eq!(s.project.presentations[0].pages.len(), pages, "{command}: no page added");
        s.run(command, &with(limit)).unwrap();
        assert_eq!(field(s.project.presentations[0].pages.last().unwrap(), key), at(limit), "{command} {key}");
    }
    // The title page is a blank one, and the last page a video.
    let last = s.project.presentations[0].pages.len() - 1;
    for (page, key, limit) in [(0, "title", 500), (0, "notes", 20_000), (0, "text", 20_000), (last, "caption", 2000)] {
        let before = s.project.presentations[0].pages[page].clone();
        refused(s.run("presentation.updatePage", &json!({"page": page, key: at(limit + 1), "seconds": 9})), key, limit + 1, limit);
        assert_eq!(s.project.presentations[0].pages[page], before, "{key}: the page unchanged");
        s.run("presentation.updatePage", &json!({"page": page, key: at(limit)})).unwrap();
        assert_eq!(field(&s.project.presentations[0].pages[page], key), at(limit), "{key}");
    }
    // A notebook's name and a cell's source, added and edited.
    refused(s.run("notebook.new", &json!({"name": at(201)})), "notebook name", 201, 200);
    assert!(s.project.notebooks.is_empty(), "no notebook added");
    s.run("notebook.new", &json!({"name": at(200)})).unwrap();
    assert_eq!(s.project.notebooks[0].name, at(200));
    let cells = s.project.notebooks[0].cells.clone();
    refused(s.run("notebook.addCell", &json!({"source": at(200_001)})), "new cell", 200_001, 200_000);
    refused(s.run("notebook.editCell", &json!({"cell": 0, "source": at(200_001)})), "edited cell", 200_001, 200_000);
    assert_eq!(s.project.notebooks[0].cells, cells, "the cells unchanged");
    let cell = s.run("notebook.addCell", &json!({"source": at(200_000), "kind": "markdown"})).unwrap()["cell"].as_u64().unwrap() as usize;
    assert_eq!(s.project.notebooks[0].cells[cell].source, at(200_000));
    s.run("notebook.editCell", &json!({"cell": 0, "source": at(200_000)})).unwrap();
    assert_eq!(s.project.notebooks[0].cells[0].source, at(200_000));
}

/// A name at its limit told apart from one already there gives way to the number that tells it
/// apart, so it stays within the limit, and that is said; a short name only gains the number, and
/// nothing is said (#2044, as `task.new` does in #1888). A project opened from a file named past
/// a project name's limit takes the first 200 characters, and that is said.
#[test]
fn names_cut_to_fit_their_number_are_said() {
    let mut s = world();
    let at = |n: usize| "é".repeat(n);
    let cut = |s: &Session, mark: u64| {
        s.notices_since(mark).iter().filter(|n| n.text.contains("has that name already")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let runs: [(&str, Value, &str); 3] = [
        ("report.new", json!({"layer": "Cities"}), "New Report: a report"),
        ("presentation.new", json!({}), "New Presentation: a presentation"),
        ("notebook.new", json!({}), "New Notebook: a notebook"),
    ];
    for (command, p, said) in runs {
        let named = |name: String| {
            let mut p = p.clone();
            p["name"] = json!(name);
            p
        };
        s.run(command, &named(at(200))).unwrap();
        let mark = s.notice_mark();
        let name = s.run(command, &named(at(200))).unwrap()["name"].as_str().unwrap().to_string();
        assert_eq!((name.chars().count(), name.ends_with(" 2")), (200, true), "{command}: {name}");
        assert_eq!(cut(&s, mark), [format!("{said} has that name already, so the name given is cut to 198 characters to fit \" 2\"")]);
        s.run(command, &named("Tour".into())).unwrap();
        let mark = s.notice_mark();
        assert_eq!(s.run(command, &named("Tour".into())).unwrap()["name"], "Tour 2", "{command}");
        assert!(cut(&s, mark).is_empty(), "{command}");
    }
    // A report renamed to another's name.
    let mark = s.notice_mark();
    s.run("report.update", &json!({"report": "Tour", "name": at(200)})).unwrap();
    assert_eq!(cut(&s, mark).len(), 1);
    let names: Vec<usize> = s.project.reports.iter().map(|r| r.name.chars().count()).collect();
    assert_eq!(names, [200, 200, 200, 6]);
    // A project file's name.
    let text = serde_json::to_string(&s.project).unwrap();
    let said =
        |s: &Session, mark: u64| s.notices_since(mark).iter().filter(|n| n.text.starts_with("Open Project: the file's name is")).count();
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": text, "fileName": format!("{}.rgis", at(201))})).unwrap();
    assert_eq!((s.project.name.clone(), said(&s, mark)), (at(200), 1));
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": text, "fileName": format!("{}.rgis", at(200))})).unwrap();
    assert_eq!((s.project.name.clone(), said(&s, mark)), (at(200), 0));
}

#[test]
fn a_report_name_made_from_a_long_layer_name_says_what_it_keeps() {
    let mut s = world();
    let at = |n: usize| "é".repeat(n);
    let new_report = |s: &mut Session, layer: &str| {
        let mark = s.notice_mark();
        let name = s.run("report.new", &json!({"layer": layer})).unwrap()["name"].as_str().unwrap().to_string();
        let said = s.notices_since(mark).iter().filter(|n| n.text.starts_with("New Report: ")).map(|n| n.text.clone()).collect::<Vec<_>>();
        (name, said)
    };
    // "{layer} Report" is 207 characters, so the report's name keeps its first 200.
    s.run("layer.rename", &json!({"layer": "Cities", "name": at(200)})).unwrap();
    let (name, said) = new_report(&mut s, &at(200));
    assert_eq!(name, at(200));
    assert_eq!(said, ["New Report: the report's name is made from the layer's name and keeps its first 200 characters"]);
    // A second one keeps fewer to fit its number, and one notice gives that count.
    let (name, said) = new_report(&mut s, &at(200));
    assert_eq!(name, format!("{} 2", at(198)));
    assert_eq!(said, ["New Report: the report's name is made from the layer's name and keeps its first 198 characters before \" 2\""]);
    // "{layer} Report" of exactly 200 characters is kept whole, without a word.
    s.run("layer.rename", &json!({"layer": at(200), "name": at(193)})).unwrap();
    let (name, said) = new_report(&mut s, &at(193));
    assert_eq!((name, said), (format!("{} Report", at(193)), Vec::<String>::new()));
    // Its number cuts it, and the notice doesn't call it a name given.
    let (name, said) = new_report(&mut s, &at(193));
    assert_eq!(name, format!("{} Repo 2", at(193)));
    assert_eq!(
        said,
        ["New Report: a report has that name already, so the name made from the layer's name is cut to 198 characters to fit \" 2\""]
    );
}

#[test]
fn a_report_title_made_from_a_long_layer_name_says_what_it_keeps() {
    let mut s = world();
    let title_said = |s: &Session, mark: u64| {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.text.starts_with("New Report: the report's title"))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    // An imported layer's name isn't held to the 200 characters Rename takes.
    for (long, kept) in [(format!("{}x", "é".repeat(500)), "é".repeat(500)), ("é".repeat(500), "é".repeat(500))] {
        rustgis_engine::cmd::layer::add_dataset(&mut s, rustgis_data::Dataset::new(&long, rustgis_data::GeometryType::Point, Vec::new()));
        let mark = s.notice_mark();
        s.run("report.new", &json!({"layer": long})).unwrap();
        assert_eq!(s.project.reports.last().unwrap().title, kept);
        let expected = if long.chars().count() > 500 {
            vec!["New Report: the report's title is the layer's name and keeps its first 500 characters".to_string()]
        } else {
            Vec::new()
        };
        assert_eq!(title_said(&s, mark), expected, "{} characters", long.chars().count());
    }
}

#[test]
fn an_imported_name_cut_to_fit_its_number_says_it_came_from_the_file() {
    let mut s = world();
    let cut = |s: &Session, mark: u64| {
        s.notices_since(mark).iter().filter(|n| n.text.contains("has that name already")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let imports = [
        ("report.open", json!({"layer": "Countries"}), "Import Report: a report"),
        ("presentation.import", json!({}), "Import Presentation: a presentation"),
        ("notebook.open", json!({"cells": []}), "Add and Open Notebook: a notebook"),
    ];
    for (command, item, said) in imports {
        let import = |s: &mut Session, name: &str| {
            let mut text = item.clone();
            text["name"] = json!(name);
            s.run(command, &json!({"text": text.to_string()})).unwrap()["name"].as_str().unwrap().to_string()
        };
        let long = "é".repeat(200);
        import(&mut s, &long);
        let mark = s.notice_mark();
        assert_eq!(import(&mut s, &long), format!("{} 2", "é".repeat(198)), "{command}");
        assert_eq!(
            cut(&s, mark),
            [format!("{said} has that name already, so the name from the file is cut to 198 characters to fit \" 2\"")]
        );
        import(&mut s, "Tour");
        let mark = s.notice_mark();
        assert_eq!(import(&mut s, "Tour"), "Tour 2", "{command}");
        assert!(cut(&s, mark).is_empty(), "{command}: {:?}", cut(&s, mark));
    }
}

/// `layer.rename` refuses a name over 200 characters (once trimmed) rather than cutting it
/// (#1817): the layer keeps its name and the error gives the length. Characters are counted, not
/// bytes, so a name in a non-Latin script at 200 is taken; 200 and fewer are taken whole.
#[test]
fn a_layer_name_over_200_characters_is_refused_not_cut() {
    let mut s = world();
    for (name, taken) in [
        ("a".repeat(200), true),
        ("a".repeat(201), false),
        ("é".repeat(200), true),
        ("é".repeat(201), false),
        ("名".repeat(201), false),
        (format!("  {}  ", "b".repeat(200)), true),
    ] {
        let before = s.map().layer_by_name("Cities").unwrap().id;
        let old = s.map().layer(before).unwrap().name.clone();
        let r = s.run("layer.rename", &json!({"layer": before, "name": name}));
        let now = s.map().layer(before).unwrap().name.clone();
        if taken {
            r.unwrap();
            assert_eq!(now, name.trim(), "{} characters", name.chars().count());
            // Back to its own name for the next case.
            s.run("layer.rename", &json!({"layer": before, "name": "Cities"})).unwrap();
        } else {
            let e = r.unwrap_err();
            let chars = name.trim().chars().count();
            assert!(e.contains(&format!("{chars} characters")) && e.contains("at most 200"), "{e}");
            assert_eq!(now, old, "unchanged after a refusal");
        }
    }
}

/// Repair and reload complete a native date schema on their worker before probing/installing
/// it. Cancellation prevents installation, and landing keeps the live layer presentation.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_date_source_repair_and_reload_use_finished_candidates() {
    use rustgis_analysis::control::Control;
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as Attr};
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let mut ds = Dataset::new("dates", GeometryType::Point, vec![Field::new("day", FieldType::Date)]);
    ds.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Attr::parse("2024-02-29", FieldType::Date)]);
    let dir = std::env::temp_dir().join(format!("rustgis-date-repair-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("old.fgb");
    let new = dir.join("new.fgb");
    let bytes = rustgis_data::source::fgb::write(&ds).unwrap();
    std::fs::write(&old, &bytes).unwrap();
    std::fs::write(&new, &bytes).unwrap();
    let mut s = new_session(Project::default());
    let id = s.run("layer.addData", &json!({"path": old, "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
    for command in ["layer.reloadData", "layer.repairSource"] {
        let p = json!({"layer": id, "path": new});
        let control = Control::cancelled_once_started();
        let before = s.undo_depth();
        assert!(read_ahead(&mut s, command, &p).unwrap().run(&control).is_err());
        assert!(control.looked() > 0);
        assert_eq!(s.undo_depth(), before);
        let ahead = read_ahead(&mut s, command, &p).unwrap();
        assert!(ahead.reads());
        let read = ahead.run(&Control::new()).unwrap();
        s.map_mut().layer_mut(id).unwrap().transparency = 42.0;
        read_land(&mut s, read).unwrap();
        let layer = s.map().layer(id).unwrap();
        assert_eq!(layer.transparency, 42.0);
        let source = layer.source.as_ref().unwrap();
        assert!(source.is_open() && !source.is_pending());
        assert_eq!(source.info().unwrap().fields[0].ty, FieldType::Date);
        assert_eq!(layer.load_all_counted().unwrap().0.value(0, 0).to_string(), "2024-02-29");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// `map.goToXY` takes a `position` written as the search box reads one (#1042, discussion
/// #1157): decimal degrees, degrees, minutes and seconds, UTM and MGRS; one that names no place
/// says why, and the Earth's grids name no place on another body.
#[test]
fn go_to_xy_reads_a_position_as_the_search_box_does() {
    let mut s = world();
    let at = |s: &Session| {
        let c = s.map().center_lonlat();
        ((c.y * 1e3).round() / 1e3, (c.x * 1e3).round() / 1e3)
    };
    // The forms the dialog's hint shows, all New York (GeographicLib's `GeoConvert` for the grids).
    assert_eq!(rustgis_geom::format_utm(rustgis_geom::Coord::new(-74.006, 40.7128)).as_deref(), Some("18north 583959 4507351"));
    assert_eq!(
        rustgis_geom::to_mgrs(rustgis_geom::Coord::new(-74.006, 40.7128), 5).map(|m| m.compact()).as_deref(),
        Some("18TWL8395907350")
    );
    for q in [
        "40.7128, -74.006",
        "40°42'46\"N 74°0'22\"W",
        "40°42′46″N 74°0′22″W",
        "18north 583959 4507351",
        "18T WL 83959 07350",
        "18TWL8395907350",
    ] {
        s.run("map.goToXY", &json!({"lon": 0, "lat": 0})).unwrap();
        s.run("map.goToXY", &json!({"position": q, "scale": 50_000})).unwrap();
        assert_eq!(at(&s), (40.713, -74.006), "{q}");
    }
    assert!((s.map().scale() - 50_000.0).abs() < 1.0);
    // What the reading assumed is said: an MGRS square's center, or the order of two bare numbers
    // (so `2.35, 48.85` typed as x, y shows where it went, and a swap shows too). A reference to
    // the meter, or degrees with hemisphere letters, say nothing.
    for (q, said) in [
        ("18TWL", Some("names a 100 km square, not a point: went to its center")),
        ("18TWL8307", Some("names a 1 km square")),
        ("2.35, 48.85", Some("Read 2.35, 48.85 as latitude 2.35, longitude 48.85")),
        ("-122.4, 37.8", Some("as latitude 37.8, longitude -122.4")),
        ("18TWL8395907350", None),
        ("40°42′46″N 74°0′22″W", None),
    ] {
        let mark = s.notice_mark();
        s.run("map.goToXY", &json!({"position": q})).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        match said {
            Some(t) => assert!(notices.len() == 1 && notices[0].contains(t), "{q}: {notices:?}"),
            None => assert!(notices.is_empty(), "{q}: {notices:?}"),
        }
    }
    // Longitude and latitude each take degrees, minutes and seconds, as the dialog's boxes send
    // them; a letter of the other axis is refused, not swapped; numbers say nothing.
    for (lon, lat) in [("74°0′22″W", "40°42′46″N"), ("W 74 0 22", "N 40 42 46"), ("-74 0 22", "40 42 46"), ("-74.006", "40.7128")]
    {
        // From elsewhere each time, so the text is what moves the map.
        s.run("map.goToXY", &json!({"lon": 0, "lat": 0})).unwrap();
        let mark = s.notice_mark();
        s.run("map.goToXY", &json!({"lon": lon, "lat": lat})).unwrap();
        assert_eq!(at(&s), (40.713, -74.006), "{lon} {lat}");
        assert!(s.notices_since(mark).is_empty());
    }
    let axis_refused = |s: &mut Session, lon: &str, lat: &str| s.run("map.goToXY", &json!({"lon": lon, "lat": lat})).unwrap_err();
    assert!(axis_refused(&mut s, "40°42′46″N", "74°0′22″W").contains("belongs to the latitude"));
    assert!(axis_refused(&mut s, "74 60 0", "40").contains("under 60"));
    assert!(axis_refused(&mut s, "-74W", "40").contains("both a minus sign"));
    assert!(axis_refused(&mut s, "74", "91 N").contains("within ±90"));
    // A word that ends in N, S, E or W is no hemisphere: it gets the usage message.
    for word in ["Paris", "Lisbon"] {
        let refused = axis_refused(&mut s, word, "40");
        assert!(refused.contains("write the longitude") && !refused.contains("belongs to"), "{refused}");
    }
    // A decimal comma or a pasted pair in one box is refused, not read as degrees and minutes.
    assert!(axis_refused(&mut s, "2,35", "48").contains("one value"));
    assert!(axis_refused(&mut s, "48.85, 2.35", "48").contains("one value"));
    assert!(axis_refused(&mut s, "48.85 2.35", "48").contains("write the longitude"));
    // A mark says which place a number fills: seconds after degrees with no minutes are seconds,
    // not minutes; marks out of order, or no degrees, are refused.
    for (lat, want) in [("40°30″N", 40.008), ("40 30″", 40.008), ("40°30′N", 40.5), ("40°30", 40.5), ("40°0′30″", 40.008)] {
        s.run("map.goToXY", &json!({"lon": 0, "lat": 0})).unwrap();
        s.run("map.goToXY", &json!({"lon": "10", "lat": lat})).unwrap();
        assert_eq!(at(&s).0, want, "{lat}");
    }
    assert!(axis_refused(&mut s, "10", "30″40°").contains("out of order"));
    assert!(axis_refused(&mut s, "10", "40′30′").contains("out of order"));
    assert!(axis_refused(&mut s, "10", "30′").contains("write the latitude"));
    assert!(axis_refused(&mut s, "10", "°40").contains("write the latitude"));
    // Typographic quotes, as pasted from a document, are marks like any other.
    s.run("map.goToXY", &json!({"lon": 0, "lat": 0})).unwrap();
    s.run("map.goToXY", &json!({"lon": "74°0’22”W", "lat": "40°42’46”N"})).unwrap();
    assert_eq!(at(&s), (40.713, -74.006));
    assert!(axis_refused(&mut s, &"9".repeat(500), "40").contains("longer than"));
    // Numbers still go as before.
    s.run("map.goToXY", &json!({"lon": 10, "lat": 50})).unwrap();
    assert_eq!(at(&s), (50.0, 10.0));
    // Refused, with the reason the search box gives, and the map stays where it was.
    let refused = |s: &mut Session, p: Value| s.run("map.goToXY", &p).unwrap_err();
    let e = refused(&mut s, json!({"position": "33UZZ1234512345"}));
    assert!(e.starts_with("no place at this grid reference") && e.contains("100 km square"), "{e}");
    assert!(refused(&mut s, json!({"position": "Paris"})).contains("write a position as"));
    // Minutes follow whole degrees and seconds whole minutes, as in the X and Y boxes: `40.5°30′`
    // isn't read as 41°.
    for q in ["40.5°30′N 74°W", "40°30.5′15″N 74°W"] {
        assert!(refused(&mut s, json!({"position": q})).contains("write a position as"), "{q}");
    }
    for q in ["40.7, 200", "95, 100", "-91, 200"] {
        assert!(refused(&mut s, json!({"position": q})).contains("within ±90"), "{q}");
    }
    // Not plain decimals, so not a range: `1e1` isn't how a latitude is written.
    let e = refused(&mut s, json!({"position": "1e1, 2"}));
    assert!(!e.contains("within ±90"), "{e}");
    assert!(refused(&mut s, json!({"position": "  "})).contains("empty"));
    assert!(refused(&mut s, json!({"position": "4".repeat(10_000)})).contains("longer than"));
    assert!(refused(&mut s, json!({"position": 40.7})).contains("must be text"));
    assert!(refused(&mut s, json!({"position": "40.7, -74", "lon": 1})).contains("not both"));
    assert!(refused(&mut s, json!({})).contains("lon is required"));
    // A scale that can't be used is refused, not dropped, whether a position or numbers are given.
    for scale in [json!("50k"), json!(0), json!(-5), json!(true)] {
        assert!(refused(&mut s, json!({"position": "40.7, -74", "scale": scale})).contains("scale must be"), "{scale}");
        assert!(refused(&mut s, json!({"lon": 1, "lat": 1, "scale": scale})).contains("scale must be"), "{scale}");
    }
    assert!(refused(&mut s, json!({"position": "., 5"})).contains("write a position as"));
    assert_eq!(at(&s), (50.0, 10.0));
    // On another body degrees still name a place; the Earth's grids don't.
    s.run("map.body", &json!({"name": "Mars"})).unwrap();
    s.run("map.goToXY", &json!({"position": "18.4, 77.5"})).unwrap();
    assert_eq!(at(&s), (18.4, 77.5));
    assert!(refused(&mut s, json!({"position": "18TWL8395907350"})).contains("Earth's grids"));
    let e = refused(&mut s, json!({"position": "Olympus"}));
    assert!(e.contains("write a position as") && !e.contains("UTM"), "{e}");
}

/// `map.convertPosition` gives a place in every form RustGIS writes one (#1042), read as
/// `map.goToXY` reads it, without moving the map: each form converts to the others, UPS in the
/// polar areas, MGRS to fewer digits, what the reading assumed said, and on another body only
/// degrees. Expected grids: GeographicLib's `GeoConvert` for New York (as above); PROJ 9 (WGS 84 /
/// UPS North, EPSG:32661, and UTM zone 33N, EPSG:32633) for the polar and Svalbard places.
#[test]
fn convert_position_gives_every_form() {
    let mut s = world();
    s.run("map.goToXY", &json!({"lon": 10, "lat": 50})).unwrap();
    let center = s.map().center_lonlat();
    let convert = |s: &mut Session, p: Value| s.run("map.convertPosition", &p).unwrap();
    // New York, written five ways: the same place every time.
    for p in [
        json!({"position": "40.7128, -74.006"}),
        json!({"position": "40°42′46.08″N 74°0′21.6″W"}),
        json!({"position": "18TWL8395907350"}),
        json!({"lon": -74.006, "lat": 40.7128}),
        json!({"lon": "74°0′21.6″W", "lat": "40°42′46.08″N"}),
    ] {
        let v = convert(&mut s, p.clone());
        assert!((v["lon"].as_f64().unwrap() + 74.006).abs() < 1e-5 && (v["lat"].as_f64().unwrap() - 40.7128).abs() < 1e-5, "{p}: {v}");
        assert_eq!(v["grid"], "utm", "{p}");
        if p["position"] == "18TWL8395907350" {
            // A 1 m square, read at its center, 583959.5 4507350.5: rounding that to the meter
            // can go either way, so the center itself is checked.
            let (e, n) = (v["easting"].as_f64().unwrap(), v["northing"].as_f64().unwrap());
            assert!((e - 583_959.5).abs() < 0.01 && (n - 4_507_350.5).abs() < 0.01, "{v}");
        } else {
            assert_eq!(v["utm"], "18north 583959 4507351", "{p}");
        }
        assert_eq!((v["zone"].as_u64(), v["band"].as_str(), v["hemisphere"].as_str()), (Some(18), Some("T"), Some("north")), "{p}");
        assert_eq!(v["mgrs"], "18T WL 83959 07350", "{p}");
        assert_eq!(v["mgrsCompact"], "18TWL8395907350", "{p}");
        assert_eq!(v["decimal"], "74.0060° W  40.7128° N", "{p}");
        assert!(v["ups"].is_null() && v["note"].is_null(), "{p}: {v}");
    }
    // Degrees from degrees, minutes and seconds come back without float noise.
    let v = convert(&mut s, json!({"lon": "74°0′21.6″W", "lat": "40°42′46.08″N"}));
    assert_eq!((v["lon"].as_f64(), v["lat"].as_f64()), (Some(-74.006), Some(40.7128)), "{v}");
    let v = convert(&mut s, json!({"lon": -74.006, "lat": 40.7128}));
    assert!((v["easting"].as_f64().unwrap() - 583_959.0).abs() < 1.0 && (v["northing"].as_f64().unwrap() - 4_507_351.0).abs() < 1.0, "{v}");
    assert_eq!(v["dms"], rustgis_geom::format_dms(rustgis_geom::Coord::new(-74.006, 40.7128)));
    // Fewer MGRS digits truncate, as MGRS does: 1 km here.
    // Fewer digits as a whole number sent as 2.0 too, as Python or JavaScript may send it.
    for digits in [json!(2), json!(2.0)] {
        let v = convert(&mut s, json!({"lon": -74.006, "lat": 40.7128, "digits": digits}));
        assert_eq!((v["mgrs"].as_str(), v["mgrsCompact"].as_str()), (Some("18T WL 83 07"), Some("18TWL8307")), "{digits}");
    }
    // A tiny negative comes back as 0, not -0, and every form agrees it is on the equator, in the
    // north: the same place throughout.
    let v = convert(&mut s, json!({"lon": -1e-12, "lat": -1e-12}));
    assert!(v["lon"].as_f64().unwrap().is_sign_positive() && v["lat"].as_f64().unwrap().is_sign_positive(), "{v}");
    assert_eq!((v["hemisphere"].as_str(), v["band"].as_str(), v["northing"].as_f64()), (Some("north"), Some("N"), Some(0.0)), "{v}");
    assert_eq!(v["decimal"], "0.0000° E  0.0000° N", "{v}");
    // Just south of the equator the northing stays short of 10,000,000 m (the equator), as MGRS
    // does, so the two forms of one answer name the same side.
    let v = convert(&mut s, json!({"lon": 3, "lat": -3e-9}));
    assert_eq!((v["hemisphere"].as_str(), v["band"].as_str()), (Some("south"), Some("M")), "{v}");
    assert!(v["northing"].as_f64().unwrap() < 10_000_000.0, "{v}");
    // North of 84° N it is UPS, in `ups` not `utm`, with no zone or UTM band; polar MGRS has no
    // zone number. Svalbard takes its own zone, 33, at 10° E.
    let v = convert(&mut s, json!({"lon": 30, "lat": 85}));
    assert_eq!(
        (v["grid"].as_str(), v["ups"].as_str(), v["hemisphere"].as_str()),
        (Some("ups"), Some("north 2277729 1518960"), Some("north"))
    );
    assert!(v["utm"].is_null() && v["zone"].is_null() && v["band"].is_null(), "{v}");
    assert_eq!(v["mgrs"], "Z CC 77728 18959");
    let v = convert(&mut s, json!({"position": "north 2277729 1518960"}));
    assert!((v["lat"].as_f64().unwrap() - 85.0).abs() < 1e-5 && (v["lon"].as_f64().unwrap() - 30.0).abs() < 1e-4, "{v}");
    assert_eq!(convert(&mut s, json!({"lon": 10, "lat": 83.9}))["utm"], "33north 440754 9319502");
    // What the reading assumed is said, once; a reference to the meter or lettered degrees say
    // nothing.
    for (p, said) in [
        (json!({"position": "18TWL"}), Some("names a 100 km square, not a point: gave its center")),
        (json!({"position": "2.35, 48.85"}), Some("Read 2.35, 48.85 as latitude 2.35, longitude 48.85")),
        (json!({"position": "18TWL8395907350"}), None),
        (json!({"lon": 2.35, "lat": 48.85}), None),
    ] {
        let mark = s.notice_mark();
        convert(&mut s, p.clone());
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        match said {
            Some(t) => assert!(notices.len() == 1 && notices[0].contains(t), "{p}: {notices:?}"),
            None => assert!(notices.is_empty(), "{p}: {notices:?}"),
        }
    }
    // Refused as goToXY refuses, and for digits that MGRS has no such precision for.
    let refused = |s: &mut Session, p: Value| s.run("map.convertPosition", &p).unwrap_err();
    assert!(refused(&mut s, json!({"position": "33UZZ1234512345"})).starts_with("no place at this grid reference"));
    assert!(refused(&mut s, json!({"position": "40.7, -74", "lon": 1})).contains("not both"));
    assert!(refused(&mut s, json!({"lon": 200, "lat": 0})).contains("within ±180"));
    for d in [json!(6), json!(-1), json!(2.5), json!("5")] {
        assert!(refused(&mut s, json!({"lon": 0, "lat": 0, "digits": d})).contains("digits must be"), "{d}");
    }
    // The map hasn't moved.
    assert_eq!(s.map().center_lonlat(), center);
    // On another body degrees convert; the Earth's grids name no place, and the note says so.
    s.run("map.body", &json!({"name": "Mars", "basemap": false})).unwrap();
    let v = convert(&mut s, json!({"lon": 77.5, "lat": 18.4}));
    assert_eq!(v["decimal"], "77.5000° E  18.4000° N");
    assert!(v["utm"].is_null() && v["mgrs"].is_null() && v["grid"].is_null(), "{v}");
    assert!(v["note"].as_str().unwrap().contains("Earth's grids"), "{v}");
    assert!(refused(&mut s, json!({"position": "18TWL8395907350"})).contains("Earth's grids"));
}

/// A mobile map package says what simplifying its layers changed or left alone (#1811): a line
/// reaching 95° (bad data) has its vertex taken as the pole, and a part of one vertex left out;
/// lines with a longitude too far out are left as they were; one notice per kind. A clean layer,
/// or one only reaching beyond 85.05°, is simplified with nothing to say.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_mobile_package_says_what_simplifying_did() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-mobile-notes-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let said =
        |s: &Session| s.notices.iter().filter(|n| n.text.starts_with("Mobile map package")).map(|n| n.text.clone()).collect::<Vec<_>>();
    let package_all = |lines: Vec<Vec<Vec<Coord>>>, name: &str| {
        let mut s = new_session(Project::default());
        let mut ds = Dataset::new("ways", GeometryType::Polyline, vec![]);
        for line in lines {
            ds.push(Some(Geometry::Line(line)), vec![]);
        }
        s.map_mut().add_dataset(ds);
        let path = dir.0.join(name);
        s.run("map.package", &json!({"path": path.display().to_string(), "mobile": true})).unwrap();
        s
    };
    let package = |line: Vec<Vec<Coord>>, name: &str| package_all(vec![line], name);
    let bad =
        package(vec![vec![Coord::new(0.0, 80.0), Coord::new(1.0, 95.0), Coord::new(2.0, 80.0)], vec![Coord::new(5.0, 5.0)]], "bad.rgismpk");
    let notes = said(&bad);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes.contains(&"Mobile map package, simplifying: 1 line part(s) of fewer than 2 vertices left out".to_string()), "{notes:?}");
    assert!(
        notes.contains(
            &"Mobile map package, simplifying: 1 vertex(es) with a latitude past a pole found (taken as that pole before simplifying, so some may then go)"
                .to_string()
        ),
        "{notes:?}"
    );
    // Lines with a longitude too far out for the analysis plane are left as they were, and said.
    // (A missing coordinate is too, but a package can't hold one: that's not Simplify's to say.)
    let unplaced = package_all(
        vec![
            vec![vec![Coord::new(0.0, 10.0), Coord::new(-1e300, 10.5), Coord::new(2.0, 10.0)]],
            vec![vec![Coord::new(0.0, 20.0), Coord::new(1e300, 20.0), Coord::new(2.0, 20.0)]],
        ],
        "unplaced.rgismpk",
    );
    assert_eq!(
        said(&unplaced),
        [
            "Mobile map package, simplifying: 2 line or polygon feature(s) have a coordinate missing, or a longitude too far out to place: they are left as they were"
        ]
    );
    // Clean, or only simplified less than asked (reaching 88°, as Antarctica does): nothing to say.
    for (line, name) in [
        (vec![vec![Coord::new(0.0, 40.0), Coord::new(1.0, 40.0001), Coord::new(2.0, 40.0)]], "clean.rgismpk"),
        (vec![vec![Coord::new(0.0, -80.0), Coord::new(1.0, -88.0), Coord::new(2.0, -80.0)]], "south.rgismpk"),
    ] {
        let clean = package(line, name);
        assert!(said(&clean).is_empty(), "{name}: {:?}", said(&clean));
    }
    // A valid polygon made invalid by mobile simplification reports a coded loss (#4520); a clean
    // polygon reports none.
    let m = |pts: &[(f64, f64)]| pts.iter().map(|&(x, y)| Coord::new(-45.0 + x / 111_320.0, y / 111_320.0)).collect::<Vec<_>>();
    let square = m(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (5.0, 6.0), (0.0, 10.0), (0.0, 0.0)]);
    let triangle = m(&[(4.0, 7.5), (6.0, 7.5), (5.0, 9.5), (4.0, 7.5)]);
    let package_poly = |g: Geometry, tol: f64, name: &str| {
        let mut s = new_session(Project::default());
        let mut ds = Dataset::new("areas", GeometryType::Polygon, vec![]);
        ds.push(Some(g), vec![]);
        s.map_mut().add_dataset(ds);
        let path = dir.0.join(name);
        s.run("map.package", &json!({"path": path.display().to_string(), "mobile": true, "tolerance": tol})).unwrap();
        s
    };
    let notch = Geometry::Polygon(vec![vec![square], vec![triangle]]);
    let invalid = package_poly(notch.clone(), 5.0 / 111_320.0, "invalid.rgismpk");
    assert_eq!(
        said(&invalid),
        [
            "Mobile map package, simplifying: 1 polygon feature(s) that were valid are now invalid (parts_overlap: 1): simplifying doesn't keep topology"
        ]
    );
    assert_eq!(invalid.losses_given(), &[(rustgis_data::loss::LossCode::ChangedInvalidGeometry, 1)]);
    let valid = package_poly(notch, 0.5 / 111_320.0, "valid.rgismpk");
    assert!(said(&valid).is_empty(), "{:?}", said(&valid));
    assert!(valid.losses_given().is_empty(), "{:?}", valid.losses_given());
}

/// A globe locator says what simplifying its polygons changed or left alone (#1811), in the
/// layout's warnings: a ring's vertex at 95° (bad data) taken as the pole; a polygon with a
/// coordinate missing left as it was, a ring of 3 too. A ring the sketch keeps as it was, or a
/// clean layer, or one only reaching beyond 85.05°: nothing.
#[test]
fn a_globe_locator_says_what_simplifying_did() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let warned = |ring: Vec<Coord>| {
        let mut s = new_session(Project::default());
        let mut ds = Dataset::new("areas", GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        s.map_mut().add_dataset(ds);
        let r = s.run("layout.publication", &json!({"extent": [0, 60, 20, 85], "locator": "globe"})).unwrap();
        r["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|w| w.as_str())
            // What simplifying did, not where the locator is centred (#2348).
            .filter(|w| w.starts_with("the globe locator, simplifying"))
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let c = Coord::new;
    let bad = warned(vec![c(0.0, 70.0), c(20.0, 70.0), c(20.0, 80.0), c(10.0, 95.0), c(0.0, 80.0), c(0.0, 70.0)]);
    assert!(
        bad.contains(
            &"the globe locator, simplifying its polygons: 1 vertex(es) with a latitude past a pole found (taken as that pole before simplifying, so some may then go)"
                .to_string()
        ),
        "{bad:?}"
    );
    // A ring with a coordinate missing is left as it was, and said.
    let unplaced = warned(vec![c(0.0, 70.0), c(20.0, 70.0), c(f64::NAN, 80.0), c(10.0, 82.0), c(0.0, 80.0), c(0.0, 70.0)]);
    assert_eq!(
        unplaced,
        [
            "the globe locator, simplifying its polygons: 1 line or polygon feature(s) have a coordinate missing, or a longitude too far out to place: they are left as they were"
        ]
    );
    // A ring of 3 with a coordinate missing is too short for the sketch, kept as it was, and said.
    assert_eq!(warned(vec![c(0.0, 70.0), c(f64::NAN, 80.0), c(0.0, 70.0)]), unplaced);
    // A ring smaller than the tolerance keeps its vertices as they were, the one past the pole
    // too, so nothing was taken to the pole: nothing said.
    let tiny = warned(vec![c(10.0, 89.99999), c(10.00001, 89.99999), c(10.000005, 95.0), c(10.0, 89.99999)]);
    assert!(tiny.is_empty(), "{tiny:?}");
    // Clean, or only simplified less than asked (reaching 89°, as Antarctica's -90° does): nothing.
    for ring in [
        vec![c(0.0, 70.0), c(20.0, 70.0), c(20.0, 80.0), c(10.0, 82.0), c(0.0, 80.0), c(0.0, 70.0)],
        vec![c(0.0, 70.0), c(20.0, 70.0), c(20.0, 80.0), c(10.0, 89.0), c(0.0, 80.0), c(0.0, 70.0)],
    ] {
        let mut s = new_session(Project::default());
        let mut ds = Dataset::new("areas", GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        s.map_mut().add_dataset(ds);
        let r = s.run("layout.publication", &json!({"extent": [0, 60, 20, 85], "locator": "globe"})).unwrap();
        let clean: Vec<&str> = r["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|w| w.as_str())
            .filter(|w| w.starts_with("the globe locator, simplifying"))
            .collect();
        assert!(clean.is_empty(), "{clean:?}");
        assert!(s.losses_given().is_empty(), "{:?}", s.losses_given());
    }
    // A valid multipolygon whose notch is simplified away on the globe locator reports
    // LossCode::ChangedInvalidGeometry once via session notices, without duplicating it in
    // `warnings` (#4520).
    let mut s = new_session(Project::default());
    let mut ds = Dataset::new("areas", GeometryType::Polygon, vec![]);
    // Large square with a ~17 km notch (below the globe locator's ~25 km tolerance) and a triangle
    // sitting in the notch; at the equator 1 deg ~= 111 km.
    let notch_square = vec![c(0.0, 0.0), c(10.0, 0.0), c(10.0, 10.0), c(5.0, 9.85), c(0.0, 10.0), c(0.0, 0.0)];
    let notch_tri = vec![c(4.0, 9.9), c(6.0, 9.9), c(5.0, 9.98), c(4.0, 9.9)];
    ds.push(Some(Geometry::Polygon(vec![vec![notch_square], vec![notch_tri]])), vec![]);
    s.map_mut().add_dataset(ds);
    let r = s.run("layout.publication", &json!({"extent": [0, -5, 10, 10], "locator": "globe"})).unwrap();
    let invalid_warn: Vec<&str> = r["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w.as_str())
        .filter(|w| w.starts_with("the globe locator, simplifying"))
        .collect();
    assert!(invalid_warn.is_empty(), "coded loss should not duplicate in warnings: {invalid_warn:?}");
    let invalid_notices: Vec<&str> =
        s.notices.iter().filter(|n| n.text.starts_with("the globe locator, simplifying")).map(|n| n.text.as_str()).collect();
    assert_eq!(
        invalid_notices,
        [
            "the globe locator, simplifying its polygons: 1 polygon feature(s) that were valid are now invalid (parts_overlap: 1): simplifying doesn't keep topology"
        ]
    );
    assert_eq!(s.losses_given(), &[(rustgis_data::loss::LossCode::ChangedInvalidGeometry, 1)]);
}

/// An orbit draws the map at a bearing a frame and puts the view back: a whole turn stops one
/// step short of where it began (it loops), a part of one ends on its last bearing.
#[test]
fn an_orbit_is_exported_as_png_frames_or_a_gif_and_the_view_comes_back() {
    use image::AnimationDecoder;
    let mut s = world();
    s.run("map.setBearing", &json!({"bearing": 30})).unwrap();
    s.run("map.setPitch", &json!({"pitch": 50})).unwrap();
    let before = s.map().camera;
    let dir = std::env::temp_dir().join(format!("rustgis-orbit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let at = |name: &str| dir.join(name).display().to_string();
    // The map drawn at each of `bearings`, as an export of that size draws it.
    let drawn = |s: &mut Session, bearings: &[f64]| -> Vec<Vec<u8>> {
        let frames = bearings
            .iter()
            .map(|b| {
                s.map_mut().camera.set_bearing(*b);
                rustgis_engine::cmd::share::map_png(s, Some(96.0), Some(64.0), Some(96.0)).unwrap()
            })
            .collect();
        s.map_mut().camera = before;
        frames
    };
    let pngs = |name: &str| -> Vec<Vec<u8>> {
        rustgis_data::zip::read(&std::fs::read(dir.join(name)).unwrap()).unwrap().into_iter().map(|(_, png)| png).collect()
    };
    let r = s.run("map.exportOrbit", &json!({"path": at("round.zip"), "frames": 4, "width": 96, "height": 64})).unwrap();
    assert_eq!((r["frames"].as_u64(), r["turn"].as_f64()), (Some(4), Some(360.0)), "{r}");
    assert_eq!(s.map().camera, before, "the view comes back");
    let round = pngs("round.zip");
    assert!(round == drawn(&mut s, &[30.0, 120.0, 210.0, 300.0]), "a quarter of a turn a frame, never back at the first");
    assert!(round[0] != round[1] && round[0] != round[2], "the frames differ");
    s.run("map.exportOrbit", &json!({"path": at("part.zip"), "frames": 3, "turn": -90, "width": 96, "height": 64})).unwrap();
    assert!(pngs("part.zip") == drawn(&mut s, &[30.0, -15.0, -60.0]), "a part of a turn ends on its last bearing");
    // A GIF that loops, each frame shown for the speed asked.
    s.run("map.exportOrbit", &json!({"path": at("round.gif"), "frames": 3, "width": 96, "height": 64, "speed": 80})).unwrap();
    let gif = std::fs::read(dir.join("round.gif")).unwrap();
    assert!(gif.starts_with(b"GIF89a"));
    let shown: Vec<image::Frame> =
        image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&gif)).unwrap().into_frames().collect_frames().unwrap();
    assert_eq!(shown.len(), 3);
    assert!(shown.iter().all(|f| f.delay().numer_denom_ms() == (80, 1) && f.buffer().dimensions() == (96, 64)));
    assert_eq!(s.map().camera, before);
    // What it can't draw as asked is refused before anything is drawn or written.
    for (junk, why) in [
        (json!({"frames": 0}), "frames must be"),
        (json!({"frames": 2.5}), "whole number"),
        (json!({"frames": 2001}), "frames must be"),
        (json!({"frames": "many"}), "frames must be"),
        (json!({"turn": 0}), "turn must not be 0"),
        (json!({"turn": 4000}), "turn must be"),
        (json!({"width": 10}), "width must be"),
        (json!({"height": 5000}), "height must be"),
        (json!({"dpi": 1000}), "dpi must be"),
        (json!({"speed": 1}), "speed must be"),
        (json!({"frames": 2000, "width": 4096, "height": 4096}), "million pixels"),
    ] {
        let mut p = junk.clone();
        p["path"] = json!(at("refused.zip"));
        let e = s.run("map.exportOrbit", &p).unwrap_err();
        assert!(e.contains(why), "{junk}: {e}");
    }
    assert!(s.run("map.exportOrbit", &json!({"path": at("refused.png")})).unwrap_err().contains(".gif"));
    assert!(s.run("map.exportOrbit", &json!({"frames": 2})).unwrap_err().contains("path is required"));
    assert!(!dir.join("refused.zip").exists() && !dir.join("refused.png").exists());
    assert_eq!(s.map().camera, before);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The app draws an orbit on a thread of its own: its progress counts the frames, and Cancel
/// stops it between them with nothing written, not even a temporary file, the view untouched.
#[test]
fn an_orbit_drawn_on_another_thread_counts_its_frames_and_stops_on_cancel() {
    use rustgis_analysis::control::Control;
    let mut s = world();
    s.run("map.setBearing", &json!({"bearing": 30})).unwrap();
    let before = s.map().camera;
    let dir = std::env::temp_dir().join(format!("rustgis-orbit-thread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("orbit.zip");
    let params = |frames: u32| json!({"path": path.display().to_string(), "frames": frames, "width": 96, "height": 64});
    // Run to its end: every frame counted, the file written and said.
    let run = rustgis_engine::cmd::exports::export_start(&mut s, "map.exportOrbit", &params(4)).unwrap();
    let (started, control) = (run.started(), Control::stoppable());
    let wrote = run.run(&control);
    assert_eq!(control.progress(), Some((4, 4)));
    let r = rustgis_engine::cmd::exports::export_land(&mut s, started, wrote).unwrap();
    assert_eq!(r["frames"], 4);
    assert_eq!(rustgis_data::zip::read(&std::fs::read(&path).unwrap()).unwrap().len(), 4);
    assert!(s.notices.iter().any(|n| n.text == format!("Exported {}", path.display())));
    std::fs::remove_file(&path).unwrap();
    // Cancelled once its first frames are counted, far from its last.
    let run = rustgis_engine::cmd::exports::export_start(&mut s, "map.exportOrbit", &params(1000)).unwrap();
    let control = Control::stoppable();
    let on = control.clone();
    let drawing = std::thread::spawn(move || run.run(&on).map(|_| ()));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while control.progress().is_none_or(|(done, _)| done < 2) {
        assert!(std::time::Instant::now() < end, "no frame was counted");
        std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for background orbit progress
    }
    control.cancel();
    let e = drawing.join().unwrap().unwrap_err();
    let (done, total) = control.progress().unwrap();
    assert!(e.contains("cancelled") && done < total && total == 1000, "{e}: {done} of {total}");
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(s.map().camera, before);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A run asked to stop ends a time animation between frames: nothing is written and the slider
/// is back where it was.
#[test]
fn a_stopped_run_ends_an_animation_export_with_nothing_written() {
    /// Asked to stop once it was asked `0` times whether it was: 0 stops a run before its first
    /// frame, 3 one that has drawn a frame (looked before it, after it and as it counted it), 4 one
    /// that has drawn two.
    struct Stopped(u32, std::sync::atomic::AtomicU32);
    impl rustgis_data::progress::Probe for Stopped {
        fn cancelled(&self) -> bool {
            self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= self.0
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }
    let mut s = world();
    s.run("time.set", &json!({"dates": ["2020-01-01", "2020-01-02"], "date": "2020-01-02"})).unwrap();
    s.run("map.setBearing", &json!({"bearing": 30})).unwrap();
    let before = s.map().camera;
    let date = s.run("time.info", &Value::Null).unwrap()["date"].clone();
    let dir = std::env::temp_dir().join(format!("rustgis-orbit-stopped-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("time.zip");
    let params = json!({"path": path.display().to_string(), "width": 96, "height": 64});
    s.run("time.export", &params).unwrap();
    std::fs::remove_file(&path).unwrap();
    // Stopped at once, before the second frame, and after it: the second frame has moved the
    // slider, so it is the restore that brings it back.
    for after in [0, 3, 4] {
        let stopped = rustgis_data::progress::install(Some(std::sync::Arc::new(Stopped(after, 0.into()))));
        let e = s.run("time.export", &params).unwrap_err();
        drop(stopped);
        assert!(e.contains("cancel"), "after {after}: {e}");
        assert!(!path.exists(), "after {after} wrote a file");
        assert_eq!(s.map().camera, before, "after {after}");
        assert_eq!(s.run("time.info", &Value::Null).unwrap()["date"], date, "after {after}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A FlatGeobuf has no date type, so a date field with no values in the export reads back as a
/// date-time field: the export says so, for a layer held whole and one read in place. A date
/// field with a value, and one only in features without geometry (not written), are the other
/// two cases.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_flatgeobuf_export_says_which_empty_date_fields_read_back_as_date_times() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let dir = std::env::temp_dir().join(format!("rustgis-fgb-dates-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fields = vec![Field::new("empty", FieldType::Date), Field::new("full", FieldType::Date), Field::new("lost", FieldType::Date)];
    let day = V::parse("2026-03-05", FieldType::Date);
    let mut ds = Dataset::new("days", GeometryType::Point, fields);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![V::Null, day.clone(), V::Null]);
    ds.push(None, vec![V::Null, V::Null, day.clone()]);
    let gpkg = dir.join("days.gpkg");
    rustgis_data::io::write_path(&ds, &gpkg).unwrap();
    for stream in [false, true] {
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": gpkg.display().to_string(), "stream": stream})).unwrap();
        let (mark, fgb) = (s.notice_mark(), dir.join(format!("days-{stream}.fgb")));
        s.run("share.exportLayer", &json!({"layer": "days", "path": fgb.display().to_string()})).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("date field")).collect();
        assert_eq!(said.len(), 1, "stream {stream}: {said:?}");
        assert!(said[0].ends_with("2 date fields have no values, and FlatGeobuf can't tell a date from a date-time, so it reads back as a date-time field, in 'empty', 'lost'"), "{said:?}");
        // The other formats say nothing of it.
        let (mark, shp) = (s.notice_mark(), dir.join(format!("days-{stream}.gpkg")));
        s.run("share.exportLayer", &json!({"layer": "days", "path": shp.display().to_string()})).unwrap();
        assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("FlatGeobuf")));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// What reading a DuckDB result says of its dates names the layer the user knows, not the cache
/// file it was converted into. Runs only when DuckDB is installed (`RUSTGIS_DUCKDB_BIN`).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_duckdb_result_names_its_layer_in_its_date_notices() {
    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        eprintln!("skipped: DuckDB isn't installed");
        return;
    }
    let mut s = new_session(Project::default());
    let sql = "SELECT 1 AS id, DATE 'infinity' AS day, TIMESTAMP_NS '2026-03-05 12:34:56.123456789' AS at, ST_Point(1, 2) AS geom";
    let mark = s.notice_mark();
    s.run("layer.addSql", &json!({"sql": sql, "name": "Chosen", "stream": false})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.contains(&"Chosen: 1 value isn't a date and was read as empty, in 'day'".to_string()), "{said:?}");
    assert!(
        said.contains(&"Chosen: 1 date-time was rounded to the microsecond, as more digits than that aren't kept, in 'at'".to_string()),
        "{said:?}"
    );
    assert!(said.iter().all(|n| !n.contains(".points")), "{said:?}");
}

/// A zoom to a place wholly past a Web Mercator map's 85° leaves the view where it is, says so,
/// and is said not to have framed it (as `"zoomed"` reports); one reaching into them fits, clamped.
#[test]
fn a_zoom_beyond_web_mercators_latitudes_says_so() {
    let mut s = world();
    let view = s.map().camera;
    let mark = s.notice_mark();
    assert!(!s.zoom_to(&rustgis_geom::Extent::new(-10.0, 86.0, 10.0, 89.0)));
    assert_eq!((s.map().camera.center, s.map().camera.res), (view.center, view.res));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|n| n.contains("beyond what the map's projection shows")), "{said:?}");
    let mark = s.notice_mark();
    assert!(s.zoom_to(&rustgis_geom::Extent::new(-10.0, 80.0, 10.0, 89.0)));
    assert_ne!(s.map().camera.center, view.center);
    assert!(s.notices_since(mark).is_empty());
}

/// A command whose steps each zoom to a place the projection can't reach (an add framing each
/// layer of a file, then all of them) says so once.
#[test]
fn a_command_says_once_that_it_couldnt_zoom() {
    let mut s = world();
    let gpx = r#"<gpx version="1.1" creator="t" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="87" lon="10"><name>a</name></wpt><trk><name>b</name><trkseg><trkpt lat="86" lon="10"/><trkpt lat="88" lon="20"/></trkseg></trk></gpx>"#;
    let view = s.map().camera;
    let id = s.download_started();
    assert!(s.download_landed(id, gpx.as_bytes().to_vec()));
    let mark = s.notice_mark();
    let out = s.run("layer.addDownload", &json!({"id": id, "url": "https://example.org/arctic.gpx", "zoom": true})).unwrap();
    let beyond = s.notices_since(mark).iter().filter(|n| n.text.contains("beyond what the map's projection shows")).count();
    assert_eq!(beyond, 1, "{out}");
    assert_eq!(out["zoomed"], json!(false), "{out}");
    assert_eq!(s.map().camera.center, view.center);
}

/// A request from a page on the user's own machine (an origin that isn't public) leaves a
/// document's restriction on its URL in place; only a request the user named directly clears it.
/// The UI's add goes through the same helper, so it can't lift the restriction either.
#[test]
fn a_local_request_with_an_origin_keeps_a_document_restriction() {
    use rustgis_engine::render::rustgis_tiles::{address::Reach, cache};
    let url = "https://restriction-keep.example/scene.tif";
    cache::restrict_to_public(url);
    rustgis_engine::cmd::layer::mark_url_reach(url, Some("http://localhost:8080/"), false);
    assert_eq!(cache::ceiling_for(url), Reach::Public);
    rustgis_engine::cmd::layer::mark_url_reach(url, None, false);
    assert_eq!(cache::ceiling_for(url), Reach::Local);
}

/// A save never writes a file it couldn't open again (#1985): a feature with a coordinate that
/// isn't a number would be held as null, so saving the project, packaging it and packaging the
/// map are refused, saying where, and the files already there are kept as they were. With the
/// geometry gone, each saves and opens again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_save_refuses_coordinates_that_arent_numbers_and_keeps_the_file() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-nan-save-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = |n: &str| dir.0.join(n).display().to_string();
    let mut s = new_session(Project::default());
    let mut ds = Dataset::new("ways", GeometryType::Polyline, vec![]);
    ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 20.0), Coord::new(1.0, 20.5)]])), vec![]);
    let id = s.map_mut().add_dataset(ds);
    // Saved clean first: these files must survive a refused save.
    let saves = [("project.saveAs", "p.rgis"), ("project.package", "p.rgispkg"), ("map.package", "m.rgismpk")];
    for (cmd, file) in saves {
        s.run(cmd, &json!({"path": path(file)})).unwrap();
    }
    let before: Vec<Vec<u8>> = saves.iter().map(|(_, f)| std::fs::read(path(f)).unwrap()).collect();
    let layer = s.map_mut().layer_mut(id).unwrap();
    layer.dataset.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 10.0), Coord::new(f64::NAN, 10.5)]])), vec![]);
    layer.dataset.push(Some(Geometry::Point(Coord::new(f64::INFINITY, 0.0))), vec![]);
    // Ids that aren't their rows (2 and 3), as after deletions: they're named by id, as the
    // attribute table shows them.
    assert_eq!(layer.dataset.features.len(), 3);
    layer.dataset.features = layer
        .dataset
        .features
        .iter()
        .zip([1, 20, 30])
        .map(|(f, id)| {
            let mut f = f.clone();
            f.id = id;
            f
        })
        .collect();
    layer.touch_geometry();
    for ((cmd, file), was) in saves.iter().zip(&before) {
        let e = s.run(cmd, &json!({"path": path(file)})).unwrap_err();
        assert!(e.contains("2 feature(s) in 'ways' (ids 20, 30) have a coordinate that isn't a number"), "{cmd}: {e}");
        assert_eq!(&std::fs::read(path(file)).unwrap(), was, "{cmd} kept the file as it was");
    }
    // Their geometry gone, the features save and open again.
    let layer = s.map_mut().layer_mut(id).unwrap();
    layer.dataset.features = layer
        .dataset
        .features
        .iter()
        .map(|f| {
            let mut f = f.clone();
            f.geometry = f.geometry.filter(|g| g.is_finite());
            f
        })
        .collect();
    layer.touch_geometry();
    for (cmd, file) in saves {
        s.run(cmd, &json!({"path": path(file)})).unwrap();
    }
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path("p.rgis")})).unwrap();
    assert_eq!(t.map().layer_by_name("ways").unwrap().dataset.features.len(), 3);
}

/// A Shapefile shape with a coordinate that isn't a number keeps its attributes without geometry,
/// counted, read whole or in place (streamed; before #2032 C2f the streamed read left it out):
/// nothing NaN reaches the map, and the project saves and opens again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_shapefile_coordinate_that_isnt_a_number_keeps_its_feature_without_geometry() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    // Removed however the test ends.
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let guard = Dir(std::env::temp_dir().join(format!("rustgis-nan-stream-{}-{nanos}", std::process::id())));
    let dir = guard.0.clone();
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = new_session(Project::default());
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(10.0, 20.0))), vec![]);
    ds.push(Some(Geometry::Point(Coord::new(11.0, 21.0))), vec![]);
    let id = s.map_mut().add_dataset(ds);
    let shp = dir.join("pts.shp");
    s.run("share.exportLayer", &json!({"layer": id, "path": shp})).unwrap();
    // Header 100, record header 8, shape type 4: the first point's x at 112.
    let mut b = std::fs::read(&shp).unwrap();
    b[112..120].copy_from_slice(&f64::NAN.to_le_bytes());
    std::fs::write(&shp, &b).unwrap();
    for stream in [false, true] {
        let mut t = new_session(Project::default());
        let mark = t.notice_mark();
        let id = t.run("layer.addData", &json!({"path": shp, "stream": stream})).unwrap()["layer"].as_u64().unwrap() as u32;
        if stream {
            t.run("layer.loadAll", &json!({"layer": id})).unwrap();
        }
        let notices: Vec<String> = t.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let said = "1 shape(s) have a coordinate that isn't a number (NaN or infinite): their features are kept without geometry";
        assert_eq!(notices.iter().filter(|n| n.contains(said)).count(), 1, "stream {stream}: {notices:?}");
        assert!(!notices.iter().any(|n| n.contains("couldn't be read")), "stream {stream}: {notices:?}");
        let geometries: Vec<_> = t.map().layer(id).unwrap().dataset.features.iter().map(|f| f.geometry.clone()).collect();
        let kept = Some(Geometry::Point(Coord::new(11.0, 21.0)));
        assert_eq!(geometries, vec![None, kept], "stream {stream}");
        let saved = dir.join(format!("p-{stream}.rgis"));
        t.run("project.saveAs", &json!({"path": saved})).unwrap();
        new_session(Project::default()).run("project.open", &json!({"path": saved})).unwrap();
    }
}

#[test]
fn plugin_installs_are_refused_with_the_reason_where_they_cant_be() {
    let mut s = new_session(Project::default());
    rustgis_plugins::refuse_installs_on_this_thread(true);
    // The registry isn't fetched (no network here) and nothing is read: each says why.
    let refused: Vec<Result<Value, String>> = [
        ("plugin.registry", json!({})),
        ("plugin.installFromRegistry", json!({"id": "vector-toolkit"})),
        ("plugin.install", json!({"path": "no-such.rgplugin"})),
    ]
    .iter()
    .map(|(id, p)| s.run(id, p))
    .collect();
    rustgis_plugins::refuse_installs_on_this_thread(false);
    for r in refused {
        assert!(r.as_ref().is_err_and(|e| e.contains(rustgis_plugins::NOT_INSTALLED_HERE)), "{r:?}");
    }
}

/// Explicit patterns share loss notices and atomic refusal on both layer and table targets.
#[test]
fn convert_field_uses_explicit_date_formats() {
    for table in [false, true] {
        let mut s = world();
        if table {
            s.run("layer.addDataText", &json!({"fileName":"dates.csv", "text":"id\n1\n2\n3\n"})).unwrap();
        }
        let target = if table { json!({"table":"dates"}) } else { json!({"layer":"Cities"}) };
        let run = |s: &mut Session, cmd, extra: serde_json::Value| {
            let mut p = target.clone();
            p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            s.run(cmd, &p)
        };
        run(&mut s, "edit.addField", json!({"name":"day", "type":"text"})).unwrap();
        for (row, text) in ["03/05/2026", "04/06/2026", "bad"].iter().enumerate() {
            run(&mut s, "edit.setValue", json!({"row":row, "field":"day", "value":text})).unwrap();
        }
        let ds = |s: &Session| {
            if table { s.project.tables[0].dataset.clone() } else { s.map().layer_by_name("Cities").unwrap().dataset.clone() }
        };
        let before = ds(&s);
        assert!(
            run(&mut s, "edit.convertField", json!({"field":"day", "type":"date", "format":"%m/%d/%y"})).unwrap_err().contains("pivotYear")
        );
        assert_eq!(ds(&s), before);
        let mark = s.notice_mark();
        let out = run(&mut s, "edit.convertField", json!({"field":"day", "type":"date", "format":"%d/%m/%Y"})).unwrap();
        assert_eq!(out, json!({"converted":2, "null":1}));
        let after = ds(&s);
        let fi = after.field_index("day").unwrap();
        assert_eq!(after.value(0, fi).to_string(), "2026-05-03");
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("1 row") && n.text.contains("'bad'")));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(ds(&s), before);
        let mark = s.notice_mark();
        assert!(run(&mut s, "edit.convertField", json!({"field":"day", "type":"date", "format":"%Y%m%d"})).is_err());
        assert_eq!(ds(&s), before);
        assert!(s.notices_since(mark).iter().all(|notice| notice.error));
        run(&mut s, "edit.setValue", json!({"row":2, "field":"day", "value":""})).unwrap();
        let mark = s.notice_mark();
        run(&mut s, "edit.convertField", json!({"field":"day", "type":"date", "format":"%m/%d/%Y"})).unwrap();
        assert!(s.notices_since(mark).is_empty());
        assert_eq!(ds(&s).value(0, fi).to_string(), "2026-03-05");
    }
}

/// County-export clocks retain their wall time, with invalid hours counted and undoable.
#[test]
fn convert_field_reads_county_permit_dates_and_counts_bad_hours() {
    use rustgis_data::FieldType;
    let mut s = new_session(Project::default());
    let bad = "6/23/2021 13:00:00 PM";
    let csv = format!("issued\n6/23/2021 5:00:00 AM\n6/23/2021 12:30:00 AM\n6/23/2021 12:00:00 PM\n{bad}\n");
    s.run("layer.addDataText", &json!({"fileName":"permits.csv", "text":csv})).unwrap();
    let params = json!({"table":"permits", "field":"issued", "type":"datetime", "format":"%-m/%-d/%Y %I:%M:%S %p"});
    let before = s.project.tables[0].dataset.clone();
    let mark = s.notice_mark();
    assert_eq!(s.run("edit.convertField", &params).unwrap(), json!({"converted":3, "null":1}));
    let ds = &s.project.tables[0].dataset;
    assert_eq!(ds.fields[0].ty, FieldType::DateTime);
    for (row, expected) in ["2021-06-23T05:00:00", "2021-06-23T00:30:00", "2021-06-23T12:00:00"].iter().enumerate() {
        assert_eq!(ds.value(row, 0).to_string(), *expected);
    }
    assert!(ds.value(3, 0).is_null());
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.contains("1 row") && notices[0].text.contains(bad));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project.tables[0].dataset, before);
    s.run("edit.setValue", &json!({"table":"permits", "field":"issued", "row":3, "value":"6/23/2021 1:00:00 pM"})).unwrap();
    let mark = s.notice_mark();
    assert_eq!(s.run("edit.convertField", &params).unwrap(), json!({"converted":4, "null":0}));
    assert_eq!(s.project.tables[0].dataset.value(3, 0).to_string(), "2021-06-23T13:00:00");
    assert!(s.notices_since(mark).is_empty());
}

/// Prepared layer and table conversions preserve undo and refuse intervening row edits. This
/// also guards against consuming a prepared result as the other target's result type.
#[test]
fn convert_field_workers_refuse_stale_rows() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for table in [false, true] {
        let mut s = world();
        if table {
            s.run("layer.addDataText", &json!({"fileName":"dates.csv", "text":"id\n1\n"})).unwrap();
        }
        let target = if table { json!({"table":"dates"}) } else { json!({"layer":"Cities"}) };
        let params = |extra: serde_json::Value| {
            let mut p = target.clone();
            p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            p
        };
        let ds = |s: &Session| {
            if table { s.project.tables[0].dataset.clone() } else { s.map().layer_by_name("Cities").unwrap().dataset.clone() }
        };
        s.run("edit.addField", &params(json!({"name":"day", "type":"text"}))).unwrap();
        s.run("edit.setValue", &params(json!({"row":0, "field":"day", "value":"03/05/2026"}))).unwrap();
        let p = params(json!({"field":"day", "type":"date", "format":"%m/%d/%Y"}));
        let before = ds(&s);
        let read = read_ahead(&mut s, "edit.convertField", &p).unwrap();
        assert!(read.reads());
        let read = read.run(&Control::new()).unwrap();
        read_land(&mut s, read).unwrap();
        let converted = ds(&s);
        assert_eq!(converted.value(0, converted.field_index("day").unwrap()).to_string(), "2026-03-05");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(ds(&s), before);
        let read = read_ahead(&mut s, "edit.convertField", &p).unwrap().run(&Control::new()).unwrap();
        s.run("edit.setValue", &params(json!({"row":0, "field":"day", "value":"04/06/2026"}))).unwrap();
        assert!(read_land(&mut s, read).unwrap_err().contains("changed"));
        let after = ds(&s);
        assert_eq!(after.value(0, after.field_index("day").unwrap()).to_string(), "04/06/2026");
    }
}

/// Over the map, a legend with nothing under it but the blank paper (no layer, no graticule line)
/// has a clear box; one over data or a graticule line, or with "legendBox": "always", a white one
/// (#1379).
#[test]
fn a_publication_legend_over_plain_paper_has_no_box() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-box-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a_layer_name.geojson");
    let json = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry":
        {"type": "Polygon", "coordinates": [[[0.0, 0.0], [15.0, 0.0], [15.0, 10.0], [0.0, 10.0], [0.0, 0.0]]]}}]});
    std::fs::write(&path, json.to_string()).unwrap();
    let laid = |profile: &str, extent: Value, legend_box: Value| {
        let mut s = new_session(Project::default());
        s.run("map.basemap", &json!({"name": "blank"})).unwrap();
        for _ in 0..2 {
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        }
        let p = json!({"profile": profile, "extent": extent, "author": "", "locator": "none", "legendBox": legend_box});
        let r = s.run("layout.publication", &p).unwrap();
        let l = s.project.layouts.last().unwrap();
        let fill = l.elements.iter().find(|e| e.name == "Legend Box").map(|e| match &e.kind {
            rustgis_map::layout::ElementKind::Rectangle { fill, .. } => fill.0[3],
            _ => panic!("the legend's box is a rectangle"),
        });
        (r["legendBox"].as_bool().unwrap(), fill.expect("the box is kept as an element, clear or not"))
    };
    assert_eq!(laid("figure-2col", json!([-8, -6, 23, 16]), Value::Null), (false, 0), "clear over the paper");
    assert_eq!(laid("figure-2col", json!([-8, -6, 23, 16]), json!("auto")), (false, 0), "\"auto\" is the default");
    let (boxed, alpha) = laid("figure-2col", json!([-8, -6, 23, 16]), json!("always"));
    assert!(boxed && alpha > 0, "\"always\" keeps it white");
    // At this extent a graticule line runs under the legend's corner.
    let (boxed, alpha) = laid("a4-landscape", json!([-5, -5, 20, 15]), Value::Null);
    assert!(boxed && alpha > 0, "a line under it keeps the box");
    // In a side column (panel) or on a card (modular), the legend keeps its box, by default too.
    for style in ["panel", "modular"] {
        let mut s = new_session(Project::default());
        s.run("map.basemap", &json!({"name": "blank"})).unwrap();
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        let p = json!({"profile": "a4-landscape", "extent": [-8, -6, 23, 16], "author": "", "style": style});
        let r = s.run("layout.publication", &p).unwrap();
        let l = s.project.layouts.last().unwrap();
        let filled = l.elements.iter().any(|e| {
            e.name == "Legend Box" && matches!(&e.kind, rustgis_map::layout::ElementKind::Rectangle { fill, .. } if fill.0[3] > 0)
        });
        assert!(r["legendBox"] == json!(true) && filled, "{style}: {r}");
    }
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let bad = s.run("layout.publication", &json!({"legendBox": "never"})).unwrap_err();
    assert!(bad.contains("legendBox is"), "{bad}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A map moved aside for its legend stays nearest the page's visual centre: moved away from it (down,
/// here, the frame's centre being under the page's), it goes less than all of the way the extent
/// can go when part of it is enough (#1379).
#[test]
fn a_publication_map_moved_aside_stays_nearest_the_visual_centre() {
    let mut s = new_session(Project::default());
    for name in ["Other countries", "Area"] {
        s.run("layer.addSample", &json!({"name": "countries"})).unwrap();
        s.run("layer.rename", &json!({"layer": "Countries", "name": name})).unwrap();
    }
    s.run("layer.definitionQuery", &json!({"layer": "Area", "where": "continent = 'Europe'"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Area", "type": "unique", "field": "name"})).unwrap();
    let p = json!({"profile": "a4-portrait", "extent": [-25, 34, 45, 72], "author": "", "title": "Europe"});
    let r = s.run("layout.publication", &p).unwrap();
    let dy = r["mapShift"][1].as_f64().unwrap();
    // All of the way down is 36 mm here (what the move was before #1379's item 8).
    assert!(dy > 1.0 && dy < 35.0, "moved down, less than all the way: {r}");
    let said = r["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).any(|w| w.contains(&format!("{:.0} mm down", dy)));
    assert!(said, "{r}");
}

/// #2139: a name or text over its limit is refused with its length and the limit, and nothing
/// changes; one at the limit is taken whole.
#[test]
fn bookmark_layout_map_names_over_their_limit_are_refused() {
    let mut s = world();
    let long = |n: usize| "x".repeat(n);
    s.run("map.addTiles", &json!({"url": "https://example.com/{z}/{x}/{y}.png"})).unwrap();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    s.run("bookmark.add", &json!({"name": "b", "description": "d"})).unwrap();
    let snapshot = |s: &Session| {
        (
            s.map().name.clone(),
            s.map().bookmarks.iter().map(|b| (b.name.clone(), b.description.clone())).collect::<Vec<_>>(),
            s.project.layouts.iter().map(|l| l.name.clone()).collect::<Vec<_>>(),
            s.map().tiles.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
        )
    };
    for (cmd, params, of) in [
        ("bookmark.add", json!({"name": long(121)}), "a bookmark's name takes at most 120"),
        ("bookmark.add", json!({"name": "b", "description": long(2001)}), "a bookmark's description takes at most 2000"),
        ("bookmark.rename", json!({"name": "Europe", "newName": long(121)}), "a bookmark's name takes at most 120"),
        ("map.rename", json!({"name": long(201)}), "a map's name takes at most 200"),
        ("layout.new", json!({"name": long(201)}), "a layout's name takes at most 200"),
        ("layout.rename", json!({"name": "L", "newName": long(201)}), "a layout's name takes at most 200"),
        ("bookmark.describe", json!({"name": "b", "description": long(2001)}), "a bookmark's description takes at most 2000"),
        ("map.setTiles", json!({"index": 0, "rename": long(121)}), "a tile layer's name takes at most 120"),
    ] {
        let before = snapshot(&s);
        let e = s.run(cmd, &params).unwrap_err();
        assert!(e.contains(of), "{cmd}: {e}");
        assert_eq!(snapshot(&s), before, "{cmd}");
    }
    s.run("bookmark.add", &json!({"name": long(120), "description": long(2000)})).unwrap();
    s.run("map.rename", &json!({"name": long(200)})).unwrap();
    assert_eq!(s.map().name.chars().count(), 200);
}

/// DBF imports land in the same table path as non-spatial CSV/GPKG, through desktop read-ahead
/// and uploaded bytes. Picking attributes with a companion SHP still opens the spatial layer.
#[test]
fn standalone_dbf_add_data_uses_tables_and_companion_shapefile() {
    use base64::Engine;
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
    let mut data =
        Dataset::new("places", GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("count", FieldType::Integer)]);
    data.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Cell::Text("one".into()), Cell::Int(7)]);
    data.push_next(Some(Geometry::Point(Coord::new(3.0, 4.0))), vec![Cell::Text("two".into()), Cell::Int(12)]);
    let (parts, _) = rustgis_data::io::shapefile_parts(&data).unwrap();
    let dbf = parts.iter().find(|(e, _)| *e == "dbf").unwrap().1.clone();
    let dir = std::env::temp_dir().join(format!("rustgis-add-dbf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("places.DBF");
    std::fs::write(&path, &dbf).unwrap();
    let p = json!({"path": path});
    let mut s = new_session(Project::default());
    let ahead = rustgis_engine::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap();
    assert!(ahead.reads());
    let control = rustgis_analysis::control::Control::cancelled_once_started();
    assert!(rustgis_engine::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap().run(&control).is_err());
    assert!(control.looked() > 0);
    let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
    // A new companion after the read must not turn the prepared table into a layer.
    let shp = path.with_extension("ShP");
    let shape_bytes = &parts.iter().find(|(e, _)| *e == "shp").unwrap().1;
    std::fs::write(&shp, shape_bytes).unwrap();
    rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap();
    std::fs::remove_file(&shp).unwrap();
    assert!(s.map().layers.is_empty());
    assert_eq!(s.project.tables.len(), 1);
    let table = &s.project.tables[0].dataset;
    assert_eq!(table.features.len(), 2);
    assert_eq!(table.fields[1].ty, FieldType::Integer);
    assert_eq!(table.value(1, 1), &Cell::Int(12));
    let mut uploaded = new_session(Project::default());
    uploaded
        .run("layer.addDataBytes", &json!({"fileName": "places.dbf", "data": base64::engine::general_purpose::STANDARD.encode(&dbf)}))
        .unwrap();
    assert_eq!(uploaded.project.tables[0].dataset.features, table.features);
    let zip = rustgis_data::zip::write(
        &parts
            .iter()
            .map(|(e, b)| (format!("places.{e}"), b.clone()))
            .chain(std::iter::once(("L_COMM_INFO.dbf".into(), dbf)))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let mut mixed = new_session(Project::default());
    mixed
        .run("layer.addDataBytes", &json!({"fileName": "county.zip", "data": base64::engine::general_purpose::STANDARD.encode(zip)}))
        .unwrap();
    assert_eq!(mixed.map().layers.len(), 1);
    assert_eq!(mixed.project.tables.len(), 1);
    assert_eq!(mixed.project.tables[0].dataset.name, "L_COMM_INFO");
    for (ext, bytes) in &parts {
        std::fs::write(
            path.with_extension(match *ext {
                "shp" => "ShP",
                "dbf" => "DBF",
                ext => ext,
            }),
            bytes,
        )
        .unwrap();
    }
    // Read-ahead and dispatch must agree on the SHP path, including the streamed route, which is
    // opened ahead too (#2446).
    for stream in [false, true] {
        let mut paired = new_session(Project::default());
        let p = json!({"path": path, "stream": stream});
        let ahead = rustgis_engine::cmd::reads::read_ahead(&mut paired, "layer.addData", &p).unwrap();
        assert!(ahead.reads(), "stream {stream}: the companion Shapefile is read ahead");
        let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        if !stream {
            std::fs::remove_file(&shp).unwrap();
        }
        rustgis_engine::cmd::reads::read_land(&mut paired, read).unwrap();
        std::fs::write(&shp, shape_bytes).unwrap();
        assert_eq!(paired.map().layers.len(), 1);
        assert!(paired.project.tables.is_empty());
        assert_eq!(paired.map().layers[0].dataset.geometry_type, GeometryType::Point);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A city model's buildings come in standing by `height` on `base_height`, its roads flat; one undo
/// takes the layers away with their extrusion. Other data with the same columns comes in flat
/// (#2161).
#[test]
fn a_city_models_volumes_come_in_extruded() {
    let shell = json!([[[[0, 3, 2, 1]], [[4, 5, 6, 7]], [[0, 1, 5, 4]]]]);
    let model = json!({
        "type": "CityJSON",
        "version": "2.0",
        "transform": {"scale": [0.001, 0.001, 1.0], "translate": [0.0, 0.0, 0.0]},
        "metadata": {"referenceSystem": "https://www.opengis.net/def/crs/EPSG/0/4326"},
        "vertices": [[0, 0, 0], [10, 0, 0], [10, 10, 0], [0, 10, 0], [0, 0, 12], [10, 0, 12], [10, 10, 12], [0, 10, 12]],
        "CityObjects": {
            "b": {"type": "Building", "geometry": [{"type": "Solid", "lod": "2", "boundaries": shell}]},
            "r": {"type": "Road", "geometry": [{"type": "Solid", "lod": "2", "boundaries": shell}]},
        },
    })
    .to_string();
    for picked in [None, Some("Building")] {
        let mut s = new_session(Project::default());
        let mut params = json!({"fileName": "m.city.json", "text": model});
        if let Some(want) = picked {
            params["layer"] = json!(want);
        }
        s.run("layer.addDataText", &params).unwrap();
        let x = s.map().layer_by_name("m Building").and_then(|l| l.extrusion.clone()).expect("the building stands");
        assert_eq!((x.field.as_deref(), x.base_field.as_deref()), (Some("height"), Some("base_height")));
        assert_eq!((x.height, x.factor), (0.0, 1.0), "an object without a height stays flat");
        if picked.is_none() {
            assert!(s.map().layer_by_name("m Road").is_some_and(|l| l.extrusion.is_none()), "a road stays flat");
        }
        s.run("edit.undo", &Value::Null).unwrap();
        assert!(s.map().layers.is_empty(), "one undo takes the model away");
    }
    // Named `.json`, the first layer comes in alone, standing too.
    let mut s = new_session(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "m.json", "text": model})).unwrap();
    assert!(s.map().layer_by_name("m Building").is_some_and(|l| l.extrusion.is_some()));
    // Its fallback of 0 isn't kept for a constant height, which would show nothing; a field keeps it.
    s.run("layer.extrusion", &json!({"layer": "m Building", "type": "field", "field": "height"})).unwrap();
    assert_eq!(s.map().layer_by_name("m Building").and_then(|l| l.extrusion.as_ref()).map(|x| x.height), Some(0.0));
    s.run("layer.extrusion", &json!({"layer": "m Building", "type": "height"})).unwrap();
    assert_eq!(s.map().layer_by_name("m Building").and_then(|l| l.extrusion.as_ref()).map(|x| x.height), Some(1000.0));
    let geojson = json!({"type": "FeatureCollection", "features": [{"type": "Feature",
        "properties": {"type": "Building", "height": 12.0, "base_height": 0.0},
        "geometry": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}}]})
    .to_string();
    let mut s = new_session(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "b.geojson", "text": geojson})).unwrap();
    assert!(s.map().layers.iter().all(|l| l.extrusion.is_none()), "only a reader that knows the type extrudes");
}

/// A GPX time or a workbook date-time cell with digits past the microsecond is said to be
/// rounded once when the file is read, and an export of the layer doesn't say it again (#1894).
#[test]
fn a_rounded_time_is_said_once() {
    use base64::Engine;
    let gpx = r#"<gpx><wpt lat="1" lon="1"><time>2019-07-04T12:30:15.1234567Z</time></wpt></gpx>"#;
    let book = rustgis_data::sheets::xlsx(&[(
        "Times",
        &[&["moment", "longitude", "latitude"], &[r#"<c t="d"><v>2019-07-04T12:30:15.1234567Z</v></c>"#, "10", "20"]],
    )]);
    // Removed when the test ends, passing or not (the engine's tests have no tempfile).
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-rounded-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    for (what, command, params) in [
        ("gpx", "layer.addDataText", json!({"fileName": "trip.gpx", "text": gpx})),
        (
            "xlsx",
            "layer.addDataBytes",
            json!({"fileName": "times.xlsx", "data": base64::engine::general_purpose::STANDARD.encode(&book), "x": "longitude", "y": "latitude"}),
        ),
    ] {
        let mut s = new_session(Project::default());
        let rounded = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("rounded to the microsecond")).count();
        let mark = s.notice_mark();
        s.run(command, &params).unwrap();
        assert_eq!(rounded(&s, mark), 1, "{what}: {:?}", s.notices_since(mark));
        let id = s.map().layers.first().unwrap().id;
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": dir.0.join(format!("{what}.csv"))})).unwrap();
        assert_eq!(rounded(&s, mark), 0, "{what}: {:?}", s.notices_since(mark));
    }
}

/// A GeoJSON document that isn't a FeatureCollection, read as it is added, stays within 256 MiB
/// whatever the memory (#2408), saying so; a KML past it is read from its file. The KML is a
/// sparse file. The GeoJSON is padded with 256 MiB of spaces, which it may end in: a
/// sparse file's NUL tail is a parse error before the size is looked at.
#[test]
fn files_read_on_the_calling_thread_stay_within_the_floor() {
    let dir = std::env::temp_dir().join(format!("rustgis-floor-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let past = rustgis_data::io::BYTES_FLOOR + 1;
    for (name, head) in [("feature.geojson", r#"{"type":"Feature","properties":{},"geometry":null}"#), ("places.kml", "<kml>")] {
        let path = dir.join(name);
        let f = std::fs::File::create(&path).unwrap();
        use std::io::Write;
        (&f).write_all(head.as_bytes()).unwrap();
        if name.ends_with(".geojson") {
            let pad = past - head.len() as u64;
            std::io::copy(&mut std::io::Read::take(std::io::repeat(b' '), pad), &mut &f).unwrap();
        } else {
            f.set_len(past).unwrap();
        }
        let mut s = new_session(Project::default());
        let e = rustgis_data::io::with_max_bytes(past * 2, || {
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap_err()
        });
        // Past the floor, 256 MiB, a KML is read from its file, so this one is refused for never
        // closing, or first for its one run of text where a computer's whole-read budget is smaller
        // than the file; a GeoJSON document that isn't a FeatureCollection is refused at the floor,
        // with the hint for a CityJSON model named .json.
        if name.ends_with(".kml") {
            let past_budget = e.contains("larger than the") && e.contains("the whole-read budget leaves for it");
            assert!(e.ends_with("the document ends before its elements close") || past_budget, "{name}: {e}");
        } else {
            assert!(e.contains("at most 256 MiB; it is 257 MiB") && e.contains(".city.json"), "{name}: {e}");
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A GeoJSON past the size read as text opens whole with `"stream": false`, read from its file a
/// feature at a time, and says Publish to Source can't write it back; Publish refuses saying why.
#[test]
fn a_geojson_opened_past_the_text_limit_says_it_cant_be_published() {
    let dir = std::env::temp_dir().join(format!("rustgis-past-text-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sites.geojson");
    let features: Vec<String> = (0..12_000)
        .map(|i| format!(r#"{{"type":"Feature","properties":{{"n":{i}}},"geometry":{{"type":"Point","coordinates":[{},1]}}}}"#, i % 90))
        .collect();
    std::fs::write(&path, format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, features.join(","))).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() > 1 << 20);
    let mut s = new_session(Project::default());
    rustgis_data::io::with_max_bytes(1 << 20, || {
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path, "stream": false})).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|n| n.contains("past the 1 MiB Publish to Source reads on this computer")), "{said:?}");
        let layer = s.map().layers.first().unwrap();
        assert_eq!(layer.dataset.features.len(), 12_000);
        let id = layer.id;
        let e = s.run("source.publish", &json!({"layer": id})).unwrap_err();
        assert!(e.contains("past the 1 MiB Publish to Source reads") && e.contains("Export Features"), "{e}");
    });
    let _ = std::fs::remove_dir_all(dir);
}

/// A KML or KMZ past the size every computer reads whole is read from its file a placemark at a
/// time: Add Data adds the layers, styles and ground overlays, and says what it says, as for one
/// read whole.
#[test]
fn large_kml_and_kmz_files_add_as_they_do_read_whole() {
    let dir = std::env::temp_dir().join(format!("rustgis-large-kml-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let kml = r##"<kml xmlns="http://www.opengis.net/kml/2.2"><Document><Folder><name>F</name>
<Placemark><name>a</name><styleUrl>#s</styleUrl><LineString><coordinates>0,0 1,1</coordinates></LineString></Placemark>
<Placemark><name>b</name><ExtendedData><Data name="n"><value>4</value></Data></ExtendedData><Point><coordinates>1,2,5</coordinates></Point></Placemark>
</Folder><Placemark/><Style id="s"><LineStyle><color>ff0000ff</color></LineStyle></Style>
<GroundOverlay><name>G</name><Icon><href>missing.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay>
</Document></kml>"##;
    let kml_path = dir.join("places.kml");
    std::fs::write(&kml_path, kml).unwrap();
    let kmz_path = dir.join("places.kmz");
    std::fs::write(&kmz_path, rustgis_data::zip::write(&[("doc.kml".into(), kml.as_bytes().to_vec())]).unwrap()).unwrap();
    for path in [&kml_path, &kmz_path] {
        let mut whole_notices = Vec::new();
        for params in [json!({"path": path}), json!({"path": path, "layer": "points"}), json!({"path": path, "layer": "lines"})] {
            let added = |large: bool| {
                let mut s = new_session(Project::default());
                let mark = s.notice_mark();
                let run = |s: &mut Session| s.run("layer.addData", &params).unwrap();
                if large {
                    rustgis_data::kml::with_reads_from_file_above(0, || run(&mut s));
                } else {
                    run(&mut s);
                }
                let layers: Vec<String> = s
                    .map()
                    .layers
                    .iter()
                    .map(|l| {
                        let (n, fields, features, source) =
                            (l.dataset.features.len(), &l.dataset.fields, &l.dataset.features, &l.dataset.source);
                        format!("{} {n} {fields:?} {features:?} {source:?}", l.name)
                    })
                    .collect();
                let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
                (layers, notices)
            };
            let (layers, notices) = added(true);
            assert!(!layers.is_empty(), "{params}");
            // What the document says, it says whichever layer is picked, the second one too
            // (ground overlays are drawn only with the whole file, and say so, and what a layer
            // says is said with that layer).
            if params.get("layer").is_none() {
                whole_notices = notices
                    .iter()
                    .filter(|n| !n.contains("layer") && !n.contains("picture") && !n.starts_with("places points"))
                    .cloned()
                    .collect();
                assert!(!whole_notices.is_empty(), "{notices:?}");
            } else {
                for said in &whole_notices {
                    assert!(notices.contains(said), "{params}: {said} not in {notices:?}");
                }
            }
            assert_eq!((layers, notices), added(false), "{params}");
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Add Data and List Layers take a file read whole up to the same size, the one that follows the
/// computer's memory (#2408), whether it holds one layer or several, and say its size and the
/// limit when it is past it.
#[test]
fn files_read_whole_take_the_size_read_into_memory() {
    let dir = std::env::temp_dir().join(format!("rustgis-file-limit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let kml = dir.join("places.kml");
    std::fs::write(
        &kml,
        r#"<?xml version="1.0" encoding="UTF-8"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><Placemark><name>A</name><Point><coordinates>8.5,47.4</coordinates></Point></Placemark></Document></kml>"#,
    )
    .unwrap();
    let dxf = dir.join("lines.dxf");
    std::fs::write(&dxf, "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  8\nRoads\n 10\n0\n 20\n0\n 11\n1\n 21\n0\n  0\nENDSEC\n  0\nEOF\n")
        .unwrap();
    for file in [&kml, &dxf] {
        let path = file.display().to_string();
        let size = std::fs::metadata(file).unwrap().len();
        let mut s = new_session(Project::default());
        for (command, params) in [("layer.addData", json!({"path": path})), ("info.fileLayers", json!({"path": path}))] {
            let e = rustgis_data::io::with_max_bytes(size - 1, || s.run(command, &params).unwrap_err());
            // Refused at the limit taken, not a fixed one.
            assert_eq!(e, rustgis_data::io::file_too_large(&path, size, size - 1), "{command} {path}");
            assert!(rustgis_data::io::with_max_bytes(size, || s.run(command, &params)).is_ok(), "{command} {path}");
        }
    }
    // A zip is refused past the same size, whether it is read whole or (past what its record
    // hashes) from its file a member at a time.
    let zip = dir.join("places.zip");
    let geojson = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[8.5,47.4]}}]}"#;
    std::fs::write(&zip, rustgis_data::zip::write(&[("places.geojson".into(), geojson.to_vec())]).unwrap()).unwrap();
    let (path, size) = (zip.display().to_string(), std::fs::metadata(&zip).unwrap().len());
    let mut s = new_session(Project::default());
    let params = json!({"path": path});
    let e = rustgis_data::io::with_max_bytes(size - 1, || s.run("layer.addData", &params).unwrap_err());
    assert_eq!(e, rustgis_data::io::file_too_large(&path, size, size - 1));
    // (At its own size the member's reader would take its budget from that limit too.)
    let added = s.run("layer.addData", &params);
    assert!(added.is_ok(), "{added:?}");
    // A zip within what its record hashes is read whole, so the record keeps its digest.
    let inputs = &s.log.entries().last().unwrap().inputs;
    assert!(inputs.len() == 1 && inputs[0].path == path && inputs[0].sha256.is_some(), "{inputs:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Both Clip inputs use the shared policy, including full streamed reads outside the resident
/// window. Buffer retains the query matches; empty matches never mean all.
#[test]
fn row_resolver_buffer_and_both_clip_inputs() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    for streamed in [false, true] {
        let fields = vec![Field::new("n", FieldType::Integer)];
        let mut points = Dataset::new("policy points", GeometryType::Point, fields.clone());
        let mut masks = Dataset::new("policy masks", GeometryType::Polygon, fields);
        for n in 1..=3 {
            let x = f64::from(n) * 10.0;
            points.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![Attr::Int(i64::from(n))]);
            let ring = vec![
                Coord::new(x - 1.0, -1.0),
                Coord::new(x + 1.0, -1.0),
                Coord::new(x + 1.0, 1.0),
                Coord::new(x - 1.0, 1.0),
                Coord::new(x - 1.0, -1.0),
            ];
            masks.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Attr::Int(i64::from(n))]);
        }
        let mut s = new_session(Project::default());
        for ds in [points, masks] {
            if streamed {
                let filename = format!("{}.fgb", ds.name);
                let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
                let handle = rustgis_data::source::open_shared(&filename, bytes.clone(), None).unwrap();
                let src = rustgis_map::source::SourceLayer::from_bytes(&filename, bytes, None, handle);
                let mut layer = rustgis_map::Layer::new_streamed(s.map().layers.len() as u32 + 1, src);
                // Keep only n=1 resident. The query matches are outside this window.
                layer.dataset = layer.load_all().unwrap();
                layer.dataset.features.edit_rows(|rows| {
                    rows.retain(|f| f.attrs[0] == Attr::Int(1));
                });
                layer.dataset.windowed = true;
                layer.name = ds.name;
                s.map_mut().layers.push(layer);
            } else {
                s.map_mut().add_dataset(ds);
            }
        }
        for (name, text) in [("policy points", "n >= 2"), ("policy masks", "n = 2")] {
            s.run("layer.definitionQuery", &json!({"layer": name, "where": text})).unwrap();
        }
        let run = |s: &mut Session, tool, params| {
            let r = s.run("gp.run", &json!({"tool": tool, "params": params})).unwrap();
            let ds = &s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().dataset;
            let n = ds.field_index("n").unwrap();
            ds.features.iter().map(|f| f.attrs[n].clone()).collect::<Vec<_>>()
        };
        let buffered = run(&mut s, "buffer", json!({"input": "policy points", "distance": 1}));
        assert_eq!(buffered.len(), 2);
        assert!(buffered.contains(&Attr::Int(2)) && buffered.contains(&Attr::Int(3)));
        let clipped = run(&mut s, "clip", json!({"input": "policy points", "clip": "policy masks"}));
        assert_eq!(clipped, vec![Attr::Int(2)]);
        // A different input query makes the Clip intersection empty, without widening either input.
        s.run("layer.definitionQuery", &json!({"layer": "policy points", "where": "n = 3"})).unwrap();
        assert!(run(&mut s, "clip", json!({"input": "policy points", "clip": "policy masks"})).is_empty());
        // Empty resolved inputs must be refused before the legacy empty-list-means-all seam.
        for (tool, empty_layer, params) in [
            ("buffer", "policy points", json!({"input": "policy points", "distance": 1})),
            ("clip", "policy points", json!({"input": "policy points", "clip": "policy masks"})),
            ("clip", "policy masks", json!({"input": "policy points", "clip": "policy masks"})),
        ] {
            for name in ["policy points", "policy masks"] {
                s.run("layer.definitionQuery", &json!({"layer": name, "where": "n >= 2"})).unwrap();
            }
            s.run("layer.definitionQuery", &json!({"layer": empty_layer, "where": "n > 3"})).unwrap();
            let error = s.run("gp.run", &json!({"tool": tool, "params": params})).unwrap_err();
            assert!(error.contains(&format!("{empty_layer}: its definition query hides every feature the tool would read")), "{error}");
        }
        // A single run reports this failure kind once, even when both inputs need fallback.
        for layer in &mut s.map_mut().layers {
            if layer.name == "policy points" {
                layer.definition_query = Some("missing_point = 1".into());
            } else if layer.name == "policy masks" {
                layer.definition_query = Some("missing_mask = 1".into());
            }
        }
        let mark = s.notice_mark();
        assert_eq!(run(&mut s, "clip", json!({"input": "policy points", "clip": "policy masks"})).len(), 3);
        let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("definition query")).collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        for detail in ["2", "policy points", "policy masks", "missing_point", "missing_mask"] {
            assert!(notices[0].text.contains(detail), "{notices:?}");
        }
    }
}

/// Whole-resident diagnostics (`data.profile` and `data.similar`) retain nulls and hidden
/// candidates; `data.explore` follows the layer's definition query (while ignoring selection).
/// Similar's selection is a reference, not an input subset, and its returned row positions never
/// become feature IDs.
#[test]
fn resident_data_diagnostics_keep_all_rows_despite_map_filters() {
    let mut ds = rustgis_data::Dataset::new(
        "values",
        rustgis_data::GeometryType::None,
        vec![rustgis_data::Field::new("n", rustgis_data::FieldType::Integer)],
    );
    for n in [Some(0), Some(2), Some(10), None] {
        ds.push(None, vec![n.map_or(rustgis_data::Value::Null, rustgis_data::Value::Int)]);
    }
    ds.features.edit_rows(|rows| {
        for (f, id) in rows.iter_mut().zip([90, 10, 70, 30]) {
            f.id = id;
        }
    });
    let mut s = new_session(Project::default());
    let id = rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    let held = s.map().layer(id).unwrap().dataset.clone();
    let params = json!({"layer": id, "fields": ["n"]});
    let profile = s.run("data.profile", &params).unwrap();
    assert_eq!(profile["features"], 4);
    assert_eq!(profile["fields"][0]["nulls"], 1);
    assert_eq!(profile["fields"][0]["distinct"], 3);
    assert_eq!(profile["fields"][0]["mean"], 4.0);
    let explore = s.run("data.explore", &params).unwrap();
    assert_eq!(explore["histograms"][0]["max"], 10.0);
    assert_eq!(explore["histograms"][0]["counts"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).sum::<u64>(), 3);
    let expected = s.run("data.similar", &json!({"layer": id, "row": 0, "fields": ["n"], "count": 2, "select": false})).unwrap();
    assert_eq!(expected["similar"][0]["row"], 1);
    assert_eq!(expected["similar"][1]["row"], 2);
    for query in [None, Some("n = 10"), Some("n > 100"), Some("missing = 1")] {
        let l = s.map_mut().layer_mut(id).unwrap();
        l.definition_query = query.map(str::to_string);
        l.selection = vec![0];
        let mark = s.notice_mark();
        assert_eq!(s.run("data.profile", &params).unwrap(), profile);
        assert_eq!(s.run("data.similar", &json!({"layer": id, "fields": ["n"], "count": 2, "select": false})).unwrap(), expected);
        assert_eq!(s.map().layer(id).unwrap().selection, vec![0]);
        assert!(
            s.notices_since(mark).iter().all(|n| !n.text.contains("unreadable definition quer")),
            "All policy must not report query fallback: {:?}",
            s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>()
        );
        // `data.explore` leaves rows hidden by the definition query out, while ignoring selection.
        let explore_mark = s.notice_mark();
        let got_explore = s.run("data.explore", &params).unwrap();
        let explore_counts: u64 = got_explore["histograms"][0]["counts"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).sum();
        match query {
            None => {
                assert_eq!(got_explore, explore, "selection alone leaves explore unchanged");
                assert!(s.notices_since(explore_mark).is_empty());
            }
            Some("n = 10") => {
                assert_eq!(got_explore["rows"], 1);
                assert_eq!(got_explore["definitionQuery"], true);
                assert_eq!(got_explore["hiddenByQuery"], 3);
                assert_eq!(got_explore["histograms"][0]["min"], 10.0);
                assert_eq!(got_explore["histograms"][0]["max"], 10.0);
                assert_eq!(explore_counts, 1);
                assert!(s.notices_since(explore_mark).iter().any(|n| n.text.contains("leaves out the 3 feature(s)")));
            }
            Some("n > 100") => {
                assert_eq!(got_explore["rows"], 0);
                assert_eq!(got_explore["definitionQuery"], true);
                assert_eq!(got_explore["hiddenByQuery"], 4);
                assert_eq!(got_explore["histograms"][0]["min"], Value::Null);
                assert_eq!(got_explore["histograms"][0]["max"], Value::Null);
                assert_eq!(explore_counts, 0);
                assert!(s.notices_since(explore_mark).iter().any(|n| n.text.contains("leaves out the 4 feature(s)")));
            }
            Some("missing = 1") => {
                assert_eq!(got_explore, explore, "unreadable query falls back to all rows");
                assert!(s.notices_since(explore_mark).iter().any(
                    |n| n.text.contains("unreadable definition quer") && n.loss() == Some(rustgis_data::loss::LossCode::AssumedNoQuery)
                ));
            }
            _ => unreachable!(),
        }
    }
    // Ranking still includes hidden candidates, but output selection follows the map's
    // drawn-row contract, including an explicitly supplied reference hidden by the query.
    for (query, selection, excluded) in [
        (None, vec![0, 1, 2], 0),
        (Some("n >= 2"), vec![1, 2], 1),
        (Some("n = 10"), vec![2], 2),
        (Some("n > 100"), vec![], 3),
        (Some("missing = 1"), vec![0, 1, 2], 0),
    ] {
        s.map_mut().layer_mut(id).unwrap().definition_query = query.map(str::to_string);
        let mark = s.notice_mark();
        assert_eq!(s.run("data.similar", &json!({"layer": id, "row": 0, "fields": ["n"], "count": 2})).unwrap(), expected);
        assert_eq!(s.map().layer(id).unwrap().selection, selection, "{query:?}");
        let notices = s.notices_since(mark);
        let unreadable = query == Some("missing = 1");
        assert_eq!(notices.len(), 1 + usize::from(excluded > 0) + usize::from(unreadable));
        assert!(notices.iter().any(|n| n.text.starts_with("Candidate features skipped: 1")));
        if excluded > 0 {
            assert!(notices.iter().any(|n| n.text.starts_with(&format!("{excluded} of the returned matches and reference aren't drawn"))));
        }
        if unreadable {
            assert!(
                notices
                    .iter()
                    .any(|n| n.text.contains("selecting without unreadable query/filter settings (1)") && n.text.contains("missing"))
            );
        }
    }
    let l = s.map_mut().layer_mut(id).unwrap();
    l.definition_query = None;
    l.display_filters.push(rustgis_map::effects::DisplayFilter {
        name: "only ten".into(),
        min_scale: None,
        max_scale: None,
        where_: "n = 10".into(),
    });
    let mark = s.notice_mark();
    assert_eq!(s.run("data.similar", &json!({"layer": id, "row": 0, "fields": ["n"], "count": 2})).unwrap(), expected);
    assert_eq!(s.map().layer(id).unwrap().selection, vec![2]);
    assert!(s.notices_since(mark).iter().any(|n| n.text.starts_with("2 of the returned matches and reference aren't drawn")));
    let l = s.map_mut().layer_mut(id).unwrap();
    l.display_filters[0].where_ = "missing = 1".into();
    l.display_filters.push(rustgis_map::effects::DisplayFilter {
        name: "second unreadable".into(),
        min_scale: None,
        max_scale: None,
        where_: "another_missing = 1".into(),
    });
    let mark = s.notice_mark();
    assert_eq!(s.run("data.similar", &json!({"layer": id, "row": 0, "fields": ["n"], "count": 2})).unwrap(), expected);
    assert_eq!(s.map().layer(id).unwrap().selection, vec![0, 1, 2]);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 2);
    assert!(notices.iter().any(|n| n.text.starts_with("Candidate features skipped: 1")));
    assert!(
        notices.iter().any(|n| n.text.contains("selecting without unreadable query/filter settings (2)") && n.text.contains("missing"))
    );
    assert!(held.features.shares(&s.map().layer(id).unwrap().dataset.features), "readers and selection retain shared rows");
}

/// Primary Query scope ignores selection; the covering layer deliberately supplies All rows.
/// Empty primary subsets check nothing, and repeated rules count one literal fallback per layer.
#[test]
fn topology_row_contracts_and_unreadable_query_notice() {
    use rustgis_data::Geometry;
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let mut s = new_session(Project::default());
    let mut points = Dataset::new("points {layer}", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    points.push(Some(Geometry::Point(Coord::new(0.5, 0.5))), vec![V::Int(1)]);
    points.push(Some(Geometry::Point(Coord::new(3.0, 3.0))), vec![V::Int(2)]);
    points.features.set_id(0, 71);
    points.features.set_id(1, 19);
    let id = rustgis_engine::cmd::layer::add_dataset(&mut s, points);
    let cover = json!({"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,1],[0,0]]]}}]});
    s.run("layer.addDataText", &json!({"fileName":"cover.geojson","text":cover.to_string()})).unwrap();
    let cover_id = s.map().layer_by_name("cover").unwrap().id;
    s.map_mut().layer_mut(cover_id).unwrap().definition_query = Some("n > 100".into());
    s.run("topology.rules", &json!({"add":{"rule":"mustBeCoveredBy","layer":"points {layer}","by":"cover"}})).unwrap();
    s.run("topology.rules", &json!({"add":{"rule":"mustNotSelfIntersect","layer":"points {layer}"}})).unwrap();
    let held = s.map().layer(id).unwrap().dataset.clone();
    for (query, errors) in [(None, 1), (Some("n = 1"), 0), (Some("n = 2"), 1), (Some("n > 100"), 0)] {
        let l = s.map_mut().layer_mut(id).unwrap();
        l.definition_query = query.map(str::to_string);
        l.selection = vec![0];
        let mark = s.notice_mark();
        let out = s.run("topology.validate", &Value::Null).unwrap();
        assert_eq!(out["errors"], errors, "{query:?}: {out}");
        if errors == 1 {
            assert_eq!(out["first"][0]["rows"], json!([1]));
        }
        assert!(s.notices_since(mark).is_empty());
    }
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("missing = 1".into());
    let mark = s.notice_mark();
    assert_eq!(s.run("topology.validate", &Value::Null).unwrap()["errors"], 1);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.starts_with("1 layer with an unreadable definition query"));
    assert_eq!(notices[0].loss(), Some(rustgis_data::loss::LossCode::AssumedNoQuery));
    let keys = std::cell::RefCell::new(Vec::new());
    let rendered = notices[0].translated(|key, args| {
        keys.borrow_mut().push(key.to_string());
        let mut out = format!("translated:{key}");
        for (k, v) in args {
            out = out.replace(&format!("{{{k}}}"), v);
        }
        out
    });
    let rendered = rendered.unwrap();
    assert!(rendered.contains("points {layer}"));
    assert!(keys.borrow().iter().all(|key| !key.contains("points {layer}") && !key.contains("missing")));
    assert!(held.features.shares(&s.map().layer(id).unwrap().dataset.features));

    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_analysis::control::Control;
        use rustgis_engine::cmd::reads::{read_ahead, read_land};
        let read = read_ahead(&mut s, "topology.validate", &json!({})).unwrap().run(&Control::stoppable()).unwrap();
        // Same rows, different fallback state: don't land an obsolete diagnostic.
        s.map_mut().layer_mut(id).unwrap().definition_query = None;
        let mark = s.notice_mark();
        assert!(read_land(&mut s, read).unwrap_err().contains("changed while they were checked"));
        let notices = s.notices_since(mark);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].error && notices[0].text.contains("changed while they were checked"));
        assert_eq!(s.topology_errors.len(), 1);
    }
}

/// Seven unreadable primary queries produce one bounded notice on successful read-ahead landing.
#[test]
fn topology_query_details_are_bounded_and_land_with_ahead_results() {
    let mut s = new_session(Project::default());
    for i in 0..7 {
        let name = format!("query layer {i}");
        let mut ds = rustgis_data::Dataset::new(&name, rustgis_data::GeometryType::Point, vec![]);
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![]);
        let id = rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
        s.map_mut().layer_mut(id).unwrap().definition_query = Some("missing = 1".into());
        s.run("topology.rules", &json!({"add":{"rule":"mustNotSelfIntersect","layer":name}})).unwrap();
    }
    let mark = s.notice_mark();
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_engine::cmd::reads::{read_ahead, read_land};
        let read =
            read_ahead(&mut s, "topology.validate", &json!({})).unwrap().run(&rustgis_analysis::control::Control::stoppable()).unwrap();
        assert!(s.notices_since(mark).is_empty());
        read_land(&mut s, read).unwrap();
    }
    #[cfg(target_arch = "wasm32")]
    s.run("topology.validate", &Value::Null).unwrap();
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.starts_with("7 layers with unreadable definition queries"));
    assert!(notices[0].text.contains("2 more layers"));
    assert!(!notices[0].text.contains("query layer 5"));
    assert!(
        notices[0]
            .translated(|key, args| { args.iter().fold(key.to_string(), |text, (k, v)| text.replace(&format!("{{{k}}}"), v)) })
            .is_some()
    );
}

/// Prepared Similar work shares data and mutates only on current successful completion.
/// Query/reference/time/display/schema/row changes refuse a stale answer without re-running it.
#[test]
fn similar_prepared_results_require_current_inputs() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let mut ds = rustgis_data::Dataset::new(
        "values",
        rustgis_data::GeometryType::None,
        vec![rustgis_data::Field::new("n", rustgis_data::FieldType::Integer)],
    );
    for n in [0, 2, 10] {
        ds.push(None, vec![rustgis_data::Value::Int(n)]);
    }
    let mut s = new_session(Project::default());
    let id = rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    let l = s.map_mut().layer_mut(id).unwrap();
    l.selection = vec![0];
    l.definition_query = Some("n >= 2".into());
    let p = json!({"layer":id,"fields":["n"],"count":2});
    let expected = s.run("data.similar", &json!({"layer":id,"fields":["n"],"count":2,"select":false})).unwrap();
    let held = s.map().layer(id).unwrap().dataset.clone();
    let mark = s.notice_mark();
    let read = read_ahead(&mut s, "data.similar", &p).unwrap();
    assert!(read.reads());
    let control = Control::stoppable();
    let done = read.run(&control).unwrap();
    assert_eq!(s.map().layer(id).unwrap().selection, vec![0]);
    assert!(s.notices_since(mark).is_empty());
    assert!(control.progress().is_some());
    assert_eq!(read_land(&mut s, done).unwrap(), expected);
    assert_eq!(s.map().layer(id).unwrap().selection, vec![1, 2]);
    assert!(held.features.shares(&s.map().layer(id).unwrap().dataset.features));
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    let project = s.project.clone();
    for change in 0..6 {
        let mut changed = new_session(project.clone());
        let done = read_ahead(&mut changed, "data.similar", &p).unwrap().run(&Control::stoppable()).unwrap();
        let l = changed.map_mut().layer_mut(id).unwrap();
        match change {
            0 => l.definition_query = Some("n > 100".into()),
            1 => l.selection = vec![1],
            2 => drop(l.dataset.features.set_value(0, 0, rustgis_data::Value::Int(20))),
            3 => l.dataset.fields.push(rustgis_data::Field::new("extra", rustgis_data::FieldType::Text)),
            4 => l.display_filters.push(rustgis_map::effects::DisplayFilter {
                name: "hidden".into(),
                min_scale: None,
                max_scale: None,
                where_: "n > 100".into(),
            }),
            _ => {
                let mut time = rustgis_map::time::TimeBinding::new("n");
                time.window = Some((0.0, 1000.0));
                l.time = Some(time);
            }
        }
        let selection = changed.map().layer(id).unwrap().selection.clone();
        let mark = changed.notice_mark();
        assert!(read_land(&mut changed, done).unwrap_err().contains("changed while"), "change {change}");
        assert_eq!(changed.map().layer(id).unwrap().selection, selection);
        assert!(changed.notices_since(mark).iter().all(|n| n.error), "only the refusal, no success diagnostics");
    }
    let mark = s.notice_mark();
    let read = read_ahead(&mut s, "data.similar", &p).unwrap();
    assert!(read.run(&Control::cancelled_once_started()).err().is_some_and(|e| e.contains("cancelled")));
    assert_eq!(s.map().layer(id).unwrap().selection, vec![0]);
    assert!(s.notices_since(mark).is_empty());
    let retry = read_ahead(&mut s, "data.similar", &p).unwrap().run(&Control::stoppable()).unwrap();
    assert_eq!(read_land(&mut s, retry).unwrap(), expected);
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.statistics_need_read_ahead(true);
        assert!(s.run("data.similar", &p).unwrap_err().contains("background read queue"));
    }
}

/// `analysis.route` prepares off the window thread, lands one Undo step, refuses stale results
/// after data/query/map/project changes, leaves nothing behind on Cancel, and replays in scripts.
#[test]
fn route_read_ahead_lands_once_rejects_stale_and_supports_scripts() {
    use rustgis_analysis::control::Control;
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    use rustgis_geom::Coord;

    let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("cost", FieldType::Double)]);
    ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.05, 0.0), Coord::new(0.1, 0.0)]])), vec![V::Float(1.0)]);
    ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.05, 0.05), Coord::new(0.1, 0.0)]])), vec![V::Float(2.0)]);

    let mut s = new_session(Project::default());
    let id = rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    let p = json!({"layer": id, "from": [0.0, 0.0], "to": [0.1, 0.0], "costField": "cost", "snapDistance": 100.0});
    let expected = {
        let mut direct = new_session(s.project.clone());
        direct.run("analysis.route", &p).unwrap()
    };

    let layers_before = s.map().layers.len();
    let read = read_ahead(&mut s, "analysis.route", &p).unwrap();
    assert!(read.reads());
    let control = Control::stoppable();
    let done = read.run(&control).unwrap();
    assert_eq!(s.map().layers.len(), layers_before, "worker must not mutate session");
    let landed = read_land(&mut s, done).unwrap();
    assert_eq!(landed["lengthKm"], expected["lengthKm"]);
    assert_eq!(landed["cost"], expected["cost"]);
    assert_eq!(landed["segments"], expected["segments"]);
    assert_eq!(s.map().layers.len(), layers_before + 1);
    assert!(s.can_undo());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.map().layers.len(), layers_before, "one Undo step removes the route layer");

    // Stale mutations while worker ran must reject without adding any layer or Undo step.
    let base_project = s.project.clone();
    for change in 0..5 {
        let mut changed = new_session(base_project.clone());
        let before = changed.map().layers.len();
        let done = read_ahead(&mut changed, "analysis.route", &p).unwrap().run(&Control::stoppable()).unwrap();
        match change {
            0 => changed.map_mut().layer_mut(id).unwrap().definition_query = Some("cost > 1.5".into()),
            1 => drop(changed.map_mut().layer_mut(id).unwrap().dataset.features.set_value(0, 0, V::Float(5.0))),
            2 => drop(changed.map_mut().layer_mut(id).unwrap().dataset.features.set_geometry(
                0,
                Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.1, 0.0)]])),
                &mut rustgis_data::ZmDrops::default(),
            )),
            3 => {
                changed.map_mut().layers.retain(|l| l.id != id);
            }
            _ => {
                changed.project = Project::default();
            }
        }
        let err = read_land(&mut changed, done).unwrap_err();
        let expected_err = match change {
            0..=2 => "changed",
            3 => "no layer",
            _ => "project",
        };
        assert!(err.contains(expected_err), "change {change}: expected '{expected_err}', got: {err}");
        assert_eq!(
            changed.map().layers.len(),
            if change == 3 {
                before - 1
            } else if change == 4 {
                0
            } else {
                before
            }
        );
        assert!(!changed.can_undo(), "rejected stale route must leave no Undo step (change {change})");
    }

    // Invalid costField is refused at read_ahead admission rather than deferred to landing.
    let bad = json!({"layer": id, "from": [0.0, 0.0], "to": [0.1, 0.0], "costField": "no_such_field"});
    assert!(read_ahead(&mut s, "analysis.route", &bad).err().is_some_and(|e| e.contains("no field")));
    for bad in [json!(5), json!(true)] {
        let params = json!({"layer": id, "from": [0.0, 0.0], "to": [0.1, 0.0], "costField": bad});
        assert_eq!(
            read_ahead(&mut s, "analysis.route", &params).err().unwrap(),
            format!("[error.invalid-parameter] costField must be text, not {bad}")
        );
    }
    let null_cost = json!({"layer": id, "from": [0.0, 0.0], "to": [0.1, 0.0], "costField": Value::Null});
    assert!(read_ahead(&mut s, "analysis.route", &null_cost).is_ok(), "null costField");

    // Changing the project CRS invalidates a route on a WGS 84 layer (whose effective output CRS
    // changes), while leaving a route on a projected layer valid (source CRS determines output).
    {
        let mut crs_changed = new_session(base_project.clone());
        let done = read_ahead(&mut crs_changed, "analysis.route", &p).unwrap().run(&Control::stoppable()).unwrap();
        crs_changed.project.coordinate_system = Some(rustgis_data::raster::Crs::WebMercator);
        let err = read_land(&mut crs_changed, done).unwrap_err();
        assert!(err.contains("changed"), "project CRS change should reject stale WGS 84 route: {err}");
        assert!(!crs_changed.can_undo());
    }
    {
        let utm = rustgis_data::raster::Crs::from_epsg(32616).unwrap();
        let mut proj_ds = Dataset::new("utm_roads", GeometryType::Polyline, vec![]);
        proj_ds.push(Some(Geometry::Line(vec![vec![Coord::new(-90.0, 35.0), Coord::new(-89.99, 35.0)]])), vec![]);
        proj_ds.hold_as(utm, Some(utm)).unwrap();
        let mut proj_s = new_session(Project::default());
        let pid = rustgis_engine::cmd::layer::add_dataset(&mut proj_s, proj_ds);
        let pp = json!({"layer": pid, "from": [-90.0, 35.0], "to": [-89.99, 35.0], "snapDistance": 100.0});
        let done = read_ahead(&mut proj_s, "analysis.route", &pp).unwrap().run(&Control::stoppable()).unwrap();
        proj_s.project.coordinate_system = Some(rustgis_data::raster::Crs::WebMercator);
        let landed = read_land(&mut proj_s, done).unwrap();
        assert!(landed["lengthKm"].as_f64().is_some());
    }

    // Cancel leaves nothing behind and allows an immediate retry.
    let cancelled = read_ahead(&mut s, "analysis.route", &p).unwrap();
    assert!(cancelled.run(&Control::cancelled_once_started()).err().is_some_and(|e| e.contains("cancelled")));
    assert_eq!(s.map().layers.len(), layers_before);
    let retry = read_ahead(&mut s, "analysis.route", &p).unwrap().run(&Control::stoppable()).unwrap();
    assert_eq!(read_land(&mut s, retry).unwrap()["lengthKm"], expected["lengthKm"]);

    // Scripts containing analysis.route prepare on a copy and replay cleanly, including a second
    // route that consumes the first route's output layer even when an unrelated layer shifts IDs.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut script_s = new_session(base_project);
        let leg1 = json!({"layer": id, "from": [0.0, 0.0], "to": [0.1, 0.0], "costField": "cost", "snapDistance": 100.0, "name": "Leg1"});
        let leg2 = json!({"layer": "Leg1", "from": [0.0, 0.0], "to": [0.05, 0.0], "snapDistance": 100.0, "name": "Leg2"});
        let script = json!({"script": format!("analysis.route {leg1}\nanalysis.route {leg2}")});
        let ahead = read_ahead(&mut script_s, "script.run", &script).unwrap();
        assert!(ahead.reads(), "script with analysis.route should prepare on a copy");
        let done = ahead.run(&Control::stoppable()).unwrap();
        assert_eq!(script_s.map().layers.len(), layers_before);
        // An unrelated layer added while the script ran shifts Leg1's numeric layer ID at replay.
        let extra = Dataset::new("unrelated", GeometryType::Point, vec![]);
        rustgis_engine::cmd::layer::add_dataset(&mut script_s, extra);
        read_land(&mut script_s, done).unwrap();
        assert_eq!(script_s.map().layers.len(), layers_before + 3);
        assert!(script_s.map().layer_by_name("Leg1").is_some());
        assert!(script_s.map().layer_by_name("Leg2").is_some());
    }
}

/// An unusable reference is an error before selection or success notices are applied.
#[test]
fn similar_invalid_reference_is_refused_without_selecting() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as V};
    let mut ds = Dataset::new("values", GeometryType::None, vec![Field::new("n", FieldType::Double)]);
    for n in [0.0, 2.0, 10.0] {
        ds.push(None, vec![V::Float(n)]);
    }
    let mut s = new_session(Project::default());
    let id = rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    let p = json!({"layer":id,"row":0,"fields":["n"],"count":2});
    for value in [V::Null, V::Float(f64::NAN), V::Float(f64::INFINITY)] {
        let l = s.map_mut().layer_mut(id).unwrap();
        l.dataset.features.set_value(0, 0, value);
        l.selection = vec![2];
        let mark = s.notice_mark();
        assert!(s.run("data.similar", &p).unwrap_err().contains("reference row needs a finite numeric value"));
        assert_eq!(s.map().layer(id).unwrap().selection, vec![2]);
        assert!(s.notices_since(mark).iter().all(|n| n.error));
    }
    s.map_mut().layer_mut(id).unwrap().dataset.features.set_value(0, 0, V::Float(0.0));
    let mark = s.notice_mark();
    assert_eq!(s.run("data.similar", &p).unwrap()["similar"].as_array().unwrap().len(), 2);
    assert!(s.notices_since(mark).is_empty());
}

/// Incomplete candidates are counted even without output selection; clean inputs stay quiet.
#[test]
fn similar_reports_skipped_candidates() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as V};
    let mut ds = Dataset::new("values", GeometryType::None, vec![Field::new("n", FieldType::Double)]);
    for value in [V::Float(0.0), V::Float(2.0), V::Null, V::Float(f64::NAN), V::Float(f64::INFINITY)] {
        ds.push(None, vec![value]);
    }
    let mut s = new_session(Project::default());
    let id = rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    s.map_mut().layer_mut(id).unwrap().selection = vec![4];
    let p = json!({"layer":id,"row":0,"fields":["n"],"count":4,"select":false});
    let mark = s.notice_mark();
    let result = s.run("data.similar", &p).unwrap();
    assert_eq!(result["similar"].as_array().unwrap().len(), 1);
    assert_eq!(result["similar"][0]["row"], 1);
    assert_eq!(s.map().layer(id).unwrap().selection, vec![4]);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.starts_with("Candidate features skipped: 3"));
    for row in 2..5 {
        s.map_mut().layer_mut(id).unwrap().dataset.features.set_value(row, 0, V::Float((row * 2) as f64));
    }
    let mark = s.notice_mark();
    assert_eq!(s.run("data.similar", &p).unwrap()["similar"].as_array().unwrap().len(), 4);
    assert!(s.notices_since(mark).is_empty());
    assert_eq!(s.map().layer(id).unwrap().selection, vec![4]);
}

/// Query changes are checked by metadata, even if they would match identical rows; replacing
/// the map with shared source rows also invalidates its worker. No heavy check runs inline.
#[test]
fn topology_prepared_queries_require_current_map_and_metadata() {
    use rustgis_analysis::control::Control;
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let mut s = new_session(Project::default());
    let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![Cell::Int(1)]);
    let id = rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("n >= 0".into());
    s.run("topology.rules", &json!({"add":{"rule":"mustNotSelfIntersect","layer":"points"}})).unwrap();
    let p = json!({});
    let read = read_ahead(&mut s, "topology.validate", &p).unwrap().run(&Control::stoppable()).unwrap();
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("n >= -1".into());
    assert!(read_land(&mut s, read).unwrap_err().contains("changed while"));
    assert!(s.topology_errors.is_empty());
    let read = read_ahead(&mut s, "topology.validate", &p).unwrap().run(&Control::stoppable()).unwrap();
    let original = s.map().layer(id).unwrap().dataset.clone();
    let rules = s.map().editing.topology.clone();
    let mut replacement = Project::default();
    let next = replacement.map_mut().add_dataset(original);
    replacement.map_mut().layer_mut(next).unwrap().definition_query = Some("n >= -1".into());
    replacement.map_mut().editing.topology = rules;
    s.project = replacement;
    assert!(read_land(&mut s, read).is_err(), "a replacement map must not take the original map's result");
    assert!(s.topology_errors.is_empty());
    assert_eq!(s.run("topology.validate", &p).unwrap()["errors"], 0, "an immediate retry succeeds");
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.statistics_need_read_ahead(true);
        assert!(s.run("topology.validate", &p).unwrap_err().contains("background read queue"));
        let read = read_ahead(&mut s, "topology.validate", &p).unwrap().run(&Control::stoppable()).unwrap();
        assert_eq!(read_land(&mut s, read).unwrap()["errors"], 0);
        let mut empty = new_session(Project::default());
        empty.statistics_need_read_ahead(true);
        assert_eq!(empty.run("topology.validate", &p).unwrap()["errors"], 0, "no rules needs no worker");
    }
}

/// Finite sentinels can overflow the spread or mean; neither may select a misleading ranking.
#[test]
fn similar_refuses_overflowing_statistics_without_selecting() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as V};
    for values in [[1.0, 2.0, -f64::MAX], [f64::MAX; 3]] {
        let mut ds = Dataset::new("extremes", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
        for value in values {
            ds.push(None, vec![V::Float(value)]);
        }
        let mut s = new_session(Project::default());
        let id = rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
        s.map_mut().layer_mut(id).unwrap().selection = vec![2];
        let p = json!({"layer":id,"row":0,"fields":["n"],"count":2});
        let mark = s.notice_mark();
        assert!(s.run("data.similar", &p).unwrap_err().contains("mean or spread overflows"));
        assert_eq!(s.map().layer(id).unwrap().selection, vec![2]);
        assert!(!s.notices_since(mark).is_empty());
        assert!(s.notices_since(mark).iter().all(|n| n.error));
        for row in 0..3 {
            s.map_mut().layer_mut(id).unwrap().dataset.features.set_value(row, 0, V::Float((row + 1) as f64));
        }
        let mark = s.notice_mark();
        let answer = s.run("data.similar", &p).unwrap();
        let matches = answer["similar"].as_array().unwrap();
        assert_eq!(matches.len(), 2);
        assert!(matches.iter().all(|m| m["distance"].as_f64().is_some_and(|d| d.is_finite() && d > 0.0)));
        assert_eq!(s.map().layer(id).unwrap().selection, vec![0, 1, 2]);
        assert!(s.notices_since(mark).is_empty());
    }
}

/// A `file://` address isn't a local file a record is made for: the record's file is opened by
/// the path as written, so a path that passes the check is the path opened.
#[test]
fn a_file_address_is_not_a_local_file_to_publish() {
    assert!(!rustgis_engine::cmd::publish::local_file("file:///tmp/a.shp"));
    assert!(!rustgis_engine::cmd::publish::local_file("file:///C:/data/a.shp"));
    assert!(rustgis_engine::cmd::publish::local_file("/tmp/a.shp"));
}

/// A delimited file that doesn't read is named once in the error, not by its path and again by
/// its name.
#[test]
fn an_unread_delimited_file_is_named_once() {
    let dir = std::env::temp_dir().join(format!("rustgis-dat-named-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("summary.dat");
    std::fs::write(&path, b"just one column\nand another line\n").unwrap();
    let mut s = world();
    let e = s.run("layer.addData", &json!({"path": path})).unwrap_err();
    assert_eq!(e.matches("summary.dat").count(), 1, "{e}");
    assert!(e.contains("not recognised as delimited text"), "{e}");
    std::fs::remove_dir_all(&dir).ok();
}

/// Deep learning classification warns with a count when valid pixels overflow the network, and
/// emits no notice for clean input (AGENTS.md > Never silent).
#[test]
fn dl_classify_notifies_when_pixels_overflow_and_not_when_clean() {
    use rustgis_analysis::neural::{Dense, Mlp};
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_engine::cmd::deeplearning::DlModel;
    use rustgis_map::RasterLayer;

    let mut s = world();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r_overflow = Raster::new("overflow_img", 2, 1, vec![vec![1.0, 1.0e38]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let r_clean = Raster::new("clean_img", 2, 1, vec![vec![1.0, -1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "overflow_img", RasterLayer::from_path(r_overflow, "overflow_img.tif")).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "clean_img", RasterLayer::from_path(r_clean, "clean_img.tif")).unwrap();
    s.project.dl_models.push(DlModel {
        name: "m".into(),
        model: Mlp {
            bands: vec![0],
            mean: vec![0.0],
            std: vec![1.0],
            layers: vec![Dense { inp: 1, out: 2, w: vec![10.0, -10.0], b: vec![0.0, 0.0] }],
            classes: vec!["a".into(), "b".into()],
        },
        accuracy: 1.0,
        epochs: 1,
        limited: None,
    });

    let mark = s.notice_mark();
    s.run("dl.classify", &json!({"layer": "overflow_img", "model": "m", "name": "out_ov"})).unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.text.contains("1 pixel(s) overflowed")), "expected overflow notice, got {notices:?}");

    let mark = s.notice_mark();
    s.run("dl.classify", &json!({"layer": "clean_img", "model": "m", "name": "out_ok"})).unwrap();
    let clean_notices = s.notices_since(mark);
    assert!(
        !clean_notices.iter().any(|n| n.text.contains("overflowed")),
        "clean classification must not emit overflow notice: {clean_notices:?}"
    );
}

/// `analysis.simulate` warns once with a count when polygons have empty, zero-area or non-finite
/// extents, and emits no notice when all polygons are usable (AGENTS.md > Never silent).
#[test]
fn simulate_notifies_when_polygons_have_unusable_extents_and_not_when_clean() {
    use rustgis_data::{Dataset, Geometry, GeometryType};
    use rustgis_geom::Coord;

    let sq = || {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(0.0, 0.0),
            Coord::new(1.0, 0.0),
            Coord::new(1.0, 1.0),
            Coord::new(0.0, 1.0),
            Coord::new(0.0, 0.0),
        ]]])
    };

    let mut s = world();
    let mut mixed = Dataset::new("mixed_polys", GeometryType::Polygon, vec![]);
    mixed.push(Some(sq()), vec![]);
    mixed.push(Some(Geometry::Polygon(vec![])), vec![]);
    mixed.push(Some(Geometry::Polygon(vec![vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(0.0, 0.0)]]])), vec![]);
    let mixed_id = rustgis_engine::cmd::layer::add_dataset(&mut s, mixed);

    let mut clean = Dataset::new("clean_polys", GeometryType::Polygon, vec![]);
    clean.push(Some(sq()), vec![]);
    let clean_id = rustgis_engine::cmd::layer::add_dataset(&mut s, clean);

    let mark = s.notice_mark();
    let res = s.run("analysis.simulate", &json!({"layer": mixed_id, "count": 5, "name": "sim_mixed"})).unwrap();
    assert_eq!(res["points"], 5);
    let notices = s.notices_since(mark);
    assert!(
        notices.iter().any(|n| n.text.contains("2 polygon(s)") && n.text.contains("empty, zero-area or non-finite")),
        "expected notice for 2 unusable polygons, got {notices:?}"
    );

    let mark = s.notice_mark();
    let res_clean = s.run("analysis.simulate", &json!({"layer": clean_id, "count": 5, "name": "sim_clean"})).unwrap();
    assert_eq!(res_clean["points"], 5);
    let clean_notices = s.notices_since(mark);
    assert!(clean_notices.is_empty(), "clean simulate must emit no notice: {clean_notices:?}");
}

/// A session with a new polygon layer `areas` of `rows`, each with its number in the field `n`,
/// and the layer's id. A row's corners make a polygon; two make a line, one a point, and none a
/// row without geometry.
fn simulate_areas(rows: &[(&[(f64, f64)], i64)]) -> (Session, u32) {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};

    let mut ds = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
    for (corners, n) in rows {
        let corners: Vec<_> = corners.iter().map(|&(x, y)| rustgis_geom::Coord::new(x, y)).collect();
        let shape = match corners.len() {
            0 => None,
            1 => Some(Geometry::Point(corners[0])),
            2 => Some(Geometry::Line(vec![corners])),
            _ => Some(Geometry::Polygon(vec![vec![corners]])),
        };
        ds.push(shape, vec![Attr::Int(*n)]);
    }
    let mut s = world();
    let id = rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    (s, id)
}

/// Runs `analysis.simulate` on the layer [`simulate_areas`] makes of `rows`: the points made, and
/// each notice with its loss.
fn simulate_in(rows: &[(&[(f64, f64)], i64)], mut params: Value) -> (u64, Vec<(String, Option<rustgis_data::loss::LossCode>)>) {
    let (mut s, id) = simulate_areas(rows);
    params["layer"] = json!(id);
    params["name"] = json!("dots");
    let mark = s.notice_mark();
    let points = s.run("analysis.simulate", &params).unwrap()["points"].as_u64().unwrap();
    (points, s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect())
}

const SIMULATE_SQUARE: &[(f64, f64)] = &[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.0, 0.0)];
/// About a thousandth of its extent, so 200 tries a point aren't enough.
const SIMULATE_STRIP: &[(f64, f64)] = &[(0.0, 0.0), (1.0, 1.0), (1.001, 1.0), (0.001, 0.0), (0.0, 0.0)];
/// No area, so its extent can't be used.
const SIMULATE_FLAT: &[(f64, f64)] = &[(0.0, 0.0), (1.0, 0.0), (0.0, 0.0)];
const SIMULATE_NO_GEOMETRY: &[(f64, f64)] = &[];

/// `analysis.simulate` reports polygons whose random tries ran out as a loss, with the points made,
/// leaves a polygon it can't use to that polygon's own notice, and says nothing when every polygon
/// got its points.
#[test]
fn simulate_says_when_the_random_tries_run_out() {
    use rustgis_data::loss::LossCode;

    let (points, said) = simulate_in(&[(SIMULATE_STRIP, 0), (SIMULATE_SQUARE, 0), (SIMULATE_FLAT, 0)], json!({"count": 1000}));
    let made = points - 1000;
    assert!(made > 0 && made < 1000, "{made}");
    let unusable = "dots: 1 polygon(s) of areas have an empty, zero-area or non-finite extent, so no points are simulated in them";
    let short = format!(
        "dots: the random tries ran out for 1 polygon(s) of areas, with {made} of 1000 points made: polygons that fill little of their extent use them up fastest"
    );
    assert_eq!(said, [(unusable.to_string(), Some(LossCode::DroppedFeature)), (short, Some(LossCode::DroppedOverLimit))]);

    assert_eq!(simulate_in(&[(SIMULATE_SQUARE, 0)], json!({"count": 1000})), (1000, vec![]));
}

/// A `count` above the most points a polygon takes is a capped parameter, said plainly with the
/// number given; counts above it read from a field are a loss.
#[test]
fn simulate_says_when_polygons_are_held_to_the_point_limit() {
    use rustgis_data::loss::LossCode;

    for (count, asked) in [(json!(100_001), "100001"), (json!(1e20), "100000000000000000000")] {
        let text = format!("Simulation: count {asked} is above the most points a polygon takes (100000): using 100000");
        assert_eq!(simulate_in(&[(SIMULATE_SQUARE, 0)], json!({"count": count})), (100_000, vec![(text, None)]));
    }

    let polygons = [(SIMULATE_SQUARE, 100_001), (SIMULATE_STRIP, 1000), (SIMULATE_SQUARE, 5), (SIMULATE_SQUARE, 0)];
    let (points, said) = simulate_in(&polygons, json!({"field": "n"}));
    let made = points - 100_005;
    let combined = format!(
        "dots: 1 polygon(s) of areas have a count from the field above the most points a polygon takes (100000) (each gets at most 100000), and the random tries ran out for 1 polygon(s), with {made} of 1000 points made: polygons that fill little of their extent use them up fastest"
    );
    assert_eq!(said, [(combined, Some(LossCode::DroppedOverLimit))]);

    assert_eq!(simulate_in(&polygons[2..], json!({"field": "n"})), (5, vec![]));
}

/// A count from a field above the limit is said only of a polygon that gets points: a row left
/// without any for another reason is counted for that reason alone.
#[test]
fn simulate_counts_a_row_as_held_to_the_point_limit_only_when_it_gets_points() {
    use rustgis_data::loss::LossCode;

    // The one row above the limit has an extent that can't be used: said as before, and no more.
    let flat = "dots: 1 polygon(s) of areas have an empty, zero-area or non-finite extent, so no points are simulated in them";
    let said = vec![(flat.to_string(), Some(LossCode::DroppedFeature))];
    assert_eq!(simulate_in(&[(SIMULATE_FLAT, 200_000), (SIMULATE_SQUARE, 5)], json!({"field": "n"})), (5, said));

    // Of three rows above the limit, the limit holds back the one that gets points.
    let rows = [(SIMULATE_SQUARE, 200_000), (SIMULATE_FLAT, 200_000), (SIMULATE_NO_GEOMETRY, 200_000)];
    let unused = "dots: 2 feature(s) of areas can't be used (1 with an empty, zero-area or non-finite extent, 1 with no geometry, or a point or line rather than a polygon), so no points are simulated in them";
    let held =
        "dots: 1 polygon(s) of areas have a count from the field above the most points a polygon takes (100000): each gets at most 100000";
    let said = vec![(unused.to_string(), Some(LossCode::DroppedFeature)), (held.to_string(), Some(LossCode::DroppedOverLimit))];
    assert_eq!(simulate_in(&rows, json!({"field": "n"})), (100_000, said));
}

/// `analysis.simulate` counts the rows that points were asked for in and that hold no polygon: no
/// geometry, or a point or line, which a layer of polygons can hold. It says nothing of one that
/// no points were asked for in.
#[test]
fn simulate_says_when_a_row_holds_no_polygon() {
    let point: &[(f64, f64)] = &[(0.5, 0.5)];
    let line: &[(f64, f64)] = &[(0.0, 0.0), (1.0, 1.0)];
    let rows = [(SIMULATE_SQUARE, 5), (SIMULATE_NO_GEOMETRY, 3), (SIMULATE_NO_GEOMETRY, 0), (point, 2), (line, 0)];
    for (params, counted) in [(json!({"count": 5}), 4), (json!({"field": "n"}), 2)] {
        let text = format!(
            "dots: {counted} feature(s) of areas have no geometry, or a point or line rather than a polygon, so no points are simulated in them"
        );
        let said = vec![(text, Some(rustgis_data::loss::LossCode::DroppedFeature))];
        assert_eq!(simulate_in(&rows, params), (5, said));
    }

    let unasked = [(SIMULATE_SQUARE, 5), (SIMULATE_NO_GEOMETRY, 0), (point, 0), (line, 0)];
    assert_eq!(simulate_in(&unasked, json!({"field": "n"})), (5, vec![]));

    // A selected row the layer doesn't have is counted too, though a query keeps no such row.
    let (mut s, id) = simulate_areas(&[(SIMULATE_SQUARE, 5)]);
    let layer = s.map_mut().layer_mut(id).unwrap();
    (layer.selection, layer.definition_query) = (vec![0, 9], Some("n > 3".into()));
    let mark = s.notice_mark();
    assert_eq!(s.run("analysis.simulate", &json!({"layer": id, "count": 5})).unwrap()["points"], 5);
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("1 feature(s) of areas have no geometry")), "{said:?}");
}

/// `analysis.simulate` looks at Cancel once its points are made, before it counts them polygon by
/// polygon: with a count from a field, before each polygon's too. Cancelled at any look, it adds
/// no layer.
#[test]
fn simulate_looks_at_cancel_once_its_points_are_made() {
    use rustgis_analysis::control::Control;

    let squares = [(SIMULATE_SQUARE, 1_i64); 3];
    let (mut s, id) = simulate_areas(&squares);
    // How often a run looks at Cancel, having been cancelled at each of its looks in turn.
    let mut looks_of = |params: Value| {
        let layers = s.map().layers.len();
        let mut looks = 0;
        loop {
            let control = Control::cancelled_at_look(looks + 1);
            let result = rustgis_analysis::run_under("Simulation", &control, || s.run("analysis.simulate", &params));
            if control.looked() <= looks {
                assert_eq!(result.unwrap()["points"], 3);
                return looks;
            }
            looks += 1;
            assert!(looks < 64, "Simulation looks at Cancel 64 times or more");
            assert!(
                result.as_ref().is_err_and(|e| e.contains("cancelled")),
                "Simulation ran on after a Cancel at look {looks}: {result:?}"
            );
            assert_eq!(s.map().layers.len(), layers, "Simulation cancelled at look {looks} added a layer");
        }
    };
    let fixed = looks_of(json!({"layer": id, "count": 1}));
    let field = looks_of(json!({"layer": id, "field": "n"}));
    // With a fixed number, once before the points are counted; from a field, before each polygon's
    // points and once they are all made.
    assert_eq!(field, fixed + 3, "from a field, Simulation looks at Cancel before each of its 3 polygons and after them");
}

/// `analysis.simulate` makes its points off the window's thread and adds what it adds here, with
/// the same notices and one Undo step. It adds nothing once the rows, selection, query, layer,
/// project system or project it read have changed, or when cancelled, and refuses a wrong request
/// before it starts.
#[test]
fn simulate_read_ahead_adds_what_the_command_does_and_rejects_stale() {
    use rustgis_analysis::control::Control;
    use rustgis_data::Value as Attr;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};

    let rows = [(SIMULATE_SQUARE, 100_001), (SIMULATE_STRIP, 1000), (SIMULATE_FLAT, 5), (SIMULATE_NO_GEOMETRY, 1), (SIMULATE_SQUARE, 7)];
    for params in [json!({"field": "n"}), json!({"count": 1000}), json!({"count": 100_001})] {
        let landed = |ahead: bool| {
            let (mut s, id) = simulate_areas(&rows);
            // On a selection too, whose rows come from it.
            if params["count"] == 100_001 {
                s.map_mut().layer_mut(id).unwrap().selection = vec![1, 4];
            }
            let mut p = params.clone();
            p["layer"] = json!(id);
            let (mark, layers, undo) = (s.notice_mark(), s.map().layers.len(), s.undo_depth());
            let answer = if ahead {
                let read = read_ahead(&mut s, "analysis.simulate", &p).unwrap();
                assert!(read.reads(), "{params}: made on a thread of its own");
                let done = read.run(&Control::stoppable()).unwrap();
                assert_eq!(s.map().layers.len(), layers, "{params}: nothing added before it lands");
                read_land(&mut s, done).unwrap()
            } else {
                s.run("analysis.simulate", &p).unwrap()
            };
            assert_eq!((s.map().layers.len(), s.undo_depth()), (layers + 1, undo + 1), "{params}");
            let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
            assert!(!said.is_empty(), "{params}");
            let made = s.map().layer(answer["layer"].as_u64().unwrap() as u32).unwrap();
            let points: Vec<_> = made.dataset.features.iter().map(|f| (f.geometry.clone(), f.attrs.clone())).collect();
            (answer.clone(), said, made.name.clone(), points)
        };
        assert!(landed(true) == landed(false), "{params}: the points or notices differ");
    }

    let square = [(SIMULATE_SQUARE, 3), (SIMULATE_SQUARE, 4)];
    for (change, refusal) in [
        ("rows", "changed"),
        ("selection", "changed"),
        ("query", "changed"),
        ("system", "changed"),
        ("layer", "no layer"),
        ("project", "project"),
        ("cancel", "cancelled"),
    ] {
        let (mut s, id) = simulate_areas(&square);
        let p = json!({"layer": id, "field": "n"});
        let read = read_ahead(&mut s, "analysis.simulate", &p).unwrap();
        let landed = if change == "cancel" {
            read.run(&Control::cancelled_once_started()).map(|_| Value::Null)
        } else {
            let done = read.run(&Control::stoppable()).unwrap();
            match change {
                "rows" => drop(s.map_mut().layer_mut(id).unwrap().dataset.features.set_value(0, 0, Attr::Int(9))),
                "selection" => s.map_mut().layer_mut(id).unwrap().selection = vec![1],
                "query" => s.map_mut().layer_mut(id).unwrap().definition_query = Some("n > 3".into()),
                "system" => s.project.coordinate_system = Some(rustgis_data::raster::Crs::WebMercator),
                "layer" => s.map_mut().layers.retain(|l| l.id != id),
                _ => s.project = Project::default(),
            }
            let layers = s.map().layers.len();
            let landed = read_land(&mut s, done);
            assert_eq!(s.map().layers.len(), layers, "{change}");
            landed
        };
        assert!(landed.as_ref().is_err_and(|e| e.contains(refusal)), "{change}: {landed:?}");
        assert!(!s.can_undo(), "{change}: left an Undo step");
    }

    let (mut s, id) = simulate_areas(&square);
    for (params, refusal) in [
        (json!({"layer": id, "field": "none"}), "no field named 'none'"),
        (json!({"layer": id, "field": 5}), "field must be text, not 5"),
        (json!({"layer": "Cities"}), "points are simulated inside polygons"),
    ] {
        assert!(read_ahead(&mut s, "analysis.simulate", &params).err().is_some_and(|e| e.contains(refusal)), "{params}");
    }
}

/// `profile.alongLine` reports a non-finite coordinate directly instead of "the line doesn't cross
/// the raster".
#[test]
fn profile_along_line_reports_non_finite_coordinate() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_data::{Dataset, Geometry, GeometryType};
    use rustgis_geom::Coord;
    use rustgis_map::RasterLayer;

    let mut s = world();
    let gt = GeoTransform { origin_x: -10.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new("dem", 20, 20, vec![vec![50.0; 400]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "dem", RasterLayer::from_path(r, "dem.tif")).unwrap();

    let mut lines = Dataset::new("bad_lines", GeometryType::Polyline, vec![]);
    lines.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(f64::NAN, 1.0)]])), vec![]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, lines);

    let err = s.run("profile.alongLine", &json!({"layer": "dem", "lines": "bad_lines", "row": 0})).unwrap_err();
    assert_eq!(err, "a coordinate is not a number");
}

/// Every saved-item reader refuses files saved by a newer format version or requiring an unknown
/// capability before deserializing, and Jupyter notebook import refuses any `nbformat` other than
/// integer 4.
#[test]
fn saved_item_readers_refuse_future_format_requires_and_non_v4_nbformat() {
    use base64::Engine;
    let mut s = world();
    let cases: &[(&str, Value)] = &[
        ("presentation.import", json!({"name": "Deck", "pages": []})),
        ("report.open", json!({"name": "Rep", "layer": "Cities"})),
        ("notebook.open", json!({"name": "Notes", "cells": []})),
        ("bookmark.import", json!({"type": "rustgisBookmarks", "bookmarks": []})),
    ];
    for (cmd, base) in cases {
        let mut future = base.clone();
        future["format"] = json!(999);
        let err = s.run(cmd, &json!({"text": future.to_string()})).unwrap_err();
        assert!(err.contains("newer RustGIS"), "{cmd} future format: {err}");

        let mut req = base.clone();
        req["requires"] = json!(["future-feature-x"]);
        let err = s.run(cmd, &json!({"text": req.to_string()})).unwrap_err();
        assert!(err.contains("future-feature-x"), "{cmd} unknown requires: {err}");
    }

    // Deep learning package (`dl.import`) checks `model.json` inside the ZIP archive.
    let make_dlpk = |model_json: &Value| -> String {
        let buf = rustgis_data::zip::write(&[("model.json".into(), model_json.to_string().into_bytes())]).unwrap();
        base64::engine::general_purpose::STANDARD.encode(buf)
    };
    let future_dl = make_dlpk(&json!({"format": 999, "name": "M"}));
    let err = s.run("dl.import", &json!({"data": future_dl})).unwrap_err();
    assert!(err.contains("newer RustGIS"), "dl.import future format: {err}");
    let req_dl = make_dlpk(&json!({"requires": ["future-dl-op"], "name": "M"}));
    let err = s.run("dl.import", &json!({"data": req_dl})).unwrap_err();
    assert!(err.contains("future-dl-op"), "dl.import unknown requires: {err}");

    // Jupyter notebooks must declare integer `nbformat: 4`.
    for (bad, needle) in [
        (json!({"nbformat": 5, "cells": []}), "nbformat 5"),
        (json!({"nbformat": 3, "cells": []}), "nbformat 3"),
        (json!({"nbformat": "4", "cells": []}), "nbformat"),
        (json!({"nbformat": null, "cells": []}), "nbformat"),
    ] {
        let err = s.run("notebook.open", &json!({"text": bad.to_string()})).unwrap_err();
        assert!(err.contains(needle), "expected {needle} for {bad}, got: {err}");
    }
    let ok_v4 = json!({"nbformat": 4, "cells": [{"cell_type": "markdown", "source": "ok"}]});
    s.run("notebook.open", &json!({"text": ok_v4.to_string()})).unwrap();
}

/// `gp.batch` says a `folder` that isn't text, once, and still runs its `inputs`; a folder given
/// as text says nothing of the kind.
#[test]
fn gp_batch_says_a_folder_that_is_not_text() {
    let mut s = world();
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().filter(|n| n.text.contains("'folder' must be a string")).count();
    let mark = s.notice_mark();
    let r = s.run("gp.batch", &json!({"tool": "repairGeometry", "inputs": ["Cities"], "folder": 5, "params": {}})).unwrap();
    assert_eq!(r["succeeded"], 1, "{r}");
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));
    // A folder of its own, empty: given as text, it is read as a folder (and ignored beside inputs).
    let root = std::env::temp_dir().join(format!("rustgis-batch-text-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mark = s.notice_mark();
    let folder = root.display().to_string();
    s.run("gp.batch", &json!({"tool": "repairGeometry", "inputs": ["Cities"], "folder": folder, "params": {}})).unwrap();
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));
    let _ = std::fs::remove_dir_all(&root);
}

/// A folder batch counts entries that are neither files, folders nor links (a socket here) as
/// special files, not as unreadable entries; a folder of files alone says neither.
#[cfg(unix)]
#[test]
fn gp_batch_says_special_files_in_a_folder_apart_from_unreadable_entries() {
    let root = std::env::temp_dir().join(format!("rustgis-batch-special-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let point =
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
    std::fs::write(root.join("a.geojson"), point).unwrap();
    let folder = root.display().to_string();
    let run = |s: &mut Session| {
        let mark = s.notice_mark();
        s.run("gp.batch", &json!({"tool": "repairGeometry", "folder": folder, "params": {}})).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let mut s = new_session(Project::default());
    let clean = run(&mut s);
    assert!(!clean.iter().any(|n| n.contains("special file") || n.contains("unreadable")), "{clean:?}");
    let _socket = std::os::unix::net::UnixListener::bind(root.join("s.sock")).unwrap();
    let said = run(&mut s);
    assert!(said.iter().any(|n| n.contains("1 special file(s) (not regular files) skipped")), "{said:?}");
    assert!(!said.iter().any(|n| n.contains("unreadable")), "{said:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// A server that answers the footer's range (the file's last bytes) but sends the whole file for
/// any other range: a Parquet table read by range there is downloaded instead (#3539).
#[test]
fn a_parquet_table_whose_server_stops_answering_ranges_is_downloaded() {
    use rustgis_data::{Dataset, Feature, Field, FieldType, GeometryType, Value as Cell};
    use std::io::{Read, Write};
    let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("a", FieldType::Integer), Field::new("b", FieldType::Text)]);
    // Past the footer's first read, so column `a`, at the start, is asked for by its own range.
    let mut seed = 11u64;
    for i in 1..=8_000u64 {
        let b: String = (0..64)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[(seed >> 58) as usize])
            })
            .collect();
        ds.features.push_row(Feature::new(i, None, vec![Cell::Int(i as i64), Cell::Text(b)]));
    }
    let body = std::sync::Arc::new(rustgis_data::source::parquet::write(&ds).unwrap());
    assert!(body.len() > 256 << 10, "{}", body.len());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let body = body.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let read = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..read]).to_ascii_lowercase();
                let suffix = req.lines().find_map(|l| l.strip_prefix("range: bytes=-")).and_then(|n| n.trim().parse::<usize>().ok());
                let (status, part) = match suffix {
                    Some(n) => ("206 Partial Content", &body[body.len() - n.min(body.len())..]),
                    None => ("200 OK", &body[..]),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", part.len());
                let _ = s.write_all(part);
            });
        }
    });
    let mut s = new_session(Project::default());
    s.run("layer.addUrl", &json!({"url": format!("{base}/capped.parquet"), "fields": ["a"]})).unwrap();
    let t = s.project.tables.iter().find(|t| t.name == "capped").expect("a table");
    let names: Vec<&str> = t.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!((names, t.features.len()), (vec!["a"], 8_000));
}

#[test]
fn dbf_encoding_rejects_values_of_the_wrong_type() {
    let mut s = new_session(Project::default());
    for encoding in [json!(true), json!([]), json!({})] {
        let error = s.run("layer.addDataBytes", &json!({"fileName": "places.dbf", "data": "", "encoding": encoding})).unwrap_err();
        assert!(error.contains("\"encoding\" must be a string or number"), "{encoding}: {error}");
    }
}

/// A QGIS style given as text with a file's contents (`"qgisStyleText"`, as the browser gives a
/// `.qml` picked together with its file, #882 piece 15) is applied to the layers that file adds,
/// as a style beside a file is: notes naming the layer, a notice, one Undo for both. A picture it
/// names by its file isn't read (Add Data from contents reads no files): noted. A style that
/// doesn't read is said, and the layer is added as it is.
#[test]
fn a_qgis_style_given_with_a_files_contents_is_applied_to_its_layers() {
    use base64::Engine;
    let points = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[8.5,47.4]}}]}"#;
    let marker =
        r#"<layer class="SvgMarker"><Option type="Map"><Option name="name" value="/etc/hostname" type="QString"/></Option></layer>"#;
    let qml = format!(
        r#"<qgis version="3.40.0"><layerOpacity>0.4</layerOpacity><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0">{marker}{marker}</symbol></symbols></renderer-v2></qgis>"#
    );
    let code = rustgis_data::loss::LossCode::DroppedMarkerPicture;
    let transparency = |s: &Session, r: &Value| s.map().layer(r["layer"].as_u64().unwrap() as u32).map(|l| l.transparency);

    let mut s = new_session(rustgis_engine::Project::default());
    let mark = s.notice_mark();
    let r = s
        .run("layer.addDataText", &json!({"fileName": "sites.geojson", "text": points, "qgisStyleText": qml, "qgisStyleFile": "sites.qml"}))
        .unwrap();
    assert_eq!(transparency(&s, &r), Some(60.0));
    assert_eq!(r["qgisStyle"]["file"], "sites.qml", "{r}");
    let notes = serde_json::to_string(&r["qgisStyle"]["notes"]).unwrap();
    assert!(notes.contains("reads only images embedded in it"), "{notes}");
    assert_eq!(r["qgisStyle"]["notes"][0]["loss"], code.spec().id, "{r}");
    assert_eq!(r["qgisStyle"]["notes"][0]["count"], 2, "{r}");
    assert!(s.losses_given().iter().any(|(given, _)| *given == code), "{:?}", s.losses_given());
    let losses: Vec<_> = s.notices_since(mark).iter().filter(|notice| notice.loss() == Some(code)).collect();
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert!(losses[0].text.contains("count 2"), "{}", losses[0].text);
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("Applied the QGIS style beside the file (sites.qml) to sites")), "{said:?}");
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layers.iter().all(|l| l.name != "sites"), "one Undo removes the layer and its style");

    // From bytes, the file name giving the style's when it has none.
    let mut s = new_session(rustgis_engine::Project::default());
    let data = base64::engine::general_purpose::STANDARD.encode(points);
    let r = s.run("layer.addDataBytes", &json!({"fileName": "sites.geojson", "data": data, "qgisStyleText": qml})).unwrap();
    assert_eq!(transparency(&s, &r), Some(60.0));
    assert_eq!(r["qgisStyle"]["file"], "sites.qml", "{r}");
    assert_eq!(r["qgisStyle"]["notes"][0]["loss"], code.spec().id, "{r}");
    assert!(s.losses_given().iter().any(|(given, _)| *given == code), "{:?}", s.losses_given());

    // Embedded in the style, the same picture needs no file or folder and gives no picture loss.
    let svg = base64::engine::general_purpose::STANDARD
        .encode(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 4"><rect width="8" height="4" fill="#c81e1e"/></svg>"##);
    let embedded = qml.replace("/etc/hostname", &format!("base64:{svg}"));
    let mut s = new_session(rustgis_engine::Project::default());
    let r = s.run("layer.addDataText", &json!({"fileName": "sites.geojson", "text": points, "qgisStyleText": embedded})).unwrap();
    assert!(r["qgisStyle"]["notes"].as_array().is_some_and(|notes| notes.iter().all(|note| note["loss"] != code.spec().id)), "{r}");
    assert!(!s.losses_given().iter().any(|(given, _)| *given == code), "{:?}", s.losses_given());

    // One that doesn't read: the layer as it is, and that said.
    let mut s = new_session(rustgis_engine::Project::default());
    let mark = s.notice_mark();
    let r = s.run("layer.addDataText", &json!({"fileName": "sites.geojson", "text": points, "qgisStyleText": "<not-qgis/>"})).unwrap();
    assert_eq!(transparency(&s, &r), Some(0.0));
    assert!(r["qgisStyle"]["error"].as_str().is_some_and(|e| e.contains("its root element isn't qgis")), "{r}");
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("wasn't applied")));

    // A file that adds no layer (a table) has nothing to style: said.
    let mut s = new_session(rustgis_engine::Project::default());
    let mark = s.notice_mark();
    s.run("layer.addDataText", &json!({"fileName": "table.csv", "text": "a,b\n1,2\n", "qgisStyleText": qml})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("the file added no layer")), "{:?}", s.notices_since(mark));

    // Without one, nothing is said or answered about a style.
    let mut s = new_session(rustgis_engine::Project::default());
    let r = s.run("layer.addDataText", &json!({"fileName": "sites.geojson", "text": points})).unwrap();
    assert!(r.get("qgisStyle").is_none(), "{r}");
}

/// A raster style beside a raster that it doesn't fit (a band the raster hasn't) leaves the raster
/// as it was: noted, and the notice doesn't name it as styled.
#[test]
fn a_qgis_style_beside_a_raster_it_doesnt_fit_is_noted_not_applied() {
    let dir = std::env::temp_dir().join(format!("rustgis-style-beside-misfit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("grid.asc");
    std::fs::write(&file, "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\nNODATA_value -9999\n1 2\n3 4\n").unwrap();
    std::fs::write(
        dir.join("grid.qml"),
        r#"<qgis version="4.2.3" layerType="Raster"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0"><layer class="SvgMarker"><Option type="Map"><Option name="name" value="missing.svg"/></Option></layer></symbol></symbols></renderer-v2><pipe><rasterrenderer type="singlebandgray" grayBand="5"/></pipe><layerOpacity>0.2</layerOpacity></qgis>"#,
    )
    .unwrap();
    let mut s = new_session(rustgis_engine::Project::default());
    let mark = s.notice_mark();
    let r = s.run("layer.addData", &json!({"path": file.display().to_string()})).unwrap();
    let l = s.map().layers.iter().find(|l| l.raster.is_some()).unwrap();
    let layer_id = l.id;
    assert_eq!(l.transparency, 0.0, "the raster is left as it was, its opacity too");
    assert!(serde_json::to_string(&r["qgisStyle"]["notes"]).unwrap().contains("band 5 of a raster with 1"), "{r}");
    let picture_codes = [rustgis_data::loss::LossCode::DroppedMarkerPicture, rustgis_data::loss::LossCode::DroppedStylePicture];
    assert!(
        r["qgisStyle"]["notes"]
            .as_array()
            .is_some_and(|notes| notes.iter().all(|note| picture_codes.iter().all(|code| note["loss"] != code.spec().id))),
        "{r}"
    );
    assert!(s.losses_given().iter().all(|(given, _)| !picture_codes.contains(given)), "{:?}", s.losses_given());
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(!said.iter().any(|t| t.contains("Applied the QGIS style beside the file")), "{said:?}");

    // Importing a vector style onto the raster likewise applies none of its symbols. The skipped
    // note says that; the picture parsed for those symbols was not lost from the raster.
    std::fs::write(
        dir.join("vector.qml"),
        r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0"><layer class="SvgMarker"><Option type="Map"><Option name="name" value="missing.svg"/></Option></layer></symbol></symbols></renderer-v2></qgis>"#,
    )
    .unwrap();
    let imported = s.run("style.importQgis", &json!({"layer": layer_id, "path": dir.join("vector.qml").display().to_string()})).unwrap();
    assert!(
        imported["notes"].as_array().is_some_and(|notes| {
            notes.iter().any(|note| note["text"].as_str().is_some_and(|text| text.contains("feature layer's symbols")))
                && notes.iter().all(|note| picture_codes.iter().all(|code| note["loss"] != code.spec().id))
        }),
        "{imported}"
    );
    // A graphics layer keeps each graphic's own symbol, so it lost no picture either.
    s.run("graphics.add", &json!({"shape": "point", "points": [[0, 45]]})).unwrap();
    let graphics = s.map().layers.iter().find(|l| l.graphics).map(|l| l.id).unwrap();
    s.run("style.importQgis", &json!({"layer": graphics, "path": dir.join("vector.qml").display().to_string()})).unwrap();
    assert!(s.losses_given().iter().all(|(given, _)| !picture_codes.contains(given)), "{:?}", s.losses_given());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multiband_rasters_choose_an_rgb_default_when_added() {
    use base64::Engine;
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, RgbChannel, geotiff};
    use rustgis_map::raster::{RasterRenderer, Stretch};

    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.0, pixel_width: 0.01, pixel_height: -0.01 };
    let tiff = |count, color, names: &[&str], waves: &[f64], interpretations: &[RgbChannel]| {
        let pixels = (0..count).map(|b| (0..16).map(|i| (b * 100 + i) as f32).collect()).collect();
        let mut r = Raster::new("scene", 4, 4, pixels, gt, Crs::LonLat, None, color, "UInt16").unwrap();
        for (b, name) in r.bands.iter_mut().zip(names) {
            b.name = (*name).into();
        }
        for (b, nm) in r.bands.iter_mut().zip(waves) {
            b.wavelength = Some(*nm);
        }
        for (b, colour) in r.bands.iter_mut().zip(interpretations) {
            b.rgb_channel = Some(*colour);
        }
        base64::engine::general_purpose::STANDARD.encode(geotiff::write_all(&r).unwrap())
    };
    let mut s = new_session(Project::default());
    let rgb = |red, green, blue| RasterRenderer::Rgb { red, green, blue };
    for (name, data, expected, assumed) in [
        ("Named", tiff(4, ColorHint::Gray, &["NIR", " blue ", "RED", "Green"], &[], &[]), rgb(2, 3, 1), false),
        ("Wavelengths", tiff(5, ColorHint::Gray, &[], &[840.0, 470.0, 665.0, 554.0, 442.0], &[]), rgb(2, 3, 4), false),
        (
            "Interpretations",
            tiff(4, ColorHint::Gray, &["B1", "B2", "B3"], &[], &[RgbChannel::Green, RgbChannel::Blue, RgbChannel::Red]),
            rgb(2, 0, 1),
            false,
        ),
        ("UnlabelledThree", tiff(3, ColorHint::Gray, &[], &[], &[]), rgb(0, 1, 2), false),
        ("PhotometricRgb", tiff(4, ColorHint::Rgb { alpha: false }, &[], &[], &[]), rgb(0, 1, 2), false),
        ("Unlabelled", tiff(4, ColorHint::Gray, &[], &[], &[]), rgb(0, 1, 2), true),
        ("Numbered", tiff(4, ColorHint::Gray, &["B1", "B2", "B3", "B4"], &[], &[]), rgb(0, 1, 2), true),
    ] {
        let mark = s.notice_mark();
        let result = s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": data, "name": name})).unwrap();
        let style = &s.map().layer_by_name(name).unwrap().raster.as_ref().unwrap().style;
        assert_eq!(style.renderer, expected, "{name}");
        let RasterRenderer::Rgb { red, green, blue } = expected else { panic!("expected RGB for {name}") };
        assert_eq!(result["rgb"], json!([red + 1, green + 1, blue + 1]), "{name}");
        assert_eq!(style.stretch, Stretch::default(), "{name}");
        let assumed_notes: Vec<_> =
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::AssumedBandColours)).collect();
        if assumed {
            assert_eq!(assumed_notes.len(), 1, "{name}");
            assert!(assumed_notes[0].text.starts_with("1 raster layer(s)"));
            assert_eq!(assumed_notes[0].loss(), Some(LossCode::AssumedBandColours));
            assert!(!assumed_notes[0].error);
        } else {
            assert!(assumed_notes.is_empty(), "{name}: {assumed_notes:?}");
        }
    }
    let alpha = rustgis_data::raster::cog::example_with(&rustgis_data::raster::cog::Example {
        size: 64,
        tile: 16,
        bands: 4,
        alpha: true,
        ..Default::default()
    });
    let alpha = base64::engine::general_purpose::STANDARD.encode(alpha);
    let mark = s.notice_mark();
    let result = s.run("layer.addDataBytes", &json!({"fileName": "Alpha.tif", "data": alpha})).unwrap();
    assert_eq!(result["rgb"], json!([1, 3, 4]), "the fallback skips band 2 alpha");
    assert!(s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::AssumedBandColours)));
    let mark = s.notice_mark();
    let mut interpretations = Vec::new();
    for (cmd, params) in [
        (
            "raster.process",
            json!({"layer": "Interpretations", "operation": "clip", "extent": [10.0, 44.97, 10.03, 45.0], "name": "Clipped"}),
        ),
        ("raster.project", json!({"layer": "Interpretations", "crs": 4326, "name": "Projected"})),
        ("raster.process", json!({"layer": "Interpretations", "operation": "resample", "factor": 2, "name": "Resampled"})),
    ] {
        s.run(cmd, &params).unwrap();
        let layer = s.map().layer_by_name(params["name"].as_str().unwrap()).unwrap().raster.as_ref().unwrap();
        assert!(matches!(layer.style.renderer, RasterRenderer::Stretch { band: 0, .. }), "{cmd}");
        let data = layer.preview_ok("test fixture").unwrap();
        interpretations.push(data.bands.iter().map(|b| b.rgb_channel).collect::<Vec<_>>());
    }
    let expected = vec![Some(RgbChannel::Green), Some(RgbChannel::Blue), Some(RgbChannel::Red), None];
    assert_eq!(
        interpretations,
        [expected.clone(), expected.clone(), expected],
        "clip, projection and resample must preserve RGB interpretations"
    );
    let grey = |band| RasterRenderer::Stretch { band, ramp: rustgis_map::Ramp::gray(), invert: false, stops: None };
    s.run("layer.addDataBytes", &json!({"fileName": "Single.tif", "data": tiff(1, ColorHint::Gray, &[], &[], &[])})).unwrap();
    assert_eq!(s.map().layer_by_name("Single").unwrap().raster.as_ref().unwrap().style.renderer, grey(0));
    let palette = rustgis_data::raster::cog::example_with(&rustgis_data::raster::cog::Example {
        size: 64,
        tile: 16,
        classes: true,
        ..Default::default()
    });
    let palette = base64::engine::general_purpose::STANDARD.encode(palette);
    s.run("layer.addDataBytes", &json!({"fileName": "Palette.tif", "data": palette})).unwrap();
    assert_eq!(s.map().layer_by_name("Palette").unwrap().raster.as_ref().unwrap().style.renderer, RasterRenderer::colormap());
    let qml = r#"<qgis version="4.2.3" layerType="Raster"><pipe><rasterrenderer type="singlebandgray" grayBand="4"/></pipe></qgis>"#;
    let result = s
        .run(
            "layer.addDataBytes",
            &json!({
                "fileName": "Styled.tif",
                "data": tiff(4, ColorHint::Gray, &[], &[], &[]),
                "qgisStyleText": qml
            }),
        )
        .unwrap();
    assert_eq!(result.get("rgb"), Some(&Value::Null));
    let styled = &s.map().layer_by_name("Styled").unwrap().raster.as_ref().unwrap().style;
    assert!(matches!(styled.renderer, RasterRenderer::Stretch { band: 3, .. }));
    assert!(s.notices_since(mark).iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::AssumedBandColours)));
    let text = serde_json::to_string(&s.project).unwrap();
    let mut reopened = new_session(Project::default());
    reopened.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(&reopened.map().layer_by_name("Styled").unwrap().raster.as_ref().unwrap().style, styled);
    assert!(reopened.notices.iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::AssumedBandColours)));
}

#[test]
fn multiband_rasters_use_pam_colours_on_local_add() {
    use rustgis_data::raster::cog::{Example, example_with};
    use rustgis_map::raster::RasterRenderer;
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-rgb-sidecar-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("Sidecar.tif");
    std::fs::write(&path, example_with(&Example { size: 64, tile: 16, bands: 4, ..Example::default() })).unwrap();
    std::fs::write(
        dir.0.join("Sidecar.tif.aux.xml"),
        r#"<PAMDataset>
        <PAMRasterBand band="1"><Description>B1</Description><ColorInterp>Blue</ColorInterp></PAMRasterBand>
        <PAMRasterBand band="3"><Description>red</Description></PAMRasterBand>
        <PAMRasterBand band="4"><Description>Green</Description></PAMRasterBand>
    </PAMDataset>"#,
    )
    .unwrap();
    let mut s = new_session(Project::default());
    let result = s.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!(result["rgb"], json!([3, 4, 1]));
    let raster = s.map().layer_by_name("Sidecar").unwrap().raster.as_ref().unwrap();
    assert_eq!(raster.style.renderer, RasterRenderer::Rgb { red: 2, green: 3, blue: 0 });
    assert_eq!(raster.preview_ok("test fixture").unwrap().bands[0].name, "B1");
    assert!(
        s.notices.iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::AssumedBandColours) && !n.text.contains("ColorInterp"))
    );
}

#[test]
fn multiband_rasters_report_partial_three_band_mapping() {
    use base64::Engine;
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.0, pixel_width: 0.01, pixel_height: -0.01 };
    let mut raster = Raster::new("partial", 2, 2, vec![vec![12.0; 4]; 3], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    raster.bands[0].name = "Blue".into();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write_all(&raster).unwrap());
    let mut s = new_session(Project::default());
    let result = s.run("layer.addDataBytes", &json!({"fileName": "partial.tif", "data": data})).unwrap();
    assert_eq!(result["rgb"], json!([2, 3, 1]));
    assert_eq!(
        s.notices.iter().filter(|n| n.loss() == Some(LossCode::AssumedBandColours)).count(),
        1,
        "a partial three-band mapping is assumed",
    );
}

#[test]
fn classified_multiband_file_keeps_unique_values() {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    use rustgis_map::raster::RasterRenderer;
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let raster = Raster::new("classes", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]; 4], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write_all(&raster).unwrap());
    let mut s = new_session(Project::default());
    let result = s.run("layer.addDataBytes", &json!({"fileName":"classes.tif", "data":data})).unwrap();
    let layer = s.map().layer_by_name("classes").unwrap().raster.as_ref().unwrap();
    assert!(matches!(layer.style.renderer, RasterRenderer::UniqueValues { band: 0, .. }), "classified TIFF keeps its categories");
    assert!(result["rgb"].is_null());
    assert!(s.notices.iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::AssumedBandColours)));
}

#[test]
fn mosaics_keep_agreed_rgb_interpretations_and_report_differences() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, RgbChannel, geotiff};
    use rustgis_map::raster::RasterLayer;
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let mut s = new_session(Project::default());
    for (name, channel) in [("First", Some(RgbChannel::Blue)), ("Matching", Some(RgbChannel::Blue)), ("Unlabelled", None)] {
        let mut r = Raster::new(name, 2, 2, vec![vec![40.0; 4]; 3], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        r.bands[0].rgb_channel = channel;
        let bytes = geotiff::write_all(&r).unwrap();
        s.map_mut().add_raster(name, RasterLayer::from_bytes(r, format!("{name}.tif"), bytes));
    }
    for (other, expected) in [("Matching", Some(RgbChannel::Blue)), ("Unlabelled", None)] {
        s.run("imagery.workspace", &json!({"name":other, "kind":"ortho", "images":["First",other], "cellSize":1})).unwrap();
        for (command, params) in [
            ("imagery.mosaic", json!({"name":other})),
            ("raster.mosaic", json!({"inputs":["First",other], "name":format!("{other} tiles")})),
        ] {
            let mark = s.notice_mark();
            let result = s.run(command, &params).unwrap();
            let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
            let r = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
            assert_eq!(r.bands[0].rgb_channel, expected, "{command} must keep only agreed RGB interpretations");
            let losses: Vec<_> = s
                .notices_since(mark)
                .iter()
                .filter(|n| n.loss() == Some(LossCode::DroppedValue) && n.text.contains("RGB interpretation"))
                .collect();
            assert_eq!(losses.len(), usize::from(expected.is_none()), "{command}");
            if let [loss] = losses.as_slice() {
                let translated = loss
                    .translated(|key, args| {
                        if args.contains(&("count", "1")) {
                            "one RGB role omitted".into()
                        } else {
                            args.iter().fold(key.to_string(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
                        }
                    })
                    .unwrap();
                assert!(translated.ends_with("one RGB role omitted"), "{command}: {translated}");
            }
        }
    }
}
