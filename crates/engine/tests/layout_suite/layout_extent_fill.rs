//! An extent indicator's fill (#4019).

use super::*;

fn requires(project: &Value) -> bool {
    project["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-extent-fill")))
}

fn saved_requires(s: &Session) -> bool {
    requires(&serde_json::to_value(&s.project).unwrap())
}

/// A session with a map layout, its frame, and a second frame to outline.
fn two_frames() -> (Session, u32, u32) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let other =
        s.run("layout.addFrame", &json!({"shape": "rectangle", "x": 10, "y": 10, "w": 40, "h": 30})).unwrap()["element"].as_u64().unwrap();
    (s, frame, other as u32)
}

fn fills(s: &Session, frame: u32) -> Vec<Option<rustgis_map::Rgba>> {
    s.project.layouts[0].element(frame).unwrap().kind.extent_indicators().iter().map(|i| i.fill).collect()
}

#[test]
fn an_indicator_takes_a_fill_when_added_and_keeps_it_when_restyled() {
    let (mut s, frame, other) = two_frames();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other})).unwrap();
    assert_eq!(fills(&s, frame), [None]);
    assert!(!saved_requires(&s));
    s.run("layout.update", &json!({"element": frame, "extentIndicator": {"fill": "#FF000040"}})).unwrap();
    assert_eq!(fills(&s, frame), [Some(rustgis_map::Rgba::new(255, 0, 0, 0x40))]);
    assert!(saved_requires(&s));
    // A restyle that names no fill keeps it; `null` takes it away.
    s.run("layout.update", &json!({"element": frame, "extentIndicator": {"width": 3}})).unwrap();
    assert_eq!(fills(&s, frame).len(), 1);
    assert!(fills(&s, frame)[0].is_some());
    s.run("layout.update", &json!({"element": frame, "extentIndicator": {"fill": null}})).unwrap();
    assert_eq!(fills(&s, frame), [None]);
    assert!(!saved_requires(&s));
}

#[test]
fn an_indicator_added_with_a_fill_has_it() {
    let (mut s, frame, other) = two_frames();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other, "fill": "#00FF00"})).unwrap();
    assert_eq!(fills(&s, frame), [Some(rustgis_map::Rgba::rgb(0, 255, 0))]);
}

#[test]
fn a_fill_that_is_not_a_colour_is_refused_and_changes_nothing() {
    let (mut s, frame, other) = two_frames();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other, "fill": "#00FF00"})).unwrap();
    let before = s.project.layouts[0].clone();
    for bad in [json!("green"), json!(5), json!(true)] {
        let err = s.run("layout.update", &json!({"element": frame, "extentIndicator": {"fill": bad}})).unwrap_err();
        assert!(err.contains("fill must be #RRGGBB or #RRGGBBAA"), "{err}");
        let err = s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other, "fill": bad})).unwrap_err();
        assert!(err.contains("fill must be #RRGGBB or #RRGGBBAA"), "{err}");
    }
    assert_eq!(s.project.layouts[0], before);
}

/// Each indicator has a fill of its own: the first one's, and the later ones'.
#[test]
fn each_indicator_keeps_its_own_fill() {
    let (mut s, frame, other) = two_frames();
    let third =
        s.run("layout.addFrame", &json!({"shape": "rectangle", "x": 60, "y": 10, "w": 40, "h": 30})).unwrap()["element"].as_u64().unwrap();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other, "fill": "#FF0000"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": third, "fill": "#0000FF"})).unwrap();
    let list = fills(&s, frame);
    assert_eq!(list, [Some(rustgis_map::Rgba::rgb(255, 0, 0)), Some(rustgis_map::Rgba::rgb(0, 0, 255))]);
    // Taking the first one away leaves the second one's fill with it.
    s.run("layout.update", &json!({"element": frame, "extentIndicator": {"of": other, "remove": true}})).unwrap();
    assert_eq!(fills(&s, frame), [Some(rustgis_map::Rgba::rgb(0, 0, 255))]);
}

/// Nothing changes in a saved layout without a fill: its bytes are what they were.
#[test]
fn a_layout_without_a_fill_saves_no_fill_key() {
    let (mut s, frame, other) = two_frames();
    let third =
        s.run("layout.addFrame", &json!({"shape": "rectangle", "x": 60, "y": 10, "w": 40, "h": 30})).unwrap()["element"].as_u64().unwrap();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other})).unwrap();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": third})).unwrap();
    let kind = serde_json::to_string(&s.project.layouts[0].element(frame).unwrap().kind).unwrap();
    assert!(kind.contains("more_extents") && !kind.contains("extent_fill") && !kind.contains("\"fill\""), "{kind}");
}

#[test]
fn a_saved_command_that_fills_an_indicator_requires_the_capability() {
    for (command, params, required) in [
        ("layout.addElement", json!({"kind": "extentIndicator", "frame": 1, "of": 2, "fill": "#FF0000"}), true),
        ("layout.addElement", json!({"kind": "extentIndicator", "frame": 1, "of": 2, "fill": null}), false),
        ("layout.addElement", json!({"kind": "extentIndicator", "frame": 1, "of": 2}), false),
        ("layout.addElement", json!({"kind": "rectangle", "fill": "#FF0000"}), false),
        // A spelling the command refuses.
        ("layout.addElement", json!({"kind": "ExtentIndicator", "frame": 1, "of": 2, "fill": "#FF0000"}), false),
        ("layout.update", json!({"element": 1, "extentIndicator": {"fill": "#FF0000"}}), true),
        ("layout.update", json!({"element": 1, "extentIndicator": {"fill": null}}), false),
        ("layout.update", json!({"element": 1, "extentIndicator": {"width": 2}}), false),
        ("script.run", json!({"script": "layout.update {\"element\": 1, \"extentIndicator\": {\"fill\": \"#FF0000\"}}"}), true),
    ] {
        let mut document = serde_json::to_value(Project::default()).unwrap();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Fill", "command": command, "params": params}]}]);
        let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(requires(&saved), required, "{command} {params}");
    }
}

/// A saved import carrying a filled indicator requires it, one without a fill doesn't.
#[test]
fn a_saved_import_of_a_filled_indicator_requires_the_capability() {
    // The first one filled, and the same layout with its fill taken away.
    let (mut s, frame, other) = two_frames();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other, "fill": "#FF0000"})).unwrap();
    let with = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(with.contains("\"extent_fill\""), "{with}");
    s.run("layout.update", &json!({"element": frame, "extentIndicator": {"fill": null}})).unwrap();
    let without = serde_json::to_string(&s.project.layouts[0]).unwrap();
    // Only the second one filled: its fill is in the list of the later ones.
    let (mut s, frame, other) = two_frames();
    let third = s.run("layout.addFrame", &json!({"shape": "rectangle", "x": 60, "y": 10, "w": 40, "h": 30})).unwrap()["element"].clone();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other})).unwrap();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": third, "fill": "#0000FF"})).unwrap();
    let later = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(!later.contains("\"extent_fill\""), "{later}");
    for (command, text, required) in [
        ("layout.import", &later, true),
        ("layout.import", &with, true),
        ("layout.import", &without, false),
        ("report.existingTemplate", &with, true),
        ("report.existingTemplate", &without, false),
    ] {
        let mut document = serde_json::to_value(Project::default()).unwrap();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Fill", "command": command, "params": {"text": text}}]}]);
        let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(requires(&saved), required, "{command}: {text}");
    }
}

/// A fill goes with its indicator, and the capability with it.
#[test]
fn a_removed_indicators_fill_requires_nothing() {
    let (mut s, frame, other) = two_frames();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other, "fill": "#FF0000"})).unwrap();
    s.run("layout.update", &json!({"element": frame, "extentIndicator": false})).unwrap();
    assert!(!saved_requires(&s));
    // Nothing of it is saved, as the project no longer asks a reader to know the key, and the
    // next one starts without it.
    let kind = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(!kind.contains("extent_fill"), "{kind}");
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other})).unwrap();
    assert_eq!(fills(&s, frame), [None]);
}

/// A file can hold a first fill with no frame outlined. It is saved again as it was read, so the
/// project asks a reader to know the key.
#[test]
fn a_stored_fill_with_no_indicator_requires_the_capability() {
    let (mut s, frame, _) = two_frames();
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let element = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(frame)).unwrap();
    element["kind"]["MapFrame"]["extent_fill"] = json!([255, 0, 0, 255]);
    s.project.layouts[0] = serde_json::from_value(layout).unwrap();
    assert!(saved_requires(&s));
}
