//! Everyday jobs run from start to finish the way a user runs them: by command id, as the ribbon,
//! the CLI, Python and the AI Assistant do. Each checks its result against an answer worked out
//! independently, then saves, reopens and hands the result on, checking nothing changed on the way.
//!
//! The data is made here, small enough that the whole file runs in well under a second.

use rustgis_engine::data::{Dataset, Value as Field, error::ErrorCode, io};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The check that a command declared as not mutating leaves the layers alone runs here too, where
/// commands take their valid paths (#2645; AGENTS.md, feature `declaration-check`).
#[test]
#[should_panic(expected = "test.quietLayer doesn't mutate but changed the layers")]
fn a_command_that_adds_a_layer_must_say_it_mutates() {
    let mut s = Session::new(Project::new("Declared"));
    s.registry.commands.push(
        rustgis_engine::CommandSpec::new("test.quietLayer", "Quiet layer", "Test", |s, _| {
            let ds = Dataset::new("Quiet", rustgis_engine::data::GeometryType::Point, vec![]);
            rustgis_engine::cmd::layer::add_dataset(s, ds);
            Ok(Value::Null)
        })
        .view(),
    );
    let _ = s.run("test.quietLayer", &Value::Null);
}

/// Declared versions are checked before payloads, and unreadable nodes cannot disappear on import.
#[test]
fn model_import_refuses_unsupported_files_without_changing_session() {
    use base64::Engine;
    let scratch = Scratch::new("model-compatibility");
    let mut s = Session::new(Project::new("Original"));
    s.run("model.new", &json!({"name": "Keep", "steps": []})).unwrap();
    s.run("project.rename", &json!({"name": "Redo"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    s.path = Some(scratch.path("original.rgis"));
    s.mark_saved();
    let before = serde_json::to_value(&s.project).unwrap();
    let history = (s.undo_depth(), s.undo_label(), s.redo_label());
    let graph = json!({"nodes": [
        {"id": "i", "kind": "input", "layer": "Points"},
        {"id": "future", "kind": "branch"},
        {"id": "o", "kind": "output", "name": "Result"}
    ], "edges": [
        {"from": "i", "fromPort": "out", "to": "future", "toPort": "input"},
        {"from": "future", "fromPort": "out", "to": "o", "toPort": "in"}
    ]});
    for (file, message) in [
        (json!({"version": "2.0.0", "graph": "unreadable future graph"}), "unsupported version"),
        (json!({"version": 2, "steps": "unreadable future steps"}), "unsupported version"),
        (json!({"version": null, "graph": {"nodes": []}}), "unsupported version"),
        (json!({"version": "1", "steps": []}), "unsupported version"),
        (
            json!({"version": "1.0.0", "requires": ["futureLoops"], "graph": "unreadable future graph"}),
            "can't read: futureLoops. Update RustGIS to import it",
        ),
        (json!({"version": 1, "requires": ["futureSteps", "futureSteps"], "steps": "unreadable"}), "can't read: futureSteps. Update"),
        (
            json!({"requires": "futureLoops", "steps": []}),
            "other than names, so this RustGIS can't tell whether it reads it. It may be damaged, or from a newer RustGIS: update RustGIS to import it",
        ),
        (json!({"graph": {"nodes": []}, "description": "Keep this"}), "file has unsupported fields"),
        (json!({"steps": [], "future": true}), "file has unsupported fields"),
        (json!({"graph": {"nodes": []}, "steps": [{"tool": "buffer", "params": {}}]}), "both a graph and steps"),
        (json!({"steps": [{"tool": "buffer", "params": {}, "when": {"enabled": true}}]}), "step 1 has unsupported fields"),
        (json!({"steps": [{"tool": "buffer", "params": ["input"]}]}), "step 1 needs an object"),
        (json!({"steps": vec![json!({"tool": "buffer", "params": {}}); 2001]}), "at most 2000 steps"),
        (json!({"graph": {"nodes": [], "edges": [], "future": {"enabled": true}}}), "graph has unsupported fields"),
        (json!({"version": "1.0.0", "graph": graph}), "node 2"),
        (json!({"graph": {"nodes": [{"id": "t", "kind": "tool", "tool": {}}]}}), "node 1"),
        (json!({"graph": {"nodes": [{"id": "", "kind": "input"}]}}), "discard 1 node(s)"),
        (json!({"graph": {"nodes": [{"id": " padded ", "kind": "input"}]}}), "would be trimmed or truncated"),
        (json!({"graph": {"nodes": [{"id": "a".repeat(101), "kind": "input"}]}}), "would be trimmed or truncated"),
        (json!({"graph": {"nodes": [{"id": "a", "kind": "input", "x": 1000001}]}}), "outside the supported canvas bounds"),
        (json!({"graph": {"nodes": [{"id": "a", "kind": "input", "y": 1e300}]}}), "outside the supported canvas bounds"),
        (json!({"graph": {"nodes": [{"id": "t", "kind": "tool"}, {"id": "t", "kind": "output"}]}}), "discard 1 node(s)"),
        (json!({"graph": {"nodes": [{"id": "t", "kind": "tool", "parms": {"distance": 37}}]}}), "unsupported fields"),
        (json!({"graph": {"nodes": [{"id": "t", "kind": "tool", "params": [37]}]}}), "needs an object"),
        (json!({"graph": {"nodes": [], "edges": {}}}), "connections must be an array"),
        (json!({"graph": {"nodes": [], "edges": ["bad edge"]}}), "connection 1 is malformed"),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input"}, {"id": "b", "kind": "output"}],
            "edges": [{"from": "a", "to": "b"}]}}),
            "1 connection(s)",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input"}],
            "edges": [{"from": "a", "to": "missing", "toPort": "input"}]}}),
            "1 connection(s)",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input"}, {"id": "b", "kind": "output"}],
            "edges": [{"from": "a", "to": "b", "toPort": "in"}, {"from": "a", "to": "b", "toPort": "in"}]}}),
            "1 connection(s)",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input"}, {"id": "b", "kind": "output"}],
            "edges": [{"from": "a", "to": "b", "toPort": "in", "future": true}]}}),
            "unsupported fields",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input", "layer": "Points"},
            {"id": "b", "kind": "tool", "tool": "buffer"}],
            "edges": [{"from": "a", "fromPort": "out", "to": "b", "toPort": "future"}]}}),
            "connection 1 refers to an unsupported port",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input"}, {"id": "b", "kind": "output"}],
            "edges": [{"from": "a", "fromPort": "out", "to": "b", "toPort": "future"}]}}),
            "connection 1 refers to an unsupported port",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input"}, {"id": "b", "kind": "output"}],
            "edges": [{"from": "a", "fromPort": "future", "to": "b", "toPort": "in"}]}}),
            "connection 1 refers to an unsupported port",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input", "layer": "A"},
            {"id": "b", "kind": "input", "layer": "B"}, {"id": "t", "kind": "tool", "tool": "buffer"}], "edges": [
                {"from": "a", "fromPort": "out", "to": "t", "toPort": "input"},
                {"from": "b", "fromPort": "out", "to": "t", "toPort": "input"}
            ]}}),
            "connection 2 duplicates a single-valued input port",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input"}, {"id": "t", "kind": "tool", "tool": "buffer"}],
            "edges": [{"from": "a", "fromPort": "out", "to": "t", "toPort": "input"}]}}),
            "connection 1 has an input without a layer",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input", "layer": ""}, {"id": "t", "kind": "tool", "tool": "buffer"}],
            "edges": [{"from": "a", "fromPort": "out", "to": "t", "toPort": "input"}]}}),
            "connection 1 has an input without a layer",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input", "layer": "%1"}, {"id": "t", "kind": "tool", "tool": "buffer"}],
            "edges": [{"from": "a", "fromPort": "out", "to": "t", "toPort": "input"}]}}),
            "connection 1 has an input layer name that cannot be represented in steps",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "input", "layer": " Points "}, {"id": "t", "kind": "tool", "tool": "buffer"}],
            "edges": [{"from": "a", "fromPort": "out", "to": "t", "toPort": "input"}]}}),
            "connection 1 has an input layer name that cannot be represented in steps",
        ),
        (
            json!({"graph": {"nodes": [{"id": "a", "kind": "tool", "tool": "buffer"},
            {"id": "b", "kind": "tool", "tool": "buffer"}], "edges": [
                {"from": "a", "fromPort": "out", "to": "b", "toPort": "input"},
                {"from": "b", "fromPort": "out", "to": "a", "toPort": "input"}
            ]}}),
            "contains a loop",
        ),
    ] {
        let text = file.to_string();
        let path = scratch.path("unsupported.model.json");
        std::fs::write(&path, &text).unwrap();
        for params in
            [json!({"text": text}), json!({"data": base64::engine::general_purpose::STANDARD.encode(&text)}), json!({"path": path})]
        {
            let error = s.run("model.import", &params).unwrap_err();
            assert!(error.contains(message), "{error}");
            if message == "unsupported version"
                || message.starts_with("node ")
                || message.contains("unsupported fields")
                || message.contains("can't read")
            {
                assert!(error.contains("Update RustGIS"), "{error}");
            }
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
            assert_eq!((s.undo_depth(), s.undo_label(), s.redo_label()), history);
            assert!(s.can_undo() && s.can_redo());
            assert_eq!(s.path.as_ref(), Some(&scratch.path("original.rgis")));
            assert!(!s.dirty());
        }
    }
}

/// Actual graph and web-tool writers still round-trip, with or without their legacy version marker,
/// and with a list of required capabilities this version has.
#[test]
fn model_import_preserves_supported_and_legacy_files() {
    use base64::Engine;
    let scratch = Scratch::new("model-roundtrip");
    let mut original = Session::new(Project::new("Original"));
    original
        .run(
            "model.new",
            &json!({"name": "Graph", "graph": {"nodes": [
                {"id": "i", "kind": "input", "layer": "Points"},
                {"id": "t", "kind": "tool", "tool": "buffer", "params": {"distance": 37}},
                {"id": "o", "kind": "output", "name": "Near points"}
            ], "edges": [
                {"from": "i", "fromPort": "out", "to": "t", "toPort": "input"},
                {"from": "t", "fromPort": "out", "to": "o", "toPort": "in"}
            ]}}),
        )
        .unwrap();
    original
        .run(
            "model.new",
            &json!({"name": "Steps", "steps": [
                {"tool": "buffer", "params": {"input": "Points", "distance": 37}},
                {"tool": "buffer", "params": {"input": "%1", "distance": 74}}
            ]}),
        )
        .unwrap();
    let graph = original.run("model.export", &json!({"name": "Graph"})).unwrap();
    let (_, web, _) = rustgis_engine::cmd::sharing::share_bytes(&mut original, "webTool", &json!({"model": "Steps"})).unwrap();
    original.run("model.new", &json!({"name": "Long Steps", "steps": vec![json!({"tool": "buffer", "params": {}}); 1001]})).unwrap();
    let (_, long, _) = rustgis_engine::cmd::sharing::share_bytes(&mut original, "webTool", &json!({"model": "Long Steps"})).unwrap();
    for (index, text) in [graph["text"].as_str().unwrap().to_string(), String::from_utf8(web).unwrap(), String::from_utf8(long).unwrap()]
        .into_iter()
        .enumerate()
    {
        let file: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file["version"], if index == 0 { json!("1.0.0") } else { json!(1) });
        // As written, without the legacy version marker, and requiring nothing this version lacks.
        for variant in ["current", "legacy", "requires"] {
            let mut file = file.clone();
            match variant {
                "legacy" => drop(file.as_object_mut().unwrap().remove("version")),
                "requires" => file["requires"] = json!([]),
                _ => {}
            }
            let text = file.to_string();
            let path = scratch.path(if index == 0 { "graph.model.json" } else { "steps.rgistool" });
            std::fs::write(&path, &text).unwrap();
            for params in
                [json!({"text": text}), json!({"data": base64::engine::general_purpose::STANDARD.encode(&text)}), json!({"path": path})]
            {
                let mut loaded = Session::new(Project::new("Loaded"));
                loaded.run("model.import", &params).unwrap();
                assert_eq!(loaded.project.models[0], original.project.models[index]);
                assert!(loaded.notices.is_empty(), "supported files need no warning");
                if index == 1 {
                    let graph = loaded.run("model.export", &json!({})).unwrap();
                    let mut reopened = Session::new(Project::new("Graph"));
                    reopened.run("model.import", &json!({"text": graph["text"]})).unwrap();
                    assert_eq!(reopened.project.models[0].steps, original.project.models[index].steps);
                    assert!(reopened.notices.is_empty(), "supported references need no warning");
                }
                if index == 2 {
                    let output = scratch.path("keep.model.json");
                    std::fs::write(&output, "keep").unwrap();
                    let error = loaded.run("model.export", &json!({"path": output})).unwrap_err();
                    assert!(error.contains("1001 steps") && error.contains("at most 1000"), "{error}");
                    assert_eq!(std::fs::read_to_string(output).unwrap(), "keep");
                    assert_eq!(loaded.project.models[0], original.project.models[index]);
                }
            }
        }
    }
    // Step syntax stays literal for semicolons on single-input ports and nonnumeric percent names.
    for (layer, tool, port) in [("East;West", "buffer", "input"), ("%north", "merge", "inputs")] {
        let graph = json!({"nodes": [{"id": "i", "kind": "input", "layer": layer}, {"id": "t", "kind": "tool", "tool": tool}],
            "edges": [{"from": "i", "fromPort": "out", "to": "t", "toPort": port}]});
        let mut loaded = Session::new(Project::default());
        loaded.run("model.import", &json!({"text": json!({"graph": graph}).to_string()})).unwrap();
        assert_eq!(loaded.project.models[0].steps[0].params[port], layer);
        let (_, web, _) = rustgis_engine::cmd::sharing::share_bytes(&mut loaded, "webTool", &json!({})).unwrap();
        let mut reopened = Session::new(Project::default());
        reopened.run("model.import", &json!({"text": String::from_utf8(web).unwrap()})).unwrap();
        let exported = reopened.run("model.export", &json!({})).unwrap();
        let file: Value = serde_json::from_str(exported["text"].as_str().unwrap()).unwrap();
        assert!(file["graph"]["nodes"].as_array().unwrap().iter().any(|node| node["layer"] == layer));
        assert!(loaded.notices.is_empty() && reopened.notices.is_empty());
    }
    // Graph capacity is checked before building or laying out a large multi-input step.
    for (name, inputs) in
        [("Connections", "A;".repeat(4001)), ("Nodes", (0..2001).map(|i| format!("Layer{i}")).collect::<Vec<_>>().join(";"))]
    {
        original.run("model.new", &json!({"name": name, "steps": [{"tool": "merge", "params": {"inputs": inputs}}]})).unwrap();
        let before = original.project.models.clone();
        let error = original.run("model.export", &json!({"name": name})).unwrap_err();
        assert!(error.contains("graph limits"), "{error}");
        assert_eq!(original.project.models, before);
    }
    for (steps, reference, message) in [
        (json!([{"tool": "buffer", "params": {"input": "%0"}}]), "%0", "not an earlier step"),
        (json!([{"tool": "buffer", "params": {"input": "%2"}}]), "%2", "not an earlier step"),
        (
            json!([{"tool": "vectorToPmtiles", "params": {"input": "Points"}}, {"tool": "buffer", "params": {"input": "%1"}}]),
            "%1",
            "has no layer output",
        ),
    ] {
        let mut loaded = Session::new(Project::new("Invalid reference"));
        let file = json!({"steps": steps});
        loaded.run("model.import", &json!({"text": file.to_string()})).unwrap();
        let before = loaded.project.models.clone();
        let output = scratch.path("keep-reference.model.json");
        std::fs::write(&output, "keep").unwrap();
        let error = loaded.run("model.export", &json!({"path": output})).unwrap_err();
        assert!(error.contains(reference) && error.contains(message), "{error}");
        assert_eq!(std::fs::read_to_string(output).unwrap(), "keep");
        assert_eq!(loaded.project.models, before);
    }
}

/// A name past the import naming limit, as in a file written before the writer kept a
/// told-apart name within it (#1923) or edited by hand, is changed on import and reported.
#[test]
fn model_import_reports_changed_names() {
    let mut original = Session::new(Project::new("Original"));
    for _ in 0..2 {
        original.run("model.new", &json!({"name": "N".repeat(200), "steps": [{"tool": "buffer", "params": {"input": "Cities"}}]})).unwrap();
    }
    // The writer tells the second apart within the 200 characters.
    let name = original.project.models[1].name.clone();
    assert_eq!((name.chars().count(), name.ends_with(" 2")), (200, true));
    let exported = original.run("model.export", &json!({"name": name})).unwrap();
    let mut file: Value = serde_json::from_str(exported["text"].as_str().unwrap()).unwrap();
    file["name"] = json!(format!("{} 2", "N".repeat(200)));
    for name in [file["name"].clone(), json!(" Padded "), json!(17)] {
        file["name"] = name.clone();
        let mut loaded = Session::new(Project::new("Loaded"));
        loaded.run("model.import", &json!({"text": file.to_string()})).unwrap();
        assert_ne!(Some(loaded.project.models[0].name.as_str()), name.as_str());
        assert_eq!(loaded.notices.len(), 1);
        assert!(!loaded.notices[0].error && loaded.notices[0].text.contains("1 model name"));
        // A name past 200 characters says how much was cut.
        if name.as_str().is_some_and(|n| n.chars().count() > 200) {
            assert!(loaded.notices[0].text.contains("cut from 202 to 200 characters"), "{:?}", loaded.notices);
        }
        assert_eq!(serde_json::to_value(loaded.project.models[0].graph.as_ref().unwrap()).unwrap(), file["graph"]);
    }
    // `model.new` called with `imported` itself (a script may) says the cut too.
    let mut direct = Session::new(Project::new("Direct"));
    for _ in 0..2 {
        direct.notices.clear();
        direct.run("model.new", &json!({"name": "N".repeat(200), "graph": file["graph"], "imported": true})).unwrap();
    }
    assert_eq!(direct.notices.len(), 1, "{:?}", direct.notices);
    assert!(direct.notices[0].text.contains("cut to 198 characters"), "{:?}", direct.notices);
    // A 200-character name imported twice: the second is told apart within the 200, and that
    // is said once, by `model.new`, whose notice says how.
    file["name"] = json!("N".repeat(200));
    let mut loaded = Session::new(Project::new("Loaded"));
    for _ in 0..2 {
        loaded.notices.clear();
        loaded.run("model.import", &json!({"text": file.to_string()})).unwrap();
    }
    let second = &loaded.project.models[1].name;
    assert_eq!((second.chars().count(), second.ends_with(" 2")), (200, true));
    assert_eq!(loaded.notices.len(), 1, "{:?}", loaded.notices);
    assert!(loaded.notices[0].text.contains("cut to 198 characters"), "{:?}", loaded.notices);
    // A 250-character name over a 200-character one: the import's cut to 200 is said too, beside
    // `model.new`'s cut to fit " 3".
    file["name"] = json!("N".repeat(250));
    loaded.notices.clear();
    loaded.run("model.import", &json!({"text": file.to_string()})).unwrap();
    let texts: Vec<&str> = loaded.notices.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(
        texts.iter().any(|t| t.contains("cut to 198 characters"))
            && texts.iter().any(|t| t.contains("1 model name was cut from 250 to 200 characters")),
        "{texts:?}"
    );
    file.as_object_mut().unwrap().remove("name");
    let mut loaded = Session::new(Project::new("Loaded"));
    loaded.run("model.import", &json!({"text": file.to_string()})).unwrap();
    assert_eq!(loaded.project.models[0].name, "Tool");
    assert!(loaded.notices.is_empty(), "a missing name alone needs no warning");
    loaded.run("model.import", &json!({"text": file.to_string()})).unwrap();
    assert_eq!(loaded.project.models[1].name, "Tool 2");
    assert_eq!(loaded.notices.len(), 1);
    assert!(!loaded.notices[0].error && loaded.notices[0].text.contains("1 model name"));
    assert_eq!(serde_json::to_value(loaded.project.models[1].graph.as_ref().unwrap()).unwrap(), file["graph"]);
}

#[test]
fn model_import_keeps_a_semicolon_in_one_merge_input() {
    let mut loaded = Session::new(Project::new("Loaded"));
    let file = json!({"graph": {"nodes": [{"id": "a", "kind": "input", "layer": "East;West"}, {"id": "t", "kind": "tool", "tool": "merge"}],
        "edges": [{"from": "a", "fromPort": "out", "to": "t", "toPort": "inputs"}]}});
    loaded.run("model.import", &json!({"text":file.to_string()})).unwrap();
    assert_eq!(loaded.project.models[0].steps[0].params["inputs"], json!(["East;West"]));
}

/// Repeated merge inputs survive import, saving under a new name and re-export.
#[test]
fn model_import_round_trips_repeated_step_inputs() {
    let mut original = Session::new(Project::new("Original"));
    let steps = json!([{"tool": "merge", "params": {"inputs": "A;A"}}]);
    original.run("model.new", &json!({"name": "Repeated", "steps": steps})).unwrap();
    let exported = original.run("model.export", &json!({"name": "Repeated"})).unwrap();
    let mut file: Value = serde_json::from_str(exported["text"].as_str().unwrap()).unwrap();
    assert_eq!(file["graph"]["edges"].as_array().unwrap().len(), 2);
    for legacy in [false, true] {
        if legacy {
            file.as_object_mut().unwrap().remove("version");
        }
        let mut loaded = Session::new(Project::new("Loaded"));
        loaded.run("model.import", &json!({"text": file.to_string()})).unwrap();
        let model = &loaded.project.models[0];
        assert_eq!(serde_json::to_value(&model.steps).unwrap(), steps);
        assert_eq!(serde_json::to_value(model.graph.as_ref().unwrap()).unwrap(), file["graph"]);
        loaded.run("model.save", &json!({"name": "Repeated", "rename": "Resaved", "graph": file["graph"]})).unwrap();
        assert_eq!(serde_json::to_value(&loaded.project.models[0].steps).unwrap(), steps);
        assert_eq!(serde_json::to_value(loaded.project.models[0].graph.as_ref().unwrap()).unwrap(), file["graph"]);
        assert!(loaded.notices.is_empty(), "supported files need no warning");
        for params in [json!({"name": "Resaved"}), json!({"name": "Resaved", "graph": file["graph"]})] {
            let reexported = loaded.run("model.export", &params).unwrap();
            let reexported: Value = serde_json::from_str(reexported["text"].as_str().unwrap()).unwrap();
            assert_eq!(reexported["graph"], file["graph"]);
        }
    }
}

/// The parcels' south-west corner, in Memphis, and their size in degrees: 4 columns by 3 rows.
const WEST: f64 = -90.05;
const SOUTH: f64 = 35.10;
const STEP: f64 = 0.005;
/// Zone R1 runs from the parcels' west edge to this longitude, through every row; C2 from here to
/// their east edge, through the two southern rows. Both split a column of parcels down the middle.
const SPLIT: f64 = WEST + 2.5 * STEP;
/// Square kilometres to acres (an acre is 4046.8564224 m²).
const ACRES_PER_KM2: f64 = 1e6 / 4_046.856_422_4;

/// A scratch folder for one test, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    /// A new, empty folder under the system's temporary folder, unique to this process and moment.
    fn new(label: &str) -> Self {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("rustgis-workflow-{label}-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// A file in the folder.
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    /// Removes the folder and everything in it, ignoring a failure.
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A lon/lat rectangle as a GeoJSON polygon.
fn rect(w: f64, s: f64, e: f64, n: f64) -> Value {
    json!({"type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]})
}

/// The id of the parcel in column `col` and row `row`: text with leading zeros, "00101" to "00112".
fn parcel_id(col: usize, row: usize) -> String {
    format!("{:05}", 101 + row * 4 + col)
}

/// The parcels and zoning layers, and an assessment table to join to the parcels.
///
/// The table keys parcels by the same text ids. It has no rows for "00103", which straddles the
/// zones' boundary, or for the last parcel, and has a row for "101": the first parcel's id read as
/// a number, which must not match it.
fn job_data() -> (String, String, String) {
    let mut parcels = Vec::new();
    for row in 0..3 {
        for col in 0..4 {
            let (w, s) = (WEST + col as f64 * STEP, SOUTH + row as f64 * STEP);
            parcels.push(
                json!({"type": "Feature", "properties": {"parcel_id": parcel_id(col, row)}, "geometry": rect(w, s, w + STEP, s + STEP)}),
            );
        }
    }
    let zoning = [
        json!({"type": "Feature", "properties": {"zone": "R1"}, "geometry": rect(WEST, SOUTH, SPLIT, SOUTH + 3.0 * STEP)}),
        json!({"type": "Feature", "properties": {"zone": "C2"}, "geometry": rect(SPLIT, SOUTH, WEST + 4.0 * STEP, SOUTH + 2.0 * STEP)}),
    ];
    let mut csv = String::from("parcel_id,value_usd\n");
    for k in (0..12).filter(|&k| !unassessed(k)) {
        csv += &format!("{},{}\n", parcel_id(k % 4, k / 4), 100_000 + k * 1_000);
    }
    csv += "101,999999\n";
    let fc = |f: &[Value]| json!({"type": "FeatureCollection", "features": f}).to_string();
    (fc(&parcels), fc(&zoning), csv)
}

/// A session with the job's layers and table loaded, named `parcels`, `zoning` and `assessments`.
fn loaded() -> Session {
    let (parcels, zoning, csv) = job_data();
    let mut s = Session::new(Project::new("workflow"));
    s.run("layer.addDataText", &json!({"fileName": "parcels.geojson", "text": parcels})).unwrap();
    s.run("layer.addDataText", &json!({"fileName": "zoning.geojson", "text": zoning})).unwrap();
    s.run("layer.addDataText", &json!({"fileName": "assessments.csv", "text": csv})).unwrap();
    s
}

/// The job's steps: join the assessments to the parcels, split them by zone, measure the pieces,
/// and total their area by zone, into the table `zoned_Statistics`.
fn job_steps() -> Value {
    json!([
        {"tool": "joinField", "params": {"target": "parcels", "targetField": "parcel_id", "joinTable": "assessments", "output": "assessed"}},
        {"tool": "intersect", "params": {"input": "%1", "overlay": "zoning", "output": "zoned"}},
        {"tool": "calculateGeometry", "params": {"input": "%2"}},
        {"tool": "summaryStatistics", "params": {"input": "%2", "case": "zone", "statistics": [{"field": "area_km2", "statistic": "SUM"}]}},
    ])
}

/// The area of a lon/lat rectangle on WGS 84, in km², from the closed form for the area between two
/// parallels (Snyder, Map Projections: A Working Manual, eq. 3-12 with 3-11). The tool's edges are
/// geodesics, which bow from the parallels by about 2 cm over these 1 km edges: under 1e-6 of the area.
fn quadrangle_km2(w: f64, s: f64, e: f64, n: f64) -> f64 {
    let (a, f): (f64, f64) = (6_378_137.0, 1.0 / 298.257_223_563);
    let e2 = f * (2.0 - f);
    let ecc = e2.sqrt();
    let q = |lat: f64| {
        let x = lat.to_radians().sin();
        (1.0 - e2) * (x / (1.0 - e2 * x * x) - (1.0 / (2.0 * ecc)) * ((1.0 - ecc * x) / (1.0 + ecc * x)).ln())
    };
    a * a / 2.0 * (e - w).to_radians() * (q(n) - q(s)) / 1e6
}

/// A dataset's rows as `field → value` maps, keyed by one field's text, for comparing two copies.
fn rows(ds: &Dataset, key: &str) -> std::collections::BTreeMap<String, Vec<(String, Field)>> {
    let k = ds.field_index(key).unwrap_or_else(|| panic!("{}: no field '{key}'", ds.name));
    (0..ds.features.len())
        .map(|r| {
            let fields = ds.fields.iter().enumerate().map(|(i, f)| (f.name.clone(), ds.value(r, i).to_value())).collect();
            (ds.value(r, k).to_string(), fields)
        })
        .collect()
}

/// The project's table called `name`.
fn table<'a>(s: &'a Session, name: &str) -> &'a Dataset {
    s.project.tables.iter().map(|t| &t.dataset).find(|d| d.name == name).unwrap_or_else(|| panic!("no table '{name}'"))
}

/// The map's layer called `name`.
fn layer<'a>(s: &'a Session, name: &str) -> &'a Dataset {
    &s.map().layer_by_name(name).unwrap_or_else(|| panic!("no layer '{name}'")).dataset
}

/// Checks the zone totals against the closed-form areas: R1 is three rows of 2.5 parcels, C2 two
/// rows of 1.5 (the north-east parcel and the east half of its neighbour are in no zone).
fn check_totals(stats: &Dataset) {
    let want = [
        ("R1", 9, quadrangle_km2(WEST, SOUTH, SPLIT, SOUTH + 3.0 * STEP)),
        ("C2", 4, quadrangle_km2(SPLIT, SOUTH, WEST + 4.0 * STEP, SOUTH + 2.0 * STEP)),
    ];
    let got = rows(stats, "zone");
    assert_eq!(stats.features.len(), 2, "one row per zone");
    assert_eq!(got.len(), 2, "one row per zone: {got:?}");
    for (zone, pieces, km2) in want {
        let row: std::collections::HashMap<_, _> = got[zone].iter().cloned().collect();
        assert_eq!(row["FREQUENCY"], Field::Int(pieces), "{zone}: pieces");
        let sum = row["SUM_area_km2"].as_f64().unwrap();
        assert!((sum - km2).abs() < 1e-6 * km2, "{zone}: {sum} km², the closed form {km2} km²");
        // The figure an analyst reports, to the acre.
        assert_eq!((sum * ACRES_PER_KM2).round(), (km2 * ACRES_PER_KM2).round(), "{zone}: acres");
    }
}

/// Whether the assessment table has no row for the parcel numbered `k` from 0: "00103", split
/// into two pieces by the overlay, and the last, which is in no zone.
fn unassessed(k: usize) -> bool {
    k == 2 || k == 11
}

/// The value the assessment table gives a parcel: none for those with no row.
fn assessment(parcel: &str) -> Field {
    let k = parcel.parse::<usize>().unwrap_or_else(|_| panic!("{parcel}")) - 101;
    if unassessed(k) { Field::Null } else { Field::Int(100_000 + k as i64 * 1_000) }
}

/// Checks that every feature carries its parcel's assessed value; the number checked.
fn check_values(ds: &Dataset) -> usize {
    let (id, value) = (ds.field_index("parcel_id").unwrap(), ds.field_index("value_usd").unwrap());
    for r in 0..ds.features.len() {
        let parcel = ds.value(r, id).to_string();
        assert_eq!(ds.value(r, value), &assessment(&parcel), "{}: {parcel}", ds.name);
    }
    ds.features.len()
}

/// Join a spreadsheet to parcels, keeping leading zeros in their ids; overlay zoning; total the
/// area by zone; make a map. Save, reopen and hand the pieces and totals to a colleague as files,
/// with every count and total still matching.
#[test]
fn join_overlay_summarise_map_save_reopen_and_share() {
    let dir = Scratch::new("w1");
    let mut s = loaded();
    // One tool at a time, as from the Tools pane: each step names the layer the one before made.
    let steps = job_steps().to_string().replace("\"%1\"", "\"assessed\"").replace("\"%2\"", "\"zoned\"");
    for step in serde_json::from_str::<Value>(&steps).unwrap().as_array().unwrap() {
        s.run("gp.run", step).unwrap_or_else(|e| panic!("{}: {e}", step["tool"]));
    }

    // The join matched every parcel by its text id; "101" matched none, and the parcels with no
    // assessment kept their rows with no value.
    assert_eq!(check_values(layer(&s, "assessed")), 12);
    check_totals(table(&s, "zoned_Statistics"));
    let zoned = layer(&s, "zoned").clone();
    // Every piece keeps its parcel's value through the overlay, "00103"'s two pieces none.
    assert_eq!(check_values(&zoned), 13);
    let (id, value) = (zoned.field_index("parcel_id").unwrap(), zoned.field_index("value_usd").unwrap());
    let split = (0..zoned.features.len()).filter(|&r| zoned.value(r, id).to_string() == "00103").collect::<Vec<_>>();
    assert_eq!(split.len(), 2, "the overlay splits 00103");
    assert!(split.iter().all(|&r| zoned.value(r, value) == Field::Null), "00103 has no assessment");

    let png = dir.path("map.png");
    s.run("share.exportMap", &json!({"path": png, "width": 320, "height": 200})).unwrap();
    let bytes = std::fs::read(&png).unwrap();
    let map = rustgis_engine::render::decode_png(&bytes).expect("a PNG came out");
    let colours: std::collections::HashSet<_> = map.pixels().iter().map(|p| (p.red(), p.green(), p.blue())).collect();
    assert!(colours.len() > 2, "the map draws its layers, not only a background: {} colours", colours.len());

    // Reopened, the project has the same layers, pieces and totals.
    let project = dir.path("zoning.rgis");
    s.run("project.saveAs", &json!({"path": project})).unwrap();
    let mut reopened = Session::new(Project::default());
    reopened.run("project.open", &json!({"path": project})).unwrap();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.dataset.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&reopened), names(&s));
    assert_eq!(layer(&reopened, "zoned").features, zoned.features);
    check_totals(table(&reopened, "zoned_Statistics"));

    // Handed on as a GeoPackage and a CSV, read back as a colleague's GIS would read them.
    let gpkg = dir.path("zoned.gpkg");
    reopened.run("share.exportLayer", &json!({"layer": "zoned", "path": gpkg})).unwrap();
    let (back, _) = io::read_path(&gpkg).unwrap();
    assert_eq!(check_values(&back), 13, "values survive the GeoPackage");
    let ids =
        |ds: &Dataset| (0..ds.features.len()).map(|r| ds.value(r, ds.field_index("parcel_id").unwrap()).to_value()).collect::<Vec<_>>();
    assert_eq!(ids(&back), ids(&zoned), "parcel ids, leading zeros included");
    let area =
        |ds: &Dataset| -> f64 { (0..ds.features.len()).filter_map(|r| ds.value(r, ds.field_index("area_km2").unwrap()).as_f64()).sum() };
    assert!((area(&back) - area(&zoned)).abs() < 1e-12, "areas survive the GeoPackage");
    let csv = dir.path("totals.csv");
    reopened.run("share.exportTable", &json!({"table": "zoned_Statistics", "path": csv})).unwrap();
    let (totals, _) = io::read_path(&csv).unwrap();
    check_totals(&totals);
}

/// Exports a session's job results as files and returns their bytes: the pieces as GeoJSON and
/// the totals as CSV.
fn outputs(s: &mut Session, dir: &Path, tag: &str) -> (Vec<u8>, Vec<u8>) {
    let (pieces, totals) = (dir.join(format!("{tag}.geojson")), dir.join(format!("{tag}.csv")));
    s.run("share.exportLayer", &json!({"layer": "zoned", "path": pieces})).unwrap();
    s.run("share.exportTable", &json!({"table": "zoned_Statistics", "path": totals})).unwrap();
    (std::fs::read(pieces).unwrap(), std::fs::read(totals).unwrap())
}

/// A saved job, run again on the same data, gives byte-identical files: in another session, and
/// after the project is saved and reopened.
#[test]
fn a_saved_job_gives_identical_output_every_time() {
    let dir = Scratch::new("w3");
    let mut first = loaded();
    first.run("model.new", &json!({"name": "zoning job", "steps": job_steps()})).unwrap();
    first.run("model.run", &json!({"name": "zoning job"})).unwrap();
    let want = outputs(&mut first, &dir.0, "first");
    check_totals(table(&first, "zoned_Statistics"));

    let mut second = loaded();
    second.run("model.new", &json!({"name": "zoning job", "steps": job_steps()})).unwrap();
    second.run("model.run", &json!({"name": "zoning job"})).unwrap();
    assert!(outputs(&mut second, &dir.0, "second") == want, "a second session's run differs");

    // The model travels with the project: reopened, the job runs on a fresh copy of the data.
    let project = dir.path("job.rgis");
    let mut fresh = loaded();
    let saved = first.project.models.clone();
    fresh.project.models = saved;
    fresh.run("project.saveAs", &json!({"path": project})).unwrap();
    let mut reopened = Session::new(Project::default());
    reopened.run("project.open", &json!({"path": project})).unwrap();
    reopened.run("model.run", &json!({"name": "zoning job"})).unwrap();
    assert!(outputs(&mut reopened, &dir.0, "reopened") == want, "the reopened project's run differs");
}

/// A job given bad input stops with a message that names the problem, and leaves the project as
/// it was: the data, the layers and the tables.
#[test]
fn a_bad_input_stops_the_job_and_leaves_the_data_untouched() {
    let mut s = loaded();
    let before = serde_json::to_value(&s.project).unwrap();
    let mut steps = job_steps();
    steps[1]["params"]["overlay"] = json!("zonning");
    s.run("model.new", &json!({"name": "typo", "steps": steps})).unwrap();
    let with_model = serde_json::to_value(&s.project).unwrap();
    let err = s.run("model.run", &json!({"name": "typo"})).unwrap_err();
    assert!(err.contains("zonning"), "the message names the missing layer: {err}");
    let after = serde_json::to_value(&s.project).unwrap();
    // Everything but the run's history record is as it was.
    let strip = |mut v: Value| {
        v.as_object_mut().map(|o| o.remove("gp_history"));
        v
    };
    assert_eq!(strip(after), strip(with_model.clone()), "the failed run changed the project");
    assert_ne!(before, with_model, "the model was saved");

    // A file that isn't text is refused, again without touching the project.
    let err = s.run("layer.addDataBytes", &json!({"fileName": "broken.csv", "data": "//79/A=="})).unwrap_err();
    assert!(err.contains("broken.csv"), "the message names the file: {err}");
    assert_eq!(strip(serde_json::to_value(&s.project).unwrap()), strip(with_model));
}

/// Model wrappers keep a tool's typed failure at the front, while an ordinary model still runs.
#[test]
fn model_steps_and_graph_keep_typed_tool_errors() {
    let points = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"value": 1}, "geometry": {"type": "Point", "coordinates": [-1, -1]}},
        {"type": "Feature", "properties": {"value": 2}, "geometry": {"type": "Point", "coordinates": [1, 1]}}
    ]})
    .to_string();
    let step = |pixel_size| {
        json!({"tool": "idwInterpolation", "params": {
            "input": "Points", "field": "value", "pixelSize": pixel_size, "output": "Surface"
        }})
    };
    let graph = |pixel_size| {
        json!({"nodes": [
            {"id": "input", "kind": "input", "layer": "Points"},
            {"id": "idw", "kind": "tool", "tool": "idwInterpolation", "params": {"field": "value", "pixelSize": pixel_size}},
            {"id": "output", "kind": "output", "name": "Surface"}
        ], "edges": [
            {"from": "input", "fromPort": "out", "to": "idw", "toPort": "input"},
            {"from": "idw", "fromPort": "out", "to": "output", "toPort": "in"}
        ]})
    };
    let layer_identities = |s: &Session| s.map().layers.iter().map(|layer| (layer.id, layer.dataset.name.clone())).collect::<Vec<_>>();

    for (name, mut definition, context) in [
        ("Steps", json!({"steps": [step(0.00001)]}), "step 1 (idwInterpolation)"),
        ("Graph", json!({"graph": graph(0.00001)}), "IDW Interpolation"),
    ] {
        let mut s = Session::new(Project::new(name));
        s.run("layer.addDataText", &json!({"fileName": "Points.geojson", "text": points})).unwrap();
        definition["name"] = json!(name);
        s.run("model.new", &definition).unwrap();
        let (layers_before, undo_before) = (layer_identities(&s), s.undo_depth());
        let error = s.run("model.run", &json!({"name": name})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::MemoryBudgetExceeded), "{error}");
        assert!(error.contains(context), "{error}");
        assert_eq!(layer_identities(&s), layers_before, "{name} refusal changed the layers");
        assert_eq!(s.undo_depth(), undo_before, "{name} refusal added an undo step");
    }

    for (name, mut definition) in [("Accepted steps", json!({"steps": [step(0.5)]})), ("Accepted graph", json!({"graph": graph(0.5)}))] {
        let mut accepted = Session::new(Project::new(name));
        accepted.run("layer.addDataText", &json!({"fileName": "Points.geojson", "text": points})).unwrap();
        definition["name"] = json!(name);
        accepted.run("model.new", &definition).unwrap();
        accepted.run("model.run", &json!({"name": name})).unwrap();
        assert!(accepted.map().layer_by_name("Surface").is_some(), "{name}");
    }
}

/// The Census files the nightly build downloads (see `.github/workflows/nightly.yml`), in the folder
/// `RUSTGIS_WORKFLOW_DATA` names.
fn census(file: &str) -> PathBuf {
    let dir = std::env::var_os("RUSTGIS_WORKFLOW_DATA").expect("RUSTGIS_WORKFLOW_DATA names the folder of Census files");
    Path::new(&dir).join(file)
}

/// The Census Bureau's tracts for Tennessee (TIGER/Line), cut to Shelby County, joined to the
/// Gazetteer's published areas and measured: every tract's geodesic area matches its published
/// land and water area. Saved, reopened and exported, the 249 tracts and their areas stay the same.
///
/// The published areas and the TIGER outlines agree to 4e-6 (worked out separately with
/// GeographicLib); the test allows 1e-5.
#[test]
#[ignore = "reads Census files the nightly build downloads (RUSTGIS_WORKFLOW_DATA)"]
fn shelby_county_tract_areas_match_the_census() {
    let dir = Scratch::new("shelby");
    let mut s = Session::new(Project::new("shelby"));
    s.run("layer.addData", &json!({"path": census("tl_2024_47_tract.zip")})).unwrap();
    s.run("layer.addData", &json!({"path": census("2024_gaz_tracts_47.txt")})).unwrap();
    let tracts = "tl_2024_47_tract";
    s.run("gp.run", &json!({"tool": "selectByAttributes", "params": {"input": tracts, "where": "COUNTYFP = '157'"}})).unwrap();
    // The Gazetteer's GEOID reads as a number and the tracts' as text, and Join Field matches only
    // keys of one type, so the key is copied into a number field first, as a user would.
    s.run("edit.addField", &json!({"layer": tracts, "name": "GEOID_N", "type": "long"})).unwrap();
    s.run("edit.calculateField", &json!({"layer": tracts, "field": "GEOID_N", "expression": "GEOID"})).unwrap();
    let join = json!({"target": tracts, "targetField": "GEOID_N", "joinTable": "2024_gaz_tracts_47", "joinField": "GEOID",
                      "fields": "ALAND,AWATER", "prefix": "gaz_", "output": "shelby"});
    s.run("gp.run", &json!({"tool": "joinField", "params": join})).unwrap();
    s.run("gp.run", &json!({"tool": "calculateGeometry", "params": {"input": "shelby"}})).unwrap();

    let check = |ds: &Dataset| {
        assert_eq!(ds.features.len(), 249, "Shelby County's tracts");
        let f = |name: &str| ds.field_index(name).unwrap_or_else(|| panic!("no field '{name}'"));
        let (geoid, land, water, area) = (f("GEOID"), f("gaz_ALAND"), f("gaz_AWATER"), f("area_km2"));
        for r in 0..ds.features.len() {
            let id = ds.value(r, geoid).to_string();
            assert!(id.starts_with("47157") && id.len() == 11, "{id}");
            let published =
                ds.value(r, land).as_f64().unwrap_or_else(|| panic!("{id}: not joined")) + ds.value(r, water).as_f64().unwrap_or(0.0);
            let got = ds.value(r, area).as_f64().unwrap() * 1e6;
            // The published areas are whole square metres: a metre either way is rounding.
            assert!((got - published).abs() <= 1e-5 * published + 1.0, "{id}: {got:.0} m², the Census Bureau {published:.0} m²");
        }
    };
    let shelby = layer(&s, "shelby").clone();
    check(&shelby);

    let project = dir.path("shelby.rgis");
    s.run("project.saveAs", &json!({"path": project})).unwrap();
    let mut reopened = Session::new(Project::default());
    reopened.run("project.open", &json!({"path": project})).unwrap();
    assert_eq!(layer(&reopened, "shelby").features, shelby.features);
    let gpkg = dir.path("shelby.gpkg");
    reopened.run("share.exportLayer", &json!({"layer": "shelby", "path": gpkg})).unwrap();
    check(&io::read_path(&gpkg).unwrap().0);
}

#[test]
fn network_routes_report_invalid_segments_but_clean_networks_are_quiet() {
    use rustgis_engine::data::{Geometry, GeometryType};
    use rustgis_engine::geom::Coord;
    for invalid in [false, true] {
        let mut s = Session::new(Project::default());
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        ds.push(
            Some(Geometry::Line(vec![
                vec![Coord::new(0.0, 0.0), Coord::new(0.01, 0.0)],
                vec![Coord::new(0.02, 0.0), Coord::new(0.03, 0.0)],
            ])),
            vec![],
        );
        if invalid {
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(f64::NAN, 0.0), Coord::new(0.02, 0.0)]])), vec![]);
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 95.0), Coord::new(0.02, 95.0)]])), vec![]);
        }
        let id = s.map_mut().add_dataset(ds);
        let mark = s.notice_mark();
        s.run("analysis.route", &json!({"layer":id, "from":[0.0,0.0], "to":[0.01,0.0], "snapDistance":1})).unwrap();
        let notices = s.notices_since(mark);
        if invalid {
            assert_eq!(notices.len(), 1, "{notices:?}");
            assert!(notices[0].text.contains("2 segments") && notices[0].text.contains("roads"), "{notices:?}");
            assert!(!notices[0].error);
        } else {
            assert!(notices.is_empty(), "{notices:?}");
        }
        for (to, expected) in
            [(0.03, "the two points aren't connected by the network"), (0.1, "a route end is more than 1 m from the network")]
        {
            let error = s.run("analysis.route", &json!({"layer":id, "from":[0.0,0.0], "to":[to,0.0], "snapDistance":1})).unwrap_err();
            if invalid {
                assert!(error.contains("2 segments") && error.contains("roads"), "{error}");
            } else {
                assert_eq!(error, expected);
            }
        }
    }
}

/// A route over a bridge and the road beneath it: joined where their vertices meet, with a notice,
/// and kept apart by a level field or by joining only line ends.
#[test]
fn network_routes_keep_a_bridge_from_the_road_beneath_it_when_asked() {
    use rustgis_engine::data::{Field, FieldType, Geometry, GeometryType, Value as Attr};
    use rustgis_engine::geom::Coord;
    let mut s = Session::new(Project::default());
    let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("layer", FieldType::Text)]);
    let line = |at: [[f64; 2]; 3]| Some(Geometry::Line(vec![at.iter().map(|c| Coord::new(c[0], c[1])).collect()]));
    ds.push(line([[4.99, 52.0], [5.0, 52.0], [5.01, 52.0]]), vec![Attr::Null]);
    ds.push(line([[5.0, 51.99], [5.0, 52.0], [5.0, 52.01]]), vec![Attr::Text("1".into())]);
    s.map_mut().add_dataset(ds);
    let mut route = |to: [f64; 2], extra: serde_json::Value| {
        let mut params = json!({"layer": "roads", "from": [4.99, 52.0], "to": to, "snapDistance": 1});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let mark = s.notice_mark();
        let run = s.run("analysis.route", &params);
        (run, s.notices_since(mark).iter().map(|n| n.text.to_string()).collect::<Vec<_>>())
    };
    let (up, along) = ([5.0, 52.01], [5.01, 52.0]);
    let (run, notices) = route(up, json!({}));
    assert!(run.is_ok());
    assert!(notices.len() == 1 && notices[0].contains("joined at 1 place(s)") && notices[0].contains("Level Field"), "{notices:?}");
    for (extra, said) in [(json!({"connect": "Line ends"}), 0), (json!({"levelField": "layer"}), 1)] {
        assert!(route(up, extra.clone()).0.unwrap_err().contains("aren't connected"), "{extra}");
        let (run, notices) = route(along, extra);
        assert!(run.is_ok());
        assert_eq!(notices.len(), said, "{notices:?}");
        assert!(notices.iter().all(|n| n.contains("1 line(s) of 'roads' have no number in layer")), "{notices:?}");
    }
    for bad in [
        json!({"connect": "nowhere"}),
        json!({"connect": true}),
        json!({"levelField": "gone"}),
        json!({"connect": "Line ends", "levelField": "layer"}),
    ] {
        assert!(route(along, bad.clone()).0.is_err(), "{bad}");
    }
}

/// `layer.addSql` prepares off the window thread directly, inside `task.run`, and inside
/// `script.run`, landing the same layer in step order with one Undo step (#4846).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn task_and_script_add_sql_run_off_window_in_step_order() {
    use rustgis_engine::analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};

    let sql = "SELECT ST_Point(1, 2) AS geom, 1 AS id";
    let add_params = json!({"sql": sql, "name": "SqlPts", "stream": false});

    // Direct read_ahead + Cancel works even without DuckDB installed.
    let mut s = Session::new(Project::default());
    let ahead = read_ahead(&mut s, "layer.addSql", &add_params).unwrap();
    assert!(ahead.reads());
    let control = Control::cancelled_once_started();
    let err = ahead.run(&control).err().expect("cancelled addSql must fail");
    assert!(err.contains("cancelled"), "{err}");
    assert!(control.looked() > 0);

    // Task containing `layer.addSql` + following step.
    s.run(
        "task.new",
        &json!({
            "name": "SqlWorkflow",
            "steps": [
                {"title": "Query", "command": "layer.addSql", "params": add_params},
                {"title": "Hide", "command": "layer.visibility", "params": {"layer": "SqlPts", "visible": false}}
            ]
        }),
    )
    .unwrap();
    let task_ahead = read_ahead(&mut s, "task.run", &json!({"task": "SqlWorkflow"})).unwrap();
    assert!(task_ahead.reads());
    let control = Control::cancelled_once_started();
    assert!(task_ahead.run(&control).err().is_some_and(|e| e.contains("cancelled")));
    assert!(control.looked() > 0);

    // Script containing `layer.addSql` + following step.
    let script = format!("layer.addSql {add_params}\nlayer.visibility {{\"layer\":\"SqlPts\",\"visible\":false}}");
    let script_ahead = read_ahead(&mut s, "script.run", &json!({"script": script})).unwrap();
    assert!(script_ahead.reads());
    let control = Control::cancelled_once_started();
    assert!(script_ahead.run(&control).err().is_some_and(|e| e.contains("cancelled")));
    assert!(control.looked() > 0);

    if !rustgis_engine::data::source::duckdb::test_runs().unwrap() {
        return;
    }

    let mut direct = Session::new(Project::default());
    direct.run("layer.addSql", &add_params).unwrap();
    direct.run("layer.visibility", &json!({"layer": "SqlPts", "visible": false})).unwrap();
    let expected = direct.map().layer_by_name("SqlPts").unwrap();

    let depth = s.undo_depth();
    let done = read_ahead(&mut s, "task.run", &json!({"task": "SqlWorkflow"})).unwrap().run(&Control::stoppable()).unwrap();
    read_land(&mut s, done).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    let from_task = s.map().layer_by_name("SqlPts").unwrap();
    assert!(!from_task.visible);
    assert_eq!(from_task.dataset.features, expected.dataset.features);

    let mut s2 = Session::new(Project::default());
    let done = read_ahead(&mut s2, "script.run", &json!({"script": script})).unwrap().run(&Control::stoppable()).unwrap();
    read_land(&mut s2, done).unwrap();
    assert_eq!(s2.undo_depth(), 1);
    let from_script = s2.map().layer_by_name("SqlPts").unwrap();
    assert!(!from_script.visible);
    assert_eq!(from_script.dataset.features, expected.dataset.features);
}

/// A STAC search's answer with one item, for a server that answers a set number of requests.
const ONE_ITEM: &[u8] = br#"{"type":"FeatureCollection","features":[{"type":"Feature","stac_version":"1.0.0","id":"a","geometry":{"type":"Point","coordinates":[7.5,46.5]},"bbox":[7.5,46.5,7.5,46.5],"properties":{"datetime":"2024-06-10T00:00:00Z"},"links":[],"assets":{}}],"links":[]}"#;

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scripts_stac_search_is_asked_on_its_worker() {
    use rustgis_engine::analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};

    let search = |api: &str| json!({"script": format!("stac.search {}", json!({"url": api, "collections": "s2"}))});

    let api = crate::range_server_fixture::serve_limited(ONE_ITEM, 1);
    let mut direct = crate::common::new_session(Project::default());
    let expected = direct.run("script.run", &search(&api)).unwrap();

    // A server that answers once: the worker's request is the only one.
    let api = crate::range_server_fixture::serve_limited(ONE_ITEM, 1);
    let mut s = crate::common::new_session(Project::default());
    let ahead = read_ahead(&mut s, "script.run", &search(&api)).unwrap();
    assert!(ahead.reads(), "the script's search is asked on a thread of its own");
    let done = ahead.run(&Control::stoppable()).unwrap();
    assert!(s.map().layer_by_name("STAC footprints").is_none(), "nothing is added before the run lands");
    let out = read_land(&mut s, done).unwrap();
    assert_eq!(out, expected);
    assert!(s.map().layer_by_name("STAC footprints").is_some());

    // Cancelled before it asks: the server's one answer is still there to be had.
    let api = crate::range_server_fixture::serve_limited(ONE_ITEM, 1);
    let mut s = crate::common::new_session(Project::default());
    let control = Control::cancelled_once_started();
    let err = read_ahead(&mut s, "script.run", &search(&api)).unwrap().run(&control).err().expect("cancelled");
    assert!(err.contains("cancelled"), "{err}");
    assert!(s.map().layers.is_empty());
    s.run("script.run", &search(&api)).unwrap();
}

/// The worker is given no saved login, so a search that would send one stays on the session.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scripts_stac_search_with_a_saved_login_is_not_asked_on_a_worker() {
    use rustgis_engine::cmd::reads::read_ahead;

    let api = "http://127.0.0.1:9/v1";
    let mut s = crate::common::new_session(Project::default());
    s.connections.connections.push(
        serde_json::from_value(
            json!({"id": "keyed", "name": "Keyed", "kind": "stac", "address": api, "auth": "header", "keyName": "X-Key"}),
        )
        .unwrap(),
    );
    let script = json!({"script": format!("stac.search {}", json!({"url": api}))});
    assert!(!read_ahead(&mut s, "script.run", &script).is_ok_and(|ahead| ahead.reads()));
    // Asked anonymously, it sends none.
    let script = json!({"script": format!("stac.search {}", json!({"url": api, "anonymous": true}))});
    assert!(read_ahead(&mut s, "script.run", &script).unwrap().reads());
}

/// A later line that would send the saved login stays on the session too: the worker, which doesn't
/// have the login, doesn't ask for it without one.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scripts_later_stac_search_with_a_saved_login_is_not_asked_without_it() {
    use rustgis_engine::analysis::control::Control;
    use rustgis_engine::cmd::reads::read_ahead;

    let (base, asked) = crate::range_server_fixture::serve_files(vec![("/catalog.json".into(), EMPTY_CATALOG.into())]);
    let api = format!("{base}/catalog.json");
    let mut s = crate::common::new_session(Project::default());
    let script = json!({"script": format!(
        "stac.search {}\nstac.search {}",
        json!({"url": api, "anonymous": true}),
        json!({"url": api, "footprints": false})
    )});
    // Without a login, both lines are the worker's.
    read_ahead(&mut s, "script.run", &script).unwrap().run(&Control::new()).unwrap();
    assert_eq!(std::mem::take(&mut *asked.lock().unwrap()).len(), 2);

    s.connections.connections.push(
        serde_json::from_value(
            json!({"id": "keyed", "name": "Keyed", "kind": "stac", "address": base, "auth": "header", "keyName": "X-Key"}),
        )
        .unwrap(),
    );
    read_ahead(&mut s, "script.run", &script).unwrap().run(&Control::new()).unwrap();
    assert_eq!(asked.lock().unwrap().len(), 1, "only the anonymous search is asked by the worker");

    // A login saved while the worker searched without one: its answer isn't the run's.
    let keyed = std::mem::take(&mut s.connections.connections);
    let script = json!({"script": format!("stac.search {}", json!({"url": api}))});
    let done = read_ahead(&mut s, "script.run", &script).unwrap().run(&Control::new()).unwrap();
    s.connections.connections = keyed;
    asked.lock().unwrap().clear();
    let err = rustgis_engine::cmd::reads::read_land(&mut s, done).unwrap_err();
    assert!(err.contains("account changed"), "{err}");
    assert!(asked.lock().unwrap().is_empty(), "nothing is asked without the login");
}

/// A static catalog with nothing in it.
const EMPTY_CATALOG: &str = r#"{"type":"Catalog","id":"c","stac_version":"1.0.0","description":"","links":[]}"#;

/// What the worker's search left out is said, with its code, as the run lands.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scripts_stac_search_on_its_worker_says_what_it_left_out() {
    use rustgis_engine::analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    use rustgis_engine::data::loss::LossCode;

    let lossy = EMPTY_CATALOG.replace(r#""links":[]"#, r#""links":[{"rel":"child","href":"ftp://files.example/catalog.json"}]"#);
    let (base, asked) =
        crate::range_server_fixture::serve_files(vec![("/lossy.json".into(), lossy.into()), ("/clean.json".into(), EMPTY_CATALOG.into())]);
    let losses = |s: &Session| s.notices.iter().filter_map(|n| Some((n.loss()?, n.text.clone()))).collect::<Vec<_>>();
    for (name, lost) in [("lossy", 1), ("clean", 0)] {
        let script = json!({"script": format!("stac.search {}", json!({"url": format!("{base}/{name}.json")}))});
        let mut here = crate::common::new_session(Project::default());
        let expected = here.run("script.run", &script).unwrap();
        let mut s = crate::common::new_session(Project::default());
        let done = read_ahead(&mut s, "script.run", &script).unwrap().run(&Control::new()).unwrap();
        assert!(losses(&s).is_empty(), "nothing is said before the run lands");
        let before = asked.lock().unwrap().len();
        assert_eq!(read_land(&mut s, done).unwrap(), expected);
        assert_eq!(asked.lock().unwrap().len(), before, "{name}: the worker's answer is taken");
        assert_eq!(losses(&s), losses(&here));
        assert_eq!(losses(&s).iter().filter(|(code, _)| *code == LossCode::DroppedCatalogLink).count(), lost, "{name}");
    }
}

/// Each of a script's searches takes its own answer, one that uses an earlier line's selection
/// included; from one that is no longer the search the worker made, the run asks again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scripts_stac_searches_take_only_the_answers_to_the_same_searches() {
    use rustgis_engine::analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};

    let (base, asked) = crate::range_server_fixture::serve_files(vec![
        ("/a.json".into(), EMPTY_CATALOG.into()),
        ("/b.json".into(), EMPTY_CATALOG.into()),
        ("/c.json".into(), EMPTY_CATALOG.into()),
    ]);
    let session = || {
        let mut s = crate::common::new_session(Project::default());
        let mut points = rustgis_data::Dataset::new("pts", rustgis_data::GeometryType::Point, vec![]);
        points.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(7.5, 46.5))), vec![]);
        s.map_mut().add_dataset(points);
        s
    };
    let search = |name: &str, more: Value| {
        let mut q = json!({"url": format!("{base}/{name}.json")});
        q.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        format!("stac.search {q}")
    };
    let lines = [
        search("a", json!({})),
        r#"select.all {"layer": "pts"}"#.to_string(),
        search("b", json!({"intersects": "selection", "layer": "pts"})),
        search("c", json!({"bbox": "view"})),
    ];
    let script = json!({"script": lines.join("\n")});
    let taken = || std::mem::take(&mut *asked.lock().unwrap());

    let mut s = session();
    let done = read_ahead(&mut s, "script.run", &script).unwrap().run(&Control::new()).unwrap();
    assert_eq!(taken(), ["/a.json", "/b.json", "/c.json"]);
    let out = read_land(&mut s, done).unwrap();
    assert!(taken().is_empty(), "each search takes the worker's answer");
    assert_eq!(out["ran"][2]["result"]["intersects"]["type"], "Point");

    // The map moved while the worker searched its old extent.
    let mut s = session();
    let done = read_ahead(&mut s, "script.run", &script).unwrap().run(&Control::new()).unwrap();
    taken();
    s.run("map.goToXY", &json!({"lon": 100.0, "lat": 10.0, "scale": 100_000})).unwrap();
    read_land(&mut s, done).unwrap();
    assert_eq!(taken(), ["/c.json"], "only the search of the view is asked again");
}

/// Cancel while the server holds its answer ends the worker's run once the request does, and adds nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scripts_stac_search_is_cancelled_while_its_server_answers() {
    use rustgis_engine::analysis::control::Control;
    use rustgis_engine::cmd::reads::read_ahead;

    let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (base, _) = crate::range_server_fixture::serve_gated(ONE_ITEM.to_vec(), false, Some(gate.clone()));
    let script = json!({"script": format!("stac.search {}", json!({"url": base}))});
    let mut s = crate::common::new_session(Project::default());
    let ahead = read_ahead(&mut s, "script.run", &script).unwrap();
    let control = Control::stoppable();
    let stop = control.clone();
    let (ran, answered) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new().spawn(move || ran.send(ahead.run(&control).err()).unwrap()).unwrap();
    assert!(answered.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "the server holds its answer");
    stop.cancel();
    gate.store(true, std::sync::atomic::Ordering::Relaxed);
    let err = answered.recv().unwrap().expect("cancelled");
    worker.join().unwrap();
    assert!(err.contains("cancelled"), "{err}");
    assert!(s.map().layers.is_empty());
}

/// Only the user's own run is made ahead: another caller's script asks nothing on a worker.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scripts_stac_search_of_another_caller_is_not_asked_on_a_worker() {
    use rustgis_engine::cmd::reads::read_ahead;
    use rustgis_engine::policy::{Effects, Revocation, Scope};

    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let mut s = crate::common::new_session(Project::default());
    let script = json!({"script": "stac.search {\"url\": \"http://127.0.0.1:9/v1\"}"});
    let reads = s
        .with_scope(Scope::assistant(6442, std::sync::Arc::new(Live)), |s| {
            read_ahead(s, "script.run", &script).is_ok_and(|ahead| ahead.reads())
        })
        .unwrap();
    assert!(!reads);
}
