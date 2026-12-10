//! A tool that works in its input's own system gives its output that system for export (#4190):
//! Buffer, Minimum Bounding Geometry, Feature To Point, Simplify and Dissolve on a layer read in
//! EPSG:32616, exported to a Shapefile with no `crs`, are written, and read back, in EPSG:32616,
//! not in EPSG:4326.

use crate::Session;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value, raster::Crs};
use rustgis_geom::Coord;
use serde_json::json;

/// A folder removed however the test ends.
struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_tool_output_exports_in_its_inputs_system() {
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-tool-output-systems-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();
    let utm = Crs::Epsg(32616);
    let c = Coord::new;
    let mut fields = Dataset::new("fields", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    fields.push(
        Some(Geometry::Polygon(vec![vec![vec![c(-87.2, 14.9), c(-87.0, 14.9), c(-87.0, 15.1), c(-87.2, 15.1), c(-87.2, 14.9)]]])),
        vec![Value::Text("a".into())],
    );
    fields.hold_as(utm, Some(utm)).unwrap();
    let mut s = Session::new(crate::Project::default());
    crate::cmd::layer::add_dataset(&mut s, fields);

    for (tool, params) in [
        ("buffer", json!({"input": "fields", "distance": 0.5})),
        ("convexHull", json!({"input": "fields"})),
        ("featureToPoint", json!({"input": "fields"})),
        ("simplify", json!({"input": "fields", "tolerance": 0.01})),
        ("dissolve", json!({"input": "fields"})),
    ] {
        let mut params = params;
        params["output"] = json!(format!("{tool}_out"));
        s.run("gp.run", &json!({"tool": tool, "params": params})).unwrap_or_else(|e| panic!("{tool}: {e}"));
        let name = format!("{tool}_out");
        let made = s.map().layer_by_name(&name).unwrap_or_else(|| panic!("{tool}: no layer {name}"));
        let held = (made.dataset.crs, made.dataset.coord_crs());
        let path = dir.0.join(format!("{tool}.shp"));
        s.run("share.exportLayer", &json!({"layer": name, "path": path})).unwrap_or_else(|e| panic!("{tool}: {e}"));
        s.run("layer.addData", &json!({"path": path, "name": format!("{tool}_back")})).unwrap_or_else(|e| panic!("{tool}: {e}"));
        let back = s.map().layer_by_name(&format!("{tool}_back")).unwrap_or_else(|| panic!("{tool}: not read back"));
        let back = (back.dataset.crs, back.dataset.coord_crs());
        assert_eq!(back, (Some(utm), utm), "{tool}: an export with no crs is written in its input's system");
        assert_eq!(held, (Some(utm), utm), "{tool}: its own system, and where it is held");
    }
}
