//! A layer's credit (`layer.credit`): a GeoTIFF's copyright until one is set, shown after the tile
//! layers' credits in the map's credit line and kept by a map exported to a GeoTIFF, and saved
//! with the project, which then requires `layer-credit`.

use super::layout_credits::Dir;
use super::*;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};

/// A session with one small raster layer, "Grid", whose GeoTIFF has the copyright `copyright`.
fn gridded(copyright: Option<&str>) -> Session {
    let mut s = Session::new(Project::default());
    s.map_mut().basemap = rustgis_map::Basemap::Blank;
    s.view_size = (300.0, 200.0);
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 1.0, pixel_height: -1.0 };
    let mut r = Raster::new("Grid", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    r.copyright = copyright.map(str::to_string);
    let bytes = geotiff::write(&r, 0).unwrap();
    crate::cmd::raster::add_raster(&mut s, "Grid", rustgis_map::RasterLayer::from_bytes(r, "grid.tif", bytes)).unwrap();
    s.run("map.goToXY", &json!({"lon": 11.0, "lat": 41.0, "scale": 5_000_000})).unwrap();
    s
}

/// The credits `share.exportMap` keeps in a GeoTIFF of the view.
fn exported(s: &mut Session, dir: &Dir, name: &str) -> Value {
    s.run("share.exportMap", &json!({"path": dir.0.join(name).display().to_string()})).unwrap()["copyright"].clone()
}

#[test]
fn a_geotiffs_copyright_is_the_layers_credit_until_one_is_set() {
    let dir = Dir::new("credit-file");
    let mut s = gridded(Some("Survey Office"));
    assert_eq!(exported(&mut s, &dir, "file.tif"), "Survey Office");
    let out = s.run("layer.credit", &json!({"layer": "Grid", "credit": "  Data: Example Agency  "})).unwrap();
    assert_eq!(out["credit"], "Data: Example Agency");
    assert_eq!(exported(&mut s, &dir, "own.tif"), "Data: Example Agency");
    // The file keeps it in its Copyright tag, not only the answer.
    let written = geotiff::read(std::io::Cursor::new(std::fs::read(dir.0.join("own.tif")).unwrap()), "own").unwrap();
    assert_eq!(written.copyright.as_deref(), Some("Data: Example Agency"));
    // A credit typed over lines is one line of words in the credit line.
    s.run("layer.credit", &json!({"layer": "Grid", "credit": "Data:\n Example   Agency"})).unwrap();
    assert_eq!(exported(&mut s, &dir, "lines.tif"), "Data: Example Agency");
    // Empty shows none; null goes back to the file's.
    assert_eq!(s.run("layer.credit", &json!({"layer": "Grid", "credit": ""})).unwrap()["credit"], Value::Null);
    assert_eq!(exported(&mut s, &dir, "none.tif"), Value::Null);
    assert_eq!(s.run("layer.credit", &json!({"layer": "Grid", "credit": null})).unwrap()["credit"], "Survey Office");
}

#[test]
fn a_hidden_layers_credit_isnt_shown() {
    let dir = Dir::new("credit-hidden");
    let mut s = gridded(None);
    assert_eq!(exported(&mut s, &dir, "plain.tif"), Value::Null, "no credit, none kept");
    s.run("layer.credit", &json!({"layer": "Grid", "credit": "Example Agency"})).unwrap();
    s.run("layer.visibility", &json!({"layer": "Grid", "visible": false})).unwrap();
    assert_eq!(exported(&mut s, &dir, "hidden.tif"), Value::Null);
    s.run("layer.visibility", &json!({"layer": "Grid", "visible": true})).unwrap();
    s.run("layer.scaleRange", &json!({"layer": "Grid", "max": 100_000_000})).unwrap();
    assert_eq!(exported(&mut s, &dir, "out_of_range.tif"), Value::Null, "zoomed out past its range");
}

#[test]
fn a_layers_credit_follows_the_tile_layers_credits() {
    let dir = Dir::new("credit-order");
    let mut s = super::layout_credits::credited_with(&dir, "© Tiles");
    s.run("layer.credit", &json!({"layer": "Countries", "credit": "Boundaries: Example Agency"})).unwrap();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 20.0, "scale": 50_000_000})).unwrap();
    assert_eq!(exported(&mut s, &dir, "both.tif"), "© Tiles | Boundaries: Example Agency");
}

#[test]
fn layer_credit_refuses_what_it_cant_keep_and_undoes() {
    let mut s = gridded(None);
    let long = "x".repeat(rustgis_map::MAX_CREDIT + 1);
    let refused = s.run("layer.credit", &json!({"layer": "Grid", "credit": long})).unwrap_err();
    assert_eq!(refused, "credit is 501 characters; a layer's credit is at most 500");
    assert!(s.run("layer.credit", &json!({"layer": "Grid", "credit": 7})).is_err());
    assert!(s.run("layer.credit", &json!({"layer": "Grid"})).is_err(), "nothing given isn't taken as null");
    s.run("layer.credit", &json!({"layer": "Grid", "credit": "Example Agency"})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.map().layers[0].credit, None);
}

#[test]
fn a_saved_credit_requires_layer_credit_and_opens_again() {
    let mut s = gridded(None);
    let requires = |s: &Session| serde_json::to_value(&s.project).unwrap()["requires"].clone();
    assert!(!requires(&s).as_array().is_some_and(|r| r.contains(&json!("layer-credit"))), "{}", requires(&s));
    s.run("layer.credit", &json!({"layer": "Grid", "credit": "Example Agency"})).unwrap();
    assert!(requires(&s).as_array().is_some_and(|r| r.contains(&json!("layer-credit"))), "{}", requires(&s));
    let text = serde_json::to_string(&s.project).unwrap();
    let mut again = Session::new(Project::default());
    again.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(again.map().layers[0].credit.as_deref(), Some("Example Agency"));
    // An empty credit, showing none, is kept too.
    s.run("layer.credit", &json!({"layer": "Grid", "credit": ""})).unwrap();
    assert!(requires(&s).as_array().is_some_and(|r| r.contains(&json!("layer-credit"))), "{}", requires(&s));
}

/// A credit longer than `layer.credit` takes (a hand edit, a file's long copyright) is kept as it
/// is, saved again unchanged, and left out of the credit line, which holds 500 characters, whole
/// and said, rather than cut partway.
#[test]
fn a_credit_too_long_for_the_line_is_kept_and_left_out_with_a_notice() {
    let dir = Dir::new("credit-long");
    let mut s = gridded(None);
    s.run("layer.credit", &json!({"layer": "Grid", "credit": "Example Agency"})).unwrap();
    let mut saved = serde_json::to_value(&s.project).unwrap();
    let long = "y".repeat(rustgis_map::MAX_CREDIT + 20);
    saved["maps"][0]["layers"][0]["credit"] = json!(long);
    let mut again = Session::new(Project::default());
    again.run("project.openText", &json!({"text": saved.to_string()})).unwrap();
    assert_eq!(again.map().layers[0].credit.as_deref(), Some(long.as_str()), "kept whole");
    assert_eq!(serde_json::to_value(&again.project).unwrap()["maps"][0]["layers"][0]["credit"], json!(long), "saved unchanged");
    again.view_size = (300.0, 200.0);
    again.run("map.goToXY", &json!({"lon": 11.0, "lat": 41.0, "scale": 5_000_000})).unwrap();
    let mark = again.notice_mark();
    again.run("share.exportMap", &json!({"path": dir.0.join("long.png").display().to_string(), "width": 4000, "height": 100})).unwrap();
    let said: Vec<_> = again.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("credit line")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("1 of the map's credits left out of its credit line, which holds 500 characters"), "{said:?}");
    let coded = again.notices_since(mark).iter().filter(|n| n.text.contains("credit line")).filter_map(|n| n.loss()).collect::<Vec<_>>();
    assert_eq!(coded, [rustgis_data::loss::LossCode::DroppedCopyright]);
    // A credit that fits says nothing.
    again.run("layer.credit", &json!({"layer": "Grid", "credit": "Example Agency"})).unwrap();
    let mark = again.notice_mark();
    again.run("share.exportMap", &json!({"path": dir.0.join("short.png").display().to_string(), "width": 4000, "height": 100})).unwrap();
    assert!(again.notices_since(mark).iter().all(|n| !n.text.contains("credit line")), "{:?}", again.notices_since(mark));
}

/// A window of a cloud-optimised GeoTIFF read by range (`layer.addUrl` with `bbox`) keeps the
/// file's copyright as its credit, as the whole file read does.
#[test]
fn a_cog_window_keeps_the_files_credit() {
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 1.0 / 512.0, pixel_height: -1.0 / 512.0 };
    let mut r = Raster::new("Scene", 512, 512, vec![vec![1.0; 512 * 512]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    r.copyright = Some("Survey Office".into());
    let (base, _) = super::serve_ranges(rustgis_data::raster::cogwrite::write(&r, 0).unwrap());
    let mut s = world();
    s.run("layer.addUrl", &json!({"url": format!("{base}/scene.tif"), "bbox": [10.25, 45.5, 10.5, 45.75], "name": "Window"})).unwrap();
    let window = s.map().layer_by_name("Window").unwrap();
    assert_eq!(window.credit_shown(), Some("Survey Office"));
}

#[test]
fn the_layer_credit_fixture_opens_with_its_credit() {
    let p = Project::from_json(include_str!("../../../../schema/fixtures/layer_credit.rgis")).unwrap();
    assert_eq!(p.map().layers[0].credit.as_deref(), Some("Sites: Example Survey Office"));
    assert_eq!(serde_json::to_value(&p).unwrap()["requires"], json!(["layer-credit"]));
}
