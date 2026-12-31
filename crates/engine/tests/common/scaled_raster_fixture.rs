use super::Session;

/// Draws the map as the app does each frame (the view over the example files), until `landed`
/// or 20 seconds, then a few frames more: what lands is said on the frame it lands, and never again.
/// A cloud-optimised GeoTIFF tile layer shown asks for its header, as drawing its tiles does.
pub fn draw_until(s: &mut Session, landed: impl Fn(&Session) -> bool) {
    use std::time::Duration;
    let view = rustgis_geom::Extent::new(10.0, 45.0, 11.0, 46.0);
    let draw = |s: &mut Session| {
        rustgis_render::rustgis_tiles::cache::wait(Duration::from_millis(50));
        s.read_in_place_again();
        s.map_mut().sync_sources(&view, 1000.0, false);
        for t in s.map().tiles.iter().filter(|t| t.draws() && t.opacity > 0.0 && t.kind == rustgis_map::tiles::TileKind::Cog) {
            let _ = rustgis_render::rustgis_tiles::cog::info(&t.url);
        }
        s.notice_landed_rasters();
    };
    let start = std::time::Instant::now();
    while !landed(s) && start.elapsed() < Duration::from_secs(20) {
        draw(s);
    }
    for _ in 0..3 {
        draw(s);
    }
}

/// A 2 × 2 GeoTIFF of `values` near 43° W, 21° S (no-data -9999) in `dir`, named `name`, with a
/// `.aux.xml` sidecar giving band 1 a scale of 0.1, as WaPOR's files give theirs (#3882).
pub fn scaled_tiff(dir: &std::path::Path, name: &str, values: [f32; 4]) -> std::path::PathBuf {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: -43.0, origin_y: -20.7, pixel_width: 0.1, pixel_height: -0.1 };
    let r = Raster::new(name, 2, 2, vec![values.to_vec()], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Int16").unwrap();
    let path = dir.join(format!("{name}.tif"));
    std::fs::write(&path, geotiff::write(&r, 0).unwrap()).unwrap();
    std::fs::write(
        dir.join(format!("{name}.tif.aux.xml")),
        r#"<PAMDataset><PAMRasterBand band="1"><Scale>0.1</Scale></PAMRasterBand></PAMDataset>"#,
    )
    .unwrap();
    path
}
