//! Exports, copies and saves of features with heights (Z) and measures (M) (#726): GeoJSON holds
//! the heights, and every other way out says how many features lose theirs.

use rustgis_data::loss::LossCode;
use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm, ZmDrops};
use serde_json::{Value, json};

use crate::{Project, Session};

/// The project fixture: a borehole with heights and measures, a line in x and y, and a line with
/// heights alone.
fn session() -> Session {
    Session::new(Project::from_json(include_str!("../../../../schema/fixtures/feature_heights.rgis")).unwrap())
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
    let said = s.notices_since(mark).iter().filter(|n| n.loss == Some(LossCode::DroppedZm)).map(|n| n.text.clone()).collect();
    (answer, said)
}

const NEITHER: &str = "2 feature(s) of Boreholes have Z or M values (heights or measures), which are left out: it holds x and y only";
const HEIGHTS: &str = "1 feature(s) of Boreholes have M values (measures), which are left out: it holds x, y and heights only";

#[test]
fn an_export_keeps_heights_in_geojson_and_counts_what_a_format_leaves_out() {
    let dir = dir("files");
    let mut s = session();
    s.active_layer = Some(s.map().layers[0].id);
    for ext in ["geojson", "json", "gpkg", "shp", "fgb", "parquet", "kml", "gpx"] {
        let path = dir.join(format!("out.{ext}")).to_string_lossy().into_owned();
        let (_, said) = run(&mut s, "share.exportLayer", &json!({"path": path}));
        let expected = if matches!(ext, "geojson" | "json") { HEIGHTS } else { NEITHER };
        assert_eq!(said, [format!("{path}: {expected}")], "{ext}");
        // The same through the text conversion, to a file and as text.
        if matches!(ext, "geojson" | "kml" | "gpx") {
            let path = dir.join(format!("converted.{ext}")).to_string_lossy().into_owned();
            let (_, said) = run(&mut s, "data.convert", &json!({"format": ext, "path": path}));
            assert_eq!(said, [format!("{path}: {expected}")], "{ext}");
            let (_, said) = run(&mut s, "data.convert", &json!({"format": ext}));
            assert_eq!(said, [format!("Boreholes: {expected}")], "{ext}");
        }
    }
    // With a definition query the features are written a chunk at a time, those it keeps counted.
    // It leaves out the line with heights alone, which isn't counted.
    s.map_mut().layers[0].definition_query = Some("name <> 'heights only'".into());
    let neither = NEITHER.replacen('2', "1", 1);
    for ext in ["geojson", "gpkg", "fgb", "parquet", "kml", "gpx"] {
        let path = dir.join(format!("queried.{ext}")).to_string_lossy().into_owned();
        let (_, said) = run(&mut s, "share.exportLayer", &json!({"path": path}));
        assert_eq!(said, [format!("{path}: {}", if ext == "geojson" { HEIGHTS } else { &neither })], "{ext} with a query");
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
    let mut s = Session::new(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    let p = json!({"layer": "T"});

    s.run("edit.setValue", &json!({"layer": "T", "row": 1, "field": "name", "value": "b"})).unwrap();
    let (saved, said) = run(&mut s, "gpkg.saveEdits", &p);
    assert_eq!((saved["updated"].as_u64(), said.as_slice()), (Some(1), &[][..]));

    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    let raised = Shape::with_zm(features.geometry(0).unwrap().clone(), Zm::new(Some(vec![12.0]), None).unwrap()).unwrap();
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
    let height = |s: &Session| s.map().layer(id).unwrap().dataset.features.zm(0).and_then(Zm::z).map(<[f64]>::to_vec);
    assert_eq!(height(&s), Some(vec![12.0]));
    // Saved with another value of its row, which is written and read back.
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "c"})).unwrap();
    let (saved, _) = run(&mut s, "gpkg.saveEdits", &p);
    assert_eq!((&saved["updated"], height(&s)), (&json!(1), Some(vec![12.0])));
    assert_eq!(s.run("gpkg.pendingEdits", &p).unwrap()["updates"], 0);
    // A height given as missing at its only vertex is none, so none is said left out.
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    let missing = Shape::with_zm(features.geometry(1).unwrap().clone(), Zm::new(Some(vec![f64::NAN]), None).unwrap()).unwrap();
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
    s.project.tables.push(crate::project::Table::new(9001, table));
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
    let mut s = Session::new(Project::default());
    let id = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap()["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    for row in 0..2 {
        let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
        let raised = Shape::with_zm(features.geometry(row).unwrap().clone(), Zm::new(Some(vec![10.0, 20.0]), None).unwrap()).unwrap();
        features.set_shape(row, Some(raised), &mut ZmDrops::default());
    }
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "turn"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "T", "row": 1, "field": "name", "value": "b"})).unwrap();
    let (_, said) = run(&mut s, "gpkg.saveEdits", &json!({"layer": "T"}));
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("1 feature(s) had Z or M values") && said[0].contains("stay in the project's layer"), "{said:?}");
    assert!(said[1].contains("1 feature(s) lost the Z or M values"), "{said:?}");
    let features = &s.map().layer(id).unwrap().dataset.features;
    assert_eq!(features.geometry(0), Some(&line(0.0, true)));
    assert!(features.zm(0).is_none());
    assert_eq!(features.zm(1).and_then(Zm::z), Some(&[10.0, 20.0][..]));
    let _ = std::fs::remove_dir_all(dir);
}
