//! A point's or a polygon's label on two lines where it doesn't fit on one (#3779): `labels.placement`'s `stack`,
//! how it is saved, what requires `label-stack` and when it locks the labels again.

use super::*;

fn stacks(s: &Session, layer: &str) -> bool {
    s.map().layer_by_name(layer).unwrap().labels.default.stack
}

#[test]
fn a_point_layer_stacks_its_labels() {
    let mut s = world();
    assert!(!stacks(&s, "Cities"));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved.get("requires").is_none());
    assert!(!saved.to_string().contains("\"stack\""), "off isn't written");
    s.run("labels.placement", &json!({"layer": "Cities", "stack": true})).unwrap();
    assert!(stacks(&s, "Cities"));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!(["label-stack"]));
    let read = Session::new(Project::from_json(&saved.to_string()).unwrap());
    assert!(stacks(&read, "Cities"));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(!stacks(&s, "Cities"), "undoes");
    s.run("edit.redo", &json!({})).unwrap();
    assert!(stacks(&s, "Cities"), "redoes");
    s.run("labels.placement", &json!({"layer": "Cities", "stack": false})).unwrap();
    assert!(!stacks(&s, "Cities"));
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
    // Null: off.
    s.run("labels.placement", &json!({"layer": "Cities", "stack": true})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "stack": null})).unwrap();
    assert!(!stacks(&s, "Cities"), "null: off");
    for bad in [json!("yes"), json!(1), json!([true])] {
        let err = s.run("labels.placement", &json!({"layer": "Cities", "stack": bad})).unwrap_err();
        assert!(err.to_string().contains("stack must be true or false"), "{bad}: {err}");
    }
}

#[test]
fn point_and_polygon_labels_stack() {
    let mut s = world();
    let err = s.run("labels.placement", &json!({"layer": "Rivers", "stack": true})).unwrap_err();
    assert!(err.to_string().contains("stack is for points and polygons"), "{err}");
    assert!(!stacks(&s, "Rivers"));
    // Off is taken anywhere.
    s.run("labels.placement", &json!({"layer": "Rivers", "stack": false})).unwrap();
    s.run("labels.placement", &json!({"layer": "Countries", "stack": true})).unwrap();
    assert!(stacks(&s, "Countries"));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!(["label-stack"]));
    assert!(stacks(&Session::new(Project::from_json(&saved.to_string()).unwrap()), "Countries"));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(!stacks(&s, "Countries"), "undoes");
}

#[test]
fn stacking_a_polygon_layer_locks_the_labels_again() {
    let mut s = world();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    for on in [true, false] {
        s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 0, callout: None, lines: 0 })]);
        s.run("labels.placement", &json!({"layer": "Countries", "stack": on})).unwrap();
        assert!(s.map().label_lock.is_none(), "{on}: its places are numbered anew");
    }
}

/// Showing all labels puts each at its own place, so stacking asked for then is kept, and said.
#[test]
fn stacking_a_class_that_shows_all_labels_is_said() {
    let mut s = world();
    let said = |s: &mut Session, params: serde_json::Value| {
        let mark = s.notice_mark();
        s.run("labels.placement", &params).unwrap();
        s.notices_since(mark).iter().any(|n| n.text.contains("stacking is set, but it does nothing"))
    };
    assert!(!said(&mut s, json!({"layer": "Cities", "stack": true})));
    s.run("labels.placement", &json!({"layer": "Cities", "showAll": true})).unwrap();
    assert!(said(&mut s, json!({"layer": "Cities", "stack": true})));
    assert!(stacks(&s, "Cities"));
    assert!(said(&mut s, json!({"layer": "Cities", "stack": true, "showAll": true})));
    assert!(!said(&mut s, json!({"layer": "Cities", "stack": true, "showAll": false})));
    assert!(!said(&mut s, json!({"layer": "Cities", "stack": false, "showAll": true})));
    // Showing all asked of a class that stacks is said too.
    s.run("labels.placement", &json!({"layer": "Cities", "stack": true, "showAll": false})).unwrap();
    assert!(said(&mut s, json!({"layer": "Cities", "showAll": true})));
    assert!(!said(&mut s, json!({"layer": "Cities", "weight": 7})));
}

#[test]
fn annotations_made_from_stacked_labels_stay_on_one_line() {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "stack": true})).unwrap();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(!stacks(&s, "Cities Annotation"));
}

#[test]
fn stacking_turned_on_or_off_locks_the_labels_again() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let lock = |s: &mut Session| {
        s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 0, callout: None, lines: 0 })]);
    };
    for on in [true, false] {
        lock(&mut s);
        s.run("labels.placement", &json!({"layer": "Cities", "stack": on})).unwrap();
        assert!(s.map().label_lock.is_none(), "{on}: its places are numbered anew");
    }
    // A new position moves the stacked places too.
    s.run("labels.placement", &json!({"layer": "Cities", "stack": true})).unwrap();
    lock(&mut s);
    s.run("labels.placement", &json!({"layer": "Cities", "position": "above"})).unwrap();
    assert!(s.map().label_lock.is_none());
}

#[test]
fn a_files_stacking_that_isnt_true_or_false_reads_as_off() {
    // The fixture (`label_stack.rgis`) reads back as saved, saying nothing.
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/label_stack.rgis")).unwrap();
    assert!(fixture.maps[0].layers[0].labels.default.stack);
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["label-stack"]));
    let mut damaged = serde_json::to_value(&world().project).unwrap();
    damaged["maps"][0]["layers"][0]["labels"]["stack"] = json!("yes");
    damaged["maps"][0]["layers"][1]["labels"]["stack"] = json!(false);
    let read = Session::new(Project::from_json(&damaged.to_string()).unwrap());
    assert!(!read.map().layers[0].labels.default.stack);
    let notes: Vec<_> = read.notices.iter().filter(|n| n.text.contains("stack")).map(|n| n.text.clone()).collect();
    assert!(notes.len() == 1 && notes[0].contains("1 label stacking setting(s)"), "{notes:?}");
}

#[test]
fn saved_stacking_is_required_by_name() {
    let s = world();
    let required = |command: &str, params: serde_json::Value| {
        let mut project = s.project.clone();
        project.tasks =
            vec![serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": params}]})).unwrap()];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    assert_eq!(required("labels.placement", json!({"layer": "Cities", "stack": true})), Some(json!(["label-stack"])));
    for off in [json!(false), json!(null)] {
        assert_eq!(required("labels.placement", json!({"layer": "Cities", "stack": off})), None, "{off}");
    }
    let script = json!({"script": "labels.placement {\"layer\": \"Cities\", \"stack\": true}"});
    assert_eq!(required("script.run", script), Some(json!(["label-stack"])));
    // A saved style keeps the stacking its layer had.
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "stack": true})).unwrap();
    s.run("style.new", &json!({"layer": "Cities", "name": "Stacked"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "stack": false})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-stack"]));
}

/// On a layer with points too, a guide leaves the class trying other places but ends those inside
/// its polygons, whose numbers a lock names.
#[test]
fn a_guide_on_a_layer_with_points_and_polygons_locks_the_labels_again() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let mut s = world();
    let mut d = Dataset::new("mixed", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)].map(|(x, y)| rustgis_geom::Coord::new(x, y)).to_vec();
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text("Area".into())]);
    d.push(Some(Geometry::Point(rustgis_geom::Coord::new(2.0, 2.0))), vec![Value::Text("Spot".into())]);
    let id = s.map_mut().add_dataset(d);
    s.run("labels.placement", &json!({"layer": id, "otherPositions": true, "stack": true})).unwrap();
    s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 26, callout: None, lines: 0 })]);
    s.run("labels.placement", &json!({"layer": id, "guide": {"layer": "Rivers"}})).unwrap();
    assert!(s.map().label_lock.is_none(), "its places are numbered anew");
}
