//! Slope and hillshade on a Mercator elevation model say its cells are shorter on the ground than
//! stored (#4255); aspect, geographic and other projected models say nothing.

use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use serde_json::json;

use crate::{Project, Session};

/// 21 × 21 cells of 30 m, tilted, centred at 38.49° N, 122.99° W in Web Mercator.
fn dem(name: &str, crs: Crs, gt: GeoTransform) -> Raster {
    let (w, h) = (21u32, 21u32);
    let cells = (0..w * h).map(|i| (i % w + i / w) as f32 * 5.0).collect();
    Raster::new(name, w, h, vec![cells], gt, crs, None, ColorHint::Gray, "Float32").unwrap()
}

/// What running `params` on `dem` says: each notice's text and loss code.
fn said(dem: Raster, params: serde_json::Value) -> Vec<(String, Option<LossCode>)> {
    let mut s = Session::new(Project::default());
    let name = dem.name.clone();
    s.map_mut().add_raster(&name, rustgis_map::raster::RasterLayer::from_path(dem, "dem.tif"));
    let mark = s.notice_mark();
    s.run("raster.function", &params).unwrap();
    s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss)).collect()
}

fn mercator() -> Raster {
    let to = Crs::LonLat.to(Crs::WebMercator).unwrap();
    let centre = to.point(rustgis_data::Coord::new(-122.99, 38.49)).unwrap();
    dem(
        "dem3857",
        Crs::WebMercator,
        GeoTransform { origin_x: centre.x - 315.0, origin_y: centre.y + 315.0, pixel_width: 30.0, pixel_height: -30.0 },
    )
}

#[test]
fn a_mercator_dem_says_its_cells_are_shorter_on_the_ground() {
    for function in ["slope", "hillshade"] {
        let notes = said(mercator(), json!({"layer": "dem3857", "function": function, "name": "out"}));
        let found: Vec<_> = notes.iter().filter(|(_, loss)| *loss == Some(LossCode::ApproximatedCellScale)).collect();
        assert_eq!(found.len(), 1, "{function}: {notes:?}");
        let text = &found[0].0;
        for part in ["dem3857", "EPSG:3857 cells are about 0.78 times as long on the ground", "38.5° N", "zFactor 1.28", "project the DEM"]
        {
            assert!(text.contains(part), "{function}: {part} in {text}");
        }
    }
    let notes = said(mercator(), json!({"layer": "dem3857", "function": "slope", "units": "percent", "name": "out"}));
    assert!(notes.iter().any(|(_, loss)| *loss == Some(LossCode::ApproximatedCellScale)), "{notes:?}");
}

#[test]
fn a_zfactor_already_given_says_it_may_make_up_for_it() {
    let notes = said(mercator(), json!({"layer": "dem3857", "function": "slope", "zFactor": 2.0, "name": "out"}));
    let text = notes.iter().find(|(_, loss)| *loss == Some(LossCode::ApproximatedCellScale)).map(|(t, _)| t.clone()).unwrap();
    assert!(text.contains("project the DEM to a local system first") && !text.contains("set zFactor"), "{text}");
    assert!(text.contains("zFactor of 2 in use already makes up for it") && !text.contains("too low"), "{text}");
}

fn cell_scale_notes(notes: &[(String, Option<LossCode>)]) -> Vec<&String> {
    notes.iter().filter(|(_, loss)| *loss == Some(LossCode::ApproximatedCellScale)).map(|(t, _)| t).collect()
}

#[test]
fn a_chain_of_terrain_steps_gives_one_notice_naming_each() {
    let steps = json!([{"function": "slope"}, {"function": "hillshade"}]);
    let mut s = Session::new(Project::default());
    s.map_mut().add_raster("dem3857", rustgis_map::raster::RasterLayer::from_path(mercator(), "dem.tif"));
    let mark = s.notice_mark();
    s.run("raster.functionChain", &json!({"layer": "dem3857", "steps": steps, "name": "out"})).unwrap();
    let all: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss)).collect();
    let found = cell_scale_notes(&all);
    assert_eq!(found.len(), 1, "{all:?}");
    assert!(found[0].contains("2 terrain steps") && found[0].contains("(slope)") && found[0].contains("(hillshade)"), "{}", found[0]);
}

/// A Mercator DEM of `crs` centred at `lat`, 0° E.
fn mercator_at(crs: Crs, lat: f64) -> Raster {
    let to = Crs::LonLat.to(crs).unwrap();
    let centre = to.point(rustgis_data::Coord::new(0.0, lat)).unwrap();
    let gt = GeoTransform { origin_x: centre.x - 315.0, origin_y: centre.y + 315.0, pixel_width: 30.0, pixel_height: -30.0 };
    dem("dem", crs, gt)
}

#[test]
fn longer_cells_say_slopes_come_out_too_steep() {
    // 30° N in a Mercator system true at 60° N: cos 30° / cos 60° = 1.73.
    let crs = Crs::parse("+proj=merc +lat_ts=60 +datum=WGS84 +units=m +no_defs").unwrap();
    let notes = said(mercator_at(crs, 30.0), json!({"layer": "dem", "function": "slope", "name": "out"}));
    let found = cell_scale_notes(&notes);
    assert_eq!(found.len(), 1, "{notes:?}");
    assert!(found[0].contains("about 1.73 times") && found[0].contains("too steep") && found[0].contains("zFactor 0.577"), "{}", found[0]);
    // A scale factor below 1 on the equator gives the same direction.
    let crs = Crs::parse("+proj=merc +k_0=0.9 +datum=WGS84 +units=m +no_defs").unwrap();
    let notes = said(mercator_at(crs, 0.0), json!({"layer": "dem", "function": "hillshade", "name": "out"}));
    let found = cell_scale_notes(&notes);
    assert_eq!(found.len(), 1, "{notes:?}");
    assert!(found[0].contains("about 1.11 times") && found[0].contains("shaded too steep"), "{}", found[0]);
}

#[test]
fn the_dead_band_holds_on_both_sides() {
    // Scales of 1/0.998 (cells 0.2% longer than stored) and 1/1.002 (0.2% shorter): both inside the band.
    for k_0 in ["0.998", "1.002"] {
        let crs = Crs::parse(&format!("+proj=merc +k_0={k_0} +datum=WGS84 +units=m +no_defs")).unwrap();
        let all = said(mercator_at(crs, 0.0), json!({"layer": "dem", "function": "slope", "name": "out"}));
        assert!(cell_scale_notes(&all).is_empty(), "{k_0}: {all:?}");
    }
}

#[test]
fn webmerc_ignores_lat_ts_and_k0_and_radian_lat_ts_is_read() {
    let scale = |def: &str, lat: f64| Crs::parse(def).unwrap().mercator_ground_scale(lat).unwrap();
    let cos60 = 60f64.to_radians().cos();
    assert!((scale("+proj=webmerc +lat_ts=60 +k_0=0.5 +datum=WGS84 +units=m +no_defs", 60.0) - cos60).abs() < 1e-9);
    assert!((scale("+proj=merc +lat_ts=1.0471975511965976r +datum=WGS84 +units=m +no_defs", 60.0) - 1.0).abs() < 1e-9);
    assert!((scale("+proj=merc +lat_ts=60 +datum=WGS84 +units=m +no_defs", 60.0) - 1.0).abs() < 1e-9);
}

#[test]
fn world_mercator_by_its_esri_code_says_so_too() {
    let crs = Crs::parse("ESRI:54004").unwrap();
    let scale = crs.mercator_ground_scale(60.0).unwrap();
    assert!((scale - 0.5).abs() < 0.01, "{scale}");
}

#[test]
fn aspect_and_other_systems_say_nothing() {
    let none = |notes: &[(String, Option<LossCode>)]| !notes.iter().any(|(_, loss)| *loss == Some(LossCode::ApproximatedCellScale));
    // Aspect isn't affected: both axes stretch alike.
    assert!(none(&said(mercator(), json!({"layer": "dem3857", "function": "aspect", "name": "out"}))));
    // The same grid in UTM 10N, in metres.
    let utm = dem(
        "dem_utm",
        Crs::Epsg(32610),
        GeoTransform { origin_x: 540_000.0, origin_y: 4_260_000.0, pixel_width: 30.0, pixel_height: -30.0 },
    );
    for function in ["slope", "hillshade"] {
        assert!(none(&said(utm.clone(), json!({"layer": "dem_utm", "function": function, "name": "out"}))), "{function}");
    }
    // Longitude/latitude is converted at its centre latitude already.
    let geo = dem("dem_geo", Crs::LonLat, GeoTransform { origin_x: -123.0, origin_y: 38.5, pixel_width: 0.0003, pixel_height: -0.0003 });
    for function in ["slope", "hillshade"] {
        assert!(none(&said(geo.clone(), json!({"layer": "dem_geo", "function": function, "name": "out"}))), "{function}");
    }
}

#[test]
fn a_mercator_dem_near_the_equator_says_nothing() {
    let gt = GeoTransform { origin_x: 0.0, origin_y: 315.0, pixel_width: 30.0, pixel_height: -30.0 };
    let notes = said(dem("dem3857", Crs::WebMercator, gt), json!({"layer": "dem3857", "function": "slope", "name": "out"}));
    assert!(!notes.iter().any(|(_, loss)| *loss == Some(LossCode::ApproximatedCellScale)), "{notes:?}");
}

#[test]
fn world_mercator_says_so_too() {
    let to = Crs::LonLat.to(Crs::Epsg(3395)).unwrap();
    let centre = to.point(rustgis_data::Coord::new(-122.99, 60.0)).unwrap();
    let gt = GeoTransform { origin_x: centre.x - 315.0, origin_y: centre.y + 315.0, pixel_width: 30.0, pixel_height: -30.0 };
    let notes = said(dem("dem3395", Crs::Epsg(3395), gt), json!({"layer": "dem3395", "function": "slope", "name": "out"}));
    let text = notes.iter().find(|(_, loss)| *loss == Some(LossCode::ApproximatedCellScale)).map(|(t, _)| t.clone()).unwrap_or_default();
    assert!(text.contains("about 0.50 times") && text.contains("60.0° N") && text.contains("zFactor 2.00"), "{text}");
}

#[test]
fn repeated_identical_terrain_steps_are_each_counted() {
    for function in ["slope", "hillshade"] {
        let steps = json!([{"function": function}, {"function": function, "azimuth": 90.0}]);
        let mut s = Session::new(Project::default());
        s.map_mut().add_raster("dem3857", rustgis_map::raster::RasterLayer::from_path(mercator(), "dem.tif"));
        let mark = s.notice_mark();
        s.run("raster.functionChain", &json!({"layer": "dem3857", "steps": steps, "name": "out"})).unwrap();
        let all: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss)).collect();
        let found = cell_scale_notes(&all);
        assert_eq!(found.len(), 1, "{function}: {all:?}");
        assert!(found[0].contains("2 terrain steps"), "{function}: {}", found[0]);
    }
}

#[test]
fn a_small_zfactor_recommendation_keeps_its_digits() {
    // Cells 1000 times as long on the ground: the fitting factor is 0.001, not 0.00.
    let crs = Crs::parse("+proj=merc +k_0=0.001 +datum=WGS84 +units=m +no_defs").unwrap();
    let notes = said(mercator_at(crs, 0.0), json!({"layer": "dem", "function": "slope", "name": "out"}));
    let found = cell_scale_notes(&notes);
    assert_eq!(found.len(), 1, "{notes:?}");
    assert!(found[0].contains("zFactor 0.00100"), "{}", found[0]);
    let crs = Crs::parse("+proj=merc +k_0=0.9 +datum=WGS84 +units=m +no_defs").unwrap();
    let notes = said(mercator_at(crs, 0.0), json!({"layer": "dem", "function": "slope", "name": "out"}));
    assert!(cell_scale_notes(&notes)[0].contains("zFactor 0.900"), "{notes:?}");
}

#[test]
fn an_overcompensating_zfactor_names_no_direction() {
    // 60° N in Web Mercator: cells are half as long on the ground, so zFactor 3 makes slopes too
    // steep, not too flat; the notice can't tell, so it names no direction.
    let notes = said(mercator_at(Crs::WebMercator, 60.0), json!({"layer": "dem", "function": "slope", "zFactor": 3.0, "name": "out"}));
    let found = cell_scale_notes(&notes);
    assert_eq!(found.len(), 1, "{notes:?}");
    for wrong in ["too flat", "too low", "too steep", "set zFactor"] {
        assert!(!found[0].contains(wrong), "{wrong} in {}", found[0]);
    }
    assert!(found[0].contains("zFactor of 3 in use"), "{}", found[0]);
}

#[test]
fn a_fitting_zfactor_past_the_range_is_not_offered() {
    // Cells 100,000 times as long on the ground: 0.00001 is below the smallest zFactor (0.0001).
    let crs = Crs::parse("+proj=merc +k_0=0.00001 +datum=WGS84 +units=m +no_defs").unwrap();
    let notes = said(mercator_at(crs, 0.0), json!({"layer": "dem", "function": "slope", "name": "out"}));
    let found = cell_scale_notes(&notes);
    assert_eq!(found.len(), 1, "{notes:?}");
    assert!(!found[0].contains("set zFactor") && found[0].contains("project the DEM") && found[0].contains("too steep"), "{}", found[0]);
}
