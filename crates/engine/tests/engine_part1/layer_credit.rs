//! A layer's credit (`layer.credit`): a GeoTIFF's copyright until one is set, shown after the tile
//! layers' credits in the map's credit line and kept by a map exported to a GeoTIFF, and saved
//! with the project, which then requires `layer-credit`.

use crate::common::credit_fixture::Dir;
use crate::common::{new_session, world};
use crate::range_server_fixture::serve_ranges;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// A session with one small raster layer, "Grid", whose GeoTIFF has the copyright `copyright`.
fn gridded(copyright: Option<&str>) -> Session {
    let mut s = new_session(Project::default());
    s.map_mut().basemap = rustgis_map::Basemap::Blank;
    s.view_size = (300.0, 200.0);
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 1.0, pixel_height: -1.0 };
    let mut r = Raster::new("Grid", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    r.copyright = copyright.map(str::to_string);
    let bytes = geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "Grid", rustgis_map::RasterLayer::from_bytes(r, "grid.tif", bytes)).unwrap();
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
    let mut s = crate::common::credit_fixture::credited_with(&dir, "© Tiles");
    s.run("layer.credit", &json!({"layer": "Countries", "credit": "Boundaries: Example Agency"})).unwrap();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 20.0, "scale": 50_000_000})).unwrap();
    assert_eq!(exported(&mut s, &dir, "both.tif"), "© Tiles | Boundaries: Example Agency");
}

/// `layer.addData`'s `credit`: kept on each layer the file adds, as `layer.credit` would, and undone
/// with them.
#[test]
fn add_data_gives_its_layers_the_credit_given() {
    let dir = Dir::new("credit-add");
    let point = r#"{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [11.0, 41.0]}}"#;
    let sites = dir.0.join("sites.geojson");
    std::fs::write(&sites, format!(r#"{{"type": "FeatureCollection", "features": [{point}]}}"#)).unwrap();
    let mut s = gridded(Some("Survey Office"));
    s.run("layer.addData", &json!({"path": sites.display().to_string(), "credit": "  Data: Example Agency  "})).unwrap();
    let credits = |s: &Session| s.map().layers.iter().map(|l| l.credit_shown().map(str::to_string)).collect::<Vec<_>>();
    let shown =
        |s: &Session, name: &str| s.map().layers.iter().filter(|l| l.name.starts_with(name)).map(|l| l.credit.clone()).collect::<Vec<_>>();
    assert_eq!(shown(&s, "sites"), [Some("Data: Example Agency".to_string())]);
    assert_eq!(shown(&s, "Grid"), [None], "a layer already there keeps its own");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(credits(&s), [Some("Survey Office".to_string())], "one step");
    // Over what the file says: none for "", the file's for null.
    let grid = dir.0.join("grid.tif");
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 1.0, pixel_height: -1.0 };
    let mut r = Raster::new("grid", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    r.copyright = Some("Survey Office".into());
    std::fs::write(&grid, geotiff::write(&r, 0).unwrap()).unwrap();
    for (credit, want) in [(json!("Own"), Some("Own")), (json!(""), None), (json!(null), Some("Survey Office"))] {
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": grid.display().to_string(), "credit": credit})).unwrap();
        assert_eq!(credits(&s), [want.map(str::to_string)], "{credit}");
    }
}

/// A credit `layer.credit` would refuse stops the add before anything is added, and one given for a
/// file that adds no layer is said ignored.
#[test]
fn add_data_refuses_a_credit_it_cant_keep_and_says_one_with_no_layer() {
    let dir = Dir::new("credit-add-refused");
    let table = dir.0.join("names.csv");
    std::fs::write(&table, "name,people\nA,1\nB,2\n").unwrap();
    let table = table.display().to_string();
    let mut s = new_session(Project::default());
    let long = "x".repeat(rustgis_map::MAX_CREDIT + 1);
    let refused = s.run("layer.addData", &json!({"path": table, "credit": long})).unwrap_err();
    assert_eq!(refused, "credit is 501 characters; a layer's credit is at most 500");
    assert!(s.run("layer.addData", &json!({"path": table, "credit": 7})).is_err());
    assert!(s.project.tables.is_empty() && s.map().layers.is_empty(), "nothing added");
    for (credit, said) in [(json!("Example Agency"), 1), (json!(null), 0)] {
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": table, "credit": credit})).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(notices.iter().filter(|n| n.contains("credit")).count(), said, "{credit}: {notices:?}");
    }
}

/// A tile archive is a tile layer, which takes the credit in place of the archive's own, added again
/// too; "" can't take that away, and is said ignored.
#[test]
fn add_data_gives_a_tile_archives_layer_the_credit() {
    let dir = Dir::new("credit-add-tiles");
    let mut s = crate::common::credit_fixture::credited_with(&dir, "Archive Agency");
    let path = dir.0.join("tiles.mbtiles");
    let copy = dir.0.join("copy.mbtiles");
    std::fs::copy(&path, &copy).unwrap();
    let layers: Vec<_> = s.map().layers.iter().map(|l| l.credit.clone()).collect();
    for (file, credit, kept, said) in [
        (&copy, "Example Agency", ["Example Agency", ""], 0),
        (&copy, "Other Agency", ["Other Agency", ""], 0),
        (&copy, "", ["", ""], 1),
        (&path, "Example Agency", ["Example Agency", ""], 0),
    ] {
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": file.display().to_string(), "credit": credit})).unwrap();
        assert_eq!(s.map().tiles.iter().map(|t| t.attribution.as_str()).collect::<Vec<_>>(), kept, "{file:?} {credit}");
        assert_eq!(s.map().layers.iter().map(|l| l.credit.clone()).collect::<Vec<_>>(), layers);
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(notices.iter().filter(|n| n.contains("credit")).count(), said, "{credit}: {notices:?}");
    }
}

/// A file given by its contents, as the Python notebook map gives a small one, keeps its credit too.
#[test]
fn add_data_bytes_gives_its_layer_the_credit() {
    use base64::Engine;
    let point = r#"{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [10.0, 40.0]}}"#;
    let data = base64::engine::general_purpose::STANDARD.encode(format!(r#"{{"type": "FeatureCollection", "features": [{point}]}}"#));
    let mut s = new_session(Project::default());
    let add = |credit: serde_json::Value| json!({"fileName": "sites.geojson", "data": data, "credit": credit});
    assert!(s.run("layer.addDataBytes", &add(json!(7))).is_err());
    assert!(s.map().layers.is_empty(), "nothing added");
    s.run("layer.addDataBytes", &add(json!(" Example Agency "))).unwrap();
    assert_eq!(s.map().layers[0].credit.as_deref(), Some("Example Agency"));
}

/// An app that reads off its window refuses such a credit before it reads the grid, too.
#[test]
fn a_refused_credit_starts_no_read_ahead() {
    use base64::Engine;
    let grid = "ncols 2\nnrows 1\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2\n";
    let dir = Dir::new("credit-ahead");
    let path = dir.0.join("grid.asc");
    std::fs::write(&path, grid).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(grid);
    let mut s = new_session(Project::default());
    for (command, mut p) in [
        ("layer.addData", json!({"path": path.display().to_string()})),
        ("layer.addDataBytes", json!({"fileName": "grid.asc", "data": data})),
    ] {
        p["credit"] = json!("Example Agency");
        assert!(rustgis_engine::cmd::reads::read_ahead(&mut s, command, &p).unwrap().reads(), "{command}");
        p["credit"] = json!(7);
        let refused = rustgis_engine::cmd::reads::read_ahead(&mut s, command, &p).err();
        assert_eq!(refused.as_deref(), Some("credit is text, \"\" for none, or null for what the file says"), "{command}");
    }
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
    let mut again = new_session(Project::default());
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
    let mut again = new_session(Project::default());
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
    let (base, _) = serve_ranges(rustgis_data::raster::cogwrite::write(&r, 0).unwrap());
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

/// A layer made from others lists the credits its text joins, a bar in one of them its own.
#[test]
fn the_credit_sources_fixture_opens_with_each_credit() {
    let p = Project::from_json(include_str!("../../../../schema/fixtures/layer_credit_sources.rgis")).unwrap();
    assert_eq!(p.map().layers[0].credits_shown(), ["Survey | Registry", "Example Survey Office"]);
    assert_eq!(serde_json::to_value(&p).unwrap()["requires"], json!(["layer-credit", "layer-credit-sources"]));
    // The list alone, as a summary whose GeoTIFF holds its credits has it.
    let mut alone = p;
    alone.map_mut().layers[0].credit = None;
    assert_eq!(serde_json::to_value(&alone).unwrap()["requires"], json!(["layer-credit-sources"]));
}

/// A step that adds data with its credit isn't one a reader of `layer.credit` alone runs whole.
#[test]
fn the_add_data_credit_fixture_runs_with_its_credit() {
    let p = Project::from_json(include_str!("../../../../schema/fixtures/add_data_credit.rgis")).unwrap();
    assert_eq!(serde_json::to_value(&p).unwrap()["requires"], json!(["add-data-credit"]));
    let step = p.tasks[0].steps[0].clone();
    let mut s = new_session(p);
    s.run(&step.command, &step.params).unwrap();
    assert_eq!(s.map().layers[0].credit.as_deref(), Some("Survey Office"));
}
