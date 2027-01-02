//! `map.exportBlock`'s `"cell"` (#3895) where a test reaches past the command: a file read in place,
//! a part at a time; the limit of points; elevation tiles. The rest is in `engine_part2`'s
//! `block_cell`.

use rustgis_data::loss::LossCode;
use rustgis_data::raster::{Crs, GeoTransform};
use serde_json::json;

use super::block_fixture::{BOX, CELL, block_over, dem, ground, lost, out, said, written};
use super::tiled_files::HeldWhole;
use super::world;

#[test]
fn a_spacing_too_fine_for_a_model_is_coarsened_and_said() {
    let mut s = block_over(&dem("cap", |c, _| c as f32), BOX, 50.0);
    let mark = s.notice_mark();
    let (at, answer) = ground(&mut s, "cap.glb", json!({"cell": 0.5}));
    let most = crate::cmd::block_ground::MAX_VERTICES;
    assert!(at.len() <= most && at.len() * 10 > most * 9, "{} vertices of {most}", at.len());
    let cell = answer["cell"].as_f64().unwrap();
    assert!(cell > 0.5, "{answer}");
    assert!(said(&s, mark, "finer than a model's") > 0, "{:?}", s.notices_since(mark));
    assert!(lost(&s, mark, LossCode::ApproximatedResolution) > 0);
    // A spacing within the limit says nothing of it.
    let mark = s.notice_mark();
    ground(&mut s, "within.glb", json!({"cell": CELL}));
    assert_eq!(said(&s, mark, "finer than a model's"), 0);
    assert_eq!(lost(&s, mark, LossCode::ApproximatedResolution), 0);
}

/// Alternating cells an overview averages away.
fn checks(c: u32, r: u32) -> f32 {
    if (c + r).is_multiple_of(2) { 200.0 } else { 100.0 }
}

/// The heights of the block over `extent` of the DEM at `path`, held whole or read in place.
#[cfg(not(target_arch = "wasm32"))]
fn heights(path: &str, extent: [f64; 4], cell: f64, in_place: bool, name: &str) -> (Vec<f32>, usize, (usize, usize)) {
    let _held = in_place.then(|| HeldWhole::at(1000));
    let mut s = block_over(path, extent, 50.0);
    let held = s.map().layer_by_name("dem").unwrap().raster.as_ref().unwrap();
    assert_eq!((held.tiled, held.preview_ok("its size").unwrap().overview.is_some()), (in_place, in_place), "{name}");
    let mark = s.notice_mark();
    let (at, answer) = ground(&mut s, name, json!({"cell": cell}));
    let side = |i: usize| answer["grid"][i].as_u64().unwrap() as usize;
    let lost = lost(&s, mark, LossCode::ApproximatedOverview);
    (at.iter().map(|p| p[1]).collect(), lost, (side(0), side(1)))
}

/// A file read in place is read at its full size, a part at a time: the same ground as of the
/// file held whole, whatever its system and where the box lies on it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_file_read_in_place_gives_its_full_heights() {
    const W: u32 = 1100;
    let metres = |crs: Crs, x: f64, y: f64| {
        let gt = GeoTransform { origin_x: x, origin_y: y, pixel_width: CELL, pixel_height: -CELL };
        written(&format!("full-{crs:?}"), (W, W), gt, crs, checks)
    };
    // Web Mercator, each vertex on a cell's centre: the checks themselves.
    let plane = metres(Crs::WebMercator, 0.0, f64::from(W) * CELL);
    let (at, lost, _) = heights(&plane, [9015.0, 9015.0, 14415.0, 14415.0], CELL, true, "full.glb");
    assert_eq!(lost, 0);
    for (i, h) in at.iter().enumerate() {
        let (c, r) = (300 + i as u32 % 181, 619 + i as u32 / 181);
        assert!((h - checks(c, r)).abs() < 0.5, "column {c}, row {r}: {h}");
    }
    // UTM 32 N, whose grid is turned from the box's, and a DEM round the Earth from 0 to 360°, its
    // seam inside the box: a part starts within half a cell east of it, 96 samples along.
    let utm = metres(Crs::Epsg(32632), 600_000.0, 5_000_000.0);
    let turn = GeoTransform { origin_x: 0.0, origin_y: 60.0, pixel_width: 0.125, pixel_height: -0.125 };
    let world = written("full-world", (2880, 960), turn, Crs::LonLat, |c, r| (c * 7 % 31) as f32 * 10.0 + (r % 5) as f32);
    for (path, extent, cell, name, most) in [
        (&utm, [1_160_000.0, 5_600_000.0, 1_170_000.0, 5_606_000.0], 25.0, "utm.glb", 4000),
        (&world, [2000.0 - 96.0 * 13_900.0, -700_000.0, 2000.0 + 24.0 * 13_900.0, 700_000.0], 13_900.0, "seam.glb", 100_000),
    ] {
        let (whole, _, grid) = heights(path, extent, cell, false, name);
        let (exported, lost, _) = heights(path, extent, cell, true, name);
        assert_eq!((exported.len(), lost), (whole.len(), 0), "{name}");
        assert!(exported.iter().zip(&whole).all(|(a, b)| (a - b).abs() < 0.05), "{name}");
        // By its parts alone, few enough samples each that they are read in halves of halves.
        let _held = HeldWhole::at(1000);
        let s = block_over(path, extent, 50.0);
        let map = s.map();
        let block = crate::render::terrain::Ground::of(map, &map.camera).unwrap().block(map).unwrap();
        crate::cmd::gp::PART_SAMPLES.with(|c| c.set(Some(most)));
        let parts = crate::cmd::block_ground::by_parts(map, "dem", &block, grid);
        crate::cmd::gp::PART_SAMPLES.with(|c| c.set(None));
        let parts = parts.unwrap();
        assert_eq!(parts.len(), whole.len(), "{name}");
        assert!(whole.iter().any(|h| *h > 1.0), "{name}: the box is on the DEM");
        for (i, (a, b)) in parts.iter().map(|h| if h.is_nan() { 0.0 } else { *h }).zip(&whole).enumerate() {
            assert!((a - b).abs() < 0.05, "{name}, vertex {i}: {a} in parts, {b} whole");
        }
    }
}

/// With the file gone, the model is made from the overview the layer holds, and says so.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_file_that_cant_be_read_again_leaves_the_overviews_heights_said() {
    let gt = GeoTransform { origin_x: 0.0, origin_y: 33_000.0, pixel_width: CELL, pixel_height: -CELL };
    // The overview averages the checks to 150 and keeps the slope.
    let path = written("gone", (1100, 1100), gt, Crs::WebMercator, |c, r| checks(c, r) + c as f32);
    let _held = HeldWhole::at(1000);
    let mut s = block_over(&path, [9015.0, 9015.0, 14415.0, 14415.0], 50.0);
    std::fs::remove_file(&path).unwrap();
    let mark = s.notice_mark();
    let (at, _) = ground(&mut s, "gone.glb", json!({"cell": CELL, "layers": []}));
    assert_eq!(at.len(), 181 * 181);
    for (i, p) in at.iter().enumerate() {
        let want = 150.0 + (300 + i % 181) as f32;
        assert!((p[1] - want).abs() < 0.5, "vertex {i}: {} vs {want}", p[1]);
    }
    let lost: Vec<_> =
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::ApproximatedOverview)).map(|n| n.text.clone()).collect();
    assert_eq!(lost.len(), 1, "{:?}", s.notices_since(mark));
    assert!(lost[0].contains("dem") && lost[0].contains("1100 × 1100"), "{lost:?}");
}

/// Values rounded to 32 bits as the file's parts are read are said once, with their code and a
/// count; a file whose values fit says nothing of it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn values_rounded_as_the_files_parts_are_read_are_said() {
    use rustgis_data::raster::cog::{Example, example_with};
    let extent = {
        let at = |x: f64, y: f64| rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(x, y));
        let (a, b) = (at(10.4, 45.4), at(10.5, 45.5));
        [a.x, a.y, b.x, b.y]
    };
    for wide in [true, false] {
        let folder = std::path::PathBuf::from(out(&format!("rounded-{wide}-{}", std::process::id())));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("dem.tif");
        std::fs::write(&path, example_with(&Example { size: 2048, tile: 512, wide, ..Example::default() })).unwrap();
        let _held = HeldWhole::at(1_000_000);
        let mut s = block_over(&path.display().to_string(), extent, 50.0);
        assert!(s.map().layer_by_name("dem").unwrap().raster.as_ref().unwrap().tiled, "read in place");
        let mark = s.notice_mark();
        ground(&mut s, "rounded.glb", json!({"cell": 60}));
        assert_eq!(lost(&s, mark, LossCode::ApproximatedOverview), 0, "{:?}", s.notices_since(mark));
        assert_eq!(lost(&s, mark, LossCode::ChangedRounded), usize::from(wide), "{:?}", s.notices_since(mark));
        assert_eq!(said(&s, mark, "dem at most "), usize::from(wide), "{:?}", s.notices_since(mark));
    }
}

/// Elevation tiles are read at the zoom whose pixels are no larger than the spacing, whatever the
/// view's. The tiles' cache is process-wide, so this runs in an instance of its own.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn elevation_tiles_are_read_at_the_zoom_the_spacing_needs() {
    if super::isolate_process_test("tests::block_cell::elevation_tiles_are_read_at_the_zoom_the_spacing_needs") {
        return;
    }
    // Each tile as high as its zoom times 100.
    static ASKED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    crate::render::rustgis_tiles::cache::set_fetcher(|url, done| {
        ASKED.lock().unwrap().push(url.clone());
        // Zoom 10's never come.
        if url.contains("/10/") {
            return std::mem::forget(done);
        }
        // Zoom 14 has none.
        if url.contains("/14/") {
            return done(Err("http status: 404".into()));
        }
        let zoom: f64 = url.trim_start_matches("https://dem.test/").split('/').next().unwrap().parse().unwrap();
        let v = zoom * 100.0 + 32768.0;
        let mut pm = tiny_skia::Pixmap::new(256, 256).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8((v / 256.0) as u8, (v % 256.0) as u8, 0, 255));
        done(Ok(pm.encode_png().unwrap()));
    });
    let mut s = world();
    s.run(
        "map.terrain",
        &json!({"tiles": "https://dem.test/{z}/{x}/{y}.png", "encoding": "terrarium", "exaggeration": 1,
        "block": {"extent": [0, 0, 3000, 3000], "depth": 50}}),
    )
    .unwrap();
    s.run("map.zoomToExtent", &json!({"extent": [-10.0, -10.0, 10.0, 10.0]})).unwrap();
    // A pixel of zoom 11 is 76 m, of zoom 12 38 m, of zoom 13 19 m.
    let mark = s.notice_mark();
    for (cell, zoom) in [(80.0, 11.0), (40.0, 12.0), (30.0, 13.0)] {
        let (at, _) = ground(&mut s, "tiles.glb", json!({"cell": cell}));
        assert!(at.iter().all(|p| p[1] == zoom * 100.0), "{cell} m: {:?}", &at[..3]);
    }
    assert_eq!(lost(&s, mark, LossCode::ApproximatedTerrainTiles), 0, "{:?}", s.notices_since(mark));
    assert_eq!(lost(&s, mark, LossCode::ApproximatedResolution), 0, "{:?}", s.notices_since(mark));
    // A lake far off, with no level of its own: its shore is read at the view's zoom, not at the
    // spacing's, so no tile of that is asked for but the block's.
    let ring = json!([[20, 20], [24, 20], [24, 24], [20, 24], [20, 20]]);
    let gj = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": [ring]}}]});
    let path = std::path::PathBuf::from(out(&format!("far-{}.geojson", std::process::id())));
    std::fs::write(&path, gj.to_string()).unwrap();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let lake = path.file_stem().unwrap().to_string_lossy().into_owned();
    s.run(
        "map.terrain",
        &json!({"tiles": "https://dem.test/{z}/{x}/{y}.png", "encoding": "terrarium", "exaggeration": 1,
        "water": {"layer": lake}, "block": {"extent": [0, 0, 3000, 3000], "depth": 50}}),
    )
    .unwrap();
    s.run("map.zoomToExtent", &json!({"extent": [-30.0, -30.0, 30.0, 30.0]})).unwrap();
    ASKED.lock().unwrap().clear();
    let mark = s.notice_mark();
    // Zoom 14, which fails: a coarser tile's heights, said.
    let (at, _) = ground(&mut s, "failed.glb", json!({"cell": 16}));
    assert!(at.iter().all(|p| p[1] > 0.0 && p[1] < 1400.0), "{:?}", &at[..3]);
    assert!(said(&s, mark, "elevation tiles at zoom 14 couldn't be read") > 0, "{:?}", s.notices_since(mark));
    assert!(lost(&s, mark, LossCode::ApproximatedTerrainTiles) > 0);
    assert_eq!(said(&s, mark, "still on their way"), 0, "{:?}", s.notices_since(mark));
    let fine = ASKED.lock().unwrap().iter().filter(|u| u.contains("/14/")).count();
    assert!((1..=16).contains(&fine), "{fine} tiles asked for at zoom 14");
    assert_eq!(lost(&s, mark, LossCode::ApproximatedBlockGround), 0, "{:?}", s.notices_since(mark));
    // Points 3 m apart, finer than the deepest zoom read, whose pixels are 4.8 m: said.
    let tiles = |s: &mut crate::Session, side: f64| {
        s.run(
            "map.terrain",
            &json!({"tiles": "https://dem.test/{z}/{x}/{y}.png", "encoding": "terrarium", "exaggeration": 1,
            "block": {"extent": [0, 0, side, side], "depth": 50}}),
        )
        .unwrap();
    };
    tiles(&mut s, 300.0);
    let mark = s.notice_mark();
    let (at, _) = ground(&mut s, "deepest.glb", json!({"cell": 3}));
    assert!(at.len() == 101 * 101 && at.iter().all(|p| p[1] == 1500.0), "{} points, {:?}", at.len(), &at[..3]);
    assert_eq!(said(&s, mark, "zoom 15, the deepest read, has a height every 4.78 m"), 1, "{:?}", s.notices_since(mark));
    assert_eq!(lost(&s, mark, LossCode::ApproximatedResolution), 1);
    // Tiles that don't come while the export waits: said.
    tiles(&mut s, 3000.0);
    let mark = s.notice_mark();
    crate::cmd::block_model::TILE_WAIT_IN_TEST.with(|w| w.set(Some(std::time::Duration::from_millis(300))));
    ground(&mut s, "waiting.glb", json!({"cell": 160}));
    crate::cmd::block_model::TILE_WAIT_IN_TEST.with(|w| w.set(None));
    assert_eq!(said(&s, mark, "still on their way"), 1, "{:?}", s.notices_since(mark));
    assert!(lost(&s, mark, LossCode::ApproximatedBlockGround) >= 1, "{:?}", s.notices_since(mark));
}
