//! A class's crowded labels moved apart together (#4528): its `repel` settings, how a project file
//! reads and saves them, what requires `label-repel` and when they lock the labels again.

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
