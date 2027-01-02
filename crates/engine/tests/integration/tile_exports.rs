//! Exporting tiled imagery and animation frames.

use crate::common::is_warning;
use crate::common::layer_fixtures::with_raster;
use crate::common::new_session;
use rustgis_engine::{Project, Session};
use serde_json::json;

/// A tile layer's pictures are in a GeoTIFF of the view where they lie, and its credits in the
/// file's Copyright tag (#1561).
#[test]
fn export_map_to_geotiff_draws_tile_layers_and_keeps_their_credits() {
    use rustgis_data::raster::geotiff;
    let dir = std::env::temp_dir().join(format!("rustgis-map-tif-tiles-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let archive = dir.join("red.mbtiles");
    let mut red = tiny_skia::Pixmap::new(256, 256).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let c = rusqlite::Connection::open(&archive).unwrap();
    c.execute_batch(
        "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('name', 'Red'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '0'), ('attribution', '© Röd');",
    )
    .unwrap();
    c.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [red.encode_png().unwrap()]).unwrap();
    drop(c);
    let mut s = new_session(Project::default());
    s.map_mut().basemap = rustgis_map::Basemap::Blank;
    s.view_size = (300.0, 200.0);
    s.run("layer.addData", &json!({"path": archive.display().to_string()})).unwrap();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 20.0, "scale": 50_000_000})).unwrap();
    let path = dir.join("tiles.tif");
    let out = s.run("share.exportMap", &json!({"path": path.display().to_string()})).unwrap();
    // The answer has the credits whole; the tag holds ASCII, and the export says what it changed.
    assert_eq!(out["copyright"], "© Röd");
    let r = geotiff::read(std::io::Cursor::new(std::fs::read(&path).unwrap()), "tiles").unwrap();
    assert_eq!(r.copyright.as_deref(), Some("(c) R?d"));
    assert!(
        s.notices.iter().any(|n| n.text.contains("written with 1 © or ® as (c) or (R), 1 character as ? (the credits: \"© Röd\")")),
        "{:?}",
        s.notices
    );
    let credits: Vec<_> = s.notices.iter().filter(|n| n.text.contains("Copyright tag holds ASCII")).collect();
    assert_eq!(credits.len(), 1);
    assert_eq!(credits[0].loss(), Some(rustgis_data::loss::LossCode::ChangedEncoding));
    // The tiles had all come: nothing says the picture has gaps.
    assert!(!s.notices.iter().any(|n| n.text.contains("export again once")), "{:?}", s.notices);
    // The middle pixel is the tile's red.
    let i = 100 * r.width as usize + 150;
    let px: Vec<f32> = r.bands.iter().map(|b| b.data[i]).collect();
    assert_eq!(px, [255.0, 0.0, 0.0]);
    // ASCII credits say nothing; a © alone says it is written as (c).
    let n = s.notices.len();
    s.map_mut().tiles[0].attribution = "(c) Red".into();
    s.run("share.exportMap", &json!({"path": path.display().to_string()})).unwrap();
    assert!(!s.notices[n..].iter().any(|n| n.text.contains("Copyright tag")), "{:?}", &s.notices[n..]);
    let n = s.notices.len();
    s.map_mut().tiles[0].attribution = "© Red".into();
    s.run("share.exportMap", &json!({"path": path.display().to_string()})).unwrap();
    assert!(s.notices[n..].iter().any(|n| n.text.contains("written with 1 © or ® as (c) or (R) (the credits")), "{:?}", &s.notices[n..]);
    // A tile layer that can't be drawn (its archive gone) leaves a gap that would pass for data:
    // said, as a warning.
    let broken = dir.join("broken.mbtiles");
    let c = rusqlite::Connection::open(&broken).unwrap();
    c.execute_batch(
        "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('name', 'Broken'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '0');
         INSERT INTO tiles VALUES (0, 0, 0, x'00010203');",
    )
    .unwrap();
    drop(c);
    s.map_mut().tiles.clear();
    s.run("layer.addData", &json!({"path": broken.display().to_string()})).unwrap();
    // Its file gone before the map is drawn: the layer points at an archive that isn't there.
    // (Not by deleting `broken.mbtiles`: the session holds it open, and Windows refuses to
    // delete an open file.)
    let url = s.map().tiles[0].url.clone();
    let gone = url.strip_suffix("broken.mbtiles").map(|head| format!("{head}gone.mbtiles"));
    assert!(gone.is_some(), "{url}");
    assert!(!dir.join("gone.mbtiles").exists());
    s.map_mut().tiles[0].url = gone.unwrap_or_default();
    let n = s.notices.len();
    s.run("share.exportMap", &json!({"path": path.display().to_string()})).unwrap();
    // Said as a tile layer that couldn't be drawn, or (where the reader is slower to give up)
    // tiles still on their way: either way a warning that parts are empty.
    assert!(s.notices[n..].iter().any(|n| is_warning(&s, n) && n.text.contains("empty")), "{:?}", &s.notices[n..]);
    std::fs::remove_dir_all(&dir).ok();
}

/// Export Raster writes a tile layer alone: its tiles at the zoom asked, a pixel of the file for a
/// pixel of a tile, on their Web Mercator grid, with their alpha and credits; a zoom past the
/// service's enlarges its deepest tiles; too many tiles are refused, saying why (#1561).
#[test]
fn export_raster_puts_a_tile_layer_s_tiles_together() {
    use rustgis_data::raster::{ColorHint, Crs, geotiff};
    let dir = std::env::temp_dir().join(format!("rustgis-tile-raster-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let archive = dir.join("quarters.mbtiles");
    let tile = |c: Option<(u8, u8, u8)>| {
        let mut pm = tiny_skia::Pixmap::new(256, 256).unwrap();
        if let Some((r, g, b)) = c {
            pm.fill(tiny_skia::Color::from_rgba8(r, g, b, 255));
        }
        pm.encode_png().unwrap()
    };
    let c = rusqlite::Connection::open(&archive).unwrap();
    c.execute_batch(
        "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('name', 'Quarters'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '1'), ('attribution', 'Quarter Co');",
    )
    .unwrap();
    // Zoom 1, rows counted from the south: red north-west, green north-east, blue south-west and
    // nothing (see-through) south-east.
    for (x, y, colour) in [(0, 1, Some((255, 0, 0))), (1, 1, Some((0, 255, 0))), (0, 0, Some((0, 0, 255))), (1, 0, None)] {
        c.execute("INSERT INTO tiles VALUES (1, ?1, ?2, ?3)", rusqlite::params![x, y, tile(colour)]).unwrap();
    }
    c.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [tile(Some((255, 255, 0)))]).unwrap();
    drop(c);
    let mut s = new_session(Project::default());
    s.view_size = (300.0, 200.0);
    s.run("layer.addData", &json!({"path": archive.display().to_string()})).unwrap();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 20.0, "scale": 50_000_000})).unwrap();
    let path = dir.join("world.tif");
    let at = |p: &std::path::Path| p.display().to_string();
    let world = json!([-180, -85.06, 180, 85.06]);
    let out = s.run("share.exportRaster", &json!({"tiles": 0, "path": at(&path), "bbox": world, "zoom": 1})).unwrap();
    assert_eq!(
        (out["width"].as_u64(), out["height"].as_u64(), out["zoom"].as_u64(), out["tiles"].as_u64()),
        (Some(512), Some(512), Some(1), Some(4))
    );
    assert_eq!(out["copyright"], "Quarter Co");
    let r = geotiff::read(std::io::Cursor::new(std::fs::read(&path).unwrap()), "world").unwrap();
    assert_eq!((r.width, r.height, r.crs), (512, 512, Crs::WebMercator));
    assert_eq!(r.color, ColorHint::Rgb { alpha: true });
    assert_eq!(r.copyright.as_deref(), Some("Quarter Co"));
    let half = rustgis_geom::MERCATOR_R * std::f64::consts::PI;
    let t = r.transform;
    assert!((t.origin_x + half).abs() < 1e-6 && (t.origin_y - half).abs() < 1e-6, "{t:?}");
    assert!((t.pixel_width - half / 256.0).abs() < 1e-6 && (t.pixel_height + half / 256.0).abs() < 1e-6, "{t:?}");
    let px = |col: usize, row: usize| -> Vec<f32> { r.bands.iter().map(|b| b.data[row * 512 + col]).collect() };
    assert_eq!(px(100, 100), [255.0, 0.0, 0.0, 255.0]);
    assert_eq!(px(400, 100), [0.0, 255.0, 0.0, 255.0]);
    assert_eq!(px(100, 400), [0.0, 0.0, 255.0, 255.0]);
    assert_eq!(px(400, 400)[3], 0.0);
    // The tiles had all come: nothing says it has gaps.
    assert!(!s.notices.iter().any(|n| n.text.contains("parts of it")), "{:?}", s.notices);
    // A box takes the pixels it touches, of the tile it is in.
    let out = s.run("share.exportRaster", &json!({"tiles": "Quarters", "path": at(&path), "bbox": [10, 10, 20, 20], "zoom": 1})).unwrap();
    assert_eq!(out["tiles"], 1);
    let r = geotiff::read(std::io::Cursor::new(std::fs::read(&path).unwrap()), "box").unwrap();
    assert!(r.bands[1].data.iter().all(|v| *v == 255.0) && r.bands[0].data.iter().all(|v| *v == 0.0));
    // Past the service's deepest zoom its tiles are enlarged, and it says so.
    let n = s.notices.len();
    let out = s.run("share.exportRaster", &json!({"tiles": 0, "path": at(&path), "bbox": world, "zoom": 2})).unwrap();
    assert_eq!(out["width"], 1024);
    assert!(s.notices[n..].iter().any(|n| n.text.contains("tiles to zoom 1 only")), "{:?}", &s.notices[n..]);
    // Its zoom 0 is its own tile, 256 pixels for the world.
    let out = s.run("share.exportRaster", &json!({"tiles": 0, "path": at(&path), "bbox": world, "zoom": 0})).unwrap();
    assert_eq!(out["width"], 256);
    // Too many pixels or tiles are refused, saying which zoom fits.
    let e = s.run("share.exportRaster", &json!({"tiles": 0, "path": at(&path), "bbox": [0, 0, 10, 10], "zoom": 12})).unwrap_err();
    assert!(e.contains("more than the 1024 an export fetches") || e.contains("8192"), "{e}");
    assert!(e.contains("fits)"), "{e}");
    // The tile layer picked in the Layers pane is the one written, at the zoom the view shows.
    s.run("map.selectTiles", &json!({"index": 0})).unwrap();
    let out = s.run("share.exportRaster", &json!({"path": at(&path)})).unwrap();
    assert!(out["zoom"].as_u64().is_some_and(|z| z <= 1), "{out}");
    // A raster layer named beside the tile layer is refused, not dropped.
    let e = s.run("share.exportRaster", &json!({"tiles": 0, "layer": "Cities", "path": at(&path)})).unwrap_err();
    assert!(e.contains("name one layer"), "{e}");
    // Named wrongly, or with a band, it is refused.
    assert!(s.run("share.exportRaster", &json!({"tiles": "Nowhere", "path": at(&path)})).unwrap_err().contains("no tile layer 'Nowhere'"));
    assert!(s.run("share.exportRaster", &json!({"tiles": 0, "path": at(&path), "band": 1})).is_err());
    assert!(s.run("share.exportRaster", &json!({"tiles": 0, "path": at(&path), "bbox": [5, 0, 1, 1]})).is_err());
    // Past 1024 tiles within 8192 pixels a side: refused for the tiles, with a zoom that fits.
    let deep = dir.join("deep.mbtiles");
    let c = rusqlite::Connection::open(&deep).unwrap();
    c.execute_batch(
        "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('name', 'Deep'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '20');",
    )
    .unwrap();
    c.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [tile(Some((9, 9, 9)))]).unwrap();
    drop(c);
    s.run("layer.addData", &json!({"path": at(&deep)})).unwrap();
    let d = s.map().tiles.iter().position(|t| t.name.eq_ignore_ascii_case("deep")).unwrap();
    let e =
        s.run("share.exportRaster", &json!({"tiles": d, "path": at(&path), "bbox": [0.01, 0.01, 1.409, 1.409], "zoom": 13})).unwrap_err();
    assert!(e.contains("1089 tiles, more than the 1024"), "{e}");
    assert!(e.contains("(zoom 12 fits)"), "{e}");
    // A bbox with an element that isn't a number is refused, not read without it.
    assert!(s.run("share.exportRaster", &json!({"tiles": d, "path": at(&path), "bbox": [10, null, 20, 30, 40]})).is_err());
    // A raster layer is written whole: a box or zoom for it is refused, not dropped.
    s.run("layer.addData", &json!({"path": at(&path)})).unwrap();
    let raster = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    let e = s.run("share.exportRaster", &json!({"layer": raster, "path": at(&dir.join("r.tif")), "bbox": [0, 0, 1, 1]})).unwrap_err();
    assert!(e.contains("for a tile layer"), "{e}");
    // That layer reads the file now, so the rest is written beside it.
    let path = dir.join("beside.tif");
    // Lossy both ways: a box where nothing is drawn (the see-through quarter) says so…
    let warned = |s: &Session, n: usize, what: &str| s.notices[n..].iter().any(|x| is_warning(s, x) && x.text.contains(what));
    let n = s.notices.len();
    s.run("share.exportRaster", &json!({"tiles": "Quarters", "path": at(&path), "bbox": [10, -20, 20, -10], "zoom": 1})).unwrap();
    assert!(warned(&s, n, "drew nothing in the box at zoom 1"), "{:?}", &s.notices[n..]);
    // …and so does a tile that can't be drawn, with how many blocks and errors.
    let broken = dir.join("broken.mbtiles");
    let c = rusqlite::Connection::open(&broken).unwrap();
    c.execute_batch(
        "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('name', 'Broken'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '0');
         INSERT INTO tiles VALUES (0, 0, 0, x'00010203');",
    )
    .unwrap();
    drop(c);
    s.run("layer.addData", &json!({"path": at(&broken)})).unwrap();
    let i = s.map().tiles.iter().position(|t| t.name.eq_ignore_ascii_case("broken")).unwrap();
    // A tile it can't read is a gap, said with how many blocks and tiles, and why.
    let n = s.notices.len();
    s.run("share.exportRaster", &json!({"tiles": i, "path": at(&path), "bbox": world, "zoom": 0})).unwrap();
    assert!(
        warned(&s, n, "in 1 of its 1 block(s), broken couldn't be drawn whole (1 tile(s) couldn't be fetched or read)"),
        "{:?}",
        &s.notices[n..]
    );
    // Over two blocks, each tile that fails is counted once, the one on their edge too: every
    // tile of this archive fails, so as many fail as the export fetches.
    let bad = dir.join("bad.mbtiles");
    let c = rusqlite::Connection::open(&bad).unwrap();
    c.execute_batch(
        "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('name', 'Bad'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '4');",
    )
    .unwrap();
    for x in 0..16 {
        for y in 0..16 {
            c.execute("INSERT INTO tiles VALUES (4, ?1, ?2, x'00010203')", [x, y]).unwrap();
        }
    }
    drop(c);
    s.run("layer.addData", &json!({"path": at(&bad)})).unwrap();
    let b = s.map().tiles.iter().position(|t| t.name.eq_ignore_ascii_case("bad")).unwrap();
    let n = s.notices.len();
    let out = s.run("share.exportRaster", &json!({"tiles": b, "path": at(&path), "bbox": [-170, -60, 50, 60], "zoom": 4})).unwrap();
    assert!(out["width"].as_u64().is_some_and(|w| w > 2048), "{out}");
    // 11 columns (pixels 113 to 2617 of 4096) by 8 rows (1189 to 2907) of 256-pixel tiles.
    let fetched = out["tiles"].as_u64().unwrap();
    assert_eq!(fetched, 88);
    assert!(
        warned(&s, n, &format!("in 2 of its 2 block(s), Bad couldn't be drawn whole ({fetched} tile(s)"))
            || warned(&s, n, &format!("in 2 of its 2 block(s), bad couldn't be drawn whole ({fetched} tile(s)")),
        "{:?}",
        &s.notices[n..]
    );
    // Its archive gone: refused, or written with the gap said, never quietly.
    let i = s.map().tiles.iter().position(|t| t.name.eq_ignore_ascii_case("broken")).unwrap();
    let gone = s.map().tiles[i].url.replace("broken", "gone");
    s.map_mut().tiles[i].url = gone;
    let n = s.notices.len();
    if s.run("share.exportRaster", &json!({"tiles": i, "path": at(&path), "bbox": world, "zoom": 0})).is_ok() {
        assert!(warned(&s, n, "couldn't be drawn whole") || warned(&s, n, "hadn't come after the wait"), "{:?}", &s.notices[n..]);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// An animation's frames say a layer drawn without its cast shadows once for the export, about
/// the export, not once a frame.
#[test]
fn an_animation_export_says_its_missing_cast_shadows_once() {
    let mut s = with_raster();
    s.run("layer.zoomTo", &json!({"layer": "scene"})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 1})).unwrap();
    s.run("time.set", &json!({"dates": ["2020-01-01", "2020-01-02", "2020-01-03"], "date": "2020-01-01"})).unwrap();
    // Read in place with only its overview held: no whole grid to trace.
    let rl = s.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap();
    rl.in_place = true;
    let mut r = (**rl.preview_ok("test fixture").unwrap()).clone();
    r.overview = Some((800, 600));
    rl.data = Some(rustgis_data::raster::LayerPixels::new(std::sync::Arc::new(r)));
    let dir = std::env::temp_dir().join(format!("rustgis-orbit-shadows-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (command, what) in [("map.exportOrbit", "The orbit: scene: "), ("time.export", "The time animation: scene: ")] {
        let from = s.notices.len();
        let path = dir.join(format!("{command}.zip")).display().to_string();
        assert_eq!(s.run(command, &json!({"path": path, "frames": 3, "width": 96, "height": 64})).unwrap()["frames"], 3);
        let said: Vec<&str> =
            s.notices[from..].iter().map(|n| n.text.as_str()).filter(|t| t.contains("cast shadows aren't drawn")).collect();
        assert!(said.len() == 1 && said[0].starts_with(what), "{command}: {said:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
