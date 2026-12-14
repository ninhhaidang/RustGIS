//! A map frame that leaves out its map's own graticule (#3261): `"mapGraticule": false`.

use super::*;
use rustgis_map::layout::ElementKind;

/// Whether each map frame of the first layout hides its map's graticule, as saved.
fn hidden(s: &Session) -> Vec<bool> {
    let frames = s.project.layouts[0].elements.iter().filter(|e| matches!(e.kind, ElementKind::MapFrame { .. }));
    frames.map(|e| serde_json::to_value(&e.kind).unwrap()["MapFrame"]["hide_graticule"] == true).collect()
}

fn requires(project: &Project) -> bool {
    serde_json::to_value(project).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-map-graticule")))
}

#[test]
fn a_frame_is_added_without_the_maps_graticule_and_it_is_turned_on_and_off() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "blank"})).unwrap();
    s.run("layout.addFrame", &json!({})).unwrap();
    assert_eq!(hidden(&s), [false]);
    assert!(!requires(&s.project), "a frame as before keeps its bytes");
    let frame = s.run("layout.addFrame", &json!({"mapGraticule": false})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(hidden(&s), [false, true]);
    assert!(requires(&s.project));
    let mut set = |v: Value| {
        s.run("layout.update", &json!({"element": frame, "mapGraticule": v})).unwrap();
        hidden(&s)
    };
    assert_eq!(set(Value::Null), [false, true], "null leaves it as it is");
    assert_eq!(set(json!(true)), [false, false]);
    assert_eq!(set(json!(false)), [false, true]);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(hidden(&s), [false, false]);
}

#[test]
fn map_graticule_is_true_or_false_and_a_map_frames_alone() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let id = |s: &Session, frame: bool| {
        let elements = &s.project.layouts[0].elements;
        elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. }) == frame).unwrap().id
    };
    let (frame, other) = (id(&s, true), id(&s, false));
    for (call, params) in [
        ("layout.update", json!({"element": frame, "mapGraticule": "no"})),
        ("layout.update", json!({"element": other, "mapGraticule": false})),
        ("layout.addFrame", json!({"mapGraticule": 0})),
        ("layout.publication", json!({"mapGraticule": "none"})),
    ] {
        let before = serde_json::to_string(&s.project).unwrap();
        let why = s.run(call, &params).unwrap_err().to_string();
        assert!(why.contains("mapGraticule"), "{call} {params}: {why}");
        assert_eq!(serde_json::to_string(&s.project).unwrap(), before, "{call} {params}");
    }
}

/// Every frame of the sheet, the locator and the mosaic's panels too, and the frame grid stays.
#[test]
fn a_publication_leaves_it_out_of_every_frame() {
    for parts in [
        json!({}),
        json!({"locator": ["inset", "globe"]}),
        json!({"style": "mosaic", "panels": [{"extent": [-30.0, -30.0, -25.0, -26.0]}, {"extent": [-25.0, -26.0, -20.0, -22.0]}]}),
    ] {
        let mut s = world();
        let mut p = json!({"profile": "a4-landscape", "extent": [-30.0, -30.0, -20.0, -22.0], "mapGraticule": false});
        p.as_object_mut().unwrap().extend(parts.as_object().unwrap().clone());
        s.run("layout.publication", &p).unwrap();
        let frames = hidden(&s);
        assert!(frames.len() > 1 && frames.iter().all(|&h| h), "{parts}: {frames:?}");
        let grid = |e: &rustgis_map::layout::Element| matches!(&e.kind, ElementKind::MapFrame { grid: Some(_), .. });
        assert!(s.project.layouts[0].elements.iter().any(grid), "{parts}: the frame grid is its own setting");
        assert!(s.map().graticule, "the map view keeps its graticule");
    }
}

/// With no line of either under it, the legend needs no box.
#[test]
fn the_legend_needs_no_box_for_a_graticule_left_out() {
    let boxed = |map_graticule: bool| {
        let mut s = world();
        let p = json!({"profile": "a4-portrait", "extent": [-30.0, -30.0, -20.0, -22.0], "grid": "none", "mapGraticule": map_graticule});
        s.run("layout.publication", &p).unwrap()["legendBox"].as_bool().unwrap()
    };
    assert!(boxed(true));
    assert!(!boxed(false));
}

/// A saved step that gives `false` needs a reader that knows it; `true` and `null` ask for what
/// an older one draws.
#[test]
fn a_saved_step_that_leaves_it_out_requires_the_capability() {
    let needs = |id: &str, params: Value| {
        let task = json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]});
        let mut p = Project::default();
        p.tasks.push(serde_json::from_value(task).unwrap());
        self::requires(&p)
    };
    for id in ["layout.addFrame", "layout.update", "layout.publication"] {
        assert!(needs(id, json!({"mapGraticule": false})), "{id}");
        assert!(!needs(id, json!({"mapGraticule": true})), "{id}");
        assert!(!needs(id, json!({"mapGraticule": null})), "{id}");
    }
    assert!(needs("script.run", json!({"script": "layout.update {\"element\": 1, \"mapGraticule\": false}"})));
}
