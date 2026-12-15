//! A class's crowded labels moved apart together (#4528): its `repel` settings, how
//! `labels.placement` sets them, how a project file reads and saves them, what requires
//! `label-repel` and when they lock the labels again.

use super::*;
use rustgis_map::{LabelRepel, RepelDirection};

fn repel(s: &Session, layer: &str) -> Option<LabelRepel> {
    s.map().layer_by_name(layer).unwrap().labels.default.repel
}

fn set(s: &mut Session, layer: &str, repel: Option<LabelRepel>) {
    let id = s.map().layer_by_name(layer).unwrap().id;
    s.map_mut().layer_mut(id).unwrap().labels.default.repel = repel;
}

#[test]
fn a_class_that_repels_is_saved_and_requires_label_repel() {
    let mut s = world();
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved.get("requires").is_none());
    assert!(!saved.to_string().contains("\"repel\""), "off isn't written");
    let r = LabelRepel { box_padding: 3.0, direction: RepelDirection::Y, max_overlaps: None, ..LabelRepel::default() };
    set(&mut s, "Cities", Some(r));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!(["label-repel"]));
    let written = &saved["maps"][0]["layers"].as_array().unwrap().iter().find(|l| l["name"] == "Cities").unwrap()["labels"]["repel"];
    assert_eq!(
        *written,
        json!({"boxPadding": 3.0, "pointPadding": 1.0, "direction": "y", "maxOverlaps": null, "minSegment": 4.0, "maxIterations": 2000})
    );
    let read = Session::new(Project::from_json(&saved.to_string()).unwrap());
    assert_eq!(repel(&read, "Cities"), Some(r), "read back as saved");
    assert!(read.notices.iter().all(|n| !n.text.contains("repel")), "clean settings: no notice");
    // Kept in a saved style too.
    s.run("style.new", &json!({"layer": "Cities", "name": "Apart"})).unwrap();
    set(&mut s, "Cities", None);
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-repel"]), "kept in the saved style");
}

#[test]
fn a_files_repel_that_doesnt_read_is_off_or_left_at_its_defaults() {
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/label_repel.rgis")).unwrap();
    let kept = fixture.maps[0].layers[0].labels.default.repel;
    assert_eq!(kept, Some(LabelRepel { box_padding: 3.0, direction: RepelDirection::Y, max_overlaps: None, ..LabelRepel::default() }));
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty(), "clean settings: no notice");
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["label-repel"]));
    let mut damaged = serde_json::to_value(&world().project).unwrap();
    damaged["maps"][0]["layers"][0]["labels"]["repel"] = json!("on");
    damaged["maps"][0]["layers"][1]["labels"]["repel"] =
        json!({"boxPadding": "wide", "pointPadding": 99, "direction": 3, "minSegment": -5, "maxIterations": 0.5, "force": 2});
    damaged["maps"][0]["layers"][2]["labels"]["repel"] = json!({"boxPadding": 4, "maxOverlaps": null});
    let read = Session::new(Project::from_json(&damaged.to_string()).unwrap());
    assert_eq!(read.map().layers[0].labels.default.repel, None, "not settings: off");
    assert_eq!(read.map().layers[1].labels.default.repel, Some(LabelRepel::default()), "each that doesn't read at its default");
    let clean = LabelRepel { box_padding: 4.0, max_overlaps: None, ..LabelRepel::default() };
    assert_eq!(read.map().layers[2].labels.default.repel, Some(clean));
    let notes: Vec<_> = read.notices.iter().filter(|n| n.text.contains("repel")).map(|n| n.text.clone()).collect();
    let coded =
        read.notices.iter().filter(|n| n.text.contains("repel")).all(|n| n.loss == Some(rustgis_data::loss::LossCode::ChangedRepaired));
    assert!(coded, "said with its loss code");
    assert!(
        notes.len() == 1
            && notes[0].contains(": 7 label repel setting(s) that didn't read turned off or left at their defaults while opening "),
        "{notes:?}"
    );
}

#[test]
fn each_repel_setting_reads_within_its_range() {
    let mut r = LabelRepel::default();
    for (key, bad, says) in [
        ("boxPadding", json!(60), "repel boxPadding must be a number from 0 to 50"),
        ("pointPadding", json!(-1), "repel pointPadding must be a number from 0 to 50"),
        ("direction", json!("z"), "repel direction must be \"both\", \"x\" or \"y\""),
        ("maxOverlaps", json!(2.5), "repel maxOverlaps must be a whole number from 0 to 1000"),
        ("minSegment", json!("far"), "repel minSegment must be a number from 0 to 500"),
        ("maxIterations", json!(0), "repel maxIterations must be a whole number from 1 to 10000"),
        ("force", json!(2), "repel has no \"force\""),
    ] {
        assert!(r.set(key, &bad).unwrap_err().starts_with(says), "{key}");
        assert_eq!(r, LabelRepel::default(), "{key}: nothing set");
    }
    for (key, good) in [
        ("boxPadding", json!(50)),
        ("pointPadding", json!(0)),
        ("direction", json!("x")),
        ("maxOverlaps", json!(null)),
        ("minSegment", json!(500)),
        ("maxIterations", json!(10_000)),
    ] {
        r.set(key, &good).unwrap();
    }
    let ends = LabelRepel {
        box_padding: 50.0,
        point_padding: 0.0,
        direction: RepelDirection::X,
        max_overlaps: None,
        min_segment: 500.0,
        max_iterations: 10_000,
    };
    assert_eq!(r, ends);
}

#[test]
fn repelling_locks_the_labels_again() {
    let s = world();
    let layer = s.map().layer_by_name("Cities").unwrap();
    let mut b = layer.labels.clone();
    assert!(crate::cmd::labels::lock_holds(layer, &b));
    b.default.repel = Some(LabelRepel::default());
    assert!(!crate::cmd::labels::lock_holds(layer, &b), "the labels go elsewhere");
}

#[test]
fn annotations_made_from_repelled_labels_dont_repel() {
    let mut s = world();
    set(&mut s, "Cities", Some(LabelRepel::default()));
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(repel(&s, "Cities Annotation"), None);
}

#[test]
fn the_command_turns_repel_on_and_off() {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "repel": true})).unwrap();
    assert_eq!(repel(&s, "Cities"), Some(LabelRepel::default()), "on: the defaults");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(repel(&s, "Cities"), None, "undoes");
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(repel(&s, "Cities"), Some(LabelRepel::default()), "redoes");
    for off in [json!(false), json!(null)] {
        s.run("labels.placement", &json!({"layer": "Cities", "repel": true})).unwrap();
        s.run("labels.placement", &json!({"layer": "Cities", "repel": off})).unwrap();
        assert_eq!(repel(&s, "Cities"), None, "{off}: off");
    }
    s.run("labels.placement", &json!({"layer": "Cities", "repel": {}})).unwrap();
    assert_eq!(repel(&s, "Cities"), Some(LabelRepel::default()), "no settings: on, as true");
}

#[test]
fn the_command_sets_repel_settings_over_the_ones_before() {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "repel": {"boxPadding": 4, "direction": "y", "maxOverlaps": null}})).unwrap();
    let first = LabelRepel { box_padding: 4.0, direction: RepelDirection::Y, max_overlaps: None, ..LabelRepel::default() };
    assert_eq!(repel(&s, "Cities"), Some(first), "the rest as by default");
    s.run("labels.placement", &json!({"layer": "Cities", "repel": {"minSegment": 10, "maxIterations": 500}})).unwrap();
    let second = LabelRepel { min_segment: 10.0, max_iterations: 500, ..first };
    assert_eq!(repel(&s, "Cities"), Some(second));
    s.run("labels.placement", &json!({"layer": "Cities", "repel": true})).unwrap();
    assert_eq!(repel(&s, "Cities"), Some(second), "true keeps them");
    s.run("labels.placement", &json!({"layer": "Cities", "repel": {}})).unwrap();
    assert_eq!(repel(&s, "Cities"), Some(second), "and so does an object with none");
    s.run("labels.placement", &json!({"layer": "Cities", "repel": {"boxPadding": "6"}})).unwrap();
    assert_eq!(repel(&s, "Cities"), Some(LabelRepel { box_padding: 6.0, ..second }), "a number given as text");
}

#[test]
fn the_command_sets_repel_on_the_class_named() {
    let mut s = world();
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big", "where": "pop_max > 5000000"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "class": "Big", "repel": {"direction": "y"}})).unwrap();
    assert_eq!(repel(&s, "Cities"), None, "the Default class as it was");
    let labels = &s.map().layer_by_name("Cities").unwrap().labels;
    let named = labels.classes.iter().find(|c| c.name == "Big").unwrap();
    assert_eq!(named.repel, Some(LabelRepel { direction: RepelDirection::Y, ..LabelRepel::default() }));
}

#[test]
fn the_command_refuses_bad_repel_settings_and_sets_nothing() {
    let mut s = world();
    for (bad, says) in [
        (json!("yes"), "repel must be true or false"),
        (json!({"boxPadding": 2, "minSegment": "far"}), "repel minSegment must be a number from 0 to 500"),
        (json!({"boxPadding": "60"}), "repel boxPadding must be a number from 0 to 50"),
        (json!({"force": 2}), "repel has no \"force\""),
    ] {
        let before = s.map().layer_by_name("Cities").unwrap().labels.clone();
        let call = json!({"layer": "Cities", "position": "above", "weight": 9, "obstacleWeight": 7, "repel": bad});
        let err = s.run("labels.placement", &call).unwrap_err();
        assert!(err.to_string().contains(says), "{bad}: {err}");
        assert_eq!(s.map().layer_by_name("Cities").unwrap().labels, before, "{bad}: nothing set");
    }
    let err = s.run("labels.placement", &json!({"layer": "Rivers", "repel": true})).unwrap_err();
    assert!(err.to_string().contains("repel is for points and polygons"), "{err}");
    assert_eq!(repel(&s, "Rivers"), None);
    s.run("labels.placement", &json!({"layer": "Rivers", "repel": false})).unwrap();
    s.run("labels.placement", &json!({"layer": "Countries", "repel": {"direction": "x"}})).unwrap();
    assert_eq!(repel(&s, "Countries").map(|r| r.direction), Some(RepelDirection::X), "polygons too");
}

#[test]
fn the_command_says_where_repel_does_nothing() {
    let says = |params: &[serde_json::Value]| {
        let mut s = world();
        for p in params {
            s.notices.clear();
            s.run("labels.placement", p).unwrap();
        }
        let says = "Cities: repel kept, but it does nothing while the class shows all labels or removes duplicates";
        s.notices.iter().filter(|n| n.text == says).count()
    };
    let on = json!({"layer": "Cities", "repel": true});
    assert_eq!(says(std::slice::from_ref(&on)), 0);
    assert_eq!(says(&[json!({"layer": "Cities", "repel": true, "showAll": true})]), 1, "together");
    for other in [json!({"layer": "Cities", "showAll": true}), json!({"layer": "Cities", "removeDuplicates": 20})] {
        assert_eq!(says(&[on.clone(), other.clone()]), 1, "{other}: after repel");
        assert_eq!(says(&[other.clone(), on.clone()]), 1, "{other}: before repel");
        assert_eq!(says(&[on.clone(), other.clone(), json!({"layer": "Cities", "weight": 6})]), 0, "{other}: another key");
        assert_eq!(says(&[on.clone(), other.clone(), json!({"layer": "Cities", "repel": false})]), 0, "{other}: off");
    }
}

#[test]
fn a_saved_step_that_repels_requires_label_repel() {
    let s = world();
    let required = |command: &str, params: serde_json::Value| {
        let mut project = s.project.clone();
        project.tasks =
            vec![serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": params}]})).unwrap()];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    let needs = Some(json!(["label-repel"]));
    assert_eq!(required("labels.placement", json!({"layer": "Cities", "repel": true})), needs);
    assert_eq!(required("labels.placement", json!({"layer": "Cities", "repel": {}})), needs);
    assert_eq!(required("labels.placement", json!({"layer": "Cities", "repel": false})), None);
    assert_eq!(required("labels.placement", json!({"layer": "Cities", "repel": null})), None);
    let script = json!({"script": "labels.placement {\"layer\": \"Cities\", \"repel\": true}"});
    assert_eq!(required("script.run", script), needs);
}

#[test]
fn the_command_locks_the_labels_again() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    for repel in [json!(true), json!({"direction": "x"}), json!(false)] {
        s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 0, callout: None })]);
        s.run("labels.placement", &json!({"layer": "Cities", "repel": repel})).unwrap();
        assert!(s.map().label_lock.is_none(), "{repel}: the labels go elsewhere");
    }
}
