//! Commands that read `layer` as a map layer take the layer's id as well as its name, as
//! `Session::layer_id` reads it (#3509): `layer.addData` answers the id, and callers pass it on.

use crate::common::{raster_fixture::dem_b64, world};
use rustgis_engine::Session;
use serde_json::{Value, json};

/// The sample world with the sample elevation raster added, and that raster's id as added.
pub(super) fn with_dem() -> (Session, u32) {
    let mut s = world();
    let added = s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let id = added["layer"].as_u64().unwrap() as u32;
    (s, id)
}

/// What `command` leaves (its answer and the project's layouts and reports) with `layer` given
/// first by `pick`'s name, then by its id, each in a new session.
fn by_name_and_id(pick: fn(&Session, u32) -> u32, setup: &[(&str, Value)], command: &str, params: Value) -> [Value; 2] {
    [false, true].map(|by_id| {
        let (mut s, dem) = with_dem();
        for (c, p) in setup {
            s.run(c, p).unwrap();
        }
        let id = pick(&s, dem);
        let layer = if by_id { json!(id) } else { json!(s.map().layer(id).unwrap().name) };
        let mut p = params.clone();
        p["layer"] = layer;
        let answer = s.run(command, &p).unwrap();
        json!({"answer": answer, "layouts": s.project.layouts, "reports": s.project.reports, "rasters": rasters(&s)})
    })
}

/// Each raster layer's name, size, grid and the sum of its pixels: what a command that makes or
/// edits a raster changes.
fn rasters(s: &Session) -> Value {
    let of = |r: &rustgis_data::raster::Raster| {
        let sum: f64 = r.bands.iter().flat_map(|b| &b.data).filter(|v| v.is_finite()).map(|v| f64::from(*v)).sum();
        json!([r.width, r.height, format!("{:?}", r.transform), sum])
    };
    s.map().layers.iter().filter_map(|l| Some(json!([l.name, of(l.raster.as_ref()?.preview_ok("test fixture")?)]))).collect()
}

fn dem(_: &Session, dem: u32) -> u32 {
    dem
}

fn countries(s: &Session, _: u32) -> u32 {
    s.map().layer_by_name("Countries").unwrap().id
}

#[test]
fn a_profile_takes_the_raster_id_layer_add_data_answered() {
    let [named, by_id] = by_name_and_id(dem, &[], "profile.create", json!({"points": [[10.0015, 45.0195], [10.0385, 45.0195]]}));
    assert!(named["answer"]["max"].as_f64().is_some(), "{named}");
    assert_eq!(named, by_id);
}

#[test]
fn a_frame_zooms_to_a_layer_given_by_id() {
    let layout = [("layout.new", json!({"page": "a4", "template": "map"}))];
    let [named, by_id] = by_name_and_id(countries, &layout, "layout.frameZoom", json!({"to": "layer"}));
    assert_eq!(named, by_id);
}

#[test]
fn a_map_series_takes_its_index_layer_by_id() {
    let layout = [("layout.new", json!({"page": "a4", "template": "map"}))];
    let [named, by_id] = by_name_and_id(countries, &layout, "layout.series", json!({"nameField": "name"}));
    assert_eq!(named, by_id);
}

#[test]
fn a_report_takes_its_layer_by_id() {
    let [named, by_id] = by_name_and_id(countries, &[], "report.new", json!({"name": "Atlas", "fields": ["name"]}));
    assert_eq!(named["reports"][0]["layer"], "Countries");
    assert_eq!(named, by_id);
}

#[test]
fn a_report_is_moved_to_a_layer_given_by_id() {
    let report = [("report.new", json!({"name": "Atlas", "layer": "Cities", "fields": ["name"]}))];
    let [named, by_id] = by_name_and_id(countries, &report, "report.update", json!({}));
    assert_eq!(named["reports"][0]["layer"], "Countries");
    assert_eq!(named, by_id);
}

#[test]
fn an_unknown_id_is_said_as_such() {
    let (mut s, _) = with_dem();
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    for (command, params) in [
        ("profile.create", json!({"layer": 9999, "points": [[10.0, 45.0], [10.1, 45.0]]})),
        ("layout.frameZoom", json!({"to": "layer", "layer": 9999})),
        ("layout.series", json!({"layer": 9999})),
        ("report.new", json!({"layer": 9999})),
    ] {
        let error = s.run(command, &params).unwrap_err();
        assert!(error.contains("no layer with id 9999"), "{command}: {error}");
    }
}

#[test]
fn an_infographic_takes_its_layer_by_id_or_id_as_text() {
    let (mut s, _) = with_dem();
    let id = countries(&s, 0);
    let named = s.run("info.infographic", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(named["layers"].as_array().map(Vec::len), Some(1), "{named}");
    assert_eq!(s.run("info.infographic", &json!({"layer": id})).unwrap(), named);
    assert_eq!(s.run("info.infographic", &json!({"layer": id.to_string()})).unwrap(), named);
    // A name the map lacks still gives no cards.
    assert_eq!(s.run("info.infographic", &json!({"layer": "Nowhere"})).unwrap()["layers"], json!([]));
}

/// Part 2: the imagery and raster workflow commands that read `layer` as a raster's name.
const LINE: [[f64; 2]; 2] = [[10.0015, 45.0195], [10.0385, 45.0195]];

/// A file for `imagery.hostedImagery` to write its tiles to.
fn hosted_zip() -> String {
    std::env::temp_dir().join(format!("rustgis-3509-{}.zip", std::process::id())).to_string_lossy().into_owned()
}

#[test]
fn raster_commands_take_the_raster_id_layer_add_data_answered() {
    let square = json!([[10.005, 45.005], [10.015, 45.005], [10.015, 45.015], [10.005, 45.015]]);
    for (command, params) in [
        ("raster.function", json!({"function": "slope", "name": "out"})),
        ("raster.functionChain", json!({"steps": [{"function": "slope"}], "name": "out"})),
        ("analysis.lineOfSight", json!({"from": LINE[0], "to": LINE[1]})),
        ("analysis.viewshed", json!({"lon": 10.02, "lat": 45.02, "name": "out"})),
        ("raster.measure", json!({"kind": "distance", "points": LINE})),
        ("imagery.mesh", json!({"step": 8})),
        ("imagery.hostedImagery", json!({"path": hosted_zip(), "maxZoom": 8})),
        ("raster.editPixels", json!({"polygon": square, "value": 1})),
    ] {
        let [named, by_id] = by_name_and_id(dem, &[], command, params);
        assert_eq!(named, by_id, "{command}");
    }
}

#[test]
fn polygons_rasterize_from_a_layer_given_by_id() {
    let params = json!({"value": 1, "cellSize": 5, "crs": "EPSG:4326", "name": "out"});
    let [named, by_id] = by_name_and_id(countries, &[], "raster.rasterize", params);
    assert_eq!(named, by_id);
}

#[test]
fn a_suitability_criterion_takes_its_raster_by_id() {
    let [named, by_id] = [false, true].map(|by_id| {
        let (mut s, dem) = with_dem();
        let layer = if by_id { json!(dem) } else { json!(s.map().layer(dem).unwrap().name) };
        let criterion = json!({"layer": layer, "ranges": [[-1000, 100000, 1]], "weight": 1});
        let answer = s.run("analysis.suitability", &json!({"criteria": [criterion], "name": "suits"})).unwrap();
        json!([answer, rasters(&s)])
    });
    assert_eq!(named, by_id);
}

#[test]
fn an_unknown_raster_id_is_said_as_such() {
    let (mut s, _) = with_dem();
    for (command, params) in [
        ("raster.function", json!({"layer": 9999, "function": "slope"})),
        ("analysis.lineOfSight", json!({"layer": 9999, "from": LINE[0], "to": LINE[1]})),
        ("raster.measure", json!({"layer": 9999, "kind": "distance", "points": LINE})),
        ("imagery.mesh", json!({"layer": 9999})),
        ("raster.rasterize", json!({"layer": 9999, "value": 1})),
        ("analysis.suitability", json!({"criteria": [{"layer": 9999, "ranges": [[0, 1, 1]], "weight": 1}]})),
        ("info.infographic", json!({"layer": "9999"})),
    ] {
        let error = s.run(command, &params).unwrap_err();
        assert!(error.contains("no layer with id 9999"), "{command}: {error}");
    }
}

/// The sample world and dem with a second layer added, then renamed to `name`: the map then has
/// two layers of that name. Gives the session, the layer a name finds and the other one's id.
fn twice_named(name: &str, data: Value) -> (Session, u32, u32) {
    let (mut s, _) = with_dem();
    let added = s.run("layer.addDataBytes", &data).unwrap();
    let id = added["layer"].as_u64().unwrap() as u32;
    s.run("layer.rename", &json!({"layer": id, "name": name})).unwrap();
    let found = s.map().layer_by_name(name).unwrap().id;
    let other =
        s.map().layers.iter().map(|l| l.id).find(|i| *i != found && s.map().layer(*i).unwrap().name.eq_ignore_ascii_case(name)).unwrap();
    (s, found, other)
}

#[test]
fn an_id_whose_name_another_layer_has_is_refused_where_the_name_is_looked_up() {
    let (mut s, found, other) = twice_named("dem", json!({"fileName": "dem.tif", "data": dem_b64()}));
    let square = json!([[10.005, 45.005], [10.015, 45.005], [10.015, 45.015], [10.005, 45.015]]);
    for layer in [json!(other), json!(other.to_string())] {
        let error = s.run("raster.editPixels", &json!({"layer": layer, "polygon": square, "value": 1})).unwrap_err();
        assert!(error.contains("two layers are named 'dem'"), "{error}");
    }
    // The layer the name finds is the one the id gives.
    s.run("raster.editPixels", &json!({"layer": found, "polygon": square, "value": 1})).unwrap();
    // A profile reads the raster its id gives, whichever one the name finds (#4597): the pixels
    // just edited are the first one's only.
    let mut lowest = |layer: Value| {
        let p = s.run("profile.create", &json!({"layer": layer, "points": [[10.008, 45.01], [10.012, 45.01]]})).unwrap();
        p["min"].as_f64().unwrap()
    };
    for layer in [json!("dem"), json!(found)] {
        assert!((lowest(layer.clone()) - 1.0).abs() < 1e-6, "{layer} gives the edited raster");
    }
    for layer in [json!(other), json!(other.to_string())] {
        assert!(lowest(layer.clone()) > 1.0, "{layer} gives the other raster");
    }
}

#[test]
fn a_layout_series_and_a_report_refuse_an_id_whose_name_another_layer_has() {
    use base64::Engine as _;
    let square = json!([[[10.0, 45.0], [10.01, 45.0], [10.01, 45.01], [10.0, 45.01], [10.0, 45.0]]]);
    let places = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"name": "a"}, "geometry": {"type": "Polygon", "coordinates": square}},
    ]});
    let data = base64::engine::general_purpose::STANDARD.encode(places.to_string());
    let (mut s, found, other) = twice_named("Countries", json!({"fileName": "places.geojson", "data": data}));
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    for (command, params) in [("layout.series", json!({"nameField": "name"})), ("report.new", json!({"name": "A", "fields": ["name"]}))] {
        let mut by_other = params.clone();
        by_other["layer"] = json!(other);
        let error = s.run(command, &by_other).unwrap_err();
        assert!(error.contains("two layers are named 'Countries'"), "{command}: {error}");
        let mut by_found = params;
        by_found["layer"] = json!(found);
        s.run(command, &by_found).unwrap();
    }
}

/// Part 3: layout elements, terrain and shared items that read `layer` as a map layer's name.
fn layout() -> [(&'static str, Value); 1] {
    [("layout.new", json!({"page": "a4", "template": "map"}))]
}

#[test]
fn layout_elements_take_their_layer_by_id() {
    for (pick, params) in [
        (countries as fn(&Session, u32) -> u32, json!({"kind": "table"})),
        (countries, json!({"kind": "chart", "field": "pop_est"})),
        (dem, json!({"kind": "colorbar"})),
    ] {
        let [named, by_id] = by_name_and_id(pick, &layout(), "layout.addElement", params.clone());
        assert_eq!(named, by_id, "{params}");
    }
}

/// What `layout.update` leaves when it moves an added element to the layer `pick` gives, by
/// name and then by id.
fn updated_by_name_and_id(pick: fn(&Session, u32) -> u32, kind: &str) -> [Value; 2] {
    [false, true].map(|by_id| {
        let (mut s, dem) = with_dem();
        s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
        let element = s.run("layout.addElement", &json!({"kind": kind})).unwrap()["element"].clone();
        let id = pick(&s, dem);
        let layer = if by_id { json!(id) } else { json!(s.map().layer(id).unwrap().name) };
        s.run("layout.update", &json!({"element": element, "layer": layer})).unwrap();
        json!(s.project.layouts)
    })
}

fn cities(s: &Session, _: u32) -> u32 {
    s.map().layer_by_name("Cities").unwrap().id
}

#[test]
fn a_layout_update_moves_an_element_to_a_layer_given_by_id() {
    for (pick, kind) in [(cities as fn(&Session, u32) -> u32, "table"), (cities, "chart"), (dem, "colorbar")] {
        let [named, by_id] = updated_by_name_and_id(pick, kind);
        assert_eq!(named, by_id, "{kind}");
    }
}

#[test]
fn terrain_takes_its_elevation_raster_by_id() {
    let [named, by_id] = by_name_and_id(dem, &[], "map.terrain", json!({}));
    assert_eq!(named, by_id);
    let (mut s, dem) = with_dem();
    let by_text = s.run("map.terrain", &json!({"layer": dem.to_string()})).unwrap();
    assert_eq!(by_text, named["answer"]);
    let error = s.run("map.terrain", &json!({"layer": 9999})).unwrap_err();
    assert!(error.contains("no layer with id 9999"), "{error}");
}

#[test]
fn a_web_layer_is_replaced_from_a_layer_given_by_id() {
    let zip = std::env::temp_dir().join(format!("rustgis-3509-web-{}.zip", std::process::id())).to_string_lossy().into_owned();
    let share = [("share.webLayer", json!({"layer": "Countries", "path": zip}))];
    let [named, by_id] = by_name_and_id(cities, &share, "share.replaceWebLayer", json!({}));
    let _ = std::fs::remove_file(&zip);
    assert_eq!(named, by_id);
}

#[test]
fn hosted_tiles_are_named_after_a_raster_given_by_id() {
    let (mut s, dem) = with_dem();
    let name = s.map().layer(dem).unwrap().name.clone();
    let (file, _) = rustgis_engine::cmd::items::item_bytes(&mut s, "hostedImagery", &json!({"layer": dem, "maxZoom": 8})).unwrap();
    assert!(file.starts_with(&format!("{name}_tiles")), "{file}");
}

#[test]
fn a_layout_profile_takes_its_raster_by_id() {
    let [named, by_id] = [false, true].map(|by_id| {
        let (mut s, dem) = with_dem();
        s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
        let frame = s.project.layouts[0].first_frame().unwrap();
        s.run("layout.update", &json!({"element": frame, "center": [10.02, 45.02], "scale": 1e5})).unwrap();
        s.run("layout.addElement", &json!({"kind": "section", "at": [10.02, 45.02]})).unwrap();
        let layer = if by_id { json!(dem) } else { json!(s.map().layer(dem).unwrap().name) };
        let added = s.run("layout.addElement", &json!({"kind": "profile", "layer": layer})).unwrap();
        s.run("layout.update", &json!({"element": added["element"], "layer": layer})).unwrap();
        json!(s.project.layouts)
    });
    assert_eq!(named, by_id);
}

#[test]
fn a_colorbar_whose_map_is_gone_still_takes_changes_beside_its_layer() {
    let (mut s, _) = with_dem();
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let bar = s.run("layout.addElement", &json!({"kind": "colorbar"})).unwrap()["element"].clone();
    let gone = s.map().name.clone();
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    s.run("map.remove", &json!({"name": gone})).unwrap();
    s.run("layout.update", &json!({"element": bar, "title": "Height"})).unwrap();
    // An empty layer still sets it back to the map's default.
    s.run("layout.update", &json!({"element": bar, "layer": ""})).unwrap();
}

#[test]
fn a_layer_that_is_neither_text_nor_a_number_is_refused() {
    let (mut s, _) = with_dem();
    let zip = std::env::temp_dir().join(format!("rustgis-3509-kinds-{}.zip", std::process::id())).to_string_lossy().into_owned();
    s.run("share.webLayer", &json!({"layer": "Countries", "path": zip})).unwrap();
    for v in [json!(true), json!([]), json!({})] {
        for command in ["map.terrain", "share.replaceWebLayer", "raster.measure"] {
            let error = s.run(command, &json!({"layer": v, "kind": "distance", "points": LINE})).unwrap_err();
            assert!(error.contains("layer is a layer's name or id"), "{command} {v}: {error}");
        }
    }
    let _ = std::fs::remove_file(&zip);
}

#[test]
fn terrain_refuses_an_id_whose_name_another_layer_has() {
    // Terrain refuses a name two layers have on its own; the id is refused before it gets there.
    let (mut s, _, other) = twice_named("dem", json!({"fileName": "dem.tif", "data": dem_b64()}));
    let error = s.run("map.terrain", &json!({"layer": other})).unwrap_err();
    assert!(error.contains("two layers are named 'dem'"), "{error}");
}
