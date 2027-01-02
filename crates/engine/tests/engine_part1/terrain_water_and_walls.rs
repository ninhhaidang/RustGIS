//! Terrain blocks, water surfaces, and elevation notices.

use crate::common::layer_fixtures::with_raster;
use crate::common::raster_fixture::dem_b64;
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::json;

/// Removing the layer a block is cut to, with its DEM's pixels in, says it once: the removal says
/// it, and the landing check after it doesn't say the block can't be read again (#2318).
#[test]
fn removing_a_layer_a_block_is_cut_to_says_it_once() {
    use base64::Engine;
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    let square = |x: f64, y: f64| json!([[[x, y], [x + 0.01, y], [x + 0.01, y + 0.01], [x, y + 0.01], [x, y]]]);
    let areas = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"nome": "a"}, "geometry": {"type": "Polygon", "coordinates": square(10.005, 45.005)}},
    ]});
    let data = base64::engine::general_purpose::STANDARD.encode(areas.to_string().as_bytes());
    s.run("layer.addDataBytes", &json!({"fileName": "areas.geojson", "data": data})).unwrap();
    let geo = s.map().layers.iter().find(|l| !l.is_raster()).map(|l| l.name.clone()).unwrap();
    s.run("map.terrain", &json!({"layer": dem, "block": {"shape": {"layer": geo}}})).unwrap();
    s.notices.clear();
    let id = s.map().layer_by_name(&geo).map(|l| l.id).unwrap();
    s.run("layer.remove", &json!({"layer": id})).unwrap();
    let said = |s: &Session| s.notices.iter().filter(|n| n.text.contains("no block is drawn")).count();
    assert_eq!(said(&s), 1, "{:?}", s.notices);
    s.notice_landed_rasters();
    assert_eq!(said(&s), 1, "{:?}", s.notices);
    assert!(s.map().view.terrain.as_ref().is_some_and(|t| t.block.is_some()));
}

/// A block's water floor read from a bed raster (#2434): `map.terrain` takes a raster layer over
/// the block's box, alone or with a depth, refuses anything else before the terrain changes,
/// saves it as a capability of its own, follows the layer's rename and says its removal.
#[test]
fn terrain_block_water_bed_is_a_raster_over_the_block() {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    // Beds of 150 m: one over the DEM, one 10° east of it.
    for (name, lon) in [("batimetria.tif", 10.0), ("longe.tif", 20.0)] {
        let gt = GeoTransform { origin_x: lon, origin_y: 45.04, pixel_width: 0.001, pixel_height: -0.001 };
        let r = Raster::new("bed", 40, 40, vec![vec![150.0; 1600]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
        s.run("layer.addDataBytes", &json!({"fileName": name, "data": data})).unwrap();
    }
    let named = |s: &Session, start: &str| s.map().layers.iter().find(|l| l.name.starts_with(start)).map(|l| l.name.clone()).unwrap();
    let (bed, far) = (named(&s, "batimetria"), named(&s, "longe"));
    let lake = json!([[[10.01, 45.01], [10.03, 45.01], [10.03, 45.03], [10.01, 45.03], [10.01, 45.01]]]);
    let lakes = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"nome": "a"}, "geometry": {"type": "Polygon", "coordinates": lake}},
    ]});
    let data = base64::engine::general_purpose::STANDARD.encode(lakes.to_string().as_bytes());
    s.run("layer.addDataBytes", &json!({"fileName": "lagos.geojson", "data": data})).unwrap();
    let lagos = named(&s, "lagos");
    for (water, said) in [
        (json!({"depth": 5, "bed": lagos}), "isn't a raster layer"),
        (json!({"depth": 5, "bed": "nada"}), "no layer 'nada'"),
        (json!({"depth": 5, "bed": 3}), "a raster layer of the bed's heights"),
        (json!({"depth": 5, "bed": far}), "doesn't overlap the block's box"),
    ] {
        let e = s.run("map.terrain", &json!({"layer": dem, "water": {"layer": lagos}, "block": {"water": water}})).unwrap_err();
        assert!(e.contains(said), "{water}: {e}");
        assert!(s.map().view.terrain.is_none(), "{water}: refused whole");
    }
    // A bed alone is enough; reported and saved with the project, which requires it.
    let v = s.run("map.terrain", &json!({"layer": dem, "water": {"layer": lagos}, "block": {"water": {"bed": bed}}})).unwrap();
    assert_eq!(v["block"]["water"], json!({"bed": bed}));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!("terrain-block-water-bed")), "{}", saved["requires"]);
    // A block kept from before is checked again when set: a bed off its box is refused.
    let before = s.map().view.terrain.clone();
    let e = s.run("map.terrain", &json!({"block": {"water": {"bed": far}}})).unwrap_err();
    assert!(e.contains("doesn't overlap") && e.contains("Terrain stays as it was"), "{e}");
    assert_eq!(s.map().view.terrain, before);
    // The bed is kept by name through a rename, and its removal is said.
    s.run("layer.rename", &json!({"layer": bed, "name": "fundo"})).unwrap();
    let kept = |s: &Session| s.map().view.terrain.as_ref().and_then(|t| t.block.as_ref()).and_then(|b| b.water.clone()).and_then(|w| w.bed);
    assert_eq!(kept(&s).as_deref(), Some("fundo"));
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": "fundo"})).unwrap();
    let notes: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(notes.iter().any(|t| t.contains("water bed 'fundo' was removed") && t.contains("show no water")), "{notes:?}");
    assert_eq!(kept(&s).as_deref(), Some("fundo"));
}

/// Line Of Sight and the profiles say how many of their points have no elevation, off the raster
/// or on no-data inside it, once a command, and nothing on a line with ground all along it, as one
/// past 180° on a world Web Mercator raster is (#4593).
#[test]
fn lines_say_how_many_of_their_points_have_no_elevation() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = world();
    let add = |s: &mut Session, name: &str, crs: Crs, (x, w, cell): (f64, u32, f64), z: &dyn Fn(u32) -> f32| {
        let data = (0..w * 3).map(|i| z(i % w)).collect();
        let gt = GeoTransform { origin_x: x, origin_y: cell * 1.5, pixel_width: cell, pixel_height: -cell };
        let r = Raster::new(name, w, 3, vec![data], gt, crs, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let bytes = geotiff::write(&r, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(s, name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes)).unwrap();
    };
    let half = std::f64::consts::PI * rustgis_geom::MERCATOR_R;
    add(&mut s, "merc", Crs::WebMercator, (-half, 2000, half / 1000.0), &|_| 0.0);
    // 100 cells of 0.01° from 10° E, with no data in the ten from 10.5° on.
    add(&mut s, "dem", Crs::LonLat, (10.0, 100, 0.01), &|c| if (50..60).contains(&c) { -9999.0 } else { 100.0 });
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect::<Vec<_>>();

    for to in [180.01, -179.99] {
        let mark = s.notice_mark();
        let los = s
            .run(
                "analysis.lineOfSight",
                &json!({"layer": "merc", "from": [179.99, 0], "to": [to, 0], "observerHeight": 1.7, "targetHeight": 2}),
            )
            .unwrap();
        assert_eq!(los["visible"], true, "to {to}");
        assert!(los["profile"].as_array().unwrap().iter().all(|r| r["elevation"].is_number()), "to {to}: {los}");
        let p = s.run("profile.create", &json!({"layer": "merc", "points": [[179.99, 0], [to, 0]], "samples": 100})).unwrap();
        assert!(p["samples"].as_array().unwrap().iter().all(|r| r["elevation"].is_number()), "to {to}: {p}");
        assert_eq!(said(&s, mark), [], "to {to}");
    }
    let given = s.run("profile.create", &json!({"layer": "merc", "points": [[179.99, 0], [180.01, 0]], "samples": 3})).unwrap();
    let lon = given["samples"][2]["lon"].as_f64().unwrap();
    assert!((lon - 180.01).abs() < 1e-9, "the longitude given: {lon}");

    // Half of the line is past the raster's west edge at 10° E: 51 points from 9.75° to 10.25°, 25
    // of them short of 10°.
    let mark = s.notice_mark();
    s.run("profile.create", &json!({"layer": "dem", "points": [[9.75, 0], [10.25, 0]], "samples": 51})).unwrap();
    assert_eq!(
        said(&s, mark),
        [(
            Some(LossCode::DroppedCalculationResult),
            "Create Profile: 25 of 51 points along the line are off the elevation raster dem or on no-data, so they have no elevation, and the minimum, maximum, gain and loss leave them out".to_string()
        )]
    );
    // Over the gap inside it, 10 of the 100 cells whose centres the points are on.
    let mark = s.notice_mark();
    s.run("profile.create", &json!({"layer": "dem", "points": [[10.005, 0], [10.995, 0]], "samples": 100})).unwrap();
    let gap = said(&s, mark);
    assert!(gap.len() == 1 && gap[0].1.starts_with("Create Profile: 10 of 100 points"), "{gap:?}");
    // Several lines: one notice, of them all.
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    for (from, to) in [(9.75, 10.25), (10.005, 10.995)] {
        let line = json!({"type": "LineString", "coordinates": [[from, 0.0], [to, 0.0]]});
        s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line})).unwrap();
    }
    s.run("select.all", &json!({"layer": "Trails"})).unwrap();
    let mark = s.notice_mark();
    let out = s.run("profile.alongSelected", &json!({"layer": "dem", "lines": "Trails", "samples": 100})).unwrap();
    let none: usize =
        out.as_array().unwrap().iter().flat_map(|p| p["samples"].as_array().unwrap()).filter(|x| x["elevation"].is_null()).count();
    let all = said(&s, mark);
    let counted = format!("Profile Along Selected Lines: {none} of 200 points along the lines are off");
    assert!(none > 10 && all.len() == 1 && all[0].1.starts_with(&counted), "{none}: {all:?}");

    // On to 120° E, 10,920 cells: its points are more than a cell apart too, said in the same notice.
    // 18 of them, 109.195°/9,999 apart, are short of 11° E.
    let mark = s.notice_mark();
    s.run("analysis.lineOfSight", &json!({"layer": "dem", "from": [10.805, 0], "to": [120, 0], "observerHeight": 60})).unwrap();
    let both = said(&s, mark);
    assert_eq!(both.len(), 1, "{both:?}");
    assert!(both[0].1.starts_with("dem: 9982 of the 10000 points Line Of Sight reads along the line are off"), "{both:?}");
    assert!(both[0].1.contains("hides what is behind it; the line is 10920 cells long, but"), "{both:?}");
    // From 10.805° to 11.195°, half of it past the raster's east edge at 11° E.
    let mark = s.notice_mark();
    let los =
        s.run("analysis.lineOfSight", &json!({"layer": "dem", "from": [10.805, 0], "to": [11.195, 0], "observerHeight": 60})).unwrap();
    assert_eq!(los["visible"], false);
    assert_eq!(
        said(&s, mark),
        [(
            Some(LossCode::ApproximatedSightLine),
            "dem: 200 of the 400 points Line Of Sight reads along the line are off the elevation raster or on no-data, so they have no ground: they count as hidden, and nothing there hides what is behind it".to_string()
        )]
    );
}

/// A preset with a light color and no tones takes a toned relief's tones, and that is said once,
/// by the command that applies the light color, not again by the preset (#3997).
#[test]
fn a_preset_with_a_light_color_says_the_tones_went_once() {
    use rustgis_data::loss::LossCode::DroppedReliefColor;
    let mut s = with_raster();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "grey": true, "tones": {"flat": "#CCCCCC"}})).unwrap();
    let mark = s.notices.len();
    s.run("raster.reliefPreset", &json!({"preset": "warm", "settings": {"sunColor": "#FFFBF3"}})).unwrap();
    let said = s.notices[mark..].iter().filter(|n| n.loss() == Some(DroppedReliefColor)).count();
    assert_eq!(said, 1, "{:?}", &s.notices[mark..]);
}
