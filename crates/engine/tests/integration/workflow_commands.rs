//! Scripts, models, and notebooks through the commands and background read path.

use crate::common::layer_fixtures::{grid_fgb, with_streamed};
use crate::common::numbered_points;
use crate::common::raster_fixture::dem_b64;
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// A script runs a line written `id={json}`, as the command line and the user guide write it
/// (#2794), and refuses a script inside it written so.
#[test]
fn a_script_runs_a_line_with_its_parameters_after_an_equals_sign() {
    let mut s = numbered_points(&[1]);
    s.run("script.run", &json!({"script": r#"layer.rename={"layer":"Herds","name":"Cows"}"#})).unwrap();
    assert!(s.map().layer_by_name("Cows").is_some(), "renamed");
    let refused = s.run("script.run", &json!({"script": r#"script.run={"script":""}"#})).unwrap_err();
    assert!(refused.contains("can't run in a script"), "{refused}");
}

/// Where a script run stopped (#2815), read from each error a run can stop with: its line, and for
/// JSON that doesn't read, the column in that line (1-based, in characters).
#[test]
fn a_scripts_error_says_where_it_stopped() {
    use rustgis_engine::cmd::workflows::script_error_at;
    let stop = |s: &mut Session, script: &str, starts: &str| {
        let e = s.run("script.run", &json!({"script": script})).unwrap_err();
        let failure = rustgis_data::error::Fail::from_legacy(e.as_str());
        let detail = if failure.code().is_some() {
            let body = failure.body();
            body.split_once("\n\n").map_or(body, |(_, context)| context)
        } else {
            &e
        };
        assert!(detail.starts_with(starts), "{e}");
        script_error_at(script, &e)
    };
    let mut s = numbered_points(&[1]);
    // An unknown command, on the last line.
    assert_eq!(stop(&mut s, "map.zoomFull\nno.such {}", "line 2: unknown command"), Some((2, None)));
    // A command its conditions refuse, on the first line.
    assert_eq!(stop(&mut s, "edit.delete {}\nmap.zoomFull", "line 1: edit.delete: "), Some((1, None)));
    // A command its extension refuses (`line N (id)`).
    let script = "extension.disable {\"id\": \"imagery\"}\nimagery.workspace {}";
    assert_eq!(stop(&mut s, script, "line 2 (imagery.workspace): "), Some((2, None)));
    // A command that fails as it runs.
    let script = "map.zoomFull\n\nlayer.rename {\"layer\": \"Nope\", \"name\": \"x\"}";
    assert_eq!(stop(&mut s, script, "line 3: layer.rename: "), Some((3, None)));
    // A command that can't run in a script: its JSON reads, so no column.
    assert_eq!(stop(&mut s, "script.run {}", "line 1: "), Some((1, None)));
    // JSON that doesn't read: the column of its error in the line, after indentation and `id=`.
    assert_eq!(stop(&mut s, "map.zoomFull\n  layer.rename= {\"layer\": }", "line 2: "), Some((2, Some(27))));
    // The same after characters past ASCII, counted as characters, not bytes.
    assert_eq!(stop(&mut s, "layer.rename {\"layer\": \"é\", \"name\": }", "line 1: "), Some((1, Some(37))));
    // Counted in characters: `á` is two bytes.
    assert_eq!(stop(&mut s, "layer.rename {\"name\": \"Bogotá\", }", "line 1: "), Some((1, Some(33))));
    // JSON cut short: its last character, never past the line.
    assert_eq!(stop(&mut s, "layer.rename {\"name\": ", "line 1: "), Some((1, Some(21))));
    // The file goes when the test ends, whether or not an assert failed first (`stop` asserts too).
    struct RemoveOnDrop(std::path::PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    // An edit to a layer read in place.
    // `streamed` is declared after `path`, so it drops first and releases the file before it is removed
    // (a file still open can't be removed on Windows): keep this order.
    let path = RemoveOnDrop(grid_fgb("script-stopped-at", 4));
    let mut streamed = with_streamed(&path.0);
    let script = "edit.enable {\"on\": true}\nedit.addFeature {\"layer\": \"Streamed\", \"geometry\": {\"type\": \"Point\", \"coordinates\": [1, 2]}}";
    assert_eq!(stop(&mut streamed, script, "line 2: "), Some((2, None)));
    // Errors that name no line of the script.
    let long = "map.zoomFull\n".repeat(rustgis_engine::cmd::workflows::MAX_SCRIPT_LINES + 1);
    let e = s.run("script.run", &json!({"script": long})).unwrap_err();
    assert_eq!(script_error_at(&long, &e), None, "{e}");
    for e in [
        "line 3: past the end",
        "line 0: none",
        "line : no number",
        "lines 1: no",
        "line 1x: no",
        "primary\n\nline 1: unrelated",
        "[error.invented] primary\n\nline 1: unrelated",
    ] {
        assert_eq!(script_error_at("a {}\nb {}", e), None, "{e}");
    }
}

/// A notebook from a file reads a cell's `id={json}` line as a script does (#2794): one that
/// stays in the session runs, and one that writes a file is still refused.
#[test]
fn a_notebook_from_a_file_reads_a_line_with_its_parameters_after_an_equals_sign() {
    let mut s = numbered_points(&[1]);
    let png = std::env::temp_dir().join(format!("rustgis-2794-{}.png", std::process::id()));
    let _ = std::fs::remove_file(&png);
    let cells = [r#"layer.rename={"layer":"Herds","name":"Cows"}"#.to_string(), format!("share.exportMap={}", json!({"path": png}))];
    let cells: Vec<Value> = cells.iter().map(|c| json!({"cell_type": "code", "source": c})).collect();
    let text = json!({"nbformat": 4, "metadata": {"language_info": {"name": "rustgis"}}, "cells": cells}).to_string();
    s.run("notebook.open", &json!({"text": text})).unwrap();
    let name = s.project.notebooks.last().unwrap().name.clone();
    let r = s.run("notebook.run", &json!({"notebook": name})).unwrap();
    assert_eq!(r["error"], 1, "{r}");
    assert!(s.map().layer_by_name("Cows").is_some(), "the first cell ran");
    assert!(!png.exists(), "the second wrote nothing");
}

#[test]
fn analysis_workflows_models_scripts_and_raster_functions() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    // Raster functions and a chain.
    for (func, extra) in [
        ("slope", json!({})),
        ("aspect", json!({})),
        ("hillshade", json!({"azimuth": 300})),
        ("threshold", json!({"value": 250})),
        ("bandMath", json!({"expression": "b1 * 2 - 100"})),
    ] {
        let mut p = json!({"layer": dem, "function": func});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        s.run("raster.function", &p).unwrap_or_else(|e| panic!("{func}: {e}"));
    }
    assert!(s.run("raster.function", &json!({"layer": dem, "function": "warp"})).is_err());
    assert!(s.run("raster.function", &json!({"layer": dem, "function": "bandMath", "expression": "b2"})).is_err());
    // A remap's `keep`, read off the command's thread, is still said when it can't be read (#1600).
    let remap = json!({"layer": dem, "function": "remap", "ranges": [[0, 300, 1]], "keep": "auto"});
    s.run("raster.function", &remap).unwrap();
    assert!(s.notices.iter().any(|n| n.text.contains("keep = \"auto\" (read as false)")), "{:?}", s.notices.last());
    let r = s
        .run(
            "raster.functionChain",
            &json!({"layer": dem, "steps": [{"function": "slope"}, {"function": "threshold", "value": 10}], "name": "Steep"}),
        )
        .unwrap();
    let steep = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
    assert_eq!(steep.name, "Steep");
    let data = steep.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert!(data.bands[0].stats.max == 1.0 && data.bands[0].stats.min == 0.0);
    // Rasters made by functions save with the project.
    let text = serde_json::to_string(&s.project).unwrap();
    let back = rustgis_engine::Project::from_json(&text).unwrap();
    assert!(back.map().layer_by_name("Steep").unwrap().raster.as_ref().unwrap().data.is_some());
    // Suitability: high and flat.
    let slope_name = format!("{dem}_slope");
    let r = s
        .run(
            "analysis.suitability",
            &json!({"criteria": [
        {"layer": dem, "ranges": [[0, 250, 1], [250, 1000, 10]], "weight": 2},
        {"layer": slope_name, "ranges": [[0, 5, 10], [5, 90, 1]], "weight": 1}]}),
        )
        .unwrap();
    assert!(r["layer"].as_u64().is_some());
    // Viewshed and line of sight: the wall at column 30 hides what's beyond it.
    // On the flat northern edge: everything west of the wall is in view.
    // Bilinear heights are the default: on this hill and wall they see at least what the nearest
    // cells do (a cell nearer the top no longer stands in for the ground), and little more. Any
    // other name, or a value that isn't one, is refused, saying which there are.
    let mark = s.notice_mark();
    let v = s.run("analysis.viewshed", &json!({"layer": dem, "lon": 10.0055, "lat": 45.0395, "height": 2})).unwrap();
    assert!(v["visibleCells"].as_u64().unwrap() > 100, "{v}");
    let b = s.run("analysis.viewshed", &json!({"layer": dem, "lon": 10.0055, "lat": 45.0395, "height": 2, "heights": "Bilinear"})).unwrap();
    let n = s.run("analysis.viewshed", &json!({"layer": dem, "lon": 10.0055, "lat": 45.0395, "height": 2, "heights": "nearest"})).unwrap();
    let (def, bil, near) = (v["visibleCells"].as_u64().unwrap(), b["visibleCells"].as_u64().unwrap(), n["visibleCells"].as_u64().unwrap());
    assert_eq!(def, bil, "default viewshed should use bilinear heights");
    assert!(bil >= near && bil <= near + near / 10, "nearest {near}, bilinear {bil}");
    // A DEM with every cell holding data: nothing to say about ground with none, and the answer
    // says none.
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
    for a in [&v, &b, &n] {
        assert_eq!((&a["acrossNoData"], &a["readNearest"]), (&json!(0), &json!(0)), "{a}");
    }
    for bad in [json!("cubic"), json!(1)] {
        let e = s.run("analysis.viewshed", &json!({"layer": dem, "lon": 10.0055, "lat": 45.0395, "heights": bad})).unwrap_err();
        assert!(e.to_string().contains(r#"heights must be "nearest" or "bilinear", not "#), "{e}");
    }
    let los = s.run("analysis.lineOfSight", &json!({"layer": dem, "from": [10.0205, 45.0395], "to": [10.0355, 45.0395]})).unwrap();
    assert_eq!(los["visible"], false);
    let los = s.run("analysis.lineOfSight", &json!({"layer": dem, "from": [10.0205, 45.0395], "to": [10.0055, 45.0395]})).unwrap();
    assert_eq!(los["visible"], true);
    // IDW of city populations, with an environment extent and cell size.
    s.run("gp.env", &json!({"extent": [-10, 35, 30, 60], "cellSize": 0.5})).unwrap();
    let r = s.run("analysis.interpolate", &json!({"layer": "Cities", "field": "pop_max"})).unwrap();
    let idw =
        s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!((idw.width, idw.height), (80, 50));
    // The environment extent limits tools to the features meeting it.
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 10, "output": "Europe buffers"}})).unwrap();
    let europe = s.map().layer_by_name("Europe buffers").unwrap().dataset.features.len();
    let all = s.map().layer_by_name("Cities").unwrap().dataset.features.len();
    assert!(europe > 10 && europe < all / 2, "{europe} of {all}");
    let env = s.run("gp.env", &json!({"extent": null, "cellSize": null})).unwrap();
    // This computer's memory limits are said, never below the browser's fixed ones (#1291 step 2).
    let limit = |k: &str| env["limits"][k].as_u64().unwrap_or(0) as usize;
    assert!(limit("rasterSamples") >= rustgis_data::raster::SAMPLES_FLOOR, "{env}");
    assert!(limit("outputPixels") >= rustgis_analysis::rasterops::PIXELS_FLOOR, "{env}");
    assert!(limit("pagedFeatures") >= rustgis_data::ogc::PAGED_FEATURES_FLOOR, "{env}");
    assert!(limit("densityCells") >= rustgis_analysis::DENSITY_CELLS_FLOOR, "{env}");
    assert!(limit("bufferBytes") >= 512 << 20 && limit("threadScratchBytes") >= 256 << 20, "{env}");
    assert_eq!(limit("undoBytes"), rustgis_data::memory::undo_history(), "{env}");
    assert!(limit("projectBytes") as u64 == rustgis_engine::project::max_bytes() && limit("projectBytes") >= 512 << 20, "{env}");
    assert!(
        limit("fileBytes") as u64 == rustgis_data::io::max_bytes() && limit("fileBytes") as u64 >= rustgis_data::io::BYTES_FLOOR,
        "{env}"
    );
    // Network route along the rivers: two points on the same river.
    let rivers = s.map().layer_by_name("Rivers").unwrap();
    let (a, b2) = match rivers.dataset.features.iter().filter_map(|f| f.geometry.as_ref()).find_map(|g| match g {
        rustgis_data::Geometry::Line(p) if p[0].len() > 10 => Some((p[0][0], p[0][p[0].len() - 1])),
        _ => None,
    }) {
        Some(x) => x,
        None => panic!("no river"),
    };
    let r = s.run("analysis.route", &json!({"layer": "Rivers", "from": [a.x, a.y], "to": [b2.x, b2.y]})).unwrap();
    assert!(r["lengthKm"].as_f64().unwrap() > 10.0, "{r}");
    // Neighbourhood, simulation, profile, exploration, similarity, conversion.
    let n = s
        .run("analysis.neighborhood", &json!({"lon": 2.35, "lat": 48.85, "radius": 300000, "layers": ["Cities"], "select": true}))
        .unwrap();
    assert!(n["layers"][0]["count"].as_u64().unwrap() >= 2);
    // A center that's no place is refused, not taken as a pole (#1033).
    assert!(s.run("analysis.neighborhood", &json!({"lon": 2.35, "lat": 1000, "radius": 300000})).is_err());
    // Lines near a pole with more vertices than one search measures: those past its steps are
    // counted at the least distance they could be, and it says how many (#1033); a search that
    // measures every one says nothing.
    let mut ds = rustgis_data::Dataset::new("Spirals", rustgis_data::GeometryType::Polyline, vec![]);
    for _ in 0..300 {
        let line = (0..=348).map(|i| rustgis_data::Coord::new(if i % 2 == 0 { -179.5 } else { 179.5 }, 89.95)).collect();
        ds.push(Some(rustgis_data::Geometry::Line(vec![line])), vec![]);
    }
    s.map_mut().add_dataset(ds);
    let mark = s.notice_mark();
    let n = s.run("analysis.neighborhood", &json!({"lon": 0, "lat": 89.9, "radius": 10000, "layers": ["Spirals"]})).unwrap();
    assert_eq!(n["layers"][0]["count"], 300);
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert!(said.iter().any(|t| t.starts_with("299 feature(s) near a pole (Spirals 299)") && t.contains("beyond the radius")), "{said:?}");
    let mark = s.notice_mark();
    s.run("analysis.neighborhood", &json!({"lon": 0, "lat": 89.9, "radius": 10000, "layers": ["Cities"]})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("near a pole")), "{:?}", s.notices_since(mark));
    s.run("select.byAttributes", &json!({"layer": "Countries", "where": "name = 'France'"})).unwrap();
    let sim = s.run("analysis.simulate", &json!({"layer": "Countries", "count": 20, "seed": 3})).unwrap();
    assert_eq!(sim["points"], 20);
    s.run("select.clear", &Value::Null).unwrap();
    let prof = s.run("data.profile", &json!({"layer": "Countries"})).unwrap();
    assert!(prof["fields"].as_array().unwrap().iter().any(|f| f["field"] == "pop_est" && f["min"].as_f64().is_some()));
    let ex = s.run("data.explore", &json!({"layer": "Countries", "fields": ["pop_est", "gdp_md"]})).unwrap();
    assert!(ex["correlation"][0][1].as_f64().unwrap() > 0.3, "population and GDP correlate");
    let fr = s.map().layer_by_name("Countries").unwrap().dataset.features.iter().position(|_| true).unwrap();
    let sm = s.run("data.similar", &json!({"layer": "Countries", "row": fr, "fields": ["pop_est", "gdp_md"], "count": 3})).unwrap();
    assert_eq!(sm["similar"].as_array().unwrap().len(), 3);
    for fmt in ["kml", "gpx", "wkt", "geojson", "csv"] {
        let t = s.run("data.convert", &json!({"layer": "Cities", "format": fmt})).unwrap();
        assert!(t["text"].as_str().unwrap().len() > 1000, "{fmt}");
    }
    // Models chain tools; scripts run commands.
    s.run(
        "model.new",
        &json!({"name": "Buffer then dissolve", "steps": [
        {"tool": "buffer", "params": {"input": "Cities", "distance": 50}},
        {"tool": "dissolve", "params": {"input": "%1"}}]}),
    )
    .unwrap();
    let r = s.run("model.run", &json!({"name": "Buffer then dissolve"})).unwrap();
    assert_eq!(r["ran"].as_array().unwrap().len(), 2);
    assert!(s.run("model.new", &json!({"steps": [{"tool": "nope", "params": {}}]})).is_err());
    // A model carried in a file can't touch files.
    s.project.models.push(rustgis_engine::project::Model {
        name: "From a file".into(),
        steps: vec![rustgis_engine::project::ModelStep {
            tool: "buffer".into(),
            params: json!({"input": "Cities", "distance": 5, "output": "/tmp/x.shp"}),
        }],
        ..Default::default()
    });
    let e = s.run("model.run", &json!({"name": "From a file"})).unwrap_err();
    assert!(e.contains("from a file"), "{e}");
    let m = s.run("model.new", &json!({"name": "Replay", "fromHistory": true})).unwrap();
    assert!(m["steps"].as_u64().unwrap() >= 2);
    let dissolve = s.project.models.last().unwrap().steps.iter().find(|st| st.tool == "dissolve").unwrap();
    assert!(dissolve.params["input"].as_str().unwrap().starts_with('%'), "history inputs wire to earlier steps");
    let r = s.run("script.run", &json!({"script": "# zoom then select\nmap.goToXY {\"lon\": 2, \"lat\": 48, \"scale\": 5000000}\nselect.byAttributes {\"layer\": \"Cities\", \"where\": \"pop_max > 1000000\"}"})).unwrap();
    assert_eq!(r["ran"].as_array().unwrap().len(), 2);
    assert!(s.run("script.run", &json!({"script": "no.such {}"})).is_err());
    model_graphs(&mut s);
    let g = s.run("gp.gallery", &json!({"kind": "raster"})).unwrap();
    assert!(g.as_array().unwrap().iter().any(|t| t["id"] == "raster.function"));
}

/// A script's Simulation is made on the script's copy and its points taken as the script lands: the
/// Find Similar after it, which is refused on the window's thread unless its own answer is taken
/// too, finds the layer added, though another layer has taken its id.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_takes_its_simulation_and_what_reads_its_points() {
    use rustgis_analysis::control::Control;
    let mut s = world();
    let layers = s.map().layers.len();
    let lines = [
        format!("analysis.simulate {}", json!({"layer": "Countries", "count": 1, "name": "Dots"})),
        format!("data.similar {}", json!({"layer": "Dots", "row": 0, "count": 2})),
    ];
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "script.run", &json!({"script": lines.join("\n")})).unwrap();
    let read = std::thread::Builder::new().spawn(move || read.run(&Control::new())).unwrap().join().unwrap().unwrap();
    assert_eq!(s.map().layers.len(), layers, "nothing is added before it lands");
    rustgis_engine::cmd::layer::add_dataset(&mut s, rustgis_data::Dataset::new("other", rustgis_data::GeometryType::Point, vec![]));
    s.statistics_need_read_ahead(true);
    rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(s.map().layers.len(), layers + 2);
    assert!(s.map().layer_by_name("Dots").unwrap().selection.len() > 1, "Find Similar selected on the points added");
}

/// Cells move, count their runs and forget their outputs; a Jupyter file keeps the counts (#1056).
#[test]
fn notebook_cells_move_count_their_runs_and_clear() {
    let mut s = world();
    s.run("notebook.new", &json!({"name": "Cells"})).unwrap();
    s.run("notebook.editCell", &json!({"cell": 1, "source": "map.zoomIn {}"})).unwrap();
    s.run("notebook.addCell", &json!({"source": "no.such.command"})).unwrap();
    s.run("notebook.run", &Value::Null).unwrap();
    s.run("notebook.run", &json!({"cell": 1})).unwrap();
    let counts = |s: &Session| s.project.notebooks[0].cells.iter().map(|c| c.run_count()).collect::<Vec<_>>();
    assert_eq!(counts(&s), [None, Some(3), Some(2)]);

    // The counts are in the .ipynb file, and carry on from it.
    let bytes = rustgis_engine::cmd::notebook::notebook_file(&mut s, 0, true).unwrap();
    let file: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!((&file["cells"][1]["execution_count"], &file["cells"][2]["execution_count"]), (&json!(3), &json!(2)));
    let mut other = world();
    other.run("notebook.open", &json!({"text": String::from_utf8(bytes).unwrap()})).unwrap();
    assert_eq!(counts(&other), [None, Some(3), Some(2)]);
    other.run("notebook.run", &json!({"cell": 1})).unwrap();
    assert_eq!(counts(&other), [None, Some(4), Some(2)]);

    // A moved cell takes its output along, and the notebook stays the user's own.
    s.run("notebook.moveCell", &json!({"cell": 2, "to": 0})).unwrap();
    assert_eq!(counts(&s), [Some(2), None, Some(3)]);
    assert!(s.item_trusted("notebook", "Cells"));
    assert!(s.run("notebook.moveCell", &json!({"cell": 0, "to": 3})).unwrap_err().contains("0 to 2"));
    assert!(s.run("notebook.moveCell", &json!({"cell": 0})).is_err());

    assert_eq!(s.run("notebook.clearOutputs", &json!({"cell": 0})).unwrap()["cleared"], 1);
    assert_eq!(counts(&s), [None, None, Some(3)]);
    assert_eq!(s.run("notebook.clearOutputs", &Value::Null).unwrap()["cleared"], 1);
    assert!(s.project.notebooks[0].cells.iter().all(|c| c.output.is_none() && !c.error && c.run_count().is_none()));
    assert_eq!(s.run("notebook.clearOutputs", &Value::Null).unwrap()["cleared"], 0);
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.project.notebooks[0].cells[2].output.is_some(), "clearing can be undone");

    // A Python notebook's images are outputs too.
    let text = json!({"nbformat": 4, "metadata": {"kernelspec": {"name": "python3"}}, "cells": [{"cell_type": "code", "source": "1", "execution_count": 7,
        "outputs": [{"output_type": "display_data", "data": {"image/png": "AAAA"}}]}]});
    s.run("notebook.open", &json!({"text": text.to_string()})).unwrap();
    assert_eq!(s.run("notebook.clearOutputs", &Value::Null).unwrap()["cleared"], 1);
    let nb = s.project.notebooks.last().unwrap();
    assert!(nb.cells[0].images().is_empty() && nb.cells[0].run_count().is_none());
}

/// Results read as `key: value` with every value there; what isn't a whole result is as it was.
#[test]
fn notebook_results_read_as_text() {
    use rustgis_engine::cmd::notebook::readable_output as read;
    assert_eq!(
        read("map.zoomIn: done\nselect.all: {\"selected\":2,\"layer\":\"Cities\"}"),
        "map.zoomIn: done\nselect.all: layer: Cities, selected: 2"
    );
    assert_eq!(read("a.b: [1,2.5,null,true]\na.b: {}\na.b: []"), "a.b: 1, 2.5, none, true\na.b: none\na.b: none");
    assert_eq!(
        read(r#"a.b: {"fields":["name","pop"],"rows":[{"n":1},{"n":[2,[3]]}],"text":"x\ny"}"#),
        "a.b:\n  fields: name, pop\n  rows:\n    1: n: 1\n    2:\n      n:\n        1: 2\n        2: 3\n  text: \"x\\ny\""
    );
    for whole in ["a.b: {\"cut\":", "no command: {\"a\":1}", "Traceback: failed", "plain"] {
        assert_eq!(read(whole), whole);
    }
    let deep = format!("a.b: {}1{}", "[".repeat(100), "]".repeat(100));
    assert_eq!(read(&deep).matches('[').count(), 100 - 6, "deeper levels stay JSON");
}

/// A script that updates a layer held in Web Mercator and then simulates points in it takes the
/// points made ahead: the copy's layer and this one each convert the tool's rows, to the same values.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_simulates_in_a_layer_a_tool_before_it_updated() {
    use rustgis_analysis::control::Control;
    use rustgis_data::raster::Crs::WebMercator;
    use rustgis_data::{Dataset, Geometry, GeometryType};
    use rustgis_geom::Coord;
    let mut s = new_session(Project::default());
    let ring = [(10.0, 45.0), (11.0, 45.0), (11.0, 46.0), (10.0, 46.0), (10.0, 45.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    let mut ds = Dataset::new("Parcels", GeometryType::Polygon, vec![]);
    ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
    ds.hold_as(WebMercator, Some(WebMercator)).unwrap();
    rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    let lines = [
        format!("gp.run {}", json!({"tool": "calculateGeometry", "params": {"input": "Parcels"}})),
        format!("analysis.simulate {}", json!({"layer": "Parcels", "field": "area_km2", "rate": 0.001, "name": "Dots"})),
    ];
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "script.run", &json!({"script": lines.join("\n")})).unwrap();
    let read = std::thread::Builder::new().spawn(move || read.run(&Control::new())).unwrap().join().unwrap().unwrap();
    rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap();
    let points = s.map().layer_by_name("Dots").unwrap().dataset.features.len();
    assert_eq!(points, 9, "a thousandth of the parcel's 8,700 km² or so");
}

/// A script that updates a layer held in Web Mercator and then reads it takes what was made ahead:
/// the copy's layer and this one each convert the tool's rows, into rows that are equal, not shared.
/// Asked on its own, each is still refused when a value changed in the meantime.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_reads_ahead_a_layer_a_tool_before_it_updated() {
    use rustgis_analysis::control::Control;
    use rustgis_data::raster::Crs::WebMercator;
    use rustgis_data::{Dataset, Geometry, GeometryType};
    use rustgis_geom::Coord;
    for ((command, params), changed) in [
        ("analysis.route", json!({"layer": "Roads", "from": [10.0, 45.0], "to": [10.1, 45.1], "name": "Path"})),
        ("data.similar", json!({"layer": "Roads", "row": 0, "count": 1})),
        ("topology.validate", json!({})),
    ]
    .into_iter()
    .flat_map(|c| [(c.clone(), false), (c, true)])
    {
        let mut s = new_session(Project::default());
        let mut ds = Dataset::new("Roads", GeometryType::Polyline, vec![rustgis_data::Field::new("n", rustgis_data::FieldType::Integer)]);
        for x in [10.0, 11.0] {
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(x, 45.0), Coord::new(x + 0.1, 45.1)]])), vec![rustgis_data::Value::Int(1)]);
        }
        ds.hold_as(WebMercator, Some(WebMercator)).unwrap();
        rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
        s.run("topology.rules", &json!({"add": {"rule": "mustNotHaveDangles", "layer": "Roads"}})).unwrap();
        let script = format!("gp.run {}\n{command} {params}", json!({"tool": "calculateGeometry", "params": {"input": "Roads"}}));
        // A script would run its tool again on the changed layer, so the command is asked alone.
        let (asked, params) = if changed { (command, params) } else { ("script.run", json!({"script": script})) };
        let read = rustgis_engine::cmd::reads::read_ahead(&mut s, asked, &params).unwrap();
        let read = std::thread::Builder::new().spawn(move || read.run(&Control::new())).unwrap().join().unwrap().unwrap();
        if changed {
            s.run("edit.setValue", &json!({"layer": "Roads", "row": 1, "field": "n", "value": 2})).unwrap();
        }
        match rustgis_engine::cmd::reads::read_land(&mut s, read) {
            Ok(_) => assert!(!changed, "{command}: a changed value landed"),
            Err(e) => assert!(changed && e.contains("again"), "{command}: {e}"),
        }
    }
}

/// A script that updates a layer held in Web Mercator and then converts labels takes the annotation
/// made ahead: the rows its copy and this map each converted are equal, not shared (#6133). With the
/// layer changed here meanwhile its lines run again, so the annotation shows it as it is now.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_converts_labels_beside_a_layer_a_line_before_it_updated() {
    use rustgis_analysis::control::Control;
    use rustgis_data::raster::Crs::WebMercator;
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType};
    use rustgis_geom::Coord;
    for (converted, changed, updates) in
        [("Roads", false, true), ("Towns", false, true), ("Roads", true, true), ("Towns", true, true), ("Roads", true, false)]
    {
        let mut s = new_session(Project::default());
        for (name, y) in [("Roads", 45.0), ("Towns", 45.3)] {
            let mut ds = Dataset::new(name, GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
            for x in [10.0, 11.0] {
                let line = vec![Coord::new(x, y), Coord::new(x + 0.5, y + 0.1)];
                ds.push(Some(Geometry::Line(vec![line])), vec![rustgis_data::Value::Int(1)]);
            }
            ds.hold_as(WebMercator, Some(WebMercator)).unwrap();
            rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
            s.run("labels.by", &json!({"layer": name, "text": "n"})).unwrap();
        }
        s.run("map.zoomFull", &json!({})).unwrap();
        let update = json!({"tool": "calculateGeometry", "params": {"input": "Roads"}});
        let convert = format!("labels.convert {}", json!({"layer": converted}));
        let script = if updates { format!("gp.run {update}\n{convert}") } else { convert };
        let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "script.run", &json!({"script": script})).unwrap();
        let read = std::thread::Builder::new().spawn(move || read.run(&Control::new())).unwrap().join().unwrap().unwrap();
        if changed {
            s.run("edit.setValue", &json!({"layer": converted, "row": 1, "field": "n", "value": 2})).unwrap();
        }
        let landed = rustgis_engine::cmd::reads::read_land(&mut s, read);
        if !updates {
            // No line before it to run again: what was made ahead is refused.
            assert!(landed.unwrap_err().contains("convert again"));
            continue;
        }
        landed.unwrap();
        let made = &s.map().layer_by_name(&format!("{converted} Annotation")).unwrap().dataset;
        let text = made.field_index("TEXT").unwrap();
        let mut said: Vec<_> = made.features.rows().map(|row| row.value(text) == rustgis_data::ValueRef::Text("2")).collect();
        said.sort_unstable();
        assert_eq!(said, [false, changed], "{converted}");
    }
}

/// Model Designer graphs: validated, run in flow order, intermediate results dropped, outputs named.
fn model_graphs(s: &mut Session) {
    let graph = json!({
        "nodes": [
            {"id": "i1", "kind": "input", "x": 0, "y": 0, "layer": "Cities"},
            {"id": "t1", "kind": "tool", "x": 240, "y": 0, "tool": "buffer", "params": {"distance": 20}},
            {"id": "t2", "kind": "tool", "x": 480, "y": 0, "tool": "dissolve"},
            {"id": "o1", "kind": "output", "x": 720, "y": 0, "name": "City zones"}
        ],
        "edges": [
            {"from": "i1", "fromPort": "out", "to": "t1", "toPort": "input"},
            {"from": "t1", "fromPort": "out", "to": "t2", "toPort": "input"},
            {"from": "t2", "fromPort": "out", "to": "o1", "toPort": "in"}
        ]
    });
    s.run("model.save", &json!({"name": "Zones", "graph": graph})).unwrap();
    let m = s.project.models.iter().find(|m| m.name == "Zones").unwrap();
    assert_eq!(m.steps.len(), 2, "steps follow the graph");
    assert_eq!(m.steps[1].params["input"], "%1");
    assert_eq!(s.run("model.validate", &json!({"name": "Zones"})).unwrap()["ok"], true);
    let layers = s.map().layers.len();
    let r = s.run("model.run", &json!({"name": "Zones"})).unwrap();
    assert_eq!(r["ran"].as_array().unwrap().len(), 2);
    assert_eq!(r["outputs"], json!(["City zones"]));
    assert!(s.map().layer_by_name("City zones").is_some());
    assert_eq!(s.map().layers.len(), layers + 1, "the buffer, only feeding the dissolve, is removed");
    let report = s.model_run.clone().unwrap();
    assert!(report.ok && report.nodes.iter().all(|n| n.status == "done"));
    // Run again: the output name stays unique.
    let r = s.run("model.run", &json!({"name": "Zones"})).unwrap();
    assert_eq!(r["outputs"], json!(["City zones 2"]));

    // A result kept by an output and fed on to another tool: the tool reads it by its new name,
    // whichever runs first.
    let both = json!({"nodes": [
        {"id": "i1", "kind": "input", "x": 0, "y": 0, "layer": "Cities"},
        {"id": "t1", "kind": "tool", "x": 200, "y": 0, "tool": "buffer", "params": {"distance": 20}},
        {"id": "o1", "kind": "output", "x": 300, "y": 0, "name": "Buffers"},
        {"id": "t2", "kind": "tool", "x": 400, "y": 0, "tool": "dissolve"}],
        "edges": [{"from": "i1", "fromPort": "out", "to": "t1", "toPort": "input"},
                  {"from": "t1", "fromPort": "out", "to": "o1", "toPort": "in"},
                  {"from": "t1", "fromPort": "out", "to": "t2", "toPort": "input"}]});
    let r = s.run("model.run", &json!({"graph": both})).unwrap();
    assert_eq!(r["outputs"][0], "Buffers");
    // Saving over a model from a file keeps it one.
    s.run("model.save", &json!({"name": "From disk", "graph": both, "imported": true})).unwrap();
    assert!(!s.item_trusted("model", "from disk"));
    s.run("model.save", &json!({"name": "From disk", "graph": both, "rename": "Renamed"})).unwrap();
    assert!(!s.item_trusted("model", "renamed") && !s.item_trusted("model", "from disk"));
    s.run("model.remove", &json!({"name": "Renamed"})).unwrap();

    // Problems: a missing layer, an unconnected required input, a loop.
    let mut bad = graph.clone();
    bad["nodes"][0]["layer"] = json!("Nowhere");
    bad["edges"].as_array_mut().unwrap().push(json!({"from": "t2", "fromPort": "out", "to": "t1", "toPort": "input"}));
    let v = s.run("model.validate", &json!({"graph": bad})).unwrap();
    let codes: Vec<&str> = v["problems"].as_array().unwrap().iter().map(|p| p["code"].as_str().unwrap()).collect();
    assert!(codes.contains(&"missing-layer") && codes.contains(&"duplicate-input") && codes.contains(&"cycle"), "{codes:?}");
    let e = s.run("model.run", &json!({"graph": bad})).unwrap_err();
    assert!(!e.is_empty());
    assert!(!s.model_run.as_ref().unwrap().ok);
    // A failing tool stops the run, names its node and leaves the project as it was.
    let layers = s.map().layers.len();
    let fails = json!({"nodes": [
        {"id": "i1", "kind": "input", "layer": "Cities"},
        {"id": "t1", "kind": "tool", "tool": "buffer", "params": {"distance": 20}},
        {"id": "t2", "kind": "tool", "tool": "dissolve", "params": {"field": "no_such_field"}}],
        "edges": [{"from": "i1", "fromPort": "out", "to": "t1", "toPort": "input"},
                  {"from": "t1", "fromPort": "out", "to": "t2", "toPort": "input"}]});
    s.run("model.run", &json!({"graph": fails})).unwrap_err();
    let rep = s.model_run.clone().unwrap();
    assert_eq!(rep.nodes.last().unwrap().status, "error");
    assert_eq!(s.map().layers.len(), layers, "a failed run is undone");
    // A parameter a step's tool ignores is said once for the run (#2307): in the error of a run
    // that fails later, which keeps it after the rollback, and beside the result of one that doesn't.
    let failing_ignores = json!({"nodes": [
        {"id": "i1", "kind": "input", "layer": "Cities"},
        {"id": "t1", "kind": "tool", "tool": "buffer", "params": {"distance": 20, "unit": "Miles"}},
        {"id": "t2", "kind": "tool", "tool": "dissolve", "params": {"field": "no_such_field"}}],
        "edges": [{"from": "i1", "fromPort": "out", "to": "t1", "toPort": "input"},
                  {"from": "t1", "fromPort": "out", "to": "t2", "toPort": "input"}]});
    let e = s.run("model.run", &json!({"graph": failing_ignores})).unwrap_err();
    assert!(e.contains("Buffer ignores 'unit'"), "{e}");
    let repeats = json!({"nodes": [
        {"id": "i1", "kind": "input", "layer": "Cities"},
        {"id": "t1", "kind": "tool", "tool": "buffer", "params": {"distance": 20, "unit": "Miles"}},
        {"id": "t2", "kind": "tool", "tool": "buffer", "params": {"distance": 5, "unit": "Miles"}}],
        "edges": [{"from": "i1", "fromPort": "out", "to": "t1", "toPort": "input"},
                  {"from": "t1", "fromPort": "out", "to": "t2", "toPort": "input"}]});
    let mark = s.notice_mark();
    s.run("model.run", &json!({"graph": repeats})).unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|t| t.contains("ignores 'unit'")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("(in 2 steps)"), "{said:?}");
    // Two outputs on one result are refused.
    let mut twice = graph.clone();
    twice["nodes"].as_array_mut().unwrap().push(json!({"id": "o2", "kind": "output", "name": "Again"}));
    twice["edges"].as_array_mut().unwrap().push(json!({"from": "t2", "fromPort": "out", "to": "o2", "toPort": "in"}));
    let v = s.run("model.validate", &json!({"graph": twice})).unwrap();
    assert!(v["problems"].as_array().unwrap().iter().any(|p| p["code"] == "shared-output"));
    // An unsaved graph exports as passed.
    let t = s.run("model.export", &json!({"name": "Unsaved", "graph": twice})).unwrap();
    assert!(t["text"].as_str().unwrap().contains("Again"));
    // Hostile graphs: repeated ids, unknown kinds and ports, edges to nowhere, huge positions.
    for junk in [
        json!({"nodes": [{"id": "a", "kind": "tool", "tool": "buffer", "x": 1e308}, {"id": "a", "kind": "weird"}, {"id": "b", "kind": "output"}, {"id": "", "kind": "input"}, 7],
               "edges": [{"from": "a", "fromPort": "zz", "to": "b", "toPort": "nope"}, {"from": "b", "to": "a", "toPort": "input"}, {"from": "a", "to": "a", "toPort": "input"}, {"from": "q", "to": "a", "toPort": "input"}, "x"]}),
        json!({"nodes": "x"}),
        json!({"nodes": [{"id": "t", "kind": "tool", "tool": "buffer", "params": [1, 2]}], "edges": {}}),
    ] {
        let _ = s.run("model.validate", &json!({"graph": junk}));
        let _ = s.run("model.run", &json!({"graph": junk}));
        let _ = s.run("model.export", &json!({"graph": junk}));
        let _ = s.run("model.save", &json!({"name": "Junk", "graph": junk}));
    }
    let _ = s.run("model.remove", &json!({"name": "Junk"}));

    // A graph without positions is laid out along the flow.
    let g = rustgis_engine::model::graph_from_json(&fails).unwrap();
    assert!(g.nodes[0].x < g.nodes[1].x && g.nodes[1].x < g.nodes[2].x);
    // Models saved as steps still run as steps: `%n` anywhere, and a clear error for one too far.
    s.run(
        "model.new",
        &json!({"name": "Steps", "steps": [
        {"tool": "buffer", "params": {"input": "Cities", "distance": 5}},
        {"tool": "dissolve", "params": {"input": "%3"}}]}),
    )
    .unwrap();
    assert!(s.project.models.iter().any(|m| m.name == "Steps" && m.graph.is_none()));
    let e = s.run("model.run", &json!({"name": "Steps"})).unwrap_err();
    assert!(e.contains("uses %3"), "{e}");
    s.run("model.remove", &json!({"name": "Steps"})).unwrap();
    // Old step models open as graphs.
    let steps = vec![
        rustgis_engine::project::ModelStep { tool: "buffer".into(), params: json!({"input": "Cities", "distance": 5}) },
        rustgis_engine::project::ModelStep { tool: "dissolve".into(), params: json!({"input": "%1"}) },
    ];
    let g = rustgis_engine::model::checked_steps_to_graph(&steps).unwrap();
    assert_eq!(g.nodes.len(), 3);
    assert_eq!(g.edges.len(), 2);
    assert_eq!(rustgis_engine::model::graph_to_steps(&g), steps);
    // Export and import as a model file; an imported model may not touch files.
    let text = s.run("model.export", &json!({"name": "Zones"})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(text.contains(rustgis_engine::model::SCHEMA));
    let m = s.run("model.import", &json!({"text": text})).unwrap();
    let imported = m["model"].as_str().unwrap().to_string();
    assert_ne!(imported, "Zones");
    assert!(s.project.models.iter().any(|m| m.name == imported && m.graph.as_ref().is_some_and(|g| g.nodes.len() == 4)));
    let mut writes = graph.clone();
    writes["nodes"][1]["params"]["output"] = json!("/tmp/zones.shp");
    s.run("model.new", &json!({"name": "Writes", "graph": writes, "imported": true})).unwrap();
    let e = s.run("model.run", &json!({"name": "Writes"})).unwrap_err();
    assert!(e.contains("from a file"), "{e}");
    for n in ["Zones", "Writes", imported.as_str()] {
        s.run("model.remove", &json!({"name": n})).unwrap();
    }
}

/// A script can't edit a layer read in place from its file, as a command run on its own can't:
/// a later line loading the layer would otherwise lose the edit without a word.
#[test]
fn scripts_refuse_edits_to_streamed_layers() {
    let path = grid_fgb("script-streamed", 20);
    let mut s = with_streamed(&path);
    let before = s.map().layer_by_name("Streamed").map(|l| l.dataset.features.len());
    let script = "edit.enable {\"on\": true}\nedit.addFeature {\"layer\": \"Streamed\", \"geometry\": {\"type\": \"Point\", \"coordinates\": [1, 2]}}\nlayer.loadAll {\"layer\": \"Streamed\"}";
    let e = s.run("script.run", &json!({"script": script})).unwrap_err();
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&e), Some(rustgis_data::error::ErrorCode::LayerReadInPlace), "{e}");
    assert!(e.contains("line 2:") && e.contains("read in place"), "{e}");
    let l = s.map().layer_by_name("Streamed").unwrap();
    assert!(l.is_streamed(), "the failed script kept nothing");
    assert_eq!(Some(l.dataset.features.len()), before);
    let _ = std::fs::remove_file(path);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn reload_is_refused_by_imported_workflows_but_runs_in_a_trusted_task() {
    let path = grid_fgb("workflow-reload", 2);
    let mut s = new_session(Project::default());
    let id = s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap()["layer"].clone();
    let task = json!({"name": "Reload", "steps": [{"title": "Reload", "command": "layer.reloadData", "params": {"layer": id}}]});
    assert!(s.run("task.import", &json!({"text": task.to_string()})).unwrap_err().contains("reads or writes files"));
    s.run("task.new", &task).unwrap();
    let mut untrusted = new_session(s.project.clone());
    assert!(untrusted.run("task.run", &json!({"task": "Reload"})).unwrap_err().contains("reads or writes files"));
    let notebook = json!({
        "nbformat": 4,
        "metadata": {"language_info": {"name": "rustgis"}},
        "cells": [{"cell_type": "code", "source": format!("layer.reloadData {{\"layer\": {id}}}")}]
    });
    s.run("notebook.open", &json!({"text": notebook.to_string()})).unwrap();
    let result = s.run("notebook.run", &json!({"cell": 0})).unwrap();
    assert_eq!(result["error"], 0);
    let cell = &s.project.notebooks.last().unwrap().cells[0];
    assert!(cell.error && cell.output.as_deref().is_some_and(|text| text.contains("reads or writes files")));
    let source = s.map().layer(id.as_u64().unwrap() as u32).unwrap().source.clone().unwrap();
    s.run("task.run", &json!({"task": "Reload"})).unwrap();
    assert!(!s.map().layer(id.as_u64().unwrap() as u32).unwrap().source.as_ref().unwrap().same_opening(&source));
    std::fs::remove_file(path).unwrap();
}
