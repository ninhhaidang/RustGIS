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

/// A LAS 1.2 file of point format 0 in longitude/latitude: (x, y, z, class) per point.
pub fn las_bytes(points: &[(f64, f64, f64, u8)]) -> Vec<u8> {
    let mut b = vec![0u8; 227];
    b[0..4].copy_from_slice(b"LASF");
    b[24] = 1;
    b[25] = 2;
    b[94..96].copy_from_slice(&227u16.to_le_bytes());
    b[96..100].copy_from_slice(&227u32.to_le_bytes());
    b[105..107].copy_from_slice(&20u16.to_le_bytes());
    b[107..111].copy_from_slice(&(points.len() as u32).to_le_bytes());
    for k in 0..3 {
        b[131 + k * 8..139 + k * 8].copy_from_slice(&1e-6f64.to_le_bytes());
    }
    // max x, min x, max y, min y, max z, min z.
    for (at, v) in [(179, 11.0f64), (187, 10.0), (195, 51.0), (203, 50.0), (211, 400.0), (219, 300.0)] {
        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    for p in points {
        let mut r = [0u8; 20];
        for (k, v) in [p.0, p.1, p.2].iter().enumerate() {
            r[k * 4..k * 4 + 4].copy_from_slice(&((v / 1e-6).round() as i32).to_le_bytes());
        }
        r[14] = 0x09;
        r[15] = p.3;
        b.extend_from_slice(&r);
    }
    b
}

/// A tile-less PMTiles archive (an empty root directory) whose header gives these bounds
/// (west, south, east, north).
pub fn empty_pmtiles(bounds: [f64; 4]) -> Vec<u8> {
    let mut h = b"PMTiles".to_vec();
    h.push(3);
    // Root directory (one byte: no entries), no metadata, leaves or tiles.
    for v in [127u64, 1, 128, 0, 128, 0, 128, 0, 0, 0, 0] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    h.extend_from_slice(&[1, 1, 1, 1, 0, 6]); // clustered, no compression, vector tiles, zooms 0–6
    for v in bounds {
        h.extend_from_slice(&((v * 1e7) as i32).to_le_bytes());
    }
    h.extend_from_slice(&[0u8; 9]);
    h.push(0);
    h
}

pub fn area_review_fixture() -> (Session, u32) {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let c = Coord::new;
    let mut data = Dataset::new("Area review", GeometryType::Polygon, vec![Field::new("n", FieldType::Double)]);
    for (n, ring) in [
        (1.0, vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)]),
        (2.0, vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)]),
    ] {
        data.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Float(n)]);
    }
    let mut session = super::new_session(super::Project::default());
    let id = session.map_mut().add_dataset(data);
    (session, id)
}

/// A layer on a linked file whose fields `KEEP` and `keep` differ only by case (#3560).
#[cfg(not(target_arch = "wasm32"))]
pub fn case_folded_fixture(dir: &std::path::Path, keep_upper: rustgis_data::FieldType) -> (Session, u32, rustgis_data::Dataset) {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let mut data = Dataset::new("Folded", GeometryType::Point, vec![Field::new("KEEP", keep_upper), Field::new("keep", FieldType::Text)]);
    let number = |n: i64| if keep_upper == FieldType::Text { Value::Text(n.to_string()) } else { Value::Int(n) };
    data.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![number(0), Value::Text("1".into())]);
    data.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![number(1), Value::Text("0".into())]);
    let mut session = super::new_session(super::Project::default());
    let id = session.map_mut().add_dataset(data.clone());
    let layer = session.map_mut().layer_mut(id).unwrap();
    layer.labels.default.field.clear();
    std::fs::create_dir_all(dir).unwrap();
    let old = dir.join("old.fgb");
    std::fs::write(&old, rustgis_data::source::fgb::write(&layer.dataset).unwrap()).unwrap();
    let handle = rustgis_data::source::open_path(&old, None).unwrap();
    layer.source = Some(rustgis_map::source::SourceLayer::from_path(old.display().to_string(), None, handle));
    (session, id, data)
}
