//! `share.exportLayer` with `"xy"`: an Excel file of a point layer has each point's longitude and
//! latitude in two columns (#6396).

use rustgis_data::loss::LossCode;
use rustgis_data::raster::Crs;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Shape, Value as Cell, Zm, sheets};
use rustgis_engine::Session;
use serde_json::{Value, json};

use crate::common::{new_session, temp_dir::Dir};

/// A map with wells in UTM 32 N, one on its central meridian at the equator (9° E, 0° N) with a
/// height and one 100 km north of it; and a road.
fn session() -> Session {
    let mut s = new_session(Default::default());
    let mut wells = Dataset::new("Wells", GeometryType::Point, vec![Field::new("code", FieldType::Text)]);
    wells.crs = Crs::from_epsg(32632);
    wells.held_in = Crs::from_epsg(32632).unwrap();
    let first = Shape::with_zm(Geometry::Point(Coord::new(500_000.0, 0.0)), Zm::new(Some(vec![12.0]), None).unwrap()).unwrap();
    wells.push_shape(Some(first), vec![Cell::Text("0123".into())]);
    wells.push(Some(Geometry::Point(Coord::new(500_000.0, 100_000.0))), vec![Cell::Text("b".into())]);
    s.map_mut().add_dataset(wells);
    let mut roads = Dataset::new("Roads", GeometryType::Polyline, Vec::new());
    roads.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]])), Vec::new());
    s.map_mut().add_dataset(roads);
    s.map_mut().add_dataset(Dataset::new("Untyped", GeometryType::None, Vec::new()));
    s
}

fn codes(s: &Session, mark: u64) -> Vec<(Option<LossCode>, String)> {
    s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect()
}

#[test]
fn an_excel_file_of_points_has_their_longitude_and_latitude() {
    let dir = Dir::new("xlsx-places");
    let path = dir.0.join("wells.xlsx");
    let mut s = session();
    let mark = s.notice_mark();
    let answer = s.run("share.exportLayer", &json!({"layer": "Wells", "path": path, "xy": true})).unwrap();
    assert_eq!((answer["features"].clone(), answer["crs"].clone()), (json!(2), json!("EPSG:4326")), "{answer}");
    let back = sheets::read(&std::fs::read(&path).unwrap(), "wells", None, &Default::default()).unwrap().0;
    let cell = |row: usize, name: &str| back.value(row, back.field_index(name).unwrap()).to_value();
    let number = |row: usize, name: &str| match cell(row, name) {
        Cell::Float(v) => v,
        Cell::Int(v) => v as f64,
        other => panic!("{name}: {other:?}"),
    };
    assert!((number(0, "longitude") - 9.0).abs() < 1e-9 && number(0, "latitude").abs() < 1e-9);
    // 100 km along the meridian, 0.9996 to scale: 0.9047° of latitude.
    assert!((number(1, "latitude") - 0.9047).abs() < 1e-3, "{}", number(1, "latitude"));
    assert_eq!(cell(0, "code"), Cell::Text("0123".into()));
    // The places are written, so only the height is said to be left out.
    let said = codes(&s, mark);
    assert!(!said.iter().any(|(code, _)| *code == Some(LossCode::DroppedGeometry)), "{said:?}");
    assert_eq!(said.iter().filter(|(code, _)| *code == Some(LossCode::DroppedZm)).count(), 1, "{said:?}");
    // Without the option, the sheet has the attributes alone and says so.
    let plain = dir.0.join("plain.xlsx");
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "Wells", "path": plain, "xy": false})).unwrap();
    let back = sheets::read(&std::fs::read(&plain).unwrap(), "plain", None, &Default::default()).unwrap().0;
    assert_eq!(back.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["code"]);
    assert!(codes(&s, mark).iter().any(|(code, _)| *code == Some(LossCode::DroppedGeometry)));
}

#[test]
fn the_option_is_refused_where_it_has_no_meaning() {
    let dir = Dir::new("xlsx-refused");
    let mut s = session();
    let mut refused = |layer: &str, file: &str, more: Value, why: &str| {
        let path = dir.0.join(file);
        let mut p = json!({"layer": layer, "path": path, "xy": true});
        p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let error = s.run("share.exportLayer", &p).unwrap_err();
        assert!(error.contains(why), "{error}");
        assert!(!path.exists());
    };
    refused("Roads", "roads.xlsx", json!({}), "xy is for a point layer");
    refused("Untyped", "untyped.xlsx", json!({}), "xy is for a point layer");
    refused("Wells", "wells.csv", json!({}), "xy is for an Excel file");
    refused("Wells", "wells.xlsx", json!({"crs": "EPSG:3857"}), "\"crs\" doesn't apply");
    refused("Wells", "wells.xlsx", json!({"xy": "yes"}), "xy must be true or false");
}
