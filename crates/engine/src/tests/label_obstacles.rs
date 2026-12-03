//! A point or line layer's points or lines as obstacles for labels (#3526, #3613): `labels.placement`'s `obstacleWeight`,
//! how it is saved, and what requires `label-obstacles`.

use super::*;

fn weight(s: &Session, id: u32) -> u8 {
    s.map().layer(id).unwrap().labels.obstacle_weight
}

fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

#[test]
fn a_point_layer_takes_an_obstacle_weight() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    assert_eq!(weight(&s, id), 0);
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
    let (mark, labelled) = (s.notice_mark(), s.map().layer(id).unwrap().labels.enabled);
    s.run("labels.placement", &json!({"layer": "Cities", "obstacleWeight": 8})).unwrap();
    assert_eq!(weight(&s, id), 8);
    assert_eq!(s.map().layer(id).unwrap().labels.enabled, labelled, "labels stay as they were");
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(weight(&s, id), 0, "undoes");
    for (given, kept, note) in [
        (json!(11), 10, "obstacleWeight 11 adjusted to 10"),
        (json!(-1), 0, "obstacleWeight -1 adjusted to 0"),
        (json!(5.5), 6, "obstacleWeight 5.5 adjusted to 6"),
    ] {
        let mark = s.notice_mark();
        s.run("labels.placement", &json!({"layer": "Cities", "obstacleWeight": given})).unwrap();
        assert_eq!(weight(&s, id), kept, "{given}");
        let notes = said(&s, mark);
        assert!(notes.iter().any(|n| n.contains(note)), "{given}: {notes:?}");
    }
    for bad in [json!("high"), json!(true), json!([1])] {
        assert!(s.run("labels.placement", &json!({"layer": "Cities", "obstacleWeight": bad})).is_err(), "{bad}");
    }
    // It is the layer's, whatever class is named; a lock holds.
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big"})).unwrap();
    s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 0, callout: None })]);
    s.run("labels.placement", &json!({"layer": "Cities", "class": "Big", "obstacleWeight": 3})).unwrap();
    assert_eq!(weight(&s, id), 3);
    assert!(s.map().label_lock.is_some(), "an obstacle weight keeps the lock");
    // Saved, it requires `label-obstacles`, and reads back.
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!(["label-obstacles"]));
    let read = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(read.maps[0].layers.iter().find(|l| l.id == id).unwrap().labels.obstacle_weight, 3);
    s.run("labels.placement", &json!({"layer": "Cities", "obstacleWeight": null})).unwrap();
    assert_eq!(weight(&s, id), 0, "null: no obstacle");
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
}

#[test]
fn only_a_layer_with_points_or_lines_is_an_obstacle() {
    let mut s = world();
    // A line layer takes it (#3613); a polygon layer doesn't yet.
    let rivers = s.map().layer_by_name("Rivers").unwrap().id;
    s.run("labels.placement", &json!({"layer": "Rivers", "obstacleWeight": 5})).unwrap();
    assert_eq!(weight(&s, rivers), 5);
    let countries = s.map().layer_by_name("Countries").unwrap().id;
    let err = s.run("labels.placement", &json!({"layer": "Countries", "obstacleWeight": 5})).unwrap_err();
    assert!(err.to_string().contains("polygons"), "{err}");
    assert_eq!(weight(&s, countries), 0);
    // Off is taken anywhere.
    s.run("labels.placement", &json!({"layer": "Countries", "obstacleWeight": 0})).unwrap();
    // A graphics layer's points are its text and images, a cluster's or heat map's aren't drawn:
    // no obstacle either, so it isn't taken only to do nothing.
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let layer = s.map_mut().layer_mut(cities).unwrap();
    layer.graphics = true;
    let err = s.run("labels.placement", &json!({"layer": "Cities", "obstacleWeight": 5})).unwrap_err();
    assert!(err.to_string().contains("graphics"), "{err}");
    s.map_mut().layer_mut(cities).unwrap().graphics = false;
    s.map_mut().layer_mut(cities).unwrap().aggregation = Some(rustgis_map::effects::Aggregation { hexagons: true, size: 20.0 });
    let err = s.run("labels.placement", &json!({"layer": "Cities", "obstacleWeight": 5})).unwrap_err();
    assert!(err.to_string().contains("cluster"), "{err}");
    assert_eq!(weight(&s, cities), 0);
}

#[test]
fn a_files_obstacle_weight_is_held_and_said() {
    // The fixture (`label_obstacles.rgis`) reads back as saved, saying nothing.
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/label_obstacles.rgis")).unwrap();
    assert_eq!(fixture.maps[0].layers[0].labels.obstacle_weight, 8);
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["label-obstacles"]));
    let mut damaged = serde_json::to_value(&world().project).unwrap();
    damaged["maps"][0]["layers"][0]["labels"]["obstacle_weight"] = json!(99);
    damaged["maps"][0]["layers"][1]["labels"]["obstacle_weight"] = json!("x");
    let read = Session::new(Project::from_json(&damaged.to_string()).unwrap());
    assert_eq!(read.map().layers[0].labels.obstacle_weight, 10);
    assert_eq!(read.map().layers[1].labels.obstacle_weight, 0);
    let notes: Vec<_> = read.notices.iter().filter(|n| n.text.contains("obstacle weight")).map(|n| n.text.clone()).collect();
    assert!(notes.len() == 1 && notes[0].contains("2 label obstacle weight(s)"), "{notes:?}");
}

#[test]
fn saved_obstacle_weights_are_required_by_name() {
    let s = world();
    let required = |command: &str, params: serde_json::Value| {
        let mut project = s.project.clone();
        project.tasks =
            vec![serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": params}]})).unwrap()];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    for on in [json!(8), json!(1), json!("8")] {
        let params = json!({"layer": "Cities", "obstacleWeight": on});
        assert_eq!(required("labels.placement", params), Some(json!(["label-obstacles"])), "{on}");
    }
    for off in [json!(0), json!(null)] {
        assert_eq!(required("labels.placement", json!({"layer": "Cities", "obstacleWeight": off})), None, "{off}");
    }
    let script = json!({"script": "labels.placement {\"layer\": \"Cities\", \"obstacleWeight\": 9}"});
    assert_eq!(required("script.run", script), Some(json!(["label-obstacles"])));
    // A saved style keeps the weight its layer had.
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "obstacleWeight": 7})).unwrap();
    s.run("style.new", &json!({"layer": "Cities", "name": "In the way"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "obstacleWeight": 0})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-obstacles"]));
}

/// A style, layer, map or project given inline in a saved step requires it too: an older reader
/// would read the text without the weight.
#[test]
fn inline_obstacle_weights_are_required_by_name() {
    let mut weighted = world();
    weighted.run("labels.placement", &json!({"layer": "Cities", "obstacleWeight": 7})).unwrap();
    let text = serde_json::to_string(&weighted.project).unwrap();
    let plain = serde_json::to_string(&world().project).unwrap();
    // A project written without its header, whose notebook cell sets one.
    let mut noted: serde_json::Value = serde_json::from_str(&plain).unwrap();
    noted["notebooks"] = json!([{"name": "N", "cells": [{"kind": "code",
        "source": "labels.placement {\"layer\": \"Cities\", \"obstacleWeight\": 7}"}]}]);
    let noted = noted.to_string();
    for (command, text, needs) in [
        ("project.openText", &text, true),
        ("map.import", &text, true),
        ("project.openText", &plain, false),
        ("project.openText", &noted, true),
    ] {
        let mut project = world().project.clone();
        project.tasks = vec![
            serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": {"text": text}}]})).unwrap(),
        ];
        let required = serde_json::to_value(&project).unwrap().get("requires").cloned();
        assert_eq!(required, needs.then(|| json!(["label-obstacles"])), "{command} {needs}");
    }
}
