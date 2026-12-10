//! A layout grid's own step across (#4019).

use super::*;

fn requires(project: &Value) -> bool {
    project["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-grid-step-y")))
}

/// Whether the project, as saved, requires the capability.
fn saved_requires(s: &Session) -> bool {
    requires(&serde_json::to_value(&s.project).unwrap())
}

#[test]
fn a_grid_with_a_step_across_requires_its_capability_and_one_without_doesnt() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "grid", "step": 10})).unwrap()["element"].as_u64().unwrap();
    assert!(!saved_requires(&s));
    s.run("layout.update", &json!({"element": id, "grid": {"stepY": 5}})).unwrap();
    assert!(saved_requires(&s));
    // Given back the first step's, the grid is as an older reader draws it.
    s.run("layout.update", &json!({"element": id, "grid": {"stepY": 0}})).unwrap();
    assert!(!saved_requires(&s));
}

#[test]
fn a_saved_command_that_gives_a_step_across_requires_it() {
    for (command, params, required) in [
        ("layout.addElement", json!({"kind": "grid", "stepY": 5}), true),
        ("layout.addElement", json!({"kind": "grid", "stepY": null}), false),
        // Replayed by an older reader, the key is refused before "off" is read.
        ("layout.addElement", json!({"kind": "grid", "stepY": 5, "off": true}), true),
        ("layout.addElement", json!({"kind": "grid", "step": 5}), false),
        ("layout.update", json!({"element": 1, "grid": {"stepY": 0}}), true),
        ("layout.update", json!({"element": 1, "grid": {"step": 5}}), false),
        ("layout.publication", json!({"title": "T", "grid": {"stepY": 2}}), true),
        ("layout.publication", json!({"title": "T", "grid": "none"}), false),
        ("script.run", json!({"script": "layout.addElement {\"kind\": \"grid\", \"stepY\": 5}"}), true),
    ] {
        let mut document = serde_json::to_value(Project::default()).unwrap();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Grid", "command": command, "params": params}]}]);
        let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(requires(&saved), required, "{command} {params}");
    }
}

/// A sheet's reference text names both steps when the grid has one across of its own.
#[test]
fn a_publication_says_both_steps() {
    let say = |grid: Value| {
        let mut s = world();
        s.run("layout.publication", &json!({"profile": "thesis-half", "extent": [-46.8, -11.6, -38.5, -2.2], "grid": grid})).unwrap();
        serde_json::to_string(s.project.layouts.last().unwrap()).unwrap()
    };
    assert!(say(json!({"step": 1, "stepY": 0.5})).contains("Graticule: 1° × 30′"));
    let one = say(json!({"step": 1}));
    assert!(one.contains("Graticule: 1°") && !one.contains("1° ×"));
}

/// A saved import carrying a grid with a step across requires the capability by the key it names,
/// or by an escaped spelling of it, and one without needs none.
#[test]
fn a_saved_import_of_a_grid_with_a_step_across_requires_it() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "grid", "step": 10, "stepY": 5})).unwrap();
    let with = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(with.contains("\"step_y\""), "{with}");
    let without = with.replace(",\"step_y\":5.0", "");
    assert_ne!(with, without);
    let escaped = with.replace("\"step_y\"", "\"step_\\u0079\"");
    for (command, text, required) in [
        ("layout.import", &with, true),
        ("layout.import", &without, false),
        ("layout.import", &escaped, true),
        ("report.existingTemplate", &with, true),
        ("report.existingTemplate", &without, false),
    ] {
        let mut document = serde_json::to_value(Project::default()).unwrap();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Grid", "command": command, "params": {"text": text}}]}]);
        let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(requires(&saved), required, "{command}: {text}");
    }
}

#[test]
fn a_negative_step_across_is_refused() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let err = s.run("layout.addElement", &json!({"kind": "grid", "step": 10, "stepY": -5})).unwrap_err();
    assert!(err.contains("0 or more"), "{err}");
}
