//! Slope and hillshade on a Mercator elevation model say its cells are shorter on the ground than
//! stored (#4255); aspect, geographic and other projected models say nothing.

use super::common::new_session;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use serde_json::json;

use rustgis_engine::Project;

/// 21 × 21 cells of 30 m, tilted, centred at 38.49° N, 122.99° W in Web Mercator.
fn dem(name: &str, crs: Crs, gt: GeoTransform) -> Raster {
    let (w, h) = (21u32, 21u32);
    let cells = (0..w * h).map(|i| (i % w + i / w) as f32 * 5.0).collect();
    Raster::new(name, w, h, vec![cells], gt, crs, None, ColorHint::Gray, "Float32").unwrap()
}

/// What running `params` on `dem` says: each notice's text and loss code.
fn said(dem: Raster, params: serde_json::Value) -> Vec<(String, Option<LossCode>)> {
    let mut s = new_session(Project::default());
    let name = dem.name.clone();
    s.map_mut().add_raster(&name, rustgis_map::raster::RasterLayer::from_path(dem, "dem.tif"));
    let mark = s.notice_mark();
    s.run("raster.function", &params).unwrap();
    s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect()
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
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("dem3857", rustgis_map::raster::RasterLayer::from_path(mercator(), "dem.tif"));
    let mark = s.notice_mark();
    s.run("raster.functionChain", &json!({"layer": "dem3857", "steps": steps, "name": "out"})).unwrap();
    let all: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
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
        let mut s = new_session(Project::default());
        s.map_mut().add_raster("dem3857", rustgis_map::raster::RasterLayer::from_path(mercator(), "dem.tif"));
        let mark = s.notice_mark();
        s.run("raster.functionChain", &json!({"layer": "dem3857", "steps": steps, "name": "out"})).unwrap();
        let all: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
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

/// Runs `cmd` with `params` on `dem` and returns `(output pixels, notices)`.
fn run_pixels_and_notes(dem: Raster, cmd: &str, params: serde_json::Value, out_name: &str) -> (Vec<f32>, Vec<(String, Option<LossCode>)>) {
    let mut s = new_session(Project::default());
    let name = dem.name.clone();
    s.map_mut().add_raster(&name, rustgis_map::raster::RasterLayer::from_path(dem, "dem.tif"));
    let mark = s.notice_mark();
    s.run(cmd, &params).unwrap();
    let notes = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    let pixels =
        s.map().layer_by_name(out_name).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data.clone();
    (pixels, notes)
}

#[test]
fn ground_method_measures_true_slope_at_60n_and_planar_matches_default() {
    // 21 × 21 Web Mercator DEM centred at 60° N, 30 m stored cells (~15 m ground cells).
    // Plane rising east with true ground gradient 1.0 (true slope = 45°):
    // Δz per column = 30.0 * cos(60°) * 1.0 = 15.0 m.
    let to = Crs::LonLat.to(Crs::WebMercator).unwrap();
    let centre = to.point(rustgis_data::Coord::new(0.0, 60.0)).unwrap();
    let (w, h) = (21u32, 21u32);
    let cell = 30.0f64;
    let dz_per_col = cell * 60.0f64.to_radians().cos();
    let gt = GeoTransform {
        origin_x: centre.x - f64::from(w) * cell * 0.5,
        origin_y: centre.y + f64::from(h) * cell * 0.5,
        pixel_width: cell,
        pixel_height: -cell,
    };
    let cells: Vec<f32> = (0..w * h).map(|i| ((i % w) as f64 * dz_per_col) as f32).collect();
    let raster = Raster::new("dem60", w, h, vec![cells], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();

    let (default_px, default_notes) =
        run_pixels_and_notes(raster.clone(), "raster.function", json!({"layer": "dem60", "function": "slope", "name": "out"}), "out");
    let (planar_px, planar_notes) = run_pixels_and_notes(
        raster.clone(),
        "raster.function",
        json!({"layer": "dem60", "function": "slope", "method": "planar", "name": "out"}),
        "out",
    );
    let (ground_px, ground_notes) = run_pixels_and_notes(
        raster.clone(),
        "raster.function",
        json!({"layer": "dem60", "function": "slope", "method": "ground", "name": "out"}),
        "out",
    );

    // Planar explicit output is byte-identical to default, and carries the Part 1 loss notice.
    assert_eq!(default_px.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), planar_px.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    assert_eq!(default_notes, planar_notes);
    assert_eq!(cell_scale_notes(&planar_notes).len(), 1, "{planar_notes:?}");

    // Interior centre cell: planar ≈ atan(0.5) ≈ 26.565°, ground ≈ atan(1.0) = 45.0°.
    let mid = (10 * w + 10) as usize;
    let expected_planar = 0.5f64.atan().to_degrees() as f32;
    assert!((planar_px[mid] - expected_planar).abs() < 0.05, "planar={} expected={expected_planar}", planar_px[mid]);
    assert!((ground_px[mid] - 45.0).abs() < 0.05, "ground={} expected=45.0", ground_px[mid]);

    // Ground emits no ApproximatedCellScale loss and emits a plain row-by-row notice.
    assert!(cell_scale_notes(&ground_notes).is_empty(), "{ground_notes:?}");
    let plain: Vec<_> = ground_notes
        .iter()
        .filter(|(t, loss)| loss.is_none() && t.contains("measured a Mercator elevation model's cells on the ground row by row"))
        .collect();
    assert_eq!(plain.len(), 1, "{ground_notes:?}");
    assert!(plain[0].0.contains("dem60 (slope)") && plain[0].0.contains("EPSG:3857"), "{}", plain[0].0);

    // Percent slope and hillshade also honour ground scaling.
    let (pct_px, pct_notes) = run_pixels_and_notes(
        raster.clone(),
        "raster.function",
        json!({"layer": "dem60", "function": "slope", "units": "percent", "method": "ground", "name": "out"}),
        "out",
    );
    assert!((pct_px[mid] - 100.0).abs() < 0.2, "percent={}", pct_px[mid]);
    assert!(cell_scale_notes(&pct_notes).is_empty(), "{pct_notes:?}");

    let (hs_planar, _) = run_pixels_and_notes(
        raster.clone(),
        "raster.function",
        json!({"layer": "dem60", "function": "hillshade", "azimuth": 90.0, "altitude": 45.0, "name": "out"}),
        "out",
    );
    let (hs_ground, hs_notes) = run_pixels_and_notes(
        raster,
        "raster.function",
        json!({"layer": "dem60", "function": "hillshade", "azimuth": 90.0, "altitude": 45.0, "method": "ground", "name": "out"}),
        "out",
    );
    assert_ne!(hs_planar[mid], hs_ground[mid], "hillshade should differ between planar and ground at 60° N");
    assert!(cell_scale_notes(&hs_notes).is_empty(), "{hs_notes:?}");
    assert!(hs_notes.iter().any(|(t, l)| l.is_none() && t.contains("on the ground row by row")), "{hs_notes:?}");
}

#[test]
fn ground_method_scales_rows_differently_across_latitudes() {
    // Web Mercator DEM spanning 30° N to 60° N with uniform stored gradient (500 m per cell).
    let to = Crs::LonLat.to(Crs::WebMercator).unwrap();
    let south = to.point(rustgis_data::Coord::new(0.0, 30.0)).unwrap();
    let north = to.point(rustgis_data::Coord::new(0.0, 60.0)).unwrap();
    let (w, h) = (9u32, 31u32);
    let cell_y = (north.y - south.y) / f64::from(h);
    let cell_x = cell_y;
    let gt = GeoTransform { origin_x: -cell_x * 4.5, origin_y: north.y, pixel_width: cell_x, pixel_height: -cell_y };
    // Stored east gradient = 0.2 (rise = 0.2 * cell_x per column).
    let stored_grad = 0.2f64;
    let cells: Vec<f32> = (0..w * h).map(|i| ((i % w) as f64 * cell_x * stored_grad) as f32).collect();
    let raster = Raster::new("span", w, h, vec![cells], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();

    let (planar_px, _) =
        run_pixels_and_notes(raster.clone(), "raster.function", json!({"layer": "span", "function": "slope", "name": "out"}), "out");
    let (ground_px, ground_notes) = run_pixels_and_notes(
        raster.clone(),
        "raster.function",
        json!({"layer": "span", "function": "slope", "method": "ground", "name": "out"}),
        "out",
    );

    let north_row = 2usize;
    let mid_row = 15usize;
    let south_row = 28usize;
    let col = 4usize;

    // Planar gives the same slope at every interior row.
    assert!((planar_px[north_row * w as usize + col] - planar_px[south_row * w as usize + col]).abs() < 1e-4);

    // Ground gives steeper slope further north, matching atan(stored_grad / cos(row_lat)).
    let s_north = ground_px[north_row * w as usize + col];
    let s_mid = ground_px[mid_row * w as usize + col];
    let s_south = ground_px[south_row * w as usize + col];
    assert!(s_north > s_mid && s_mid > s_south, "north={s_north} mid={s_mid} south={s_south}");

    for row in [north_row, mid_row, south_row] {
        let world = raster.transform.to_world(f64::from(w) * 0.5, row as f64 + 0.5);
        let lat = raster.transformer().to_lonlat(world).unwrap().y;
        let expected = (stored_grad / lat.to_radians().cos()).atan().to_degrees() as f32;
        let got = ground_px[row * w as usize + col];
        assert!((got - expected).abs() < 0.05, "row {row} (lat {lat:.1}°): got={got} expected={expected}");
    }
    assert!(ground_notes.iter().any(|(t, l)| l.is_none() && t.contains("on the ground row by row")), "{ground_notes:?}");
}

#[test]
fn ground_method_on_non_mercator_matches_planar_with_notice() {
    // Projected non-Mercator (UTM 10N) and geographic (WGS 84) DEMs.
    let utm = dem(
        "dem_utm",
        Crs::Epsg(32610),
        GeoTransform { origin_x: 540_000.0, origin_y: 4_260_000.0, pixel_width: 30.0, pixel_height: -30.0 },
    );
    let geo = dem("dem_geo", Crs::LonLat, GeoTransform { origin_x: -123.0, origin_y: 38.5, pixel_width: 0.0003, pixel_height: -0.0003 });

    for raster in [utm, geo] {
        let name = raster.name.clone();
        let (planar_px, _) =
            run_pixels_and_notes(raster.clone(), "raster.function", json!({"layer": name, "function": "slope", "name": "out"}), "out");
        let (ground_px, ground_notes) = run_pixels_and_notes(
            raster,
            "raster.function",
            json!({"layer": name, "function": "slope", "method": "ground", "name": "out"}),
            "out",
        );
        assert_eq!(planar_px.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), ground_px.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
        assert!(cell_scale_notes(&ground_notes).is_empty(), "{name}: {ground_notes:?}");
        let plain: Vec<_> = ground_notes.iter().filter(|(t, loss)| loss.is_none() && t.contains("only applies to Mercator DEMs")).collect();
        assert_eq!(plain.len(), 1, "{name}: {ground_notes:?}");
    }
}

#[test]
fn invalid_terrain_method_is_refused() {
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("dem3857", rustgis_map::raster::RasterLayer::from_path(mercator(), "dem.tif"));

    for function in ["slope", "aspect", "hillshade"] {
        for bad in [json!("geodesic"), json!(42), json!(true)] {
            let err =
                s.run("raster.function", &json!({"layer": "dem3857", "function": function, "method": bad, "name": "out"})).unwrap_err();
            assert!(err.contains("planar") && err.contains("ground"), "{function} {bad}: {err}");
        }
    }

    let err = s
        .run("raster.functionChain", &json!({"layer": "dem3857", "steps": [{"function": "slope", "method": "bogus"}], "name": "out"}))
        .unwrap_err();
    assert!(err.contains("planar") && err.contains("ground"), "chain: {err}");
}

#[test]
fn function_chain_terrain_steps_honour_method() {
    let to = Crs::LonLat.to(Crs::WebMercator).unwrap();
    let centre = to.point(rustgis_data::Coord::new(0.0, 60.0)).unwrap();
    let (w, h) = (21u32, 21u32);
    let cell = 30.0f64;
    let dz_per_col = cell * 60.0f64.to_radians().cos();
    let gt = GeoTransform {
        origin_x: centre.x - f64::from(w) * cell * 0.5,
        origin_y: centre.y + f64::from(h) * cell * 0.5,
        pixel_width: cell,
        pixel_height: -cell,
    };
    let cells: Vec<f32> = (0..w * h).map(|i| ((i % w) as f64 * dz_per_col) as f32).collect();
    let raster = Raster::new("dem60", w, h, vec![cells], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();

    let (fn_px, _) = run_pixels_and_notes(
        raster.clone(),
        "raster.function",
        json!({"layer": "dem60", "function": "slope", "method": "ground", "name": "out"}),
        "out",
    );
    let (chain_px, chain_notes) = run_pixels_and_notes(
        raster.clone(),
        "raster.functionChain",
        json!({"layer": "dem60", "steps": [{"function": "slope", "method": "ground"}], "name": "out"}),
        "out",
    );
    assert_eq!(fn_px.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), chain_px.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    assert!(cell_scale_notes(&chain_notes).is_empty(), "{chain_notes:?}");
    assert!(chain_notes.iter().any(|(t, l)| l.is_none() && t.contains("on the ground row by row")), "{chain_notes:?}");

    // Two ground terrain steps in a chain produce one plain notice naming both.
    let (_, two_notes) = run_pixels_and_notes(
        raster,
        "raster.functionChain",
        json!({"layer": "dem60", "steps": [{"function": "slope", "method": "ground"}, {"function": "hillshade", "method": "ground"}], "name": "out"}),
        "out",
    );
    assert!(cell_scale_notes(&two_notes).is_empty(), "{two_notes:?}");
    let plain: Vec<_> =
        two_notes.iter().filter(|(t, l)| l.is_none() && t.contains("2 terrain steps") && t.contains("on the ground row by row")).collect();
    assert_eq!(plain.len(), 1, "{two_notes:?}");
    assert!(plain[0].0.contains("(slope)") && plain[0].0.contains("(hillshade)"), "{}", plain[0].0);
}

#[test]
fn ground_method_handles_world_mercator_north_first_axes_and_refuses_pole_rows() {
    // World Mercator (EPSG:3395) at 60° N: ground method recovers true slope.
    let to_3395 = Crs::LonLat.to(Crs::Epsg(3395)).unwrap();
    let centre = to_3395.point(rustgis_data::Coord::new(0.0, 60.0)).unwrap();
    let (w, h) = (15u32, 15u32);
    let cell = 30.0f64;
    let dz_per_col = cell * Crs::Epsg(3395).mercator_ground_scale(60.0).unwrap();
    let gt = GeoTransform {
        origin_x: centre.x - f64::from(w) * cell * 0.5,
        origin_y: centre.y + f64::from(h) * cell * 0.5,
        pixel_width: cell,
        pixel_height: -cell,
    };
    let cells: Vec<f32> = (0..w * h).map(|i| ((i % w) as f64 * dz_per_col) as f32).collect();
    let world_merc = Raster::new("dem3395", w, h, vec![cells], gt, Crs::Epsg(3395), None, ColorHint::Gray, "Float32").unwrap();
    let (wm_px, wm_notes) = run_pixels_and_notes(
        world_merc,
        "raster.function",
        json!({"layer": "dem3395", "function": "slope", "method": "ground", "name": "out"}),
        "out",
    );
    let mid = (7 * w + 7) as usize;
    assert!((wm_px[mid] - 45.0).abs() < 0.05, "EPSG:3395 ground={}", wm_px[mid]);
    assert!(cell_scale_notes(&wm_notes).is_empty(), "{wm_notes:?}");

    // Custom north-first Mercator (`+axis=neu`): native x is northing, so columns span 30° N..60° N.
    let neu_crs = Crs::parse("+proj=merc +datum=WGS84 +axis=neu +units=m +no_defs").unwrap();
    let to_neu = Crs::LonLat.to(neu_crs).unwrap();
    let south = to_neu.point(rustgis_data::Coord::new(0.0, 30.0)).unwrap();
    let north = to_neu.point(rustgis_data::Coord::new(0.0, 60.0)).unwrap();
    let (nw, nh) = (31u32, 9u32);
    let cell_x = (north.x - south.x) / f64::from(nw);
    let cell_y = cell_x;
    let neu_gt = GeoTransform { origin_x: south.x, origin_y: cell_y * 4.5, pixel_width: cell_x, pixel_height: -cell_y };
    let stored_grad = 0.2f64;
    // Uniform stored gradient along rows (easting) so each column's slope depends on that column's latitude.
    let neu_cells: Vec<f32> = (0..nw * nh).map(|i| ((i / nw) as f64 * cell_y * stored_grad) as f32).collect();
    let neu_raster = Raster::new("dem_neu", nw, nh, vec![neu_cells], neu_gt, neu_crs, None, ColorHint::Gray, "Float32").unwrap();
    let (neu_px, neu_notes) = run_pixels_and_notes(
        neu_raster.clone(),
        "raster.function",
        json!({"layer": "dem_neu", "function": "slope", "method": "ground", "name": "out"}),
        "out",
    );
    assert!(
        neu_notes.iter().any(|(t, l)| l.is_none() && t.contains("column by column") && t.contains("scaled by column latitude")),
        "{neu_notes:?}"
    );
    let row = 4usize;
    let s_south = neu_px[row * nw as usize + 2];
    let s_mid = neu_px[row * nw as usize + 15];
    let s_north = neu_px[row * nw as usize + 28];
    assert!(s_north > s_mid && s_mid > s_south, "neu north={s_north} mid={s_mid} south={s_south}");
    for col in [2usize, 15, 28] {
        let world = neu_raster.transform.to_world(col as f64 + 0.5, f64::from(nh) * 0.5);
        let lat = neu_raster.transformer().to_lonlat(world).unwrap().y;
        let expected = (stored_grad / lat.to_radians().cos()).atan().to_degrees() as f32;
        let got = neu_px[row * nw as usize + col];
        assert!((got - expected).abs() < 0.05, "neu col {col} (lat {lat:.1}°): got={got} expected={expected}");
    }

    // Aspect is unchanged by uniform Mercator cell scaling, so ground matches planar and emits no
    // ground-measured notice.
    let (asp_planar, _) =
        run_pixels_and_notes(mercator(), "raster.function", json!({"layer": "dem3857", "function": "aspect", "name": "out"}), "out");
    let (asp_ground, asp_notes) = run_pixels_and_notes(
        mercator(),
        "raster.function",
        json!({"layer": "dem3857", "function": "aspect", "method": "ground", "name": "out"}),
        "out",
    );
    assert_eq!(asp_planar.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), asp_ground.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    assert!(asp_notes.iter().all(|(t, _)| !t.contains("on the ground")), "{asp_notes:?}");

    // Extreme Web Mercator northing where a row's inverse projection rounds to 90°: ground refuses
    // rather than silently falling back to planar while claiming row-by-row ground scaling.
    let extreme_gt = GeoTransform { origin_x: 0.0, origin_y: 1.0e9, pixel_width: 1000.0, pixel_height: -2.0e8 };
    let extreme = Raster::new("pole", 5, 6, vec![vec![10.0; 30]], extreme_gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("pole", rustgis_map::raster::RasterLayer::from_path(extreme, "pole.tif"));
    let err = s.run("raster.function", &json!({"layer": "pole", "function": "slope", "method": "ground", "name": "out"})).unwrap_err();
    assert!(err.contains("Mercator ground scale") && err.contains("planar"), "extreme northing error: {err}");
}
