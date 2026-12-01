//! Commands that read `layer` as a map layer take the layer's id as well as its name, as
//! `Session::layer_id` reads it (#3509): `layer.addData` answers the id, and callers pass it on.

use super::*;

/// The sample world with the sample elevation raster added, and that raster's id as added.
fn with_dem() -> (Session, u32) {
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
        json!({"answer": answer, "layouts": s.project.layouts, "reports": s.project.reports})
    })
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
        s.run("analysis.suitability", &json!({"criteria": [criterion], "name": "suits"})).unwrap()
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
