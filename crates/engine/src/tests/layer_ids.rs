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
