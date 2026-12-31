//! Layer fixtures used by both unit and integration tests.

use super::{Session, raster_fixture::utm_tiff_b64, world};
use serde_json::json;

/// A FlatGeobuf of a grid of points over the world (`n` × `n`), numbered.
pub fn grid_fgb(name: &str, n: usize) -> std::path::PathBuf {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("i", FieldType::Integer), Field::new("x", FieldType::Double)]);
    for i in 0..n {
        for j in 0..n {
            let c = Coord::new(-179.0 + 358.0 * i as f64 / (n - 1) as f64, -80.0 + 160.0 * j as f64 / (n - 1) as f64);
            ds.push(Some(Geometry::Point(c)), vec![V::Int((i * n + j) as i64), V::Float(c.x)]);
        }
    }
    let p = std::env::temp_dir().join(format!("rustgis-engine-{}-{name}.fgb", std::process::id()));
    rustgis_data::io::write_path(&ds, &p).unwrap();
    p
}

/// A view of a lon/lat box, 800 × 600 points.
pub fn view_of(s: &mut Session, e: rustgis_geom::Extent) -> rustgis_render::View {
    s.view_size = (800.0, 600.0);
    s.zoom_to(&e);
    rustgis_render::View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false }
}

pub fn with_raster() -> Session {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": utm_tiff_b64()})).unwrap();
    s
}

/// The sample world with a streamed layer active.
pub fn with_streamed(path: &std::path::Path) -> Session {
    let mut s = world();
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "Streamed"})).unwrap();
    s
}

/// A layer of three polygons in Unique Values classes "a", "b" and "c", with a point too when
/// `mixed` (No Fill then overrides the polygons' fills instead of the symbols').
pub fn no_fill_layer(mut s: Session, mixed: bool) -> (Session, u32) {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    let mut ds = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("kind", FieldType::Text)]);
    for (i, kind) in ["a", "b", "c"].into_iter().enumerate() {
        let x = i as f64 * 2.0;
        let ring = vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0), Coord::new(x + 1.0, 1.0), Coord::new(x, 0.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Attr::Text(kind.into())]);
    }
    if mixed {
        ds.push(Some(Geometry::Point(Coord::new(10.0, 0.5))), vec![Attr::Text("a".into())]);
    }
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    s.run("layer.symbology", &json!({"type": "unique", "field": "kind"})).unwrap();
    (s, id)
}
