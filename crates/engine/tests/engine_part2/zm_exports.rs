//! Exports, copies and saves count the features whose heights (Z) or measures (M) are left out (#726).

use super::common::new_session;
use rustgis_data::loss::LossCode;
use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm, ZmDrops};
use serde_json::{Value, json};
use std::borrow::Cow;

use rustgis_engine::{Project, Session};

/// The project fixture: a borehole with heights and measures, a line in x and y, and a line with
/// heights alone.
fn session() -> Session {
    new_session(Project::from_json(include_str!("../../../../schema/fixtures/feature_heights.rgis")).unwrap())
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("rustgis-zm-exports-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The `dropped.zm` notices of running `id`, and its answer.
fn run(s: &mut Session, id: &str, p: &Value) -> (Value, Vec<String>) {
    let mark = s.notice_mark();
    let answer = s.run(id, p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
    let said = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedZm)).map(|n| n.text.clone()).collect();
    (answer, said)
}

const HEIGHTS: &str = "1 feature(s) of Boreholes have M values (measures), which are left out: it holds x, y and heights only";

#[test]
fn an_export_keeps_heights_in_geojson_and_counts_what_a_format_leaves_out() {
    let dir = dir("files");
    let mut s = session();
    s.active_layer = Some(s.map().layers[0].id);
    for ext in ["geojson", "json", "gpkg", "shp", "fgb", "parquet", "kml", "kmz", "gpx"] {
        let path = dir.join(format!("out.{ext}")).to_string_lossy().into_owned();
        let (_, said) = run(&mut s, "share.exportLayer", &json!({"path": path}));
        if matches!(ext, "gpkg" | "fgb" | "shp") {
            assert!(said.is_empty(), "{said:?}");
            continue;
        }
        assert_eq!(said, [format!("{path}: {HEIGHTS}")], "{ext}");
        // The same through the text conversion, to a file and as text.
        if matches!(ext, "geojson" | "kml" | "gpx") {
            let path = dir.join(format!("converted.{ext}")).to_string_lossy().into_owned();
            let (_, said) = run(&mut s, "data.convert", &json!({"format": ext, "path": path}));
            let written = std::fs::read_to_string(&path).unwrap();
            match ext {
                "kml" => assert!(written.contains("175,-41,0 175,-41,-12.5 175,-41,-40"), "{written}"),
                "gpx" => assert!(written.contains("<ele>-12.5</ele>"), "{written}"),
                _ => {}
            }
            assert_eq!(said, [format!("{path}: {HEIGHTS}")], "{ext}");
            let (_, said) = run(&mut s, "data.convert", &json!({"format": ext}));
            assert_eq!(said, [format!("Boreholes: {HEIGHTS}")], "{ext}");
        }
    }
    // With a definition query the features are written a chunk at a time, those it keeps counted.
    // It leaves out the line with heights alone, which isn't counted.
    s.map_mut().layers[0].definition_query = Some("name <> 'heights only'".into());
    for ext in ["geojson", "gpkg", "fgb", "parquet", "kml", "kmz", "gpx"] {
        let path = dir.join(format!("queried.{ext}")).to_string_lossy().into_owned();
        let (_, said) = run(&mut s, "share.exportLayer", &json!({"path": path}));
        let expected = match ext {
            "gpkg" | "fgb" => Vec::new(),
            _ => vec![format!("{path}: {HEIGHTS}")],
        };
        assert_eq!(said, expected, "{ext} with a query");
    }
    // GeoParquet 2.0 has a place for measures too, with the query and without it.
    for query in [Some("name <> 'none'".to_string()), None] {
        s.map_mut().layers[0].definition_query = query;
        let path = dir.join("out2.parquet").to_string_lossy().into_owned();
        let (_, said) = run(&mut s, "share.exportLayer", &json!({"path": path, "geoparquet": "2.0"}));
        assert!(said.is_empty(), "{said:?}");
        let (read, _) = rustgis_data::io::read_path(std::path::Path::new(&path)).unwrap();
        let both = read.features.rows().filter_map(|row| row.zm()).filter(|zm| zm.z().is_some() && zm.m().is_some()).count();
        assert_eq!(both, 1);
    }
    for name in ["out.geojson", "out.json", "converted.geojson", "queried.geojson"] {
        let written: Value = serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap();
        let at = |row: usize| written["features"][row]["geometry"]["coordinates"].clone();
        assert_eq!(at(0), json!([[175.0, -41.0, 0.0], [175.0, -41.0, -12.5], [175.0, -41.0, -40.0]]), "{name}");
        assert_eq!(at(1), json!([[175.0, -41.0], [175.1, -41.0]]), "{name}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Copied, the features keep both on the clipboard; their text has the heights, and says it has
/// no measures. Without the borehole selected nothing is left out.
#[test]
fn copied_text_has_the_heights_and_says_the_measures_it_leaves_out() {
    let mut s = session();
    let copy = |s: &mut Session, rows: Vec<usize>| {
        s.map_mut().layers[0].selection = rows;
        run(s, "edit.copy", &json!({}))
    };
    let (answer, said) = copy(&mut s, vec![0, 1]);
    assert_eq!(said, [format!("Copied text: {HEIGHTS}")]);
    let text: Value = serde_json::from_str(answer["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["features"][0]["geometry"]["coordinates"][1], json!([175.0, -41.0, -12.5]));
    assert!(copy(&mut s, vec![1, 2]).1.is_empty());
}

/// A row of a GeoPackage table in x and y given heights: the edit is one to save although its
/// places are as they were, the save says the table doesn't hold them, writes no row, and leaves
/// nothing to save, and the layer keeps them. A row in x and y saves with nothing said.
#[test]
fn saving_edits_to_a_table_in_x_and_y_counts_the_heights_it_leaves_out() {
    let dir = dir("save");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    for i in 0..2 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 1.0))), vec![rustgis_data::Value::Text("a".into())]);
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    let p = json!({"layer": "T"});

    s.run("edit.setValue", &json!({"layer": "T", "row": 1, "field": "name", "value": "b"})).unwrap();
    let (saved, said) = run(&mut s, "gpkg.saveEdits", &p);
    assert_eq!((saved["updated"].as_u64(), said.as_slice()), (Some(1), &[][..]));

    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    let raised = Shape::with_zm(features.geometry(0).unwrap().into_owned(), Zm::new(Some(vec![12.0]), None).unwrap()).unwrap();
    features.set_shape(0, Some(raised), &mut ZmDrops::default());
    assert_eq!(s.run("gpkg.pendingEdits", &p).unwrap()["updates"], 1);
    let (saved, said) = run(&mut s, "gpkg.saveEdits", &p);
    // The table's row is as it was: only the height differed, and that isn't written.
    assert_eq!((&saved["updated"], &saved["unchanged"]), (&json!(0), &json!(1)));
    assert_eq!(
        said,
        [
            "T: t: 1 feature(s) had Z or M values (heights or measures), which weren't saved and stay in the project's layer: the table holds x and y only"
        ]
    );
    assert_eq!(s.run("gpkg.pendingEdits", &p).unwrap()["updates"], 0);
    let height = |s: &Session| s.map().layer(id).unwrap().dataset.features.zm(0).as_deref().and_then(Zm::z).map(<[f64]>::to_vec);
    assert_eq!(height(&s), Some(vec![12.0]));
    // Saved with another value of its row, which is written and read back.
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "c"})).unwrap();
    let (saved, _) = run(&mut s, "gpkg.saveEdits", &p);
    assert_eq!((&saved["updated"], height(&s)), (&json!(1), Some(vec![12.0])));
    assert_eq!(s.run("gpkg.pendingEdits", &p).unwrap()["updates"], 0);
    // A height given as missing at its only vertex is none, so none is said left out.
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    let missing = Shape::with_zm(features.geometry(1).unwrap().into_owned(), Zm::new(Some(vec![f64::NAN]), None).unwrap()).unwrap();
    features.set_shape(1, Some(missing), &mut ZmDrops::default());
    s.run("edit.setValue", &json!({"layer": "T", "row": 1, "field": "name", "value": "d"})).unwrap();
    let (saved, said) = run(&mut s, "gpkg.saveEdits", &p);
    assert_eq!((saved["updated"].as_u64(), said.as_slice()), (Some(1), &[][..]));
    let _ = std::fs::remove_dir_all(dir);
}

/// A geodata service holds the project's standalone tables, so it says the measures it leaves out
/// of theirs, once with its layers'.
#[test]
fn a_geodata_service_counts_the_measures_of_its_tables() {
    let dir = dir("service");
    let mut s = session();
    let dataset = s.map().layers[0].dataset.clone();
    let share = |s: &mut Session, name: &str| {
        let path = dir.join(name).to_string_lossy().into_owned();
        let (_, said) = run(s, "share.geodataService", &json!({"path": path}));
        (path, said)
    };
    let (path, said) = share(&mut s, "layer.zip");
    assert_eq!(said, [format!("{path}: {HEIGHTS}")]);
    let mut table = dataset;
    table.name = "Shafts".into();
    s.project.tables.push(rustgis_engine::project::Table::new(9001, table));
    let (path, said) = share(&mut s, "table.zip");
    let expected =
        "2 feature(s) of 2 layers (Boreholes, Shafts) have M values (measures), which are left out: it holds x, y and heights only";
    assert_eq!(said, [format!("{path}: {expected}")]);
    let _ = std::fs::remove_dir_all(dir);
}

/// A trigger in the table that turns a saved line round: its heights are not put on the wrong
/// vertices, nor said to have stayed in the layer, but said lost; another line's stay.
#[test]
fn heights_are_never_put_on_vertices_a_trigger_changed() {
    let dir = dir("trigger");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Polyline, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    let line = |x: f64, back: bool| {
        let mut part = vec![Coord::new(x, 1.0), Coord::new(x + 1.0, 2.0)];
        if back {
            part.reverse();
        }
        Geometry::Line(vec![part])
    };
    for (x, back) in [(0.0, false), (5.0, false), (0.0, true)] {
        ds.push(Some(line(x, back)), vec![rustgis_data::Value::Text("a".into())]);
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let geom: String = conn.query_row("SELECT column_name FROM gpkg_geometry_columns WHERE table_name = 't'", [], |r| r.get(0)).unwrap();
    let key: String = conn.query_row("SELECT name FROM pragma_table_info('t') WHERE pk = 1", [], |r| r.get(0)).unwrap();
    conn.execute_batch(&format!(
        r#"CREATE TRIGGER turn AFTER UPDATE OF name ON t WHEN NEW.name = 'turn' BEGIN
            UPDATE t SET "{geom}" = (SELECT "{geom}" FROM t WHERE "{key}" = 3) WHERE "{key}" = NEW."{key}";
        END;"#
    ))
    .unwrap();
    drop(conn);
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    for row in 0..2 {
        let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
        let raised = Shape::with_zm(features.geometry(row).unwrap().into_owned(), Zm::new(Some(vec![10.0, 20.0]), None).unwrap()).unwrap();
        features.set_shape(row, Some(raised), &mut ZmDrops::default());
    }
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "turn"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "T", "row": 1, "field": "name", "value": "b"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("1 feature(s) had Z or M values") && said[0].contains("stay in the project's layer"), "{said:?}");
    assert!(said[1].contains("lost Z or M values"), "{said:?}");
    let features = &s.map().layer(id).unwrap().dataset.features;
    assert_eq!(features.geometry(0).as_deref(), Some(&line(0.0, true)));
    assert!(features.zm(0).is_none());
    assert_eq!(features.zm(1).as_deref().and_then(Zm::z), Some(&[10.0, 20.0][..]));
    let _ = std::fs::remove_dir_all(dir);
}

/// A trigger that removes a row the save didn't touch: its heights leave the layer with it,
/// and the save says so once, rather than the row vanishing without a word (#5788). Removing a
/// row without heights says nothing.
#[test]
fn a_trigger_removing_a_row_says_the_heights_it_takes_with_it() {
    let dir = dir("trigger-remove");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    for i in 0..4 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 1.0))), vec![rustgis_data::Value::Text("a".into())]);
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let key: String = conn.query_row("SELECT name FROM pragma_table_info('t') WHERE pk = 1", [], |r| r.get(0)).unwrap();
    conn.execute_batch(&format!(
        r#"CREATE TRIGGER drop_second AFTER UPDATE OF name ON t WHEN NEW.name = 'drop' BEGIN
            DELETE FROM t WHERE "{key}" = 2;
        END;
        CREATE TRIGGER drop_fourth AFTER UPDATE OF name ON t WHEN NEW.name = 'drop-plain' BEGIN
            DELETE FROM t WHERE "{key}" = 4;
        END;"#
    ))
    .unwrap();
    drop(conn);
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    // Save row 1's height first so row 1 (id 2) is an untouched resident row on the later save.
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    let raised = Shape::with_zm(features.geometry(1).unwrap().into_owned(), Zm::new(Some(vec![12.0]), None).unwrap()).unwrap();
    features.set_shape(1, Some(raised), &mut ZmDrops::default());
    let _ = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(s.run("gpkg.pendingEdits", &json!({"layer": "T"})).unwrap()["updates"], 0);
    // Clean case: trigger removes row 3 (id 4) which has no heights.
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "drop-plain"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert!(said.is_empty(), "removing a row without heights reports no loss: {said:?}");
    // Lossy case: trigger removes untouched row 1 (id 2) which carries a height.
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "drop"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("1 were removed from the table"), "{said:?}");
    let features = &s.map().layer(id).unwrap().dataset.features;
    assert_eq!(features.len(), 2, "the trigger's row is gone from the layer");
    assert!(features.zm(1).is_none(), "the row after the removed one keeps no height it never had");
    let _ = std::fs::remove_dir_all(dir);
}

/// A trigger that replaces another row under the same key at the same place (via INSERT OR REPLACE
/// or a key-changing UPDATE OR REPLACE): the new row receives none of the old row's heights, and
/// the save reports the loss once (#5788).
#[test]
fn a_trigger_replacing_a_row_under_the_same_key_drops_its_heights() {
    let dir = dir("trigger-replace");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    for x in [0.0, 1.0, 2.0, 2.0, 3.0] {
        ds.push(Some(Geometry::Point(Coord::new(x, 1.0))), vec![rustgis_data::Value::Text("a".into())]);
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let key: String = conn.query_row("SELECT name FROM pragma_table_info('t') WHERE pk = 1", [], |r| r.get(0)).unwrap();
    let geom_col: String =
        conn.query_row("SELECT column_name FROM gpkg_geometry_columns WHERE table_name = 't'", [], |r| r.get(0)).unwrap();
    conn.execute_batch(&format!(
        r#"CREATE TRIGGER replace_second AFTER UPDATE OF name ON t WHEN NEW.name = 'replace' BEGIN
            INSERT OR REPLACE INTO t ("{key}", "{geom_col}", name)
            SELECT "{key}", "{geom_col}", 'rebuilt' FROM t WHERE "{key}" = 2;
        END;
        CREATE TRIGGER replace_third_by_update AFTER UPDATE OF name ON t WHEN NEW.name = 'rekey' BEGIN
            UPDATE OR REPLACE t SET "{key}" = 3, name = 'moved' WHERE "{key}" = 4;
        END;
        CREATE TRIGGER replace_fifth_plain AFTER UPDATE OF name ON t WHEN NEW.name = 'replace-plain' BEGIN
            INSERT OR REPLACE INTO t ("{key}", "{geom_col}", name)
            SELECT "{key}", "{geom_col}", 'rebuilt' FROM t WHERE "{key}" = 5;
        END;"#
    ))
    .unwrap();
    drop(conn);
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    // Rows 1 (id 2) and 2 (id 3) carry heights; save them first so they are untouched residents.
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    for r in [1usize, 2usize] {
        let raised = Shape::with_zm(features.geometry(r).unwrap().into_owned(), Zm::new(Some(vec![15.0]), None).unwrap()).unwrap();
        features.set_shape(r, Some(raised), &mut ZmDrops::default());
    }
    let _ = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    // Clean case: replacing row 4 (id 5) which has no heights says nothing.
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "replace-plain"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert!(said.is_empty(), "replacing a row without heights reports no loss: {said:?}");
    // INSERT OR REPLACE on untouched resident row 1 (id 2).
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "replace"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("1 were replaced with a new row"), "{said:?}");
    assert!(
        s.map().layer(id).unwrap().dataset.features.zm(1).is_none(),
        "a row replaced via INSERT OR REPLACE keeps none of the old row's height"
    );
    // Key-changing UPDATE OR REPLACE evicting resident row 2 (id 3) with row 3 (id 4) at the same X/Y.
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "rekey"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("1 were replaced with a new row"), "{said:?}");
    let features = &s.map().layer(id).unwrap().dataset.features;
    assert_eq!(features.len(), 4);
    assert!(features.zm(2).is_none(), "a row replaced via key-changing UPDATE OR REPLACE keeps none of the evicted row's height");
    // Submitted update row replaced under the same key is reported once, not also as stayed.
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    let raised = Shape::with_zm(features.geometry(1).unwrap().into_owned(), Zm::new(Some(vec![20.0]), None).unwrap()).unwrap();
    features.set_shape(1, Some(raised), &mut ZmDrops::default());
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "replace"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(said.len(), 1, "submitted replaced row must not be double-counted: {said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("1 were replaced with a new row"), "{said:?}");
    assert!(s.map().layer(id).unwrap().dataset.features.zm(1).is_none());
    let _ = std::fs::remove_dir_all(dir);
}

/// A trigger's replacement of a row whose heights the table holds, and its removal of another, lose
/// none the project had alone: the new row has the heights the trigger gave it, and nothing is said.
#[test]
fn a_trigger_on_a_table_with_heights_loses_none() {
    let dir = dir("trigger-heights");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    for i in 0..3 {
        let point = Geometry::Point(Coord::new(f64::from(i), 1.0));
        ds.push(Some(point.clone()), vec![rustgis_data::Value::Text("a".into())]);
        let raised = Shape::with_zm(point, Zm::new(Some(vec![f64::from(i) * 5.0]), None).unwrap()).unwrap();
        ds.features.set_shape(i as usize, Some(raised), &mut ZmDrops::default());
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let key: String = conn.query_row("SELECT name FROM pragma_table_info('t') WHERE pk = 1", [], |r| r.get(0)).unwrap();
    let geom: String = conn.query_row("SELECT column_name FROM gpkg_geometry_columns WHERE table_name = 't'", [], |r| r.get(0)).unwrap();
    conn.execute_batch(&format!(
        r#"CREATE TRIGGER both AFTER UPDATE OF name ON t WHEN NEW.name = 'go' BEGIN
            INSERT OR REPLACE INTO t ("{key}", "{geom}", name) SELECT "{key}", "{geom}", 'rebuilt' FROM t WHERE "{key}" = 2;
            DELETE FROM t WHERE "{key}" = 3;
        END;"#
    ))
    .unwrap();
    drop(conn);
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "go"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert!(said.is_empty(), "{said:?}");
    let features = &s.map().layer(id).unwrap().dataset.features;
    let heights: Vec<_> = features.rows().map(|r| r.zm().as_deref().and_then(Zm::z).map(<[f64]>::to_vec)).collect();
    assert_eq!(heights, [Some(vec![0.0]), Some(vec![5.0])]);
    let _ = std::fs::remove_dir_all(dir);
}

/// A trigger that takes the height of one vertex of a saved line is said, though it gives another
/// vertex one, so that the line has as many as before.
#[test]
fn a_trigger_stripping_one_vertex_of_its_height_is_said() {
    let dir = dir("trigger-strip-one");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Polyline, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    let line = Geometry::Line(vec![vec![Coord::new(1.0, 1.0), Coord::new(2.0, 2.0), Coord::new(3.0, 3.0)]]);
    let tall = |z: [f64; 3]| Some(Shape::with_zm(line.clone(), Zm::new(Some(z.to_vec()), None).unwrap()).unwrap());
    ds.push(None, vec![rustgis_data::Value::Text("a".into())]);
    ds.features.set_shape(0, tall([5.0, 6.0, f64::NAN]), &mut ZmDrops::default());
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let geom: String = conn.query_row("SELECT column_name FROM gpkg_geometry_columns WHERE table_name = 't'", [], |r| r.get(0)).unwrap();
    let mut thinned = b"GP\0\x01".to_vec();
    thinned.extend(4326i32.to_le_bytes());
    thinned.push(1);
    thinned.extend(1002u32.to_le_bytes());
    thinned.extend(3u32.to_le_bytes());
    [1.0, 1.0, 9.0, 2.0, 2.0, f64::NAN, 3.0, 3.0, 4.0].iter().for_each(|v| thinned.extend(v.to_le_bytes()));
    conn.execute_batch(&format!(
        r#"CREATE TABLE aside (thinned BLOB);
        CREATE TRIGGER thin AFTER UPDATE OF "{geom}" ON t WHEN (SELECT count(*) FROM aside) = 1 BEGIN
            UPDATE t SET "{geom}" = (SELECT thinned FROM aside);
        END;"#
    ))
    .unwrap();
    conn.execute("INSERT INTO aside VALUES (?1)", [&thinned]).unwrap();
    drop(conn);
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    s.map_mut().layer_mut(id).unwrap().dataset.features.set_shape(0, tall([9.0, 6.0, f64::NAN]), &mut ZmDrops::default());
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("1 had their geometry changed"), "{said:?}");
    let z = s.map().layer(id).unwrap().dataset.features.zm(0).as_deref().and_then(Zm::z).map(<[f64]>::to_vec).unwrap();
    assert!(z[0] == 9.0 && z[1].is_nan() && z[2] == 4.0, "{z:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// A row whose height the table is declared without, saved while a trigger gives the table's row a
/// height of its own, in place or in a row that replaces it, or takes the row's place without any:
/// the layer has the row as the table does, and says once that its own height is lost, not that it
/// stays. So with a row the save adds.
#[test]
fn a_trigger_with_heights_of_its_own_for_a_saved_row_is_said_once() {
    let point = Geometry::Point(Coord::new(1.0, 1.0));
    let blob = |z: Option<f64>| {
        let mut b = b"GP\0\x01".to_vec();
        b.extend(4326i32.to_le_bytes());
        b.push(1);
        b.extend(if z.is_some() { 1001u32 } else { 1 }.to_le_bytes());
        [1.0, 1.0].into_iter().chain(z).for_each(|v| b.extend(v.to_le_bytes()));
        b
    };
    let replace = r#"INSERT OR REPLACE INTO t ("{key}", "{geom}", name) SELECT NEW."{key}", blob, 'rebuilt' FROM aside"#;
    let update = r#"UPDATE t SET "{geom}" = (SELECT blob FROM aside) WHERE "{key}" = NEW."{key}""#;
    for (event, does, stored, said_as) in [
        ("UPDATE OF name", replace, Some(3.0), "1 were replaced with a new row"),
        ("UPDATE OF name", update, Some(3.0), "1 had their geometry changed"),
        ("INSERT", replace, None, "1 were replaced with a new row"),
        ("INSERT", update, Some(3.0), "1 had their geometry changed"),
    ] {
        let dir = dir("trigger-own-heights");
        let path = dir.join("t.gpkg");
        let mut ds = Dataset::new("t", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
        ds.push(Some(point.clone()), vec![rustgis_data::Value::Text("a".into())]);
        rustgis_data::io::write_path(&ds, &path).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let key: String = conn.query_row("SELECT name FROM pragma_table_info('t') WHERE pk = 1", [], |r| r.get(0)).unwrap();
        let geom: String =
            conn.query_row("SELECT column_name FROM gpkg_geometry_columns WHERE table_name = 't'", [], |r| r.get(0)).unwrap();
        let does = does.replace("{key}", &key).replace("{geom}", &geom);
        conn.execute_batch(&format!(
            "CREATE TABLE aside (blob BLOB); CREATE TRIGGER own AFTER {event} ON t WHEN NEW.name = 'go' BEGIN {does}; END;"
        ))
        .unwrap();
        conn.execute("INSERT INTO aside VALUES (?1)", [&blob(stored)]).unwrap();
        drop(conn);
        let mut s = new_session(Project::default());
        let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
        s.map_mut().editing.settings.enabled = true;
        let row = usize::from(event == "INSERT");
        if row == 1 {
            s.run("edit.addFeature", &json!({"layer": "T", "geometry": {"type": "Point", "coordinates": [1.0, 1.0]}})).unwrap();
        }
        let raised = Shape::with_zm(point.clone(), Zm::new(Some(vec![9.0]), None).unwrap()).unwrap();
        s.map_mut().layer_mut(id).unwrap().dataset.features.set_shape(row, Some(raised), &mut ZmDrops::default());
        s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": "name", "value": "go"})).unwrap();
        let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
        assert_eq!(said.len(), 1, "{event} {does}: {said:?}");
        assert!(said[0].contains("lost Z or M values") && said[0].contains(said_as), "{event} {does}: {said:?}");
        let z = s.map().layer(id).unwrap().dataset.features.zm(row).as_deref().and_then(Zm::z).map(<[f64]>::to_vec);
        assert_eq!(z, stored.map(|z| vec![z]), "{event} {does}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A trigger that gives a row in x and y an infinite height: read back as missing, and said, once.
#[test]
fn a_trigger_writing_an_infinite_height_is_said() {
    let dir = dir("trigger-infinite");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![rustgis_data::Value::Text("a".into())]);
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let geom: String = conn.query_row("SELECT column_name FROM gpkg_geometry_columns WHERE table_name = 't'", [], |r| r.get(0)).unwrap();
    let mut infinite = b"GP\0\x01".to_vec();
    infinite.extend(4326i32.to_le_bytes());
    infinite.push(1);
    infinite.extend(1001u32.to_le_bytes());
    [1.0, 1.0, f64::INFINITY].iter().for_each(|v| infinite.extend(v.to_le_bytes()));
    conn.execute_batch(&format!(
        r#"CREATE TABLE aside (blob BLOB); CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.name = 'go' BEGIN
            UPDATE t SET "{geom}" = (SELECT blob FROM aside); END;"#
    ))
    .unwrap();
    conn.execute("INSERT INTO aside VALUES (?1)", [&infinite]).unwrap();
    drop(conn);
    let mut s = new_session(Project::default());
    s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap();
    s.map_mut().editing.settings.enabled = true;
    for (value, says) in [("go", 1), ("again", 0)] {
        s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": value})).unwrap();
        let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
        assert_eq!(said.len(), says, "{value}: {said:?}");
        assert!(said.iter().all(|n| n.contains("1 feature had infinite Z or M values")), "{said:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A trigger that strips the heights of a saved row, which the table had a place for: the layer has
/// the row as the table does, and says so, beside the notice of another row's measures, which the
/// table has no place for and stay in the layer.
#[test]
fn a_trigger_stripping_saved_heights_is_said_beside_measures_left_out() {
    let dir = dir("trigger-strip");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    let point = |i: usize| Geometry::Point(Coord::new(i as f64, 1.0));
    for i in 0..3 {
        ds.push(Some(point(i)), vec![rustgis_data::Value::Text("a".into())]);
    }
    let tall = |i: usize, z: Option<f64>, m: Option<f64>| {
        Some(Shape::with_zm(point(i), Zm::new(z.map(|v| vec![v]), m.map(|v| vec![v])).unwrap()).unwrap())
    };
    ds.features.set_shape(0, tall(0, Some(5.0), None), &mut ZmDrops::default());
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let geom: String = conn.query_row("SELECT column_name FROM gpkg_geometry_columns WHERE table_name = 't'", [], |r| r.get(0)).unwrap();
    let key: String = conn.query_row("SELECT name FROM pragma_table_info('t') WHERE pk = 1", [], |r| r.get(0)).unwrap();
    // The row's own place without its height, kept aside.
    conn.execute_batch(&format!(
        r#"CREATE TABLE aside (flat BLOB);
        CREATE TRIGGER strip AFTER UPDATE OF "{geom}" ON t WHEN NEW."{key}" = 1 BEGIN
            UPDATE t SET "{geom}" = (SELECT flat FROM aside) WHERE "{key}" = 1;
        END;"#
    ))
    .unwrap();
    let mut flat = b"GP\0\x01".to_vec();
    flat.extend(4326i32.to_le_bytes());
    flat.extend(rustgis_data::wkb::encode(&point(0)));
    conn.execute("INSERT INTO aside VALUES (?1)", [&flat]).unwrap();
    drop(conn);
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    features.set_shape(0, tall(0, Some(9.0), None), &mut ZmDrops::default());
    features.set_shape(1, tall(1, None, Some(7.0)), &mut ZmDrops::default());
    for row in 0..2 {
        s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": "name", "value": "b"})).unwrap();
    }
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("1 feature(s) had M values") && said[0].contains("stay in the project's layer"), "{said:?}");
    assert!(said[1].contains("lost Z or M values") && said[1].contains("1 had their geometry changed"), "{said:?}");
    let features = &s.map().layer(id).unwrap().dataset.features;
    assert!(features.zm(0).is_none(), "as the table has it");
    assert_eq!(features.zm(1).as_deref().and_then(Zm::m), Some(&[7.0][..]));
    let _ = std::fs::remove_dir_all(dir);
}

/// A GeoPackage point or line geometry in longitude/latitude, with a height for each vertex when
/// `z` is given.
fn stored(line: bool, places: &[[f64; 2]], z: Option<&[f64]>) -> Vec<u8> {
    let mut b = b"GP\0\x01".to_vec();
    b.extend(4326i32.to_le_bytes());
    b.push(1);
    b.extend((1 + u32::from(line) + if z.is_some() { 1000 } else { 0 }).to_le_bytes());
    if line {
        b.extend((places.len() as u32).to_le_bytes());
    }
    for (i, place) in places.iter().enumerate() {
        place.iter().chain(z.and_then(|z| z.get(i))).for_each(|v| b.extend(v.to_le_bytes()));
    }
    b
}

/// Saves edits to a table `t` of `geometry`, declared with heights or without, whose triggers are
/// `triggers`: its rows are given as stored, and the SQL can take a blob from `aside`. Returns the
/// session, the layer and what the save said.
fn saved_past_triggers(
    name: &str,
    (geometry, declared): (&str, i64),
    rows: &[Vec<u8>],
    aside: &[Vec<u8>],
    triggers: &str,
    edit: impl FnOnce(&mut Session, u32),
) -> (Session, u32, Vec<String>) {
    let dir = dir(name);
    let path = dir.join("t.gpkg");
    let kind = if geometry == "POINT" { GeometryType::Point } else { GeometryType::Polyline };
    let mut ds = Dataset::new("t", kind, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    let place = if geometry == "POINT" {
        Geometry::Point(Coord::new(1.0, 1.0))
    } else {
        Geometry::Line(vec![vec![Coord::new(1.0, 1.0), Coord::new(2.0, 2.0)]])
    };
    rows.iter().for_each(|_| ds.push(Some(place.clone()), vec![rustgis_data::Value::Text("a".into())]));
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let key: String = conn.query_row("SELECT name FROM pragma_table_info('t') WHERE pk = 1", [], |r| r.get(0)).unwrap();
    let geom: String = conn.query_row("SELECT column_name FROM gpkg_geometry_columns WHERE table_name = 't'", [], |r| r.get(0)).unwrap();
    // The spatial index's own triggers need functions only a GeoPackage reader has.
    let index: Vec<String> = {
        let mut st = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 't'").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    index.iter().for_each(|t| conn.execute_batch(&format!("DROP TRIGGER \"{t}\"")).unwrap());
    conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = ?1, z = ?2", rusqlite::params![geometry, declared]).unwrap();
    for (i, row) in rows.iter().enumerate() {
        conn.execute(&format!(r#"UPDATE t SET "{geom}" = ?1 WHERE "{key}" = ?2"#), rusqlite::params![row, i as i64 + 1]).unwrap();
    }
    conn.execute_batch("CREATE TABLE aside (id INTEGER PRIMARY KEY, blob BLOB)").unwrap();
    aside.iter().for_each(|blob| assert_eq!(conn.execute("INSERT INTO aside (blob) VALUES (?1)", [blob]).unwrap(), 1));
    conn.execute_batch(&triggers.replace("{key}", &format!("\"{key}\"")).replace("{geom}", &format!("\"{geom}\""))).unwrap();
    drop(conn);
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    edit(&mut s, id);
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    let _ = std::fs::remove_dir_all(dir);
    (s, id, said)
}

fn heights_of(s: &Session, id: u32, row: usize) -> Option<Vec<f64>> {
    s.map().layer(id).unwrap().dataset.features.zm(row).as_deref().and_then(Zm::z).map(<[f64]>::to_vec)
}

fn raise(s: &mut Session, id: u32, row: usize, z: &[f64]) {
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    let raised = Shape::with_zm(features.geometry(row).unwrap().into_owned(), Zm::new(Some(z.to_vec()), None).unwrap()).unwrap();
    features.set_shape(row, Some(raised), &mut ZmDrops::default());
}

fn rename(s: &mut Session, row: usize, name: &str) {
    s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": "name", "value": name})).unwrap();
}

/// A trigger that moves a saved line and changes its heights, leaving as many vertices with one as
/// before: the heights that are gone are said (#5904).
#[test]
fn a_trigger_moving_a_line_and_its_heights_is_said() {
    let nan = f64::NAN;
    let line = |x: f64, z: [f64; 3]| stored(true, &[[x, 1.0], [2.0, 2.0], [3.0, 3.0]], Some(&z));
    let (s, id, said) = saved_past_triggers(
        "trigger-moved",
        ("LINESTRING", 1),
        &[line(1.0, [1.0, 2.0, nan])],
        &[line(1.5, [1.0, nan, 3.0])],
        "CREATE TRIGGER own AFTER UPDATE OF name ON t BEGIN UPDATE t SET {geom} = (SELECT blob FROM aside); END;",
        |s, _| rename(s, 0, "b"),
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("1 had their geometry changed"), "{said:?}");
    let z = heights_of(&s, id, 0).unwrap();
    assert!(z[0] == 1.0 && z[1].is_nan() && z[2] == 3.0, "{z:?}");
}

/// A trigger that inserts a row under the key of a row being saved and has the save's own insert
/// ignored: the layer's height isn't put on the trigger's row, and is said lost (#5904).
#[test]
fn a_trigger_inserting_a_row_in_the_saved_ones_place_is_said() {
    let flat = stored(false, &[[1.0, 1.0]], None);
    let (s, id, said) = saved_past_triggers(
        "trigger-instead",
        ("POINT", 0),
        std::slice::from_ref(&flat),
        &[],
        "CREATE TRIGGER own BEFORE INSERT ON t WHEN NEW.name = 'go' BEGIN
            INSERT INTO t ({key}, {geom}, name) VALUES (NEW.{key}, NEW.{geom}, 'instead');
            SELECT RAISE(IGNORE);
        END;",
        |s, id| {
            s.run("edit.addFeature", &json!({"layer": "T", "geometry": {"type": "Point", "coordinates": [1.0, 1.0]}})).unwrap();
            raise(s, id, 1, &[9.0]);
            rename(s, 1, "go");
        },
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("1 were replaced with a new row"), "{said:?}");
    assert_eq!((s.map().layer(id).unwrap().dataset.features.len(), heights_of(&s, id, 1)), (2, None));
}

/// A table declared without heights whose rows have them: a trigger that strips those of a row the
/// save didn't touch is said, and the layer has the row as the table does (#5904).
#[test]
fn a_trigger_stripping_another_rows_heights_is_said() {
    let point = |z: Option<f64>| stored(false, &[[1.0, 1.0]], z.as_ref().map(std::slice::from_ref));
    let (s, id, said) = saved_past_triggers(
        "trigger-strip-other",
        ("POINT", 0),
        &[point(Some(5.0)), point(Some(6.0))],
        &[point(None)],
        "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
            UPDATE t SET {geom} = (SELECT blob FROM aside) WHERE {key} = 2; END;",
        |s, _| rename(s, 0, "b"),
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("1 had their geometry changed"), "{said:?}");
    assert_eq!((heights_of(&s, id, 0), heights_of(&s, id, 1)), (Some(vec![5.0]), None));
}

/// A save of one row whose trigger gives a later row of the same save a height: written over by
/// the layer's, or by none when the layer has none, which is said (#5904).
#[test]
fn a_trigger_changing_a_row_the_save_writes_next_is_said() {
    let point = |z: f64| stored(false, &[[1.0, 1.0]], Some(&[z]));
    let trigger = "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
        UPDATE t SET {geom} = (SELECT blob FROM aside) WHERE {key} = 2; END;";
    let (s, id, said) = saved_past_triggers("trigger-next", ("POINT", 1), &[point(5.0), point(6.0)], &[point(7.0)], trigger, |s, id| {
        rename(s, 0, "b");
        raise(s, id, 1, &[8.0]);
    });
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("saved written over with the layer's"), "{said:?}");
    assert_eq!(heights_of(&s, id, 1), Some(vec![8.0]));
    // Only its name edited, the trigger's height stays in the table, and the layer takes it.
    let (s, id, said) =
        saved_past_triggers("trigger-next-name", ("POINT", 1), &[point(5.0), point(6.0)], &[point(7.0)], trigger, |s, _| {
            rename(s, 0, "b");
            rename(s, 1, "c");
        });
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("1 had their geometry changed"), "{said:?}");
    assert_eq!(heights_of(&s, id, 1), Some(vec![7.0]));
    // A height the layer has none for goes too, and is said.
    let flat = stored(false, &[[1.0, 1.0]], None);
    let place = |s: &mut Session, id: u32, x: f64| {
        let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
        features.set_shape(1, Some(Shape::flat(Geometry::Point(Coord::new(x, 1.0)))), &mut ZmDrops::default());
    };
    let (s, id, said) = saved_past_triggers("trigger-next-flat", ("POINT", 0), &[flat.clone(), flat], &[point(7.0)], trigger, |s, id| {
        rename(s, 0, "b");
        place(s, id, 3.0);
    });
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("1 had the values a trigger gave them"), "{said:?}");
    assert_eq!(heights_of(&s, id, 1), None);
}

/// A trigger that puts its height back after the save wrote over it: only the layer's is lost.
#[test]
fn a_triggers_height_put_back_is_not_said_lost() {
    let point = |z: f64| stored(false, &[[1.0, 1.0]], Some(&[z]));
    let trigger = "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
        UPDATE t SET {geom} = (SELECT blob FROM aside) WHERE {key} = 2; END;
        CREATE TRIGGER back AFTER UPDATE OF {geom} ON t WHEN NEW.{geom} IS NOT (SELECT blob FROM aside) BEGIN
        UPDATE t SET {geom} = (SELECT blob FROM aside) WHERE {key} = NEW.{key}; END;";
    let (s, id, said) = saved_past_triggers("trigger-again", ("POINT", 1), &[point(5.0), point(6.0)], &[point(7.0)], trigger, |s, id| {
        rename(s, 0, "b");
        raise(s, id, 1, &[8.0]);
    });
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].ends_with("saved: 1 had their geometry changed"), "{said:?}");
    assert_eq!(heights_of(&s, id, 1), Some(vec![7.0]));
}

/// A trigger's height the save wrote over is said also when another trigger then moves the row.
#[test]
fn a_triggers_height_written_over_is_said_of_a_row_moved_after() {
    let point = |x: f64, z: f64| stored(false, &[[x, 1.0]], Some(&[z]));
    let trigger = "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
        UPDATE t SET {geom} = (SELECT blob FROM aside WHERE id = 1) WHERE {key} = 2; END;
        CREATE TRIGGER move AFTER UPDATE OF {geom} ON t WHEN NEW.{key} = 2 AND NEW.{geom} IS NOT (SELECT blob FROM aside WHERE id = 1)
        BEGIN UPDATE t SET {geom} = (SELECT blob FROM aside WHERE id = 2) WHERE {key} = 2; END;";
    let (rows, aside) = ([point(1.0, 5.0), point(1.0, 6.0)], [point(1.0, 7.0), point(3.0, 8.0)]);
    let (s, id, said) = saved_past_triggers("trigger-moved-after", ("POINT", 1), &rows, &aside, trigger, |s, id| {
        rename(s, 0, "b");
        raise(s, id, 1, &[8.0]);
    });
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("1 had the values a trigger gave them"), "{said:?}");
    let features = &s.map().layer(id).unwrap().dataset.features;
    assert_eq!((features.geometry(1).as_deref(), heights_of(&s, id, 1)), (Some(&Geometry::Point(Coord::new(3.0, 1.0))), Some(vec![8.0])));
}

/// A save's update a trigger has ignored wrote over no height a trigger gave, so one another
/// trigger then takes away isn't laid to the save (#5955).
#[test]
fn an_ignored_update_isnt_said_to_write_over_a_triggers_height() {
    let point = |z: f64| stored(false, &[[1.0, 1.0]], Some(&[z]));
    let trigger = "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
        UPDATE t SET {geom} = (SELECT blob FROM aside WHERE id = 1) WHERE {key} = 2; END;
        CREATE TRIGGER ignore BEFORE UPDATE OF {geom} ON t WHEN NEW.{key} = 2 AND NEW.{geom} NOT IN (SELECT blob FROM aside)
        BEGIN SELECT RAISE(IGNORE); END;
        CREATE TRIGGER strip AFTER UPDATE OF name ON t WHEN NEW.{key} = 3 BEGIN
        UPDATE t SET {geom} = (SELECT blob FROM aside WHERE id = 2) WHERE {key} = 2; END;";
    let flat = stored(false, &[[1.0, 1.0]], None);
    let (rows, aside) = ([point(5.0), point(6.0), point(9.0)], [point(7.0), flat]);
    let (s, id, said) = saved_past_triggers("trigger-update-ignored", ("POINT", 0), &rows, &aside, trigger, |s, id| {
        rename(s, 0, "b");
        raise(s, id, 1, &[8.0]);
        rename(s, 2, "c");
    });
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].ends_with("saved: 1 had their geometry changed"), "{said:?}");
    assert_eq!(heights_of(&s, id, 1), None);
}

/// Only a height the save's own write replaced is laid to it: a trigger that puts that one back and
/// changes a vertex the save left as it was is said to change the row (#5955).
#[test]
fn a_height_changed_where_the_save_left_it_isnt_said_written_over() {
    let line = |z: [f64; 2]| stored(true, &[[1.0, 1.0], [2.0, 2.0]], Some(&z));
    let trigger = "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
        UPDATE t SET {geom} = (SELECT blob FROM aside WHERE id = 1) WHERE {key} = 2; END;
        CREATE TRIGGER back AFTER UPDATE OF {geom} ON t WHEN NEW.{key} = 2 AND NEW.{geom} NOT IN (SELECT blob FROM aside)
        BEGIN UPDATE t SET {geom} = (SELECT blob FROM aside WHERE id = 2) WHERE {key} = 2; END;";
    let (rows, aside) = ([line([1.0, 2.0]), line([5.0, 6.0])], [line([7.0, 6.0]), line([7.0, 9.0])]);
    let (s, id, said) = saved_past_triggers("trigger-other-vertex", ("LINESTRING", 1), &rows, &aside, trigger, |s, id| {
        rename(s, 0, "b");
        raise(s, id, 1, &[8.0, 6.0]);
    });
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].ends_with("saved: 1 had their geometry changed"), "{said:?}");
    assert_eq!(heights_of(&s, id, 1), Some(vec![7.0, 9.0]));
}

/// A trigger that strips the heights of a row the save writes next doesn't lift the refusal of an
/// edited shape without them.
#[test]
fn a_trigger_doesnt_lift_the_refusal_of_a_shape_without_its_heights() {
    let flat = stored(false, &[[1.0, 1.0]], None);
    let trigger = "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
        UPDATE t SET {geom} = (SELECT blob FROM aside) WHERE {key} = 2; END;";
    let point = |z: f64| stored(false, &[[1.0, 1.0]], Some(&[z]));
    saved_past_triggers("trigger-strip-next", ("POINT", 0), &[point(5.0), point(6.0)], &[flat], trigger, |s, id| {
        rename(s, 0, "b");
        let place = |s: &mut Session, shape: Shape| {
            s.map_mut().layer_mut(id).unwrap().dataset.features.set_shape(1, Some(shape), &mut ZmDrops::default());
        };
        place(s, Shape::flat(Geometry::Point(Coord::new(3.0, 1.0))));
        let refused = s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap_err();
        assert!(refused.contains("row 2: its stored geometry has Z or M values"), "{refused}");
        place(s, Shape::with_zm(Geometry::Point(Coord::new(3.0, 1.0)), Zm::new(Some(vec![6.0]), None).unwrap()).unwrap());
    });
}

/// An infinite height said at the load isn't said again when a trigger has the save's write ignored,
/// or puts the row's geometry back after it.
#[test]
fn an_undone_write_doesnt_say_the_loads_loss_again() {
    let infinite = stored(false, &[[1.0, 1.0]], Some(&[f64::INFINITY]));
    for (name, trigger) in [
        ("trigger-ignored-infinite", "CREATE TRIGGER own BEFORE UPDATE OF {geom} ON t BEGIN SELECT RAISE(IGNORE); END;"),
        (
            "trigger-back-infinite",
            "CREATE TRIGGER own AFTER UPDATE OF {geom} ON t WHEN NEW.{geom} IS NOT (SELECT blob FROM aside) BEGIN
                UPDATE t SET {geom} = (SELECT blob FROM aside); END;",
        ),
    ] {
        let one = std::slice::from_ref(&infinite);
        let (s, id, said) = saved_past_triggers(name, ("POINT", 0), one, one, trigger, |s, id| {
            let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
            features.set_shape(0, Some(Shape::flat(Geometry::Point(Coord::new(3.0, 1.0)))), &mut ZmDrops::default());
        });
        assert!(said.is_empty(), "{name}: {said:?}");
        let features = &s.map().layer(id).unwrap().dataset.features;
        assert_eq!(features.geometry(0).as_deref(), Some(&Geometry::Point(Coord::new(1.0, 1.0))), "{name}");
    }
}

/// A trigger that moves a saved point and leaves its height loses none: the layer has the point where
/// the table does, and nothing is said.
#[test]
fn a_trigger_moving_a_point_with_its_height_says_nothing() {
    let (s, id, said) = saved_past_triggers(
        "trigger-moved-whole",
        ("POINT", 1),
        &[stored(false, &[[1.0, 1.0]], Some(&[5.0]))],
        &[stored(false, &[[2.0, 1.0]], Some(&[5.0]))],
        "CREATE TRIGGER own AFTER UPDATE OF name ON t BEGIN UPDATE t SET {geom} = (SELECT blob FROM aside); END;",
        |s, _| rename(s, 0, "b"),
    );
    assert!(said.is_empty(), "{said:?}");
    assert_eq!(heights_of(&s, id, 0), Some(vec![5.0]));
    assert_eq!(s.map().layer(id).unwrap().dataset.features.geometry(0).as_deref(), Some(&Geometry::Point(Coord::new(2.0, 1.0))));
}

/// A trigger gives a later row of the save a height and then has the save's write of it ignored: the
/// layer has the trigger's height and its own is said lost, once, not the trigger's.
#[test]
fn an_ignored_write_over_a_triggers_height_is_said_once() {
    let point = |z: f64| stored(false, &[[1.0, 1.0]], Some(&[z]));
    let (s, id, said) = saved_past_triggers(
        "trigger-ignored",
        ("POINT", 1),
        &[point(5.0), point(6.0)],
        &[point(7.0)],
        "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
            UPDATE t SET {geom} = (SELECT blob FROM aside) WHERE {key} = 2; END;
        CREATE TRIGGER keep BEFORE UPDATE OF {geom} ON t WHEN OLD.{geom} = (SELECT blob FROM aside) BEGIN
            SELECT RAISE(IGNORE); END;",
        |s, id| {
            rename(s, 0, "b");
            raise(s, id, 1, &[8.0]);
        },
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("1 had their geometry changed"), "{said:?}");
    assert_eq!(heights_of(&s, id, 1), Some(vec![7.0]));
}

/// A trigger that writes another row's geometry and puts the first one back: the height only the
/// layer has for that row stays in it, and nothing is said.
#[test]
fn a_geometry_a_trigger_puts_back_keeps_its_height() {
    let at = |x: f64| stored(false, &[[x, 1.0]], None);
    let (s, id, said) = saved_past_triggers(
        "trigger-put-back",
        ("POINT", 0),
        &[at(1.0), at(1.0)],
        &[at(9.0), at(1.0)],
        "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
            UPDATE t SET {geom} = (SELECT blob FROM aside WHERE id = 1) WHERE {key} = 2;
            UPDATE t SET {geom} = (SELECT blob FROM aside WHERE id = 2) WHERE {key} = 2; END;",
        |s, id| {
            // Saved before, so the next save doesn't write it.
            raise(s, id, 1, &[6.0]);
            s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap();
            rename(s, 0, "b");
        },
    );
    assert!(said.is_empty(), "{said:?}");
    assert_eq!(heights_of(&s, id, 1), Some(vec![6.0]));
}

/// A row loaded with only some of its parts refuses an edited shape, also when a trigger of the same
/// save rewrites the row whole just before.
#[test]
fn a_trigger_doesnt_lift_the_refusal_of_a_row_read_in_part() {
    let line = vec![Coord::new(1.0, 1.0), Coord::new(2.0, 2.0)];
    let whole = Geometry::Line(vec![line.clone()]);
    let in_part = Geometry::Line(vec![line, vec![Coord::new(5.0, 5.0)]]);
    let blob = |g: &Geometry| {
        let mut b = b"GP\0\x01".to_vec();
        b.extend(4326i32.to_le_bytes());
        b.extend(rustgis_data::wkb::encode(g));
        b
    };
    let (s, id, _) = saved_past_triggers(
        "trigger-part",
        ("MULTILINESTRING", 0),
        &[blob(&whole), blob(&in_part)],
        &[blob(&whole)],
        "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.{key} = 1 BEGIN
            UPDATE t SET {geom} = (SELECT blob FROM aside) WHERE {key} = 2; END;",
        |s, id| {
            let shape = |s: &mut Session, g: &Geometry| {
                let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
                features.set_shape(1, Some(Shape::flat(g.clone())), &mut ZmDrops::default());
            };
            rename(s, 0, "b");
            shape(s, &Geometry::Line(vec![vec![Coord::new(3.0, 3.0), Coord::new(4.0, 4.0)]]));
            let refused = s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap_err();
            assert!(refused.contains("parts RustGIS didn't keep"), "{refused}");
            shape(s, &whole);
        },
    );
    assert_eq!(s.map().layer(id).unwrap().dataset.features.geometry(1).as_deref(), Some(&whole));
}

/// A shape the save itself writes and can't read back whole (a part of one vertex) is said, with no
/// trigger at all.
#[test]
fn a_part_lost_from_the_saves_own_shape_is_said() {
    let line = vec![Coord::new(1.0, 1.0), Coord::new(2.0, 2.0)];
    let (s, id, _) =
        saved_past_triggers("own-part", ("MULTILINESTRING", 0), &[stored(true, &[[1.0, 1.0], [3.0, 3.0]], None)], &[], "", |s, id| {
            let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
            let shape = Shape::flat(Geometry::Line(vec![line.clone(), vec![Coord::new(5.0, 5.0)]]));
            features.set_shape(0, Some(shape), &mut ZmDrops::default());
        });
    let lost =
        s.notices_since(0).iter().filter(|n| n.loss() == Some(LossCode::DroppedGeometry)).map(|n| n.text.clone()).collect::<Vec<_>>();
    assert_eq!(lost.len(), 1, "{lost:?}");
    assert!(lost[0].contains("when read back after the save"), "{lost:?}");
    assert_eq!(s.map().layer(id).unwrap().dataset.features.geometry(0).as_deref(), Some(&Geometry::Line(vec![line])));
}

/// A trigger that stamps every row's name leaves their geometry alone: heights only the layer has
/// stay in it, of the saved row and of the others, and only the saved row's are said to (#5904).
#[test]
fn a_trigger_leaving_geometry_alone_loses_no_heights() {
    let flat = stored(false, &[[1.0, 1.0]], None);
    let (mut s, id, said) = saved_past_triggers(
        "trigger-stamp",
        ("POINT", 0),
        &[flat.clone(), flat],
        &[],
        "CREATE TRIGGER own AFTER UPDATE OF name ON t WHEN NEW.name = 'go' BEGIN UPDATE t SET name = 'stamped'; END;",
        |s, id| {
            // Saved before, so the next save doesn't write it.
            raise(s, id, 1, &[6.0]);
            s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap();
            raise(s, id, 0, &[5.0]);
            rename(s, 0, "go");
        },
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("stay in the project's layer"), "{said:?}");
    assert_eq!((heights_of(&s, id, 0), heights_of(&s, id, 1)), (Some(vec![5.0]), Some(vec![6.0])));
    assert_eq!(s.run("gpkg.pendingEdits", &json!({"layer": "T"})).unwrap()["updates"], 0);
}

/// Deleting a row with heights ourselves must not be counted as a trigger removing it (#5788).
#[test]
fn user_deleted_row_with_heights_is_not_counted_as_trigger_removed() {
    let dir = dir("trigger-remove-plus-delete");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    for i in 0..3 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 1.0))), vec![rustgis_data::Value::Text("a".into())]);
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let key: String = conn.query_row("SELECT name FROM pragma_table_info('t') WHERE pk = 1", [], |r| r.get(0)).unwrap();
    conn.execute_batch(&format!(
        r#"CREATE TRIGGER drop_third AFTER UPDATE OF name ON t WHEN NEW.name = 'drop' BEGIN
            DELETE FROM t WHERE "{key}" = 3;
        END;"#
    ))
    .unwrap();
    drop(conn);
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    // Rows 1 (id 2, deleted by user) and 2 (id 3, removed by trigger) carry saved project heights.
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    for r in [1usize, 2usize] {
        let raised = Shape::with_zm(features.geometry(r).unwrap().into_owned(), Zm::new(Some(vec![12.0]), None).unwrap()).unwrap();
        features.set_shape(r, Some(raised), &mut ZmDrops::default());
    }
    let _ = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "drop"})).unwrap();
    s.run("select.rows", &json!({"layer": "T", "rows": [1]})).unwrap();
    s.run("edit.delete", &json!({"layer": "T"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost Z or M values") && said[0].contains("1 were removed from the table"), "{said:?}");
    assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

/// A layer made from selected features has their heights and measures, row for row in the order they
/// were selected, whether ascending (shared parts) or out of order (row-by-row copy), and from a
/// streamed layer's view rows as well.
#[test]
fn a_layer_made_from_a_selection_keeps_heights_and_measures() {
    let mut s = session();
    let of =
        |ds: &Dataset| ds.features.rows().map(|r| (r.geometry().map(Cow::into_owned), r.zm().map(Cow::into_owned))).collect::<Vec<_>>();
    let all = of(&s.map().layers[0].dataset);
    // `feature_heights.rgis` holds one feature with Z and M, one with neither, and one with Z alone.
    assert_eq!(all.iter().filter(|(_, zm)| zm.as_ref().is_some_and(|zm| zm.z().is_some() && zm.m().is_some())).count(), 1);
    assert_eq!(all.iter().filter(|(_, zm)| zm.as_ref().is_some_and(|zm| zm.z().is_some() && zm.m().is_none())).count(), 1);
    assert_eq!(all.iter().filter(|(_, zm)| zm.is_none()).count(), 1);
    let id = s.map().layers[0].id;
    for order in [(0..all.len()).collect::<Vec<_>>(), (0..all.len()).rev().collect::<Vec<_>>()] {
        s.map_mut().layer_mut(id).unwrap().selection = order.clone();
        let made = s.run("select.layerFromSelection", &json!({"layer": id})).unwrap()["layer"].as_u64().unwrap() as u32;
        let made = &s.map().layer(made).unwrap().dataset;
        let expected: Vec<_> = order.iter().map(|&i| all[i].clone()).collect();
        assert_eq!(of(made), expected);
        assert_eq!(made.features.rows().map(|r| r.id()).collect::<Vec<_>>(), (1..=made.features.len() as u64).collect::<Vec<_>>());
    }
    // From rows loaded for the view of a streamed GeoPackage layer as well.
    let dir = dir("selection-streamed");
    s.active_layer = Some(id);
    let path = dir.join("wells.gpkg").to_string_lossy().into_owned();
    s.run("share.exportLayer", &json!({"path": path})).unwrap();
    let (_, said) = run(&mut s, "layer.addData", &json!({"path": path, "stream": true}));
    assert!(said.is_empty(), "{said:?}");
    let streamed_id = s.map().layers.iter().max_by_key(|l| l.id).unwrap().id;
    assert!(s.map().layer(streamed_id).unwrap().is_streamed());
    s.map_mut().sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
    let streamed_all = of(&s.map().layer(streamed_id).unwrap().dataset);
    assert_eq!(streamed_all, all);
    s.map_mut().layer_mut(streamed_id).unwrap().selection = (0..all.len()).rev().collect();
    let made = s.run("select.layerFromSelection", &json!({"layer": streamed_id})).unwrap()["layer"].as_u64().unwrap() as u32;
    let made = &s.map().layer(made).unwrap().dataset;
    assert_eq!(of(made), all.into_iter().rev().collect::<Vec<_>>());
    assert_eq!(made.features.rows().map(|r| r.id()).collect::<Vec<_>>(), (1..=made.features.len() as u64).collect::<Vec<_>>());
    let _ = std::fs::remove_dir_all(dir);
}

/// Exported to a GeoPackage and added again, whole or in place, the features have what they had; a
/// GeoJSON file made from the layer read in place says the measures it leaves out, as one made from
/// the rows does.
#[test]
fn a_geopackage_brings_back_heights_and_measures() {
    let dir = dir("back");
    let mut s = session();
    let zm = |ds: &Dataset| ds.features.rows().map(|r| r.zm().map(Cow::into_owned)).collect::<Vec<_>>();
    let wanted = zm(&s.map().layers[0].dataset);
    assert_eq!(wanted.iter().flatten().count(), 2);
    s.active_layer = Some(s.map().layers[0].id);
    let path = dir.join("wells.gpkg").to_string_lossy().into_owned();
    s.run("share.exportLayer", &json!({"path": path})).unwrap();
    for stream in [false, true] {
        let (_, said) = run(&mut s, "layer.addData", &json!({"path": path, "stream": stream}));
        assert!(said.is_empty(), "stream {stream}: {said:?}");
        let layer = s.map().layers.iter().max_by_key(|l| l.id).unwrap();
        assert_eq!(layer.is_streamed(), stream);
        let read = layer.load_all().unwrap();
        assert_eq!(zm(&read), wanted, "stream {stream}");
        s.active_layer = Some(layer.id);
        let out = dir.join(format!("again-{stream}.geojson")).to_string_lossy().into_owned();
        let (_, said) = run(&mut s, "share.exportLayer", &json!({"path": out}));
        assert_eq!(said.len(), 1, "stream {stream}: {said:?}");
        assert!(said[0].contains("1 feature(s) of") && said[0].contains("M values (measures)"), "stream {stream}: {said:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A layer added whole, read in place or loaded to edit records the vertical system its file gives,
/// by its definition or by a compound code alone; read in place, heights in an unknown one are
/// marked so when they are read (#726).
#[test]
fn a_layer_added_records_its_vertical_system_whole_or_in_place() {
    use rustgis_data::crs_block::CrsBlock;
    let dir = dir("vertical");
    let nap = CrsBlock::of_epsg(5709);
    assert!(nap.is_some());
    let grid = rustgis_data::raster::wkt::to_wkt(rustgis_data::raster::Crs::from_epsg(28992).unwrap()).unwrap();
    let local = format!(r#"COMPD_CS["RD New + site height",{grid},VERT_CS["site height",VERT_DATUM["Site datum",2005],UNIT["metre",1]]]"#);
    let mut ds = Dataset::new("t", GeometryType::Point, vec![]);
    let at = Geometry::Point(Coord::new(155_000.0, 463_000.0));
    ds.push(Some(at.clone()), vec![]);
    ds.features.set_shape(0, Some(Shape::with_zm(at, Zm::new(Some(vec![5.0]), None).unwrap()).unwrap()), &mut ZmDrops::default());
    let mut s = new_session(Project::default());
    for (name, code, definition, wanted) in [
        ("defined", 7415, None, nap.clone()),
        ("coded", 7415, Some("undefined"), nap.clone()),
        // Not taken as the vertical system its code has.
        ("unreadable", 7415, Some(local.as_str()), Some(CrsBlock::unknown())),
        ("flat", 28992, None, Some(CrsBlock::unknown())),
    ] {
        let crs = rustgis_data::raster::Crs::from_epsg(code).unwrap();
        ds.crs = Some(crs);
        ds.held_in = crs;
        let path = dir.join(format!("{name}.gpkg"));
        rustgis_data::io::write_path_in(&ds, &path, crs).unwrap();
        if let Some(definition) = definition {
            let c = rusqlite::Connection::open(&path).unwrap();
            c.execute("UPDATE gpkg_spatial_ref_sys SET definition = ?1 WHERE srs_id = ?2", rusqlite::params![definition, code]).unwrap();
        }
        for stream in [false, true] {
            let (_, said) = run(&mut s, "layer.addData", &json!({"path": path, "stream": stream}));
            assert!(said.is_empty(), "{name} {stream}: {said:?}");
            let layer = s.map().layers.iter().max_by_key(|l| l.id).unwrap();
            assert_eq!(layer.is_streamed(), stream);
            assert_eq!(layer.load_all().unwrap().crs_block, wanted, "{name} {stream}");
            // Whether there are any is known once they are read.
            let held = if stream && code == 28992 { None } else { wanted.clone() };
            assert_eq!(layer.dataset.crs_block, held, "{name} {stream}");
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A layer whose table is replaced by one with heights in another vertical system records that one
/// when it is read again: Reload Data on a layer read in place, and Reload Data and Discard Edits on
/// one loaded to edit. A layer read whole keeps what it was read with (#726).
#[test]
fn heights_read_again_have_the_vertical_system_of_their_file() {
    use rustgis_data::crs_block::CrsBlock;
    use rustgis_data::io::{GpkgMode, GpkgTable};
    let dir = dir("replaced");
    let path = dir.join("t.gpkg");
    let write = |code: u32| {
        let crs = rustgis_data::raster::Crs::from_epsg(code).unwrap();
        let mut ds = Dataset::new("t", GeometryType::Point, vec![]);
        let at = Geometry::Point(Coord::new(155_000.0, 463_000.0));
        ds.push(Some(at.clone()), vec![]);
        ds.features.set_shape(0, Some(Shape::with_zm(at, Zm::new(Some(vec![5.0]), None).unwrap()).unwrap()), &mut ZmDrops::default());
        ds.crs = Some(crs);
        ds.held_in = crs;
        // In the file as it is: the layer has it open, so Windows wouldn't let it be deleted.
        if path.exists() {
            let table = GpkgTable { mode: GpkgMode::ReplaceTable, name: Some("t".into()) };
            rustgis_data::io::write_path_to(&ds, &path, crs, &table).unwrap();
        } else {
            rustgis_data::io::write_path_in(&ds, &path, crs).unwrap();
        }
    };
    let nap = CrsBlock::of_epsg(5709);
    assert!(nap.is_some());
    for (editable, command) in [(false, "layer.reloadData"), (true, "layer.reloadData"), (true, "gpkg.discardEdits")] {
        write(7415);
        let mut s = new_session(Project::default());
        if editable {
            s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap();
        } else {
            s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
        }
        let id = s.map().layers[0].id;
        assert_eq!(s.map().layers[0].dataset.crs_block, nap, "{command} {editable}");
        write(28992);
        s.run(command, &json!({"layer": id})).unwrap();
        let l = &s.map().layers[0];
        let now = l.load_all().map_or_else(|_| l.dataset.crs_block.clone(), |ds| ds.crs_block);
        assert_ne!(l.dataset.crs_block, nap, "{command} {editable}");
        assert_eq!(now, Some(CrsBlock::unknown()), "{command} {editable}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Discarding a flip of a GeoPackage's line turns the label moved along it back with it: on the side of
/// the line it was on, whatever else of the line was edited. A line not flipped keeps its label's side.
#[test]
fn discarded_flips_leave_labels_on_their_side() {
    let dir = dir("flipped-label");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Polyline, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    for y in [0.0, 5.0] {
        let line = vec![Coord::new(0.0, y), Coord::new(4.0, y), Coord::new(10.0, y)];
        ds.push(Some(Geometry::Line(vec![line])), vec![rustgis_data::Value::Text("Ridge".into())]);
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let mut s = Session::new(Project::default());
    s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap();
    s.map_mut().editing.settings.enabled = true;
    s.run("labels.placement", &json!({"layer": "T", "position": "curved"})).unwrap();
    for row in 0..2 {
        s.run("labels.move", &json!({"layer": "T", "row": row, "along": 0.25, "side": "left"})).unwrap();
    }
    let lines = |s: &Session| s.map().layers[0].labels.default.moved.iter().map(|m| json!(m.line)).collect::<Vec<_>>();
    let was = lines(&s);
    assert_eq!(was.len(), 2);
    s.run("select.rows", &json!({"layer": "T", "rows": [0]})).unwrap();
    s.run("edit.flip", &Value::Null).unwrap();
    assert_ne!(lines(&s), was);
    // Edited too, before it is all discarded.
    let id = s.map().layers[0].id;
    let bent = Geometry::Line(vec![vec![Coord::new(10.0, 1.0), Coord::new(4.0, 0.0), Coord::new(0.0, 0.0)]]);
    s.map_mut().layer_mut(id).unwrap().dataset.features.set_geometry(0, Some(bent), &mut ZmDrops::default());
    s.run("gpkg.discardEdits", &json!({"layer": "T"})).unwrap();
    let now = lines(&s);
    assert_eq!(now.len(), was.len());
    for (now, was) in now.iter().zip(&was) {
        assert_eq!(now["side"], was["side"]);
        assert!((now["along"].as_f64().unwrap() - was["along"].as_f64().unwrap()).abs() < 1e-9, "{now} {was}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Heights loaded from a GeoPackage to edit are saved back: a height alone corrected, and a row
/// whose name alone changed left as it was. Read again, both have theirs.
#[test]
fn heights_edited_in_a_geopackage_table_are_saved_to_it() {
    let dir = dir("edit");
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    let raised = |x: f64, z: f64| Shape::with_zm(Geometry::Point(Coord::new(x, 1.0)), Zm::new(Some(vec![z]), None).unwrap()).unwrap();
    for i in 0..2 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 1.0))), vec![rustgis_data::Value::Text("a".into())]);
        ds.features.set_shape(i as usize, Some(raised(f64::from(i), 5.0)), &mut ZmDrops::default());
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let mut s = new_session(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    s.map_mut().layer_mut(id).unwrap().dataset.features.set_shape(0, Some(raised(0.0, 0.0)), &mut ZmDrops::default());
    s.run("edit.setValue", &json!({"layer": "T", "row": 1, "field": "name", "value": "b"})).unwrap();
    let (saved, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!((saved["updated"].as_u64(), said.as_slice()), (Some(2), &[][..]));
    assert_eq!(s.run("gpkg.pendingEdits", &json!({"layer": "T"})).unwrap()["updates"], 0);
    let heights = |ds: &Dataset| ds.features.rows().map(|r| r.zm().as_deref().and_then(Zm::z).map(<[f64]>::to_vec)).collect::<Vec<_>>();
    let wanted = [Some(vec![0.0]), Some(vec![5.0])];
    assert_eq!(heights(&s.map().layer(id).unwrap().dataset), wanted);
    assert_eq!(heights(&rustgis_data::io::read_path(&path).unwrap().0), wanted);
    let _ = std::fs::remove_dir_all(dir);
}
