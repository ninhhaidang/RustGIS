//! A layer whose source says each polygon lies on the left of its rings (`polygon_on_left`,
//! #1354): a ring that loops around a pole then encloses the side on its left, in the tools and the
//! measures, where otherwise it encloses its smaller side. The flag is saved with the layer,
//! requiring `polygon-on-left`, and the ring itself is kept as it was read.

use serde_json::{Value, json};

use crate::project::ALL_PARTS;
use crate::{Project, Session};

const FIXTURE: &str = include_str!("../../../../schema/fixtures/polygon_on_left.rgis");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

/// The area (km²) Calculate Geometry Attributes gives the fixture's loop, and whether Spatial Join
/// finds a point on the equator in it.
fn area_and_equator(p: Project) -> (f64, bool) {
    let mut s = Session::new(p);
    let mut pts = rustgis_data::Dataset::new("pts", rustgis_data::GeometryType::Point, vec![]);
    pts.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 0.0))), vec![]);
    s.map_mut().add_dataset(pts);
    s.run("gp.run", &json!({"tool": "calculateGeometry", "params": {"input": "Caps", "output": "Measured"}})).unwrap();
    // Calculate Geometry Attributes adds its fields to the layer itself, or to the output named.
    let measured = &s.map().layer_by_name("Measured").or_else(|| s.map().layer_by_name("Caps")).unwrap().dataset;
    let area = measured.features.value(0, measured.field_index("area_km2").unwrap()).as_f64().unwrap();
    // The attribute table's Calculate Geometry reads the same side.
    s.run("edit.enable", &json!({"on": true})).unwrap();
    let table = json!({"layer": "Caps", "field": "a", "create": true, "property": "area", "unit": "km2", "scope": "all"});
    s.run("edit.calculateGeometry", &table).unwrap();
    let caps = &s.map().layer_by_name("Caps").unwrap().dataset;
    let in_table = caps.value(0, caps.field_index("a").unwrap()).as_f64().unwrap();
    assert!((in_table / area - 1.0).abs() < 1e-9, "{in_table} vs {area}");
    s.run("gp.run", &json!({"tool": "spatialJoin", "params": {"target": "pts", "join": "Caps", "output": "Joined"}})).unwrap();
    let joined = &s.map().layer_by_name("Joined").unwrap().dataset;
    let count = joined.field_index("join_count").map(|f| joined.features.value(0, f).as_f64().unwrap_or(0.0));
    (area, count.unwrap_or(0.0) > 0.0)
}

/// The fixture's ring runs west along 80° N: its left is everything south of the parallel, which
/// the tools and the measures read, and the project saves the flag again with what it requires.
/// Without the flag, the same ring is the Arctic cap north of 80° N, its smaller side.
#[test]
fn the_fixture_reads_its_loop_on_the_left_and_saves_the_flag() {
    let mut p = Project::from_json(FIXTURE).unwrap();
    assert!(p.take_read_notices(&ALL_PARTS).is_empty());
    assert!(p.maps[0].layers[0].dataset.polygon_on_left);
    assert!(p.required_capabilities().contains(&"polygon-on-left"));
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(saved["maps"][0]["layers"][0]["dataset"]["polygon_on_left"], json!(true));
    assert!(saved["requires"].as_array().unwrap().contains(&json!("polygon-on-left")));
    // The ring is saved as it was read: the loop, not the polygon the tools read it as.
    assert_eq!(
        saved["maps"][0]["layers"][0]["dataset"]["features"][0]["geometry"],
        fixture()["maps"][0]["layers"][0]["dataset"]["features"][0]["geometry"]
    );
    let again = Project::from_json(&saved.to_string()).unwrap();
    assert!(again.maps[0].layers[0].dataset.polygon_on_left);

    let earth_km2 = 510_065_621.724;
    let (left, equator) = area_and_equator(Project::from_json(FIXTURE).unwrap());
    assert!(left > earth_km2 * 0.9 && left < earth_km2, "{left}");
    assert!(equator);

    let mut text = fixture();
    text["maps"][0]["layers"][0]["dataset"].as_object_mut().unwrap().remove("polygon_on_left");
    text["requires"] = json!([]);
    let p = Project::from_json(&text.to_string()).unwrap();
    assert!(!p.required_capabilities().contains(&"polygon-on-left"));
    let saved = serde_json::to_value(&p).unwrap();
    assert!(saved["maps"][0]["layers"][0]["dataset"].get("polygon_on_left").is_none());
    let (smaller, equator) = area_and_equator(p);
    assert!(((smaller + left) / earth_km2 - 1.0).abs() < 1e-6, "{smaller} + {left}");
    assert!(!equator);
}
