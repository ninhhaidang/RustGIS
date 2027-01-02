//! Selection, display, and repair of layers read in place.

#[cfg(not(target_arch = "wasm32"))]
use crate::common::layer_fixtures::case_folded_fixture;
use crate::common::layer_fixtures::{area_review_fixture, grid_fgb, view_of};
use crate::common::new_session;
#[cfg(not(target_arch = "wasm32"))]
use crate::common::scopeguard_remove;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Select All and Switch Selection on a layer read in place act on the part read for the view
/// only, and say so, as the other selecting commands do (#4498, #4630). A layer fully read in view
/// or loaded whole says nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn select_all_and_switch_on_a_streamed_layer_say_how_much_they_covered() {
    let path = grid_fgb("selectall", 50);
    let _file = scopeguard_remove(&path);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let layer = s.map().layers[0].id;
    // Part of the layer read: a box over the eastern hemisphere's north.
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 60.0, 40.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let read = s.map().layer(layer).unwrap().dataset.features.len();
    assert!(read > 0 && read < 2500, "part of the layer is read: {read}");
    for command in ["select.all", "select.switch"] {
        let mark = s.notice_mark();
        s.run(command, &json!({"layer": layer})).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(notices.len(), 1, "{command}: {notices:?}");
        assert!(
            notices[0].contains("selectall")
                && notices[0].contains(&format!("only {read} of its 2500"))
                && notices[0].contains("layer.loadAll"),
            "{command}: {notices:?}"
        );
    }
    // A filter hiding all resident rows distinguishes drawn from read features.
    s.run("layer.displayFilters", &json!({"layer": layer, "filters": [{"where": "1 = 0"}]})).unwrap();
    for (command, verb) in [("select.all", "selected"), ("select.switch", "switched")] {
        let mark = s.notice_mark();
        s.run(command, &json!({"layer": layer})).unwrap();
        assert!(s.map().layer(layer).unwrap().selection.is_empty(), "{command} with 1 = 0");
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(notices.len(), 1, "{command} filtered: {notices:?}");
        assert!(
            notices[0].contains("selectall")
                && notices[0].contains(&format!("0 of the {read} features read for the view (of 2500 total) were {verb}"))
                && notices[0].contains("layer.loadAll"),
            "{command} filtered: {notices:?}"
        );
    }
    s.run("layer.displayFilters", &json!({"layer": layer, "filters": []})).unwrap();
    // Unknown-total streamed layer with a filter hiding resident rows.
    let unknown_id = s.map().layers.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    let mut unknown = rustgis_map::Layer::new_streamed(unknown_id, rustgis_map::source::SourceLayer::default());
    unknown.name = "mystery".into();
    unknown.dataset.fields.push(rustgis_data::Field::new("x", rustgis_data::FieldType::Integer));
    unknown.dataset.push(None, vec![rustgis_data::Value::Int(1)]);
    unknown.dataset.push(None, vec![rustgis_data::Value::Int(2)]);
    s.map_mut().layers.push(unknown);
    s.run("layer.displayFilters", &json!({"layer": unknown_id, "filters": [{"where": "x = 1"}]})).unwrap();
    for (command, verb) in [("select.all", "selected"), ("select.switch", "switched")] {
        let mark = s.notice_mark();
        s.run(command, &json!({"layer": unknown_id})).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(notices.len(), 1, "{command} unknown filtered: {notices:?}");
        assert!(
            notices[0].contains("mystery")
                && notices[0].contains(&format!("1 of the 2 features read for the view were {verb}; its total isn't known"))
                && notices[0].contains("layer.loadAll"),
            "{command} unknown filtered: {notices:?}"
        );
    }
    s.map_mut().layers.retain(|l| l.id != unknown_id);
    // All of it read for the view: nothing to say.
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert_eq!(s.map().layer(layer).unwrap().dataset.features.len(), 2500);
    for command in ["select.all", "select.switch"] {
        let mark = s.notice_mark();
        s.run(command, &json!({"layer": layer})).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(notices.is_empty(), "{command} on a layer read in full: {notices:?}");
    }
    // Loaded whole: nothing to say.
    s.run("layer.loadAll", &json!({"layer": layer})).unwrap();
    for command in ["select.all", "select.switch"] {
        let mark = s.notice_mark();
        s.run(command, &json!({"layer": layer})).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(notices.is_empty(), "{command} on a loaded layer: {notices:?}");
    }
}

/// Exploratory Analysis, Data Engineering, Domains and Find Similar answer from the features read
/// for the view of a layer read in place, and say how many of the layer's they looked at (#4940). A
/// layer read in full or loaded whole says nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn explore_profile_domain_and_similar_on_a_streamed_layer_say_how_much_they_looked_at() {
    let path = grid_fgb("exploreprofile", 50);
    let _file = scopeguard_remove(&path);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let layer = s.map().layers[0].id;
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 60.0, 40.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let read = s.map().layer(layer).unwrap().dataset.features.len();
    assert!(read > 0 && read < 2500, "part of the layer is read: {read}");
    let commands = [
        ("data.explore", json!({"layer": layer}), "analyzed"),
        ("data.profile", json!({"layer": layer}), "analyzed"),
        ("data.domain", json!({"layer": layer, "field": "x", "min": -200, "max": 200}), "checked"),
        ("data.similar", json!({"layer": layer, "row": 0, "fields": ["x"], "select": false}), "analyzed"),
    ];
    for (command, params, verb) in &commands {
        let mark = s.notice_mark();
        s.run(command, params).unwrap_or_else(|e| panic!("{command}: {e}"));
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(notices.len(), 1, "{command}: {notices:?}");
        assert!(
            notices[0].contains("exploreprofile")
                && notices[0].contains(&format!("only {read} of its 2500 features read for the view were {verb}"))
                && notices[0].contains("layer.loadAll"),
            "{command}: {notices:?}"
        );
    }
    // A refused call says what refused it and nothing of the part read.
    let mark = s.notice_mark();
    assert!(s.run("data.explore", &json!({"layer": layer, "fields": ["nothere"]})).is_err());
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("were analyzed")), "{:?}", s.notices_since(mark));
    // All of it read for the view, or loaded whole: answered, and nothing said.
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert_eq!(s.map().layer(layer).unwrap().dataset.features.len(), 2500);
    for loaded in [false, true] {
        if loaded {
            s.run("layer.loadAll", &json!({"layer": layer})).unwrap();
        }
        for (command, params, _) in &commands {
            let mark = s.notice_mark();
            s.run(command, params).unwrap_or_else(|e| panic!("{command}: {e}"));
            assert!(s.notices_since(mark).is_empty(), "{command} (loaded {loaded}): {:?}", s.notices_since(mark));
        }
    }
    // A streamed layer whose total count isn't known reports the read count and that there may be more.
    let unknown_id = s.map().layers.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    let mut unknown = rustgis_map::Layer::new_streamed(unknown_id, rustgis_map::source::SourceLayer::default());
    unknown.name = "mystery".into();
    unknown.dataset.fields.push(rustgis_data::Field::new("x", rustgis_data::FieldType::Integer));
    s.map_mut().layers.push(unknown);
    let unknown_commands = [
        ("data.explore", json!({"layer": unknown_id}), "analyzed"),
        ("data.profile", json!({"layer": unknown_id}), "analyzed"),
        ("data.domain", json!({"layer": unknown_id, "field": "x", "min": -200, "max": 200}), "checked"),
    ];
    for (command, params, verb) in &unknown_commands {
        let mark = s.notice_mark();
        s.run(command, params).unwrap_or_else(|e| panic!("{command}: {e}"));
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(notices.len(), 1, "{command}: {notices:?}");
        assert!(
            notices[0].contains("mystery")
                && notices[0].contains(&format!("0 features read for the view were {verb}; its total isn't known, so there may be more"))
                && notices[0].contains("layer.loadAll"),
            "{command}: {notices:?}"
        );
    }
    s.run("layer.definitionQuery", &json!({"layer": unknown_id, "where": "x > 0"})).unwrap();
    let mark = s.notice_mark();
    s.run("data.explore", &json!({"layer": unknown_id})).unwrap();
    let filtered_notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(
        filtered_notices,
        [
            "mystery: 0 features read for the view were considered; its total isn't known, so there may be more: Load All Features (layer.loadAll) to analyze all features the definition query keeps"
        ]
    );
}

/// A FlatGeobuf of a grid of small squares over the world (`n` × `n`), numbered: each has one of
/// [`grid_fgb`]'s points as its lower left corner.
#[cfg(not(target_arch = "wasm32"))]
fn grid_squares_fgb(name: &str, n: usize) -> std::path::PathBuf {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let mut ds = Dataset::new(name, GeometryType::Polygon, vec![Field::new("i", FieldType::Integer)]);
    for i in 0..n {
        for j in 0..n {
            let (x, y) = (-179.0 + 358.0 * i as f64 / (n - 1) as f64, -80.0 + 160.0 * j as f64 / (n - 1) as f64);
            let ring =
                vec![Coord::new(x, y), Coord::new(x + 0.1, y), Coord::new(x + 0.1, y + 0.1), Coord::new(x, y + 0.1), Coord::new(x, y)];
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![V::Int((i * n + j) as i64)]);
        }
    }
    let p = std::env::temp_dir().join(format!("rustgis-engine-{}-{name}.fgb", std::process::id()));
    rustgis_data::io::write_path(&ds, &p).unwrap();
    p
}

/// Neighborhood Explorer, the Geostatistical Wizard and Network Analysis work on the part of a
/// layer read in place that was read for the view, and say so (#5531); a layer read whole, and a
/// surface from a selection, say nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn workflows_on_a_streamed_layer_say_how_much_they_looked_at() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let points = grid_squares_fgb("streamedworkflows", 50);
    let _points = scopeguard_remove(&points);
    // Short road segments end to end: one network, far longer than the view.
    let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("i", FieldType::Integer)]);
    for i in 0..2000_u32 {
        let x = -179.0 + 0.175 * f64::from(i);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(x, 1.0), Coord::new(x + 0.175, 1.0)]])), vec![V::Int(i64::from(i))]);
    }
    let roads = std::env::temp_dir().join(format!("rustgis-engine-{}-streamedroads.fgb", std::process::id()));
    rustgis_data::io::write_path(&ds, &roads).unwrap();
    let _roads = scopeguard_remove(&roads);
    let run = |s: &mut Session, command: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(command, &p).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("read for the view")).collect::<Vec<_>>()
    };
    let open = |path: &std::path::Path, stream: bool, e: [f64; 4]| {
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": stream})).unwrap();
        let id = s.map().layers[0].id;
        let v = view_of(&mut s, rustgis_geom::Extent::new(e[0], e[1], e[2], e[3]));
        rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
        (s, id)
    };

    let view = [0.0, 0.0, 60.0, 40.0];
    for stream in [true, false] {
        let (mut s, id) = open(&points, stream, view);
        let read = s.map().layer(id).unwrap().dataset.features.len();
        assert_eq!(read < 2500, stream, "{read}");
        for (command, p, words) in [
            ("analysis.neighborhood", json!({"lon": 30, "lat": 20, "radius": 1_000_000}), "were searched"),
            ("analysis.interpolate", json!({"layer": id, "field": "i", "cellSize": 2}), "were analyzed"),
        ] {
            let said = run(&mut s, command, p);
            assert_eq!(said.len(), usize::from(stream), "{command}: {said:?}");
            let said_of = |t: &String| t.contains("streamedworkflows") && t.contains(&format!("only {read} of its 2500"));
            assert!(said.iter().all(|t| said_of(t) && t.contains(words)), "{command}: {said:?}");
        }
        // A definition query leaves rows read but not searched or analyzed.
        s.map_mut().layer_mut(id).unwrap().definition_query = Some("i % 2 = 0".into());
        for (command, p) in [
            ("analysis.neighborhood", json!({"lon": 30, "lat": 20, "radius": 1_000_000})),
            ("analysis.interpolate", json!({"layer": id, "field": "i", "cellSize": 2})),
        ] {
            let said = run(&mut s, command, p);
            assert_eq!(said.len(), usize::from(stream), "{command}: {said:?}");
            assert!(said.iter().all(|t| t.contains("were considered") && t.contains("definition query keeps")), "{command}: {said:?}");
        }
        // Several partly-read layers, filtered or not, are one notice.
        s.run("layer.addData", &json!({"path": points.display().to_string(), "stream": stream})).unwrap();
        let v = view_of(&mut s, rustgis_geom::Extent::new(view[0], view[1], view[2], view[3]));
        rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
        let said = run(&mut s, "analysis.neighborhood", json!({"lon": 30, "lat": 20, "radius": 1_000_000}));
        assert_eq!(said.len(), usize::from(stream), "{said:?}");
        assert!(said.iter().all(|t| t.starts_with("2 streamed layers were searched")), "{said:?}");
        s.map_mut().layer_mut(id).unwrap().definition_query = None;
        s.map_mut().layer_mut(id).unwrap().selection = vec![0, 1, 2, 60, 61, 62];
        let said = run(&mut s, "analysis.interpolate", json!({"layer": id, "field": "i", "cellSize": 2}));
        assert!(said.is_empty(), "a selection: {said:?}");

        let (mut s, id) = open(&roads, stream, [0.0, -5.0, 10.0, 5.0]);
        let read = s.map().layer(id).unwrap().dataset.features.len();
        assert_eq!(read < 2000, stream, "{read}");
        let said = run(&mut s, "analysis.route", json!({"layer": id, "from": [2, 1], "to": [6, 1]}));
        assert_eq!(said.len(), usize::from(stream), "{said:?}");
        assert!(said.iter().all(|t| t.contains(&format!("only {read} of its 2000")) && t.contains("were analyzed")), "{said:?}");
    }
}

/// #6323: `time.bind` on a layer read in place says that only the features read were looked at,
/// rather than that the field holds no date, and says it when the slider's span is those alone.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn time_bind_on_a_layer_read_in_place_says_what_was_read() {
    use rustgis_data::loss::LossCode;
    let path = grid_squares_fgb("timeboundinplace", 50);
    let _file = scopeguard_remove(&path);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let layer = s.map().layers[0].id;
    let fields = |s: &mut Session| {
        let mark = s.notice_mark();
        let r = s.run("time.fields", &json!({"layer": layer})).unwrap();
        let said = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedUnreadFeature)).count();
        (r["readInPlace"].as_u64(), r["fields"].as_array().unwrap().len(), said)
    };
    assert_eq!(fields(&mut s), (Some(0), 0, 1), "no fields yet, and said why");
    // Nothing read yet: not "no value reads as a date".
    for params in [json!({"layer": layer, "field": "i"}), json!({"layer": layer})] {
        let e = s.run("time.bind", &params).unwrap_err();
        assert!(e.contains("is read in place") && e.contains("in the 0 features read so far") && e.contains("layer.loadAll"), "{e}");
    }
    let view = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 5.0, 5.0));
    rustgis_engine::render::render_png(s.map_mut(), &view).unwrap();
    let read = s.map().layer(layer).unwrap().dataset.features.len();
    assert!(read > 0 && read < 2500, "{read}");
    let said = |s: &mut Session, params: Value| {
        s.map_mut().time = None;
        let mark = s.notice_mark();
        s.run("time.bind", &params).unwrap();
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedUnreadFeature)).count()
    };
    assert_eq!(said(&mut s, json!({"layer": layer, "field": "i"})), 1);
    assert_eq!(said(&mut s, json!({"layer": layer, "field": "i", "start": 2000, "end": 2020})), 0, "both ends given");
    s.run("layer.loadAll", &json!({"layer": layer})).unwrap();
    assert_eq!(said(&mut s, json!({"layer": layer, "field": "i"})), 0, "the whole layer is read");
    let (marker, count, coded) = fields(&mut s);
    assert_eq!((marker, coded), (None, 0));
    assert!(count > 0);
}

/// What a command says of a layer read in place that it looked at only in part is a loss, so
/// `--strict`, Python and MCP see it (#5531); of the layer loaded whole it says none.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_streamed_layer_looked_at_in_part_is_a_coded_loss() {
    use rustgis_data::loss::LossCode;
    let path = grid_squares_fgb("streamedcoded", 50);
    let _file = scopeguard_remove(&path);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let layer = s.map().layers[0].id;
    let commands = [
        ("select.all", json!({"layer": layer})),
        ("select.switch", json!({"layer": layer})),
        ("select.byAttributes", json!({"layer": layer, "where": "i >= 0"})),
        ("analysis.simulate", json!({"layer": layer, "count": 1})),
        ("data.profile", json!({"layer": layer})),
        ("analysis.neighborhood", json!({"lon": 0, "lat": 0, "radius": 1000})),
    ];
    for loaded in [false, true] {
        if loaded {
            s.run("layer.loadAll", &json!({"layer": layer})).unwrap();
        }
        for (command, p) in &commands {
            s.map_mut().layer_mut(layer).unwrap().selection.clear();
            let mark = s.notice_mark();
            s.run(command, p).unwrap();
            let coded = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedUnreadFeature)).count();
            assert_eq!(coded, usize::from(!loaded), "{command}, loaded {loaded}");
        }
    }
}

/// Simulation makes its points in the polygons read for the view of a layer read in place, and
/// says how many of the layer's that is, as the other Workflows answers do (#4940). A selection is
/// of polygons the layer holds, so a run on one says nothing; nor does a layer read in full for
/// the view or loaded whole.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn simulation_on_a_streamed_layer_says_how_much_it_looked_at() {
    let path = grid_squares_fgb("streamedsimulation", 50);
    let _file = scopeguard_remove(&path);
    // How many points a run made, and what it said of the part read.
    let simulate = |s: &mut Session, layer: u32| {
        let mark = s.notice_mark();
        let made = s.run("analysis.simulate", &json!({"layer": layer, "count": 1})).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("read for the view")).collect();
        (made["points"].as_u64().unwrap(), said)
    };
    // The layer read in place, its view holding part of it.
    let open = || {
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
        let layer = s.map().layers[0].id;
        let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 60.0, 40.0));
        rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
        let read = s.map().layer(layer).unwrap().dataset.features.len();
        assert!(read > 0 && read < 2500, "part of the layer is read: {read}");
        (s, layer, read)
    };
    // Before any view is drawn, as on the command line: no polygon is read, so no point is made,
    // and the run says so.
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let layer = s.map().layers[0].id;
    let (points, said) = simulate(&mut s, layer);
    assert_eq!(points, 0, "nothing is read before a view is drawn");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("only 0 of its 2500 features read for the view were analyzed") && said[0].contains("layer.loadAll"),
        "{said:?}"
    );
    let (mut s, layer, read) = open();
    let (points, said) = simulate(&mut s, layer);
    assert_eq!(points, read as u64, "a point in each polygon read for the view");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("streamedsimulation")
            && said[0].contains(&format!("only {read} of its 2500 features read for the view were analyzed"))
            && said[0].contains("layer.loadAll"),
        "{said:?}"
    );
    // A selection is of polygons the layer holds: the run is on all of them, and says nothing.
    s.map_mut().layer_mut(layer).unwrap().selection = vec![0];
    let (points, said) = simulate(&mut s, layer);
    assert_eq!((points, said.len()), (1, 0), "{said:?}");
    s.map_mut().layer_mut(layer).unwrap().selection.clear();
    // All of it read for the view, or loaded whole: nothing said.
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert_eq!(s.map().layer(layer).unwrap().dataset.features.len(), 2500);
    for loaded in [false, true] {
        if loaded {
            s.run("layer.loadAll", &json!({"layer": layer})).unwrap();
        }
        let (points, said) = simulate(&mut s, layer);
        assert_eq!((points, said.len()), (2500, 0), "loaded {loaded}: {said:?}");
    }
    // With a definition query the notice is the one for filtered rows, as Exploratory Analysis gives it.
    let (mut s, layer, _) = open();
    s.run("layer.definitionQuery", &json!({"layer": layer, "where": "i >= 0"})).unwrap();
    let (_, said) = simulate(&mut s, layer);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("read for the view were considered") && said[0].contains("layer.loadAll"), "{said:?}");
}

#[test]
fn a_refused_edit_of_a_streamed_layer_says_why() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let path = grid_fgb("refused", 20);
    let mut s = new_session(Project::default());
    let r = s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let streamed = r["layer"].as_u64().unwrap() as u32;
    // Its window read, as drawing does.
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let count = |s: &Session| s.map().layer(streamed).unwrap().dataset.features.len();
    let n = count(&s);
    assert!(n > 2, "{n}");
    let mut d = Dataset::new("other", GeometryType::Point, vec![]);
    d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let other = s.map_mut().add_dataset(d);
    // Refused up front (the streamed layer active), or undone after (another one active): either
    // way nothing changes, and the reason is said.
    for active in [streamed, other] {
        for (id, p) in [("edit.delete", json!(null)), ("edit.cut", json!(null)), ("edit.move", json!({"dx": 1000, "dy": 0}))] {
            s.active_layer = Some(active);
            s.map_mut().layer_mut(streamed).unwrap().selection = vec![0, 1];
            let mark = s.notice_mark();
            let e = s.run(id, &p).unwrap_err();
            assert!(e.contains("read in place"), "{id}: {e}");
            assert_eq!(
                rustgis_data::error::ErrorCode::from_message(&e),
                Some(rustgis_data::error::ErrorCode::LayerReadInPlace),
                "{id}: {e}"
            );
            assert_eq!(count(&s), n, "{id}");
            let said = s.notices_since(mark);
            assert!(said.iter().any(|x| x.error && x.text == e), "{id}: no notice");
            // Nothing that says it was done ("Deleted 2 features"): it was undone.
            assert!(said.iter().all(|x| x.error), "{id}: {said:?}");
        }
    }
    let _ = std::fs::remove_file(path);
}

/// Delete takes the features selected, whichever layer is active: a layer read in place that is
/// active, with nothing selected in it, doesn't stop the delete of another's (#5405).
#[test]
fn a_streamed_active_layer_does_not_stop_a_delete_in_another() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let path = grid_fgb("active", 20);
    let mut s = new_session(Project::default());
    let mut d = Dataset::new("other", GeometryType::Point, vec![]);
    d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let other = s.map_mut().add_dataset(d);
    let r = s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let streamed = r["layer"].as_u64().unwrap() as u32;
    s.active_layer = Some(streamed);
    s.map_mut().layer_mut(other).unwrap().selection = vec![0];
    assert_eq!(s.run("edit.delete", &Value::Null), Ok(json!({"deleted": 1})));
    assert!(s.map().layer(other).unwrap().dataset.features.is_empty());
    let _ = std::fs::remove_file(path);
}

/// Rotate, Scale and Flip leave points as they are, so points selected in a layer read in place
/// don't stop them, and lines selected there do (#6053).
#[test]
fn rotate_scale_and_flip_are_judged_by_what_they_change() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let line = || Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]);
    let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
    lines.push(Some(line()), vec![]);
    let line_path = std::env::temp_dir().join(format!("rustgis-engine-{}-lines.fgb", std::process::id()));
    rustgis_data::io::write_path(&lines, &line_path).unwrap();
    let points = grid_fgb("rotate-points", 20);
    let commands = [("edit.rotate", json!({"angle": 9})), ("edit.scale", json!({"factor": 2})), ("edit.flip", Value::Null)];
    for (path, stops) in [(&points, false), (&line_path, true)] {
        let mut s = new_session(Project::default());
        let other = s.map_mut().add_dataset(lines.clone());
        let r = s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
        let streamed = r["layer"].as_u64().unwrap() as u32;
        s.map_mut().editing.settings.enabled = true;
        // Its rows, as the map reads them.
        let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
        rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
        assert!(!s.map().layer(streamed).unwrap().dataset.features.is_empty());
        for (id, p) in &commands {
            s.map_mut().layer_mut(other).unwrap().selection = vec![0];
            s.map_mut().layer_mut(streamed).unwrap().selection = vec![0];
            s.active_layer = Some(other);
            let ran = s.run(id, p);
            assert_eq!(ran.as_ref().is_err_and(|e| e.contains("read in place")), stops, "{id}: {ran:?}");
            assert_eq!(ran.is_ok(), !stops, "{id}: {ran:?}");
        }
    }
    let _ = std::fs::remove_file(points);
    let _ = std::fs::remove_file(line_path);
}

#[test]
fn large_sources_stream_a_view_at_a_time() {
    let path = grid_fgb("big", 150);
    let mut s = new_session(Project::default());
    let r = s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    assert_eq!(r["streamed"], true, "{r}");
    let id = r["layer"].as_u64().unwrap() as u32;
    // A small view limit, to see sampling without a huge file.
    s.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap().limit = 5_000;
    let layer = |s: &Session| s.map().layer(id).unwrap().clone();
    assert!(layer(&s).is_streamed());
    // The whole extent, not the part read.
    assert!(layer(&s).extent().width() > 350.0);

    // The world: a spread sample, capped.
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    let png = rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert!(!png.is_empty());
    let l = layer(&s);
    let n = l.dataset.features.len();
    assert!(n > 2_000 && n <= 5_000, "{n}");
    assert!(l.source.as_ref().unwrap().sampled().is_some());
    assert!(l.dataset.features.iter().any(|f| f.geometry.as_ref().unwrap().extent().min_x > 150.0));

    // Zoomed in: exactly the features in view (padded), all of them.
    let small = rustgis_geom::Extent::new(10.0, 10.0, 14.0, 13.0);
    let v = view_of(&mut s, small);
    let lonlat = rustgis_engine::render::view_lonlat(s.map(), &v);
    let scale = s.map().scale();
    // Read in the background, as the screen does, then wait for it.
    let mut pending = s.map_mut().sync_sources(&lonlat, scale, false);
    let start = std::time::Instant::now();
    while pending && start.elapsed() < std::time::Duration::from_secs(30) {
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for streamed source reads
        pending = s.map_mut().sync_sources(&lonlat, scale, false);
    }
    assert!(!pending);
    let l = layer(&s);
    assert!(l.source.as_ref().unwrap().sampled().is_none());
    let w = l.source.as_ref().unwrap().window().unwrap().extent;
    let inside =
        |e: &rustgis_geom::Extent| l.dataset.features.iter().filter(|f| e.contains(f.geometry.as_ref().unwrap().extent().center())).count();
    assert_eq!(inside(&w), l.dataset.features.len());
    assert!(inside(&lonlat) > 0);

    // A selection survives the next read (by feature id).
    let ids: Vec<u64> = l.dataset.features.iter().take(3).map(|f| f.id).collect();
    s.map_mut().layer_mut(id).unwrap().selection = vec![0, 1, 2];
    let v = view_of(&mut s, rustgis_geom::Extent::new(-40.0, -40.0, 60.0, 60.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let l = layer(&s);
    let kept: Vec<u64> = l.selection.iter().map(|r| l.dataset.features[*r].id).collect();
    assert!(kept.iter().all(|k| ids.contains(k)) && !kept.is_empty(), "{kept:?}");

    // Edits are refused; Load All Features brings them into memory.
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.active_layer = Some(id);
    let e = s.run("edit.delete", &json!({"layer": id})).unwrap_err();
    assert!(e.contains("read in place"), "{e}");
    let r = s.run("layer.loadAll", &json!({"layer": id})).unwrap();
    assert_eq!(r["features"], 22_500);
    let l = layer(&s);
    assert!(!l.is_streamed() && !l.dataset.windowed);
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    s.run("edit.delete", &json!({"layer": id})).unwrap();
    assert_eq!(layer(&s).dataset.features.len(), 22_499);
    let _ = std::fs::remove_file(path);
}

#[test]
fn web_shares_carry_every_feature_of_a_streamed_layer() {
    let path = grid_fgb("webshare", 50);
    let dir = std::env::temp_dir().join(format!("rustgis-webshare-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    // Only a corner is in view.
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 20.0, 20.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert!(s.map().layers[0].dataset.features.len() < 2500);
    let count = |zip: &std::path::Path, name: &str| -> usize {
        let z = rustgis_data::zip::read(&std::fs::read(zip).unwrap()).unwrap();
        let items = z.iter().find(|e| e.0 == name).unwrap();
        let v: Value = serde_json::from_slice(&items.1).unwrap();
        v["features"].as_array().unwrap().len()
    };
    let layer_zip = dir.join("layer.zip");
    s.run("share.webLayer", &json!({"layer": "webshare", "path": layer_zip.display().to_string()})).unwrap();
    assert_eq!(count(&layer_zip, "collections/webshare/items.json"), 2500);
    let service_zip = dir.join("service.zip");
    s.run("share.geodataService", &json!({"path": service_zip.display().to_string()})).unwrap();
    assert_eq!(count(&service_zip, "collections/webshare/items.json"), 2500);
    // A scene from the corner view matches one made with every feature in hand.
    let scene = dir.join("scene.gltf");
    s.run("share.webScene", &json!({"path": scene.display().to_string()})).unwrap();
    let windowed = std::fs::read(&scene).unwrap();
    let all = s.map().layers[0].load_all().unwrap();
    s.map_mut().layers[0].dataset = all;
    s.run("share.webScene", &json!({"path": scene.display().to_string()})).unwrap();
    assert!(windowed == std::fs::read(&scene).unwrap(), "the scene depends on the view");
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_streamed_layer_whose_file_goes_away_shows_an_error_not_stale_features() {
    let path = grid_fgb("vanishing", 40);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 30.0, 30.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert!(!s.map().layers[0].dataset.features.is_empty());
    std::fs::remove_file(&path).unwrap();
    let v = view_of(&mut s, rustgis_geom::Extent::new(-150.0, -60.0, -120.0, -30.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let l = &s.map().layers[0];
    assert!(l.dataset.features.is_empty());
    assert!(l.source.as_ref().unwrap().error.is_some());
}

#[test]
fn area_review_classification_checks_only_kept_rows() {
    use rustgis_map::{
        color::Ramp,
        symbology::{Renderer, Symbol},
    };
    let (mut session, id) = area_review_fixture();
    let layer = session.map_mut().layer_mut(id).unwrap();
    layer.definition_query = Some("n = 1".into());
    let rows = layer.visible_rows();
    let base = Symbol::default_for(layer.geometry_type(), 0);
    assert!(Renderer::unique_by(&layer.dataset, &rows, "$area", Ramp::Harbour, base).is_ok());
    assert!(Renderer::unique_by(&layer.dataset, &[], "$area", Ramp::Harbour, base).is_err());
}

#[test]
fn area_review_project_notices_group_affected_layers() {
    let (mut session, id) = area_review_fixture();
    session.map_mut().layer_mut(id).unwrap().labels.default.by.text = Some("$area".into());
    let mut copy = session.map().layer(id).unwrap().dataset.clone();
    copy.name = "Second area".into();
    let second = session.map_mut().add_dataset(copy);
    session.map_mut().layer_mut(second).unwrap().labels.default.by.text = Some("$area".into());
    let opened = new_session(session.project.clone());
    let notes: Vec<_> = opened.notices.iter().filter(|n| n.text.contains("area is ambiguous")).collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].text.contains("2 ring(s) in 2 feature(s)") && notes[0].text.contains("2 layer(s)"));
}

#[test]
fn area_review_reports_retain_where_clauses_when_fitted() {
    let (mut session, _) = area_review_fixture();
    session.run("report.new", &json!({"layer":"Area review","name":"Area report"})).unwrap();
    session.project.reports[0].where_clause = "$area > 0".into();
    let text = String::from_utf8(rustgis_engine::cmd::report::report_file(&session, 0, false).unwrap()).unwrap();
    session.run("report.update", &json!({"report":0,"layer":"Area review"})).unwrap();
    assert_eq!(session.project.reports[0].where_clause, "$area > 0");
    session.run("report.open", &json!({"text":text})).unwrap();
    assert_eq!(session.project.reports[1].where_clause, "$area > 0");
    for index in 0..2 {
        let error = rustgis_engine::cmd::report::build(&session, index).unwrap_err();
        assert!(error.contains("1 ring(s) in 1 feature(s)"), "{error}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn area_review_repair_checks_retained_classification_fields() {
    use rustgis_map::{
        color::Ramp,
        symbology::{Renderer, Symbol},
    };
    let (mut session, id) = area_review_fixture();
    let layer = session.map_mut().layer_mut(id).unwrap();
    // Isolate the classification expression from the default label field's own schema check.
    layer.labels.default.field.clear();
    let mut metadata = layer.dataset.clone();
    metadata.features.truncate_rows(0);
    layer.renderer =
        Renderer::unique_by(&metadata, &[], "$area + n", Ramp::Harbour, Symbol::default_for(layer.geometry_type(), 0)).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-area-repair-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("old.fgb");
    let new = dir.join("new.fgb");
    std::fs::write(&old, rustgis_data::source::fgb::write(&layer.dataset).unwrap()).unwrap();
    let handle = rustgis_data::source::open_path(&old, None).unwrap();
    layer.source = Some(rustgis_map::source::SourceLayer::from_path(old.display().to_string(), None, handle));
    let mut replacement = layer.dataset.clone();
    replacement.fields.clear();
    replacement.features.edit_rows(|rows| {
        for feature in rows.iter_mut() {
            feature.attrs.clear();
        }
    });
    std::fs::write(&new, rustgis_data::source::fgb::write(&replacement).unwrap()).unwrap();
    let error = session.run("layer.repairSource", &json!({"layer":id,"path":new})).unwrap_err();
    assert!(error.contains("configured expression") && error.contains("no field named 'n'"), "{error}");
    std::fs::remove_dir_all(dir).ok();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn repair_source_refuses_a_filter_that_would_read_the_other_case_folded_field() {
    use rustgis_data::FieldType;
    let dir = std::env::temp_dir().join(format!("rustgis-fold-filter-{}", std::process::id()));
    let (mut session, id, data) = case_folded_fixture(&dir, FieldType::Integer);
    // `keep` reads the first field so named, `KEEP`.
    session.map_mut().layer_mut(id).unwrap().definition_query = Some("keep = 1".into());
    // The same fields in the same order are accepted.
    let same = dir.join("same.fgb");
    std::fs::write(&same, rustgis_data::source::fgb::write(&data).unwrap()).unwrap();
    session.run("layer.repairSource", &json!({"layer":id,"path":same})).unwrap();
    // Without `KEEP`, the filter would start reading `keep`.
    let mut without = data.clone();
    without.fields.remove(0);
    without.features.edit_rows(|rows| {
        for feature in rows.iter_mut() {
            feature.attrs.remove(0);
        }
    });
    let new = dir.join("without.fgb");
    std::fs::write(&new, rustgis_data::source::fgb::write(&without).unwrap()).unwrap();
    let error = session.run("layer.repairSource", &json!({"layer":id,"path":new})).unwrap_err();
    assert!(error.contains("`keep = 1`") && error.contains("`KEEP` becomes `keep`"), "{error}");
    std::fs::remove_dir_all(dir).ok();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn repair_source_checks_only_the_case_folded_field_a_name_reads() {
    use rustgis_data::FieldType;
    let dir = std::env::temp_dir().join(format!("rustgis-fold-type-{}", std::process::id()));
    let (mut session, id, data) = case_folded_fixture(&dir, FieldType::Integer);
    session.map_mut().layer_mut(id).unwrap().extrusion =
        Some(rustgis_map::effects::Extrusion { field: Some("KEEP".into()), ..Default::default() });
    // An identical copy keeps `KEEP` numeric: `keep` being text doesn't matter.
    let same = dir.join("same.fgb");
    std::fs::write(&same, rustgis_data::source::fgb::write(&data).unwrap()).unwrap();
    session.run("layer.repairSource", &json!({"layer":id,"path":same})).unwrap();
    // The field the name reads turning to text is still refused.
    let mut text = data.clone();
    text.fields[0].ty = FieldType::Text;
    text.features.edit_rows(|rows| {
        for feature in rows.iter_mut() {
            feature.attrs[0] = rustgis_data::Value::Text("1".into());
        }
    });
    let new = dir.join("text.fgb");
    std::fs::write(&new, rustgis_data::source::fgb::write(&text).unwrap()).unwrap();
    let error = session.run("layer.repairSource", &json!({"layer":id,"path":new})).unwrap_err();
    assert!(error.contains("field KEEP must remain numeric"), "{error}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn area_review_archive_constraints_refuse_ambiguous_restore() {
    use rustgis_map::design::{ArchiveEntry, AttributeRule, RuleKind};
    let (mut session, id) = area_review_fixture();
    let layer = session.map_mut().layer_mut(id).unwrap();
    let mut bad = layer.dataset.features[1].clone();
    let clean = layer.dataset.features[0].clone();
    bad.id = clean.id;
    layer.dataset.features.truncate_rows(1);
    layer.design.archive = Some(vec![ArchiveEntry { time: 10.0, id: clean.id, before: Some(bad), after: Some(clean.clone()) }]);
    layer.design.rules.push(AttributeRule {
        name: "area".into(),
        kind: RuleKind::Constraint,
        field: String::new(),
        expression: "$area > 0".into(),
    });
    let error = session.run("data.archiveRestore", &json!({"layer":id,"time":0})).unwrap_err();
    assert!(error.contains("area is ambiguous"), "{error}");
    assert_eq!(session.map().layer(id).unwrap().dataset.features[0], clean);
}

#[test]
fn area_review_streamed_display_reports_each_installed_window_once() {
    use std::sync::Arc;
    let (mut session, id) = area_review_fixture();
    let layer = session.map_mut().layer_mut(id).unwrap();
    let bytes = Arc::new(rustgis_data::source::fgb::write(&layer.dataset).unwrap());
    let handle = rustgis_data::source::open_shared("area.fgb", bytes.clone(), None).unwrap();
    layer.source = Some(rustgis_map::source::SourceLayer::from_bytes("area.fgb", bytes, None, handle));
    layer.dataset.features.truncate_rows(0);
    layer.labels.default.by.text = Some("$area".into());
    let mark = session.notice_mark();
    session.map_mut().sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
    session.notice_landed_rasters();
    session.notice_landed_rasters();
    let notices = session.notices_since(mark);
    assert_eq!(
        notices
            .iter()
            .filter(|notice| notice.text.contains("1 ring(s) in 1 feature(s)") && notice.text.contains("decoded features"))
            .count(),
        1,
        "{notices:?}"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn area_review_streamed_filters_keep_clean_features_and_report_unavailable_rows() {
    use std::sync::Arc;
    for limit in [0, 1] {
        let (mut session, id) = area_review_fixture();
        let layer = session.map_mut().layer_mut(id).unwrap();
        let bytes = Arc::new(rustgis_data::source::fgb::write(&layer.dataset).unwrap());
        let handle = rustgis_data::source::open_shared("area.fgb", bytes.clone(), None).unwrap();
        let mut source = rustgis_map::source::SourceLayer::from_bytes("area.fgb", bytes, None, handle);
        source.limit = limit;
        layer.source = Some(source);
        layer.dataset.features.truncate_rows(0);
        layer.definition_query = Some("n = 1 AND $area > 0".into());
        let mark = session.notice_mark();
        let view = rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0);
        let mut pending = true;
        for _ in 0..1000 {
            pending = session.map_mut().sync_sources(&view, 1000.0, false);
            session.notice_landed_rasters();
            if !pending {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for streamed filtered features
        }
        assert!(!pending);
        let layer = session.map().layer(id).unwrap();
        assert_eq!(layer.visible_rows().iter().filter(|visible| **visible).count(), 1, "limit={limit}");
        assert!(layer.source.as_ref().unwrap().error.is_none());
        session.notice_landed_rasters();
        let notes = session.notices_since(mark);
        assert_eq!(
            notes.iter().filter(|notice| notice.text.contains("1 ring(s) in 1 feature(s)") && notice.text.contains("decoded")).count(),
            1,
            "{notes:?}"
        );
        // Full exports still refuse an unusable area query rather than losing rows in a copy.
        session.map_mut().sync_sources(&view, 1000.0, true);
        assert!(
            session
                .map()
                .layer(id)
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .error
                .as_ref()
                .is_some_and(|error| error.contains("area is ambiguous"))
        );
    }
}

/// On a GeoParquet read in place, with a view of part of the file, a label and colour set by hand
/// on the view's classes stay when Manual closes them at the file's range, and only while the
/// inner bounds stay; the notice of the view is for a view that isn't the whole source (#2497).
#[test]
fn hand_edits_and_the_notice_on_a_geoparquet_read_in_place_follow_the_view() {
    use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_map::source::{PostgisOrigin, SourceLayer};
    // A source that counts its features as told.
    struct Says(SourceInfo);
    impl FeatureSource for Says {
        fn info(&self) -> &SourceInfo {
            &self.0
        }
        fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
            Ok(Batch::default())
        }
    }
    let mut ds = Dataset::new("buildings", GeometryType::Point, vec![Field::new("height", FieldType::Double)]);
    for h in 1..=40 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(h), 0.0))), vec![V::Float(f64::from(h))]);
    }
    let dir = std::env::temp_dir().join(format!("rustgis-hand-edits-in-view-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("buildings.parquet");
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let mut s = new_session(Project::default());
    let id =
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
    let run = |s: &mut Session, mut p: Value| {
        p["layer"] = json!(id);
        p["type"] = json!("graduated");
        p["field"] = json!("height");
        let mark = s.notice_mark();
        s.run("layer.symbology", &p).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("of the view read so far")).count()
    };
    let red = rustgis_map::Rgba::rgb(255, 0, 0);
    let legend = |s: &Session| s.map().layer(id).unwrap().renderer.legend();
    let kept = |s: &Session| {
        legend(s).iter().enumerate().filter(|(_, c)| c.label == "Tall" || c.symbol.fill == red).map(|(i, _)| i).collect::<Vec<_>>()
    };
    // Both edits, on the class they were made on.
    let both = |s: &Session| legend(s)[1].label == "Tall" && legend(s)[1].symbol.fill == red;
    // Part of the file: three classes of the view's, the middle one edited by hand.
    let edited = |s: &mut Session| {
        run(s, json!({"type": "graduated", "breaks": [99]}));
        assert_eq!(run(s, json!({"method": "equalInterval", "classes": 3})), 1);
        s.run("layer.classStyle", &json!({"layer": id, "index": 1, "label": "Tall", "color": "#ff0000"})).unwrap();
        assert_eq!(kept(s), [1]);
        match &s.map().layer(id).unwrap().renderer {
            rustgis_map::Renderer::Graduated { breaks, .. } => breaks.clone(),
            r => panic!("{r:?}"),
        }
    };
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.5, -1.0, 3.5, 1.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert!(s.map().layer(id).unwrap().dataset.features.len() < 40);
    let b = edited(&mut s);
    run(&mut s, json!({"method": "manual"}));
    assert_eq!((kept(&s), both(&s), legend(&s)[2].label.ends_with("40")), (vec![1], true, true));
    // The same inner bounds, typed.
    edited(&mut s);
    run(&mut s, json!({"breaks": [b[0], b[1]]}));
    assert_eq!((kept(&s), both(&s)), (vec![1], true));
    // Other inner bounds, one fewer, one more, or a closing bound of one's own: none is kept.
    for other in [vec![b[0], b[1] + 1.0], vec![b[0]], vec![b[0], b[1], b[2]], vec![b[0], b[1], 50.0]] {
        edited(&mut s);
        run(&mut s, json!({"breaks": other}));
        assert!(kept(&s).is_empty(), "{other:?}: {:?}", kept(&s));
    }
    // Nor those of a class past the file's largest value, once its bound is taken out.
    run(&mut s, json!({"breaks": [5, 50]}));
    s.run("layer.classStyle", &json!({"layer": id, "index": 1, "label": "Tall", "color": "#ff0000"})).unwrap();
    run(&mut s, json!({"breaks": [5]}));
    assert!(kept(&s).is_empty());
    // Open classes a project saved before they closed at the file's range keep theirs too.
    edited(&mut s);
    let l = s.map_mut().layer_mut(id).unwrap();
    l.renderer = l.renderer.opened().unwrap();
    run(&mut s, json!({"method": "manual"}));
    assert_eq!((kept(&s), both(&s), legend(&s)[2].label.ends_with("40")), (vec![1], true, true));
    // Nor when the classes are worked out again from another view.
    edited(&mut s);
    let v = view_of(&mut s, rustgis_geom::Extent::new(-5.0, -5.0, 45.0, 5.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let l = s.map().layer(id).unwrap();
    assert_eq!((l.dataset.features.len(), l.feature_count()), (40, Some(40)));
    // The view now holds the whole source: nothing to say.
    let classes = json!({"method": "equalInterval", "classes": 3});
    assert_eq!(run(&mut s, classes.clone()), 0);
    assert!(kept(&s).is_empty());
    // The same 40 features of a source that doesn't count them, counts more, or whose count can
    // be an estimate (a database's): the notice stays.
    let source = s.map().layer(id).unwrap().source.as_ref().unwrap();
    let info = source.info().unwrap().clone();
    let says = |count| Box::new(Says(SourceInfo { count, ..info.clone() }));
    let origin = PostgisOrigin { database: "postgres:host=h".into(), table: "t".into(), family: None, crs: None };
    for (source, said) in [
        (SourceLayer::from_path("b.parquet", None, says(None)), 1),
        (SourceLayer::from_path("b.parquet", None, says(Some(41))), 1),
        (SourceLayer::from_postgis(origin, says(Some(40))), 1),
        (SourceLayer::from_path("b.parquet", None, says(Some(40))), 0),
    ] {
        s.map_mut().layer_mut(id).unwrap().source = Some(source);
        assert_eq!(run(&mut s, classes.clone()), said);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// On a GeoPackage read in place, the notice of a view that isn't the whole layer follows the rows
/// the file holds, not the count GDAL keeps in `gpkg_ogr_contents`, which an `INSERT OR REPLACE`
/// leaves high (#2898): 40 points, whose kept count says 40, 50 or 10, with the whole layer in
/// view or a quarter of it.
#[test]
fn the_notice_of_a_part_of_a_geopackage_follows_its_rows_not_its_kept_count() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    // Ten points on each of the parallels 0, 20, 40 and 60.
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..40 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i % 10), f64::from(i / 10 * 20)))), vec![V::Int(i64::from(i))]);
    }
    let dir = std::env::temp_dir().join(format!("rustgis-kept-count-notice-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let whole = rustgis_geom::Extent::new(-1.0, -5.0, 10.0, 65.0);
    let part = rustgis_geom::Extent::new(-1.0, -3.0, 10.0, 3.0);
    // The kept count, the view, the features it reads and whether the notice is said.
    let mut wrong = Vec::new();
    for (kept, view, read, said) in [
        (40, whole, 40, false),
        (40, part, 10, true),
        (50, whole, 40, false),
        (50, part, 10, true),
        (10, whole, 40, false),
        (10, part, 10, true),
    ] {
        let path = dir.join(format!("pts-{kept}-{read}.gpkg"));
        rustgis_data::io::write_path(&ds, &path).unwrap();
        // The count and the two triggers GDAL keeps it with.
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(&format!(
                "CREATE TABLE IF NOT EXISTS gpkg_ogr_contents (table_name TEXT NOT NULL PRIMARY KEY, feature_count INTEGER DEFAULT NULL);
                 INSERT OR REPLACE INTO gpkg_ogr_contents VALUES ('pts', {kept});
                 CREATE TRIGGER IF NOT EXISTS \"trigger_insert_feature_count_pts\" AFTER INSERT ON \"pts\" BEGIN UPDATE gpkg_ogr_contents
                   SET feature_count = feature_count + 1 WHERE lower(table_name) = lower('pts'); END;
                 CREATE TRIGGER IF NOT EXISTS \"trigger_delete_feature_count_pts\" AFTER DELETE ON \"pts\" BEGIN UPDATE gpkg_ogr_contents
                   SET feature_count = feature_count - 1 WHERE lower(table_name) = lower('pts'); END;"
            ))
            .unwrap();
        let mut s = new_session(Project::default());
        let id =
            s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
        let l = s.map().layer(id).unwrap();
        assert!(l.is_streamed() && l.source.as_ref().and_then(|src| src.exact_count()) == Some(kept), "{kept}");
        let v = view_of(&mut s, view);
        rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), read, "{kept}");
        let mark = s.notice_mark();
        s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "n", "classes": 3})).unwrap();
        let notices: Vec<_> =
            s.notices_since(mark).iter().filter(|n| n.text.contains("of the view read so far")).map(|n| n.text.clone()).collect();
        if notices.len() != usize::from(said) {
            wrong.push(format!("kept {kept}, {read} read: {notices:?}"));
        }
    }
    let _ = std::fs::remove_dir_all(dir);
    assert!(wrong.is_empty(), "{wrong:#?}");
}
