//! Command workflows, background geoprocessing, and the session log.

#[cfg(not(target_arch = "wasm32"))]
use crate::common::export_files_fixture::Files;
#[cfg(feature = "geolibre")]
use crate::common::layer_fixtures::with_raster;
use crate::common::layer_fixtures::{grid_fgb, view_of, with_streamed};
use crate::common::raster_fixture::dem_b64;
use crate::common::session_fixtures::similar_lifecycle_session;
#[cfg(not(target_arch = "wasm32"))]
use crate::common::session_fixtures::world_with_items;
use crate::common::{new_session, world};
use crate::map_system_scan::out_raster;
#[cfg(not(target_arch = "wasm32"))]
use crate::process_fixture::isolate_process_test;
use crate::range_server_fixture::serve_ranges;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Desktop drops share one history step. Python adds the same files separately.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn session_script_checks_the_whole_drop_before_undoing_any_file() {
    use rustgis_engine::data::loss::LossCode;

    let files = Files::new();
    let path = files.path().join("one.geojson");
    std::fs::write(
        &path,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
    )
    .unwrap();
    for (count, edits, fits) in [(200, 0, true), (201, 0, false), (2, 198, true), (2, 199, false)] {
        let mut s = new_session(Project::default());
        for i in 0..count {
            s.merge_undo("file drop");
            s.run("layer.addData", &json!({"path":path, "name":format!("Layer {i}")})).unwrap();
        }
        assert_eq!(s.map().layers.len(), count);
        assert_eq!(s.undo_depth(), 1);
        for i in 0..edits {
            s.run("layer.rename", &json!({"name":format!("Edit {i}")})).unwrap();
        }
        for _ in 0..=edits {
            s.run("edit.undo", &Value::Null).unwrap();
        }
        assert!(s.map().layers.is_empty());
        s.run("edit.redo", &Value::Null).unwrap();
        assert_eq!(s.map().layers.len(), count);
        let mark = s.notice_mark();
        let out = s.run("project.sessionScript", &json!({})).unwrap();
        let text = out["text"].as_str().unwrap();
        assert_eq!(text.matches("s.run(\n    \"layer.addData\"").count(), count);
        assert_eq!(text.lines().filter(|line| *line == "s.run(\"edit.undo\")").count(), edits);
        let losses = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedSessionCommands)).count();
        if fits {
            assert!(text.contains(&format!("for _ in range({count}):\n    s.run(\"edit.undo\")")));
            assert!(text.contains(&format!("for _ in range({count}):\n    s.run(\"edit.redo\")")));
            assert_eq!(losses, 0);
        } else {
            assert!(!text.contains("for _ in range("), "{count} files and {edits} edits");
            assert!(text.contains("200 history steps"));
            assert!(text.contains("# s.run(\"edit.undo\")") && text.contains("# s.run(\"edit.redo\")"));
            assert_eq!(out["comments"], 2);
            assert_eq!(losses, 1);
        }
    }
}

/// A drag's last repeat can change nothing. Its step still counts, so the drop before it is undone.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_merged_edit_ending_without_a_change_still_counts_as_a_step() {
    let files = Files::new();
    let path = files.path().join("one.geojson");
    std::fs::write(&path, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    let mut s = new_session(Project::default());
    for name in ["One", "Two"] {
        s.merge_undo("file drop");
        s.run("layer.addData", &json!({"path":path, "name":name})).unwrap();
    }
    s.run("layout.new", &Value::Null).unwrap();
    let id = s.run("layout.addElement", &json!({"kind":"text", "text":"Title"})).unwrap()["element"].clone();
    for _ in 0..2 {
        s.merge_undo("press");
        s.run("layout.update", &json!({"element":id, "text":"Flood risk"})).unwrap();
    }
    while s.undo_depth() > 0 {
        s.run("edit.undo", &Value::Null).unwrap();
    }
    assert!(s.map().layers.is_empty());
    let out = s.run("project.sessionScript", &json!({})).unwrap();
    let text = out["text"].as_str().unwrap();
    assert!(text.contains("for _ in range(2):\n    s.run(\"edit.undo\")"), "{text}");
    assert_eq!(out["comments"], 0, "{text}");
}

/// Whether a script's line edited is measured, not inferred from what it may reach (#2621): an
/// export writes a file, the command log reaches app state, yet neither changes what undo
/// restores. Saving as another file does, and the script's step brings the first file back.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn script_step_follows_what_its_lines_change_not_what_they_reach() {
    let mut s = world();
    let files = Files::new();
    let dir = files.path();
    let first = dir.join("first.rgis");
    s.run("project.saveAs", &json!({"path": first})).unwrap();
    let depth = s.undo_depth();
    let top = s.map().layers[0].name.clone();
    let export = format!("share.exportLayer {}", json!({"layer": top, "path": dir.join("out.geojson")}));
    let log = "project.logCommands {\"on\": true}\nproject.logCommands {\"on\": false}";
    for script in [export, log.into()] {
        s.run("script.run", &json!({"script": script})).unwrap();
        assert_eq!((s.undo_depth(), s.dirty()), (depth, false), "{script}");
    }
    assert!(dir.join("out.geojson").exists());
    let second = dir.join("second.rgis");
    s.run("script.run", &json!({"script": format!("project.saveAs {}", json!({"path": second}))})).unwrap();
    assert_eq!((s.undo_depth(), s.path.as_deref()), (depth + 1, Some(second.as_path())));
    assert!(s.run("edit.undo", &json!(null)).is_ok());
    assert_eq!(s.path.as_deref(), Some(first.as_path()));
}

#[cfg(feature = "geolibre")]
#[test]
fn geolibre_tools_run_on_layers_and_add_their_outputs() {
    let mut s = with_raster();
    let st = s.run("gp.geolibre", &Value::Null).unwrap();
    assert_eq!(st["supported"], true);
    assert!(s.run("gp.setGeolibre", &json!({"path": "/no/such/geolibre"})).is_err(), "not a runner");
    let undo = s.undo_label();
    s.run("gp.setGeolibre", &json!({"path": ""})).unwrap();
    assert_eq!(s.undo_label(), undo, "choosing a runner isn't an edit");
    if st["available"] != true {
        eprintln!("skipped: no GeoLibre runner (set RUSTGIS_GEOLIBRE)");
        return;
    }
    let tools = s.run("gp.tools", &Value::Null).unwrap();
    assert!(tools.as_array().unwrap().iter().any(|t| t["id"] == "geolibre:slope"));
    let before = s.map().layers.len();
    let r = s.run("gp.run", &json!({"tool": "geolibre:slope", "params": {"input": "scene"}})).unwrap();
    assert_eq!(r["layers"].as_array().map(Vec::len), Some(1), "{r}");
    assert_eq!(s.map().layers.len(), before + 1);
    let slope = s.map().layer_by_name("Slope").unwrap();
    assert!(slope.is_raster() && slope.raster.as_ref().is_some_and(|r| r.embedded.is_some()), "kept in the project");
    // It saves with the project, and undo takes it away.
    let json = serde_json::to_string(&s.project).unwrap();
    assert!(
        Project::from_json(&json)
            .unwrap()
            .map()
            .layer_by_name("Slope")
            .is_some_and(|l| l.raster.as_ref().is_some_and(|r| r.data.is_some()))
    );
    s.run("edit.undo", &json!(null)).unwrap();
    assert!(s.map().layer_by_name("Slope").is_none());
    // A vector where a raster belongs is an error, not a crash.
    assert!(s.run("gp.run", &json!({"tool": "geolibre:slope", "params": {"input": "Cities"}})).is_err());
}

/// The browser's way: prepare a run, let a runner (here, pretend) produce the files, then
/// apply it with `gp.finish`, which keeps undo and history.
#[cfg(feature = "geolibre")]
#[test]
fn geolibre_runs_can_finish_asynchronously() {
    use rustgis_engine::cmd::gp::{external_complete, external_start};
    let mut s = with_raster();
    assert!(s.run("gp.finish", &json!({"id": 99})).is_err(), "nothing pending");
    assert!(external_complete(&mut s, 99, Ok((vec![], vec![]))).is_err(), "nothing started");
    if s.run("gp.geolibre", &Value::Null).unwrap()["available"] != true {
        eprintln!("skipped: no GeoLibre runner (set RUSTGIS_GEOLIBRE)");
        return;
    }
    assert!(external_start(&mut s, "geolibre:slope", &json!({})).err().unwrap().contains("required"));
    assert!(external_start(&mut s, "buffer", &json!({})).is_err(), "only GeoLibre tools");
    let run = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    assert_eq!((run.tool.as_str(), run.files.len()), ("slope", 1), "the embedded raster is staged");
    assert!(run.argv.iter().any(|a| a.starts_with("--output=/work/")));
    // The "runner" writes the input back as the output.
    let out = run.files[0].1.clone();
    external_complete(&mut s, run.id, Ok((vec![("output.tif".into(), out)], vec![]))).unwrap();
    let before = s.map().layers.len();
    let r = s.run("gp.finish", &json!({"id": run.id})).unwrap();
    assert_eq!(r["layers"].as_array().map(Vec::len), Some(1), "{r}");
    assert_eq!(s.map().layers.len(), before + 1);
    assert!(s.project.gp_history.last().is_some_and(|h| h.ok && h.tool == "Slope"));
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(s.map().layers.len(), before, "undo removes it");
    assert!(s.run("gp.finish", &json!({"id": run.id})).is_err(), "applied once");
    // A runner error is reported like a failed gp.run.
    let run = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    external_complete(&mut s, run.id, Err("trap".into())).unwrap();
    assert_eq!(s.run("gp.finish", &json!({"id": run.id})).unwrap_err(), "Slope: trap");
    // A run of a project that was closed meanwhile doesn't land in the new one.
    let run = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    s.run("project.new", &Value::Null).unwrap();
    assert!(external_complete(&mut s, run.id, Ok((vec![], vec![]))).unwrap_err().contains("project was closed"));
}

/// A GeoLibre tool is given map layers all held in one projected system as they are held, and they
/// are staged in it, coordinates as held (#4645), where they were given in longitude/latitude and
/// staged in degrees or a UTM zone. Needs the runner, for the tool's parameters.
#[cfg(feature = "geolibre")]
#[test]
fn geolibre_is_given_layers_held_in_one_projected_system_as_held() {
    use rustgis_data::raster::Crs;
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_engine::cmd::gp::external_start;
    use rustgis_geom::Coord;
    let mut s = with_raster();
    if s.run("gp.geolibre", &Value::Null).unwrap()["available"] != true {
        eprintln!("skipped: no GeoLibre runner (set RUSTGIS_GEOLIBRE)");
        return;
    }
    let points = |ds: &Dataset| -> Vec<Coord> {
        (0..ds.features.len())
            .filter_map(|i| match ds.features.geometry(i).as_deref() {
                Some(Geometry::Point(c)) => Some(*c),
                _ => None,
            })
            .collect()
    };
    // Across the United States, wider than 40°: in degrees before.
    let mut held = Dataset::new("conus", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    for (i, (x, y)) in [(-120.0, 35.0), (-75.0, 40.0)].into_iter().enumerate() {
        held.push(Some(Geometry::Point(Coord::new(x, y))), vec![V::Int(i as i64)]);
    }
    held.hold_in(Crs::Epsg(5070)).unwrap();
    let kept = points(&held);
    rustgis_engine::cmd::layer::add_dataset(&mut s, held);
    let run = external_start(&mut s, "geolibre:centroid_vector", &json!({"input": "conus"})).unwrap();
    let (_, bytes) = run.files.iter().find(|(name, _)| name.ends_with(".geojson")).expect("the layer is staged as GeoJSON");
    assert!(
        bytes.starts_with(br#"{"crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::5070"}}"#),
        "{}",
        String::from_utf8_lossy(bytes)
    );
    let (back, _) = rustgis_data::io::read_geojson(std::str::from_utf8(bytes).unwrap(), "back").unwrap();
    assert_eq!(points(&back), kept, "staged as held");
    // Its output is asked for as GeoParquet, which holds its numbers in that system; GeoJSON would
    // come back through longitude/latitude.
    assert!(run.argv.iter().any(|a| a.ends_with(".parquet")), "{:?}", run.argv);
    // Reproject Vector to longitude/latitude writes GeoJSON in it: its output is kept as read, not
    // taken for the layers' system (CodeRabbit on #4995: it came back near 96°W, 23°N, EPSG:5070's
    // origin). Run by the runner.
    s.run("gp.run", &json!({"tool": "geolibre:reproject_vector", "params": {"input": "conus", "epsg": 4326, "output": "conus_ll"}}))
        .unwrap();
    let out = &s.map().layer_by_name("conus_ll").expect("the output is added").dataset;
    assert_eq!(out.coord_crs(), Crs::LonLat);
    let at = out.lonlat_extent();
    assert!((at.min_x + 120.0).abs() < 1e-6 && (at.min_y - 35.0).abs() < 1e-6 && (at.max_x + 75.0).abs() < 1e-6, "{at:?}");
}

/// A route over lines held in NAD27 converts them to longitude/latitude through a missing datum
/// grid as its graph is built, on the build's helper threads too: said by the command, as when the
/// graph is built here, when it is built ahead on a thread of its own. The two points aren't
/// joined, so the route itself, written back in NAD27, converts nothing to say it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_route_built_ahead_says_a_missing_datum_grid() {
    use rustgis_analysis::control::Control;
    use rustgis_data::loss::LossCode::ApproximatedTransformation;
    use rustgis_data::{Dataset, Geometry, GeometryType};
    use rustgis_geom::Coord;
    let nad27 = rustgis_data::raster::Crs::from_epsg(4267).unwrap();
    let mut s = new_session(Project::default());
    // Enough lines for the build to share them out among threads; none touches another.
    for name in ["here", "ahead"] {
        let mut ds = Dataset::new(name, GeometryType::Polyline, vec![]);
        for i in 0..300 {
            let x = -90.0 + f64::from(i) * 0.01;
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(x, 35.0), Coord::new(x + 0.005, 35.0)]])), vec![]);
        }
        ds.hold_as(nad27, Some(nad27)).unwrap();
        rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    }
    let asked = |layer: &str| json!({"layer": layer, "from": [-90.0, 35.0], "to": [-87.01, 35.0], "snapDistance": 100.0});
    let said = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.loss() == Some(ApproximatedTransformation)).count();
    let mark = s.notice_mark();
    assert!(s.run("analysis.route", &asked("here")).unwrap_err().contains("connected"));
    let here = said(&s, mark);
    assert_eq!(here, 1, "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "analysis.route", &asked("ahead")).unwrap();
    let read = std::thread::Builder::new().spawn(move || read.run(&Control::new())).unwrap().join().unwrap().unwrap();
    assert!(rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap_err().contains("connected"));
    assert_eq!(said(&s, mark), here, "{:?}", s.notices_since(mark));

    // Clean WGS 84 lines need no datum grid and emit no ApproximatedTransformation notice on
    // either the inline or ahead paths.
    for name in ["clean_here", "clean_ahead"] {
        let mut ds = Dataset::new(name, GeometryType::Polyline, vec![]);
        for i in 0..300 {
            let x = -90.0 + f64::from(i) * 0.01;
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(x, 35.0), Coord::new(x + 0.005, 35.0)]])), vec![]);
        }
        rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    }
    let mark = s.notice_mark();
    assert!(s.run("analysis.route", &asked("clean_here")).unwrap_err().contains("connected"));
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "analysis.route", &asked("clean_ahead")).unwrap();
    let read = std::thread::Builder::new().spawn(move || read.run(&Control::new())).unwrap().join().unwrap().unwrap();
    assert!(rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap_err().contains("connected"));
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));
}

/// Points simulated in polygons held in NAD27, whose conversion to longitude/latitude needs a
/// missing datum grid, say so when they are made ahead on a thread of their own, as when they are
/// made here.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_simulation_made_ahead_says_a_missing_datum_grid() {
    use rustgis_analysis::control::Control;
    use rustgis_data::loss::LossCode::ApproximatedTransformation;
    use rustgis_data::{Dataset, Geometry, GeometryType};
    use rustgis_geom::Coord;
    let nad27 = rustgis_data::raster::Crs::from_epsg(4267).unwrap();
    let mut s = new_session(Project::default());
    for name in ["here", "ahead"] {
        let ring = [(-90.0, 35.0), (-89.0, 35.0), (-89.0, 36.0), (-90.0, 36.0), (-90.0, 35.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
        let mut ds = Dataset::new(name, GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        ds.hold_as(nad27, Some(nad27)).unwrap();
        rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    }
    let said = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.loss() == Some(ApproximatedTransformation)).count();
    let mark = s.notice_mark();
    s.run("analysis.simulate", &json!({"layer": "here", "count": 2})).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "analysis.simulate", &json!({"layer": "ahead", "count": 2})).unwrap();
    let read = std::thread::Builder::new().spawn(move || read.run(&Control::new())).unwrap().join().unwrap().unwrap();
    rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));
}

/// One cell's run lands though another cell changed meanwhile, as Shift+Enter moves on to the
/// next; not when the cell itself changed or another took its place (#1056).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_cell_worked_out_lands_after_another_cell_changed() {
    use rustgis_analysis::control::Control;
    let p = json!({"notebook": "Dots", "cell": 2});
    for (change, edit, lands) in [
        ("notebook.addCell", json!({"source": "map.zoomIn {}"}), true),
        ("notebook.editCell", json!({"cell": 1, "source": "# nothing"}), true),
        ("notebook.editCell", json!({"cell": 2, "source": "# nothing"}), false),
        ("notebook.moveCell", json!({"cell": 2, "to": 0}), false),
    ] {
        let mut s = world_with_items(world());
        let layers = s.map().layers.len();
        let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "notebook.run", &p).unwrap().run(&Control::stoppable()).unwrap();
        s.run(change, &edit).unwrap();
        let landed = rustgis_engine::cmd::reads::read_land(&mut s, read);
        assert_eq!(landed.is_ok(), lands, "{change} {edit}: {landed:?}");
        assert_eq!(s.map().layers.len() > layers, lands, "{change} {edit}");
    }
    // Another cell with its source isn't taken for it once it moved.
    let mut s = world_with_items(world());
    let source = s.project.notebooks.iter().find(|nb| nb.name == "Dots").unwrap().cells[2].source.clone();
    s.run("notebook.addCell", &json!({"notebook": "Dots", "source": source, "at": 2})).unwrap();
    let p = json!({"notebook": "Dots", "cell": 3});
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "notebook.run", &p).unwrap().run(&Control::stoppable()).unwrap();
    s.run("notebook.moveCell", &json!({"notebook": "Dots", "cell": 3, "to": 0})).unwrap();
    let landed = rustgis_engine::cmd::reads::read_land(&mut s, read);
    assert!(landed.is_err_and(|e| e.contains("changed since it was prepared")));
}

/// A generator with an optional input can create the first layer, both through the command
/// and the desktop Tools pane's background path (#3561).
#[test]
fn plugin_tools_run_on_an_empty_map() {
    use rustgis_engine::cmd::gp::{plugin_complete, plugin_start};
    use rustgis_plugins::tools::Control;
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("automation_and_log::plugin_tools_run_on_an_empty_map") {
        return;
    }
    let mut pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-empty-map", &[])).unwrap();
    pkg.manifest.tools[0].params[0].required = false;
    rustgis_plugins::load(pkg, "test").unwrap();
    let mut empty = new_session(Project::default());
    let error = empty.run("gp.run", &json!({"tool": "buffer", "params": {"distance": 50}})).unwrap_err();
    assert!(error.contains("required"), "{error}");
    let tool = "plugin:eng-empty-map/m";
    for background in [false, true] {
        let mut s = new_session(Project::default());
        let missing = json!({"input": "Missing"});
        let error = if background {
            plugin_start(&mut s, tool, &missing).err().unwrap()
        } else {
            s.run("gp.run", &json!({"tool": tool, "params": missing})).unwrap_err()
        };
        assert!(error.contains("Missing"), "{error}");
        assert!(s.map().layers.is_empty());
        if background {
            let run = plugin_start(&mut s, tool, &json!({})).unwrap();
            plugin_complete(&mut s, run.id, run.run(&Control::default())).unwrap();
            s.run("gp.finish", &json!({"id": run.id})).unwrap();
        } else {
            s.run("gp.run", &json!({"tool": tool, "params": {}})).unwrap();
        }
        assert_eq!(s.map().layer_by_name("Made").unwrap().dataset.features.len(), 1);
        // The first layer on the map is framed, as an added one is: its point at (1, 2).
        let c = s.map().center_lonlat();
        assert!((c.x - 1.0).abs() < 1e-6 && (c.y - 2.0).abs() < 1e-6, "background {background}: centred on {c:?}");
    }
    // On a map that holds something, the view stays where the user put it.
    let mut s = world();
    let before = s.map().center_lonlat();
    s.run("gp.run", &json!({"tool": tool, "params": {}})).unwrap();
    assert_eq!(s.map().center_lonlat(), before);
    rustgis_plugins::unload("eng-empty-map");
}

#[test]
fn tools_read_streamed_layers_whole() {
    let path = grid_fgb("tools", 50);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    // Only a corner is in view.
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 20.0, 20.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let windowed = s.map().layers[0].dataset.features.len();
    assert!(windowed < 2500, "{windowed}");
    let r = s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "tools", "distance": 1}})).unwrap();
    let out = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
    assert_eq!(out.dataset.features.len(), 2500);
    // A tool updating the layer from a selection (made in the window) would replace the whole
    // layer with that part: refused. Without a selection it updates the whole source.
    let id = s.map().layer_by_name("tools").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().selection = vec![0, 1];
    let e = s.run("gp.run", &json!({"tool": "calculateGeometry", "params": {"input": "tools"}})).unwrap_err();
    assert!(e.contains("Load All Features"), "{e}");
    assert!(s.map().layer(id).unwrap().is_streamed());
    s.map_mut().layer_mut(id).unwrap().selection.clear();
    s.run("gp.run", &json!({"tool": "calculateGeometry", "params": {"input": "tools"}})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 2500);
    let _ = std::fs::remove_file(path);
}

#[test]
fn lidar_grid_budget_reaches_public_commands_without_outputs() {
    use rustgis_data::error::ErrorCode;
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell, raster::Crs};

    let mut s = new_session(Project::default());
    let mut points = Dataset::new(
        "Cloud",
        GeometryType::Point,
        vec![Field::new("z", FieldType::Double), Field::new("classification", FieldType::Integer)],
    );
    points.held_in = Crs::Epsg(32618);
    points.crs = Some(points.held_in);
    for offset in [0., 6000.] {
        points.push(Some(Geometry::Point(Coord::new(500000. + offset, 4500000. + offset))), vec![Cell::Float(8.), Cell::Int(2)]);
    }
    s.map_mut().add_dataset(points);
    let before = s.project.saved_text(None).unwrap().0;
    let undo = s.undo_depth();
    for command in ["gp.run", "lidar.grid"] {
        let params = json!({"input":"Cloud", "cellSize":1, "radius":1});
        let params = if command == "gp.run" { json!({"tool":"lidarGrid", "params":params}) } else { params };
        let error = s.run(command, &params).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::MemoryBudgetExceeded), "{command}: {error}");
        assert!(error.contains("6,001 × 6,001 cells") && error.contains("Allowed cell count:"), "{error}");
        assert_eq!(s.undo_depth(), undo);
        assert_eq!(s.map().layers.len(), 1);
        assert_eq!(s.project.saved_text(None).unwrap().0, before);
    }
    // The suggested larger cells allow a tiny grid, with the same points and no reference raster.
    let result = s.run("gp.run", &json!({"tool":"lidarGrid", "params":{"input":"Cloud", "cellSize":6000, "radius":1}})).unwrap();
    assert_eq!(result["layers"].as_array().unwrap().len(), 2);
    assert_eq!(s.map().layers.len(), 3);
    assert_eq!(s.undo_depth(), undo + 1);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.map().layers.len(), 1);
}

#[test]
fn area_import_finishes_before_the_next_automation_step() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let mut rows = Dataset::new("points", GeometryType::Point, Vec::new());
    rows.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), Vec::new());
    let bytes = rustgis_data::source::fgb::write(&rows).unwrap();
    for script in [false, true] {
        let (base, _) = serve_ranges(bytes.clone());
        let mut s = new_session(Project::default());
        s.vector_area_off_frame = true;
        let import = json!({"url": format!("{base}/points.fgb"), "bbox": [0, 0, 2, 2], "name": "Area"});
        let rename = json!({"layer": "Area", "name": "Renamed"});
        if script {
            s.run("script.run", &json!({"script": format!("layer.addUrl {import}\nlayer.rename {rename}")})).unwrap();
        } else {
            s.run(
                "task.new",
                &json!({"name": "Import and rename", "steps": [
                    {"title": "Import", "command": "layer.addUrl", "params": import},
                    {"title": "Rename", "command": "layer.rename", "params": rename},
                ]}),
            )
            .unwrap();
            let cancel = rustgis_analysis::control::Control::new();
            cancel.cancel();
            {
                let _progress = rustgis_data::progress::install(Some(cancel));
                let error = s.run("task.run", &json!({"task": "Import and rename"})).unwrap_err();
                assert!(error.contains("cancelled"), "{error}");
                assert!(s.map().layer_by_name("Area").is_none());
            }
            s.run("task.run", &json!({"task": "Import and rename"})).unwrap();
        }
        assert_eq!(s.map().layer_by_name("Renamed").unwrap().dataset.features.len(), 1);
        assert!(s.take_url_requests().is_empty());
    }
}

#[test]
fn add_url_bbox_materializes_whole_features_from_both_range_readers() {
    use rustgis_data::{Coord, Dataset, Feature, Geometry, GeometryType};
    let mut roads = Dataset::new("Roads", GeometryType::Polyline, Vec::new());
    roads.features.push_row(Feature::new(1, Some(Geometry::Line(vec![vec![Coord::new(-2.0, 0.0), Coord::new(2.0, 0.0)]])), vec![]));
    roads.features.push_row(Feature::new(2, Some(Geometry::Line(vec![vec![Coord::new(10.0, 10.0), Coord::new(20.0, 20.0)]])), vec![]));
    for (ext, file) in
        [("fgb", rustgis_data::source::fgb::write(&roads).unwrap()), ("parquet", rustgis_data::source::parquet::write(&roads).unwrap())]
    {
        let (base, _) = serve_ranges(file);
        let url = format!("{base}/roads.{ext}");
        let mut s = new_session(Project::default());
        let p = json!({"url": url, "name": "Area", "bbox": [-1, -1, 1, 1]});
        let r = s.run("layer.addUrl", &p).unwrap();
        assert_eq!(r["features"], 1, "{ext}");
        let l = s.map().layer_by_name("Area").unwrap();
        assert!(!l.is_streamed());
        assert_eq!(l.dataset.features.row(0).unwrap().geometry(), roads.features.row(0).unwrap().geometry());
        assert!(s.notices.iter().any(|n| n.text.contains("1 feature read by range") && n.text.contains("only the requested area")));
        s.run(
            "layer.addDataText",
            &json!({
                "fileName": "Mask.geojson",
                "text": r#"{"type":"Polygon","coordinates":[[[-1,-1],[1,-1],[1,1],[-1,1],[-1,-1]]]}"#
            }),
        )
        .unwrap();
        s.run("gp.run", &json!({"tool": "clip", "params": {"input": "Area", "clip": "Mask", "output": "Clipped"}})).unwrap();
        assert_eq!(s.map().layer_by_name("Clipped").unwrap().dataset.features.len(), 1);
    }
}

#[test]
fn add_url_bbox_applies_a_definition_query_to_both_formats() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("kind", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![Value::Int(1)]);
    ds.push(Some(Geometry::Point(Coord::new(2.0, 2.0))), vec![Value::Int(2)]);
    for (ext, bytes) in
        [("fgb", rustgis_data::source::fgb::write(&ds).unwrap()), ("parquet", rustgis_data::source::parquet::write(&ds).unwrap())]
    {
        let (base, _) = serve_ranges(bytes);
        let mut s = new_session(Project::default());
        let p = json!({"url": format!("{base}/points.{ext}"), "name": "Area", "bbox": [0, 0, 3, 3], "where": "kind = 2"});
        let r = s.run("layer.addUrl", &p).unwrap();
        assert_eq!(r["features"], 1, "{ext}");
        let l = s.map().layer_by_name("Area").unwrap();
        assert_eq!(l.dataset.features.value(0, 0), &Value::Int(2));
    }
}

/// `raster.process` clips to the polygons the tools read: the selection or every one, as
/// `selectedOnly` says, less those the layer's definition query hides.
#[test]
fn a_raster_is_not_clipped_to_polygons_a_definition_query_hides() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let mut s = world();
    let add = |s: &mut Session, name: &str, boxes: &[(f64, f64)]| {
        let mut ds = Dataset::new(name, GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        for (n, &(x0, x1)) in boxes.iter().enumerate() {
            let ring = [(x0, 0.0), (x1, 0.0), (x1, 2.0), (x0, 2.0), (x0, 0.0)].map(|(x, y)| Coord::new(x, y));
            ds.push(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![V::Int(n as i64)]);
        }
        rustgis_engine::cmd::layer::add_dataset(s, ds);
    };
    // A raster of 22 × 2 cells of 1°, and three plots of 2 × 2 of them, 10° apart.
    add(&mut s, "ground", &[(0.0, 22.0)]);
    s.run("raster.rasterize", &json!({"layer": "ground", "cellSize": 1, "name": "dem"})).unwrap();
    add(&mut s, "plots", &[(0.0, 2.0), (10.0, 12.0), (20.0, 22.0)]);
    let id = s.map().layer_by_name("plots").unwrap().id;
    // The clip's width and cells with a value, its messages, and the notices.
    let mut clip = |query: &str, selection: &[usize], selected_only: Value| {
        let l = s.map_mut().layer_mut(id).unwrap();
        l.definition_query = Some(query.into());
        l.selection = selection.to_vec();
        let mark = s.notice_mark();
        let v =
            s.run("raster.process", &json!({"layer": "dem", "operation": "clip", "polygon": "plots", "selectedOnly": selected_only}))?;
        let r = out_raster(&s, &v);
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss(), n.translated(|key, _| key.into()))).collect();
        Ok::<_, String>(((r.width, r.bands[0].stats.count), v["messages"].clone(), said))
    };

    // The hidden plot is neither kept nor in the clip's extent, selected or not.
    for (selection, selected_only, kept) in
        [(&[][..], Value::Null, (12, 8)), (&[0, 2], Value::Null, (2, 4)), (&[0, 2], json!(true), (2, 4)), (&[2], json!(false), (12, 8))]
    {
        let (clipped, messages, said) = clip("n < 2", selection, selected_only.clone()).unwrap();
        assert_eq!(clipped, kept, "{selection:?} {selected_only}");
        assert!(messages.is_null() && said.is_empty(), "a query's own doing is no loss: {messages} {said:?}");
    }
    // With nothing left to clip to, the run is refused, in the tools' words.
    for (query, selection, selected_only) in [("n > 5", &[][..], Value::Null), ("n < 2", &[2], Value::Null), ("n < 2", &[2], json!(true))] {
        let e = clip(query, selection, selected_only).unwrap_err();
        assert!(e.contains("plots: its definition query hides every feature the tool would read"), "{query}: {e}");
    }
    // A query that can't be read isn't applied, as on the map, and that is said with its code.
    let (clipped, messages, said) = clip("no_such_field = 1", &[], Value::Null).unwrap();
    assert_eq!(clipped, (22, 12));
    assert!(
        matches!(&said[..], [(text, Some(LossCode::AssumedNoQuery), Some(key))]
            if messages == json!([text]) && text.contains("plots: ")
                && key == "{count} layer with an unreadable definition query; reading without that query: {layers}"),
        "{messages} {said:?}"
    );
}

#[test]
fn gp_zonal_stats_end_to_end_and_undo() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_geom::Coord;

    let mut s = world();

    let (w, h) = (10u32, 10u32);
    let mut data = Vec::with_capacity((w * h) as usize);
    for row in 0..h {
        for col in 0..w {
            data.push((col * 10 + row) as f32);
        }
    }
    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
    let raster = Raster::new("dem", w, h, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let raster_layer = rustgis_map::RasterLayer::from_path(raster, "dem.tif");
    s.map_mut().add_raster("dem", raster_layer);

    let mut poly_ds = Dataset::new("districts", GeometryType::Polygon, vec![Field::new("code", FieldType::Text)]);
    let sq = |x0: f64, y0: f64, x1: f64, y1: f64| {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x0, y0),
            Coord::new(x1, y0),
            Coord::new(x1, y1),
            Coord::new(x0, y1),
            Coord::new(x0, y0),
        ]]])
    };
    poly_ds.push(Some(sq(1.0, 7.0, 3.0, 9.0)), vec![Value::Text("D1".into())]);
    poly_ds.push(Some(sq(50.0, 50.0, 52.0, 52.0)), vec![Value::Text("D2".into())]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, poly_ds));

    let layers_before = s.map().layers.len();

    let res = s.run(
        "gp.zonalStats",
        &json!({
            "raster": "dem",
            "polygons": "districts",
            "output": "zonal_out",
        }),
    );
    assert!(res.is_ok(), "gp.zonalStats failed: {res:?}");
    assert_eq!(s.map().layers.len(), layers_before + 1);

    let out_layer = s.map().layer_by_name("zonal_out").expect("output layer should exist");
    assert_eq!(out_layer.dataset.features.len(), 2);

    let mean_idx = out_layer.dataset.field_index("dem_mean").expect("dem_mean field");
    let count_idx = out_layer.dataset.field_index("dem_count").expect("dem_count field");
    let min_idx = out_layer.dataset.field_index("dem_min").expect("dem_min field");
    let max_idx = out_layer.dataset.field_index("dem_max").expect("dem_max field");
    let sum_idx = out_layer.dataset.field_index("dem_sum").expect("dem_sum field");
    let stddev_idx = out_layer.dataset.field_index("dem_stddev").expect("dem_stddev field");

    assert_eq!(out_layer.dataset.value(0, 0), &Value::Text("D1".into()));
    assert_eq!(out_layer.dataset.value(0, count_idx), &Value::Int(4));
    assert_eq!(out_layer.dataset.value(0, mean_idx), &Value::Float(16.5));
    assert_eq!(out_layer.dataset.value(0, min_idx), &Value::Float(11.0));
    assert_eq!(out_layer.dataset.value(0, max_idx), &Value::Float(22.0));
    assert_eq!(out_layer.dataset.value(0, sum_idx), &Value::Float(66.0));
    let std = out_layer.dataset.value(0, stddev_idx).as_f64().unwrap();
    assert!((std - 25.25f64.sqrt()).abs() < 1e-10);

    assert_eq!(out_layer.dataset.value(1, 0), &Value::Text("D2".into()));
    assert_eq!(out_layer.dataset.value(1, count_idx), &Value::Int(0));
    assert_eq!(out_layer.dataset.value(1, mean_idx), &Value::Null);
    assert_eq!(out_layer.dataset.value(1, min_idx), &Value::Null);
    assert_eq!(out_layer.dataset.value(1, max_idx), &Value::Null);
    assert_eq!(out_layer.dataset.value(1, sum_idx), &Value::Null);
    assert_eq!(out_layer.dataset.value(1, stddev_idx), &Value::Null);

    assert!(s.run("edit.undo", &json!(null)).is_ok());
    assert_eq!(s.map().layers.len(), layers_before);
    assert!(s.map().layer_by_name("zonal_out").is_none());

    assert!(s.run("edit.redo", &json!(null)).is_ok());
    assert_eq!(s.map().layers.len(), layers_before + 1);
    assert!(s.map().layer_by_name("zonal_out").is_some());

    let run_res = s.run(
        "gp.run",
        &json!({
            "tool": "zonalStats",
            "params": {
                "raster": "dem",
                "polygons": "districts",
                "stats": ["mean", "count"],
                "output": "via_gp_run",
            }
        }),
    );
    assert!(run_res.is_ok(), "gp.run with zonalStats failed: {run_res:?}");
    let run_layer = s.map().layer_by_name("via_gp_run").expect("via_gp_run layer should exist");
    assert!(run_layer.dataset.field_index("dem_mean").is_some());
    assert!(run_layer.dataset.field_index("dem_count").is_some());
    assert!(run_layer.dataset.field_index("dem_min").is_none());

    // Loaded WebMercator data already uses longitude/latitude geometry.
    let mut merc_ds = Dataset::new("merc_districts", GeometryType::Polygon, vec![Field::new("code", FieldType::Text)]);
    merc_ds.crs = Some(Crs::WebMercator);
    merc_ds.push(Some(sq(1.0, 7.0, 3.0, 9.0)), vec![Value::Text("M1".into())]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, merc_ds));

    let merc_res = s.run(
        "gp.zonalStats",
        &json!({
            "raster": "dem",
            "polygons": "merc_districts",
            "output": "merc_out",
            "bands": [1.0],
        }),
    );
    assert!(merc_res.is_ok(), "gp.zonalStats with WebMercator failed: {merc_res:?}");
    let merc_layer = s.map().layer_by_name("merc_out").expect("merc_out should exist");
    assert_eq!(merc_layer.dataset.crs, Some(Crs::WebMercator));
    let m_count_idx = merc_layer.dataset.field_index("dem_count").unwrap();
    let m_mean_idx = merc_layer.dataset.field_index("dem_mean").unwrap();
    assert_eq!(merc_layer.dataset.value(0, m_count_idx), &Value::Int(4));
    assert_eq!(merc_layer.dataset.value(0, m_mean_idx), &Value::Float(16.5));

    let multiband = Raster::new(
        "multi",
        w,
        h,
        vec![vec![2.0; (w * h) as usize], vec![7.0; (w * h) as usize]],
        gt,
        Crs::LonLat,
        None,
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    s.map_mut().add_raster("multi", rustgis_map::RasterLayer::from_path(multiband, "multi.tif"));

    // "bands": "all"
    let all_res = s.run(
        "gp.zonalStats",
        &json!({
            "raster": "multi",
            "polygons": "districts",
            "output": "all_bands_out",
            "bands": "all",
        }),
    );
    assert!(all_res.is_ok(), "gp.zonalStats with bands: all failed: {all_res:?}");

    assert!(s.run("gp.zonalStats", &json!({})).is_err());
    assert!(s.run("gp.zonalStats", &json!({"raster": "nonexistent", "polygons": "districts"})).is_err());
    let all_layer = s.map().layer_by_name("all_bands_out").unwrap();
    for (field, expected) in [("multi_b1_mean", 2.0), ("multi_b2_mean", 7.0)] {
        let idx = all_layer.dataset.field_index(field).expect("all bands must be expanded");
        assert_eq!(all_layer.dataset.value(0, idx), &Value::Float(expected));
    }
    let error = s.run("gp.zonalStats", &json!({"raster": "dem", "polygons": "Cities"})).unwrap_err();
    assert!(error.contains("needs polygon geometries"), "{error}");
    for (band, fragment) in [
        (json!(999), "raster has bands"),
        (json!(0), "positive"),
        (json!(-1), "positive"),
        (json!(1.5), "integers"),
        (json!(4294967297u64), "raster has bands"),
    ] {
        let error = s.run("gp.zonalStats", &json!({"raster": "dem", "polygons": "districts", "bands": [band]})).unwrap_err();
        assert!(error.contains(fragment), "{error}");
    }
}

#[test]
fn simplify_large_tolerances_keep_a_small_polygon_and_one_step_undo() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_geom::Coord;
    let mut s = world();
    let ring = (0..=40)
        .map(|i| {
            let angle = (i % 40) as f64 * std::f64::consts::TAU / 40.0;
            Coord::new(10.5 + 0.05 * angle.cos(), 46.5 + 0.05 * angle.sin())
        })
        .collect();
    let mut zones = Dataset::new("zones", GeometryType::Polygon, vec![Field::new("code", FieldType::Text)]);
    zones.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text("Z1".into())]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, zones.clone()));
    let mut previous = zones.features[0].geometry.as_ref().unwrap().coord_count();
    for tolerance in [0.1, 0.5, 1.0, 2.0, 5.0, 25.0, 100.0] {
        let depth = s.undo_depth();
        s.run("gp.run", &json!({"tool":"simplify", "params":{"input":"zones", "tolerance":tolerance, "output":"simple"}})).unwrap();
        let out = &s.map().layer_by_name("simple").unwrap().dataset;
        assert_eq!(out.features.len(), 1);
        assert_eq!(out.features[0].attrs, zones.features[0].attrs);
        let count = out.features[0].geometry.as_ref().unwrap().coord_count();
        assert!((4..=previous).contains(&count), "{tolerance} km: {count} > {previous}");
        previous = count;
        assert_eq!(s.map().layer_by_name("zones").unwrap().dataset, zones);
        assert_eq!(s.undo_depth(), depth + 1);
        assert!(s.run("edit.undo", &json!(null)).is_ok());
        assert!(s.map().layer_by_name("simple").is_none());
        assert!(s.run("edit.redo", &json!(null)).is_ok());
        assert_eq!(s.map().layer_by_name("simple").unwrap().dataset.features[0].geometry.as_ref().unwrap().coord_count(), count);
        assert!(s.run("edit.undo", &json!(null)).is_ok());
    }
    assert_eq!(previous, 4);
}

#[test]
fn calculate_geometry_updates_ellipsoidal_lengths_in_one_undo_step() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_geom::Coord;
    let mut s = world();
    let mut routes = Dataset::new("routes", GeometryType::Polyline, vec![Field::new("code", FieldType::Text)]);
    routes.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0)]])), vec![Value::Text("R1".into())]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, routes.clone()));
    let depth = s.undo_depth();
    s.run("gp.run", &json!({"tool":"calculateGeometry", "params":{"input":"routes"}})).unwrap();
    let out = &s.map().layer_by_name("routes").unwrap().dataset;
    let length = out.field_index("length_km").unwrap();
    assert!((out.value(0, length).as_f64().unwrap() - 111.31949079327356).abs() < 1e-6);
    assert_eq!(out.features[0].geometry, routes.features[0].geometry);
    assert_eq!(out.value(0, 0), &Value::Text("R1".into()));
    assert_eq!(s.undo_depth(), depth + 1);
    assert!(s.run("edit.undo", &json!(null)).is_ok());
    assert_eq!(s.map().layer_by_name("routes").unwrap().dataset, routes);
    assert!(s.run("edit.redo", &json!(null)).is_ok());
    let out = &s.map().layer_by_name("routes").unwrap().dataset;
    assert!((out.value(0, length).as_f64().unwrap() - 111.31949079327356).abs() < 1e-6);
}

/// The session log (#797): a command run by itself that changes the project, or reaches a file
/// or a service, is logged once (a script's lines inside it), with its outcome; reading isn't.
/// Undo keeps the entries and is logged with the step it took back (not when there is none).
/// Secrets are taken out and large values clipped; the log is capped and kept for the session
/// only, across the projects opened in it; it can be read by filter, written out, cleared and
/// turned off, none of which changes the project.
#[test]
fn the_session_log_records_each_command_run_in_the_session() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("automation_and_log::the_session_log_records_each_command_run_in_the_session") {
        return;
    }
    use rustgis_engine::project_log::{LOG_LIMIT, LOG_PARAMS_BYTES, LOG_PLUGIN_LIMIT, LogEntry};
    let mut s = world();
    // The sample project's making is its first entry: counted from after it.
    assert_eq!(s.log.clear(), 1);
    let commands = |s: &Session| s.log.entries().map(|e| e.command.clone()).collect::<Vec<_>>();
    let last = |s: &Session| s.log.entries().last().cloned().unwrap();
    s.run("project.rename", &json!({"name": "Atlas"})).unwrap();
    s.run("info.project", &Value::Null).unwrap();
    s.run("map.zoomIn", &Value::Null).unwrap();
    s.run("script.run", &json!({"script": "project.rename {\"name\": \"A\"}\nproject.rename {\"name\": \"B\"}"})).unwrap();
    assert_eq!(commands(&s), ["project.rename", "script.run"], "reading and moving the view aren't logged, nor a script's lines");
    let first = s.log.entries().next().cloned().unwrap();
    assert!(first.ok && first.error.is_none() && first.at > 1_700_000_000_000, "{first:?}");
    assert_eq!(first.params, json!({"name": "Atlas"}));
    // Undone: the entries stay, and the undo says what it took back.
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(s.project.name, "Atlas");
    assert_eq!(commands(&s), ["project.rename", "script.run", "edit.undo"]);
    assert_eq!(s.log.entries().nth(2).unwrap().params, json!({"step": "Run Script"}));
    // A failure is logged with its error; a service's address without its token.
    assert!(s.run("project.rename", &json!({"name": " "})).is_err());
    let failed = last(&s);
    assert!(!failed.ok && failed.error.as_deref().is_some_and(|e| e.contains("name")), "{failed:?}");
    let _ = s.run("service.layers", &json!({"url": "https://x.org/wms?token=S3CRET&layers=a", "text": "not a capabilities document"}));
    let service = last(&s);
    assert_eq!(service.command, "service.layers");
    assert!(!service.params.to_string().contains("S3CRET"), "{service:?}");
    // A document given as text is kept as its size only: it may hold secrets no redaction finds.
    let qgs = format!("<qgis version=\"3.42.0\"><title>{}</title></qgis>", "rustgis-s3:TOKEN:s3://b/k ".repeat(20));
    let _ = s.run("project.importQgis", &json!({"text": qgs}));
    let doc = last(&s);
    assert_eq!(doc.params["text"], json!(format!("(a document of {} characters)", qgs.chars().count())), "{doc:?}");
    // A step joined to the newest entry (a held key's nudges) is a change too, so a view of the
    // log reads it again.
    let nudge = |millis| LogEntry {
        at: 1,
        command: "layout.nudge".into(),
        params: json!({"dx": 1}),
        ok: true,
        error: None,
        millis,
        ..Default::default()
    };
    s.log.push(nudge(2));
    let before = s.log.changes();
    s.log.join_last(nudge(3));
    assert!(s.log.changes() != before && last(&s).millis == 5, "{:?}", last(&s));
    // So is one after a byte-order mark (a QGIS project read from a file that has one).
    let marked = format!("\u{feff}{qgs}");
    let _ = s.run("project.importQgis", &json!({"text": marked}));
    let doc = last(&s);
    assert!(doc.params["text"].as_str().is_some_and(|t| t.starts_with("(a document of")), "{doc:?}");
    // A secret in the JSON a text holds (a script's command line) is taken out too.
    let line = r#"s3.connect {"accessKeyId": "AKIA", "secretAccessKey": "S3CRETKEY", "region": "x"}"#;
    let _ = s.run("script.run", &json!({"script": line}));
    let script = last(&s);
    assert!(!script.params.to_string().contains("S3CRETKEY") && script.params.to_string().contains("s3.connect"), "{script:?}");
    // Nor where the clip cuts the object short: what follows its `{` goes.
    // The secret comes first and a long field after it, past the cut.
    let long = format!(r#"s3.connect {{"secretAccessKey": "S3CRETKEY", "notes": "{}"}}"#, "x".repeat(5000));
    let _ = s.run("script.run", &json!({"script": long}));
    let cut = last(&s);
    assert!(!cut.params.to_string().contains("S3CRET"), "{}", cut.params);
    // Nor in an object that doesn't parse (a trailing comma), while text such as `{name}` stays.
    let broken = r#"s3.connect {"secretAccessKey": "S3CRETKEY", "region": "x",} # see {name}"#;
    let _ = s.run("script.run", &json!({"script": broken}));
    let kept = last(&s).params.to_string();
    assert!(!kept.contains("S3CRET") && kept.contains("s3.connect"), "{kept}");
    let _ = s.run("script.run", &json!({"script": "# keep {name} as it is"}));
    assert!(last(&s).params.to_string().contains("{name}"));
    // A long list is "…" once its texts are cut to fit, its count with it.
    let long: Vec<String> = (0..5_000).map(|i| format!("{i}{}", "y".repeat(100))).collect();
    let _ = s.run("project.rename", &json!({"name": "Long", "tags": long}));
    let tags = last(&s).params.to_string();
    assert_eq!(last(&s).params, json!({"name": "Long", "tags": "…"}), "{tags}");
    // Large values clipped. The long text is a key the command doesn't know, because a long name is
    // now refused before it is logged.
    s.run("project.rename", &json!({"name": "Big", "text": "x".repeat(20_000), "note": vec![1; 5_000]})).ok();
    let big = last(&s);
    assert!(serde_json::to_vec(&big.params).unwrap().len() <= LOG_PARAMS_BYTES, "{}", big.params.to_string().len());
    // The project carries none of it: a saved project, or its recovery copy, holds no log.
    assert!(!s.project.saved_text(None).unwrap().0.contains("\"log\""));
    assert!(!s.project.clone().recovery_text().unwrap().contains("\"log\""));
    // Read by filter, newest last.
    let r = s.run("project.log", &json!({"command": "project.rename", "failed": true})).unwrap();
    assert_eq!((r["count"].as_u64(), r["entries"][0]["command"].as_str()), (Some(1), Some("project.rename")));
    assert_eq!(s.run("project.log", &json!({"limit": 2})).unwrap()["entries"].as_array().map(Vec::len), Some(2));
    assert!(s.run("project.log", &json!({"limit": 0})).is_err());
    assert!(s.run("project.log", &json!({"limit": 0.5})).unwrap_err().contains("whole number"));
    // Steps merged into one undo step (a held arrow key) are one entry, with the last parameters.
    let n = s.log.len();
    for name in ["Nudged 1", "Nudged 2", "Nudged 3"] {
        s.merge_undo("nudge");
        s.run("project.rename", &json!({"name": name})).unwrap();
    }
    assert_eq!(s.log.len(), n + 1);
    assert_eq!(last(&s).params["name"], json!("Nudged 3"));
    // Times as decimals too; a negative time, or a filter that isn't true or false, is refused.
    assert_eq!(s.run("project.log", &json!({"since": 1.7e12, "limit": 1})).unwrap()["entries"].as_array().map(Vec::len), Some(1));
    assert!(s.run("project.log", &json!({"since": -1})).is_err());
    assert!(s.run("project.log", &json!({"failed": "true"})).is_err());
    assert!(s.run("project.log", &json!({"command": 7})).is_err());
    // An error that starts as a spreadsheet formula is written as text in the CSV.
    let formula = LogEntry {
        at: 2,
        command: "x".into(),
        params: Value::Null,
        ok: false,
        error: Some("=HYPERLINK(1)".into()),
        millis: 0,
        ..Default::default()
    };
    s.log.push(formula);
    // A session plugin's request between its commands keeps its attribution in both.
    s.log.push(LogEntry {
        at: 3,
        command: "host.addLayer".into(),
        params: Value::Null,
        ok: true,
        error: None,
        millis: 0,
        plugin: Some("globe".into()),
        ..Default::default()
    });
    // Written out as CSV and JSON Lines.
    let dir = std::env::temp_dir().join(format!("rustgis-session-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv = dir.join("log.csv");
    s.run("project.exportLog", &json!({"path": csv.to_string_lossy()})).unwrap();
    let csv_text = std::fs::read_to_string(&csv).unwrap();
    assert!(
        csv_text.starts_with("time_utc,at,command,ok,millis,error,params,plugin,project,rustgis_version,inputs,inputs_omitted\n")
            && csv_text.contains("\"edit.undo\""),
        "{csv_text}"
    );
    assert!(csv_text.contains("\"'=HYPERLINK(1)\"") && !csv_text.contains(",\"=HYPERLINK"), "{csv_text}");
    // The plugin precedes the project, version, inputs and omitted count (empty or zero here).
    let plugin_cell = |l: &str| l.rsplit(',').nth(4).map(str::to_string);
    assert!(csv_text.lines().any(|l| l.contains("\"host.addLayer\"") && plugin_cell(l).as_deref() == Some("\"globe\"")), "{csv_text}");
    assert!(
        csv_text.lines().any(|l| l.contains("\"edit.undo\"") && plugin_cell(l).as_deref() == Some("\"\"")),
        "the user's own carry none: {csv_text}"
    );
    let jsonl = dir.join("log.jsonl");
    s.run("project.exportLog", &json!({"path": jsonl.to_string_lossy()})).unwrap();
    let lines: Vec<LogEntry> = std::fs::read_to_string(&jsonl).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len() + 1, s.log.len(), "every entry but the export's own");
    assert!(lines.iter().any(|e| e.plugin.as_deref() == Some("globe")));
    let _ = std::fs::remove_dir_all(&dir);
    // Cleared, it says so; off, nothing goes in; on again, it does. Neither changes the project,
    // which holds no log, nor takes an undo step.
    for id in ["project.clearLog", "project.logCommands"] {
        assert!(!s.registry.get(id).unwrap().mutates, "{id}");
    }
    let steps = s.undo_depth();
    s.mark_saved();
    assert!(s.run("project.clearLog", &Value::Null).unwrap()["cleared"].as_u64().unwrap() > 5);
    assert_eq!(commands(&s), ["project.clearLog"]);
    assert!(!s.dirty() && s.undo_depth() == steps, "the project doesn't change");
    s.run("project.logCommands", &json!({"on": false})).unwrap();
    s.run("project.rename", &json!({"name": "Quiet"})).unwrap();
    assert_eq!(commands(&s), ["project.clearLog", "project.logCommands"], "turned off, and said so");
    s.run("project.logCommands", &json!({"on": true})).unwrap();
    assert_eq!(commands(&s), ["project.clearLog", "project.logCommands", "project.logCommands"]);
    // A .json path is refused: JSON Lines isn't one JSON document. A format given doesn't let
    // the log go over another kind of file, nor disagree with the path's extension.
    assert!(s.run("project.exportLog", &json!({"path": "log.json"})).is_err());
    for (path, format) in [("log.json", "jsonl"), ("map.rgis", "csv"), ("log.csv", "jsonl"), ("log", "xml")] {
        let e = s.run("project.exportLog", &json!({"path": path, "format": format})).unwrap_err();
        assert!(e.contains("not a .") || e.contains("doesn't match") || e.contains("format is"), "{path}: {e}");
    }
    assert!(s.run("project.exportLog", &json!({"path": "log"})).unwrap_err().contains("give a .csv"));
    // The log lasts for the session: making a project adds to it and keeps what was there.
    let mut made = world();
    let before = made.log.len();
    made.run("project.new", &json!({"name": "Fresh"})).unwrap();
    assert_eq!(made.log.len(), before + 1);
    assert_eq!(made.log.entries().last().unwrap().command, "project.new");
    // Cleared while off, it still says so.
    s.run("project.logCommands", &json!({"on": false})).unwrap();
    s.run("project.clearLog", &Value::Null).unwrap();
    assert_eq!(commands(&s), ["project.clearLog"]);
    s.run("project.logCommands", &json!({"on": true})).unwrap();
    // Capped: the oldest go first.
    for i in 0..LOG_LIMIT + 5 {
        s.log.push(LogEntry {
            at: i as u64,
            command: "x".into(),
            params: Value::Null,
            ok: true,
            error: None,
            millis: 0,
            ..Default::default()
        });
    }
    assert_eq!(s.log.len(), LOG_LIMIT);
    assert_eq!(s.log.entries().next().unwrap().at, 5);
    // A session plugin's requests between its commands count with the plugins': past their limit
    // they make room among themselves, not by pushing out the user's entries.
    let user = s.log.entries().next().unwrap().at;
    for i in 0..LOG_PLUGIN_LIMIT + 5 {
        let e = LogEntry {
            at: 1_000_000 + i as u64,
            command: "host.addLayer".into(),
            params: Value::Null,
            ok: true,
            error: None,
            millis: 0,
            plugin: Some("globe".into()),
            ..Default::default()
        };
        s.log.push(e);
    }
    assert_eq!(s.log.entries().filter(|e| e.plugin.is_some()).count(), LOG_PLUGIN_LIMIT);
    assert_eq!(s.log.entries().next().unwrap().at, user + LOG_PLUGIN_LIMIT as u64);
    // What was dropped is counted, and an export says so; a clear starts the count again.
    assert!(s.log.dropped() >= 5, "{}", s.log.dropped());
    let out = std::env::temp_dir().join(format!("rustgis-log-dropped-{}.csv", std::process::id()));
    let mark = s.notice_mark();
    s.run("project.exportLog", &json!({"path": out.display().to_string()})).unwrap();
    assert!(
        s.notices_since(mark)
            .iter()
            .any(|n| n.text.contains("; not in it: ") && n.text.contains("oldest entries were dropped past the log's limit of 10000")),
        "{:?}",
        s.notices_since(mark)
    );
    let _ = std::fs::remove_file(&out);
    s.log.clear();
    assert_eq!(s.log.dropped(), 0);
    // A clean export says nothing of it.
    let mark = s.notice_mark();
    s.run("project.exportLog", &json!({"path": out.display().to_string()})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("were dropped past")), "{:?}", s.notices_since(mark));
    let _ = std::fs::remove_file(&out);
    // Undo or redo with nothing to take back changes nothing, and isn't logged.
    s.clear_history();
    let n = s.log.len();
    assert!(s.run("edit.undo", &json!(null)).is_err() && s.run("edit.redo", &json!(null)).is_err());
    assert_eq!(s.log.len(), n, "nothing to undo or redo: not logged");
}

/// A script or model the desktop app runs off the frame, as a plugin's command, leaves a window to
/// the app: answered pending, and queued, not refused (#1330).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_run_by_the_app_leaves_a_window_to_it() {
    let mut s = world();
    let p = json!({"url": "https://x.org/scene.tif", "bbox": [10.25, 45.5, 10.5, 45.75]});
    let answer = s.run_leaving_downloads("layer.addUrl", &p).unwrap();
    assert_eq!(answer["pending"], true, "{answer}");
    let asked = s.take_url_requests();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].params()["bbox"], p["bbox"]);
}

/// A table without a key numbers its features as it reads them, so another definition query gives
/// the same ids to other features. A background selection of such a layer renumbered while the tool
/// ran, or after it, before it is finished, selects nothing and says why, whether the run read the
/// window or the whole layer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_background_selection_of_a_layer_renumbered_meanwhile_selects_nothing() {
    use rustgis_analysis::control::Control;
    use rustgis_data::source::{Applied, Batch, FeatureSource, Narrowed, Request, SourceInfo};
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_engine::cmd::gp::{tool_complete, tool_start};
    fn weeks(keep: impl Fn(i64) -> bool) -> Box<dyn FeatureSource> {
        let mut ds = Dataset::new("weeks", GeometryType::Point, vec![Field::new("week", FieldType::Integer)]);
        for i in (0..400).filter(|i| keep(i % 4)) {
            ds.push(Some(Geometry::Point(Coord::new(i as f64 * 0.01, 0.0))), vec![V::Int(i % 4)]);
        }
        rustgis_data::source::open_bytes("weeks.fgb", rustgis_data::io::write_bytes(&ds, "fgb").unwrap().0, None).unwrap()
    }
    /// A table without a key that applies `week = n` as it reads, numbering what it keeps anew.
    struct Numbered(Box<dyn FeatureSource>);
    impl FeatureSource for Numbered {
        fn info(&self) -> &SourceInfo {
            self.0.info()
        }
        fn read(&self, req: &Request) -> rustgis_data::Result<Batch> {
            self.0.read(req)
        }
        fn narrowed(&self, query: &rustgis_data::query::Expr, _: &[Field]) -> Option<Narrowed> {
            let rustgis_data::query::Expr::Cmp { lit: V::Int(week), .. } = *query else { return None };
            Some(Narrowed { source: weeks(move |w| w == week), applied: Applied::Exactly })
        }
        fn numbers_rows(&self) -> bool {
            true
        }
    }
    let mut s = new_session(Project::default());
    let id = s
        .map_mut()
        .add_streamed("weeks", rustgis_map::source::SourceLayer::from_path("weeks.fgb", None, Box::new(Numbered(weeks(|_| true)))));
    let mut area = Dataset::new("Area", GeometryType::Polygon, Vec::new());
    let ring = vec![Coord::new(-0.5, -0.5), Coord::new(4.5, -0.5), Coord::new(4.5, 0.5), Coord::new(-0.5, 0.5), Coord::new(-0.5, -0.5)];
    area.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
    rustgis_engine::cmd::layer::add_dataset(&mut s, area);
    let render_at = |s: &mut Session, e: rustgis_geom::Extent| {
        let v = view_of(s, e);
        rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    };
    let render = |s: &mut Session| render_at(s, rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 1.0));
    let params = json!({"input": "weeks", "select": "Area", "relationship": "Intersects", "mode": "new"});
    // Renumbered while it ran, then the window moved after it ended, before it is finished: the
    // ids it read still aren't the features with those ids under the new numbering.
    for (selected, after) in [(true, false), (false, false), (true, true)] {
        let query = if after { "week = 1" } else { "week = 2" };
        let l = s.map_mut().layer_mut(id).unwrap();
        l.definition_query = after.then(|| "week = 3".to_string());
        render(&mut s);
        // A selection keeps the run in the window; without one it reads the whole layer.
        s.map_mut().layer_mut(id).unwrap().selection = if selected { vec![0] } else { Vec::new() };
        let run = tool_start(&mut s, "selectByLocation", &params).unwrap();
        let (run_id, done) = (run.id, run.run(&Control::new()));
        let renumber = |s: &mut Session| {
            s.map_mut().layer_mut(id).unwrap().definition_query = Some(query.to_string());
            render(s);
        };
        if !after {
            renumber(&mut s);
        }
        tool_complete(&mut s, run_id, done).unwrap();
        if after {
            renumber(&mut s);
        } else {
            render_at(&mut s, rustgis_geom::Extent::new(1.0, -1.0, 3.0, 1.0));
        }
        let finished = s.run("gp.finish", &json!({"id": run_id}));
        let when = if after { "removed or replaced after" } else { "removed or replaced while" };
        assert!(finished.as_ref().is_err_and(|e| e.contains(when)), "{selected} {after}: {finished:?}");
        assert!(s.map().layer(id).unwrap().selection.is_empty(), "{selected} {after}");
    }
}

/// A background selection on a streamed layer renamed while it ran selects the features it chose
/// where they are in the layer's window; a run whose map moved (one before it was deleted) still
/// lands on it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn background_runs_follow_renamed_streamed_layers_and_moved_maps() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::gp::{tool_complete, tool_start};
    let path = grid_fgb("bgrenamed", 50);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    // Only a corner is in view: the window holds part of the source, in its own order.
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 20.0, 20.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert!(s.map().layers[0].dataset.features.len() < 2500, "only part of the source is in the window");
    let run = tool_start(&mut s, "selectByAttributes", &json!({"input": "bgrenamed", "where": "x > 0 AND x < 20"})).unwrap();
    s.run("layer.rename", &json!({"layer": "bgrenamed", "name": "Renamed"})).unwrap();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    let l = s.map().layer_by_name("Renamed").unwrap();
    let x = |f: &rustgis_data::Feature| f.attrs.get(1).and_then(|v| v.as_f64()).unwrap_or(f64::NAN);
    let mut selected: Vec<u64> = l.selection.iter().map(|&r| l.dataset.features[r].id).collect();
    let mut expected: Vec<u64> = l.dataset.features.iter().filter(|f| x(f) > 0.0 && x(f) < 20.0).map(|f| f.id).collect();
    selected.sort_unstable();
    expected.sort_unstable();
    assert!(!expected.is_empty() && selected == expected, "{selected:?} vs {expected:?}");
    // What it selected outside the window isn't selected, and that is said.
    let said = &s.project.gp_history.last().unwrap().messages;
    assert!(said.iter().any(|m| m.contains("outside the part of it read for the view")), "{said:?}");
    let _ = std::fs::remove_file(path);
    // A map deleted before the run's own map moves it up: the result still lands there.
    let mut s = world();
    s.project.maps.insert(0, rustgis_map::Map::new("Before"));
    s.project.active_map = 1;
    let layers = s.map().layers.len();
    let run = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    s.run("map.remove", &json!({"name": "Before"})).unwrap();
    assert_eq!(s.project.active_map, 0);
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    assert_eq!(s.map().layers.len(), layers + 1);
    // Its map deleted and another given its name, holding a layer of the same id from another
    // source: that isn't the layer it read, and its selection doesn't land there.
    let path = grid_fgb("bgother", 5);
    let mut s = world();
    s.run("map.new", &json!({"name": "Ran"})).unwrap();
    s.project.active_map = s.project.maps.iter().position(|m| m.name == "Ran").unwrap();
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "Points"})).unwrap();
    let read_id = s.map().layer_by_name("Points").unwrap().id;
    let run = tool_start(&mut s, "selectByAttributes", &json!({"input": "Points", "where": "i >= 0"})).unwrap();
    s.run("map.remove", &json!({"name": "Ran"})).unwrap();
    s.run("map.new", &json!({"name": "Ran"})).unwrap();
    s.project.active_map = s.project.maps.iter().position(|m| m.name == "Ran").unwrap();
    let other = grid_fgb("bgother2", 5);
    s.run("layer.addData", &json!({"path": other.display().to_string(), "stream": true, "name": "Points"})).unwrap();
    assert_eq!(s.map().layer_by_name("Points").unwrap().id, read_id, "the same id, on a map of the same name");
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    let e = s.run("gp.finish", &json!({"id": id})).unwrap_err();
    assert!(e.contains("was deleted or is no longer the active one"), "{e}");
    assert!(s.map().layer_by_name("Points").unwrap().selection.is_empty());
    let _ = (std::fs::remove_file(path), std::fs::remove_file(other));
}

/// A background run's result lands on its map renamed while it ran; its selection of a streamed
/// layer whose window was read again meanwhile selects the same features, saying how many left
/// it; and its update of a streamed layer loaded whole and edited meanwhile is refused.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn background_runs_follow_a_renamed_map_a_moved_window_and_a_loaded_layer() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::gp::{tool_complete, tool_start};
    let mut s = world();
    let layers = s.map().layers.len();
    let run = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    s.run("map.rename", &json!({"name": "Renamed while it ran"})).unwrap();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    assert_eq!(s.map().layers.len(), layers + 1);
    // Renamed and the rename undone: the same map.
    let layers = s.map().layers.len();
    let run = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    s.run("map.rename", &json!({"name": "Renamed again"})).unwrap();
    s.run("edit.undo", &json!(null)).unwrap();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    assert_eq!(s.map().layers.len(), layers + 1);
    // Deleted, and another map made with its name: the new layer doesn't land there.
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    let ran = s.project.maps[0].name.clone();
    s.project.active_map = 0;
    let run = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
    s.run("map.remove", &json!({"name": ran})).unwrap();
    s.run("map.new", &json!({"name": ran})).unwrap();
    s.project.active_map = s.project.maps.iter().position(|m| m.name == ran).unwrap();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    let e = s.run("gp.finish", &json!({"id": id})).unwrap_err();
    assert!(e.contains("was deleted or is no longer the active one"), "{e}");
    assert!(s.map().layers.is_empty());
    // A selection in the window (so the tool reads the window), then the view moves.
    let path = grid_fgb("bgwindow", 50);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 20.0, 20.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let ids = |s: &Session| -> Vec<u64> { s.map().layers[0].dataset.features.iter().map(|f| f.id).collect() };
    let x = |f: &rustgis_data::Feature| f.attrs.get(1).and_then(|v| v.as_f64()).unwrap_or(f64::NAN);
    let picked: std::collections::HashSet<u64> =
        s.map().layers[0].dataset.features.iter().filter(|f| x(f) > 0.0 && x(f) < 20.0).map(|f| f.id).collect();
    let before = ids(&s);
    let n = before.len();
    s.map_mut().layers[0].selection = (0..n).collect();
    let run = tool_start(&mut s, "selectByAttributes", &json!({"input": "bgwindow", "where": "x > 0 AND x < 20"})).unwrap();
    // The view moved: the window, read again, holds part of what it did, in another order.
    let l = &mut s.map_mut().layers[0];
    l.dataset.features = l.dataset.features.iter().rev().filter(|f| f.id % 3 != 0).cloned().collect();
    l.selection.clear();
    let after = ids(&s);
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    let l = &s.map().layers[0];
    let mut selected: Vec<u64> = l.selection.iter().map(|&r| l.dataset.features[r].id).collect();
    let mut expected: Vec<u64> = after.iter().copied().filter(|i| picked.contains(i)).collect();
    selected.sort_unstable();
    expected.sort_unstable();
    assert!(!expected.is_empty() && expected.len() < picked.len(), "{} of {}", expected.len(), picked.len());
    assert_eq!(selected, expected);
    let said = &s.project.gp_history.last().unwrap().messages;
    assert!(said.iter().any(|m| m.contains("no longer there")), "{said:?}");
    // Streamed and read whole, then loaded whole while the tool ran, and one of the features it
    // selects deleted: its selection, rows of the whole source, lands on the others, and says so.
    s.map_mut().layers[0].selection.clear();
    let mut t = new_session(Project::default());
    t.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let v = view_of(&mut t, rustgis_geom::Extent::new(0.0, 0.0, 20.0, 20.0));
    rustgis_engine::render::render_png(t.map_mut(), &v).unwrap();
    let run = tool_start(&mut t, "selectByAttributes", &json!({"input": "bgwindow", "where": "i < 100"})).unwrap();
    t.run("layer.loadAll", &json!({"layer": t.map().layers[0].id})).unwrap();
    // One of the features it selects is deleted meanwhile.
    let i = |f: &rustgis_data::Feature| f.attrs.first().and_then(|v| v.as_f64()).unwrap_or(f64::NAN);
    let first = t.map().layers[0].dataset.features.iter().position(|f| i(f) == 0.0).unwrap();
    t.map_mut().layers[0].selection = vec![first];
    t.run("edit.enable", &json!({"on": true})).unwrap();
    t.run("edit.delete", &Value::Null).unwrap();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut t, id, done).unwrap();
    t.run("gp.finish", &json!({"id": id})).unwrap();
    let l = &t.map().layers[0];
    assert!(!l.is_streamed());
    assert_eq!(l.selection.len(), 99);
    assert!(l.selection.iter().all(|&r| i(&l.dataset.features[r]) < 100.0 && i(&l.dataset.features[r]) != 0.0));
    let said = &t.project.gp_history.last().unwrap().messages;
    assert!(said.iter().any(|m| m.contains("1 of the features selected in bgwindow were deleted while it ran")), "{said:?}");
    // Streamed and read whole, then loaded whole and edited while the tool ran: its update
    // would discard the edit.
    let run = tool_start(&mut s, "calculateGeometry", &json!({"input": "bgwindow"})).unwrap();
    s.run("layer.loadAll", &json!({"layer": s.map().layers[0].id})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.run("edit.setValue", &json!({"layer": "bgwindow", "row": 0, "field": "i", "value": -1})).unwrap();
    let (id, done) = (run.id, run.run(&Control::new()));
    tool_complete(&mut s, id, done).unwrap();
    let e = s.run("gp.finish", &json!({"id": id})).unwrap_err();
    assert!(e.contains("loaded whole or replaced while"), "{e}");
    assert!(s.map().layers[0].dataset.features.iter().any(|f| f.attrs.first().and_then(|v| v.as_f64()) == Some(-1.0)));
    let _ = std::fs::remove_file(path);
}

/// Viewshed and Interpolate made on another thread, as the Analysis pane runs them (#1291 step 3):
/// the raster handed over (`ran`) is the one the command makes here, a cancelled run is an error
/// saying so, and a run whose project was closed meanwhile adds nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn analysis_workflows_run_on_another_thread() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::workflows::{raster_land, raster_start};
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let with_ran = |p: &Value, id: u64| {
        let mut q = p.clone();
        q["ran"] = json!(id);
        q
    };
    let pixels = |s: &Session, v: &Value| -> Vec<u32> {
        let l = s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap();
        l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data.iter().map(|x| x.to_bits()).collect()
    };
    for (command, p) in [
        ("analysis.viewshed", json!({"layer": dem, "lon": 10.0055, "lat": 45.0395, "height": 2})),
        ("analysis.interpolate", json!({"layer": "Cities", "field": "pop_max", "cellSize": 2})),
    ] {
        let here = s.run(command, &p).unwrap();
        let run = raster_start(&mut s, command, &p).unwrap();
        let id = run.id;
        let control = Control::new();
        let made = std::thread::Builder::new().spawn(move || run.run(&control)).unwrap().join().unwrap().unwrap();
        assert_eq!(raster_land(&mut s, id, made), Ok(true));
        let mut with = p.clone();
        with["ran"] = json!(id);
        let there = s.run(command, &with).unwrap();
        assert_eq!(pixels(&s, &here), pixels(&s, &there), "{command}");
        assert_eq!(here["visibleCells"], there["visibleCells"], "{command}");
        // Used up: a second hand-over is refused, not worked out again.
        assert!(s.run(command, &with).unwrap_err().contains("no longer kept"), "{command}");
        // Another command's raster isn't taken, and stays for its own.
        let run = raster_start(&mut s, command, &p).unwrap();
        let id = run.id;
        assert_eq!(raster_land(&mut s, id, run.run(&Control::new()).unwrap()), Ok(true));
        let other = if command == "analysis.viewshed" { "analysis.interpolate" } else { "analysis.viewshed" };
        assert!(s.run(other, &with_ran(&p, id)).unwrap_err().contains("another command"), "{command}");
        s.run(command, &with_ran(&p, id)).unwrap();
        // Downloads meanwhile, however many, don't push a run out.
        let run = raster_start(&mut s, command, &p).unwrap();
        let id = run.id;
        for _ in 0..100 {
            s.download_started();
        }
        assert_eq!(raster_land(&mut s, id, run.run(&Control::new()).unwrap()), Ok(true), "{command}");
        s.run(command, &with_ran(&p, id)).unwrap();
        // Cancelled: an error saying so, and nothing kept.
        let run = raster_start(&mut s, command, &p).unwrap();
        let control = Control::new();
        control.cancel();
        let e = run.run(&control).err().unwrap();
        assert!(e.contains("was cancelled"), "{e}");
    }
    // A run whose map is no longer the active one isn't added, and one whose project was closed
    // meanwhile is dropped.
    let p = json!({"layer": dem, "lon": 10.0055, "lat": 45.0395});
    let start = |s: &mut Session| {
        let run = raster_start(s, "analysis.viewshed", &p).unwrap();
        (run.id, run.run(&Control::new()).unwrap())
    };
    let first = s.map().name.clone();
    let (id, made) = start(&mut s);
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    assert!(raster_land(&mut s, id, made).unwrap_err().contains("another map"));
    s.run("map.activate", &json!({"name": first})).unwrap();
    let (id, made) = start(&mut s);
    s.run("project.new", &Value::Null).unwrap();
    assert_eq!(raster_land(&mut s, id, made), Ok(false));
    assert!(raster_start(&mut s, "analysis.lineOfSight", &p).is_err());
}

/// `gp.threads` sets the shared count every place that starts threads for CPU work takes (#1562),
/// says it, the default's and the cores, refuses what it can't take, and `null` goes back to the
/// default. No undo step and no change to the project: it is the process's, not the project's.
/// In a process of its own, since the setting holds for the whole process.
#[test]
fn the_thread_setting_is_the_whole_process() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("automation_and_log::the_thread_setting_is_the_whole_process") {
        return;
    }
    let mut s = new_session(Project::default());
    let cores = rustgis_data::threads::cores();
    let default = cores.min(rustgis_data::threads::DEFAULT_MAX);
    let t = s.run("gp.threads", &json!({})).unwrap();
    assert_eq!(t, json!({"threads": null, "max": default, "default": default, "cores": cores}));
    let t = s.run("gp.threads", &json!({"threads": 2})).unwrap();
    assert_eq!((t["threads"].clone(), t["max"].clone(), t["default"].clone()), (json!(2), json!(cores.min(2)), json!(default)), "{t}");
    assert_eq!(rustgis_data::threads::max(), cores.min(2), "the count everything takes follows");
    // `gp.env` says the threads it gives with the other limits (in another session: `gp.env` is
    // a project command, with an undo step of its own).
    let env = new_session(Project::default()).run("gp.env", &json!({})).unwrap();
    assert_eq!((env["limits"]["threads"].clone(), env["limits"]["cores"].clone()), (json!(cores.min(2)), json!(cores)), "{env}");
    // Above the cores: all of them, the setting kept as given.
    let t = s.run("gp.threads", &json!({"threads": 1024})).unwrap();
    assert_eq!((t["threads"].clone(), t["max"].clone()), (json!(1024), json!(cores)), "{t}");
    for bad in [json!(0), json!(1025), json!(-1), json!(2.5), json!("4")] {
        let e = s.run("gp.threads", &json!({"threads": bad})).unwrap_err();
        assert!(e.contains("1 to 1024"), "{bad}: {e}");
        assert_eq!(rustgis_data::threads::setting(), Some(1024), "a refused value changes nothing");
    }
    assert_eq!(s.run("gp.threads", &json!({"threads": null})).unwrap()["threads"], Value::Null);
    assert_eq!(rustgis_data::threads::max(), default);
    assert!(!s.dirty() && !s.can_undo(), "nothing to undo, nothing to save");
}

#[test]
fn similar_zoom_keeps_results_until_the_active_filter_set_changes() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for case in 0..3 {
        let (mut s, id) = similar_lifecycle_session(new_session(Project::default()));
        s.run("map.setScale", &json!({"scale":1_000_000})).unwrap();
        if case > 0 {
            s.map_mut().layer_mut(id).unwrap().display_filters.push(rustgis_map::effects::DisplayFilter {
                name: "active".into(),
                min_scale: None,
                max_scale: Some(if case == 1 { 200_000.0 } else { 750_000.0 }),
                where_: "n >= 2".into(),
            });
        }
        let p = json!({"layer":id,"row":0,"fields":["n"],"count":2});
        let read = read_ahead(&mut s, "data.similar", &p).unwrap().run(&Control::stoppable()).unwrap();
        s.run("map.setScale", &json!({"scale":500_000})).unwrap();
        let answer = read_land(&mut s, read);
        if case == 2 {
            assert!(answer.unwrap_err().contains("changed while"));
            assert!(s.map().layer(id).unwrap().selection.is_empty());
        } else {
            assert_eq!(answer.unwrap()["similar"].as_array().unwrap().len(), 2);
            assert_eq!(s.map().layer(id).unwrap().selection, if case == 0 { vec![0, 1, 2] } else { vec![1, 2] });
            assert!(!s.notices.iter().any(|n| n.text.contains("without replacing the current selection")));
        }
    }
}

#[test]
fn prepared_similar_preserves_newer_selection_on_any_layer() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for change in 0..3 {
        let (mut s, id) = similar_lifecycle_session(new_session(Project::default()));
        let another = s.map().layer(id).unwrap().dataset.clone();
        let other = rustgis_engine::cmd::layer::add_dataset(&mut s, another);
        s.run("select.rows", &json!({"layer":id,"rows":[0]})).unwrap();
        // Explicit reference means a later selection changes output intent, not the ranking.
        let p = json!({"layer":id,"row":0,"fields":["n"],"count":1});
        let read = read_ahead(&mut s, "data.similar", &p).unwrap().run(&Control::stoppable()).unwrap();
        let changed = if change == 0 { id } else { other };
        if change == 2 {
            // The conservative guard also covers mutations with no selection change.
            s.run("layer.rename", &json!({"layer":other,"name":"renamed"})).unwrap();
        } else {
            s.run("select.rows", &json!({"layer":changed,"rows":[2],"mode":"add"})).unwrap();
            // Add/Remove exercise the in-place selection mutation that pointer/length snapshots miss.
            s.run("select.rows", &json!({"layer":changed,"rows":[2],"mode":"remove"})).unwrap();
        }
        let selections: Vec<_> = s.map().layers.iter().map(|l| (l.id, l.selection.clone())).collect();
        let mark = s.notice_mark();
        assert_eq!(read_land(&mut s, read).unwrap()["similar"][0]["row"], 1);
        assert_eq!(s.map().layers.iter().map(|l| (l.id, l.selection.clone())).collect::<Vec<_>>(), selections);
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("without replacing the current selection")));
        if change == 2 {
            assert!(s.notices_since(mark).iter().any(|n| n.text.contains("data changed")));
        }
    }
}

#[test]
fn prepared_similar_preserves_selection_after_undo_and_redo() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for redo in [false, true] {
        let (mut s, id) = similar_lifecycle_session(new_session(Project::default()));
        s.run("select.rows", &json!({"layer":id,"rows":[0]})).unwrap();
        s.run("select.rows", &json!({"layer":id,"rows":[2]})).unwrap();
        if redo {
            s.run("edit.undo", &json!(null)).unwrap();
        }
        // History changes only selection, so the ranking's shared rows still match.
        let p = json!({"layer":id,"row":0,"fields":["n"],"count":1});
        let read = read_ahead(&mut s, "data.similar", &p).unwrap().run(&Control::stoppable()).unwrap();
        let command = if redo { "edit.redo" } else { "edit.undo" };
        s.run(command, &Value::Null).unwrap();
        let expected = if redo { vec![2] } else { vec![0] };
        assert_eq!(s.map().layer(id).unwrap().selection, expected, "{command} restores selection before completion");
        let mark = s.notice_mark();
        assert_eq!(read_land(&mut s, read).unwrap()["similar"][0]["row"], 1);
        assert_eq!(s.map().layer(id).unwrap().selection, expected, "{command} owns the later selection");
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("without replacing the current selection")));
    }
}

#[test]
fn queued_similar_results_preserve_later_requests_and_user_intent() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for first_selects in [false, true] {
        for user_changes_selection in [false, true] {
            let (mut s, id) = similar_lifecycle_session(new_session(Project::default()));
            let first = json!({"layer":id,"row":0,"fields":["n"],"count":1,"select":first_selects});
            let second = json!({"layer":id,"row":2,"fields":["n"],"count":1});
            // Both requests capture intent before either completion reaches the live session.
            let first = read_ahead(&mut s, "data.similar", &first).unwrap();
            let second = read_ahead(&mut s, "data.similar", &second).unwrap();
            read_land(&mut s, first.run(&Control::stoppable()).unwrap()).unwrap();
            if user_changes_selection {
                s.run("select.rows", &json!({"layer":id,"rows":[0]})).unwrap();
            }
            let mark = s.notice_mark();
            let answer = read_land(&mut s, second.run(&Control::stoppable()).unwrap()).unwrap();
            assert_eq!(answer["similar"][0]["row"], 1);
            if user_changes_selection {
                assert_eq!(s.map().layer(id).unwrap().selection, vec![0]);
                assert!(s.notices_since(mark).iter().any(|n| n.text.contains("without replacing the current selection")));
            } else {
                assert_eq!(s.map().layer(id).unwrap().selection, vec![1, 2], "the latest request owns selection");
                assert!(s.notices_since(mark).is_empty(), "an earlier result is not a user selection change");
            }
        }
    }
}

/// An unprepared desktop script refuses heavy inline work with a usable setup split;
/// the same script remains synchronous for a headless caller.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn unprepared_desktop_script_refuses_similar_with_setup_guidance() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for prepared_prefix in [false, true] {
        for window in [false, true] {
            let (mut s, _) = similar_lifecycle_session(new_session(Project::default()));
            s.statistics_need_read_ahead(window);
            let prefix = if prepared_prefix {
                "data.similar {\"layer\":\"values\",\"row\":0,\"fields\":[\"n\"],\"count\":1,\"select\":false}\n"
            } else {
                ""
            };
            let p = json!({"script": format!("{prefix}{}", concat!(
                "map.setScale {\"scale\":100000}\n",
                "data.similar {\"layer\":\"values\",\"row\":0,\"fields\":[\"n\"],\"count\":1}"
            ))});
            let result = if prepared_prefix {
                let read = read_ahead(&mut s, "script.run", &p).unwrap();
                assert!(read.reads());
                read_land(&mut s, read.run(&Control::stoppable()).unwrap())
            } else {
                s.run("script.run", &p)
            };
            if window {
                let error = result.unwrap_err();
                assert!(error.contains("background read queue") && error.contains("setup separately"), "{error}");
            } else {
                let answer = result.unwrap();
                assert_eq!(answer["ran"].as_array().unwrap().last().unwrap()["result"]["similar"][0]["row"], 1);
            }
        }
    }
}

/// A tool output is a new Layer in each session, but its verified recorded rows are the same.
/// Only replay-owned creations may bridge that identity difference, even if a later step removes them.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn similar_accepts_replayed_tool_output_but_not_unrelated_replacement() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let (mut s, _) = similar_lifecycle_session(new_session(Project::default()));
    s.statistics_need_read_ahead(true);
    let p = json!({"script": concat!(
        "gp.run {\"tool\":\"buffer\",\"params\":{\"input\":\"values\",\"distance\":10,\"output\":\"buffered\"}}\n",
        "data.similar {\"layer\":\"buffered\",\"row\":0,\"fields\":[\"n\"],\"count\":1}"
    )});
    let read = read_ahead(&mut s, "script.run", &p).unwrap().run(&Control::stoppable()).unwrap();
    let answer = read_land(&mut s, read).unwrap();
    assert_eq!(answer["ran"][1]["result"]["similar"][0]["row"], 1);
    let (mut removed, _) = similar_lifecycle_session(new_session(Project::default()));
    removed.statistics_need_read_ahead(true);
    let mut removal = p.clone();
    removal["script"] = json!(format!("{}\nlayer.remove {{\"layer\":\"buffered\"}}", p["script"].as_str().unwrap()));
    let read = read_ahead(&mut removed, "script.run", &removal).unwrap().run(&Control::stoppable()).unwrap();
    let answer = read_land(&mut removed, read).unwrap();
    assert_eq!(answer["ran"][1]["result"]["similar"][0]["row"], 1);
    assert!(removed.map().layer_by_name("buffered").is_none());
    let id = s.map().layer_by_name("buffered").unwrap().id;
    let p = json!({"layer":id,"row":0,"fields":["n"],"count":1});
    let read = read_ahead(&mut s, "data.similar", &p).unwrap().run(&Control::stoppable()).unwrap();
    s.map_mut().layer_mut(id).unwrap().renew_instance_id();
    assert!(read_land(&mut s, read).unwrap_err().contains("changed while"), "an unrelated identity replacement stays stale");
    s.run("edit.undo", &json!(null)).unwrap();
    assert!(s.map().layer_by_name("buffered").is_none());
}

/// A script worker and its live session share request order: a fresh command after replay
/// must be newer than both Similar commands that the worker computed.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn similar_request_order_continues_after_script_replay() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let (mut s, id) = similar_lifecycle_session(new_session(Project::default()));
    let p = json!({"script": concat!(
        "data.similar {\"layer\":\"values\",\"row\":0,\"fields\":[\"n\"],\"count\":1}\n",
        "data.similar {\"layer\":\"values\",\"row\":2,\"fields\":[\"n\"],\"count\":1}"
    )});
    let read = read_ahead(&mut s, "script.run", &p).unwrap();
    assert!(read.reads());
    read_land(&mut s, read.run(&Control::stoppable()).unwrap()).unwrap();
    assert_eq!(s.map().layer(id).unwrap().selection, vec![1, 2]);
    let mark = s.notice_mark();
    s.run("data.similar", &json!({"layer":id,"row":0,"fields":["n"],"count":1})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().selection, vec![0, 1]);
    assert!(s.notices_since(mark).is_empty());
}

/// Line Of Sight reads the ground at each cell a long line crosses, as the viewshed's rays do
/// (#4248): on the issue's 20 km line over 10 m cells, a one-cell wall halfway hides the far end
/// from both, and nothing is said. A line as many cells long as Line Of Sight reads points, or
/// longer, says how far apart they are; one a cell shorter doesn't.
#[test]
fn line_of_sight_sees_the_wall_a_viewshed_sees_on_a_long_line() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = world();
    // Rows of 10 m cells in UTM 31N, the ground at 100 m and a wall 50 m high at `wall`; the
    // places of cells on the middle row, in longitude/latitude.
    let add = |s: &mut Session, name: &str, (w, h): (u32, u32), wall: Option<u32>| {
        let z = (0..w * h).map(|i| if Some(i % w) == wall { 150.0 } else { 100.0 }).collect();
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_450_000.0, pixel_width: 10.0, pixel_height: -10.0 };
        let r = Raster::new(name, w, h, vec![z], gt, Crs::from_epsg(32631).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
        let at = |col: u32| {
            let c = r
                .transformer()
                .to_lonlat(rustgis_geom::Coord::new(500_005.0 + 10.0 * f64::from(col), 5_450_000.0 - 10.0 * f64::from(h / 2) - 5.0))
                .unwrap();
            json!([c.x, c.y])
        };
        let ends = (at(0), at(w - 1));
        let bytes = geotiff::write(&r, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(s, name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes)).unwrap();
        ends
    };
    let (eye, far) = add(&mut s, "wall", (2001, 21), Some(1005));
    let mark = s.notice_mark();
    let los = s.run("analysis.lineOfSight", &json!({"layer": "wall", "from": eye, "to": far, "observerHeight": 60})).unwrap();
    assert_eq!(los["visible"], false, "{}", los["visible"]);
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
    // The viewshed from the same eye: the far end's cell (column 2,000 of the middle row) hidden.
    let vs =
        s.run("analysis.viewshed", &json!({"layer": "wall", "lon": eye.get(0), "lat": eye.get(1), "height": 60, "name": "vs"})).unwrap();
    let vs =
        s.map().layer(vs["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!(vs.bands.first().unwrap().data.get(10 * 2001 + 2000), Some(&0.0));
    // 10,000 cells: the cap, a point a cell and no more, so the notice; 9,999 cells: none. Rows
    // enough for the line, which bows some 230 m from the middle one over its 100 km.
    let (eye, far) = add(&mut s, "long", (10_001, 61), None);
    let mark = s.notice_mark();
    let los = s.run("analysis.lineOfSight", &json!({"layer": "long", "from": eye, "to": far, "observerHeight": 1000})).unwrap();
    assert_eq!(los["visible"], true);
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert_eq!(
        said,
        [(
            "long: the line is 10000 cells long, but Line Of Sight reads the ground at no more than 10000 points along it, one for each 10 m of its length, so a ridge narrower than that can be missed".to_string(),
            Some(rustgis_data::loss::LossCode::ApproximatedSightLine)
        )]
    );
    let ends = add(&mut s, "fits", (10_000, 61), None);
    let mark = s.notice_mark();
    s.run("analysis.lineOfSight", &json!({"layer": "fits", "from": ends.0, "to": ends.1, "observerHeight": 1000})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
    // Up a meridian of a Web Mercator grid of 5 km cells, from the equator to 85° N: some 3,995
    // cells, but the grid's cells shrink on the ground toward the pole, so points spread evenly in
    // latitude, even as many as the profile reads, are more than a cell apart there.
    let gt = GeoTransform { origin_x: -7_500.0, origin_y: 19_975_000.0, pixel_width: 5_000.0, pixel_height: -5_000.0 };
    let r = Raster::new("merc", 3, 3995, vec![vec![0.0; 3 * 3995]], gt, Crs::from_epsg(3857).unwrap(), None, ColorHint::Gray, "Float32")
        .unwrap();
    let bytes = geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "merc", rustgis_map::RasterLayer::from_bytes(r, "merc.tif", bytes)).unwrap();
    let mark = s.notice_mark();
    s.run("analysis.lineOfSight", &json!({"layer": "merc", "from": [0.0, 0.01], "to": [0.0, 85.0], "observerHeight": 1000})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert_eq!(
        said,
        [(
            "merc: Line Of Sight reads the ground at no more than 10000 points along a line, spread evenly in longitude and latitude, and the elevation raster's scale changes so much along this one, 3995 cells long, that they are up to 2.17 cells apart in places, so a ridge narrower than that can be missed".to_string(),
            Some(rustgis_data::loss::LossCode::ApproximatedSightLine)
        )]
    );
    // A target 90° east of UTM 31N's meridian on the equator has no place in its system (#1925):
    // what is read there, and how, is said, with the points that have no ground: those on the way,
    // which have a place but off the raster, and those without one.
    let mark = s.notice_mark();
    let los = s.run("analysis.lineOfSight", &json!({"layer": "fits", "from": ends.0, "to": [93.0, 0.0], "observerHeight": 1000})).unwrap();
    assert_eq!(los["visible"], false);
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert_eq!(
        said,
        [(
            "fits: part of the line has no place in the elevation raster's coordinate system, so Line Of Sight reads no ground there and counts it hidden, and it can't measure the line on the grid: it reads the ground at 400 points along the line, which can be more than a cell apart, and 399 of them have no ground, any off the raster or on no-data among them".to_string(),
            Some(rustgis_data::loss::LossCode::ApproximatedSightLine)
        )]
    );
}

#[test]
fn tasks_refuse_streamed_edit_before_load_all() {
    let path = grid_fgb("task-streamed-refusal", 2);
    let mut s = with_streamed(&path);
    s.run("task.new", &json!({"name": "Edit then reload", "steps": [
        {"title": "Edit", "command": "edit.addFeature", "params": {"layer": "Streamed", "geometry": {"type": "Point", "coordinates": [1, 2]}}},
        {"title": "Reload", "command": "layer.loadAll", "params": {"layer": "Streamed"}}
    ]})).unwrap();
    let original = s.map().layer_by_name("Streamed").unwrap().dataset.clone();
    let undo = s.undo_depth();
    let result = s.run("task.run", &json!({"task": "Edit then reload"}));
    let error = result.unwrap_err();
    assert!(error.contains("step 1 (Edit)") && error.contains("read in place"), "{error}");
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(rustgis_data::error::ErrorCode::LayerReadInPlace), "{error}");
    assert!(error.contains("Load all features in 'Streamed' before editing it."), "{error}");
    assert!(s.map().layer_by_name("Streamed").unwrap().is_streamed());
    assert_eq!(s.map().layer_by_name("Streamed").unwrap().dataset, original);
    assert_eq!(s.undo_depth(), undo);
    let expected = rustgis_data::io::read_path(&path).unwrap().0;
    s.run("layer.loadAll", &json!({"layer":"Streamed"})).unwrap();
    let loaded = &s.map().layer_by_name("Streamed").unwrap().dataset;
    assert_eq!(loaded.features.len(), 4);
    assert_eq!(loaded.features, expected.features);
    assert_eq!(loaded.fields, expected.fields);
    let mut retry = with_streamed(&path);
    retry.run("task.new", &json!({"name":"Load then edit", "steps":[
        {"title":"Load", "command":"layer.loadAll", "params":{"layer":"Streamed"}},
        {"title":"Edit", "command":"edit.addFeature", "params":{"layer":"Streamed", "geometry":{"type":"Point","coordinates":[1,2]}}}
    ]})).unwrap();
    let before_retry = retry.map().layer_by_name("Streamed").unwrap().dataset.clone();
    retry.run("task.run", &json!({"task":"Load then edit"})).unwrap();
    let edited = retry.map().layer_by_name("Streamed").unwrap();
    assert!(!edited.is_streamed());
    assert_eq!(edited.dataset.features.len(), 5);
    assert_eq!(edited.dataset.features[4].geometry, Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(1.0, 2.0))));
    retry.run("edit.undo", &json!({})).unwrap();
    let restored = retry.map().layer_by_name("Streamed").unwrap();
    assert!(restored.is_streamed());
    assert_eq!(restored.dataset, before_retry);
    let _ = std::fs::remove_file(path);
}

#[test]
fn composite_point_targets_preserve_creation_and_lookup_errors() {
    let path = grid_fgb("composite-point-targets", 2);
    for route in 0..3 {
        let mut s = with_streamed(&path);
        s.run("edit.enable", &json!({"on":true})).unwrap();
        let stream = s.active_layer;
        let layers = s.map().layers.len();
        let undo = s.undo_depth();
        let params = json!({"x":12.5,"y":34.25,"newLayer":true});
        match route {
            0 => {
                s.run("edit.addPoint", &params).unwrap();
            }
            1 => {
                s.run("script.run", &json!({"script":format!("edit.addPoint {params}")})).unwrap();
            }
            _ => {
                s.run("task.new", &json!({"name":"Point","steps":[{"title":"Point","command":"edit.addPoint","params":params}]})).unwrap();
                s.run("task.run", &json!({"task":"Point"})).unwrap();
            }
        }
        assert_eq!(s.map().layers.len(), layers + 1);
        let added = s.active_layer.unwrap();
        let rows = &s.map().layer(added).unwrap().dataset.features;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].geometry, Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(12.5, 34.25))));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.map().layers.len(), layers);
        s.active_layer = stream;
        for command in ["edit.addPoint", "edit.addField"] {
            let params = json!({"layer":"Missing target","x":1,"y":2,"field":"extra","type":"text"});
            let history = s.undo_depth();
            let error = match route {
                0 => s.run(command, &params),
                1 => s.run("script.run", &json!({"script":format!("{command} {params}")})),
                _ => {
                    s.run("task.new", &json!({"name":command,"steps":[{"title":"Missing","command":command,"params":params}]})).unwrap();
                    s.run("task.run", &json!({"task":command}))
                }
            }
            .unwrap_err();
            assert_eq!(
                rustgis_data::error::ErrorCode::from_message(&error),
                Some(rustgis_data::error::ErrorCode::LayerNotFound),
                "{error}"
            );
            assert_eq!(s.undo_depth(), history + usize::from(route == 2));
            assert_eq!(s.map().layers.len(), layers);
        }
        assert_eq!(s.undo_depth(), undo + if route == 2 { 3 } else { 0 });
    }
    let _ = std::fs::remove_file(path);
}

/// The Geostatistical Wizard reads the rows of a layer that the tools read (#5693): its selection,
/// else every row, cut by its definition query.
#[test]
fn the_geostatistical_wizard_reads_the_rows_the_layer_shows() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let wells = |depths: &[f64]| {
        let mut s = world();
        let mut ds = Dataset::new("wells", GeometryType::Point, vec![Field::new("depth", FieldType::Double)]);
        for &depth in depths {
            // Each depth its own place, so the rows read show in the surface's extent.
            let at = Coord::new(-90.0 + depth / 100.0, 35.0 + depth * depth / 10_000.0);
            ds.push(Some(Geometry::Point(at)), vec![V::Float(depth)]);
        }
        rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
        s
    };
    let surface = |s: &mut Session| {
        let v = s.run("analysis.interpolate", &json!({"layer": "wells", "field": "depth", "cellSize": 0.01}))?;
        let l = s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap();
        let r = l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
        Ok::<_, String>((r.width, r.height, r.transform, r.bands[0].data.clone()))
    };
    let of = |depths: &[f64]| surface(&mut wells(depths)).unwrap();
    let narrowed = |query: Option<&str>, select: Option<&str>| {
        let mut s = wells(&[10.0, 20.0, 30.0, 40.0]);
        if let Some(clause) = query {
            s.run("layer.definitionQuery", &json!({"layer": "wells", "where": clause})).unwrap();
        }
        if let Some(clause) = select {
            s.run("select.byAttributes", &json!({"layer": "wells", "where": clause})).unwrap();
        }
        surface(&mut s)
    };
    assert_ne!(of(&[10.0, 20.0]), of(&[10.0, 20.0, 30.0, 40.0]));
    // Clean input produces no AssumedNoQuery loss notice.
    let mut clean = wells(&[10.0, 20.0, 30.0, 40.0]);
    clean.run("layer.definitionQuery", &json!({"layer": "wells", "where": "depth < 25"})).unwrap();
    let clean_mark = clean.notice_mark();
    assert_eq!(surface(&mut clean).unwrap(), of(&[10.0, 20.0]));
    assert!(
        clean.notices_since(clean_mark).iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::AssumedNoQuery)),
        "clean query must not emit AssumedNoQuery"
    );
    let selected = narrowed(None, Some("depth > 15")).unwrap();
    assert_eq!(selected, of(&[20.0, 30.0, 40.0]));
    // Independently check the interpolated values so a bug dropping the third selected point
    // (depth 40) from both sides cannot pass.
    let min_val = selected.3.iter().copied().filter(|v| v.is_finite()).fold(f32::INFINITY, f32::min);
    let max_val = selected.3.iter().copied().filter(|v| v.is_finite()).fold(f32::NEG_INFINITY, f32::max);
    assert!(min_val > 18.0 && min_val < 22.0, "selected min should reflect depth 20, not 10: {min_val}");
    assert!(max_val > 38.0 && max_val < 42.0, "selected max should reflect depth 40: {max_val}");
    // A selection is cut to the rows the query keeps.
    assert_eq!(narrowed(Some("depth < 35"), Some("depth > 15")).unwrap(), of(&[20.0, 30.0]));
    let e = narrowed(Some("depth > 100"), None).unwrap_err();
    assert!(e.contains("wells: its definition query hides every feature"), "{e}");
    // A definition query applied after a selection that hides every selected feature is refused.
    let mut hidden_sel = wells(&[10.0, 20.0, 30.0, 40.0]);
    hidden_sel.run("select.byAttributes", &json!({"layer": "wells", "where": "depth > 25"})).unwrap();
    hidden_sel.run("layer.definitionQuery", &json!({"layer": "wells", "where": "depth < 15"})).unwrap();
    let e = surface(&mut hidden_sel).unwrap_err();
    assert!(e.contains("wells: its definition query hides every feature"), "{e}");
    // A query that can't be read is left aside, and said with LossCode::AssumedNoQuery.
    let mut s = wells(&[10.0, 20.0]);
    let id = s.map().layer_by_name("wells").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("nothing_like_it = 1".into());
    let mark = s.notice_mark();
    assert_eq!(surface(&mut s).unwrap(), of(&[10.0, 20.0]));
    let notices = s.notices_since(mark);
    assert!(
        notices
            .iter()
            .any(|n| n.loss() == Some(rustgis_data::loss::LossCode::AssumedNoQuery) && n.text.contains("unreadable definition query")),
        "{notices:?}"
    );
}
