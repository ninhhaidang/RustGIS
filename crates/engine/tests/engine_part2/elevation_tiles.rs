//! `raster.elevationFromTiles`: a DEM of heights in metres made from elevation tiles (#4460).
use super::common::new_session;
#[cfg(not(target_arch = "wasm32"))]
use super::process_fixture::isolate_process_test;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

const TILES: &str = "https://dem.example/{z}/{x}/{y}.png";
const BOX: [f64; 4] = [10.0, 45.0, 10.04, 45.04];
const ZOOM: u8 = 12;

/// A Terrarium tile (R × 256 + G + B / 256 − 32768) of one height everywhere.
fn tile_png(height: f64) -> Vec<u8> {
    let v = height + 32768.0;
    let (r, g, b) = ((v / 256.0).floor(), (v % 256.0).floor(), (v.fract() * 256.0).floor());
    let mut pm = tiny_skia::Pixmap::new(256, 256).unwrap();
    pm.fill(tiny_skia::Color::from_rgba8(r as u8, g as u8, b as u8, 255));
    pm.encode_png().unwrap()
}

/// A tile picture `side` cells across, all one colour (a size a source may answer with, or not).
fn picture(side: u32) -> Vec<u8> {
    let mut pm = tiny_skia::Pixmap::new(side, side).unwrap();
    pm.fill(tiny_skia::Color::from_rgba8(131, 232, 0, 255));
    pm.encode_png().unwrap()
}

/// A tile's column and row from its address.
fn xy(url: &str) -> (u32, u32) {
    let mut parts = url.strip_prefix("https://dem.example/").unwrap().trim_end_matches(".png").split('/').skip(1);
    (parts.next().unwrap().parse().unwrap(), parts.next().unwrap().parse().unwrap())
}

/// The height a tile has: it grows to the east and to the south, so the grid's corners tell
/// the north-west from the south-east.
fn height(x: u32, y: u32) -> f64 {
    f64::from(x) * 10.0 + f64::from(y)
}

/// The columns and rows of the tiles covering `BOX` at `ZOOM`, worked out here independently.
fn range() -> ((u32, u32), (u32, u32)) {
    let n = f64::from(1u32 << ZOOM);
    let col = |lon: f64| ((lon + 180.0) / 360.0 * n).floor() as u32;
    let row = |lat: f64| ((1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0 * n).floor() as u32;
    ((col(BOX[0]), col(BOX[2])), (row(BOX[3]), row(BOX[1])))
}

fn params() -> Value {
    json!({"bbox": BOX, "zoom": ZOOM, "tiles": TILES, "name": "dem"})
}

/// The tiles come in, are joined north-up on the box's UTM grid with the cell size said, and the
/// layer is a one-band float raster of metres.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn tiles_make_a_dem_on_the_utm_grid() {
    if isolate_process_test("elevation_tiles::tiles_make_a_dem_on_the_utm_grid") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|url, done| {
        let (x, y) = xy(&url);
        done(Ok(tile_png(height(x, y))));
    });
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("raster.elevationFromTiles", &params()).unwrap();
    let layer = s.map().layer_by_name("dem").unwrap();
    let r = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    // The box's UTM zone (zone 32 north), one band.
    assert_eq!(r.crs, rustgis_data::raster::Crs::Epsg(32632));
    assert_eq!(r.band_count(), 1);
    // A cell is about a tile cell on the ground: 2 π R / 2^12 / 256 × cos 45° = 27 m, not Web Mercator's 38 m.
    assert!((r.transform.pixel_width - 27.0).abs() < 0.5, "{}", r.transform.pixel_width);
    assert!(r.transform.pixel_height < 0.0);
    let data = &r.bands[0].data;
    let ((x0, x1), (y0, y1)) = range();
    let (low, high) = (height(x0, y0) as f32, height(x1, y1) as f32);
    let finite: Vec<f32> = data.iter().copied().filter(|v| v.is_finite()).collect();
    assert!(finite.len() > data.len() / 2, "{} of {} cells", finite.len(), data.len());
    assert!(finite.iter().all(|v| (low - 0.5..=high + 0.5).contains(v)), "heights outside {low}..{high}");
    // North-up: the first cell holds the north-west tile's height, the last the south-east's.
    assert!((finite[0] - low).abs() < 1.0, "{} vs {low}", finite[0]);
    assert!((finite[finite.len() - 1] - high).abs() < 1.0, "{} vs {high}", finite[finite.len() - 1]);
    // The cell size is said, and no loss is.
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.text.contains("elevation tiles at zoom 12 have cells about 27")), "{notices:?}");
    assert!(notices.iter().all(|n| n.loss().is_none()), "{notices:?}");
}

/// A tile that fails leaves its cells without a value and says how many, with the loss code; the
/// other tiles are kept.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_failed_tile_leaves_no_value_and_says_so() {
    if isolate_process_test("elevation_tiles::a_failed_tile_leaves_no_value_and_says_so") {
        return;
    }
    let ((x0, _), (y0, _)) = range();
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |url, done| {
        let (x, y) = xy(&url);
        if (x, y) == (x0, y0) { done(Err("http status: 500".into())) } else { done(Ok(tile_png(height(x, y)))) }
    });
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("raster.elevationFromTiles", &params()).unwrap();
    let r = s.map().layer_by_name("dem").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().clone();
    let data = &r.bands[0].data;
    assert!(data.iter().any(|v| v.is_nan()), "the failed tile's cells have no value");
    assert!(data.iter().any(|v| v.is_finite()), "the others are kept");
    let said: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedElevationTiles))
        .map(|n| n.text.clone())
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("1 of") && said[0].contains("zoom 12"), "{}", said[0]);
}

/// With no tile read at all there is no raster: an error that says what to check.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn no_tile_at_all_is_an_error() {
    if isolate_process_test("elevation_tiles::no_tile_at_all_is_an_error") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, done| done(Err("http status: 404".into())));
    let mut s = new_session(Project::default());
    let layers = s.map().layers.len();
    let e = s.run("raster.elevationFromTiles", &params()).unwrap_err().to_string();
    assert!(e.contains("no elevation tile could be read") && e.contains("tiles address"), "{e}");
    assert_eq!(s.map().layers.len(), layers, "no layer is made");
}

/// What can't be made is refused before any tile is asked for, with a way out.
#[test]
fn bad_parameters_are_refused_with_a_way_out() {
    let mut s = new_session(Project::default());
    let run = |s: &mut Session, p: Value| s.run("raster.elevationFromTiles", &p).unwrap_err().to_string();
    // A box with west past east, or south past north, is the shared box check's to refuse.
    assert!(run(&mut s, json!({"bbox": [10.1, 45.0, 10.0, 45.1], "tiles": TILES})).contains("bbox is [west, south, east, north]"));
    assert!(run(&mut s, json!({"bbox": [10.0, 45.1, 10.1, 45.0], "tiles": TILES})).contains("bbox is [west, south, east, north]"));
    assert!(run(&mut s, json!({"bbox": BOX, "tiles": "https://dem.example/{z}/{x}.png"})).contains("{z}, {x} and {y}"));
    assert!(run(&mut s, json!({"bbox": BOX, "tiles": "ftp://dem.example/{z}/{x}/{y}.png"})).contains("http or https"));
    assert!(run(&mut s, json!({"bbox": BOX, "tiles": "http://dem.example/{z}/{x}/{y}.png?key=SECRET"})).contains("must use https"));
    assert!(run(&mut s, json!({"bbox": BOX, "tiles": "http://user:pass@dem.example/{z}/{x}/{y}.png"})).contains("must use https"));
    assert!(run(&mut s, json!({"bbox": BOX, "tiles": TILES, "zoom": 19})).contains("0 to 18"));
    assert!(run(&mut s, json!({"bbox": BOX, "tiles": TILES, "encoding": "rainbow"})).contains("terrarium or mapbox"));
    assert!(run(&mut s, json!({"bbox": BOX, "tiles": TILES, "cellSize": 0})).contains("above 0"));
    // A big box at a fine zoom is too many tiles: lower the zoom or shrink the box.
    let e = run(&mut s, json!({"bbox": [0.0, 0.0, 10.0, 10.0], "tiles": TILES, "zoom": 18}));
    assert!(e.contains("tiles cover the box") && e.contains("lower zoom or a smaller bbox"), "{e}");
    // Near the pole there is no UTM zone to default to: say to give a crs.
    let e = run(&mut s, json!({"bbox": [0.0, 84.5, 1.0, 85.0], "tiles": TILES, "zoom": 6}));
    assert!(e.contains("give a crs"), "{e}");
}

/// A source answering with pictures too large to be elevation tiles gives no raster, and the run
/// keeps none of them: each is dropped as it is read, never joined.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pictures_of_the_wrong_size_are_not_heights() {
    if isolate_process_test("elevation_tiles::pictures_of_the_wrong_size_are_not_heights") {
        return;
    }
    let big = picture(2048);
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |_, done| done(Ok(big.clone())));
    let mut s = new_session(Project::default());
    let e = s.run("raster.elevationFromTiles", &params()).unwrap_err().to_string();
    assert!(e.contains("no elevation tile could be read") && e.contains("not square pictures of 16 to 1024"), "{e}");
    assert!(s.map().layer_by_name("dem").is_none());
}

/// One odd tile (the first in the box, a tiny picture) doesn't decide the size of the rest: it is
/// the one counted as not heights, and the raster is made from the others.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn one_odd_tile_does_not_decide_the_size() {
    if isolate_process_test("elevation_tiles::one_odd_tile_does_not_decide_the_size") {
        return;
    }
    let ((x0, _), (y0, _)) = range();
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |url, done| {
        let (x, y) = xy(&url);
        done(Ok(if (x, y) == (x0, y0) { picture(8) } else { tile_png(height(x, y)) }));
    });
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("raster.elevationFromTiles", &params()).unwrap();
    let r = s.map().layer_by_name("dem").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().clone();
    assert!(r.bands[0].data.iter().any(|v| v.is_finite()), "the other tiles are kept");
    let said: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedElevationTiles))
        .map(|n| n.text.clone())
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("1 of") && said[0].contains("were not heights"), "{}", said[0]);
}

/// A typed `crs` that is read with a caveat says it; a plain code says nothing of the kind.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_typed_crs_with_a_caveat_is_said() {
    if isolate_process_test("elevation_tiles::a_typed_crs_with_a_caveat_is_said") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|url, done| {
        let (x, y) = xy(&url);
        done(Ok(tile_png(height(x, y))));
    });
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("raster.elevationFromTiles", &params()).unwrap();
    let plain = s.notices_since(mark);
    assert!(plain.iter().all(|n| !n.text.contains("NTv2")), "{plain:?}");
    let mark = s.notice_mark();
    let mut typed = params();
    typed["name"] = json!("dem2");
    typed["crs"] = json!(WKT_WITH_A_GRID);
    s.run("raster.elevationFromTiles", &typed).unwrap();
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("NTv2 transformation to WGS 84 (conus)")), "{said:?}");
}

/// A box reaching past the tiles' latitudes is cut, and the notice says so; userinfo, fragments
/// and secret query keys stay out of the answer while plain query parameters stay.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_box_past_the_tiles_is_cut_and_said_and_a_key_is_kept_out() {
    if isolate_process_test("elevation_tiles::a_box_past_the_tiles_is_cut_and_said_and_a_key_is_kept_out") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, done| done(Ok(tile_png(100.0))));
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    let out = s
        .run(
            "raster.elevationFromTiles",
            &json!({"bbox": [10.0, 84.9, 10.5, 89.0], "zoom": 3, "crs": 3857, "cellSize": 20000, "tiles": "https://user:secretpass@example.org/{z}/{x}/{y}.png?key=SECRETKEY&v=1#token=FRAGSECRET", "name": "polar"}),
        )
        .unwrap();
    let shown = format!("{out:?}");
    assert!(!shown.contains("SECRETKEY"), "{shown}");
    assert!(!shown.contains("secretpass"), "{shown}");
    assert!(!shown.contains("user:"), "{shown}");
    assert!(!shown.contains("FRAGSECRET"), "{shown}");
    assert!(shown.contains("v=1"), "{shown}");
    let notices = s.notices_since(mark);
    let cut: Vec<_> = notices.iter().filter(|n| n.text.contains("so it was cut there")).collect();
    assert!(cut.len() == 1 && cut[0].loss() == Some(rustgis_data::loss::LossCode::ChangedElevationBox), "{notices:?}");
}

const WKT_WITH_A_GRID: &str = r#"BOUNDCRS[SOURCECRS[PROJCRS["unknown",BASEGEOGCRS["unknown",DATUM["North American Datum 1927",ELLIPSOID["Clarke 1866",6378206.4,294.978698213898,LENGTHUNIT["metre",1]],ID["EPSG",6267]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8901]]],CONVERSION["UTM zone 17N",METHOD["Transverse Mercator",ID["EPSG",9807]],PARAMETER["Latitude of natural origin",0,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8801]],PARAMETER["Longitude of natural origin",-81,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8802]],PARAMETER["Scale factor at natural origin",0.9996,SCALEUNIT["unity",1],ID["EPSG",8805]],PARAMETER["False easting",500000,LENGTHUNIT["metre",1],ID["EPSG",8806]],PARAMETER["False northing",0,LENGTHUNIT["metre",1],ID["EPSG",8807]],ID["EPSG",16017]],CS[Cartesian,2],AXIS["(E)",east,ORDER[1],LENGTHUNIT["metre",1,ID["EPSG",9001]]],AXIS["(N)",north,ORDER[2],LENGTHUNIT["metre",1,ID["EPSG",9001]]]]],TARGETCRS[GEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],CS[ellipsoidal,2],AXIS["latitude",north,ORDER[1],ANGLEUNIT["degree",0.0174532925199433]],AXIS["longitude",east,ORDER[2],ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG",4326]]],ABRIDGEDTRANSFORMATION["unknown to WGS84",METHOD["NTv2",ID["EPSG",9615]],PARAMETERFILE["Latitude and longitude difference file","conus",ID["EPSG",8656]]]]"#;

/// Pixels that aren't opaque aren't heights: their cells have no value, and the count is said with
/// the loss code.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn transparent_pixels_are_not_heights_and_are_counted() {
    if isolate_process_test("elevation_tiles::transparent_pixels_are_not_heights_and_are_counted") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, done| {
        let mut pm = tiny_skia::Pixmap::new(256, 256).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(131, 232, 0, 255));
        // Clear the southern half of each tile so transparent cells definitely fall inside BOX.
        let total = pm.pixels().len();
        for px in pm.pixels_mut().iter_mut().skip(total / 2) {
            *px = tiny_skia::PremultipliedColorU8::TRANSPARENT;
        }
        done(Ok(pm.encode_png().unwrap()));
    });
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("raster.elevationFromTiles", &params()).unwrap();
    let said: Vec<_> =
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedElevationTiles)).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    let ((x0, x1), (y0, y1)) = range();
    let tiles = ((x1 - x0 + 1) * (y1 - y0 + 1)) as usize;
    let expected = tiles * (256 * 256 / 2);
    assert!(said[0].text.contains(&format!("{expected} cells")), "{}", said[0].text);
    let r = s.map().layer_by_name("dem").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert!(r.bands[0].data.iter().any(|v| v.is_nan()), "transparent tile pixels must become NaN in output");
    assert!(r.bands[0].data.iter().any(|v| v.is_finite()), "opaque tile pixels must stay finite");
}

/// Failed tiles and transparent pixels in the same run produce a single DroppedElevationTiles
/// notice carrying both counts.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn failed_tile_and_transparent_pixels_emit_one_loss_notice() {
    if isolate_process_test("elevation_tiles::failed_tile_and_transparent_pixels_emit_one_loss_notice") {
        return;
    }
    let ((x0, _), (y0, _)) = range();
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |url, done| {
        let (x, y) = xy(&url);
        if (x, y) == (x0, y0) {
            done(Err("http status: 500".into()));
            return;
        }
        let mut pm = tiny_skia::Pixmap::new(256, 256).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(131, 232, 0, 255));
        for px in pm.pixels_mut().iter_mut().take(10) {
            *px = tiny_skia::PremultipliedColorU8::TRANSPARENT;
        }
        done(Ok(pm.encode_png().unwrap()));
    });
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("raster.elevationFromTiles", &params()).unwrap();
    let said: Vec<_> =
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedElevationTiles)).collect();
    assert_eq!(said.len(), 1, "expected one combined notice: {said:?}");
    assert!(said[0].text.contains("1 of") && said[0].text.contains("were not opaque"), "{}", said[0].text);
}

/// If every output cell in the requested box falls on missing or transparent pixels (even when
/// opaque pixels exist elsewhere in the tile), refuse with an error instead of adding an all-NaN
/// layer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn empty_projected_output_is_an_error() {
    if isolate_process_test("elevation_tiles::empty_projected_output_is_an_error") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, done| {
        // Put one opaque pixel at the far north-west corner (outside the requested box inside tile 0/0/0)
        // and leave the rest of the tile transparent.
        let mut pm = tiny_skia::Pixmap::new(256, 256).unwrap();
        if let Some(first) = pm.pixels_mut().first_mut() {
            *first = tiny_skia::PremultipliedColorU8::from_rgba(131, 232, 0, 255).unwrap();
        }
        done(Ok(pm.encode_png().unwrap()));
    });
    let mut s = new_session(Project::default());
    let layers = s.map().layers.len();
    let e = s
        .run("raster.elevationFromTiles", &json!({"bbox": [10.0, 0.0, 12.0, 2.0], "zoom": 0, "tiles": TILES, "name": "empty"}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("no cell of the output grid holds a height"), "{e}");
    assert_eq!(s.map().layers.len(), layers, "no layer is made");
}

/// Using the default catalogue source preserves its provider attribution in the raster's copyright.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn default_source_preserves_provider_attribution() {
    if isolate_process_test("elevation_tiles::default_source_preserves_provider_attribution") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, done| done(Ok(tile_png(100.0))));
    let mut s = new_session(Project::default());
    s.run("raster.elevationFromTiles", &json!({"bbox": BOX, "zoom": ZOOM, "name": "credited"})).unwrap();
    let r = s.map().layer_by_name("credited").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert!(r.copyright.as_deref().is_some_and(|c| c.contains("Terrain Tiles")), "{:?}", r.copyright);
}

/// Tiles with no opaque pixels at all hold no usable heights: refuse with an error instead of
/// adding an empty all-NaN raster layer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn all_transparent_tiles_are_an_error() {
    if isolate_process_test("elevation_tiles::all_transparent_tiles_are_an_error") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, done| {
        let pm = tiny_skia::Pixmap::new(256, 256).unwrap();
        done(Ok(pm.encode_png().unwrap()));
    });
    let mut s = new_session(Project::default());
    let layers = s.map().layers.len();
    let e = s.run("raster.elevationFromTiles", &params()).unwrap_err().to_string();
    assert!(e.contains("no elevation tile held any opaque heights"), "{e}");
    assert_eq!(s.map().layers.len(), layers, "no layer is made");
}

/// A feet-based projected CRS converts the default ground cell spacing from metres into feet.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn default_cell_size_uses_projected_crs_units() {
    if isolate_process_test("elevation_tiles::default_cell_size_uses_projected_crs_units") {
        return;
    }
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, done| done(Ok(tile_png(50.0))));
    let mut s = new_session(Project::default());
    // EPSG:2263 is NAD83 / New York Long Island (ftUS). At lat ~40.72 and zoom 12, 256-cell tiles
    // have ground cells around 28.9 m (~95 ftUS).
    s.run(
        "raster.elevationFromTiles",
        &json!({"bbox": [-74.0, 40.7, -73.96, 40.74], "zoom": 12, "crs": 2263, "tiles": TILES, "name": "nyc"}),
    )
    .unwrap();
    let r = s.map().layer_by_name("nyc").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!(r.crs, rustgis_data::raster::Crs::Epsg(2263));
    assert!((r.transform.pixel_width - 95.0).abs() < 2.0, "expected ~95 ftUS, got {}", r.transform.pixel_width);
}

/// When `cellSize` is omitted, the default output spacing matches the decoded tile side (512-cell
/// tiles give half the spacing of 256-cell tiles).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn default_cell_size_follows_decoded_tile_side() {
    if isolate_process_test("elevation_tiles::default_cell_size_follows_decoded_tile_side") {
        return;
    }
    let tile_512 = picture(512);
    rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |_, done| done(Ok(tile_512.clone())));
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("raster.elevationFromTiles", &params()).unwrap();
    let r = s.map().layer_by_name("dem").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    // At lat 45.02 and zoom 12, a 512-cell tile has ground cells around 13.5 m (half of 27 m).
    assert!((r.transform.pixel_width - 13.5).abs() < 0.5, "expected ~13.5 m, got {}", r.transform.pixel_width);
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.text.contains("about 13.5 m")), "{notices:?}");
}
