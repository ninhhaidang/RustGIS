//! `cube.reduce` over a STAC collection of GeoTIFFs in strips (#2592), as the Brazil Data Cube
//! serves its CBERS and Amazonia scenes: each date's window read strip by strip, at the full
//! cells or averaged in blocks, over a small collection served here.
use super::*;

/// Two dates of a 300 × 200 file of 0.01° cells from 10° E, 46° N, a row a strip, cell (x, y)
/// 7 x − 3 y: the API's address, and the files' requests (a path and its range, empty when whole).
fn collection() -> (String, std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>) {
    let file = rustgis_data::raster::cog::example_strips(300, 200, 1);
    let (files, asked) = serve_ranged_files(vec![("/a.tif".into(), file.clone()), ("/b.tif".into(), file)]);
    let features: Vec<String> = [("a", "2026-04-02"), ("b", "2026-05-04")]
        .iter()
        .map(|(id, d)| {
            format!(
                r#"{{"type": "Feature", "id": "{id}", "collection": "wpm", "bbox": [10, 44, 13, 46], "geometry": null,
                   "properties": {{"datetime": "{d}T00:00:00Z", "bdc:tiles": ["t1"]}},
                   "assets": {{"BAND0": {{"href": "{files}/{id}.tif"}}}}}}"#
            )
        })
        .collect();
    let search = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    (format!("{}/v1", serve_routes(vec![("/v1/search", search)], 64)), asked)
}

/// The first raster `cube.reduce` adds for `p`.
fn reduce(s: &mut Session, p: &Value) -> std::sync::Arc<rustgis_data::raster::Raster> {
    let r = s.run("cube.reduce", p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let l = s.map().layer(r["layers"][0].as_u64().unwrap() as u32).unwrap();
    l.raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap()
}

/// The mean of a collection in strips: its full cells, and with `"resampling": "average"` and a
/// cellSize of three cells each the mean of a block of 3 × 3. Nearest at that size would read
/// every strip to keep one cell in nine, with no overview to take it from: refused, saying what to
/// take.
#[test]
fn a_cube_of_geotiffs_in_strips_is_reduced_from_their_windows() {
    let (api, _) = collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "wpm", "asset": "BAND0", "bbox": [10.5, 45.0, 10.8, 45.3], "start": "2026-04-01",
        "end": "2026-05-31", "stat": "mean"});
    let full = reduce(&mut s, &p);
    assert!(
        (full.transform.pixel_width - 0.01).abs() < 1e-9 && (30..=31).contains(&full.width) && (30..=31).contains(&full.height),
        "{} × {}",
        full.width,
        full.height
    );
    let (c0, r0) = ((full.transform.origin_x - 10.0) / 0.01, (46.0 - full.transform.origin_y) / 0.01);
    let (c0, r0) = (c0.round() as i64, r0.round() as i64);
    assert_eq!((c0, r0), (50, 70));
    for (x, y) in [(0, 0), (7, 3), (29, 29)] {
        assert_eq!(full.value(0, x, y), Some((7 * (c0 + x) - 3 * (r0 + y)) as f32), "cell ({x}, {y})");
    }
    let mut averaged = p.clone();
    averaged["cellSize"] = json!(0.03);
    averaged["resampling"] = json!("average");
    let blocks = reduce(&mut s, &averaged);
    assert!(
        (blocks.transform.pixel_width - 0.03).abs() < 1e-9 && (10..=11).contains(&blocks.width) && (10..=11).contains(&blocks.height),
        "{} × {}",
        blocks.width,
        blocks.height
    );
    let (b0, q0) = ((blocks.transform.origin_x - 10.0) / 0.03, (46.0 - blocks.transform.origin_y) / 0.03);
    let (b0, q0) = (b0.round() as i64, q0.round() as i64);
    // A block's mean is its middle cell's value, the values being linear.
    for (x, y) in [(0, 0), (4, 6), (9, 9)] {
        let (cx, cy) = (3 * (b0 + x) + 1, 3 * (q0 + y) + 1);
        assert_eq!(blocks.value(0, x, y), Some((7 * cx - 3 * cy) as f32), "block ({x}, {y})");
    }
    let mut nearest = p.clone();
    nearest["cellSize"] = json!(0.03);
    let e = s.run("cube.reduce", &nearest).unwrap_err();
    assert!(e.contains(r#"take "resampling": "average""#), "{e}");
}

/// Two neighbouring files in strips, 100 columns each, cell (x, y) of both x² + 3 y counted from
/// the first's corner: averaged in blocks of 3 × 3, a cell across their seam (columns 99 to 101)
/// takes its pixels from both, the second's corner falling inside a block, and each cell is the
/// mean of its block's pixels, which values that aren't linear tell from its middle one.
#[test]
fn averaged_blocks_cross_the_seam_of_two_files_in_strips() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let value = |x: u32, y: u32| (x * x + 3 * y) as f32;
    let file = |first: u32| {
        let values = (0..60 * 100).map(|i| value(first + i % 100, i / 100)).collect();
        let t = GeoTransform { origin_x: 10.0 + 0.01 * f64::from(first), origin_y: 46.0, pixel_width: 0.01, pixel_height: -0.01 };
        let r = Raster::new("r", 100, 60, vec![values], t, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        rustgis_data::raster::geotiff::write(&r, 0).unwrap()
    };
    let (files, _) = serve_ranged_files(vec![("/a.tif".into(), file(0)), ("/b.tif".into(), file(100))]);
    let item = |id: &str, west: u32| {
        format!(
            r#"{{"type": "Feature", "id": "{id}", "collection": "wpm", "bbox": [{}, 45.4, {}, 46], "geometry": null,
               "properties": {{"datetime": "2026-04-02T00:00:00Z", "bdc:tiles": ["{id}"]}},
               "assets": {{"BAND0": {{"href": "{files}/{id}.tif"}}}}}}"#,
            10.0 + 0.01 * f64::from(west),
            11.0 + 0.01 * f64::from(west)
        )
    };
    let search = format!(r#"{{"type": "FeatureCollection", "features": [{}, {}]}}"#, item("a", 0), item("b", 100));
    let api = format!("{}/v1", serve_routes(vec![("/v1/search", search)], 64));
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "wpm", "asset": "BAND0", "bbox": [10.9, 45.55, 11.1, 45.85], "start": "2026-04-01",
        "end": "2026-04-30", "stat": "mean", "cellSize": 0.03, "resampling": "average"});
    let blocks = reduce(&mut s, &p);
    // The blocks start at the western file's corner, the first: the seam, column 100, cuts one.
    let (x0, y0) = ((blocks.transform.origin_x - 10.0) / 0.01, (46.0 - blocks.transform.origin_y) / 0.01);
    let (x0, y0) = (x0.round() as u32, y0.round() as u32);
    assert!(x0 % 3 == 0 && (100 - x0) % 3 != 0, "a block straddles the seam: columns {x0} on");
    assert!(x0 < 99 && x0 + 3 * blocks.width > 102, "the area crosses the seam: columns {x0} on");
    for y in 0..blocks.height {
        for x in 0..blocks.width {
            let (cx, cy) = (x0 + 3 * x, y0 + 3 * y);
            let mean = (0..9).map(|k| f64::from(value(cx + k % 3, cy + k / 3))).sum::<f64>() / 9.0;
            let got = blocks.value(0, x.into(), y.into()).unwrap();
            assert!((f64::from(got) - mean).abs() < 1e-3, "block ({x}, {y}) of columns {cx}–{}: {got}, not {mean}", cx + 2);
        }
    }
}

/// `stac.addCube` over a collection in strips (#2592) adds a tile layer that follows the time
/// slider through its dates, its files drawn in place: none downloaded whole, no raster layer.
#[test]
fn stac_add_cube_draws_a_collection_in_strips_in_place() {
    let (api, asked) = collection();
    let mut s = Session::new(Project::default());
    let layers = s.map().layers.len();
    let p = json!({"url": api, "collection": "wpm", "asset": "BAND0", "bbox": [10.5, 45.0, 10.8, 45.3], "start": "2026-04-01",
        "end": "2026-05-31"});
    let r = s.run("stac.addCube", &p).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((r["layers"].as_u64(), r["dates"].as_u64()), (Some(1), Some(2)), "{r}");
    assert_eq!(s.map().layers.len(), layers, "no raster layer");
    let t = s.map().tiles.last().unwrap();
    assert!(t.url.contains("cube=1") && t.time_urls.len() == 2, "{} {:?}", t.url, t.time_urls);
    let whole: Vec<(String, String)> = asked.lock().unwrap().iter().filter(|(_, range)| range.is_empty()).cloned().collect();
    assert!(whole.is_empty(), "downloaded whole: {whole:?}");
}

/// A cube's cellSize read at another size, the nearest whole number of a file in strips' cells,
/// says so (AGENTS.md, Never silent); one that is a whole number of them says nothing.
#[test]
fn a_cubes_cell_size_read_at_another_size_says_so() {
    let (api, _) = collection();
    let mut s = Session::new(Project::default());
    let mut said = |size: f64| {
        let p = json!({"url": api, "collection": "wpm", "asset": "BAND0", "bbox": [10.5, 45.0, 10.8, 45.3], "start": "2026-04-01",
            "end": "2026-05-31", "stat": "mean", "cellSize": size, "resampling": "average"});
        let mark = s.notice_mark();
        reduce(&mut s, &p);
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let even = said(0.03);
    assert!(!even.iter().any(|n| n.contains("is read as")), "{even:?}");
    let rounded = said(0.025);
    assert!(rounded.iter().any(|n| n.contains("cellSize 0.025 is read as 0.03")), "{rounded:?}");
}

/// A slice of a collection in strips read with callbacks, as the browser will read it (#3883), is
/// the slice waited for, at the full cells and averaged in blocks.
#[test]
fn a_slice_in_strips_read_with_callbacks_is_the_one_waited_for() {
    use crate::cmd::cube::TimeCube;
    use std::sync::Arc;
    let (api, _) = collection();
    let mut s = Session::new(Project::default());
    for extra in [json!({}), json!({"resampling": "average", "cellSize": 0.03})] {
        let mut p = json!({"url": api, "collection": "wpm", "asset": "BAND0", "bbox": [10.5, 45.0, 10.8, 45.3],
            "start": "2026-04-01", "end": "2026-05-31"});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        let cube = Arc::new(crate::cmd::stac::stac_cube(&mut s, &p).unwrap());
        for i in 0..cube.dates().len() {
            let waited = cube.slice_of(i, 0).unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            cube.read_slice_with_callbacks(i, 0, None, Arc::default(), Box::new(move |r| tx.send(r).unwrap_or_default()));
            // test-wait: the files are served on threads of their own
            let called = rx.recv_timeout(std::time::Duration::from_secs(60)).expect("the read ended").unwrap();
            super::cube_mask::same_slice(&waited, &called);
        }
    }
}
