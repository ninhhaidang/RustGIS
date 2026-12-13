//! Non-blocking per-layer tile fetch errors reported by `map.tiles` (#4086).
use super::*;

fn red_tile_png() -> Vec<u8> {
    let mut pm = tiny_skia::Pixmap::new(256, 256).unwrap();
    pm.fill(tiny_skia::Color::from_rgba8(220, 20, 20, 255));
    pm.encode_png().unwrap()
}

fn temp_png(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rustgis-tile-fetch-error-{tag}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("out.png")
}

/// Centred on the boundary between even and odd tile columns at zooms 6–8 so a 200×100 export
/// always spans multiple columns (both even and odd).
fn multi_column_session(url: &str) -> Session {
    let mut s = Session::new(Project::default());
    s.map_mut().basemap = rustgis_map::Basemap::Blank;
    s.map_mut().camera = rustgis_map::Camera {
        center: rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(11.25, 50.0)),
        res: 2000.0,
        bearing: 0.0,
        pitch: 0.0,
    };
    s.run("map.addTiles", &json!({"url": url, "kind": "raster", "name": "Web"})).unwrap();
    s
}

fn export_map(s: &mut Session, png: &std::path::Path) {
    s.run("share.exportMap", &json!({"path": png.display().to_string(), "width": 200, "height": 100})).unwrap();
}

/// Every tile answering HTTP 400 sets a non-blocking `fetchError` in `map.tiles` (keeping `error`
/// null and `draws()` true), and clears automatically once tiles load again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn all_tiles_400_sets_non_blocking_fetch_error_and_clears_on_recovery() {
    if isolate_process_test("tests::tile_fetch_error::all_tiles_400_sets_non_blocking_fetch_error_and_clears_on_recovery") {
        return;
    }
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let failing = Arc::new(AtomicBool::new(true));
    let flag = failing.clone();
    let png = red_tile_png();
    crate::render::rustgis_tiles::cache::set_fetcher(move |_, done| {
        if flag.load(Ordering::SeqCst) {
            done(Err("http status: 400".into()));
        } else {
            done(Ok(png.clone()));
        }
    });

    let out = temp_png("all-400");
    let mut s = multi_column_session("https://fail400.example/{z}/{x}/{y}.png");
    export_map(&mut s, &out);

    assert!(s.map().tiles[0].error.is_none());
    assert!(s.map().tiles[0].draws());
    let listed = s.run("map.tiles", &json!({})).unwrap();
    assert_eq!(listed[0]["error"], Value::Null);
    let fe = listed[0]["fetchError"].as_str().unwrap_or_default();
    assert!(fe.starts_with("every tile in view failed: http status: 400 ("), "{fe}");
    // Hidden, it fetches nothing: no stale fetchError; shown again, the failure is there.
    s.run("map.setTiles", &json!({"index": 0, "visible": false})).unwrap();
    assert!(s.run("map.tiles", &json!({})).unwrap()[0].get("fetchError").is_none());
    s.run("map.setTiles", &json!({"index": 0, "visible": true})).unwrap();
    assert!(s.run("map.tiles", &json!({})).unwrap()[0].get("fetchError").is_some());

    // Server recovers; panning to uncached tiles and exporting clears `fetchError` without `cache::clear()`.
    failing.store(false, Ordering::SeqCst);
    s.map_mut().camera.center = rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(25.0, 45.0));
    assert!(s.run("map.tiles", &json!({})).unwrap()[0].get("fetchError").is_some(), "still set before refetch");
    export_map(&mut s, &out);

    let listed = s.run("map.tiles", &json!({})).unwrap();
    assert_eq!(listed[0]["error"], Value::Null);
    assert!(listed[0].get("fetchError").is_none(), "expected fetchError cleared: {listed}");
    let _ = std::fs::remove_file(&out);
}

/// Partial failure (some tiles succeed, others answer HTTP 400) does not set `fetchError`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn partial_tile_failure_sets_no_fetch_error() {
    if isolate_process_test("tests::tile_fetch_error::partial_tile_failure_sets_no_fetch_error") {
        return;
    }
    let png = red_tile_png();
    crate::render::rustgis_tiles::cache::set_fetcher(move |url, done| {
        let col = url.strip_prefix("https://partial400.example/").and_then(|rest| rest.split('/').nth(1)?.parse::<u32>().ok());
        if col.is_some_and(|x| x % 2 == 0) {
            done(Ok(png.clone()));
        } else {
            done(Err("http status: 400".into()));
        }
    });

    let out = temp_png("partial-400");
    let mut s = multi_column_session("https://partial400.example/{z}/{x}/{y}.png");
    export_map(&mut s, &out);

    let listed = s.run("map.tiles", &json!({})).unwrap();
    assert_eq!(listed[0]["error"], Value::Null);
    assert!(listed[0].get("fetchError").is_none(), "partial success must not set fetchError: {listed}");
    let _ = std::fs::remove_file(&out);
}

/// Failure text echoing a URL with a `?key=secret` query is always redacted in `fetchError`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn fetch_error_redacts_query_secrets() {
    if isolate_process_test("tests::tile_fetch_error::fetch_error_redacts_query_secrets") {
        return;
    }
    crate::render::rustgis_tiles::cache::set_fetcher(|url, done| {
        done(Err(format!("upstream refused {url}")));
    });

    let out = temp_png("redact");
    let mut s = multi_column_session("https://secret-tiles.example/{z}/{x}/{y}.png?key=secret757");
    export_map(&mut s, &out);

    let listed = s.run("map.tiles", &json!({})).unwrap();
    let fe = listed[0]["fetchError"].as_str().expect("fetchError should be set");
    assert!(!fe.contains("secret757"), "secret leaked in fetchError: {fe}");

    let info = s.run("info.project", &json!({})).unwrap();
    let info_fe = info["tileLayers"][0]["fetchError"].as_str().expect("info.project should include fetchError");
    assert!(!info_fe.contains("secret757"), "secret leaked in info.project: {info_fe}");
    let _ = std::fs::remove_file(&out);
}

/// Routine HTTP 404 responses for every tile do not set `fetchError`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn routine_404_only_sets_no_fetch_error() {
    if isolate_process_test("tests::tile_fetch_error::routine_404_only_sets_no_fetch_error") {
        return;
    }
    crate::render::rustgis_tiles::cache::set_fetcher(|_, done| {
        done(Err("http status: 404".into()));
    });

    let out = temp_png("only-404");
    let mut s = multi_column_session("https://only404.example/{z}/{x}/{y}.png");
    export_map(&mut s, &out);

    assert!(s.map().tiles[0].draws());
    let listed = s.run("map.tiles", &json!({})).unwrap();
    assert_eq!(listed[0]["error"], Value::Null);
    assert!(listed[0].get("fetchError").is_none(), "404-only must not set fetchError: {listed}");
    let _ = std::fs::remove_file(&out);
}

/// Display-only `map.setTiles` edits (such as toggling `resampling` to `nearest`) preserve
/// `fetchError`, and off-viewport `share.exportRaster` draws do not clear or overwrite it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn export_raster_and_resampling_edit_preserve_fetch_error() {
    if isolate_process_test("tests::tile_fetch_error::export_raster_and_resampling_edit_preserve_fetch_error") {
        return;
    }
    let png = red_tile_png();
    crate::render::rustgis_tiles::cache::set_fetcher(move |url, done| {
        // Tiles in the western half (where the map view sits) fail with 400; tiles in the eastern
        // half (exported by `share.exportRaster`) succeed.
        let coords = url.strip_prefix("https://export-keep.example/").and_then(|rest| {
            let mut parts = rest.split('/');
            let z: u32 = parts.next()?.parse().ok()?;
            let x: u32 = parts.next()?.parse().ok()?;
            Some((z, x))
        });
        if coords.is_some_and(|(z, x)| z == 0 || x < (1u32 << z) / 2) {
            done(Err("http status: 400".into()));
        } else {
            done(Ok(png.clone()));
        }
    });

    let map_png = temp_png("export-keep-map");
    let export_tif = map_png.with_file_name("export.tif");
    let mut s = Session::new(Project::default());
    s.map_mut().basemap = rustgis_map::Basemap::Blank;
    // View strictly in the western hemisphere (lon -90, lat 20) so all on-screen tiles fail.
    s.map_mut().camera = rustgis_map::Camera {
        center: rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(-90.0, 20.0)),
        res: 2000.0,
        bearing: 0.0,
        pitch: 0.0,
    };
    s.run("map.addTiles", &json!({"url": "https://export-keep.example/{z}/{x}/{y}.png", "kind": "raster", "name": "Web"})).unwrap();
    export_map(&mut s, &map_png);

    let initial = s.run("map.tiles", &json!({})).unwrap()[0]["fetchError"].as_str().expect("fetchError should be set").to_string();
    assert!(initial.starts_with("every tile in view failed: http status: 400 ("), "{initial}");

    // Display-only resampling edit (`nearest`) must keep the recorded `fetchError`.
    s.run("map.setTiles", &json!({"name": "Web", "resampling": "nearest"})).unwrap();
    let after_nearest = s.run("map.tiles", &json!({})).unwrap()[0]["fetchError"].as_str().map(str::to_string);
    assert_eq!(after_nearest.as_deref(), Some(initial.as_str()), "changing resampling must keep fetchError");

    // Exporting another bbox (eastern hemisphere, where tiles succeed) must not clear the map's `fetchError`.
    s.run(
        "share.exportRaster",
        &json!({"tiles": "Web", "path": export_tif.display().to_string(), "bbox": [40.0, 10.0, 50.0, 20.0], "zoom": 3}),
    )
    .unwrap();
    let after_export = s.run("map.tiles", &json!({})).unwrap()[0]["fetchError"].as_str().map(str::to_string);
    assert_eq!(after_export.as_deref(), Some(initial.as_str()), "share.exportRaster must not clear map fetchError");

    let _ = std::fs::remove_file(&map_png);
    let _ = std::fs::remove_file(&export_tif);
}
