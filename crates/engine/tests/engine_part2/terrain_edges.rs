//! `raster.function`'s slope, aspect and hillshade take `"computeEdges": false` to leave cells
//! beside no-data or the raster's edge empty, as `gdaldem` does by default (#5520). The default
//! still computes them from clamped or centre-filled neighbours and says so.

use super::common::new_session;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use serde_json::{Value, json};

use rustgis_engine::{Project, Session};

/// A 7 × 7 plane rising east and south, its centre cell no-data.
fn dem() -> Raster {
    let (w, h) = (7u32, 7u32);
    let mut cells: Vec<f32> = (0..w * h).map(|i| (i % w) as f32 * 3.0 + (i / w) as f32 * 5.0).collect();
    cells[24] = -9999.0;
    let gt = GeoTransform { origin_x: 0.0, origin_y: 7.0, pixel_width: 0.001, pixel_height: -0.001 };
    Raster::new("dem", w, h, vec![cells], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap()
}

/// Runs `cmd` with `params` on `dem` and returns `(output pixels, notices)`.
fn run_pixels_and_notes(dem: Raster, cmd: &str, params: Value, out_name: &str) -> (Vec<f32>, Vec<(String, Option<LossCode>)>) {
    let mut s = new_session(Project::default());
    let name = dem.name.clone();
    s.map_mut().add_raster(&name, rustgis_map::raster::RasterLayer::from_path(dem, "dem.tif"));
    let mark = s.notice_mark();
    s.run(cmd, &params).unwrap();
    let notes = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    let pixels =
        s.map().layer_by_name(out_name).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data.clone();
    (pixels, notes)
}

/// Whether cell `i` of [`dem`]'s 7 × 7 output is one `computeEdges: false` leaves empty: the
/// boundary ring or the centre no-data cell's 3 × 3 neighbourhood.
fn edge_cell(i: usize) -> bool {
    let (col, row) = (i % 7, i / 7);
    col == 0 || row == 0 || col == 6 || row == 6 || (2..=4).contains(&col) && (2..=4).contains(&row)
}

/// `pixels` has no-data exactly on [`edge_cell`]s, `empty` being the output's no-data value
/// (`rustgis_analysis::rasterops::NODATA` for slope and aspect, 0 for a hillshade's bytes).
fn edge_cells_empty(pixels: &[f32], empty: f32) -> bool {
    (0..49).all(|i| (pixels[i] == empty) == edge_cell(i))
}

#[test]
fn slope_leaves_cells_beside_nodata_and_the_edge_empty_when_asked() {
    let (computed, notes) =
        run_pixels_and_notes(dem(), "raster.function", json!({"layer": "dem", "function": "slope", "name": "out"}), "out");
    assert!(notes.iter().any(|(t, _)| t.contains("clamped boundary") && t.contains("centre height")), "{notes:?}");
    // The sampled cells are computed, not NaN/infinite or the empty sentinel (also finite).
    assert!(
        computed[0].is_finite()
            && computed[16].is_finite()
            && computed[0] != rustgis_analysis::rasterops::NODATA
            && computed[16] != rustgis_analysis::rasterops::NODATA
            && computed[24] == rustgis_analysis::rasterops::NODATA,
        "{computed:?}"
    );

    let (empty, notes) = run_pixels_and_notes(
        dem(),
        "raster.function",
        json!({"layer": "dem", "function": "slope", "computeEdges": false, "name": "out"}),
        "out",
    );
    assert!(!notes.iter().any(|(t, _)| t.contains("clamped boundary") || t.contains("centre height")), "{notes:?}");
    assert!(edge_cells_empty(&empty, rustgis_analysis::rasterops::NODATA), "{empty:?}");
    // A cell with a whole valid window gives the computed slope, bit for bit.
    for i in 0..49 {
        if !edge_cell(i) {
            assert_eq!(empty[i].to_bits(), computed[i].to_bits(), "cell {i}");
        }
    }
}

#[test]
fn aspect_and_hillshade_take_the_same_option() {
    for function in ["aspect", "hillshade"] {
        let params = |edges: bool| {
            let mut p = json!({"layer": "dem", "function": function, "name": "out"});
            if !edges {
                p["computeEdges"] = json!(false);
            }
            p
        };
        let (computed, _) = run_pixels_and_notes(dem(), "raster.function", params(true), "out");
        let (empty, notes) = run_pixels_and_notes(dem(), "raster.function", params(false), "out");
        // A hillshade's no-data is 0: its computed cells are whole numbers 1–255.
        let empty_value = if function == "hillshade" { 0.0 } else { rustgis_analysis::rasterops::NODATA };
        assert!(edge_cells_empty(&empty, empty_value), "{function}: {empty:?}");
        assert!(!notes.iter().any(|(t, _)| t.contains("clamped boundary") || t.contains("centre height")), "{function}: {notes:?}");
        // The sampled cells are computed, not the empty sentinel (also finite).
        assert!(
            computed[0].is_finite() && computed[16].is_finite() && computed[0] != empty_value && computed[16] != empty_value,
            "{function}: {computed:?}"
        );
    }
}

#[test]
fn a_chain_step_leaves_edge_cells_empty_too() {
    let (empty, notes) = run_pixels_and_notes(
        dem(),
        "raster.functionChain",
        json!({"layer": "dem", "steps": [{"function": "slope", "computeEdges": false}], "name": "out"}),
        "out",
    );
    assert!(edge_cells_empty(&empty, rustgis_analysis::rasterops::NODATA), "{empty:?}");
    assert!(!notes.iter().any(|(t, _)| t.contains("clamped boundary") || t.contains("centre height")), "{notes:?}");
}

#[test]
fn unreadable_compute_edges_is_noticed_on_function_and_chain() {
    let empty_value = rustgis_analysis::rasterops::NODATA;
    // Unrecognized text is read as false and noticed, matching other boolean parameters (#1600).
    let (pixels, notes) = run_pixels_and_notes(
        dem(),
        "raster.function",
        json!({"layer": "dem", "function": "slope", "computeEdges": "maybe", "name": "out"}),
        "out",
    );
    assert!(notes.iter().any(|(t, _)| t.contains("computeEdges = \"maybe\" (read as false)")), "{notes:?}");
    assert!(edge_cells_empty(&pixels, empty_value), "{pixels:?}");

    // Non-boolean numbers are ignored (keeping the default true) and noticed.
    let (pixels, notes) = run_pixels_and_notes(
        dem(),
        "raster.function",
        json!({"layer": "dem", "function": "slope", "computeEdges": 2, "name": "out"}),
        "out",
    );
    assert!(notes.iter().any(|(t, _)| t.contains("computeEdges = 2 (ignored)")), "{notes:?}");
    assert!(pixels[0].is_finite() && pixels[0] != empty_value && pixels[16].is_finite() && pixels[16] != empty_value);

    // Same through raster.functionChain.
    let (pixels, notes) = run_pixels_and_notes(
        dem(),
        "raster.functionChain",
        json!({"layer": "dem", "steps": [{"function": "slope", "computeEdges": "maybe"}], "name": "out"}),
        "out",
    );
    assert!(notes.iter().any(|(t, _)| t.contains("computeEdges = \"maybe\" (read as false)")), "{notes:?}");
    assert!(edge_cells_empty(&pixels, empty_value), "{pixels:?}");
}

/// Starting a terrain function or chain on a background thread settles `computeEdges` on the
/// command thread so unreadable values are still noticed (#1600), while non-terrain functions
/// say nothing about it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn background_terrain_function_says_unread_compute_edges() {
    use rustgis_engine::cmd::workflows::raster_start;

    let mut s = new_session(Project::default());
    s.map_mut().add_raster("dem", rustgis_map::raster::RasterLayer::from_path(dem(), "dem.tif"));
    let said = |s: &Session| s.notices.iter().filter(|n| n.text.contains("computeEdges = \"auto\" (read as false)")).count();

    s.run("raster.function", &json!({"layer": "dem", "function": "remap", "ranges": [[0, 100, 1]], "computeEdges": "auto"})).unwrap();
    assert_eq!(said(&s), 0, "remap does not read computeEdges");

    let p = json!({"layer": "dem", "function": "slope", "computeEdges": "auto"});
    raster_start(&mut s, "raster.function", &p).unwrap();
    assert_eq!(said(&s), 1, "{:?}", s.notices.last());

    let chain = json!({
        "layer": "dem",
        "steps": [
            {"function": "remap", "ranges": [[0, 100, 1]], "computeEdges": "auto"},
            {"function": "hillshade", "computeEdges": "auto"}
        ]
    });
    raster_start(&mut s, "raster.functionChain", &chain).unwrap();
    assert_eq!(said(&s), 2, "{:?}", s.notices.last());
}
