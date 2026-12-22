//! A GeoLibre tool told a WKT past the typed limit is refused, not run with a system not known. Its
//! own test binary: the custom-system table and the tool list are global to the process.

use rustgis_analysis::{Inputs, RasterInput};
use rustgis_data::Dataset;
use rustgis_data::raster::Crs;
use serde_json::json;

struct Nothing;

impl Inputs for Nothing {
    fn dataset(&self, _: &str) -> Option<&Dataset> {
        None
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
    fn raster(&self, _: &str) -> Option<RasterInput<'_>> {
        None
    }
}

fn custom_wkt(i: usize) -> String {
    let lon = 10.0 + i as f64 * 0.01;
    let fe = 500_000 + i * 10;
    format!(
        r#"PROJCS["Custom {i}",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",{lon}],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",{fe}],PARAMETER["false_northing",0],UNIT["metre",1]]"#
    )
}

#[test]
fn a_told_wkt_past_the_typed_limit_is_refused() {
    rustgis_geolibre::register();
    let manifest = json!([{"id": "grid_index_features", "display_name": "Grid Index Features", "category": "Vector", "params": [
        {"name": "epsg", "io_role": "option", "data_kind": "text", "schema": {"kind": "scalar", "scalar": "string"}},
        {"name": "output", "io_role": "output", "data_kind": "vector", "required": true, "schema": {"kind": "output"}}
    ]}]);
    assert_eq!(rustgis_geolibre::set_manifests(&manifest.to_string()), Ok(1));
    let spec = rustgis_analysis::tool("geolibre:grid_index_features").unwrap();
    let prepare = |epsg: &str| rustgis_geolibre::prepare(spec, &Nothing, &json!({"epsg": epsg}));
    for i in 0..256 {
        Crs::parse_typed(&custom_wkt(i)).unwrap_or_else(|e| panic!("typed WKT {i}: {e}"));
    }
    assert_eq!(prepare(&custom_wkt(256)).err().as_deref(), Some("Grid Index Features: too many coordinate systems typed as WKT"));
    // One already typed is used, and text that can't be read is still left to the runner.
    assert!(prepare(&custom_wkt(0)).is_ok());
    assert!(prepare("nothing").is_ok());
}
