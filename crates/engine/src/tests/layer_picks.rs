//! Several layers of one file named together by `"layers"` (#5089): one Undo step, one read, and
//! the ones that fail said while the rest are added.
use std::path::{Path, PathBuf};

use rustgis_analysis::control::Control;
use rustgis_data::loss::LossCode;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};

use super::*;
use crate::cmd::reads::{read_ahead, read_land};

/// A folder of a test's own, removed after it.
struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-{name}-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    dir
}

fn points(n: usize) -> Dataset {
    let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for i in 0..n {
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 1.0))), vec![V::Text(format!("p{i}"))]);
    }
    ds
}

/// A GeoPackage of the tables `a`, `b` and `c`, of 1, 2 and 3 points.
fn gpkg(dir: &Dir) -> String {
    let path = dir.0.join("three.gpkg");
    for (at, table) in ["a", "b", "c"].into_iter().enumerate() {
        let add = rustgis_data::io::GpkgTable { mode: rustgis_data::io::GpkgMode::AddTable, name: Some(table.into()) };
        rustgis_data::io::write_path_to(&points(at + 1), &path, rustgis_data::raster::Crs::LonLat, &add).unwrap();
    }
    path.display().to_string()
}

fn session() -> Session {
    Session::new(Project::default())
}

/// The layers, bottom first, each with its number of features.
fn layers(s: &Session) -> Vec<(String, usize)> {
    s.map().layers.iter().rev().map(|l| (l.name.clone(), l.dataset.features.len())).collect()
}

fn named(names: &[(&str, usize)]) -> Vec<(String, usize)> {
    names.iter().map(|(n, count)| (n.to_string(), *count)).collect()
}

fn losses(s: &Session, mark: u64) -> Vec<(String, Option<LossCode>)> {
    s.notices_since(mark).iter().filter(|n| n.loss().is_some()).map(|n| (n.text.clone(), n.loss())).collect()
}

/// Adds as the desktop app does: the read on a thread's part, then the command landing it.
fn add_ahead(s: &mut Session, p: &Value, control: &std::sync::Arc<Control>) -> Result<Value, String> {
    let ahead = read_ahead(s, "layer.addData", p).unwrap();
    assert!(ahead.reads(), "a read off the window's thread: {p}");
    let read = ahead.run(control)?;
    read_land(s, read)
}

#[test]
fn several_tables_of_a_geopackage_are_one_undo_step() {
    let dir = dir("picks-gpkg");
    let path = gpkg(&dir);
    let p = json!({"path": path, "layers": ["a", "c"]});
    for ahead in [false, true] {
        let mut s = session();
        let mark = s.notice_mark();
        let out = if ahead { add_ahead(&mut s, &p, &Control::stoppable()).unwrap() } else { s.run("layer.addData", &p).unwrap() };
        assert_eq!(layers(&s), named(&[("a", 1), ("c", 3)]), "ahead {ahead}");
        assert_eq!(out["layers"].as_array().map(Vec::len), Some(2), "{out}");
        assert_eq!(out["features"], 4, "{out}");
        assert_eq!(out["streamed"], false, "{out}");
        assert_eq!(out["added"][1]["layer"], "c", "{out}");
        assert_eq!(s.undo_depth(), 1);
        assert_eq!(losses(&s, mark), [], "a clean add loses nothing");
        assert!(s.notices_since(mark).iter().all(|n| !n.error), "{:?}", s.notices_since(mark));
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layers.is_empty());
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(layers(&s).len(), 2);
    }
}

#[test]
fn a_layer_that_fails_is_said_and_the_others_are_added() {
    let dir = dir("picks-fail");
    let path = gpkg(&dir);
    for ahead in [false, true] {
        let mut s = session();
        let mark = s.notice_mark();
        let p = json!({"path": path, "layers": ["a", "nope", "b", "also-nope"]});
        if ahead {
            add_ahead(&mut s, &p, &Control::stoppable()).unwrap();
        } else {
            s.run("layer.addData", &p).unwrap();
        }
        assert_eq!(layers(&s), named(&[("a", 1), ("b", 2)]));
        let said = losses(&s, mark);
        assert_eq!(said.len(), 1, "one notice for them all: {said:?}");
        assert_eq!(said[0].1, Some(LossCode::DroppedFeature));
        let text = &said[0].0;
        assert!(text.contains("2 of the 4 layers weren't added"), "{text}");
        assert!(text.contains("nope: ") && text.contains("also-nope: "), "{text}");
        assert!(text.contains("no feature, raster or attribute table 'nope'"), "with why: {text}");
        // Said once: not also as each layer's own error.
        assert!(s.notices_since(mark).iter().all(|n| !n.error), "{:?}", s.notices_since(mark));
        assert_eq!(s.undo_depth(), 1);
    }
}

#[test]
fn many_layers_that_fail_are_counted_past_the_first_few() {
    let dir = dir("picks-many-fail");
    let path = gpkg(&dir);
    let mut s = session();
    let mark = s.notice_mark();
    let mut names: Vec<String> = (0..9).map(|i| format!("gone{i}")).collect();
    names.push("a".into());
    s.run("layer.addData", &json!({"path": path, "layers": names})).unwrap();
    let said = losses(&s, mark);
    assert!(said[0].0.contains("9 of the 10 layers weren't added") && said[0].0.ends_with("and 4 more"), "{said:?}");
}

#[test]
fn when_no_layer_is_added_the_command_fails_and_leaves_nothing() {
    let dir = dir("picks-none");
    let path = gpkg(&dir);
    let mut s = session();
    let mark = s.notice_mark();
    let error = s.run("layer.addData", &json!({"path": path, "layers": ["x", "y"]})).unwrap_err();
    // Said as a notice too: the chooser drops what the command returns.
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, [error.as_str()]);
    let mark = s.notice_mark();
    assert!(add_ahead(&mut s, &json!({"path": path, "layers": ["x", "y"]}), &Control::stoppable()).is_err());
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("none of the 2 layers was added")));
    assert!(error.contains("none of the 2 layers was added") && error.contains("x: ") && error.contains("y: "), "{error}");
    assert!(s.map().layers.is_empty() && !s.can_undo());
    // One name fails as "layer" does.
    let one = s.run("layer.addData", &json!({"path": path, "layers": ["x"]})).unwrap_err();
    assert_eq!(one, s.run("layer.addData", &json!({"path": path, "layer": "x"})).unwrap_err());
}

#[test]
fn names_that_are_not_a_list_of_layers_are_refused() {
    let dir = dir("picks-hostile");
    let path = gpkg(&dir);
    let mut s = session();
    for bad in [json!("a"), json!([]), json!([""]), json!(["a", "  "]), json!(["a", 1]), json!([null]), json!({"a": 1}), json!(7)] {
        let error = s.run("layer.addData", &json!({"path": path, "layers": bad})).unwrap_err();
        assert!(error.contains("\"layers\""), "{bad}: {error}");
    }
    let both = s.run("layer.addData", &json!({"path": path, "layer": "a", "layers": ["b"]})).unwrap_err();
    assert!(both.contains("both"), "{both}");
    assert!(s.map().layers.is_empty() && !s.can_undo());
    // A blank or null "layer" is as left out, and a null "layers" too.
    s.run("layer.addData", &json!({"path": path, "layer": " ", "layers": ["a"]})).unwrap();
    s.run("layer.addData", &json!({"path": path, "layer": "b", "layers": null})).unwrap();
    assert_eq!(layers(&s), named(&[("a", 1), ("b", 2)]));
}

#[test]
fn a_name_repeated_is_added_once_and_a_name_given_to_several_is_said() {
    let dir = dir("picks-repeat");
    let path = gpkg(&dir);
    let mut s = session();
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "layers": ["a", "A", " a ", "b"], "name": "Mine", "encoding": "cp1252"})).unwrap();
    assert_eq!(layers(&s), named(&[("a", 1), ("b", 2)]));
    let count = |what: &str| s.notices_since(mark).iter().filter(|n| n.text.contains(what)).count();
    assert_eq!(count("the name 'Mine' was not used"), 1, "{:?}", s.notices_since(mark));
    assert_eq!(count("encoding was ignored"), 1, "once for the file: {:?}", s.notices_since(mark));
    // One layer takes the name.
    let mut s = session();
    s.run("layer.addData", &json!({"path": path, "layers": ["c"], "name": "Mine"})).unwrap();
    assert_eq!(layers(&s), named(&[("Mine", 3)]));
}

#[test]
fn linked_layers_named_together_are_each_linked() {
    let dir = dir("picks-linked");
    let path = gpkg(&dir);
    let mut s = session();
    let out = s.run("layer.addData", &json!({"path": path, "layers": ["a", "b"], "stream": true})).unwrap();
    assert_eq!(out["streamed"], true);
    assert!(s.map().layers.len() == 2 && s.map().layers.iter().all(|l| l.is_streamed()));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layers.is_empty());
}

#[test]
fn a_raster_table_and_a_feature_table_are_added_together() {
    let dir = dir("picks-raster");
    let path = gpkg(&dir);
    let conn = rusqlite::Connection::open(&path).unwrap();
    super::add_tiles_pyramid_table(&conn, "imagery");
    drop(conn);
    for ahead in [false, true] {
        let mut s = session();
        let p = json!({"path": path, "layers": ["imagery", "b"]});
        let mark = s.notice_mark();
        if ahead {
            add_ahead(&mut s, &p, &Control::stoppable()).unwrap();
        } else {
            s.run("layer.addData", &p).unwrap();
        }
        assert_eq!(s.map().layers.len(), 2, "{:?}", s.notices_since(mark));
        assert_eq!(s.map().layers.iter().filter(|l| l.raster.is_some()).count(), 1);
        assert_eq!(losses(&s, mark), []);
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layers.is_empty());
    }
}

/// Cancelled at any look, of the read or of the command, nothing stays and there is no Undo step.
#[test]
fn a_cancel_while_the_layers_are_added_adds_nothing() {
    let dir = dir("picks-cancel");
    let path = gpkg(&dir);
    let p = json!({"path": path, "layers": ["a", "b", "c"]});
    // Run here and now, as the command line does.
    let mut finished = false;
    for n in 1..=1000 {
        let mut s = session();
        let control = Control::cancelled_at_look(n);
        let mut ran = None;
        let _ = rustgis_analysis::run_under("Add Data", &control, || {
            ran = Some(s.run("layer.addData", &p));
            Ok(())
        });
        if !control.is_cancelled() {
            assert_eq!(s.map().layers.len(), 3);
            finished = true;
            break;
        }
        assert!(ran.is_some_and(|r| r.is_err_and(|e| e.contains("cancelled"))), "look {n}");
        assert!(s.map().layers.is_empty() && !s.can_undo(), "look {n}: {:?}", layers(&s));
    }
    assert!(finished, "never ran to the end");
    // Read ahead, as the desktop app does.
    let mut s = session();
    let read = read_ahead(&mut s, "layer.addData", &p).unwrap().run(&Control::cancelled_once_started());
    assert!(read.err().is_some_and(|e| e.contains("cancelled")));
    assert!(s.map().layers.is_empty() && !s.can_undo());
}

/// Recent records the last layer actually added, not a trailing name that failed.
#[test]
fn recent_records_the_last_layer_added() {
    let dir = dir("picks-recent");
    let path = gpkg(&dir);
    let mut s = session();
    s.run("layer.addData", &json!({"path": path, "layers": ["a", "b", "nope"]})).unwrap();
    assert_eq!(s.sources.recent.first().map(|r| (&r.address, &r.extra)), Some((&path, &json!({"layer": "b"}))));
}

/// A script's one line, and Undo of it.
#[test]
fn a_script_adds_several_layers_in_one_step() {
    let dir = dir("picks-script");
    let path = gpkg(&dir);
    let mut s = session();
    let line = format!("layer.addData {}", json!({"path": path, "layers": ["a", "b"]}));
    s.run("script.run", &json!({"script": line})).unwrap();
    assert_eq!(layers(&s).len(), 2);
    assert_eq!(s.undo_depth(), 1);
}

/// Writes `ds`'s points to the geodatabase at `gdb` as the feature class `class`, with ogr2ogr.
fn write_class(gdb: &Path, class: &str, n: usize) {
    let source = gdb.with_extension(format!("{class}.geojson"));
    rustgis_data::io::write_path(&points(n), &source).unwrap();
    let mut command = std::process::Command::new(rustgis_data::source::gdal::program("ogr2ogr").unwrap());
    command.args(["-f", "OpenFileGDB"]);
    if gdb.exists() {
        command.arg("-update");
    }
    assert!(command.arg(gdb).arg(&source).args(["-nln", class]).status().unwrap().success());
}

#[test]
fn several_classes_of_a_geodatabase_are_one_undo_step() {
    if !rustgis_data::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = dir("picks-gdb");
    let gdb = dir.0.join("Roads.gdb");
    for (at, class) in ["a", "b", "c"].into_iter().enumerate() {
        write_class(&gdb, class, at + 1);
    }
    let path = gdb.display().to_string();
    for ahead in [false, true] {
        let mut s = session();
        let p = json!({"path": path, "layers": ["a", "C", "nope"]});
        let mark = s.notice_mark();
        if ahead {
            add_ahead(&mut s, &p, &Control::stoppable()).unwrap();
        } else {
            s.run("layer.addData", &p).unwrap();
        }
        assert_eq!(layers(&s), named(&[("a", 1), ("c", 3)]), "ahead {ahead}: {:?}", s.notices_since(mark));
        let said = losses(&s, mark);
        assert!(said.len() == 1 && said[0].0.contains("1 of the 3 layers wasn't added"), "{said:?}");
        assert_eq!(s.undo_depth(), 1);
    }
}

#[test]
fn several_tables_of_a_duckdb_database_are_one_undo_step() {
    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        return;
    }
    let dir = dir("picks-duckdb");
    let path = dir.0.join("t.duckdb");
    let program = rustgis_data::source::duckdb::program().unwrap();
    let sql = "INSTALL spatial; LOAD spatial; \
        CREATE TABLE a AS SELECT ST_Point(1, 2) AS geom; \
        CREATE TABLE b AS SELECT ST_Point(3, 4) AS geom UNION ALL SELECT ST_Point(5, 6); \
        CREATE TABLE c AS SELECT ST_Point(7, 8) AS geom;";
    assert!(std::process::Command::new(program).arg(&path).args(["-c", sql]).status().unwrap().success());
    let path = path.display().to_string();
    for ahead in [false, true] {
        let mut s = session();
        let p = json!({"path": path, "layers": ["a", "b", "nope"], "crs": "EPSG:4326"});
        let mark = s.notice_mark();
        if ahead {
            add_ahead(&mut s, &p, &Control::stoppable()).unwrap();
        } else {
            s.run("layer.addData", &p).unwrap();
        }
        let mut got: Vec<(String, u64)> = s.map().layers.iter().map(|l| (l.name.clone(), l.feature_count().unwrap_or(0))).collect();
        got.sort();
        assert_eq!(got, [("a".to_string(), 1), ("b".to_string(), 2)], "ahead {ahead}: {:?}", s.notices_since(mark));
        let said = losses(&s, mark);
        assert!(said.iter().any(|(t, _)| t.contains("1 of the 3 layers wasn't added") && t.contains("nope")), "{said:?}");
        assert_eq!(s.undo_depth(), 1);
    }
}

/// Tables and views without a geometry column are counted in a notice, unless one layer is asked for.
#[test]
fn the_non_spatial_tables_of_a_duckdb_database_are_said() {
    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        return;
    }
    let dir = dir("duckdb-non-spatial");
    let program = rustgis_data::source::duckdb::program().unwrap();
    let losses_of = |name: &str, sql: &str, p: Value| {
        let path = dir.0.join(name);
        assert!(std::process::Command::new(&program).arg(&path).args(["-c", sql]).status().unwrap().success());
        let mut p = p;
        p["path"] = json!(path);
        let mut s = session();
        let mark = s.notice_mark();
        s.run("layer.addData", &p).unwrap();
        losses(&s, mark)
    };
    let spatial = "INSTALL spatial; LOAD spatial; CREATE TABLE sites AS SELECT 1 AS id, ST_Point(-90, 35) AS geom;";
    let mixed = format!(
        "{spatial} CREATE TABLE inspections AS SELECT 1 AS site_id, 'ok' AS result; CREATE VIEW latest AS SELECT * FROM inspections;"
    );
    let said = losses_of("mixed.duckdb", &mixed, json!({}));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].0.ends_with(": 2 table(s) or view(s) not added: no geometry column"), "{said:?}");
    assert_eq!(said[0].1, Some(LossCode::DroppedTable));
    assert_eq!(losses_of("spatial.duckdb", spatial, json!({})), []);
    assert_eq!(losses_of("one.duckdb", &mixed, json!({"layer": "sites"})), []);
}

#[test]
fn several_geometry_columns_of_a_geoparquet_are_one_undo_step() {
    let dir = dir("picks-parquet");
    let path = dir.0.join("buildings.parquet");
    std::fs::write(&path, crate::tests::parquet_geometry_columns::buildings(false)).unwrap();
    for ahead in [false, true] {
        let mut s = session();
        let p = json!({"path": path, "layers": ["geometry", "centroid"], "stream": false});
        if ahead {
            add_ahead(&mut s, &p, &Control::stoppable()).unwrap();
        } else {
            s.run("layer.addData", &p).unwrap();
        }
        let names: Vec<String> = layers(&s).into_iter().map(|l| l.0).collect();
        assert_eq!(names, ["buildings (geometry)", "buildings (centroid)"]);
        assert_eq!(s.undo_depth(), 1);
    }
}

/// A file read through GDAL: the layer named, and a name it hasn't, said.
#[test]
fn layers_of_a_file_gdal_reads_are_named_together() {
    if !rustgis_data::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = dir("picks-gdal");
    let source = dir.0.join("roads.geojson");
    rustgis_data::io::write_path(&points(2), &source).unwrap();
    let gmt = dir.0.join("roads.gmt");
    let status = std::process::Command::new(rustgis_data::source::gdal::program("ogr2ogr").unwrap())
        .args(["-f", "OGR_GMT"])
        .arg(&gmt)
        .arg(&source)
        .args(["-nln", "roads"])
        .status();
    assert!(status.unwrap().success());
    let mut s = session();
    let listed = s.run("info.fileLayers", &json!({"path": gmt})).unwrap();
    let name = listed["layers"][0].as_str().unwrap().to_string();
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": gmt, "layers": [name, "nope"]})).unwrap();
    assert_eq!(s.map().layers.len(), 1, "{:?}", s.notices_since(mark));
    assert!(losses(&s, mark).iter().any(|(t, _)| t.contains("1 of the 2 layers wasn't added: nope: ")), "{:?}", losses(&s, mark));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layers.is_empty());
}

/// Names that differ only in outer spaces, or in the case of a letter outside ASCII, are not merged
/// where the file tells them apart.
#[test]
fn names_the_file_tells_apart_are_each_added() {
    let dir = dir("picks-apart");
    let path = dir.0.join("cases.gpkg");
    for (at, table) in ["\u{c4}", "\u{e4}"].into_iter().enumerate() {
        let add = rustgis_data::io::GpkgTable { mode: rustgis_data::io::GpkgMode::AddTable, name: Some(table.into()) };
        rustgis_data::io::write_path_to(&points(at + 1), &path, rustgis_data::raster::Crs::LonLat, &add).unwrap();
    }
    let mut s = session();
    s.run("layer.addData", &json!({"path": path, "layers": ["\u{c4}", "\u{e4}"]})).unwrap();
    assert_eq!(layers(&s), named(&[("\u{c4}", 1), ("\u{e4}", 2)]));

    // A GeoParquet's columns are taken exactly: "centroid " isn't "centroid", and is said.
    let parquet = dir.0.join("buildings.parquet");
    std::fs::write(&parquet, crate::tests::parquet_geometry_columns::buildings(false)).unwrap();
    let mut s = session();
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": parquet, "layers": ["centroid", "centroid "], "stream": false})).unwrap();
    assert!(losses(&s, mark).iter().any(|(t, _)| t.contains("1 of the 2 layers wasn't added: centroid ")), "{:?}", losses(&s, mark));
}

#[test]
fn layers_of_a_parquet_table_and_too_long_a_list_are_refused() {
    let dir = dir("picks-table");
    let path = dir.0.join("table.parquet");
    let mut table = Dataset::new("table", GeometryType::None, vec![Field::new("name", FieldType::Text)]);
    table.push(None, vec![V::Text("a".into())]);
    rustgis_data::io::write_path(&table, &path).unwrap();
    let mut s = session();
    let p = json!({"path": path, "layers": ["x", "y"]});
    let error = s.run("layer.addData", &p).unwrap_err();
    assert!(error.contains("has no layers to name"), "{error}");
    assert!(add_ahead(&mut s, &p, &Control::stoppable()).is_err());
    assert!(s.project.tables.is_empty() && !s.can_undo());

    let names: Vec<String> = (0..10_001).map(|i| format!("t{i}")).collect();
    let error = s.run("layer.addData", &json!({"path": gpkg(&dir), "layers": names})).unwrap_err();
    assert!(error.contains("more than 10000"), "{error}");
}

#[test]
fn a_parameter_ignored_for_every_layer_is_said_once() {
    let dir = dir("picks-once");
    let path = gpkg(&dir);
    let mut s = session();
    let said = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("scaled was ignored")).count();
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "layers": ["a", "b", "c"], "scaled": true})).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));
    // The next command says it again.
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "layers": ["a", "b"], "scaled": true})).unwrap();
    assert_eq!(said(&s, mark), 1);
}
