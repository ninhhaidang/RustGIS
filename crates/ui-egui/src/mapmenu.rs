//! The map's right-click menu: the clicked coordinate (a click copies it), quick actions on the
//! place, Quick Analysis tools run there, and the place in Google Maps or Google Earth.

use egui::Ui;
use rustgis_engine::geom::Coord;
use serde_json::json;

use crate::coordreadout::MapSystem;
use crate::widgets::{menu_row, submenu_row};
use crate::{CoordReadout, RustGisApp, i18n};

/// Decimal places of the coordinates shown, copied and sent to Google (~0.1 m).
const PRECISION: usize = 6;

/// Viewshed radii in metres: small enough to stay interactive.
const VIEWSHED_RADII: [f64; 3] = [2000.0, 5000.0, 15000.0];

/// The Buffer tool's distances on offer, in the units the Directions pane uses.
fn buffer_presets(imperial: bool) -> [(f64, &'static str); 3] {
    if imperial { [(0.25, "Miles"), (1.0, "Miles"), (5.0, "Miles")] } else { [(500.0, "Meters"), (1.0, "Kilometers"), (5.0, "Kilometers")] }
}

/// A distance with its unit's abbreviation ("500 m", "0.25 mi").
fn distance_label(d: f64, units: &str) -> String {
    let unit = match units {
        "Miles" => "mi",
        "Meters" => "m",
        _ => "km",
    };
    format!("{} {unit}", trim(d))
}

/// A viewshed radius in the units the Directions pane uses ("5 km", "3.1 mi").
fn radius_label(m: f64, imperial: bool) -> String {
    if imperial {
        format!("{} mi", trim((m / 1609.344 * 10.0).round() / 10.0))
    } else if m >= 1000.0 {
        format!("{} km", trim((m / 100.0).round() / 10.0))
    } else {
        format!("{} m", trim(m.round()))
    }
}

/// A number without trailing zeros (`1`, `0.25`).
fn trim(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// "lat, lon", as Google Maps writes a place.
fn lat_lon(c: Coord) -> String {
    format!("{:.p$}, {:.p$}", c.y, c.x, p = PRECISION)
}

/// The coordinate row: the text it shows and copies, in the readout's format, and whether it fell
/// back from it. Decimal degrees are `lat, lon` ([`lat_lon`]); north of 84° N and south of 80° S
/// UTM and MGRS give UPS (`north …`, `Z …`); on another body's map (`earth` false) they fall back
/// to latitude and longitude (and the row's hover text says why). Map coordinates are the map's
/// own system's (`map`), followed by its name so the copy says which system they are in
/// (`2600173 mE  1200272 mN  EPSG:2056`); without one (the globe, another body) they are latitude
/// and longitude, and where the system doesn't reach they fall back to them. Layer coordinates are
/// the active layer's projected system's alike (latitude and longitude without one).
fn coordinate_row(c: Coord, f: CoordReadout, earth: bool, map: Option<&MapSystem>) -> (String, bool) {
    match (f, map) {
        (CoordReadout::Decimal, _) | (CoordReadout::Map | CoordReadout::Layer, None) => (lat_lon(c), false),
        (CoordReadout::Map | CoordReadout::Layer, Some(m)) => match f.format(c, earth, map) {
            Some(text) => (format!("{text}  {}", m.name()), false),
            None => (lat_lon(c), true),
        },
        _ => match f.format(c, earth, map) {
            Some(text) => (text, false),
            None => (lat_lon(c), true),
        },
    }
}

/// The place as a GeoJSON point feature.
fn point_geojson(c: Coord) -> String {
    let f = json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [c.x, c.y]}, "properties": {}});
    serde_json::to_string_pretty(&f).unwrap_or_default()
}

/// The place on a local engineering drawing's map (#1971) as a GeoJSON point feature in the
/// drawing's own metres, named ENGINEERING as Add Data reads it back.
fn engineering_point_geojson(c: Coord) -> String {
    let m = rustgis_engine::geom::lonlat_to_merc_unclamped(c);
    let f = json!({"type": "FeatureCollection", "crs": {"type": "name", "properties": {"name": "ENGINEERING"}},
        "features": [{"type": "Feature", "geometry": {"type": "Point", "coordinates": [m.x, m.y]}, "properties": {}}]});
    serde_json::to_string_pretty(&f).unwrap_or_default()
}

/// A longitude within ±180 (a view can run past the antimeridian).
pub(crate) fn wrap_lon(lon: f64) -> f64 {
    (lon + 180.0).rem_euclid(360.0) - 180.0
}

/// The web map zoom level showing `ground_res` metres per pixel at latitude `lat`.
fn web_zoom(ground_res: f64, lat: f64) -> f64 {
    let z = (156_543.033_92 * lat.to_radians().cos().abs() / ground_res).log2();
    if z.is_finite() { z } else { 12.0 }
}

/// Google Maps with a pin on the place, at zoom `zoom`.
fn google_maps_url(c: Coord, zoom: f64) -> String {
    let (lat, lon) = (format!("{:.p$}", c.y.clamp(-90.0, 90.0), p = PRECISION), format!("{:.p$}", wrap_lon(c.x), p = PRECISION));
    format!("https://www.google.com/maps/place/{lat},{lon}/@{lat},{lon},{}z", trim(zoom.clamp(2.0, 21.0)))
}

/// Google Earth on the web looking down on the place from the height zoom `zoom` shows.
fn google_earth_url(c: Coord, zoom: f64) -> String {
    let lat = c.y.clamp(-90.0, 90.0);
    let distance = (248_500_000.0 * lat.to_radians().cos() / 2f64.powf(zoom)).clamp(150.0, 65_000_000.0).round();
    format!("https://earth.google.com/web/@{lat:.p$},{:.p$},0a,{distance}d,35y,0h,0t,0r", wrap_lon(c.x), p = PRECISION)
}

/// The elevation raster for a viewshed: the active layer when it is a one-band raster, else the
/// first one-band raster.
fn elevation_layer(app: &RustGisApp) -> Option<String> {
    let map = app.session.map();
    let one_band = |l: &&rustgis_engine::map::Layer| {
        l.raster.as_ref().and_then(|r| r.preview_ok("checking the band count for the menu")).is_some_and(|d| d.band_count() == 1)
    };
    let active = app.session.active_layer.and_then(|id| map.layer(id)).filter(one_band);
    active.or_else(|| map.layers.iter().find(one_band)).map(|l| l.name.clone())
}

/// The clicked place as the commands take it: on a world copy past the antimeridian, the same
/// place within ±180.
fn place(c: Coord) -> Coord {
    Coord::new(wrap_lon(c.x), c.y)
}

/// The place Center Map Here and Zoom In Here move to: the wrapped place on Earth maps, or the
/// unwrapped click on a local engineering drawing's map when within `map.goToXY` and
/// `Camera::clamp`'s ±180° / ±`MAX_LAT` (±20,037,508 m) range.
fn nav_target(raw: Coord, wrapped: Coord, engineering: bool) -> Option<Coord> {
    let max_lat = rustgis_engine::geom::MAX_LAT;
    if !engineering {
        Some(wrapped)
    } else if (-180.0..=180.0).contains(&raw.x) && (-max_lat..=max_lat).contains(&raw.y) {
        Some(raw)
    } else {
        None
    }
}

/// Runs a menu action; a failure is said once, with what it left (the menu closes either way).
fn run(app: &mut RustGisApp, id: &str, params: serde_json::Value) {
    let _ = app.run_said(id, params);
}

/// The menu for the place `c` that was right-clicked.
pub fn show(app: &mut RustGisApp, ui: &mut Ui, c: Coord) {
    let raw = c;
    let c = place(c);
    ui.set_min_width(240.0);
    crate::shapeconvert::menu(app, ui);
    let format = crate::coordreadout::on_map(app.map.coord_format, app.session.map());
    // A local engineering drawing has no place on the globe for web maps, directions or the quick
    // analysis that works on it (#1971).
    let engineering = app.session.map().projection == rustgis_engine::map::Projection::Engineering;
    let earth = app.session.map().body().is_earth();
    let system = format.system(app.session.map(), app.session.active_layer);
    let (coords, fell_back) = coordinate_row(if engineering { raw } else { c }, format, earth, system.as_ref());
    let hover = if fell_back && format == CoordReadout::Map {
        tl!("Copy coordinates to the clipboard. The map's coordinate system doesn't reach here, so latitude and longitude are copied")
            .to_string()
    } else if fell_back && format == CoordReadout::Layer {
        tl!("Copy coordinates to the clipboard. The active layer's coordinate system doesn't reach here, so latitude and longitude are copied")
            .to_string()
    } else if fell_back && !earth {
        i18n::fmt(
            "Copy coordinates to the clipboard. {format} is a grid of the Earth, so latitude and longitude are copied",
            &[("format", format.label())],
        )
    } else {
        tl!("Copy coordinates to the clipboard").to_string()
    };
    if menu_row(ui, "locate", &coords, "", true).on_hover_text(hover).clicked() {
        ui.ctx().copy_text(coords);
        ui.close();
    }
    ui.separator();
    if let Some((layer, row)) = app.map.menu_text {
        if menu_row(ui, "g_text", tl!("Edit Text…"), "", true).clicked() {
            let mark = app.session.notice_mark();
            if let Err(e) = crate::graphicformat::edit(app, layer, row) {
                app.command_failed("select.rows", &e, mark);
            }
            ui.close();
        }
        ui.separator();
    }
    ui.label(egui::RichText::new(tl!("Quick actions")).small().weak());
    if menu_row(ui, "copy", tl!("Copy As GeoJSON"), "", true).clicked() {
        ui.ctx().copy_text(if engineering { engineering_point_geojson(raw) } else { point_geojson(c) });
        ui.close();
    }
    let target = nav_target(raw, c, engineering);
    let beyond = tl!("This point is outside the coordinate range Center Map Here and Zoom In Here reach");
    if menu_row(ui, "goto_xy", tl!("Center Map Here"), "", target.is_some()).on_disabled_hover_text(beyond).clicked()
        && let Some(t) = target
    {
        run(app, "map.goToXY", json!({"lon": t.x, "lat": t.y}));
        ui.close();
    }
    if menu_row(ui, "zoom_in", tl!("Zoom In Here"), "", target.is_some()).on_disabled_hover_text(beyond).clicked()
        && let Some(t) = target
    {
        let scale = app.session.map().scale() / 2.0;
        run(app, "map.goToXY", json!({"lon": t.x, "lat": t.y, "scale": scale}));
        ui.close();
    }
    if engineering {
        return;
    }
    if menu_row(ui, "directions", tl!("Directions To Here"), "", true).clicked() {
        crate::navui::seed(app, None, c);
        ui.close();
    }
    if menu_row(ui, "directions", tl!("Directions From Here"), "", true).clicked() {
        crate::navui::seed(app, Some(0), c);
        ui.close();
    }
    let idle = !crate::geocodeui::finding_address(app);
    let row = menu_row(ui, "search", tl!("Find Address Here"), "", earth && idle);
    if row.clicked() {
        crate::geocodeui::find_address(app, c);
        ui.close();
    }
    row.on_disabled_hover_text(if earth {
        tl!("An address is being looked up already")
    } else {
        tl!("Addresses are found on maps of the Earth only")
    });
    ui.separator();
    submenu_row(ui, "tools", tl!("Quick Analysis"), |ui| quick_analysis(app, ui, c));
    ui.separator();
    let zoom = web_zoom(app.session.map().ground_res(), app.session.map().center_lonlat().y);
    if menu_row(ui, "map", tl!("View In Google Maps"), "", true).clicked() {
        app.ui.open_url = Some(google_maps_url(c, zoom));
        ui.close();
    }
    if menu_row(ui, "globe_view", tl!("View In Google Earth"), "", true).clicked() {
        app.ui.open_url = Some(google_earth_url(c, zoom));
        ui.close();
    }
}

/// A viewshed of `radius` metres from `c` on `dem`, reading the ground as the Workflows pane's
/// Ground heights says (`nearest` when overridden, default `bilinear`): the pane its progress shows in.
fn viewshed_here(nearest: bool, dem: &str, c: Coord, radius: f64, name: &str) -> serde_json::Value {
    let mut p = json!({"layer": dem, "lon": c.x, "lat": c.y, "radius": radius, "name": name});
    if nearest {
        p["heights"] = json!("nearest");
    }
    p
}

/// Quick Analysis: the Buffer tool at a few distances, a viewshed and a line of sight on an
/// elevation raster in the map, and the Buffer tool's own pane.
fn quick_analysis(app: &mut RustGisApp, ui: &mut Ui, c: Coord) {
    ui.set_min_width(220.0);
    crate::navui::load(app);
    let imperial = app.ui.nav.imperial;
    for (d, units) in buffer_presets(imperial) {
        let dist = distance_label(d, units);
        if menu_row(ui, "buffer", &i18n::fmt("Buffer {distance} Here", &[("distance", &dist)]), "", true).clicked() {
            let name = i18n::fmt("Buffer {distance}", &[("distance", &dist)]);
            run(app, "gp.bufferPoint", json!({"lon": c.x, "lat": c.y, "distance": d, "units": units, "name": name}));
            ui.close();
        }
    }
    ui.separator();
    let dem = elevation_layer(app);
    let why = tl!("Add an elevation raster to the map first");
    for r in VIEWSHED_RADII {
        let radius = radius_label(r, imperial);
        let resp = menu_row(ui, "eye", &i18n::fmt("Viewshed {radius} Here", &[("radius", &radius)]), "", dem.is_some());
        if resp.clicked()
            && let Some(dem) = &dem
        {
            let name = i18n::fmt("Viewshed {radius}", &[("radius", &radius)]);
            // In the background on the desktop, its progress and Cancel in the Workflows pane.
            let p = viewshed_here(app.workflow.nearest_heights, dem, c, r, &name);
            crate::analysispane::run_elsewhere(app, "visibility", "analysis.viewshed", p);
            ui.close();
        }
        resp.on_disabled_hover_text(why);
    }
    let resp = menu_row(ui, "line_tool", tl!("Line Of Sight From Here"), "", dem.is_some());
    if resp.clicked()
        && let Some(dem) = dem
    {
        // The Line Of Sight workflow with this observer; the next map click is the target.
        run(app, "ui.pane.workflows", json!({"section": "lineOfSight"}));
        app.workflow.layer = dem;
        app.workflow.pick = Some(crate::analysispane::Pick { purpose: "los", needed: 2, points: vec![c] });
        ui.close();
    }
    resp.on_disabled_hover_text(why);
    ui.separator();
    if menu_row(ui, "geoprocessing", tl!("Open In Geoprocessing…"), "", true).clicked() {
        run(app, "ui.gp.open", json!({"tool": "buffer"}));
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Viewshed N km Here reads the ground as the Workflows pane, where its progress shows, is set
    /// to: default bilinear (omitted), or nearest when chosen.
    #[test]
    fn a_viewshed_here_reads_the_ground_as_the_workflows_pane_says() {
        let c = Coord::new(8.5, 47.4);
        let bilinear = viewshed_here(false, "dem", c, 2000.0, "Viewshed 2 km");
        assert_eq!(bilinear, json!({"layer": "dem", "lon": 8.5, "lat": 47.4, "radius": 2000.0, "name": "Viewshed 2 km"}));
        assert_eq!(viewshed_here(true, "dem", c, 2000.0, "Viewshed 2 km")["heights"], json!("nearest"));
    }

    /// A place on a world copy reaches the commands within ±180 (they refuse it otherwise), and
    /// a failed action shows in the status bar instead of doing nothing.
    #[test]
    fn world_copies_wrap_and_failures_show() {
        let c = place(Coord::new(-83.9207 + 360.0, 35.9606));
        assert!((c.x - -83.9207).abs() < 1e-9 && (c.y - 35.9606).abs() < 1e-9);
        let mut app = RustGisApp::with_sample();
        assert!(app.run("gp.bufferPoint", json!({"lon": c.x, "lat": c.y, "distance": 500.0, "units": "Meters"})).is_ok());
        let before = app.session.notices.len();
        run(&mut app, "map.goToXY", json!({"lon": 500.0, "lat": 0.0}));
        // Said once, with what the dispatch kept of it (its toast names the command), not again
        // as plain text.
        let errors: Vec<_> = app.session.notices.get(before..).unwrap_or_default().iter().filter(|n| n.error).collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].failed().is_some() && errors[0].command() == Some("map.goToXY"), "{errors:?}");
        // Engineering maps keep the raw click inside ±180°/±MAX_LAT and disable navigation past it.
        let past_lon = Coord::new(190.0, 10.0);
        assert_eq!(nav_target(past_lon, place(past_lon), false), Some(place(past_lon)));
        assert_eq!(nav_target(past_lon, place(past_lon), true), None);
        let past_lat = Coord::new(10.0, 87.0);
        assert_eq!(nav_target(past_lat, place(past_lat), false), Some(place(past_lat)));
        assert_eq!(nav_target(past_lat, place(past_lat), true), None);
        let inside = Coord::new(10.0, -5.0);
        assert_eq!(nav_target(inside, place(inside), true), Some(inside));
    }

    #[test]
    fn labels_and_links() {
        assert_eq!(distance_label(0.25, "Miles"), "0.25 mi");
        assert_eq!(distance_label(500.0, "Meters"), "500 m");
        assert_eq!(radius_label(15000.0, false), "15 km");
        assert_eq!(radius_label(5000.0, true), "3.1 mi");
        let c = Coord::new(-83.9207, 35.9606);
        assert_eq!(lat_lon(c), "35.960600, -83.920700");
        assert_eq!(
            google_maps_url(Coord::new(c.x + 360.0, c.y), 12.0),
            "https://www.google.com/maps/place/35.960600,-83.920700/@35.960600,-83.920700,12z"
        );
        assert!(google_earth_url(c, 30.0).ends_with(",0a,150d,35y,0h,0t,0r"));
        assert!((web_zoom(156_543.033_92, 0.0)).abs() < 1e-9);
        assert!(point_geojson(c).contains("\"Point\""));
    }

    #[test]
    fn the_coordinate_row_copies_the_chosen_format() {
        let p = Coord::new(44.4, 33.3);
        assert_eq!(coordinate_row(p, CoordReadout::Decimal, true, None), ("33.300000, 44.400000".into(), false));
        assert_eq!(coordinate_row(p, CoordReadout::Dms, true, None), ("44°24′00.0″ E  33°18′00.0″ N".into(), false));
        assert_eq!(coordinate_row(p, CoordReadout::Utm, true, None), ("38north 444141 3684706".into(), false));
        assert_eq!(coordinate_row(p, CoordReadout::Mgrs, true, None), ("38S MB 44140 84706".into(), false));
        // What is copied as UTM or MGRS is found again by the search box, in both hemispheres.
        for q in [p, Coord::new(-58.4, -34.6), Coord::new(151.2, -33.87), Coord::new(3.0, -1e-7), Coord::new(-21.9, 64.15)] {
            for f in [CoordReadout::Utm, CoordReadout::Mgrs] {
                let (text, fell_back) = coordinate_row(q, f, true, None);
                assert!(!fell_back, "{text}");
                let at = rustgis_engine::cmd::search::read_grid_reference(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
                assert!((at.x - q.x).abs() < 1e-4 && (at.y - q.y).abs() < 1e-4, "{text} {at:?}");
            }
        }
        // Where UTM has no zone, the row gives UPS (`north …`, `Z …`), which reads back too.
        let pole = Coord::new(10.0, 86.0);
        for f in [CoordReadout::Utm, CoordReadout::Mgrs] {
            let (text, fell_back) = coordinate_row(pole, f, true, None);
            assert!(!fell_back && (text.starts_with("north ") || text.starts_with("Z ")), "{f:?}: {text}");
            let at = rustgis_engine::cmd::search::read_grid_reference(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert!((at.x - pole.x).abs() < 1e-3 && (at.y - pole.y).abs() < 1e-4, "{text} {at:?}");
            // On another body's map the row falls back to latitude and longitude (and says so):
            // UTM, MGRS and UPS are the Earth's grids.
            assert_eq!(coordinate_row(p, f, false, None), ("33.300000, 44.400000".into(), true), "{f:?}");
        }
        assert!(!coordinate_row(pole, CoordReadout::Dms, true, None).1);
        assert_eq!(coordinate_row(p, CoordReadout::Dms, false, None), coordinate_row(p, CoordReadout::Dms, true, None));
        // Map coordinates: the map's own system's, and latitude and longitude without one (the
        // globe, another body) or where the system doesn't reach (said in the row's hover text).
        let merc = MapSystem::new(rustgis_engine::map::projection::Flat::Mercator, 1000.0, "Web Mercator");
        assert_eq!(coordinate_row(Coord::new(0.0, 0.0), CoordReadout::Map, true, Some(&merc)), ("0 mE  0 mN  Web Mercator".into(), false));
        assert_eq!(coordinate_row(p, CoordReadout::Map, true, None), ("33.300000, 44.400000".into(), false));
        let lv95 = MapSystem::new(
            rustgis_engine::map::projection::Flat::of(&rustgis_engine::map::Projection::Custom("EPSG:2056".into())),
            1.0,
            "EPSG:2056",
        );
        let (bern, _) = coordinate_row(Coord::new(7.4386, 46.9511), CoordReadout::Map, true, Some(&lv95));
        assert!(bern.starts_with("2599") && bern.ends_with(" mN  EPSG:2056"), "{bern}");
        let far = Coord::new(-150.0, -60.0);
        assert_eq!(coordinate_row(far, CoordReadout::Map, true, Some(&lv95)), ("-60.000000, -150.000000".into(), true));
    }

    /// Layer coordinates copy the active layer's projected system's easting and northing with its
    /// code, as Go To XY reads them back, and latitude and longitude without such a layer.
    #[test]
    fn the_layer_row_copies_the_layers_system_by_its_code() {
        use rustgis_engine::data::{Dataset, GeometryType, raster::Crs};
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
        let mut ds = Dataset::new("laea", GeometryType::Point, Vec::new());
        ds.crs = Some(Crs::from_epsg(3035).unwrap());
        let id = s.map_mut().add_dataset(ds);
        let p = Coord::new(15.3, 49.85);
        let laea = CoordReadout::Layer.system(s.map(), Some(id));
        let (row, fell_back) = coordinate_row(p, CoordReadout::Layer, true, laea.as_ref());
        assert!(!fell_back && row.ends_with(" mN  EPSG:3035"), "{row}");
        // The copy is a position Go To XY reads, at the same place.
        s.run("map.goToXY", &serde_json::json!({"position": row})).unwrap();
        let c = s.map().center_lonlat();
        assert!((c.x - 15.3).abs() < 1e-4 && (c.y - 49.85).abs() < 1e-4, "{row}: {c:?}");
        // No layer active: latitude and longitude.
        assert_eq!(coordinate_row(p, CoordReadout::Layer, true, CoordReadout::Layer.system(s.map(), None).as_ref()), (lat_lon(p), false));
    }
}
