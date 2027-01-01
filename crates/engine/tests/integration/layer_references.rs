//! References in maps, saved steps, and model graphs when a layer is renamed or removed.

use crate::common::layer_fixtures::with_raster;
use crate::common::raster_fixture::dem_b64;
use crate::common::world;
use rustgis_engine::Session;
use serde_json::{Value, json};

#[test]
fn map_rename_names_any_map_and_what_shows_it_follows() {
    use rustgis_map::layout::ElementKind;
    use rustgis_map::presentation::PageKind;
    let mut s = world();
    let first = s.map().name.clone();
    s.run("layout.new", &json!({"page": "a4"})).unwrap();
    s.run("presentation.new", &Value::Null).unwrap();
    s.run("presentation.mapPage", &Value::Null).unwrap();
    s.run("offline.download", &json!({"name": "Paris", "extent": [1.0, 48.0, 4.0, 50.0]})).unwrap();
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    // The Browser renames a map that isn't in view, which stays out of view.
    let r = s.run("map.rename", &json!({"map": first.to_uppercase(), "name": "Atlas"})).unwrap();
    assert_eq!((r["name"].as_str(), s.map().name.as_str()), (Some("Atlas"), "Second"));
    let shown = |s: &Session| {
        let frames: Vec<String> = s.project.layouts[0]
            .elements
            .iter()
            .filter_map(|e| match &e.kind {
                ElementKind::MapFrame { map, .. } => Some(map.clone()),
                _ => None,
            })
            .collect();
        let pages: Vec<String> = s.project.presentations[0]
            .pages
            .iter()
            .filter_map(|p| match &p.kind {
                PageKind::Map { map, .. } => Some(map.clone()),
                _ => None,
            })
            .collect();
        (frames, pages, s.project.offline_areas[0].map.clone())
    };
    assert_eq!(shown(&s), (vec!["Atlas".to_string()], vec!["Atlas".to_string()], "Atlas".to_string()));
    // One undo step puts the name back everywhere.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(shown(&s), (vec![first.clone()], vec![first.clone()], first.clone()));
    assert!(s.project.maps.iter().any(|m| m.name == first));
    assert!(s.run("map.rename", &json!({"map": "Nowhere", "name": "X"})).is_err());
    // A selector that isn't a name never falls back to the active map.
    for m in [json!(0), json!(true), json!(["Atlas"])] {
        assert!(s.run("map.rename", &json!({"map": m, "name": "X"})).is_err(), "{m}");
    }
    assert_eq!(s.map().name, "Second");
}

/// Compares all project state except the geometry cache revision invalidated by undo.
fn renamed_project_state(s: &Session) -> Value {
    let mut value = serde_json::to_value(&s.project).unwrap();
    for map in value["maps"].as_array_mut().unwrap() {
        for layer in map["layers"].as_array_mut().unwrap() {
            layer.as_object_mut().unwrap().remove("geometry_rev");
        }
    }
    value
}

fn add_editing_and_project_references(s: &mut Session) {
    s.run("report.new", &json!({"layer": "Countries", "name": "Report", "fields": ["name"]})).unwrap();
    let graph = json!({
        "nodes": [
            {"id": "i1", "kind": "input", "x": 0, "y": 0, "layer": "Countries"},
            {"id": "o1", "kind": "output", "x": 240, "y": 0, "name": "Kept"}
        ],
        "edges": [{"from": "i1", "fromPort": "out", "to": "o1", "toPort": "in"}]
    });
    s.run("model.new", &json!({"name": "Model", "graph": graph})).unwrap();
    s.run("data.relate", &json!({"name": "Country of city", "origin": "Countries", "originKey": "name", "destination": "Cities", "destinationKey": "adm0name"}))
        .unwrap();
    s.run("topology.rules", &json!({"add": {"rule": "mustBeCoveredBy", "layer": "Cities", "by": "Countries"}})).unwrap();
    s.run("edit.elevation", &json!({"mode": "surface", "surface": "dem"})).unwrap();
    s.run("imagery.workspace", &json!({"kind": "reality", "name": "Heights", "images": ["dem"]})).unwrap();
}

#[test]
fn removal_distinguishes_literal_list_names_from_step_references() {
    for (inputs, literal) in [(json!("%1;Countries"), true), (json!(["%1", "Countries"]), false), (json!("%1"), false)] {
        let mut s = world();
        s.run("layer.rename", &json!({"layer":"Lakes","name":"%1"})).unwrap();
        s.run(
            "model.new",
            &json!({"name":"Merged","steps":[
                {"tool":"buffer","params":{"input":"Cities","distance":10}},
                {"tool":"merge","params":{"inputs":inputs}}
            ]}),
        )
        .unwrap();
        let mark = s.notice_mark();
        s.run("layer.remove", &json!({"layer":"%1"})).unwrap();
        assert_eq!(s.notices_since(mark).iter().any(|n| n.text.contains("1 model input")), literal, "{inputs}");
    }
}

#[test]
fn removal_counts_array_inputs_in_saved_steps() {
    let mut s = world();
    s.run(
        "model.new",
        &json!({"name":"Merged", "steps":[
            {"tool":"merge","params":{"inputs":["Countries"," Cities ","countries"]}}
        ]}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer":["Countries","Cities"]})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("2 model inputs")));
}

#[test]
fn removal_counts_only_effective_join_field_aliases_in_steps() {
    let mut s = world();
    s.run("layer.rename", &json!({"layer":"Lakes","name":"%1"})).unwrap();
    s.run(
        "model.new",
        &json!({"name":"Joined","steps":[
            {"tool":"joinField","params":{
                "target":" ", "input":"Cities", "target_layer":"Rivers", "targetField":"name",
                "joinTable":null, "join":"", "source":"Countries", "join_table":"Rivers"
            }},
            {"tool":"joinField","params":{
                "input":"%1", "target_layer":"Rivers", "targetField":"name",
                "joinTable":"%1", "source":"Rivers"
            }}
        ]}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer":["Rivers","%1"]})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    s.run("layer.remove", &json!({"layer":["Cities","Countries"]})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("2 model inputs")));
}

#[test]
fn removal_counts_literal_step_inputs_once_per_model() {
    let mut s = world();
    s.run("layer.rename", &json!({"layer":"Lakes", "name":"%1"})).unwrap();
    s.run(
        "model.new",
        &json!({"name":"Buffers", "steps":[
            {"tool":"buffer","params":{"input":"Cities","distance":10,"output":"Countries"}},
            {"tool":"buffer","params":{"input":"%1","distance":20}},
            {"tool":"buffer","params":{"input":"cities","distance":30}}
        ]}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer":["%1","Countries","Cities"]})).unwrap();
    let messages: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(messages, ["These settings still refer to removed layers ('Cities') — 1 model input."]);
}

#[test]
fn removal_counts_trimmed_graph_inputs_and_ignores_overridden_params() {
    let mut s = world();
    s.run(
        "model.new",
        &json!({"name":"Connected","graph":{
            "nodes":[
                {"id":"i","kind":"input","x":0,"y":0,"layer":" Countries "},
                {"id":"m","kind":"tool","x":240,"y":0,"tool":"merge","params":{"inputs":["Cities"]}}
            ],
            "edges":[{"from":"i","fromPort":"out","to":"m","toPort":"inputs"}]
        }}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer":"Cities"})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    s.run("layer.remove", &json!({"layer":"Countries"})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("1 model input")));
}

#[test]
fn removal_counts_literal_graph_ports_without_connections() {
    for inputs in [json!([" Countries ", "%1"]), json!("Countries;%1")] {
        let mut s = world();
        s.run("layer.rename", &json!({"layer":"Lakes","name":"%1"})).unwrap();
        s.run(
            "model.new",
            &json!({"name":"Direct","graph":{
                "nodes":[{"id":"m","kind":"tool","x":0,"y":0,"tool":"merge","params":{"inputs":inputs}}],
                "edges":[]
            }}),
        )
        .unwrap();
        let mark = s.notice_mark();
        s.run("layer.remove", &json!({"layer":["Countries","%1"]})).unwrap();
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("2 model inputs")), "{inputs}");
    }
}

#[test]
fn layer_rename_follows_only_effective_graph_inputs() {
    let mut s = world();
    s.run(
        "model.new",
        &json!({"name":"Buffered","graph":{
            "nodes":[
                {"id":"i","kind":"input","x":0,"y":0,"layer":" Cities "},
                {"id":"b","kind":"tool","x":240,"y":0,"tool":"buffer","params":{"input":"Cities","distance":10}},
                {"id":"o","kind":"output","x":480,"y":0,"name":"Buffered","layer":"Cities"}
            ],
            "edges":[{"from":"i","fromPort":"out","to":"b","toPort":"input"},{"from":"b","fromPort":"out","to":"o","toPort":"in"}]
        }}),
    )
    .unwrap();
    let before = renamed_project_state(&s);
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"Cities","name":"Towns"})).unwrap();
    let nodes = &s.project.models.last().unwrap().graph.as_ref().unwrap().nodes;
    assert_eq!(nodes[0].layer.as_deref(), Some("Towns"));
    assert_eq!(nodes[1].params["input"], "Cities");
    assert_eq!(nodes[2].layer.as_deref(), Some("Cities"));
    assert!(s.notices_since(mark).is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(renamed_project_state(&s), before);
    s.run("edit.redo", &Value::Null).unwrap();
    s.run("model.run", &json!({"name":"Buffered"})).unwrap();
    assert!(s.map().layer_by_name("Buffered").is_some());
}

#[test]
fn layer_rename_keeps_a_semicolon_name_literal_on_a_many_port() {
    let mut s = world();
    let count = s.map().layer_by_name("Cities").unwrap().dataset.features.len();
    for name in ["First", "Second", "Third"] {
        let mut data = rustgis_data::Dataset::new(name, rustgis_data::GeometryType::Point, vec![]);
        data.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![]);
        s.map_mut().add_dataset(data);
    }
    s.run(
        "model.new",
        &json!({"name":"Combine","graph":{
            "nodes":[{"id":"i","kind":"input","x":0,"y":0,"layer":" Cities "},
                     {"id":"j","kind":"input","x":0,"y":100,"layer":"Third"},
                     {"id":"m","kind":"tool","x":240,"y":0,"tool":"merge"},
                     {"id":"o","kind":"output","x":480,"y":0,"name":"Combined"}],
            "edges":[{"from":"i","fromPort":"out","to":"m","toPort":"inputs"},
                     {"from":"j","fromPort":"out","to":"m","toPort":"inputs"},
                     {"from":"m","fromPort":"out","to":"o","toPort":"in"}]
        }}),
    )
    .unwrap();
    s.run("layer.rename", &json!({"layer":"Cities","name":"First;Second"})).unwrap();
    let graph = s.project.models.last().unwrap().graph.clone().unwrap();
    s.run("model.run", &json!({"graph":graph})).unwrap();
    assert_eq!(s.map().layer_by_name("Combined").unwrap().dataset.features.len(), count + 1);
}

#[test]
fn a_step_output_with_a_semicolon_is_one_merge_input() {
    let mut s = world();
    s.run(
        "model.new",
        &json!({"name":"Combine","steps":[
            {"tool":"buffer","params":{"input":"Cities","distance":10,"output":"First;Second"}},
            {"tool":"merge","params":{"inputs":"%1","output":"Combined"}}
        ]}),
    )
    .unwrap();
    s.run("model.run", &json!({"name":"Combine"})).unwrap();
    let source = s.map().layer_by_name("First;Second").unwrap();
    assert_eq!(s.map().layer_by_name("Combined").unwrap().dataset.features.len(), source.dataset.features.len());
}

#[test]
fn merge_file_arrays_stay_with_the_tool_during_step_conversion() {
    for path in ["/tmp/points.geojson", "local.geojson", "data/a;b.geojson", "height.TIF", "grid.nc", r"C:\data\points.shp"] {
        let step = rustgis_engine::project::ModelStep { tool: "merge".into(), params: json!({"inputs":[path,"First;Second"]}) };
        let graph = rustgis_engine::model::checked_steps_to_graph(std::slice::from_ref(&step)).unwrap();
        assert!(graph.edges.is_empty());
        assert_eq!(rustgis_engine::model::graph_to_steps(&graph), [step]);
        let mixed = [
            rustgis_engine::project::ModelStep { tool: "buffer".into(), params: json!({"input":"Cities","distance":10}) },
            rustgis_engine::project::ModelStep { tool: "merge".into(), params: json!({"inputs":["%1",path]}) },
        ];
        assert!(rustgis_engine::model::checked_steps_to_graph(&mixed).unwrap_err().contains("Run the original steps"));
    }
    // Semicolon-separated Merge text lists with file paths stay with the tool too.
    for path in ["/tmp/points.geojson", "local.geojson", r"C:\data\points.shp"] {
        let step = rustgis_engine::project::ModelStep { tool: "merge".into(), params: json!({"inputs":format!("{path};First")}) };
        let graph = rustgis_engine::model::checked_steps_to_graph(std::slice::from_ref(&step)).unwrap();
        assert!(graph.edges.is_empty());
        assert_eq!(rustgis_engine::model::graph_to_steps(&graph), [step]);
    }
    // Built-in single-input tools do not read files, so an unknown path becomes a missing-layer input.
    let buffer = rustgis_engine::project::ModelStep { tool: "buffer".into(), params: json!({"input":"/tmp/points.geojson","distance":10}) };
    let buffer_graph = rustgis_engine::model::checked_steps_to_graph(std::slice::from_ref(&buffer)).unwrap();
    assert_eq!(buffer_graph.edges.len(), 1);
    let s = world();
    assert!(rustgis_engine::model::validate(&s, &buffer_graph).iter().any(|p| p.code == "missing-layer"));
}

#[test]
fn project_layers_named_like_files_stay_wired_and_follow_renames() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
    use rustgis_geom::Coord;
    let mut s = world();
    let mut extra = Dataset::new("Second.geojson", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    extra.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Cell::Text("Extra".into())]);
    s.map_mut().add_dataset(extra);

    let steps = [rustgis_engine::project::ModelStep {
        tool: "merge".into(),
        params: json!({"inputs":["Cities","Second.geojson"],"output":"Combined"}),
    }];
    let graph = rustgis_engine::model::checked_steps_to_graph_in(&s, &steps).unwrap();
    assert_eq!(graph.edges.len(), 2);
    s.run("model.save", &json!({"name":"Combine","graph":graph})).unwrap();
    s.run("layer.rename", &json!({"layer":"Cities","name":"Towns"})).unwrap();
    let saved = s.project.models.last().unwrap();
    let inputs: Vec<&str> = saved
        .graph
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter(|n| n.kind == rustgis_engine::project::ModelNodeKind::Input)
        .filter_map(|n| n.layer.as_deref())
        .collect();
    assert!(inputs.contains(&"Towns") && inputs.contains(&"Second.geojson"), "{inputs:?}");

    // Mixing %1 with a project layer named like a file converts cleanly when the map resolves it.
    let mixed = [
        rustgis_engine::project::ModelStep { tool: "buffer".into(), params: json!({"input":"Towns","distance":10}) },
        rustgis_engine::project::ModelStep { tool: "merge".into(), params: json!({"inputs":["%1","Second.geojson"]}) },
    ];
    assert_eq!(rustgis_engine::model::checked_steps_to_graph_in(&s, &mixed).unwrap().edges.len(), 3);

    // Built-in Merge resolves absent map names as files before standalone tables, so a
    // standalone table named like a file stays in the tool parameter rather than wiring.
    let table_ds = Dataset::new("Sales.csv", GeometryType::None, vec![Field::new("id", FieldType::Integer)]);
    s.project.tables.push(rustgis_engine::project::Table::new(9001, table_ds));
    let table_merge = [rustgis_engine::project::ModelStep { tool: "merge".into(), params: json!({"inputs":["Towns","Sales.csv"]}) }];
    let table_graph = rustgis_engine::model::checked_steps_to_graph_in(&s, &table_merge).unwrap();
    assert!(table_graph.edges.is_empty());
    assert_eq!(rustgis_engine::model::graph_to_steps(&table_graph), table_merge);
}

#[test]
fn unwired_merge_preserves_step_order_after_selection_and_trims_script_array_names() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
    use rustgis_geom::Coord;
    let mut s = world();
    let mut extra = Dataset::new("Second.geojson", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    extra.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Cell::Text("Extra".into())]);
    s.map_mut().add_dataset(extra);

    // Select one city, then merge Cities with an external file path: Select must stay before Merge.
    let dir = std::env::temp_dir().join(format!("rustgis_merge_order_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("extra.geojson");
    std::fs::write(
        &file,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[5,6]},"properties":{"name":"Disk"}}]}"#,
    )
    .unwrap();
    let path = file.to_string_lossy().into_owned();
    let cities = s.map().layer_by_name("Cities").unwrap();
    let total_cities = cities.dataset.features.len();
    assert!(total_cities > 1);
    let name_col = cities.dataset.field_index("name").unwrap();
    let first_city = cities.dataset.value(0, name_col).to_string();
    let steps = [
        rustgis_engine::project::ModelStep {
            tool: "selectByAttributes".into(),
            params: json!({"input":"Cities","where":format!("name = '{first_city}'")}),
        },
        rustgis_engine::project::ModelStep { tool: "merge".into(), params: json!({"inputs":["Cities",path],"output":"SelectedPlusFile"}) },
    ];
    let mut graph = rustgis_engine::model::checked_steps_to_graph_in(&s, &steps).unwrap();
    assert_eq!(rustgis_engine::model::graph_to_steps(&graph), steps);
    // Re-running auto-layout also keeps Select ahead of the unwired Merge.
    rustgis_engine::model::layout(&mut graph);
    assert_eq!(rustgis_engine::model::graph_to_steps(&graph), steps);
    s.run("model.run", &json!({"graph":graph})).unwrap();
    // Only the selected city + 1 feature from the file = 2 features.
    assert_eq!(s.map().layer_by_name("SelectedPlusFile").unwrap().dataset.features.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);

    // Deeper upstream chains and following steps keep step order around an unwired Merge too.
    let deeper = [
        rustgis_engine::project::ModelStep { tool: "buffer".into(), params: json!({"input":"Cities","distance":10}) },
        rustgis_engine::project::ModelStep {
            tool: "selectByLocation".into(),
            params: json!({"input":"Cities","select":"%1","relationship":"Intersects","mode":"new"}),
        },
        rustgis_engine::project::ModelStep { tool: "merge".into(), params: json!({"inputs":["Cities","/tmp/extra.geojson"]}) },
        rustgis_engine::project::ModelStep {
            tool: "selectByAttributes".into(),
            params: json!({"input":"Cities","where":format!("name = '{first_city}'")}),
        },
    ];
    let mut deeper_graph = rustgis_engine::model::checked_steps_to_graph_in(&s, &deeper).unwrap();
    assert_eq!(rustgis_engine::model::graph_to_steps(&deeper_graph), deeper);
    // Re-running auto-layout on a deeper chain also preserves step order around the unwired Merge.
    rustgis_engine::model::layout(&mut deeper_graph);
    assert_eq!(rustgis_engine::model::graph_to_steps(&deeper_graph), deeper);

    // Script export trims typed array entries on an unwired Merge node.
    let graph_with_spaces = rustgis_engine::model::checked_steps_to_graph(&[rustgis_engine::project::ModelStep {
        tool: "merge".into(),
        params: json!({"inputs":[" Cities ","Second.geojson"],"output":"Trimmed"}),
    }])
    .unwrap();
    let script = s.run("model.script", &json!({"graph":graph_with_spaces})).unwrap();
    assert!(script["text"].as_str().unwrap().contains("gp.run"));
}

/// Steps that share a layer one of them changes run in their order once they are a graph (#6402).
#[test]
fn steps_around_a_selection_keep_their_order_as_a_graph() {
    use rustgis_engine::model::{checked_steps_to_graph, graph_to_steps, layout};
    let steps = |steps: Value| -> Vec<rustgis_engine::project::ModelStep> { serde_json::from_value(steps).unwrap() };

    // The last buffer reads the selection and is nearer the inputs than the tool that makes it.
    let selected = steps(json!([
        {"tool":"selectByAttributes","params":{"input":"Cities","where":"pop_max > 5000000"}},
        {"tool":"buffer","params":{"input":"Cities","distance":10}},
        {"tool":"selectByAttributes","params":{"input":"Cities","where":"1 = 1"}},
        {"tool":"selectByLocation","params":{"input":"Cities","select":"%2","relationship":"Intersects","mode":"new"}},
        {"tool":"buffer","params":{"input":"Cities","distance":1,"output":"Last"}}
    ]));
    let made = |as_graph: bool| {
        let mut s = world();
        let total = s.map().layer_by_name("Cities").unwrap().dataset.features.len();
        let params = if as_graph {
            json!({"graph": checked_steps_to_graph(&selected).unwrap()})
        } else {
            s.run("model.new", &json!({"name":"Steps","steps":selected})).unwrap();
            json!({"name":"Steps"})
        };
        s.run("model.run", &params).unwrap();
        (s.map().layer_by_name("Last").unwrap().dataset.features.len(), total)
    };
    let (rows, total) = made(false);
    assert!(0 < rows && rows < total, "{rows} of {total}");
    assert_eq!(made(true), (rows, total));

    for case in [
        selected.clone(),
        // A tool that reads the layer before its selection changes.
        steps(json!([
            {"tool":"buffer","params":{"input":"Rivers","distance":10}},
            {"tool":"clip","params":{"input":"Cities","clip":"%1"}},
            {"tool":"selectByAttributes","params":{"input":"Cities","where":"pop_max > 5000000"}}
        ])),
        // The join reads by name the table the statistics, which wait for the selection, make.
        steps(json!([
            {"tool":"buffer","params":{"input":"Rivers","distance":10}},
            {"tool":"selectByLocation","params":{"input":"Cities","select":"%1","relationship":"Intersects"}},
            {"tool":"summaryStatistics","params":{"input":"Cities"}},
            {"tool":"joinField","params":{"target":"Countries","joinTable":"Cities_Statistics"}}
        ])),
        // The other tools that change a layer in the map.
        steps(json!([
            {"tool":"buffer","params":{"input":"Rivers","distance":10}},
            {"tool":"selectByLocation","params":{"input":"Cities","select":"%1","relationship":"Intersects"}},
            {"tool":"calculateGeometry","params":{"input":"Cities"}}
        ])),
        steps(json!([
            {"tool":"buffer","params":{"input":"Cities","distance":1}},
            {"tool":"featureToPoint","params":{"input":"%1"}},
            {"tool":"traceNetwork","params":{"network":"Rivers","starts":"%2","result":"selection"}},
            {"tool":"buffer","params":{"input":"Rivers","distance":1}}
        ])),
    ] {
        let mut graph = checked_steps_to_graph(&case).unwrap();
        assert_eq!(graph_to_steps(&graph), case);
        let first = graph.clone();
        layout(&mut graph);
        assert_eq!(graph, first, "arranging the nodes again moves none");
        // One written with no positions is laid out as it is read.
        for n in &mut graph.nodes {
            (n.x, n.y) = (0.0, 0.0);
        }
        let read = rustgis_engine::model::graph_from_json(&json!(graph)).unwrap();
        assert_eq!(graph_to_steps(&read), case);
    }

    // Arranging keeps the order nodes placed by hand run in, here the later ones of a column first.
    let mut graph = checked_steps_to_graph(&selected).unwrap();
    for (k, n) in graph.nodes.iter_mut().enumerate() {
        n.x -= k as f32;
    }
    let by_hand = graph_to_steps(&graph);
    assert_ne!(by_hand, selected);
    layout(&mut graph);
    assert_eq!(graph_to_steps(&graph), by_hand);

    // A graph made by hand may name the layer in two inputs, or in the tool's parameters.
    for select in [json!({}), json!({"input":"CITIES"})] {
        let mut edges = vec![
            json!({"from":"a","fromPort":"out","to":"near","toPort":"input"}),
            json!({"from":"near","fromPort":"out","to":"select","toPort":"select"}),
            json!({"from":"b","fromPort":"out","to":"last","toPort":"input"}),
        ];
        if select.get("input").is_none() {
            edges.push(json!({"from":"a","fromPort":"out","to":"select","toPort":"input"}));
        }
        let mut graph = rustgis_engine::model::graph_from_json(&json!({"nodes":[
            {"id":"a","kind":"input","layer":"Cities"},
            {"id":"b","kind":"input","layer":"cities"},
            {"id":"near","kind":"tool","tool":"buffer","params":{"distance":10},"x":300},
            {"id":"select","kind":"tool","tool":"selectByLocation","params":select,"x":600},
            {"id":"last","kind":"tool","tool":"buffer","params":{"distance":1},"x":900}
        ],"edges":edges}))
        .unwrap();
        let drawn = graph_to_steps(&graph);
        assert_eq!(drawn.last().unwrap().params["distance"], 1);
        layout(&mut graph);
        assert_eq!(graph_to_steps(&graph), drawn);
    }

    // Steps that share no changed layer keep their own branches side by side.
    let beside = |second: Value| {
        let graph = checked_steps_to_graph(&steps(json!([
            {"tool":"featureToPoint","params":{"input":"Cities"}},
            second,
            {"tool":"buffer","params":{"input":"Rivers","distance":1}},
            {"tool":"dissolve","params":{"input":"%3"}}
        ])))
        .unwrap();
        let x = |id: &str| graph.nodes.iter().find(|n| n.id == id).unwrap().x;
        (x("t3"), x("t4")) == (x("t1"), x("t2"))
    };
    assert!(beside(json!({"tool":"selectByLocation","params":{"input":"Cities","select":"%1","relationship":"Intersects"}})));
    assert!(beside(json!({"tool":"traceNetwork","params":{"network":"Rivers","starts":"%1"}})));
    assert!(!beside(json!({"tool":"traceNetwork","params":{"network":"Rivers","starts":"%1","result":"selection"}})));

    // Layers are found without regard to the case of ASCII letters only, so these are two layers.
    let graph = checked_steps_to_graph(&steps(json!([
        {"tool":"buffer","params":{"input":"Rivers","distance":10}},
        {"tool":"clip","params":{"input":"Ärea","clip":"%1"}},
        {"tool":"selectByAttributes","params":{"input":"ärea","where":"1 = 1"}}
    ])))
    .unwrap();
    let x = |id: &str| graph.nodes.iter().find(|n| n.id == id).unwrap().x;
    assert_eq!(x("t3"), x("t1"));
}

#[test]
fn web_tool_refuses_a_renamed_input_that_would_become_a_step_output() {
    let mut s = world();
    let graph = json!({
        "nodes":[{"id":"i","kind":"input","layer":"Cities"},{"id":"b","kind":"tool","tool":"buffer","params":{"distance":10}}],
        "edges":[{"from":"i","fromPort":"out","to":"b","toPort":"input"}]
    });
    s.run("model.new", &json!({"name":"Zones","graph":graph})).unwrap();
    s.run("layer.rename", &json!({"layer":"Cities","name":"%1"})).unwrap();
    let error = s.run("share.webTool", &json!({"model":"Zones"})).unwrap_err();
    assert!(error.contains("step output"), "{error}");
}

#[test]
fn web_tool_exports_renamed_graph_inputs_and_checks_tool_ports() {
    let mut s = world();
    let graph = json!({
        "nodes":[{"id":"i","kind":"input","layer":"Cities"},{"id":"b","kind":"tool","tool":"buffer","params":{"distance":10}}],
        "edges":[{"from":"i","fromPort":"out","to":"b","toPort":"input"}]
    });
    s.run("model.new", &json!({"name":"Zones","graph":graph})).unwrap();
    s.run("layer.rename", &json!({"layer":"Cities","name":"Towns"})).unwrap();
    let out = std::env::temp_dir().join(format!("rustgis_web_tool_rename_{}.rgistool", std::process::id()));
    let _ = std::fs::remove_file(&out);
    s.run("share.webTool", &json!({"model":"Zones","path":out.to_string_lossy()})).unwrap();
    let exported: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    let _ = std::fs::remove_file(&out);
    assert_eq!(exported["steps"][0]["params"]["input"], "Towns");

    // An unwired bare "%1" on a tool layer port is refused before exporting.
    let unwired = json!({
        "nodes":[{"id":"b","kind":"tool","tool":"buffer","params":{"input":"%1","distance":10}}],
        "edges":[]
    });
    s.run("model.new", &json!({"name":"UnwiredRef","graph":unwired})).unwrap();
    let error = s.run("share.webTool", &json!({"model":"UnwiredRef"})).unwrap_err();
    assert!(error.contains("step output"), "{error}");
}

#[test]
fn model_revision_tracks_saves_and_undo_without_changing_project_files() {
    let mut s = world();
    let graph = json!({"nodes":[{"id":"i","kind":"input","x":0,"y":0,"layer":"Cities"}],"edges":[]});
    s.run("model.new", &json!({"name":"Places","graph":graph})).unwrap();
    let first = s.project.model_revision("places");
    assert_ne!(first, 0);
    s.run("layer.rename", &json!({"layer":"Cities","name":"Towns"})).unwrap();
    assert_eq!(s.project.model_revision("Places"), first);
    s.run("model.save", &json!({"name":"Places","rename":"Other","graph":graph})).unwrap();
    assert_eq!(s.project.model_revision("Places"), 0);
    let second = s.project.model_revision("Other");
    assert_ne!(second, first);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.model_revision("Places"), first);
    s.run("model.save", &json!({"name":"Places","graph":graph})).unwrap();
    assert_ne!(s.project.model_revision("Places"), first);
    assert_ne!(s.project.model_revision("Places"), second);
    assert!(serde_json::to_value(&s.project).unwrap().get("model_revisions").is_none());
    s.run("model.remove", &json!({"name":"Places"})).unwrap();
    assert_eq!(s.project.model_revision("Places"), 0);
}

#[test]
fn layer_rename_preserves_ambiguous_model_input_spelling() {
    let mut s = world();
    s.run(
        "model.new",
        &json!({"name":"Shared","graph":{
            "nodes":[{"id":"i","kind":"input","x":0,"y":0,"layer":" Cities "}],
            "edges":[]
        }}),
    )
    .unwrap();
    let mut second = s.map().clone();
    second.name = "Second".into();
    s.project.maps.push(second);
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"Cities","name":"Towns"})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("1 project reference(s)")));
    assert_eq!(s.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some(" Cities "));

    let table = rustgis_data::Dataset::new("People", rustgis_data::GeometryType::Point, vec![]);
    s.project.tables.push(rustgis_engine::project::Table::new(9001, table));
    s.project.models.last_mut().unwrap().graph.as_mut().unwrap().nodes[0].layer = Some(" Towns ".into());
    let destination = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"Towns","name":"9001"})).unwrap();
    assert_eq!(s.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some(" Towns "));
    assert!(s.notices_since(destination).iter().any(|n| n.text.contains("standalone table")));
    s.project.models.last_mut().unwrap().graph.as_mut().unwrap().nodes[0].layer = Some(" 9001 ".into());
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"9001","name":"Places"})).unwrap();
    assert_eq!(s.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some(" 9001 "));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("standalone table")));
}

#[test]
fn layer_rename_preserves_a_temporarily_shadowed_table_id_on_one_map() {
    let mut s = world();
    let table = rustgis_data::Dataset::new("People", rustgis_data::GeometryType::Point, vec![]);
    s.project.tables.push(rustgis_engine::project::Table::new(9001, table));
    s.run(
        "model.new",
        &json!({"name":"People model","graph":{
            "nodes":[{"id":"i","kind":"input","x":0,"y":0,"layer":" 9001 "}],"edges":[]
        }}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"Cities","name":"9001"})).unwrap();
    let after = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"9001","name":"Towns"})).unwrap();
    assert_eq!(s.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some(" 9001 "));
    assert_eq!(s.notices_since(mark).iter().filter(|n| n.text.contains("standalone table")).count(), 2);
    assert!(s.notices_since(after).iter().any(|n| n.text.contains("9001")));
}

#[test]
fn layer_rename_warns_when_saved_tools_would_read_a_layer_instead_of_a_table() {
    let mut s = world();
    let table = rustgis_data::Dataset::new("Towns", rustgis_data::GeometryType::Point, vec![]);
    s.project.tables.push(rustgis_engine::project::Table::new(9001, table));
    s.run(
        "model.new",
        &json!({"name":"Steps","steps":[
            {"tool":"summaryStatistics","params":{"input":"Towns","field":"population"}}
        ]}),
    )
    .unwrap();
    s.run(
        "model.new",
        &json!({"name":"Graph","graph":{
            "nodes":[
                {"id":"t","x":0,"y":0,"kind":"tool","tool":"summaryStatistics","params":{"input":"Towns","field":"population"}},
                {"id":"r","x":0,"y":100,"kind":"tool","tool":"lidarGrid","params":{"grid":"Towns"}}
            ],
            "edges":[]
        }}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"Rivers","name":"Streams"})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    s.run("layer.rename", &json!({"layer":"Cities","name":"Towns"})).unwrap();
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.contains("2 saved model input") && notices[0].text.contains("standalone table"));
}

#[test]
fn layer_rename_reports_a_shared_raster_destination_even_with_a_namesake_table() {
    let mut s = with_raster();
    let table = rustgis_data::Dataset::new("Towns", rustgis_data::GeometryType::Point, vec![]);
    s.project.tables.push(rustgis_engine::project::Table::new(9001, table));
    let mut second = s.map().clone();
    second.name = "Second".into();
    let raster = second.layers.iter_mut().find(|l| l.is_raster()).unwrap();
    let old = std::mem::replace(&mut raster.name, "Towns".into());
    s.project.maps.push(second);
    s.run(
        "model.new",
        &json!({"name":"Grid","graph":{
            "nodes":[{"id":"r","x":0,"y":0,"kind":"tool","tool":"lidarGrid","params":{"grid":"Towns"}}],
            "edges":[]
        }}),
    )
    .unwrap();
    s.run("model.new", &json!({"name":"Stats","steps":[{"tool":"summaryStatistics","params":{"input":"Towns","field":"population"}}]}))
        .unwrap();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":old,"name":"Towns"})).unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.text.contains("1 layer or project reference(s) already name 'Towns'")));
    assert!(notices.iter().any(|n| n.text.contains("1 saved model input") && n.text.contains("standalone table")));
}

#[test]
fn layer_rename_reports_a_duplicate_when_the_destination_already_hides_a_table() {
    let mut s = world();
    let table = rustgis_data::Dataset::new("Countries", rustgis_data::GeometryType::Point, vec![]);
    s.project.tables.push(rustgis_engine::project::Table::new(9001, table));
    s.run(
        "model.new",
        &json!({"name":"Graph","graph":{
            "nodes":[{"id":"i","x":0,"y":0,"kind":"input","layer":"Countries"}],"edges":[]
        }}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"Cities","name":"Countries"})).unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.text.contains("already name 'Countries'")));
    assert!(notices.iter().all(|n| !n.text.contains("standalone table")));
}

#[test]
fn layer_rename_warns_when_a_saved_tool_cannot_be_checked() {
    let mut s = world();
    s.run(
        "model.new",
        &json!({"name":"Offline","graph":{
            "nodes":[
                {"id":"i","kind":"input","x":0,"y":0,"layer":"Countries"},
                {"id":"t","kind":"tool","x":200,"y":0,"tool":"unavailable_tool","params":{"source":" Cities ","wired":"Rivers"}}
            ],
            "edges":[{"from":"i","fromPort":"out","to":"t","toPort":"wired"}]
        }}),
    )
    .unwrap();
    // Steps can outlive a provider that was present when the model was made.
    s.project.models.push(rustgis_engine::project::Model {
        name: "Offline steps".into(),
        graph: None,
        steps: vec![rustgis_engine::project::ModelStep { tool: "unavailable_tool".into(), params: json!({"layers":["Cities","Lakes"]}) }],
    });
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"Rivers","name":"Streams"})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    s.run("layer.rename", &json!({"layer":"Cities","name":"Towns"})).unwrap();
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.contains("2 saved tool parameters"));
    assert!(notices[0].text.contains("unavailable"));
}

#[test]
fn layer_rename_reports_saved_tool_inputs_without_rewriting_them() {
    let mut s = world();
    s.run(
        "model.new",
        &json!({"name":"Joined","steps":[
            {"tool":"joinField","params":{"input":"Cities","source":"Countries","targetField":"name","output":"Rivers"}}
        ]}),
    )
    .unwrap();
    s.run(
        "model.new",
        &json!({"name":"Merged","graph":{
            "nodes":[{"id":"m","kind":"tool","x":0,"y":0,"tool":"merge","params":{"inputs":["Cities","Lakes"]}}],
            "edges":[]
        }}),
    )
    .unwrap();
    let models = serde_json::to_value(&s.project.models).unwrap();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"Rivers","name":"Streams"})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    s.run("layer.rename", &json!({"layer":"Cities","name":"Towns"})).unwrap();
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.contains("2 layer inputs in saved tool parameters still name 'Cities'"));
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer":"Countries","name":"Nations"})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("1 layer input in saved tool parameters still names 'Countries'")));
    assert_eq!(serde_json::to_value(&s.project.models).unwrap(), models);
}

#[test]
fn removal_ignores_a_layer_field_on_a_model_output() {
    let mut s = world();
    s.run(
        "model.new",
        &json!({"name":"Copy","graph":{
            "nodes":[
                {"id":"i","kind":"input","x":0,"y":0,"layer":"Cities"},
                {"id":"o","kind":"output","x":240,"y":0,"name":"Copy","layer":"Countries"}
            ],
            "edges":[{"from":"i","fromPort":"out","to":"o","toPort":"in"}]
        }}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer":"Countries"})).unwrap();
    assert!(s.notices_since(mark).is_empty());
}

#[test]
fn removal_reports_kept_layer_references_once() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    add_editing_and_project_references(&mut s);
    let before = renamed_project_state(&s);
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer":["Countries","Cities","dem"]})).unwrap();
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].loss(), None);
    assert_eq!(
        notices[0].text,
        concat!(
            "These settings still refer to removed layers ('Cities', 'Countries', 'dem') — ",
            "1 relationship, 1 topology rule, 1 elevation surface, 1 report, 1 model input, 1 workspace image."
        )
    );
    assert_eq!(s.project.reports[0].layer, "Countries");
    assert_eq!(s.map().editing.relationships[0].destination, "Cities");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(renamed_project_state(&s), before);

    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer":"Rivers"})).unwrap();
    assert!(s.notices_since(mark).is_empty());

    // Undo restored the raster first. The renamed vector survives its removal.
    s.run("layer.rename", &json!({"layer":"Lakes","name":"dem"})).unwrap();
    let raster = s.map().layer_by_name("dem").unwrap();
    assert!(raster.is_raster());
    let id = raster.id;
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer":id})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("1 elevation surface, 1 workspace image")));

    s.run("layer.rename", &json!({"layer":"dem","name":"Countries"})).unwrap();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer":id})).unwrap();
    assert!(s.notices_since(mark).is_empty());
}

/// Everything a project keeps that names a layer follows the layer's rename, as the map frames
/// follow a map's.
#[test]
fn what_names_a_layer_follows_its_rename() {
    /// Collects reference spellings from each typed item's JSON without depending on its shape.
    fn strings(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(t) => out.push(t.clone()),
            Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
            Value::Object(o) => o.values().for_each(|v| strings(v, out)),
            _ => {}
        }
    }
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    s.run("layout.new", &json!({"page": "a4"})).unwrap();
    let li = s.active_layout.unwrap();
    let mut elements = vec![("legend exclude", s.project.layouts[li].elements.iter().find(|e| e.name == "Legend").unwrap().id)];
    s.run("layout.update", &json!({"element": elements[0].1, "exclude": ["Countries"]})).unwrap();
    for (what, el) in [
        ("layout table", json!({"kind": "table", "layer": "Countries"})),
        ("layout chart", json!({"kind": "chart", "layer": "Countries", "field": "pop_est", "label": "name"})),
        ("layout colorbar", json!({"kind": "colorbar", "layer": "dem"})),
    ] {
        let id = s.run("layout.addElement", &el).unwrap()["element"].as_u64().unwrap() as u32;
        elements.push((what, id));
    }
    s.run("layout.series", &json!({"layer": "Countries", "nameField": "name"})).unwrap();
    s.run("layer.mask", &json!({"layer": "Cities", "mask": "Countries"})).unwrap();
    s.run("map.terrain", &json!({"layer": "dem"})).unwrap();
    add_editing_and_project_references(&mut s);

    let before = renamed_project_state(&s);
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    s.run("layer.rename", &json!({"layer": "dem", "name": "Elevation"})).unwrap();

    let mut refs: Vec<(&str, Value)> = Vec::new();
    for (what, id) in &elements {
        let e = s.project.layouts[li].elements.iter().find(|e| e.id == *id).unwrap();
        // A colorbar's title is literal display text, not a layer reference.
        let reference = match &e.kind {
            rustgis_map::layout::ElementKind::Colorbar { layer, .. } => json!(layer),
            _ => serde_json::to_value(&e.kind).unwrap(),
        };
        refs.push((what, reference));
    }
    let series = s.project.layouts[li].series.as_ref().map(|m| m.layer.clone());
    refs.push(("map series", json!(series)));
    refs.push(("mask", json!(s.map().layer_by_name("Cities").unwrap().mask)));
    refs.push(("terrain", serde_json::to_value(&s.map().view.terrain).unwrap()));
    refs.push(("report", json!(s.project.reports[0].layer)));
    let model = s.project.models.iter().find(|m| m.name == "Model").unwrap();
    refs.push(("model input", serde_json::to_value(&model.graph.as_ref().unwrap().nodes[0]).unwrap()));
    refs.push(("relationship", serde_json::to_value(&s.map().editing.relationships[0]).unwrap()));
    refs.push(("topology rule", serde_json::to_value(&s.map().editing.topology).unwrap()));
    refs.push(("edit elevation", serde_json::to_value(&s.map().editing.settings.elevation).unwrap()));
    refs.push(("imagery workspace", json!(s.project.workspaces[0].images)));

    let stale: Vec<String> = refs
        .iter()
        .filter_map(|(what, v)| {
            let mut names = Vec::new();
            strings(v, &mut names);
            let old = names.iter().find(|n| *n == "Countries" || *n == "dem")?;
            Some(format!("{what} still names '{old}'"))
        })
        .collect();
    assert!(stale.is_empty(), "{} of {} references kept the old name:\n{}", stale.len(), refs.len(), stale.join("\n"));
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(renamed_project_state(&s), before, "undo restores every reference with its layer name");
}

#[test]
fn layer_rename_never_redirects_a_table_to_another_layer_of_the_new_name() {
    use rustgis_map::layout::ElementKind;
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.run("layout.new", &json!({"page": "a4"})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "table", "layer": "Cities"})).unwrap()["element"].as_u64().unwrap() as u32;
    let before = renamed_project_state(&s);
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Countries"})).unwrap();
    let table = s.project.layouts[0].elements.iter().find(|e| e.id == id).unwrap();
    let ElementKind::Table { layer, .. } = &table.kind else { panic!("not a table") };
    assert_eq!(layer, "Cities");
    assert!(s.map().layer_by_name(layer).is_none(), "a stale reference must never display another layer's rows");
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("two layers are now called 'Countries'")));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(renamed_project_state(&s), before);
    assert_eq!(s.map().layer_by_name("Cities").unwrap().id, cities);
}

/// Case-only renames keep exact-spelling selectors current without changing other maps.
#[test]
fn layer_rename_keeps_case_sensitive_selectors_current() {
    use rustgis_map::design::Elevation;
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4"})).unwrap();
    s.run("layout.series", &json!({"layer": "Countries", "nameField": "name"})).unwrap();
    let mut other_layout = s.project.layouts[0].clone();
    for element in &mut other_layout.elements {
        if let rustgis_map::layout::ElementKind::MapFrame { map, .. } = &mut element.kind {
            *map = "Second".into();
        }
    }
    s.project.layouts.push(other_layout);
    s.map_mut().editing.settings.elevation = Elevation::Surface("Countries".into());
    s.run(
        "model.new",
        &json!({"name":"Case","graph":{
            "nodes":[
                {"id":"i","kind":"input","x":0,"y":0,"layer":"Countries"},
                {"id":"b","kind":"tool","x":240,"y":0,"tool":"buffer","params":{"distance":10}}
            ],"edges":[{"from":"i","fromPort":"out","to":"b","toPort":"input"}]
        }}),
    )
    .unwrap();
    let before = renamed_project_state(&s);
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "countries"})).unwrap();
    assert_eq!(s.map().editing.settings.elevation, Elevation::Surface("countries".into()));
    assert_eq!(s.project.layouts[0].series.as_ref().unwrap().layer, "countries");
    assert_eq!(s.project.layouts[1].series.as_ref().unwrap().layer, "Countries");
    let graph = s.project.models.last().unwrap().graph.as_ref().unwrap();
    assert_eq!(graph.nodes[0].layer.as_deref(), Some("Countries"));
    assert!(rustgis_engine::model::validate(&s, graph).is_empty());
    assert!(s.notices_since(mark).is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(renamed_project_state(&s), before);
}

/// References already using the destination name need a notice when lookup becomes ambiguous.
#[test]
fn layer_rename_reports_references_already_using_a_duplicate_destination() {
    for other_map in [false, true] {
        let mut s = world();
        let (layer, new, expected) = if other_map {
            let mut second = s.map().clone();
            second.name = "Second".into();
            second.layers.iter_mut().find(|l| l.name == "Countries").unwrap().name = "Nations".into();
            s.project.maps.push(second);
            ("Countries", "Nations", 2)
        } else {
            s.run("layer.mask", &json!({"layer": "Rivers", "mask": "Countries"})).unwrap();
            s.run("layout.new", &json!({"page": "a4"})).unwrap();
            s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries"})).unwrap();
            ("Cities", "Countries", 4)
        };
        s.run("report.new", &json!({"layer": new, "name": "Report", "fields": ["name"]})).unwrap();
        s.run(
            "model.new",
            &json!({"name":"Buffers","steps":[
                {"tool":"buffer","params":{"input":new,"distance":10}}
            ]}),
        )
        .unwrap();
        let before = renamed_project_state(&s);
        let mark = s.notice_mark();
        s.run("layer.rename", &json!({"layer": layer, "name": new})).unwrap();
        let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("already name")).collect();
        assert_eq!(notices.len(), 1);
        assert!(notices[0].text.starts_with(&format!("{expected} layer or project reference(s)")), "{}", notices[0].text);
        assert_eq!(s.project.reports[0].layer, new);
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(renamed_project_state(&s), before);
        let mark = s.notice_mark();
        s.run("layer.rename", &json!({"layer": layer, "name": "Unique Name"})).unwrap();
        assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("already name")));
    }
}

/// A project-wide report must not begin resolving to a different map after a rename.
#[test]
fn layer_rename_keeps_project_references_when_another_map_has_the_new_name() {
    let mut s = world();
    s.run("report.new", &json!({"layer": "Countries", "name": "Report", "fields": ["name"]})).unwrap();
    let mut second = s.map().clone();
    second.name = "Second".into();
    for layer in &mut second.layers {
        if layer.name == "Countries" {
            layer.name = "Nations".into();
        }
    }
    s.project.maps.push(second);
    let before = renamed_project_state(&s);
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    assert_eq!(s.project.reports[0].layer, "Countries");
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("1 project reference(s)") && n.text.contains("old or new name")));
    s.project.active_map = 1;
    assert!(s.project.maps.iter().all(|map| map.layer_by_name(&s.project.reports[0].layer).is_none()));
    s.project.active_map = 0;
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(renamed_project_state(&s), before);
}

/// References left on a duplicate old name need a notice because the intended layer is unknown.
#[test]
fn layer_rename_says_when_references_keep_a_duplicate_old_name() {
    let mut s = world();
    s.run("layer.mask", &json!({"layer": "Rivers", "mask": "Countries"})).unwrap();
    let countries = s.map().layer_by_name("Countries").unwrap().id;
    s.run("layout.new", &json!({"page": "a4"})).unwrap();
    let table = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.map_mut().layers.iter_mut().find(|layer| layer.name == "Cities").unwrap().name = "Countries".into();
    let before = renamed_project_state(&s);
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": countries, "name": "Nations"})).unwrap();
    let element = s.project.layouts[0].elements.iter().find(|element| element.id == table).unwrap();
    let rustgis_map::layout::ElementKind::Table { layer, .. } = &element.kind else { panic!("not a table") };
    assert_eq!(layer, "Countries");
    assert_eq!(s.map().layer_by_name("Rivers").unwrap().mask.as_deref(), Some("Countries"));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("2 layer reference(s)") && n.text.contains("another layer in this map")));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(renamed_project_state(&s), before);
}
