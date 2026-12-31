//! A cloud-optimised GeoTIFF drawn as a tile layer (a dated series, a data cube's file) keeps its
//! stored values unless asked for physical units (#3955): then its values are drawn with their
//! band's scale and offset applied, its stretch and range in those units, said as a raster read
//! whole says it, and its project requires `raster-scaled`. A project saved before draws as it did.

use super::common::new_session;
use super::range_server_fixture::serve_ranges;
use super::scaled_raster_fixture::draw_until;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::cog::{Example, example_with};
use rustgis_engine::{Project, Session};
use serde_json::json;

/// Over 10°–11° E, 45°–46° N, pixel (x, y) storing (x + y) % 256; band 1 scaled by 0.1 (`scaled`).
fn file(scaled: bool) -> Vec<u8> {
    example_with(&Example { size: 64, tile: 16, scaled, ..Example::default() })
}

/// The tile layer named `name`'s address.
fn url(s: &Session, name: &str) -> String {
    s.map().tiles.iter().find(|t| t.name == name).map(|t| t.url.clone()).unwrap_or_else(|| panic!("no tile layer {name}"))
}

/// Draws until the layer's header has landed and is said.
fn landed(s: &mut Session, name: &str) {
    let name = name.to_string();
    draw_until(s, move |s| s.map().tiles.iter().any(|t| t.name == name && !t.headers_said.is_empty()));
}

/// A session on a blank basemap (set before tile layers are added: it replaces those that aren't
/// overlays).
fn blank() -> Session {
    let mut s = new_session(Project::default());
    s.run("map.basemap", &json!({"name": "blank"})).unwrap();
    s
}

/// The map over the file, drawn 128 pixels a side.
fn drawn(s: &mut Session) -> tiny_skia::Pixmap {
    s.run("map.zoomToExtent", &json!({"extent": [10.0, 45.0, 11.0, 46.0]})).unwrap();
    let png = rustgis_engine::cmd::share::map_png(s, Some(128.0), Some(128.0), None).unwrap();
    rustgis_engine::render::decode_png(&png).unwrap()
}

/// Two drawings alike but for rounding (the values and their range go through the scale apart).
fn alike(a: &tiny_skia::Pixmap, b: &tiny_skia::Pixmap) -> bool {
    a.data().len() == b.data().len() && a.data().iter().zip(b.data()).all(|(x, y)| x.abs_diff(*y) <= 1)
}

/// Whether a notice since `mark` says a scale isn't applied, and whether one says it is.
fn said(s: &Session, mark: u64) -> (bool, bool) {
    let n = s.notices_since(mark);
    (
        n.iter().any(|n| n.loss() == Some(LossCode::DroppedScale) && n.text.contains("not applied")),
        n.iter().any(|n| n.text.contains("band 1 scaled by 0.1 (GDAL metadata), values in physical units")),
    )
}

/// A dated series and a data cube's file added with `"scaled": true` are drawn in physical units:
/// said applied, not "not applied", their address keeping it, and their project requiring
/// `raster-scaled` and opening so again. Without it they keep their stored values and say so.
#[test]
fn a_dated_series_and_a_cube_are_drawn_in_physical_units_when_asked() {
    let (base, _) = serve_ranges(file(true));
    let mut s = new_session(Project::default());
    let adds = [
        ("series", json!({"url": format!("{base}/aeti_{{date:YYYY}}.tif"), "dates": ["2024-01-01", "2025-01-01"]})),
        ("cube", json!({"url": format!("{base}/aeti.tif"), "cube": true})),
    ];
    for (name, add) in &adds {
        for scaled in [true, false] {
            let mut p = add.clone();
            let name = format!("{name} {scaled}");
            p["name"] = json!(name);
            p["scaled"] = json!(scaled);
            let mark = s.notice_mark();
            s.run("layer.addUrl", &p).unwrap();
            landed(&mut s, &name);
            assert_eq!(said(&s, mark), (!scaled, scaled), "{name}: {:?}", s.notices_since(mark));
            assert_eq!(rustgis_engine::render::rustgis_tiles::cog::split(&url(&s, &name)).1.scaled, scaled, "{name}");
        }
    }
    let text = s.project.saved_text(None).unwrap().0;
    assert!(serde_json::to_value(&s.project).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("raster-scaled"))));
    let mut again = new_session(Project::default());
    let mark = again.notice_mark();
    again.run("project.openText", &json!({"text": text})).unwrap();
    for (name, _) in &adds {
        landed(&mut again, &format!("{name} true"));
        // Saved as a file is (the look kept past the address's other fragments), every date too.
        let t = again.map().tiles.iter().find(|t| t.name == format!("{name} true")).unwrap();
        let mut addresses = std::iter::once(&t.url).chain(&t.time_url).chain(t.time_urls.iter().map(|(_, u)| u));
        assert!(addresses.all(|u| rustgis_engine::render::rustgis_tiles::cog::split(u).1.scaled), "{name}: {}", t.url);
    }
    assert!(said(&again, mark).1, "{:?}", again.notices_since(mark));
}

/// Switched with `map.setTiles`, a cube's range is put in the new units, so it draws as it did; a
/// range in stored units taken as physical doesn't. A project saved before with its stored range
/// opens as it was, drawing the same and saying its scale isn't applied.
#[test]
fn switched_to_physical_units_a_cube_draws_as_it_did() {
    let (base, _) = serve_ranges(file(true));
    let mut s = blank();
    s.run("layer.addUrl", &json!({"url": format!("{base}/aeti.tif#range=0,100"), "cube": true, "name": "cube"})).unwrap();
    landed(&mut s, "cube");
    let stored = drawn(&mut s);
    let saved = s.project.saved_text(None).unwrap().0;
    s.run("map.setTiles", &json!({"name": "cube", "scaled": true})).unwrap();
    assert!(url(&s, "cube").ends_with("#range=0,10&cube=1&scaled=1"), "{}", url(&s, "cube"));
    assert!(alike(&stored, &drawn(&mut s)), "the range put in physical units draws the same");
    s.run("map.setTiles", &json!({"name": "cube", "range": [0, 100]})).unwrap();
    assert!(!alike(&stored, &drawn(&mut s)), "a stored range taken as physical draws otherwise");
    // Back to stored: put back in stored units, a range given with it taken as given.
    s.run("map.setTiles", &json!({"name": "cube", "scaled": false})).unwrap();
    assert!(url(&s, "cube").ends_with("#range=0,1000&cube=1"), "{}", url(&s, "cube"));
    s.run("map.setTiles", &json!({"name": "cube", "scaled": true, "range": [0, 100]})).unwrap();
    assert!(url(&s, "cube").ends_with("#range=0,100&cube=1&scaled=1"), "{}", url(&s, "cube"));
    // Saved before: stored, drawn the same, said.
    let mut before = blank();
    let mark = before.notice_mark();
    before.run("project.openText", &json!({"text": saved})).unwrap();
    landed(&mut before, "cube");
    assert!(!rustgis_engine::render::rustgis_tiles::cog::split(&url(&before, "cube")).1.scaled);
    assert!(alike(&stored, &drawn(&mut before)), "a project saved before draws as it did");
    assert_eq!(said(&before, mark), (true, false), "{:?}", before.notices_since(mark));
    assert!(serde_json::to_value(&before.project).unwrap().get("requires").is_none());
}

/// A switch that can't keep the range in the new units is refused, saying why, and changes
/// nothing: embeddings, bands shown scaled apart, a header not read yet, a layer that isn't a
/// GeoTIFF's. `"scaled"` given as null or text it doesn't read leaves the layer as it was; text
/// it reads switches it. Given for embeddings when they are added, it is said ignored.
#[test]
fn a_switch_that_cant_keep_the_range_is_refused() {
    let (base, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, bands: 3, scaled: true, ..Example::default() }));
    let mut s = new_session(Project::default());
    s.run("layer.addUrl", &json!({"url": format!("{base}/a.tif#bands=1,2,3&range=0,100"), "cube": true, "name": "rgb"})).unwrap();
    landed(&mut s, "rgb");
    let before = url(&s, "rgb");
    let e = s.run("map.setTiles", &json!({"name": "rgb", "scaled": true})).unwrap_err();
    assert!(e.contains("as the bands shown have different scales and offsets: give a range with scaled"), "{e}");
    assert_eq!(url(&s, "rgb"), before);
    // A range given with it: in the new units, nothing to put through.
    s.run("map.setTiles", &json!({"name": "rgb", "scaled": true, "range": [0, 10]})).unwrap();
    assert!(url(&s, "rgb").ends_with("&scaled=1"), "{}", url(&s, "rgb"));
    // Embeddings.
    let mark = s.notice_mark();
    s.run("layer.addUrl", &json!({"url": format!("{base}/e.tif#dequantize=aef"), "name": "aef", "scaled": true})).unwrap();
    assert!(
        s.notices_since(mark).iter().any(|n| n.text == "scaled was ignored because embeddings are dequantised from their stored values")
    );
    assert!(!url(&s, "aef").contains("scaled"));
    let e = s.run("map.setTiles", &json!({"name": "aef", "scaled": true})).unwrap_err();
    assert!(e.starts_with("embeddings are dequantised from their stored values"), "{e}");
    // Added with it in its address, they stay stored (said so as they land), and change as others.
    s.run("map.addTiles", &json!({"url": format!("{base}/e.tif#dequantize=aef&scaled=1"), "kind": "cog", "name": "aef2"})).unwrap();
    s.run("map.setTiles", &json!({"name": "aef2", "range": [-0.3, 0.3]})).unwrap();
    // A header not read yet.
    s.run("map.addTiles", &json!({"url": "http://127.0.0.1:9/none.tif#range=0,100&cube=1", "kind": "cog", "name": "away"})).unwrap();
    let e = s.run("map.setTiles", &json!({"name": "away", "scaled": true})).unwrap_err();
    assert!(e.contains("as its GeoTIFF's header isn't read yet"), "{e}");
    // Not a GeoTIFF's.
    s.run("map.addTiles", &json!({"url": "https://tiles.example/{z}/{x}/{y}.png", "name": "xyz"})).unwrap();
    let e = s.run("map.setTiles", &json!({"name": "xyz", "scaled": true})).unwrap_err();
    assert!(e.contains("scaled are for a cloud-optimised GeoTIFF's layer"), "{e}");
    s.run("map.setTiles", &json!({"name": "xyz", "scaled": null})).unwrap();
    // A negative scale turns the range round, and the greys with it: refused, unless given.
    let (neg, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, scaled: true, scale: Some(-1.0), ..Example::default() }));
    s.run("layer.addUrl", &json!({"url": format!("{neg}/n.tif#range=0,100"), "cube": true, "name": "neg"})).unwrap();
    landed(&mut s, "neg");
    let e = s.run("map.setTiles", &json!({"name": "neg", "scaled": true})).unwrap_err();
    assert!(e.contains("as its scale is negative, which would turn its greys round"), "{e}");
    s.run("map.setTiles", &json!({"name": "neg", "scaled": true, "range": [-100, 0]})).unwrap();
    // Dates of files of their own, whose scales may differ (one shown read only): refused, unless
    // given, the layer left as it was.
    let (one, _) = serve_ranges(file(true));
    let (other, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, scaled: true, scale: Some(0.2), ..Example::default() }));
    s.run("layer.addUrl", &json!({"url": format!("{one}/d.tif#range=0,100"), "cube": true, "name": "dated"})).unwrap();
    landed(&mut s, "dated");
    let t = s.map_mut().tiles.iter_mut().find(|t| t.name == "dated").unwrap();
    t.time_urls = vec![(1.0, t.url.clone()), (2.0, format!("{other}/d.tif#range=0,100&cube=1"))];
    let dates = |s: &Session| s.map().tiles.iter().find(|t| t.name == "dated").map(|t| (t.url.clone(), t.time_urls.clone()));
    let before = dates(&s);
    let e = s.run("map.setTiles", &json!({"name": "dated", "scaled": true})).unwrap_err();
    assert!(e.contains("as its dates are files of their own, whose scales may differ"), "{e}");
    assert_eq!(dates(&s), before);
    s.run("map.setTiles", &json!({"name": "dated", "scaled": true, "range": [0, 10]})).unwrap();
    assert!(dates(&s).unwrap().1.iter().all(|(_, u)| u.ends_with("#range=0,10&cube=1&scaled=1")));
    let e = s.run("map.setTiles", &json!({"name": "dated", "scaled": false})).unwrap_err();
    assert!(e.ends_with("give a range with scaled false"), "{e}");
    // What `"scaled"` is given as.
    s.run("layer.addUrl", &json!({"url": format!("{base}/b.tif"), "cube": true, "name": "plain"})).unwrap();
    landed(&mut s, "plain");
    for unread in [json!(null), json!([true]), json!("maybe")] {
        let mark = s.notice_mark();
        s.run("map.setTiles", &json!({"name": "plain", "scaled": unread})).unwrap();
        assert!(!url(&s, "plain").contains("scaled"), "{unread}");
        let told = s.notices_since(mark).iter().any(|n| n.text.contains("scaled"));
        assert_eq!(told, !unread.is_null(), "{unread}: {:?}", s.notices_since(mark));
    }
    s.run("map.setTiles", &json!({"name": "plain", "scaled": " Yes "})).unwrap();
    assert!(url(&s, "plain").ends_with("&scaled=1"), "{}", url(&s, "plain"));
    s.run("map.setTiles", &json!({"name": "plain", "scaled": false})).unwrap();
    assert!(!url(&s, "plain").contains("scaled"), "{}", url(&s, "plain"));
}
