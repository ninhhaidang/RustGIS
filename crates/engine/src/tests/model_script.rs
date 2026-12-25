//! `model.script` (#4443): a model written as Script pane lines.

use serde_json::{Value, json};

use super::world;

fn chain(output: &str) -> Value {
    json!({"nodes": [
        {"id": "i1", "kind": "input", "layer": "Cities"},
        {"id": "i2", "kind": "input", "layer": "Countries"},
        {"id": "t1", "kind": "tool", "tool": "buffer", "params": {"distance": 20}},
        {"id": "t2", "kind": "tool", "tool": "clip"},
        {"id": "o1", "kind": "output", "name": output}],
        "edges": [
            {"from": "i1", "fromPort": "out", "to": "t1", "toPort": "input"},
            {"from": "t1", "fromPort": "out", "to": "t2", "toPort": "input"},
            {"from": "i2", "fromPort": "out", "to": "t2", "toPort": "clip"},
            {"from": "t2", "fromPort": "out", "to": "o1", "toPort": "in"}]})
}

fn layers(s: &crate::Session) -> Vec<(String, usize)> {
    s.map().layers.iter().map(|l| (l.name.clone(), l.dataset.features.len())).collect()
}

#[test]
fn a_models_script_gives_the_layers_its_run_gives() {
    let graph = chain("Near \"cities\"\n2");
    let mut run = world();
    run.run("model.run", &json!({"graph": graph})).unwrap();

    let mut scripted = world();
    let before = layers(&scripted);
    let v = scripted.run("model.script", &json!({"graph": graph})).unwrap();
    assert_eq!(layers(&scripted), before, "writing the script runs nothing");
    let text = v["text"].as_str().unwrap();
    scripted.run("script.run", &json!({"script": text})).unwrap();

    // The script keeps the intermediate layer, and says how to remove it.
    let remove = text.lines().find_map(|l| l.strip_prefix("# layer.remove ")).unwrap();
    scripted.run("layer.remove", &serde_json::from_str(remove).unwrap()).unwrap();
    assert_eq!(layers(&scripted), layers(&run));
}

#[test]
fn a_taken_output_name_is_numbered_as_a_run_numbers_it() {
    let mut s = world();
    let v = s.run("model.script", &json!({"graph": chain("cities")})).unwrap();
    let text = v["text"].as_str().unwrap();
    assert!(text.contains(r#""output":"cities 2""#), "{text}");
}

#[test]
fn a_model_that_cant_be_written_as_a_script_says_why() {
    let mut s = world();
    let mut refused = |params: Value, why: &str| {
        let e = s.run("model.script", &params).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
    };
    let one = |tool: &str, params: Value| {
        json!({"graph": {"nodes": [
            {"id": "i1", "kind": "input", "layer": "Countries"},
            {"id": "t1", "kind": "tool", "tool": tool, "params": params},
            {"id": "o1", "kind": "output", "name": "Out"}],
            "edges": [
                {"from": "i1", "fromPort": "out", "to": "t1", "toPort": "input"},
                {"from": "i1", "fromPort": "out", "to": "t1", "toPort": "split"},
                {"from": "t1", "fromPort": "out", "to": "o1", "toPort": "in"}]}})
    };
    let read = json!({"graph": {"nodes": [
        {"id": "i1", "kind": "input", "layer": "Countries"},
        {"id": "s", "kind": "tool", "tool": "selectByAttributes", "params": {"where": "1 = 1"}},
        {"id": "b", "kind": "tool", "tool": "buffer", "params": {"distance": 1}}],
        "edges": [{"from": "i1", "fromPort": "out", "to": "s", "toPort": "input"},
                  {"from": "s", "fromPort": "out", "to": "b", "toPort": "input"}]}});
    refused(read, "makes no new layer");
    refused(one("split", json!({})), "isn't known before it runs");
    refused(json!({"graph": {"nodes": []}}), "Add a tool");
    s.run("model.new", &json!({"name": "From disk", "graph": chain("Out"), "imported": true})).unwrap();
    let e = s.run("model.script", &json!({"name": "From disk"})).unwrap_err().to_string();
    assert!(e.contains("came in a file"), "{e}");
}

/// A graph of `tools` over Cities: `(id, tool, params, input's id)`, and `outputs` as `(name, of)`.
fn over_cities(tools: &[(&str, &str, Value, &str)], outputs: &[(&str, &str)]) -> Value {
    let mut nodes = vec![json!({"id": "i", "kind": "input", "layer": "Cities"})];
    let mut edges = Vec::new();
    for (k, (id, tool, params, from)) in tools.iter().enumerate() {
        nodes.push(json!({"id": id, "kind": "tool", "tool": tool, "params": params, "x": 200, "y": k * 100}));
        edges.push(json!({"from": from, "fromPort": "out", "to": id, "toPort": "input"}));
    }
    for (k, (name, of)) in outputs.iter().enumerate() {
        let id = format!("o{k}");
        nodes.push(json!({"id": id, "kind": "output", "name": name, "x": 500, "y": k * 100}));
        edges.push(json!({"from": of, "fromPort": "out", "to": id, "toPort": "in"}));
    }
    json!({"nodes": nodes, "edges": edges})
}

#[test]
fn a_port_of_many_layers_gets_their_names_as_a_list() {
    let graph = json!({"nodes": [
        {"id": "i1", "kind": "input", "layer": "Cities"},
        {"id": "i2", "kind": "input", "layer": "Cities"},
        {"id": "t", "kind": "tool", "tool": "merge"}],
        "edges": [
            {"from": "i1", "fromPort": "out", "to": "t", "toPort": "inputs"},
            {"from": "i2", "fromPort": "out", "to": "t", "toPort": "inputs"}]});
    let mut s = world();
    let text = s.run("model.script", &json!({"graph": graph})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(text.contains(r#""inputs":["Cities","Cities"]"#), "{text}");
}

#[test]
fn a_graph_passed_under_a_files_models_name_is_refused() {
    let mut s = world();
    s.run("model.new", &json!({"name": "From disk", "graph": chain("Out"), "imported": true})).unwrap();
    let e = s.run("model.script", &json!({"name": "from disk", "graph": chain("Out")})).unwrap_err().to_string();
    assert!(e.contains("came in a file"), "{e}");
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&e).map(|code| code.spec().id), Some("error.operation-not-permitted"));
}

/// Each new layer as a run or a script leaves it: its feature count and first shape.
fn made(s: &crate::Session, before: &[u32]) -> Vec<(usize, String)> {
    let new = s.map().layers.iter().filter(|l| !before.contains(&l.id));
    let mut made: Vec<_> =
        new.map(|l| (l.dataset.features.len(), format!("{:?}", l.dataset.features.first().map(|f| &f.geometry)))).collect();
    made.sort();
    made
}

#[test]
fn a_script_makes_what_the_run_makes_whatever_the_names_and_the_order() {
    let names = [None, Some("Buffer"), Some("Cities_Buffer")];
    // Four cities still give different buffers and a many-to-one dissolve in every naming case.
    let mut base = world();
    let cities = base.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap();
    cities.dataset.features.truncate_rows(4);
    cities.touch_geometry();
    let mut taken = crate::Session::new(base.project.clone());
    taken.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 1, "output": "Buffer"}})).unwrap();
    for (case, (a, c, own, flip, taken_map)) in names
        .iter()
        .flat_map(|a| names.iter().map(move |c| (a, c)))
        .flat_map(|(a, c)| [None, Some("Buffer")].map(|own| (a, c, own)))
        .flat_map(|(a, c, own)| [false, true].map(|flip| (a, c, own, flip)))
        .flat_map(|(a, c, own, flip)| [false, true].map(|t| (a, c, own, flip, t)))
        .enumerate()
    {
        let (ya, yb) = if flip { (100, 0) } else { (0, 100) };
        let mut params = json!({"distance": 10});
        if let Some(own) = own {
            params["output"] = json!(own);
        }
        let mut nodes = vec![
            json!({"id": "i", "kind": "input", "layer": "Cities"}),
            json!({"id": "a", "kind": "tool", "tool": "buffer", "params": params, "x": 200, "y": ya}),
            json!({"id": "b", "kind": "tool", "tool": "buffer", "params": {"distance": 20}, "x": 200, "y": yb}),
            json!({"id": "c", "kind": "tool", "tool": "dissolve", "x": 300, "y": yb}),
        ];
        let mut edges = vec![
            json!({"from": "i", "fromPort": "out", "to": "a", "toPort": "input"}),
            json!({"from": "i", "fromPort": "out", "to": "b", "toPort": "input"}),
            json!({"from": "b", "fromPort": "out", "to": "c", "toPort": "input"}),
        ];
        for (of, name) in [("a", a), ("c", c)] {
            if let Some(name) = name {
                let id = format!("o{of}");
                nodes.push(json!({"id": id, "kind": "output", "name": name, "x": 500, "y": 0}));
                edges.push(json!({"from": of, "fromPort": "out", "to": id, "toPort": "in"}));
            }
        }
        let graph = json!({"nodes": nodes, "edges": edges});
        let project = if taken_map { taken.project.clone() } else { base.project.clone() };
        let mut run = crate::Session::new(project.clone());
        let before: Vec<u32> = run.map().layers.iter().map(|l| l.id).collect();
        run.run("model.run", &json!({"graph": graph})).unwrap();
        let mut scripted = crate::Session::new(project);
        let v = scripted.run("model.script", &json!({"graph": graph})).unwrap();
        let text = v["text"].as_str().unwrap();
        scripted.run("script.run", &json!({"script": text})).unwrap();
        for line in text.lines().filter_map(|l| l.strip_prefix("# layer.remove ")) {
            scripted.run("layer.remove", &serde_json::from_str(line).unwrap()).unwrap();
        }
        assert_eq!(made(&scripted, &before), made(&run, &before), "case {case}: {text}");
        // `Cities_Buffer` is left out: a run gives that default to a result nothing named and numbers
        // the output that asked for it, which the script doesn't.
        for (of, id) in [("a", "a"), ("c", "c")].into_iter().filter(|(of, _)| {
            graph["nodes"].as_array().unwrap().iter().all(|n| n["id"] != format!("o{of}") || n["name"] != "Cities_Buffer")
        }) {
            if graph["edges"].as_array().unwrap().iter().any(|e| e["from"] == of && e["to"] == format!("o{of}")) {
                let name = v["layers"][id].as_str().unwrap();
                let shape = |s: &crate::Session| {
                    s.map().layer_by_name(name).map(|l| format!("{:?}", l.dataset.features.first().map(|f| &f.geometry)))
                };
                assert_eq!(shape(&scripted), shape(&run), "case {case}, {name}: {text}");
            }
        }
        for name in v["layers"].as_object().unwrap().values().filter(|_| text.lines().all(|l| !l.starts_with("# layer.remove"))) {
            assert!(scripted.map().layer_by_name(name.as_str().unwrap()).is_some(), "case {case}: {text}");
        }
    }
}

/// The lists `model.script` trusts, checked against what each tool does.
#[test]
fn each_tool_a_script_names_makes_that_layer_and_the_others_make_none() {
    let mut s = world();
    s.run("gp.run", &json!({"tool": "polygonToLine", "params": {"input": "Countries", "output": "Lines"}})).unwrap();
    s.run("gp.run", &json!({"tool": "idwInterpolation", "params": {"input": "Cities", "field": "pop_max", "output": "Raster"}})).unwrap();
    let base = s.project.clone();
    let cases = [
        ("a5Aggregate", json!({"input": "Cities"})),
        ("a5Grid", json!({})),
        ("buffer", json!({"input": "Cities", "distance": 5})),
        ("checkGeometry", json!({"input": "Countries"})),
        ("clip", json!({"input": "Cities", "clip": "Countries"})),
        ("contour", json!({"input": "Raster", "interval": 1_000_000})),
        ("convexHull", json!({"input": "Cities"})),
        ("countPoints", json!({"polygons": "Countries", "points": "Cities"})),
        ("dissolve", json!({"input": "Countries"})),
        ("erase", json!({"input": "Cities", "erase": "Countries"})),
        ("featureEnvelopeToPolygon", json!({"input": "Countries"})),
        ("featureToPoint", json!({"input": "Countries"})),
        ("featureVerticesToPoints", json!({"input": "Countries"})),
        ("identity", json!({"input": "Cities", "overlay": "Countries"})),
        ("idwInterpolation", json!({"input": "Cities", "field": "pop_max"})),
        ("intersect", json!({"input": "Cities", "overlay": "Countries"})),
        ("kernelDensity", json!({"input": "Cities", "crs": "EPSG:3857"})),
        ("merge", json!({"inputs": ["Cities", "Cities"]})),
        ("near", json!({"input": "Cities", "near": "Countries"})),
        ("pointsAlongLines", json!({"input": "Lines", "distance": 500})),
        ("polygonToLine", json!({"input": "Countries"})),
        ("repairGeometry", json!({"input": "Countries"})),
        ("serviceArea", json!({"network": "Lines", "facilities": "Cities"})),
        ("simplify", json!({"input": "Countries", "tolerance": 1})),
        ("spatialJoin", json!({"target": "Cities", "join": "Countries"})),
        ("splitLineAtVertices", json!({"input": "Lines"})),
        ("symmetricalDifference", json!({"input": "Countries", "overlay": "Countries"})),
        ("textureShading", json!({"input": "Raster"})),
        ("tissot", json!({})),
        ("union", json!({"input": "Countries", "overlay": "Countries"})),
        ("unsplitLine", json!({"input": "Lines"})),
        ("update", json!({"input": "Countries", "update": "Countries"})),
        ("xyTableToPoint", json!({"input": "Cities", "x": "pop_max", "y": "pop_max", "crs": "EPSG:3857"})),
        ("zonalStats", json!({"raster": "Raster", "polygons": "Countries"})),
        ("calculateGeometry", json!({"input": "Countries", "property": "area"})),
        ("compareRepairs", json!({"input": "Countries"})),
        ("odCostMatrix", json!({"network": "Lines", "origins": "Cities", "destinations": "Cities"})),
        ("pivotTable", json!({"input": "Cities", "pivot": "name", "value": "pop_max"})),
        ("selectByAttributes", json!({"input": "Cities", "where": "pop_max > 1"})),
        ("selectByLocation", json!({"input": "Cities", "select": "Countries"})),
        ("summaryStatistics", json!({"input": "Cities", "field": "pop_max"})),
        ("tabulateArea", json!({"raster": "Raster", "zones": "Countries"})),
        ("tabulateIntersection", json!({"zones": "Countries", "classes": "Countries"})),
    ];
    let listed = crate::model::SCRIPT_NAMED.len() + crate::model::SCRIPT_NO_LAYER.len();
    assert_eq!(cases.len(), listed, "a case for each tool a script writes");
    for (tool, mut params) in cases {
        let named = crate::model::SCRIPT_NAMED.contains(&tool);
        assert!(named || crate::model::SCRIPT_NO_LAYER.contains(&tool), "{tool}");
        if named {
            params["output"] = json!("Zz ");
        }
        let mut s = crate::Session::new(base.clone());
        let before: Vec<u32> = s.map().layers.iter().map(|l| l.id).collect();
        let ran = s.run("gp.run", &json!({"tool": tool, "params": params}));
        let new: Vec<&str> = s.map().layers.iter().filter(|l| !before.contains(&l.id)).map(|l| l.name.as_str()).collect();
        if named {
            ran.unwrap_or_else(|e| panic!("{tool}: {e}"));
            assert_eq!(new, ["Zz"], "{tool}");
        } else {
            assert!(new.is_empty(), "{tool} added {new:?}");
        }
    }
}

#[test]
fn a_model_saved_as_steps_is_refused_by_name() {
    let mut s = world();
    s.run("model.new", &json!({"name": "Steps", "steps": [{"tool": "buffer", "params": {"input": "Cities", "distance": 5}}]})).unwrap();
    let e = s.run("model.script", &json!({"name": "Steps"})).unwrap_err().to_string();
    assert!(e.contains("saved as steps"), "{e}");
}

#[test]
fn a_tool_whose_result_isnt_known_is_refused_even_at_the_end() {
    for (tool, params) in [("split", json!({"split": "Countries"})), ("joinField", json!({}))] {
        let graph = over_cities(&[("t", tool, params, "i")], &[]);
        let mut graph = graph;
        if tool == "joinField" {
            graph["edges"][0]["toPort"] = json!("target");
            graph["nodes"][1]["params"] = json!({"joinTable": "Countries", "targetField": "name", "joinField": "name"});
        }
        let e = world().run("model.script", &json!({"graph": graph})).unwrap_err().to_string();
        assert!(e.contains("isn't known before it runs"), "{tool}: {e}");
    }
}

#[test]
fn a_name_over_200_characters_is_refused() {
    let e = world().run("model.script", &json!({"graph": chain(&"a".repeat(201))})).unwrap_err().to_string();
    assert!(e.contains("over 200"), "{e}");
}

#[test]
fn an_output_takes_its_name_before_a_result_nothing_named() {
    let graph =
        over_cities(&[("a", "buffer", json!({"distance": 10}), "i"), ("b", "buffer", json!({"distance": 20}), "a")], &[("Buffer", "b")]);
    let v = world().run("model.script", &json!({"graph": graph})).unwrap();
    assert_eq!(v["layers"]["b"], "Buffer", "{v}");
}

#[test]
fn an_output_of_a_tool_that_makes_no_layer_is_refused_as_a_run_refuses_it() {
    let graph = over_cities(&[("t", "summaryStatistics", json!({"field": "pop_max"}), "i")], &[("Stats", "t")]);
    assert!(world().run("model.run", &json!({"graph": graph})).is_err());
    let e = world().run("model.script", &json!({"graph": graph})).unwrap_err().to_string();
    assert!(e.contains("makes no new layer"), "{e}");
}

#[test]
fn a_file_named_after_a_result_nothing_named_is_refused() {
    let params = json!({"minZoom": 0, "maxZoom": 1});
    let graph = over_cities(&[("a", "buffer", json!({"distance": 10}), "i"), ("t", "vectorToPmtiles", params, "a")], &[]);
    let e = world().run("model.script", &json!({"graph": graph})).unwrap_err().to_string();
    assert!(e.contains("writes a file"), "{e}");
}

#[test]
fn a_numbered_name_over_200_characters_is_refused() {
    let long = "a".repeat(200);
    let graph = over_cities(
        &[("a", "buffer", json!({"distance": 10}), "i"), ("b", "buffer", json!({"distance": 20}), "i")],
        &[(&long, "a"), (&long, "b")],
    );
    let e = world().run("model.script", &json!({"graph": graph})).unwrap_err().to_string();
    assert!(e.contains("over 200"), "{e}");
}

#[test]
fn outputs_of_one_name_are_numbered_in_the_order_the_run_reaches_them() {
    // The tools run top to bottom, their output nodes bottom to top.
    let mut graph = over_cities(
        &[("a", "buffer", json!({"distance": 10}), "i"), ("b", "buffer", json!({"distance": 20}), "i")],
        &[("Out", "a"), ("Out", "b")],
    );
    for (id, y) in [("o0", 100), ("o1", 0)] {
        let node = graph["nodes"].as_array_mut().unwrap().iter_mut().find(|n| n["id"] == id).unwrap();
        node["x"] = json!(500);
        node["y"] = json!(y);
    }
    let v = world().run("model.script", &json!({"graph": graph})).unwrap();
    assert_eq!((v["layers"]["b"].as_str(), v["layers"]["a"].as_str()), (Some("Out"), Some("Out 2")), "{v}");
}

#[test]
fn a_tools_own_output_name_is_taken_when_it_runs() {
    let graph = over_cities(
        &[("a", "buffer", json!({"distance": 10, "output": "Buffer"}), "i"), ("b", "buffer", json!({"distance": 20}), "i")],
        &[("Buffer", "b")],
    );
    let v = world().run("model.script", &json!({"graph": graph})).unwrap();
    assert_eq!((v["layers"]["a"].as_str(), v["layers"]["b"].as_str()), (Some("Buffer"), Some("Buffer 2")), "{v}");
}

#[test]
fn a_temporary_name_counts_when_an_output_renames_another() {
    let graph = over_cities(
        &[("a", "buffer", json!({"distance": 10, "output": "Final"}), "i"), ("b", "dissolve", json!({}), "a")],
        &[("Final", "b")],
    );
    let v = world().run("model.script", &json!({"graph": graph})).unwrap();
    assert_eq!(v["layers"]["b"], "Final 2", "{v}");
}

#[test]
fn a_typed_layer_that_isnt_on_the_map_is_refused() {
    let graph = json!({"nodes": [
        {"id": "a", "kind": "tool", "tool": "buffer", "params": {"input": "Cities", "distance": 1}, "x": 0},
        {"id": "b", "kind": "tool", "tool": "buffer", "params": {"input": "Cities_Buffer", "distance": 2}, "x": 200}],
        "edges": []});
    let e = world().run("model.script", &json!({"graph": graph})).unwrap_err().to_string();
    assert!(e.contains("isn't on the map"), "{e}");
}

#[test]
fn a_file_of_a_tools_result_is_refused_though_an_output_renames_it() {
    let params = json!({"minZoom": 0, "maxZoom": 1});
    let graph = over_cities(&[("a", "buffer", json!({"distance": 10}), "i"), ("t", "vectorToPmtiles", params, "a")], &[("Final", "a")]);
    let e = world().run("model.script", &json!({"graph": graph})).unwrap_err().to_string();
    assert!(e.contains("writes a file"), "{e}");
}

#[test]
fn a_numbered_default_name_is_said() {
    let mut s = world();
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 1, "output": "Buffer"}})).unwrap();
    s.run("model.script", &json!({"graph": over_cities(&[("a", "buffer", json!({"distance": 10}), "i")], &[])})).unwrap();
    assert!(s.notices.iter().any(|n| n.text.contains("written numbered")));
}

#[test]
fn a_tool_that_writes_a_file_is_refused_even_on_an_input_layer() {
    let graph = over_cities(&[("t", "vectorToPmtiles", json!({"minZoom": 0, "maxZoom": 1}), "i")], &[]);
    let e = world().run("model.script", &json!({"graph": graph})).unwrap_err().to_string();
    assert!(e.contains("writes a file"), "{e}");
}

#[test]
fn a_typed_tables_name_is_not_taken_by_a_layer() {
    let mut s = world();
    s.run("gp.run", &json!({"tool": "summaryStatistics", "params": {"input": "Cities", "field": "pop_max"}})).unwrap();
    s.project.tables[0].name = "Stats".into();
    let graph = json!({"nodes": [
        {"id": "a", "kind": "tool", "tool": "buffer", "params": {"input": "Cities", "distance": 1}, "x": 0},
        {"id": "b", "kind": "tool", "tool": "summaryStatistics", "params": {"input": "Stats", "field": "pop_max"}, "x": 200},
        {"id": "o", "kind": "output", "name": "Stats", "x": 400}],
        "edges": [{"from": "a", "fromPort": "out", "to": "o", "toPort": "in"}]});
    let v = s.run("model.script", &json!({"graph": graph})).unwrap();
    assert_eq!(v["layers"]["a"], "Stats 2", "{v}");
}
