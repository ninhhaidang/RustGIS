//! The memory limits of a phone (`rustgis_data::memory::set_phone`), in a test binary of its own:
//! the setting is the whole process's.

use std::sync::atomic::{AtomicU64, Ordering};

use rustgis_analysis::georef::{self, Gcp, Kind};
use rustgis_analysis::max_buffer_bytes;
use rustgis_analysis::warp::{self, Grid, Options, Resampling};
use rustgis_data::memory;
use rustgis_data::raster::{self, ColorHint, Crs, GeoTransform, Raster};

static FREE: AtomicU64 = AtomicU64::new(1 << 30);

#[test]
fn a_phones_limits_follow_what_its_system_allows_and_has_free() {
    let allowed: u64 = 1536 << 20;
    assert!(memory::set_phone(allowed, || Some(FREE.load(Ordering::Relaxed))));
    assert!(!memory::set_phone(8 << 30, || None), "said once");
    assert_eq!((memory::physical(), memory::source()), (Some(allowed), "phone"));

    // 1 GiB free: a quarter of what is allowed, where the desktop's floors would ask for more.
    assert!(raster::SAMPLES_FLOOR as u64 * 8 > allowed / 4);
    assert_eq!(raster::max_samples() as u64 * 8, allowed / 4);
    assert_eq!(max_buffer_bytes() as u64, allowed / 4);
    assert_eq!(memory::undo_history() as u64, allowed / 4);

    // What a job holds, such as a warp's output under way, comes off the next warp's limit
    // (#6156): a grid of 42 million samples, within the limit otherwise, is refused.
    let held = memory::Holding::of(memory::usable(Some(allowed)).unwrap() - (64 << 20));
    assert_eq!(raster::max_samples(), raster::BROWSER_SAMPLES);
    let refused = warp_of_6500_cells_a_side().unwrap_err();
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&refused), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
    assert!(refused.contains("Memory limit: 32000000 samples"), "{refused}");
    drop(held);
    assert_eq!(raster::max_samples() as u64 * 8, allowed / 4);

    // 300 MiB free, asked again: little is left past what is kept for drawing, so the limits are
    // the browser's floors.
    FREE.store(300 << 20, Ordering::Relaxed);
    assert_eq!(memory::available(), Some(300 << 20));
    assert_eq!(raster::max_samples(), raster::BROWSER_SAMPLES);
    assert_eq!(max_buffer_bytes(), 128 << 20);
    assert_eq!(memory::undo_history(), 256 << 20, "Undo follows what is free too");
    assert_eq!(memory::thread_scratch(), memory::SCRATCH_FLOOR);

    // A grid of 64 million cells, within the desktop's floor, is refused with the way out.
    let crs = Crs::from_epsg(3857).unwrap();
    let grid = |cell: f64| Grid::snapped(crs, [0.0, 0.0, 8000.0, 8000.0], (cell, cell), (0.0, 0.0));
    let refused = grid(1.0).unwrap_err();
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&refused), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
    assert!(refused.contains("Memory limit: 32000000 cells"), "{refused}");
    assert!(refused.contains("larger cell size or a smaller extent"), "{refused}");
    assert_eq!(grid(2.0).map(|g| (g.width, g.height)), Ok((4000, 4000)));
}

/// A 100 × 100 scan warped with cells that make its grid 6500 × 6500.
fn warp_of_6500_cells_a_side() -> Result<Raster, String> {
    let gt = GeoTransform { origin_x: 0.0, origin_y: 100.0, pixel_width: 1.0, pixel_height: -1.0 };
    let data = vec![vec![1.0; 100 * 100]];
    let scan = Raster::new("scan", 100, 100, data, gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let points: Vec<Gcp> = [(0.0, 0.0), (100.0, 0.0), (0.0, 100.0), (100.0, 100.0)]
        .iter()
        .map(|&(col, row)| Gcp { col, row, x: 500_000.0 + 65.0 * col, y: 4_000_000.0 - 65.0 * row, on: true })
        .collect();
    let fit = georef::fit(Kind::Affine, &points).unwrap();
    let crs = Crs::from_epsg(32613).unwrap();
    warp::warp(&scan, &fit, &Options { crs, points_crs: crs, resampling: Resampling::Nearest, cell: Some(1.0), name: "w".into() })
}
