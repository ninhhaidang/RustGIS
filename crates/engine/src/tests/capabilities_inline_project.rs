//! A saved step that opens a project, a model, a task or a notebook from its text requires
//! what that document requires (#3462, #3476).

use super::*;
use crate::project::{ModelStep, TaskStep, model_capabilities, task_capabilities};
use base64::Engine;

/// Every project fixture with a `requires` header: its text without the header, and the
/// capabilities the header names.
pub(super) fn fixtures() -> Vec<(String, String, Vec<String>)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/fixtures");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".rgis") {
            continue;
        }
        let mut project: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let requires: Vec<String> = project
            .as_object_mut()
            .and_then(|o| o.remove("requires"))
            .map(|r| serde_json::from_value(r).unwrap_or_else(|e| panic!("{name}: {e}")))
            .unwrap_or_default();
        if !requires.is_empty() {
            found.push((name, project.to_string(), requires));
        }
    }
    // Most fixtures carry a header; none found means the folder wasn't read.
    assert!(!found.is_empty(), "the fixtures were not found");
    found
}

pub(super) const PLACES: [&str; 4] = ["a model step", "a task", "a script", "a project's task"];

/// The four places a saved step is read: a recorded model step, a task's step, a line of a script
/// and a project holding the task. Each answers what the step requires.
pub(super) fn needs(id: &str, params: Value) -> [Vec<String>; 4] {
    let own = |v: Vec<&'static str>| v.into_iter().map(String::from).collect::<Vec<_>>();
    let line = format!("{id} {params}");
    let step =
        |command: &str, params: Value| TaskStep { title: "Open".into(), instructions: String::new(), command: command.into(), params };
    let mut in_a_task = Project::default();
    in_a_task.tasks = vec![crate::project::Task { name: "Open".into(), description: String::new(), steps: vec![step(id, params.clone())] }];
    [
        own(model_capabilities(&[ModelStep { tool: id.into(), params: params.clone() }], None)),
        own(task_capabilities(&[step(id, params)])),
        own(model_capabilities(&[ModelStep { tool: "script.run".into(), params: json!({"script": line}) }], None)),
        own(in_a_task.required_capabilities()),
    ]
}

/// Opening a project from its text asks for exactly the capabilities the project asks for: the layout
/// ones, and the rest, whichever fixture it is.
#[test]
fn opening_a_project_from_its_text_requires_what_it_requires() {
    for (name, text, requires) in fixtures() {
        // A template is given by its `text` or by its base64 `data`; opening reads `text` only.
        let data = base64::engine::general_purpose::STANDARD.encode(&text);
        for (id, params) in [
            ("project.openText", json!({"text": text})),
            ("project.fromTemplate", json!({"text": text})),
            ("project.fromTemplate", json!({"data": data})),
        ] {
            for (place, mut found) in PLACES.iter().zip(needs(id, params.clone())) {
                found.sort();
                found.dedup();
                let mut wanted = requires.clone();
                wanted.sort();
                wanted.dedup();
                assert_eq!(found, wanted, "{id} {params:.60} of {name} in {place}");
            }
        }
    }
}

/// #3462: several extent indicators in a frame, without a header on the opened project.
#[test]
fn an_opened_project_with_several_extent_indicators_requires_them() {
    let (_, text, _) = fixtures().into_iter().find(|(n, _, _)| n == "layout_extent_indicators.rgis").unwrap();
    assert!(text.contains("more_extents"));
    for found in needs("project.openText", json!({"text": text})) {
        assert!(found.contains(&"layout-extent-indicators".to_string()), "{found:?}");
    }
}

/// A project with nothing new in it, and text that is no project, ask for nothing.
#[test]
fn a_project_with_nothing_new_requires_nothing() {
    let plain = Project::default().saved_text(None).unwrap().0;
    for text in [plain.as_str(), "not a project", "{\"maps\": 1}", ""] {
        for id in ["project.openText", "project.fromTemplate"] {
            for found in needs(id, json!({"text": text})) {
                assert!(found.is_empty(), "{id} of {text:?}: {found:?}");
            }
        }
    }
}

/// Percent slope, which `slope-percent` is required for.
fn percent_slope() -> Value {
    json!({"function": "slope", "units": "percent"})
}

/// A model file holding a graph with one tool node.
fn model_file(params: Value) -> String {
    json!({"$schema": crate::model::SCHEMA, "version": "1.0.0", "name": "Slope",
        "graph": {"nodes": [{"id": "n1", "kind": "tool", "tool": "raster.function", "params": params}], "edges": []}})
    .to_string()
}

/// A web tool holding its steps.
fn web_tool_file(params: Value) -> String {
    json!({"format": "RustGIS web tool", "version": 1, "name": "Slope", "steps": [{"tool": "raster.function", "params": params}]})
        .to_string()
}

/// A command line that adds a colorbar with a text size, which `layout-colorbar-labels` is
/// required for.
fn colorbar_line() -> String {
    format!("layout.addElement {}", json!({"kind": "colorbar", "textSize": 12}))
}

fn notebook_file(kind: &str, source: &str) -> String {
    json!({"name": "N", "cells": [{"kind": kind, "source": source}]}).to_string()
}

fn jupyter_file(language: &str, source: &str) -> String {
    json!({"nbformat": 4, "nbformat_minor": 5, "metadata": {"kernelspec": {"name": language, "language": language}},
        "cells": [{"cell_type": "code", "source": source}]})
    .to_string()
}

pub(super) fn encoded(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

pub(super) fn assert_all_need(id: &str, params: Value, capability: &str) {
    for (place, found) in PLACES.iter().zip(needs(id, params.clone())) {
        assert!(found.iter().any(|f| f == capability), "{id} {params:.80} in {place}: {found:?}");
    }
}

pub(super) fn assert_none_needs(id: &str, params: Value) {
    for (place, found) in PLACES.iter().zip(needs(id, params.clone())) {
        assert!(found.is_empty(), "{id} {params:.80} in {place}: {found:?}");
    }
}

/// #3476: importing a model or a web tool from its text requires what its steps require.
#[test]
fn a_saved_model_import_requires_what_its_model_requires() {
    for text in [model_file(percent_slope()), web_tool_file(percent_slope())] {
        assert_all_need("model.import", json!({"text": text}), "slope-percent");
        assert_all_need("model.import", json!({"data": encoded(&text)}), "slope-percent");
        // `data` is read before `text`, as the command reads them.
        assert_all_need("model.import", json!({"data": encoded(&text), "text": "other"}), "slope-percent");
    }
    assert_none_needs("model.import", json!({"text": model_file(json!({"function": "slope"}))}));
}

/// A text `model.import` refuses, and a `path`, whose file has its own header, require nothing.
#[test]
fn a_model_import_that_imports_nothing_requires_nothing() {
    let mut newer: Value = serde_json::from_str(&model_file(percent_slope())).unwrap();
    newer["version"] = json!("9.0.0");
    let mut extra: Value = serde_json::from_str(&web_tool_file(percent_slope())).unwrap();
    extra["surprise"] = json!(true);
    for params in [
        json!({"text": "not a model"}),
        json!({"text": newer.to_string()}),
        json!({"text": extra.to_string()}),
        json!({"path": "slope.model.json"}),
    ] {
        assert_none_needs("model.import", params);
    }
}

/// #3476: opening a notebook from its text requires what its command cells require.
#[test]
fn a_saved_notebook_open_requires_what_its_cells_require() {
    let line = colorbar_line();
    for text in [notebook_file("code", &line), jupyter_file("rustgis", &line)] {
        assert_all_need("notebook.open", json!({"text": text}), "layout-colorbar-labels");
        assert_all_need("notebook.open", json!({"data": encoded(&text)}), "layout-colorbar-labels");
    }
    // A project opened by a cell is read as one opened by a step.
    let (_, project, requires) = fixtures().into_iter().find(|(n, _, _)| n == "layout_extent_indicators.rgis").unwrap();
    let open = notebook_file("code", &format!("project.openText {}", json!({"text": project})));
    for capability in &requires {
        assert_all_need("notebook.open", json!({"text": open}), capability);
    }
}

/// Text cells, another language's cells, a text that is no notebook and a `path` require nothing.
#[test]
fn a_notebook_open_that_runs_no_command_requires_nothing() {
    let line = colorbar_line();
    for params in [
        json!({"text": notebook_file("markdown", &line)}),
        json!({"text": jupyter_file("python", &line)}),
        json!({"text": "not a notebook"}),
        json!({"path": "n.rgisnb"}),
    ] {
        assert_none_needs("notebook.open", params);
    }
}

/// A task file with one step.
fn task_file(command: &str, params: Value) -> String {
    json!({"name": "T", "description": "", "steps": [{"title": "S", "instructions": "", "command": command, "params": params}]}).to_string()
}

/// #3476: importing a task from its text requires what its steps require, and what the documents
/// they open require.
#[test]
fn a_saved_task_import_requires_what_its_steps_require() {
    let text = task_file("raster.function", percent_slope());
    assert_all_need("task.import", json!({"text": text}), "slope-percent");
    assert_all_need("task.import", json!({"data": encoded(&text)}), "slope-percent");
    let nested = task_file("script.run", json!({"script": format!("model.import {}", json!({"text": model_file(percent_slope())}))}));
    assert_all_need("task.import", json!({"text": nested}), "slope-percent");
}

/// A text `task.import` refuses, and a `path`, require nothing.
#[test]
fn a_task_import_that_imports_nothing_requires_nothing() {
    let mut newer: Value = serde_json::from_str(&task_file("raster.function", percent_slope())).unwrap();
    newer["format"] = json!(999_999);
    for params in [json!({"text": "not a task"}), json!({"text": newer.to_string()}), json!({"path": "t.rgistask"})] {
        assert_none_needs("task.import", params);
    }
}

/// A `data` that can't be decoded requires everything, as a template's does.
#[test]
fn a_document_that_cannot_be_decoded_requires_everything() {
    for id in ["model.import", "notebook.open", "task.import"] {
        for found in needs(id, json!({"data": "not base64!"})) {
            assert!(crate::project::CAPABILITIES.iter().all(|c| found.iter().any(|f| f == c)), "{id}: {found:?}");
        }
    }
}

/// The same reading in the other containers a project saves commands in: its history and its
/// notebooks.
#[test]
fn an_import_in_the_history_or_a_notebook_requires_what_its_document_requires() {
    let params = json!({"text": model_file(percent_slope())});
    let mut in_history = serde_json::to_value(Project::default()).unwrap();
    in_history["gp_history"] =
        json!([{"id": "model.import", "tool": "Import Model", "params": params, "messages": [], "millis": 0, "ok": true}]);
    let in_history = Project::from_peer_raw(&in_history.to_string()).unwrap();
    assert!(in_history.required_capabilities().contains(&"slope-percent"));
    let mut in_notebook = serde_json::to_value(Project::default()).unwrap();
    in_notebook["notebooks"] = json!([serde_json::from_str::<Value>(&notebook_file("code", &format!("model.import {params}"))).unwrap()]);
    let in_notebook = Project::from_peer_raw(&in_notebook.to_string()).unwrap();
    assert!(in_notebook.required_capabilities().contains(&"slope-percent"));
}
