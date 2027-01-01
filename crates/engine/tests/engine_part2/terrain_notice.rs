use super::{common::new_session, symbology_dem::dem_b64};
use rustgis_data::diagnostics::Severity;
use rustgis_engine::{Project, Session};
use rustgis_map::Projection;
use serde_json::json;

const LAYER: &str = "DEM {name} (literal)";

fn session_with_dem() -> Session {
    let mut session = new_session(Project::default());
    session.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let id = session.map().layers.iter().find(|layer| layer.is_raster()).map(|layer| layer.id).unwrap();
    session.map_mut().layer_mut(id).unwrap().name = LAYER.into();
    session
}

// Render the known keys in a different order. A layer name must never reach the formatter as a key.
fn translate(key: &str, args: &[(&str, &str)]) -> String {
    match (key, args) {
        ("Terrain is on: {hints}", [("hints", hints)]) => format!("[{hints}]"),
        ("{first}; {next}", [("first", first), ("next", next)]) => format!("{next} / {first}"),
        ("heights from '{name}' (its first band, in metres)", [("name", name)]) => format!("DEM: {name}"),
        ("tilt the map (drag with the right button, or Shift+Up) to see the relief", []) => "tilt".into(),
        ("relief shows on a tilted Web Mercator map, not on this projection", []) => "projection".into(),
        _ => panic!("unexpected terrain notice key or arguments: {key} {args:?}"),
    }
}

#[test]
fn terrain_on_notice_translates_each_hint_and_keeps_layer_names_literal() {
    let mut session = session_with_dem();
    for (projection, hint, translated) in [
        (Projection::WebMercator, "tilt the map (drag with the right button, or Shift+Up) to see the relief", "tilt"),
        (Projection::Globe, "relief shows on a tilted Web Mercator map, not on this projection", "projection"),
    ] {
        session.map_mut().set_projection(projection);
        let mark = session.notice_mark();
        session.run("map.terrain", &json!({"layer": LAYER})).unwrap();
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        let notice = &notices[0];
        assert_eq!(notice.text, format!("Terrain is on: heights from '{LAYER}' (its first band, in metres); {hint}"));
        assert!(!notice.error);
        let record = session.diagnostics.records().into_iter().find(|r| Some(r.id) == notice.record()).unwrap();
        assert_eq!(record.severity, Severity::Info);
        assert_eq!(notice.loss(), None);
        assert_eq!(notice.translated(translate), Some(format!("[{translated} / DEM: {LAYER}]")));
        session.run("map.terrain", &json!({"off": true})).unwrap();
    }
}

#[test]
fn terrain_on_has_no_notice_when_tiles_are_already_tilted_on_web_mercator() {
    let mut session = new_session(Project::default());
    session.map_mut().set_projection(Projection::WebMercator);
    session.map_mut().camera.set_pitch(30.0);
    let mark = session.notice_mark();
    session.run("map.terrain", &json!({"tiles": "https://e.com/{z}/{x}/{y}.png"})).unwrap();
    assert!(session.notices_since(mark).is_empty(), "{:?}", session.notices_since(mark));
}
