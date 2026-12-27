//! A layer whose features are merged before they're drawn (#882 piece 8d): `layer.mergeFeatures`,
//! how it is saved, and what requires `features-merged`.

use super::*;
use crate::render;

fn merged(s: &Session, name: &str) -> Option<bool> {
    s.map().layer_by_name(name).map(|l| l.merged)
}

fn requires(s: &Session) -> Option<serde_json::Value> {
    serde_json::to_value(&s.project).unwrap().get("requires").cloned()
}

#[test]
fn a_polygon_layer_merges_its_features() {
    let mut s = world();
    let answer = s.run("layer.mergeFeatures", &json!({"layer": "Countries", "on": true})).unwrap();
    assert_eq!(answer, json!({"on": true, "drawn": true, "why": null}));
    assert_eq!(merged(&s, "Countries"), Some(true));
    assert_eq!(requires(&s), Some(json!(["features-merged"])));
    // Saved, it reads back.
    let saved = serde_json::to_value(&s.project).unwrap();
    let read = Project::from_json(&saved.to_string()).unwrap();
    assert!(read.maps[0].layers.iter().find(|l| l.name == "Countries").unwrap().merged);
    // Styled feature by feature it is kept, not drawn, and the answer says why.
    s.run("layer.symbolBy", &json!({"layer": "Countries", "fill": "'#336699'"})).unwrap();
    // On again changes nothing: no step to undo.
    let depth = s.undo_depth();
    let answer = s.run("layer.mergeFeatures", &json!({"layer": "Countries", "on": true})).unwrap();
    assert_eq!(s.undo_depth(), depth, "a setting set as it was is no step");
    assert_eq!(answer["drawn"], json!(false));
    assert!(answer["why"].as_str().unwrap().contains("symbols by expression"), "{answer}");
    // Refused, changing nothing.
    for (bad, says) in [
        (json!({"layer": "Countries"}), "give on"),
        (json!({"layer": "Countries", "on": 3}), "give on"),
        (json!({"layer": "Cities", "on": true}), "line and polygon layers"),
    ] {
        let err = s.run("layer.mergeFeatures", &bad).unwrap_err().to_string();
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!(merged(&s, "Cities"), Some(false));
    // Off again requires nothing; undo merges again.
    s.run("layer.mergeFeatures", &json!({"layer": "Countries", "on": false})).unwrap();
    assert!(requires(&s).is_none());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(merged(&s, "Countries"), Some(true));
}

/// An extruded layer stands each feature up on its own: kept, not drawn, said.
#[test]
fn an_extruded_layer_draws_its_features_apart() {
    let mut s = world();
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "height", "height": 50})).unwrap();
    let answer = s.run("layer.mergeFeatures", &json!({"layer": "Countries", "on": true})).unwrap();
    assert_eq!((&answer["on"], &answer["drawn"]), (&json!(true), &json!(false)));
    assert!(answer["why"].as_str().unwrap().contains("extruded"), "{answer}");
}

#[test]
fn a_files_merged_layer_reads_back() {
    // The fixture (`features_merged.rgis`) reads back as saved, saying nothing.
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/features_merged.rgis")).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert!(fixture.maps[0].layers[0].merged);
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["features-merged"]));
}

#[test]
fn merging_is_required_by_name() {
    let s = world();
    let required = |command: &str, params: serde_json::Value| {
        let mut project = s.project.clone();
        project.tasks =
            vec![serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": params}]})).unwrap()];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    assert_eq!(required("layer.mergeFeatures", json!({"layer": "Countries", "on": true})), Some(json!(["features-merged"])));
    assert_eq!(required("layer.mergeFeatures", json!({"layer": "Countries", "on": false})), None);
    let script = json!({"script": "layer.mergeFeatures {\"layer\": \"Countries\", \"on\": true}"});
    assert_eq!(required("script.run", script), Some(json!(["features-merged"])));
}

/// On the globe the features draw apart: the answer says so, as the drawing's notice does.
#[test]
fn on_the_globe_the_answer_says_apart() {
    let mut s = world();
    s.map_mut().projection = rustgis_map::Projection::Globe;
    let answer = s.run("layer.mergeFeatures", &json!({"layer": "Countries", "on": true})).unwrap();
    assert_eq!((&answer["on"], &answer["drawn"]), (&json!(true), &json!(false)));
    assert!(answer["why"].as_str().unwrap().contains("globe"), "{answer}");
}

/// Draws a copy of the map, which shares the merge kept with its layers.
fn draw(s: &mut Session) {
    let mut map = s.map().clone();
    let view = render::View { width: 64.0, height: 64.0, pixels_per_point: 1.0, camera: map.camera, sky: false };
    render::render_placed(&mut map, &view).unwrap();
}

fn held(s: &Session) -> bool {
    s.map().layer_by_name("Countries").unwrap().holds_merged()
}

/// Each session's sample layers keep a merge of their own, though the sample is built once.
#[test]
fn a_merge_let_go_in_one_sample_session_stays_in_another() {
    let (mut first, mut second) = (world(), world());
    for s in [&mut first, &mut second] {
        s.run("layer.mergeFeatures", &json!({"layer": "Countries", "on": true})).unwrap();
    }
    draw(&mut first);
    assert!(held(&first), "drawn, the merge is kept");
    second.run("layer.mergeFeatures", &json!({"layer": "Countries", "on": false})).unwrap();
    assert!(held(&first), "merging turned off in the other session");
}

/// Release Memory lets a merge go where an Undo or Redo step holds it and no layer shown shares
/// it: hidden, released, undone, drawn, redone and released again, the step undone to holds none.
#[test]
fn release_memory_lets_go_of_a_merge_undo_steps_hold() {
    let mut s = world();
    s.run("layer.mergeFeatures", &json!({"layer": "Countries", "on": true})).unwrap();
    draw(&mut s);
    assert!(held(&s), "drawn, the merge is kept");
    s.run("layer.visibility", &json!({"layer": "Countries", "visible": false})).unwrap();
    s.release_memory();
    s.run("edit.undo", &json!({})).unwrap();
    draw(&mut s);
    assert!(held(&s), "shown again and drawn");
    s.run("edit.redo", &json!({})).unwrap();
    s.release_memory();
    let in_steps = s
        .undo
        .iter()
        .chain(&s.redo)
        .flat_map(|step| step.0.maps.iter().flat_map(|m| &m.layers))
        .filter(|l| l.name == "Countries" && l.holds_merged())
        .count();
    assert_eq!(in_steps, 0, "no step keeps a merge");
}

/// Release Memory lets a merge go where only a checkpoint holds it, as with an Undo step (#4884).
#[test]
fn release_memory_lets_go_of_a_merge_checkpoints_hold() {
    let mut s = world();
    s.run("layer.mergeFeatures", &json!({"layer": "Countries", "on": true})).unwrap();
    draw(&mut s);
    s.run("project.checkpoint", &json!({"name": "a"})).unwrap();
    s.run("layer.remove", &json!({"layer": "Countries"})).unwrap();
    // As after 200 more changes: no Undo step holds the layer any more.
    s.undo.clear();
    let kept = |s: &Session| {
        let layers = s.undo_memory.checkpoints.iter().flat_map(|c| c.project.maps.iter().flat_map(|m| &m.layers));
        layers.filter(|l| l.name == "Countries" && l.holds_merged()).count()
    };
    assert_eq!(kept(&s), 1);
    s.release_memory();
    assert_eq!(kept(&s), 0);
}
