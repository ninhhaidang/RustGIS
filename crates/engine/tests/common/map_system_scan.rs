use rustgis_engine::Session;
use serde_json::Value;

/// A 100 × 80 scan whose value is `ramp(col, row)` (so a bilinear warp reproduces it exactly), with
/// a bright pixel at (50, 40), added as a layer with a placeholder position.
pub fn scan_layer(s: &mut Session, name: &str) -> (fn(f64, f64) -> f32, (f64, f64)) {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    fn ramp(c: f64, r: f64) -> f32 {
        (c * 2.0 + r * 0.5) as f32
    }
    let (w, h) = (100u32, 80u32);
    let mut z: Vec<f32> = (0..w * h).map(|i| ramp(f64::from(i % w) + 0.5, f64::from(i / w) + 0.5)).collect();
    z[(40 * w + 50) as usize] = 5000.0;
    let gt = GeoTransform { origin_x: 0.0, origin_y: 80.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new(name, w, h, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let bytes = geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(s, name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes)).unwrap();
    (ramp, (50.5, 40.5))
}

pub fn out_raster(s: &Session, v: &Value) -> std::sync::Arc<rustgis_data::raster::Raster> {
    let id = v["layer"].as_u64().unwrap() as u32;
    s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap()
}
