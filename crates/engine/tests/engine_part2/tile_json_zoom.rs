//! Zoom To Tile Layer for a raster layer added by a TileJSON address (#3760).
use super::common::{raster_fixture::dem_b64, world};
#[cfg(not(target_arch = "wasm32"))]
use super::process_fixture::isolate_process_test;
use rustgis_engine::Session;
use serde_json::json;

/// A raster TileJSON address's layer zooms to its document's `bounds` once the document arrives;
/// one without bounds, or that can't be read, says so, and no secret in the address reaches the
/// error. The tiles' cache is process-wide, so this runs in an instance of its own.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_raster_tilejson_layer_zooms_to_its_documents_bounds() {
    if isolate_process_test("tile_json_zoom::a_raster_tilejson_layer_zooms_to_its_documents_bounds") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|url, done| {
        done(if url.contains("/bounded.json") {
            Ok(br#"{"tiles": ["https://tj.example/{z}/{x}/{y}.png"], "bounds": [-10, 40, 20, 60]}"#.to_vec())
        } else if url.contains("/plain.json") {
            Ok(br#"{"tiles": ["https://tj.example/{z}/{x}/{y}.png"]}"#.to_vec())
        } else {
            Err(format!("HTTP 500 from {url}"))
        });
    });
    let mut s = world();
    let zoom = |s: &mut Session, name: &str| {
        let mut last = Err(String::new());
        for _ in 0..5 {
            last = s.run("map.zoomToTiles", &json!({"name": name}));
            if !last.as_ref().err().is_some_and(|e| e.contains("still being read")) {
                break;
            }
            rustgis_engine::render::rustgis_tiles::cache::wait(std::time::Duration::from_secs(2));
        }
        last
    };
    for (name, file) in [("Bounded", "bounded"), ("Plain", "plain"), ("Broken", "broken")] {
        let url = format!("https://tj.example/{file}.json?token=SECRETKEY");
        s.run("map.addTiles", &json!({"url": url, "kind": "raster", "name": name})).unwrap();
    }
    s.run("map.zoomToExtent", &json!({"extent": [100.0, -10.0, 110.0, 0.0]})).unwrap();
    let before = s.map().camera.center;
    let r = zoom(&mut s, "Bounded").unwrap();
    assert_eq!(r["bounds"], json!([-10.0, 40.0, 20.0, 60.0]), "{r}");
    assert_ne!(s.map().camera.center, before, "the map moved to the document's bounds");
    for (name, says) in [("Plain", "Plain: the TileJSON gives no bounds"), ("Broken", "Broken: ")] {
        let e = zoom(&mut s, name).unwrap_err();
        assert!(e.contains(says), "{e}");
        assert!(!e.contains("SECRETKEY"), "the secret reached the error: {e}");
    }
}

/// Zoom To Tile Layer reads an anonymous raster TileJSON layer's document unsigned, as its own
/// address says (the address wrapped for an anonymous read: no saved S3 connection can sign it,
/// whatever endpoint it matches), and one that isn't anonymous as its address is.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn zooming_to_an_anonymous_raster_tilejson_layer_reads_its_document_unsigned() {
    if isolate_process_test("tile_json_zoom::zooming_to_an_anonymous_raster_tilejson_layer_reads_its_document_unsigned") {
        return;
    }
    use rustgis_engine::render::rustgis_tiles::{cache, s3};
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = asked.clone();
    cache::set_fetcher(move |url, done| {
        seen.lock().unwrap().push(url);
        done(Ok(br#"{"tiles": ["https://tj-anon.example/{z}/{x}/{y}.png"], "bounds": [-10, 40, 20, 60]}"#.to_vec()));
    });
    let mut s = world();
    for (name, anonymous) in [("Open", true), ("Ordinary", false)] {
        let url = format!("https://tj-anon.example/{name}.json?token=SECRETKEY");
        s.run("map.addTiles", &json!({"url": url, "kind": "raster", "name": name, "anonymous": anonymous})).unwrap();
        assert_eq!(s.map().tiles.iter().find(|t| t.name == name).map(|t| t.anonymous), Some(anonymous));
        let mut zoomed = Err(String::new());
        for _ in 0..5 {
            zoomed = s.run("map.zoomToTiles", &json!({"name": name}));
            if !zoomed.as_ref().err().is_some_and(|e| e.contains("still being read")) {
                break;
            }
            cache::wait(std::time::Duration::from_secs(2));
        }
        assert_eq!(zoomed.unwrap()["bounds"], json!([-10.0, 40.0, 20.0, 60.0]), "{name}");
        let asked = asked.lock().unwrap();
        let read =
            asked.iter().find(|u| s3::split_anonymous(u).0.contains(&format!("/{name}.json"))).unwrap_or_else(|| panic!("{asked:?}"));
        assert_eq!(s3::split_anonymous(read).1, anonymous, "{name}: {read}");
    }
}

/// Export Block names, with its code, the web layer it was asked for whose TileJSON starts at a
/// finer zoom than its texture, known only once it is read, but not one that drew. One whose tiles
/// failed is said with why.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn export_block_says_which_listed_web_layers_its_texture_lacks() {
    if isolate_process_test("tile_json_zoom::export_block_says_which_listed_web_layers_its_texture_lacks") {
        return;
    }
    let mut picture = tiny_skia::Pixmap::new(256, 256).unwrap();
    picture.fill(tiny_skia::Color::from_rgba8(220, 20, 20, 255));
    let png = picture.encode_png().unwrap();
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |url, done| {
        let document = |min: u8| format!(r#"{{"tiles": ["https://tj.example/{{z}}/{{x}}/{{y}}.png"], "minzoom": {min}, "maxzoom": 22}}"#);
        done(if url.contains("/fine.json") {
            Ok(document(22).into_bytes())
        } else if url.contains("/usual.json") {
            Ok(document(0).into_bytes())
        } else if url.contains("/broken/") {
            Err("http status: 500".into())
        } else {
            Ok(png.clone())
        });
    });
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let extent = [1_114_000.0, 5_622_000.0, 1_116_000.0, 5_625_000.0];
    s.run("map.terrain", &json!({"layer": dem, "block": {"extent": extent, "depth": 50}})).unwrap();
    for (name, address) in [("Fine", "fine.json"), ("Usual", "usual.json"), ("Broken", "broken/{z}/{x}/{y}.png")] {
        s.run("map.addTiles", &json!({"url": format!("https://tj.example/{address}"), "kind": "raster", "name": name})).unwrap();
    }
    let path = std::env::temp_dir().join(format!("rustgis-block-web-layers-{}.glb", std::process::id()));
    let mark = s.notice_mark();
    s.run("map.exportBlock", &json!({"path": path.display().to_string(), "texture": 256, "layers": ["Fine", "Usual", "Broken"]})).unwrap();
    let _ = std::fs::remove_file(&path);
    let notices = s.notices_since(mark);
    let dropped: Vec<_> = notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedLayer)).collect();
    assert_eq!(dropped.len(), 1, "{notices:?}");
    assert!(dropped[0].text.contains("1 of the layers listed") && dropped[0].text.ends_with(": Fine"), "{}", dropped[0].text);
    assert!(notices.iter().any(|n| n.text.contains("Broken: ") && n.text.contains("500")), "{notices:?}");
}
