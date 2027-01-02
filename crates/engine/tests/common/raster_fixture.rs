//! In-memory GeoTIFF fixtures for engine tests.

/// A 3-band 8×6 UTM 17N GeoTIFF near 81°W, 42°N, as base64.
pub fn utm_tiff_b64() -> String {
    static ENCODED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ENCODED
        .get_or_init(|| {
            use base64::Engine;
            use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
            let gt = GeoTransform { origin_x: 497_000.0, origin_y: 4_651_000.0, pixel_width: 500.0, pixel_height: -500.0 };
            let bands = (0..3).map(|b| (0..48).map(|i| ((i * 5 + b * 40) % 256) as f32).collect()).collect();
            let r = Raster::new("utm", 8, 6, bands, gt, Crs::from_epsg(32617).unwrap(), None, ColorHint::Rgb { alpha: false }, "UInt8")
                .unwrap();
            base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap())
        })
        .clone()
}

/// A 40×40 lon/lat DEM near (10°E, 45°N): a hill in the middle, with a wall to its east.
pub fn dem_b64() -> String {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.04, pixel_width: 0.001, pixel_height: -0.001 };
    let z: Vec<f32> = (0..1600)
        .map(|i| {
            let (c, r) = ((i % 40) as f32 - 20.0, (i / 40) as f32 - 20.0);
            let hill = 100.0 * (-(c * c + r * r) / 60.0).exp();
            if i % 40 == 30 { 400.0 } else { 200.0 + hill }
        })
        .collect();
    let r = Raster::new("dem", 40, 40, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap())
}

/// A 6 × 5 elevation model in UTM 23S, its cells listed in `holes` with no value (-9999), as a
/// GeoTIFF in base64.
pub fn dem_tiff_b64(holes: &[usize]) -> String {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 600_000.0, origin_y: 7_750_000.0, pixel_width: 30.0, pixel_height: -30.0 };
    let z = (0..30).map(|i| if holes.contains(&i) { -9999.0 } else { 800.0 + (i % 6) as f32 * 12.0 }).collect();
    let r = Raster::new("dem", 6, 5, vec![z], gt, Crs::from_epsg(32723).unwrap(), Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap())
}

/// A 6 × 5 elevation model like [`dem_tiff_b64`]'s, without a declared no-data, its first cell at
/// `corner` (an undeclared no-data, a depth, a height out of range), as a GeoTIFF in base64.
pub fn odd_dem_tiff_b64(corner: f32) -> String {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 600_000.0, origin_y: 7_750_000.0, pixel_width: 30.0, pixel_height: -30.0 };
    let z = (0..30).map(|i| if i == 0 { corner } else { 800.0 + (i % 6) as f32 * 12.0 }).collect();
    let r = Raster::new("dem", 6, 5, vec![z], gt, Crs::from_epsg(32723).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap())
}

/// A GRIB1 message of 88 octets: a 2 × 1 grid of 1° cells from 60° N, 10° E, its two values 16
/// bits each (R = 0, E = 0, D = 0).
#[cfg(not(target_arch = "wasm32"))]
pub fn grib1_message(a: u16, b: u16) -> Vec<u8> {
    let mut m = b"GRIB\0\0\x58\x01".to_vec();
    // Product definition (28 octets): a grid description follows, parameter 11 at the surface.
    m.extend([0, 0, 28, 2, 7, 96, 255, 0x80, 11, 105, 0, 2, 26, 11, 18, 6, 0, 1, 0, 0, 0, 0, 0, 0, 21, 0, 0, 0]);
    // Grid description (32 octets): latitude/longitude, 2 × 1, 60° N 10° E to 60° N 11° E, 1°.
    m.extend([0, 0, 32, 0, 255, 0, 0, 2, 0, 1, 0, 0xea, 0x60, 0, 0x27, 0x10, 0x80, 0, 0xea, 0x60, 0, 0x2a, 0xf8]);
    m.extend([0x03, 0xe8, 0x03, 0xe8, 0, 0, 0, 0, 0]);
    // Binary data (16 octets): 8 unused bits, 16 bits a value, one octet of padding.
    m.extend([0, 0, 16, 8, 0, 0, 0, 0, 0, 0, 16]);
    m.extend(a.to_be_bytes());
    m.extend(b.to_be_bytes());
    m.push(0);
    m.extend(b"7777");
    m
}

/// A three-band raster: water-like pixels on the left half, field-like on the right.
pub fn two_class_b64() -> String {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.04, pixel_width: 0.001, pixel_height: -0.001 };
    let band = |water: f32, field: f32| -> Vec<f32> {
        (0..1600).map(|i| if i % 40 < 20 { water + (i % 7) as f32 } else { field + (i % 5) as f32 }).collect()
    };
    let r = Raster::new(
        "scene",
        40,
        40,
        vec![band(20.0, 120.0), band(80.0, 30.0), band(140.0, 60.0)],
        gt,
        Crs::LonLat,
        None,
        ColorHint::Rgb { alpha: false },
        "UInt8",
    )
    .unwrap();
    base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap())
}

/// Returns the raster reported by a command run in an already-isolated session.
pub fn out_raster(s: &super::Session, v: &serde_json::Value) -> std::sync::Arc<rustgis_data::raster::Raster> {
    let id = v["layer"].as_u64().unwrap() as u32;
    s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap()
}
