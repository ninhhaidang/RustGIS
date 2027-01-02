//! Mesh export fixtures shared with the library-only STL size-cap test.

use super::{Project, Session, new_session};
use serde_json::{Value, json};

/// A session with one layer "Mesh" read from GeoJSON features.
pub fn mesh_session(features: Value) -> Session {
    let text = json!({"type": "FeatureCollection", "features": features}).to_string();
    let (ds, _) = rustgis_data::io::read_geojson(&text, "Mesh").unwrap();
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    s
}

pub fn mesh_feature(geometry: Value, h: f64) -> Value {
    json!({"type": "Feature", "geometry": geometry, "properties": {"h": h}})
}

/// Every geometry kind the 3D export handles: a polygon with a hole, a clockwise polygon, a line
/// and two points.
pub fn mixed_mesh_session() -> Session {
    mesh_session(json!([
        mesh_feature(
            json!({"type": "Polygon", "coordinates": [
                [[0.0, 0.0], [0.01, 0.0], [0.01, 0.01], [0.0, 0.01], [0.0, 0.0]],
                [[0.002, 0.002], [0.002, 0.004], [0.004, 0.004], [0.004, 0.002], [0.002, 0.002]]]}),
            30.0
        ),
        mesh_feature(
            json!({"type": "Polygon", "coordinates": [[[0.02, 0.0], [0.02, 0.01], [0.03, 0.01], [0.03, 0.0], [0.02, 0.0]]]}),
            10.0
        ),
        mesh_feature(json!({"type": "LineString", "coordinates": [[0.0, 0.02], [0.01, 0.02]]}), 5.0),
        mesh_feature(json!({"type": "MultiPoint", "coordinates": [[0.03, 0.02], [0.04, 0.02]]}), 20.0),
    ]))
}

/// The triangles of a binary STL: (normal, vertices).
pub fn stl_triangles(bytes: &[u8]) -> Vec<([f32; 3], [[f32; 3]; 3])> {
    let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
    assert_eq!(bytes.len(), 84 + 50 * count);
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    (0..count)
        .map(|i| {
            let o = 84 + 50 * i;
            let v = |k: usize| [f(o + 12 * k), f(o + 12 * k + 4), f(o + 12 * k + 8)];
            assert_eq!(&bytes[o + 48..o + 50], &[0, 0]);
            (v(0), [v(1), v(2), v(3)])
        })
        .collect()
}
