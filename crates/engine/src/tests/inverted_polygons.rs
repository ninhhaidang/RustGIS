//! A polygon layer filled outside its polygons (#882 piece 8d): `layer.invertPolygons`, how it is
//! saved, copied with the layer's look, and what requires `polygons-inverted`.

use super::*;

fn inverted(s: &Session, name: &str) -> Option<bool> {
    s.map().layer_by_name(name).map(|l| l.inverted)
}

fn requires(s: &Session) -> Option<serde_json::Value> {
    serde_json::to_value(&s.project).unwrap().get("requires").cloned()
}

#[test]
fn a_polygon_layer_is_filled_outside_its_polygons() {
    let mut s = world();
    let answer = s.run("layer.invertPolygons", &json!({"layer": "Countries", "on": true})).unwrap();
    assert_eq!(answer, json!({"on": true, "drawn": true, "why": null}));
    assert_eq!(inverted(&s, "Countries"), Some(true));
    assert_eq!(requires(&s), Some(json!(["polygons-inverted"])));
    // Saved, it reads back.
    let saved = serde_json::to_value(&s.project).unwrap();
    let read = Project::from_json(&saved.to_string()).unwrap();
    assert!(read.maps[0].layers.iter().find(|l| l.name == "Countries").unwrap().inverted);
    // Styled feature by feature it is kept, not drawn, and the answer says why.
    s.run("layer.symbolBy", &json!({"layer": "Countries", "fill": "'#336699'"})).unwrap();
    // On again changes nothing: no step to undo.
    let depth = s.undo_depth();
    let answer = s.run("layer.invertPolygons", &json!({"layer": "Countries", "on": true})).unwrap();
    assert_eq!(s.undo_depth(), depth, "a setting set as it was is no step");
    assert_eq!(answer["drawn"], json!(false));
    assert!(answer["why"].as_str().unwrap().contains("symbols by expression"), "{answer}");
    // Refused, changing nothing.
    for (bad, says) in [
        (json!({"layer": "Countries"}), "give on"),
        (json!({"layer": "Countries", "on": 3}), "give on"),
        (json!({"layer": "Cities", "on": true}), "polygon layers"),
    ] {
        let err = s.run("layer.invertPolygons", &bad).unwrap_err().to_string();
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!(inverted(&s, "Cities"), Some(false));
    // Off again requires nothing; undo fills outside again.
    s.run("layer.invertPolygons", &json!({"layer": "Countries", "on": false})).unwrap();
    assert!(requires(&s).is_none());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(inverted(&s, "Countries"), Some(true));
}

/// On the globe, or extruded, the polygons are drawn as they are: the answer says so, as the
/// drawing's notice does.
#[test]
fn on_the_globe_or_extruded_the_answer_says_why() {
    let mut s = world();
    s.map_mut().projection = rustgis_map::Projection::Globe;
    let answer = s.run("layer.invertPolygons", &json!({"layer": "Countries", "on": true})).unwrap();
    assert_eq!((&answer["on"], &answer["drawn"]), (&json!(true), &json!(false)));
    assert!(answer["why"].as_str().unwrap().contains("globe"), "{answer}");
    let mut s = world();
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "height", "height": 50})).unwrap();
    let answer = s.run("layer.invertPolygons", &json!({"layer": "Countries", "on": true})).unwrap();
    assert!(answer["why"].as_str().unwrap().contains("extruded"), "{answer}");
}

#[test]
fn a_files_inverted_layer_reads_back() {
    // The fixture (`polygons_inverted.rgis`) reads back as saved, saying nothing.
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/polygons_inverted.rgis")).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert!(fixture.maps[0].layers[0].inverted);
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["polygons-inverted"]));
}

#[test]
fn filling_outside_is_required_by_name() {
    let s = world();
    let required = |command: &str, params: serde_json::Value| {
        let mut project = s.project.clone();
        project.tasks =
            vec![serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": params}]})).unwrap()];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    assert_eq!(required("layer.invertPolygons", json!({"layer": "Countries", "on": true})), Some(json!(["polygons-inverted"])));
    assert_eq!(required("layer.invertPolygons", json!({"layer": "Countries", "on": false})), None);
    let script = json!({"script": "layer.invertPolygons {\"layer\": \"Countries\", \"on\": true}"});
    assert_eq!(required("script.run", script), Some(json!(["polygons-inverted"])));
}

/// A QGIS style's inverted polygon renderer fills outside the layer's polygons, its "Merge polygons
/// before rendering" merges them too; a style without one fills inside again, as QGIS's renderer
/// replaces the wrapper.
#[test]
fn a_qgis_inverted_polygon_renderer_fills_outside() {
    let qml = |name: &str| {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../map/testdata/qgis/generated/qml/renderer-{name}.qml")),
        )
        .unwrap()
    };
    let mut s = world();
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": qml("invertedPolygonRenderer-merged-first")})).unwrap();
    let l = s.map().layer_by_name("Countries").unwrap();
    assert!(l.inverted && l.merged, "{r}");
    assert!(!r["notes"].to_string().contains("inverted"), "{r}");
    assert_eq!(requires(&s), Some(json!(["features-merged", "polygons-inverted"])));
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": qml("singleSymbol")})).unwrap();
    let l = s.map().layer_by_name("Countries").unwrap();
    assert!(!l.inverted && !l.merged);
    assert!(r["notes"].to_string().contains("the layer's Merge features and Fill outside, turned off"), "{r}");
    assert!(requires(&s).is_none());
    // On a point layer the renderer inside draws it, said.
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("invertedPolygonRenderer")})).unwrap();
    assert!(!s.map().layer_by_name("Cities").unwrap().inverted);
    assert!(r["notes"].to_string().contains("which fills only around polygons"), "{r}");
    // Kept on an extruded layer, drawn filled, said.
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "height", "height": 50})).unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": qml("invertedPolygonRenderer")})).unwrap();
    assert!(s.map().layer_by_name("Countries").unwrap().inverted);
    assert!(r["notes"].to_string().contains("its inverted polygon renderer, kept, its polygons drawn filled"), "{r}");
}
