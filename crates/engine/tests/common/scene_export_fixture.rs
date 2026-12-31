use rustgis_engine::Project;
use serde_json::{Value, json};

pub fn mesh_feature(geometry: Value, h: f64) -> Value {
    json!({"type": "Feature", "geometry": geometry, "properties": {"h": h}})
}

/// A session with one layer "Mesh" read from GeoJSON features.
pub fn mesh_session(features: Value) -> rustgis_engine::Session {
    let text = json!({"type": "FeatureCollection", "features": features}).to_string();
    let (ds, _) = rustgis_data::io::read_geojson(&text, "Mesh").unwrap();
    let mut s = super::common::new_session(Project::default());
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    s
}

pub fn square(x0: f64, clockwise: bool) -> Value {
    let mut ring = vec![[x0, 0.0], [x0 + 0.01, 0.0], [x0 + 0.01, 0.01], [x0, 0.01], [x0, 0.0]];
    if clockwise {
        ring.reverse();
    }
    json!({"type": "Polygon", "coordinates": [ring]})
}
