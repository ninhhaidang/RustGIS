//! Rasters the tests of this crate, and of the crates over it, draw and read layouts from (#2863).

use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_geom::Coord;

/// A one-band grid in `crs` of `cols` × `rows` square cells of `cell`, its top-left corner at
/// `(x0, y0)`, each cell `z` of its centre's x and y, or the reason it can't be made.
pub fn grid(
    crs: Crs,
    (x0, y0): (f64, f64),
    cell: f64,
    (cols, rows): (usize, usize),
    z: impl Fn(f64, f64) -> f64,
) -> Result<Raster, String> {
    let data = (0..rows * cols).map(|i| z(x0 + ((i % cols) as f64 + 0.5) * cell, y0 - ((i / cols) as f64 + 0.5) * cell) as f32).collect();
    let gt = GeoTransform { origin_x: x0, origin_y: y0, pixel_width: cell, pixel_height: -cell };
    Raster::new("dem", cols as u32, rows as u32, vec![data], gt, crs, None, ColorHint::Gray, "Float32").map_err(|e| e.to_string())
}

/// The Mantiqueira's [`grid`] of #2863: 30 m in UTM 23S, 48 × 30 km round (-44.715, -22.412),
/// where a 186 × 112 mm frame at 1:200,000 shows the Agulhas Negras; `z` of easting and northing.
pub fn mantiqueira(z: impl Fn(f64, f64) -> f64) -> Result<Raster, String> {
    let crs = Crs::from_epsg(31983).ok_or("no UTM 23S")?;
    let to = crs.transformer().map_err(|e| e.to_string())?;
    let mid = to.from_lonlat(Coord::new(-44.715, -22.412)).ok_or("the centre off UTM 23S")?;
    let cell = 30.0;
    let (x0, y0) = (((mid.x - 24_000.0) / cell).round() * cell, ((mid.y + 15_000.0) / cell).round() * cell);
    grid(crs, (x0, y0), cell, (1600, 1000), z)
}

/// Runs `run` with drawings on this thread held to `bytes` rather than to
/// [`crate::vector::MAX_COST`], which a test's map doesn't reach.
pub fn with_drawing_limit<T>(bytes: usize, run: impl FnOnce() -> T) -> T {
    struct Back(Option<usize>);
    impl Drop for Back {
        fn drop(&mut self) {
            crate::vector::TEST_MAX_COST.with(|limit| limit.set(self.0));
        }
    }
    let _back = Back(crate::vector::TEST_MAX_COST.with(|limit| limit.replace(Some(bytes))));
    run()
}
