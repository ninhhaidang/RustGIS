//! A saved step that imports a layout requires what the layout its command reads uses (#3496).

use super::*;
use base64::Engine;

/// A world layout as a layout file, without and with the legend's column breaks.
fn layouts() -> (String, String) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id;
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    s.run("layout.update", &json!({"element": legend, "columnBreaks": ["Rivers"]})).unwrap();
    (plain, serde_json::to_string(&s.project.layouts[0]).unwrap())
}

fn lists(p: &Project) -> bool {
    let v = serde_json::to_value(p).unwrap();
    v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-column-breaks")))
}

#[test]
fn a_saved_import_step_requires_what_its_command_reads() {
    let (plain, broken) = layouts();
    let base64 = |t: &str| base64::engine::general_purpose::STANDARD.encode(t);
    let line = |params: &Value| json!({"script": format!("layout.import {params}")});
    let ignored_data = json!({"data": base64(&plain), "text": broken});
    // Over the 64 MiB a layout file may take: both commands refuse it.
    let too_large = format!("{broken}{}", " ".repeat(64 << 20));
    let mut wrong = Vec::new();
    for (row, (id, params, required)) in [
        ("layout.import", json!({"text": broken}), true),
        // Import Layout never reads `data`.
        ("layout.import", ignored_data.clone(), true),
        ("layout.import", json!({"data": "not base64", "text": broken}), true),
        ("layout.import", json!({"data": base64(&broken), "text": plain}), false),
        ("layout.import", json!({"data": base64(&broken)}), false),
        // Existing Template reads a named layout over any file, else `data` before `text`.
        ("report.existingTemplate", json!({"data": base64(&broken), "text": plain}), true),
        ("report.existingTemplate", json!({"data": base64(&plain), "text": broken}), false),
        ("report.existingTemplate", json!({"layout": "Layout", "text": broken}), false),
        ("script.run", line(&ignored_data), true),
        ("layout.import", json!({"text": too_large}), false),
        ("report.existingTemplate", json!({"text": too_large}), false),
    ]
    .into_iter()
    .enumerate()
    {
        let mut task = Project::default();
        task.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        let mut model = Project::default();
        model.models.push(serde_json::from_value(json!({"name": "m", "steps": [{"tool": id, "params": params}]})).unwrap());
        for (held, p) in [("task", &task), ("model", &model)] {
            if lists(p) != required {
                wrong.push(format!("row {row}: {held} step {id}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}
