//! Sessions used by both command tests and tests of internal state.

use super::{Session, cmd};
#[cfg(not(target_arch = "wasm32"))]
use serde_json::Value;
use serde_json::json;

/// Builds an offline fieldwork session. Callers must pass an already-isolated `Session`
/// (from `common::new_session`, or after `isolate()` / `isolate_plugins()`).
pub fn offline_field_session(mut s: Session, layers: &[&str], empty: bool) -> Session {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    use rustgis_geom::Coord;

    for name in layers.iter().rev() {
        let mut data = Dataset::new(
            *name,
            GeometryType::Point,
            vec![Field::new("name", FieldType::Text), Field::new("region", FieldType::Text), Field::new("population", FieldType::Integer)],
        );
        if !empty {
            data.push_next(
                Some(Geometry::Point(Coord::new(1.0, 1.0))),
                vec![Attr::Text("Original".into()), Attr::Text("North".into()), Attr::Int(10)],
            );
        }
        s.active_layer = Some(s.map_mut().add_dataset(data));
    }
    s.run("offline.download", &json!({"name": "Fieldwork", "extent": [0.0, 0.0, 2.0, 2.0]})).unwrap();
    s.run("offline.open", &json!({"name": "Fieldwork"})).unwrap();
    s
}

/// Small shared fixture for queued ranking, script replay and retained-reader regressions.
/// Callers must pass an already-isolated `Session` (from `common::new_session`, or after
/// `isolate()` / `isolate_plugins()`).
pub fn similar_lifecycle_session(mut s: Session) -> (Session, u32) {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let mut ds = Dataset::new("values", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for n in [0, 2, 10] {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(n as f64, 0.0))), vec![V::Int(n)]);
    }
    let id = cmd::layer::add_dataset(&mut s, ds);
    (s, id)
}

/// The two lines a task's or a notebook's run ahead is tested with: a Simulation, and a Find
/// Similar on the points it adds, which is refused on the window's thread unless its own answer is
/// taken too.
#[cfg(not(target_arch = "wasm32"))]
fn simulate_then_similar() -> [(&'static str, Value); 2] {
    [
        ("analysis.simulate", json!({"layer": "Countries", "count": 1, "name": "Dots"})),
        ("data.similar", json!({"layer": "Dots", "row": 0, "count": 2})),
    ]
}

/// The world with a task and a notebook of the user's own that each run [`simulate_then_similar`].
#[cfg(not(target_arch = "wasm32"))]
pub fn world_with_items(mut s: Session) -> Session {
    let steps: Vec<Value> =
        simulate_then_similar().iter().map(|(command, params)| json!({"title": command, "command": command, "params": params})).collect();
    s.run("task.new", &json!({"name": "Dots", "steps": steps})).unwrap();
    s.run("notebook.new", &json!({"name": "Dots"})).unwrap();
    let source = simulate_then_similar().map(|(command, params)| format!("{command} {params}")).join("\n");
    s.run("notebook.addCell", &json!({"source": source})).unwrap();
    s
}
