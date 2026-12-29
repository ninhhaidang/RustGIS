//! A column that holds a code for a missing value, such as -99997, is said when its file is
//! added, and Set Values To Null makes the code null (#5518).

use super::*;
use rustgis_data::Value as Cell;

/// The notices since `mark` about codes for missing values.
fn codes(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().filter(|n| n.text.contains("missing values")).map(|n| n.text.clone()).collect()
}

fn add_csv(s: &mut Session, text: &str) -> Vec<String> {
    let mark = s.notice_mark();
    s.run("layer.addDataText", &json!({"fileName": "cbs.csv", "text": text})).unwrap();
    codes(s, mark)
}

fn column(s: &Session, table: &str, field: &str) -> Vec<Cell> {
    let ds = &s.project.tables.iter().find(|t| t.name == table).unwrap().dataset;
    let fi = ds.field_index(field).unwrap();
    ds.features.column(fi).map(|v| v.to_value()).collect()
}

const CBS: &str = "name,population\nA,1200\nB,-99997\nC,950\nD,-99997\nE,-99997\n";

#[test]
fn a_column_of_codes_is_said_and_set_to_null() {
    let mut s = Session::new(Project::default());
    assert_eq!(
        add_csv(&mut s, CBS),
        [
            "cbs: -99997 in 'population' (3 rows) may stand for missing values, which count in means, sums and class breaks. Set Values To Null turns them into null"
        ]
    );
    s.run("gp.run", &json!({"tool": "setValuesToNull", "params": {"input": "cbs", "values": "-99997"}})).unwrap();
    assert_eq!(column(&s, "cbs_SetNull", "population"), [Cell::Int(1200), Cell::Null, Cell::Int(950), Cell::Null, Cell::Null]);
    let kept = [1200, -99997, 950, -99997, -99997].map(Cell::Int);
    assert_eq!(column(&s, "cbs", "population"), kept, "the source table is as it was");
}

/// Each code of a column is named, beside another.
#[test]
fn two_codes_of_a_column_are_both_said() {
    let mut s = Session::new(Project::default());
    let said = add_csv(&mut s, "v\n1\n-99995\n-99997\n-99995\n-99997\n-99995\n-99997\n");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(": -99997 in 'v' (3 rows), -99995 in 'v' (3 rows) may stand for missing values"), "{said:?}");
}

/// A file of mixed geometry types lands as a layer for each, and each is looked at.
#[test]
fn every_layer_of_a_split_file_is_looked_at() {
    let geometry = r#"{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[1,2]},{"type":"Polygon","coordinates":[[[4,4],[5,4],[5,5],[4,4]]]}]}"#;
    let feature = format!(r#"{{"type":"Feature","properties":{{"v":-99997}},"geometry":{geometry}}}"#);
    let text = format!(r#"{{"type":"FeatureCollection","features":[{feature},{feature},{feature}]}}"#);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addDataText", &json!({"fileName": "mixed.geojson", "text": text})).unwrap();
    let said = codes(&s, mark);
    assert_eq!(said.len(), 2, "{said:?}");
    for name in ["mixed points: ", "mixed polygons: "] {
        assert!(said.iter().any(|t| t.starts_with(name) && t.contains("-99997 in 'v' (3 rows)")), "{said:?}");
    }
}

/// Too few rows, other values nearby, a number not written as a code is, or text: no notice.
#[test]
fn ordinary_numbers_say_nothing() {
    for text in [
        "name,v\nA,1\nB,-9999\nC,-9999\n",
        "v\n-9999\n-9999\n-9999\n-5000\n",
        "v\n-9990\n-9990\n-9990\n5\n",
        "v\n-9999\n-9999\n-9999\nnone\n",
        "v\n1\n2\n3\n",
    ] {
        let mut s = Session::new(Project::default());
        assert!(add_csv(&mut s, text).is_empty(), "{text}");
    }
}

/// A GeoPackage lands by the path that reads a whole source, not the one a CSV does; a layer read
/// in place holds no rows to look at.
#[test]
fn a_geopackage_of_codes_is_said() {
    let dir = std::env::temp_dir().join(format!("rustgis-missing-codes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("areas.gpkg");
    let mut home = Session::new(Project::default());
    add_csv(&mut home, "lon,lat,v\n1,1,-99997\n2,2,-99997\n3,3,-99997\n4,4,7\n");
    home.run("share.exportLayer", &json!({"layer": "cbs", "path": path})).unwrap();
    let said = |stream: bool| {
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path, "name": "areas", "stream": stream})).unwrap();
        codes(&s, mark)
    };
    let (whole, streamed) = (said(false), said(true));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(whole.len(), 1, "{whole:?}");
    assert!(whole[0].starts_with("areas: ") && whole[0].contains("-99997 in 'v' (3 rows)"), "{whole:?}");
    assert!(streamed.is_empty(), "{streamed:?}");
}

/// Adding a table to edit it (`gpkg.addLayer`) says the codes as adding the file does.
#[test]
fn a_geopackage_table_added_to_edit_says_its_codes() {
    let dir = std::env::temp_dir().join(format!("rustgis-missing-codes-edit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let said = |name: &str, csv: &str| {
        let path = dir.join(name);
        let mut home = Session::new(Project::default());
        add_csv(&mut home, csv);
        home.run("share.exportLayer", &json!({"layer": "cbs", "path": path})).unwrap();
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        s.run("gpkg.addLayer", &json!({"path": path, "name": "areas"})).unwrap();
        codes(&s, mark)
    };
    let lossy = said("codes.gpkg", "lon,lat,v\n1,1,-99997\n2,2,-99997\n3,3,-99997\n4,4,7\n");
    let clean = said("clean.gpkg", "lon,lat,v\n1,1,5\n2,2,6\n3,3,7\n");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(lossy.len(), 1, "{lossy:?}");
    assert!(lossy[0].starts_with("areas: ") && lossy[0].contains("-99997 in 'v' (3 rows)"), "{lossy:?}");
    assert!(clean.is_empty(), "{clean:?}");
}

/// Files read on a read thread are looked through there: what lands holds what was found, so the
/// window thread reads no column.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_file_read_ahead_is_looked_through_before_it_lands() {
    use crate::analysis::control::Control;
    use crate::cmd::reads::{read_ahead, read_land};
    let dir = std::env::temp_dir().join(format!("rustgis-missing-codes-ahead-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv = "lon,lat,v\n1,1,-99997\n2,2,-99997\n3,3,-99997\n4,4,7\n";
    std::fs::write(dir.join("areas.csv"), csv).unwrap();
    let mut home = Session::new(Project::default());
    add_csv(&mut home, csv);
    for name in ["areas.geojson", "areas.gpkg", "areas.shp"] {
        home.run("share.exportLayer", &json!({"layer": "cbs", "path": dir.join(name)})).unwrap();
    }
    home.run("share.exportLayer", &json!({"layer": "cbs", "path": dir.join("areas.parquet")})).unwrap();
    // A GeoPackage's attribute table, a standalone table when added.
    home.run("layer.addDataText", &json!({"fileName": "rows.csv", "text": "name,v\na,-99997\nb,-99997\nc,-99997\nd,7\n"})).unwrap();
    home.run("share.exportTable", &json!({"table": "rows", "path": dir.join("rows.gpkg")})).unwrap();
    let uploaded = |name: &str| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(std::fs::read(dir.join(name)).unwrap())
    };
    for name in ["areas.csv", "areas.geojson", "areas.gpkg", "areas.shp", "areas.parquet", "rows.gpkg", "uploaded", "uploaded table"] {
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let (command, params) = match name {
            "uploaded" => ("layer.addDataBytes", json!({"fileName": "areas.parquet", "data": uploaded("areas.parquet"), "stream": false})),
            "uploaded table" => ("layer.addDataBytes", json!({"fileName": "rows.gpkg", "data": uploaded("rows.gpkg")})),
            _ => ("layer.addData", json!({"path": dir.join(name), "stream": false})),
        };
        let read = read_ahead(&mut s, command, &params).unwrap();
        assert!(read.reads(), "{name}");
        let read = read.run(&Control::new()).unwrap();
        let looks = rustgis_data::missing_codes::looks();
        read_land(&mut s, read).unwrap();
        assert_eq!(s.project.tables.len(), usize::from(matches!(name, "rows.gpkg" | "uploaded table")), "{name}");
        assert_eq!(rustgis_data::missing_codes::looks(), looks, "{name} was looked through as it landed");
        let said = codes(&s, mark);
        assert!(said.len() == 1 && said[0].contains("-99997 in 'v' (3 rows)"), "{name}: {said:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
