//! A point's or a polygon's label that fits nowhere tries smaller sizes (#3898): `labels.placement`'s `minSize`,
//! how it is saved, what requires `label-shrink` and when it locks the labels again.

use super::*;

fn least(s: &Session, layer: &str) -> Option<f32> {
    s.map().layer_by_name(layer).unwrap().labels.default.min_size
}

/// Whether the layer's labels are saved with a minimum size.
fn saved(s: &Session, layer: &str) -> bool {
    serde_json::to_string(&s.map().layer_by_name(layer).unwrap().labels).unwrap().contains("min_size")
}

#[test]
fn a_point_layer_takes_a_minimum_size() {
    let mut s = world();
    assert_eq!(least(&s, "Cities"), None);
    assert!(!saved(&s, "Cities"), "off isn't written");
    s.run("labels.placement", &json!({"layer": "Cities", "minSize": 6})).unwrap();
    assert_eq!(least(&s, "Cities"), Some(6.0));
    assert!(saved(&s, "Cities"));
    let project = serde_json::to_value(&s.project).unwrap();
    assert_eq!(project["requires"], json!(["label-shrink"]));
    let read = Session::new(Project::from_json(&project.to_string()).unwrap());
    assert_eq!(least(&read, "Cities"), Some(6.0));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(least(&s, "Cities"), None, "undoes");
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(least(&s, "Cities"), Some(6.0), "redoes");
    s.run("labels.placement", &json!({"layer": "Cities", "minSize": null})).unwrap();
    assert_eq!(least(&s, "Cities"), None, "null: off");
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
    assert!(!saved(&s, "Cities"), "off again isn't written");
    for bad in [json!(3), json!(73), json!("x"), json!(true), json!(false), json!([6])] {
        let err = s.run("labels.placement", &json!({"layer": "Cities", "minSize": bad})).unwrap_err();
        assert!(err.to_string().contains("minSize must be a number of points from 4 to 72"), "{bad}: {err}");
        assert_eq!(least(&s, "Cities"), None);
    }
}

#[test]
fn point_and_polygon_labels_take_a_minimum_size() {
    let mut s = world();
    let err = s.run("labels.placement", &json!({"layer": "Rivers", "minSize": 6})).unwrap_err();
    assert!(err.to_string().contains("minSize is for points and polygons"), "{err}");
    assert_eq!(least(&s, "Rivers"), None);
    // Off is taken anywhere.
    s.run("labels.placement", &json!({"layer": "Rivers", "minSize": null})).unwrap();
    s.run("labels.placement", &json!({"layer": "Countries", "minSize": 6})).unwrap();
    assert_eq!(least(&s, "Countries"), Some(6.0));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!(["label-shrink"]));
    assert_eq!(least(&Session::new(Project::from_json(&saved.to_string()).unwrap()), "Countries"), Some(6.0));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(least(&s, "Countries"), None, "undoes");
}

#[test]
fn a_minimum_size_on_a_polygon_layer_locks_the_labels_again() {
    let mut s = world();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    for least in [json!(6), json!(8), json!(null)] {
        s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 0, callout: None, lines: 0 })]);
        s.run("labels.placement", &json!({"layer": "Countries", "minSize": least})).unwrap();
        assert!(s.map().label_lock.is_none(), "{least}: its places are numbered anew");
    }
}

#[test]
fn a_minimum_size_changed_locks_the_labels_again() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    for least in [json!(6), json!(8), json!(null)] {
        s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 0, callout: None, lines: 0 })]);
        s.run("labels.placement", &json!({"layer": "Cities", "minSize": least})).unwrap();
        assert!(s.map().label_lock.is_none(), "{least}: its places are numbered anew");
    }
    // The same again keeps it.
    s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 0, callout: None, lines: 0 })]);
    s.run("labels.placement", &json!({"layer": "Cities", "minSize": null})).unwrap();
    assert!(s.map().label_lock.is_some());
}

#[test]
fn a_minimum_size_on_a_class_that_shows_all_labels_is_said() {
    let mut s = world();
    let said = |s: &mut Session, params: serde_json::Value| {
        let mark = s.notice_mark();
        s.run("labels.placement", &params).unwrap();
        s.notices_since(mark).iter().any(|n| n.text.contains("minSize kept, but it does nothing"))
    };
    assert!(!said(&mut s, json!({"layer": "Cities", "minSize": 6})));
    assert!(said(&mut s, json!({"layer": "Cities", "showAll": true})));
    assert!(said(&mut s, json!({"layer": "Cities", "minSize": 7})));
    assert!(!said(&mut s, json!({"layer": "Cities", "minSize": null})));
    assert!(!said(&mut s, json!({"layer": "Cities", "weight": 7})));
}

#[test]
fn annotations_made_from_shrunk_labels_have_no_minimum() {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "minSize": 6})).unwrap();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(least(&s, "Cities Annotation"), None);
}

#[test]
fn a_files_minimum_size_that_isnt_one_reads_as_off_or_held_to_range() {
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/label_shrink.rgis")).unwrap();
    assert_eq!(fixture.maps[0].layers[0].labels.default.min_size, Some(6.0));
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["label-shrink"]));
    let mut damaged = serde_json::to_value(&world().project).unwrap();
    damaged["maps"][0]["layers"][0]["labels"]["min_size"] = json!("x");
    damaged["maps"][0]["layers"][1]["labels"]["min_size"] = json!(500);
    damaged["maps"][0]["layers"][2]["labels"]["min_size"] = json!(null);
    let read = Session::new(Project::from_json(&damaged.to_string()).unwrap());
    assert_eq!(read.map().layers[0].labels.default.min_size, None);
    assert_eq!(read.map().layers[1].labels.default.min_size, Some(72.0));
    let notes: Vec<_> = read.notices.iter().filter(|n| n.text.contains("minimum size")).map(|n| n.text.clone()).collect();
    assert!(notes.len() == 1 && notes[0].contains("2 label minimum size(s)"), "{notes:?}");
}

#[test]
fn a_saved_minimum_size_is_required_by_name() {
    let s = world();
    let required = |command: &str, params: serde_json::Value| {
        let mut project = s.project.clone();
        project.tasks =
            vec![serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": params}]})).unwrap()];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    assert_eq!(required("labels.placement", json!({"layer": "Cities", "minSize": 6})), Some(json!(["label-shrink"])));
    assert_eq!(required("labels.placement", json!({"layer": "Cities", "minSize": null})), None);
    let script = json!({"script": "labels.placement {\"layer\": \"Cities\", \"minSize\": 6}"});
    assert_eq!(required("script.run", script), Some(json!(["label-shrink"])));
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "minSize": 6})).unwrap();
    s.run("style.new", &json!({"layer": "Cities", "name": "Small"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "minSize": null})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-shrink"]));
}
