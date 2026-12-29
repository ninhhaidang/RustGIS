//! Tests for `layer.addSql` read-ahead preparation, cancellation, and task/script orchestration (#4846).
#![cfg(not(target_arch = "wasm32"))]

use rustgis_analysis::control::Control;
use serde_json::json;

use crate::cmd::reads::{read_ahead, read_land};
use crate::{Project, Session};

const SAMPLE_SQL: &str = "SELECT ST_Point(1, 2) AS geom, 1 AS id";
const OTHER_SQL: &str = "SELECT ST_Point(9, 8) AS geom, 2 AS id";

/// `layer.addSql` declares a read-ahead worker for direct queries, leaves `"ran"` (SQL pane)
/// inline, and stops cleanly on Cancel before launching DuckDB (#4846).
#[test]
fn add_sql_read_ahead_prepares_and_stops_on_cancel() {
    let mut s = Session::new(Project::default());
    let params = json!({"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false});
    let ahead = read_ahead(&mut s, "layer.addSql", &params).unwrap();
    assert!(ahead.reads(), "layer.addSql without ran must prepare background work");

    let control = Control::cancelled_once_started();
    let err = ahead.run(&control).err().expect("cancelled layer.addSql must fail");
    assert!(err.contains("cancelled"), "{err}");
    assert!(control.looked() > 0, "layer.addSql must check Cancel");
    assert!(s.map().layers.is_empty(), "cancelled layer.addSql must not mutate map");

    // SQL pane results (`ran`) already ran off the frame: `read_ahead` must keep them inline.
    let ran_params = json!({"sql": SAMPLE_SQL, "name": "SqlPts", "ran": 1});
    let ran_ahead = read_ahead(&mut s, "layer.addSql", &ran_params).unwrap();
    assert!(!ran_ahead.reads(), "layer.addSql with ran must stay on the SQL pane path");
}

/// Tasks (`task.run`) and scripts (`script.run`) containing `layer.addSql` prepare off the
/// window thread, stop cleanly on Cancel, and land the same layer as running `layer.addSql`
/// directly in step order inside a single Undo group (#4846).
#[test]
fn add_sql_in_task_and_script_prepares_and_lands_in_step_order() {
    // 1. Task with `layer.addSql` followed by `layer.rename` (and preceded by a non-file step).
    let mut s = Session::new(Project::default());
    s.run(
        "task.new",
        &json!({
            "name": "SqlTask",
            "steps": [
                {"title": "Seed", "command": "layer.template", "params": {"template": "points", "name": "Seed"}},
                {"title": "Query", "command": "layer.addSql", "params": {"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false}},
                {"title": "Rename", "command": "layer.rename", "params": {"layer": "SqlPts", "name": "RenamedSql"}}
            ]
        }),
    )
    .unwrap();
    let task_params = json!({"task": "SqlTask"});
    let ahead = read_ahead(&mut s, "task.run", &task_params).unwrap();
    assert!(ahead.reads(), "task.run containing layer.addSql must prepare background work");
    let control = Control::cancelled_once_started();
    let err = ahead.run(&control).err().expect("cancelled task.run must fail");
    assert!(err.contains("cancelled"), "{err}");
    assert!(control.looked() > 0, "task.run must check Cancel");
    assert!(s.map().layers.is_empty(), "cancelled task must not change layers");

    // Single-step task run of the `layer.addSql` step also prepares background work.
    let single = read_ahead(&mut s, "task.run", &json!({"task": "SqlTask", "step": 1})).unwrap();
    assert!(single.reads(), "single-step task.run of layer.addSql must prepare background work");
    // Single-step task run of a non-SQL step needs no worker.
    let seed_only = read_ahead(&mut s, "task.run", &json!({"task": "SqlTask", "step": 0})).unwrap();
    assert!(!seed_only.reads(), "single-step task.run without layer.addSql needs no worker");

    // 2. Script starting with `layer.addSql` followed by `layer.rename`.
    let script_first = format!(
        "layer.addSql {}\nlayer.rename {{\"layer\":\"SqlPts\",\"name\":\"RenamedSql\"}}",
        json!({"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false})
    );
    let ahead = read_ahead(&mut s, "script.run", &json!({"script": script_first})).unwrap();
    assert!(ahead.reads(), "script starting with layer.addSql must prepare background work");
    let control = Control::cancelled_once_started();
    let err = ahead.run(&control).err().expect("cancelled script.run must fail");
    assert!(err.contains("cancelled"), "{err}");
    assert!(control.looked() > 0, "script.run must check Cancel");

    // 3. Script where a non-copy step (`layer.template`) precedes `layer.addSql`.
    let script_after = format!(
        "layer.template {{\"template\":\"points\",\"name\":\"Seed\"}}\nlayer.addSql {}\nlayer.rename {{\"layer\":\"SqlPts\",\"name\":\"RenamedSql\"}}",
        json!({"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false})
    );
    let ahead = read_ahead(&mut s, "script.run", &json!({"script": script_after})).unwrap();
    assert!(ahead.reads(), "script with layer.addSql after a non-copy step must prepare background work");
    let control = Control::cancelled_once_started();
    let err = ahead.run(&control).err().expect("cancelled trailing-SQL script must fail");
    assert!(err.contains("cancelled"), "{err}");
    assert!(control.looked() > 0, "trailing-SQL script must check Cancel");

    // Full DuckDB execution parity check when DuckDB is installed.
    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        return;
    }

    let mut direct = Session::new(Project::default());
    direct.run("layer.addSql", &json!({"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false})).unwrap();
    direct.run("layer.rename", &json!({"layer": "SqlPts", "name": "RenamedSql"})).unwrap();
    let expected = direct.map().layer_by_name("RenamedSql").unwrap().dataset.clone();

    // Direct `layer.addSql` via read_ahead + read_land.
    let mut via_direct_ahead = Session::new(Project::default());
    let read = read_ahead(&mut via_direct_ahead, "layer.addSql", &json!({"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false}))
        .unwrap()
        .run(&Control::stoppable())
        .unwrap();
    read_land(&mut via_direct_ahead, read).unwrap();
    via_direct_ahead.run("layer.rename", &json!({"layer": "SqlPts", "name": "RenamedSql"})).unwrap();
    assert_eq!(via_direct_ahead.map().layer_by_name("RenamedSql").unwrap().dataset.features, expected.features);

    // Task via read_ahead + read_land: lands in step order in one Undo step.
    let depth_before = s.undo_depth();
    let read = read_ahead(&mut s, "task.run", &task_params).unwrap().run(&Control::stoppable()).unwrap();
    read_land(&mut s, read).unwrap();
    assert_eq!(s.undo_depth(), depth_before + 1, "task.run must be one Undo step");
    assert!(s.map().layer_by_name("Seed").is_some());
    assert!(s.map().layer_by_name("SqlPts").is_none());
    assert_eq!(s.map().layer_by_name("RenamedSql").unwrap().dataset.features, expected.features);
    assert!(s.undo());
    assert!(s.map().layers.is_empty(), "undo must roll back the whole task");

    // Script (leading `layer.addSql`) via read_ahead + read_land.
    let mut s_script = Session::new(Project::default());
    let read = read_ahead(&mut s_script, "script.run", &json!({"script": script_first})).unwrap().run(&Control::stoppable()).unwrap();
    read_land(&mut s_script, read).unwrap();
    assert_eq!(s_script.undo_depth(), 1, "script.run must be one Undo step");
    assert_eq!(s_script.map().layer_by_name("RenamedSql").unwrap().dataset.features, expected.features);

    // Script (trailing `layer.addSql` after `layer.template`) via read_ahead + read_land.
    let mut s_after = Session::new(Project::default());
    let read = read_ahead(&mut s_after, "script.run", &json!({"script": script_after})).unwrap().run(&Control::stoppable()).unwrap();
    read_land(&mut s_after, read).unwrap();
    assert_eq!(s_after.undo_depth(), 1, "script.run must be one Undo step");
    assert!(s_after.map().layer_by_name("Seed").is_some());
    assert_eq!(s_after.map().layer_by_name("RenamedSql").unwrap().dataset.features, expected.features);

    // Mismatch test: if the task's SQL changes between prepare and land, landing refuses rather
    // than running DuckDB synchronously on the window thread.
    let mut mismatch = Session::new(Project::default());
    mismatch
        .run(
            "task.new",
            &json!({
                "name": "Mutated",
                "steps": [{"title": "Query", "command": "layer.addSql", "params": {"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false}}]
            }),
        )
        .unwrap();
    let prepared = read_ahead(&mut mismatch, "task.run", &json!({"task": "Mutated"})).unwrap().run(&Control::stoppable()).unwrap();
    mismatch.run("task.remove", &json!({"task": "Mutated"})).unwrap();
    mismatch
        .run(
            "task.new",
            &json!({
                "name": "Mutated",
                "steps": [{"title": "Query", "command": "layer.addSql", "params": {"sql": OTHER_SQL, "name": "SqlPts", "stream": false}}]
            }),
        )
        .unwrap();
    let err = read_land(&mut mismatch, prepared).unwrap_err();
    assert!(err.contains("changed since it was prepared"), "mismatched task SQL must refuse: {err}");
    assert!(mismatch.map().layers.is_empty(), "refused task must not add layers");

    // Script copy-ahead replay with `layer.addSql` followed by `analysis.route` shares the
    // worker-created `Features` allocation so `RouteInput::same` succeeds on replay.
    let mut s_route = Session::new(Project::default());
    let route_sql = "SELECT ST_MakeLine(ST_Point(0, 0), ST_Point(1, 0)) AS geom, 1 AS id";
    let route_script = format!(
        "layer.addSql {}\nanalysis.route {{\"layer\":\"Roads\",\"from\":[0,0],\"to\":[1,0],\"name\":\"Path\"}}",
        json!({"sql": route_sql, "name": "Roads", "stream": false})
    );
    let read = read_ahead(&mut s_route, "script.run", &json!({"script": route_script})).unwrap().run(&Control::stoppable()).unwrap();
    read_land(&mut s_route, read).unwrap();
    assert!(s_route.map().layer_by_name("Roads").is_some(), "SQL roads layer must land");
    assert!(s_route.map().layer_by_name("Path").is_some(), "analysis.route after layer.addSql must land");

    // Same script starting from a nonempty Engineering map: geographic `layer.addSql` creates a
    // new map on both worker and live replay, and map binding lets `analysis.route` land there.
    let mut s_eng = Session::new(Project::default());
    let mut eng = rustgis_data::Dataset::new("Drawing", rustgis_data::GeometryType::Point, vec![]);
    eng.held_in = rustgis_data::raster::Crs::Engineering;
    eng.crs = Some(rustgis_data::raster::Crs::Engineering);
    eng.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), vec![]);
    s_eng.map_mut().add_dataset(eng);
    let read = read_ahead(&mut s_eng, "script.run", &json!({"script": route_script})).unwrap().run(&Control::stoppable()).unwrap();
    read_land(&mut s_eng, read).unwrap();
    assert!(s_eng.map().layer_by_name("Roads").is_some(), "SQL roads layer must land on new geographic map");
    assert!(s_eng.map().layer_by_name("Path").is_some(), "analysis.route must land on bound geographic map");
}

/// A task whose tools run on a copy keeps its queries by step, whatever stops the copy: the copy's
/// own run of one, and those it never reached (#5670).
#[test]
fn add_sql_of_a_task_with_tools_is_kept_by_step() {
    let points = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1.0, 2.0]}}]}"#;
    let buffer = |input: &str| json!({"title": "Buffer", "command": "gp.run", "params": {"tool": "buffer", "params": {"input": input, "distance": 1000}}});
    let query = json!({"title": "Query", "command": "layer.addSql", "params": {"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false}});
    let seed = json!({"title": "Seed", "command": "layer.template", "params": {"template": "points", "name": "Seed"}});
    for (name, steps, kept) in [
        // The copy stops at the template, before the query.
        ("stopped", vec![buffer("Pts"), seed, query.clone()], 2),
        // The copy fails at its first step.
        ("failed", vec![buffer("Nothing"), query.clone()], 1),
        // The copy runs the query itself, succeeding only where DuckDB is installed.
        ("ran", vec![buffer("Pts"), query.clone()], 1),
    ] {
        let mut s = Session::new(Project::default());
        s.run("layer.addDataText", &json!({"fileName": "Pts.geojson", "text": points})).unwrap();
        s.run("task.new", &json!({"name": name, "steps": steps})).unwrap();
        let read = read_ahead(&mut s, "task.run", &json!({"task": name})).unwrap().run(&Control::stoppable()).unwrap();
        let ran = crate::cmd::reads::prepared::<crate::cmd::gp::RanAheads>(&read).expect("run on a copy");
        assert_eq!(ran.sql_steps.iter().map(|(step, _)| *step).collect::<Vec<_>>(), [kept], "{name}");
    }

    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        return;
    }
    // A layer a tool reads changes before the run lands: the tools run again, the query doesn't.
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "Pts.geojson", "text": points})).unwrap();
    s.run("task.new", &json!({"name": "Both", "steps": [buffer("Pts"), query.clone(), buffer("SqlPts")]})).unwrap();
    for changed in [false, true] {
        let taken = s.tools_taken;
        let read = read_ahead(&mut s, "task.run", &json!({"task": "Both"})).unwrap().run(&Control::stoppable()).unwrap();
        let ran = crate::cmd::reads::prepared::<crate::cmd::gp::RanAheads>(&read).expect("run on a copy");
        let rows = ran.sql_steps[0].1.materialized_allocation_key(0).expect("materialized");
        if changed {
            let pts = s.map().layer_by_name("Pts").unwrap().id;
            s.run("select.all", &json!({"layer": pts})).unwrap();
        }
        read_land(&mut s, read).unwrap();
        assert_eq!(s.tools_taken - taken, if changed { 0 } else { 2 }, "changed: {changed}");
        let landed = s.map().layers.iter().rev().find(|l| l.name.starts_with("SqlPts") && !l.name.contains("buffer")).unwrap();
        assert!(landed.dataset.features.allocation_key().ptr_eq(&rows), "changed: {changed}: the query ran again");
        assert!(s.undo());
    }

    // The queries the copy runs count toward the budget for them (#5201).
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "Pts.geojson", "text": points})).unwrap();
    s.run("task.new", &json!({"name": "Capped", "steps": [buffer("Pts"), query.clone(), query]})).unwrap();
    let read = crate::cmd::workflows::with_sql_prepare_budget(1, || {
        read_ahead(&mut s, "task.run", &json!({"task": "Capped"})).unwrap().run(&Control::stoppable()).unwrap()
    });
    let err = read_land(&mut s, read).unwrap_err();
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&err), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded), "{err}");
    assert_eq!(s.map().layers.len(), 1, "a refused task adds nothing");
}

/// A replayed SQL read keeps its read-time name so a notice is renamed to the unique layer name.
#[test]
fn add_sql_copy_ahead_rewrites_a_notice_to_the_unique_layer_name() {
    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        return;
    }

    let rounded_sql = "SELECT ST_Point(3, 4) AS geom, CAST(90071992547409.93 AS DECIMAL(18, 2)) AS amount";
    let script = format!(
        "layer.addSql {}\nlayer.addSql {}",
        json!({"sql": SAMPLE_SQL, "name": "Query", "stream": false}),
        json!({"sql": rounded_sql, "name": "Query", "stream": false})
    );
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let read = read_ahead(&mut s, "script.run", &json!({"script": script})).unwrap().run(&Control::stoppable()).unwrap();
    read_land(&mut s, read).unwrap();

    assert!(s.map().layer_by_name("Query").is_some());
    assert!(s.map().layer_by_name("Query (2)").is_some());
    let rounded = s.notices_since(mark).iter().find(|n| n.text.contains("decimal column may be read rounded")).map(|n| n.text.as_str());
    assert_eq!(
        rounded,
        Some(
            "Query (2): 1 decimal column may be read rounded ('amount'): a number field holds whole numbers exactly only up to 2^53 (9007199254740992), before the decimal point is placed"
        )
    );
}

/// Offline test (runs even without the `duckdb` binary installed) verifying that a prepared
/// `layer.addSql` result is consumed ONLY when both SQL and database (and CRS) match, and that a
/// mismatch is refused rather than running DuckDB on the window thread (#4846).
#[test]
fn add_sql_prepared_result_is_used_only_for_matching_sql_and_database() {
    use rustgis_data::source::{Family, duckdb, parquet};
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};

    let dir = std::env::temp_dir().join(format!("rustgis-add-sql-ahead-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pq = dir.join("prepared.parquet");
    let mut ds = Dataset::new("SqlPts", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Attr::Int(42)]);
    std::fs::write(&pq, parquet::write(&ds).unwrap()).unwrap();

    let output = duckdb::Output {
        parts: vec![duckdb::Part { path: pq.clone(), family: Family::Points, count: 1, zm_dropped: 0 }],
        skipped: 0,
        other_family: 0,
    };

    // 1. Exact SQL + database match consumes the prepared result without running DuckDB.
    let mut s = Session::new(Project::default());
    let prepared = crate::cmd::layer::PreparedSql::from_output_for_test(SAMPLE_SQL, None, None, output.clone());
    let res = crate::cmd::reads::taking(&mut s, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| {
        s.run("layer.addSql", &json!({"sql": SAMPLE_SQL, "name": "Matched", "stream": false}))
    })
    .unwrap();
    assert_eq!(res["features"], 1);
    let layer = s.map().layer_by_name("Matched").expect("layer added from prepared output");
    assert_eq!(layer.dataset.features.geometry(0).as_deref(), Some(&Geometry::Point(Coord::new(1.0, 2.0))));

    // 2. SQL mismatch must be refused rather than reusing stale output or running DuckDB inline.
    let mut s_sql = Session::new(Project::default());
    let prepared = crate::cmd::layer::PreparedSql::from_output_for_test(SAMPLE_SQL, None, None, output.clone());
    let err = crate::cmd::reads::taking(&mut s_sql, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| {
        s.run("layer.addSql", &json!({"sql": OTHER_SQL, "name": "Other", "stream": false}))
    })
    .unwrap_err();
    assert!(err.contains("changed since it was prepared"), "SQL mismatch must refuse: {err}");
    assert!(s_sql.map().layers.is_empty());

    // 3. Database mismatch must be refused rather than reusing stale output.
    let db_a = std::path::absolute(dir.join("a.duckdb")).unwrap().display().to_string();
    let db_b = std::path::absolute(dir.join("b.duckdb")).unwrap().display().to_string();
    let mut s_db = Session::new(Project::default());
    let prepared = crate::cmd::layer::PreparedSql::from_output_for_test(SAMPLE_SQL, Some(&db_a), None, output.clone());
    let err = crate::cmd::reads::taking(&mut s_db, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| {
        s.run("layer.addSql", &json!({"sql": SAMPLE_SQL, "database": db_b, "name": "WrongDb", "stream": false}))
    })
    .unwrap_err();
    assert!(err.contains("changed since it was prepared"), "database mismatch must refuse: {err}");
    assert!(s_db.map().layers.is_empty());

    // 4. Matching file database consumes the prepared result.
    let mut s_db_ok = Session::new(Project::default());
    let prepared = crate::cmd::layer::PreparedSql::from_output_for_test(SAMPLE_SQL, Some(&db_a), None, output.clone());
    let res = crate::cmd::reads::taking(&mut s_db_ok, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| {
        s.run("layer.addSql", &json!({"sql": SAMPLE_SQL, "database": db_a, "name": "RightDb", "stream": false}))
    })
    .unwrap();
    assert_eq!(res["features"], 1);
    assert!(s_db_ok.map().layer_by_name("RightDb").is_some());

    // 5. Script replay with prepared trailing SQL lands in step order in one Undo step offline.
    let mut s_script = Session::new(Project::default());
    let prepared = crate::cmd::layer::PreparedSql::from_output_for_test(SAMPLE_SQL, None, None, output.clone());
    let mut steps = std::collections::VecDeque::new();
    steps.push_back((2usize, prepared));
    let ran = crate::cmd::gp::RanAheads::from_sql_steps(steps);
    let script = format!(
        "layer.template {{\"template\":\"points\",\"name\":\"Seed\"}}\nlayer.addSql {}\nlayer.rename {{\"layer\":\"SqlPts\",\"name\":\"RenamedSql\"}}",
        json!({"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false})
    );
    crate::cmd::reads::taking(&mut s_script, "script.run", ran, |s| s.run("script.run", &json!({"script": script}))).unwrap();
    assert_eq!(s_script.undo_depth(), 1, "script must record one Undo step");
    assert!(s_script.map().layer_by_name("Seed").is_some());
    assert!(s_script.map().layer_by_name("SqlPts").is_none());
    let renamed = s_script.map().layer_by_name("RenamedSql").expect("step 3 renamed step 2's SQL layer");
    assert_eq!(renamed.dataset.features.geometry(0).as_deref(), Some(&Geometry::Point(Coord::new(1.0, 2.0))));
    assert!(s_script.undo());
    assert!(s_script.map().layers.is_empty());

    // 6. Task replay with prepared SQL lands in step order in one Undo step offline, and refuses
    // a stale prepared result if the task's SQL changed before landing.
    let mut s_task = Session::new(Project::default());
    s_task
        .run(
            "task.new",
            &json!({
                "name": "OfflineSqlTask",
                "steps": [
                    {"title": "Seed", "command": "layer.template", "params": {"template": "points", "name": "Seed"}},
                    {"title": "Query", "command": "layer.addSql", "params": {"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false}},
                    {"title": "Rename", "command": "layer.rename", "params": {"layer": "SqlPts", "name": "RenamedSql"}}
                ]
            }),
        )
        .unwrap();
    let depth_before = s_task.undo_depth();
    let original_steps: Vec<(usize, crate::project::TaskStep)> = s_task.project.tasks[0].steps.iter().cloned().enumerate().collect();
    let prepared = crate::cmd::layer::PreparedSql::from_output_for_test(SAMPLE_SQL, None, None, output.clone());
    let mut task_steps = std::collections::VecDeque::new();
    task_steps.push_back((1usize, prepared));
    crate::cmd::reads::taking(
        &mut s_task,
        "task.run",
        crate::cmd::items::PreparedTaskSql {
            task_name: "OfflineSqlTask".into(),
            selected_steps: original_steps.clone(),
            steps: task_steps,
        },
        |s| s.run("task.run", &json!({"task": "OfflineSqlTask"})),
    )
    .unwrap();
    assert_eq!(s_task.undo_depth(), depth_before + 1, "task must record one Undo step");
    assert!(s_task.map().layer_by_name("Seed").is_some());
    assert!(s_task.map().layer_by_name("SqlPts").is_none());
    let renamed = s_task.map().layer_by_name("RenamedSql").expect("step 3 renamed step 2's SQL layer");
    assert_eq!(renamed.dataset.features.geometry(0).as_deref(), Some(&Geometry::Point(Coord::new(1.0, 2.0))));
    assert!(s_task.undo());
    assert!(s_task.map().layers.is_empty());

    // Task mismatch (different non-SQL step with same name and same SQL step index): must refuse
    // before running any step so `WrongSeed` never executes.
    s_task.run("task.remove", &json!({"task": "OfflineSqlTask"})).unwrap();
    s_task
        .run(
            "task.new",
            &json!({
                "name": "OfflineSqlTask",
                "steps": [
                    {"title": "Seed", "command": "layer.template", "params": {"template": "points", "name": "WrongSeed"}},
                    {"title": "Query", "command": "layer.addSql", "params": {"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false}},
                    {"title": "Rename", "command": "layer.rename", "params": {"layer": "SqlPts", "name": "RenamedSql"}}
                ]
            }),
        )
        .unwrap();
    let prepared = crate::cmd::layer::PreparedSql::from_output_for_test(SAMPLE_SQL, None, None, output.clone());
    let mut task_steps = std::collections::VecDeque::new();
    task_steps.push_back((1usize, prepared));
    let err = crate::cmd::reads::taking(
        &mut s_task,
        "task.run",
        crate::cmd::items::PreparedTaskSql {
            task_name: "OfflineSqlTask".into(),
            selected_steps: original_steps.clone(),
            steps: task_steps,
        },
        |s| s.run("task.run", &json!({"task": "OfflineSqlTask"})),
    )
    .unwrap_err();
    assert!(err.contains("changed since it was prepared"), "mutated non-SQL step must refuse: {err}");
    assert!(s_task.map().layers.is_empty(), "WrongSeed must never run");

    // Task mismatch: prepared SQL for SAMPLE_SQL is refused when step 1 asks for OTHER_SQL, and
    // the transaction rolls back the earlier Seed step too.
    s_task.run("task.remove", &json!({"task": "OfflineSqlTask"})).unwrap();
    s_task
        .run(
            "task.new",
            &json!({
                "name": "OfflineSqlTask",
                "steps": [
                    {"title": "Seed", "command": "layer.template", "params": {"template": "points", "name": "Seed"}},
                    {"title": "Query", "command": "layer.addSql", "params": {"sql": OTHER_SQL, "name": "SqlPts", "stream": false}},
                    {"title": "Rename", "command": "layer.rename", "params": {"layer": "SqlPts", "name": "RenamedSql"}}
                ]
            }),
        )
        .unwrap();
    let prepared = crate::cmd::layer::PreparedSql::from_output_for_test(SAMPLE_SQL, None, None, output);
    let mut task_steps = std::collections::VecDeque::new();
    task_steps.push_back((1usize, prepared));
    let err = crate::cmd::reads::taking(
        &mut s_task,
        "task.run",
        crate::cmd::items::PreparedTaskSql { task_name: "OfflineSqlTask".into(), selected_steps: original_steps, steps: task_steps },
        |s| s.run("task.run", &json!({"task": "OfflineSqlTask"})),
    )
    .unwrap_err();
    assert!(err.contains("changed since it was prepared"), "mismatched task SQL must refuse: {err}");
    assert!(s_task.map().layers.is_empty(), "failed task must roll back Seed step too");

    // 7. Default/null `task.run` pins the selected task at capture so deleting it before landing
    // rejects instead of running a different task.
    let mut s_pin = Session::new(Project::default());
    s_pin
        .run(
            "task.new",
            &json!({
                "name": "First",
                "steps": [{"title": "Seed", "command": "layer.template", "params": {"template": "points", "name": "WrongTask"}}]
            }),
        )
        .unwrap();
    s_pin
        .run(
            "task.new",
            &json!({
                "name": "Last",
                "steps": [{"title": "Seed", "command": "layer.template", "params": {"template": "points", "name": "RightTask"}}]
            }),
        )
        .unwrap();
    let pinned = read_ahead(&mut s_pin, "task.run", &serde_json::Value::Null).unwrap().run(&Control::stoppable()).unwrap();
    s_pin.run("task.remove", &json!({"task": "Last"})).unwrap();
    let err = read_land(&mut s_pin, pinned).unwrap_err();
    assert!(err.contains("no task 'Last'"), "removed default task must not fall back to First: {err}");
    assert!(s_pin.map().layers.is_empty(), "First must never run when Last was pinned");

    // 8. `prepare_sql_steps` stops after the first failing query instead of running later ones.
    let bad_db = dir.join("missing.duckdb").display().to_string();
    let specs = vec![
        (0usize, crate::cmd::layer::sql_spec_from_params(&json!({"sql": SAMPLE_SQL, "database": bad_db})).unwrap()),
        (1usize, crate::cmd::layer::sql_spec_from_params(&json!({"sql": OTHER_SQL})).unwrap()),
    ];
    let prepared_many = crate::cmd::workflows::prepare_sql_steps(specs);
    assert_eq!(prepared_many.len(), 1, "must stop preparing subsequent SQL steps after the first error");
    assert!(prepared_many[0].1.is_err());

    // 9. `with_local_passwords` preserves remembered passwords across ordered worker queries
    // without mutating the session's global password cache.
    let dsn = format!("host=127.0.0.1 dbname=local_pw_test_{}", std::process::id());
    assert!(!duckdb::has_password(&dsn));
    duckdb::with_local_passwords(|| {
        assert!(duckdb::has_local_passwords());
        duckdb::remember_password(&dsn, "s3cr3t");
        assert!(duckdb::has_password(&dsn));
    });
    assert!(!duckdb::has_password(&dsn), "worker-local password must not leak globally");

    // 10. A script whose copy-ahead prefix fails must not prepare trailing `layer.addSql` lines.
    let mut s_fail_prefix = Session::new(Project::default());
    let failing_script = format!(
        "layer.rename {{\"layer\":\"NoSuchLayer\",\"name\":\"X\"}}\nlayer.template {{\"template\":\"points\",\"name\":\"Seed\"}}\nlayer.addSql {}",
        json!({"sql": SAMPLE_SQL, "name": "Unreachable", "stream": false})
    );
    let read =
        read_ahead(&mut s_fail_prefix, "script.run", &json!({"script": failing_script})).unwrap().run(&Control::stoppable()).unwrap();
    let ran = crate::cmd::reads::prepared::<crate::cmd::gp::RanAheads>(&read).expect("script prepared RanAheads");
    assert!(ran.sql_steps.is_empty(), "trailing SQL must not run when the copy prefix failed");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Non-streamed `layer.addSql` parts (`"stream": false`, or default small results) are materialized
/// on the background worker and moved into landing via `replayed_dataset` without re-reading rows
/// on the window thread — directly, in `task.run`, and in trailing `script.run` (#5201).
#[test]
fn add_sql_background_materializes_non_streamed_before_landing() {
    use rustgis_data::source::{Family, duckdb, parquet};
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};

    let dir = std::env::temp_dir().join(format!("rustgis-add-sql-mat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let pq_pt = dir.join("pts.parquet");
    let mut ds_pt = Dataset::new("SqlPts", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    ds_pt.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Attr::Int(1)]);
    std::fs::write(&pq_pt, parquet::write(&ds_pt).unwrap()).unwrap();

    let pq_poly = dir.join("polys.parquet");
    let mut ds_poly = Dataset::new("SqlPolys", GeometryType::Polygon, vec![Field::new("id", FieldType::Integer)]);
    ds_poly.push(
        Some(Geometry::Polygon(vec![vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)]]])),
        vec![Attr::Int(2)],
    );
    std::fs::write(&pq_poly, parquet::write(&ds_poly).unwrap()).unwrap();

    let single_output = duckdb::Output {
        parts: vec![duckdb::Part { path: pq_pt.clone(), family: Family::Points, count: 1, zm_dropped: 0 }],
        skipped: 0,
        other_family: 0,
    };

    // 1. Direct `"stream": false` offline: prepared result carries the materialized dataset before
    // landing, and landing reuses the exact same `Arc<Table>` allocation (moved, not re-read/cloned).
    let params = json!({"sql": SAMPLE_SQL, "name": "SqlPts", "stream": false});
    let spec = crate::cmd::layer::sql_spec_from_params(&params).unwrap();
    let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, single_output.clone());
    assert_eq!(prepared.materialized_count(), 1, "non-streamed part must be materialized before landing");
    let prepared_key = prepared.materialized_allocation_key(0).expect("prepared part 0 must hold materialized features");
    let mut s = Session::new(Project::default());
    let res = crate::cmd::reads::taking(&mut s, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| s.run("layer.addSql", &params)).unwrap();
    assert_eq!(res["features"], 1);
    assert_eq!(res["streamed"], false);
    let layer = s.map().layer_by_name("SqlPts").expect("layer landed");
    assert!(!layer.is_streamed());
    assert!(
        layer.dataset.features.allocation_key().ptr_eq(&prepared_key),
        "landing must move the worker-materialized dataset without re-reading or cloning rows"
    );
    assert_eq!(layer.dataset.fields, ds_pt.fields);
    assert_eq!(layer.dataset.features.geometry(0).as_deref(), Some(&Geometry::Point(Coord::new(1.0, 2.0))));
    assert_eq!(layer.dataset.features.value(0, 0).to_owned(), Attr::Int(1));

    // 2. Mixed-geometry multi-part output (`[Points, Polygons]`): worker sorts by `bottom_first`
    // (`Polygons` then `Points`) so each materialized dataset lands in the right layer.
    let mixed_output = duckdb::Output {
        parts: vec![
            duckdb::Part { path: pq_pt.clone(), family: Family::Points, count: 1, zm_dropped: 0 },
            duckdb::Part { path: pq_poly.clone(), family: Family::Polygons, count: 1, zm_dropped: 0 },
        ],
        skipped: 0,
        other_family: 0,
    };
    let mixed_params = json!({"sql": SAMPLE_SQL, "name": "Mixed", "stream": false});
    let spec = crate::cmd::layer::sql_spec_from_params(&mixed_params).unwrap();
    let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, mixed_output);
    assert_eq!(prepared.materialized_count(), 2, "both non-streamed parts must be materialized before landing");
    let poly_key = prepared.materialized_allocation_key(0).expect("part 0 (Polygons) materialized");
    let pt_key = prepared.materialized_allocation_key(1).expect("part 1 (Points) materialized");
    let mut s_mixed = Session::new(Project::default());
    crate::cmd::reads::taking(&mut s_mixed, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| s.run("layer.addSql", &mixed_params)).unwrap();
    let landed_poly = s_mixed.map().layer_by_name("Mixed (polygons)").expect("polygons layer");
    let landed_pt = s_mixed.map().layer_by_name("Mixed (points)").expect("points layer");
    assert!(landed_poly.dataset.features.allocation_key().ptr_eq(&poly_key));
    assert!(landed_pt.dataset.features.allocation_key().ptr_eq(&pt_key));
    assert_eq!(landed_poly.dataset.features.value(0, 0).to_owned(), Attr::Int(2));
    assert_eq!(landed_pt.dataset.features.value(0, 0).to_owned(), Attr::Int(1));

    // 3. `task.run` with `"stream": false` offline: lands the pre-materialized dataset directly.
    let mut s_task = Session::new(Project::default());
    s_task
        .run(
            "task.new",
            &json!({
                "name": "MatTask",
                "steps": [{"title": "Query", "command": "layer.addSql", "params": params}]
            }),
        )
        .unwrap();
    let spec = crate::cmd::layer::sql_spec_from_params(&params).unwrap();
    let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, single_output.clone());
    let task_key = prepared.materialized_allocation_key(0).expect("task SQL part must be materialized");
    let mut task_steps = std::collections::VecDeque::new();
    task_steps.push_back((0usize, prepared));
    let selected_steps = s_task.project.tasks[0].steps.iter().cloned().enumerate().collect();
    crate::cmd::reads::taking(
        &mut s_task,
        "task.run",
        crate::cmd::items::PreparedTaskSql { task_name: "MatTask".into(), selected_steps, steps: task_steps },
        |s| s.run("task.run", &json!({"task": "MatTask"})),
    )
    .unwrap();
    assert!(
        s_task.map().layer_by_name("SqlPts").unwrap().dataset.features.allocation_key().ptr_eq(&task_key),
        "task.run landing must move the worker-materialized dataset"
    );

    // 4. Default (omitted `"stream"`) on a small result (`<= STREAM_ABOVE`) also materializes off
    // the window thread.
    let default_params = json!({"sql": SAMPLE_SQL, "name": "SmallDefault"});
    let spec = crate::cmd::layer::sql_spec_from_params(&default_params).unwrap();
    let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, single_output);
    assert_eq!(prepared.materialized_count(), 1, "small default result must be materialized before landing");
    let default_key = prepared.materialized_allocation_key(0).expect("small default part materialized");
    let mut s_def = Session::new(Project::default());
    crate::cmd::reads::taking(&mut s_def, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| s.run("layer.addSql", &default_params)).unwrap();
    assert!(s_def.map().layer_by_name("SmallDefault").unwrap().dataset.features.allocation_key().ptr_eq(&default_key));

    // 5. Full DuckDB execution check when the `duckdb` binary is installed: direct `layer.addSql`,
    // `task.run`, and trailing `script.run` all materialize on the worker and move into landing.
    if rustgis_data::source::duckdb::test_runs().unwrap() {
        let mut s_live = Session::new(Project::default());
        let read = read_ahead(&mut s_live, "layer.addSql", &params).unwrap().run(&Control::stoppable()).unwrap();
        let live_prepared = crate::cmd::reads::prepared::<crate::cmd::layer::PreparedSql>(&read).expect("PreparedSql");
        assert_eq!(live_prepared.materialized_count(), 1, "live direct addSql must materialize on worker");
        let live_key = live_prepared.materialized_allocation_key(0).expect("live materialized features");
        read_land(&mut s_live, read).unwrap();
        let landed = s_live.map().layer_by_name("SqlPts").unwrap();
        assert!(landed.dataset.features.allocation_key().ptr_eq(&live_key));
        assert_eq!(landed.dataset.features.geometry(0).as_deref(), Some(&Geometry::Point(Coord::new(1.0, 2.0))));

        let mut s_live_task = Session::new(Project::default());
        s_live_task
            .run(
                "task.new",
                &json!({
                    "name": "LiveMatTask",
                    "steps": [{"title": "Query", "command": "layer.addSql", "params": params}]
                }),
            )
            .unwrap();
        let read = read_ahead(&mut s_live_task, "task.run", &json!({"task": "LiveMatTask"})).unwrap().run(&Control::stoppable()).unwrap();
        let task_prepared = crate::cmd::reads::prepared::<crate::cmd::items::PreparedTaskSql>(&read).expect("PreparedTaskSql");
        assert_eq!(task_prepared.steps[0].1.materialized_count(), 1, "live task.run SQL must materialize on worker");
        let task_live_key = task_prepared.steps[0].1.materialized_allocation_key(0).expect("live task materialized features");
        read_land(&mut s_live_task, read).unwrap();
        assert!(s_live_task.map().layer_by_name("SqlPts").unwrap().dataset.features.allocation_key().ptr_eq(&task_live_key));
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// A local Engineering CRS source is forced to materialize off the window thread even when its
/// count exceeds `STREAM_ABOVE` or `"stream": true` is requested, and landing reuses the
/// worker-materialized dataset without re-reading rows (#5201).
#[test]
fn add_sql_background_materializes_engineering_crs_before_landing() {
    use rustgis_data::raster::Crs;
    use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
    use rustgis_data::{Coord, Feature, Field, FieldType, Geometry, GeometryType, Value as Attr};

    struct EngineeringSource {
        info: SourceInfo,
    }

    impl FeatureSource for EngineeringSource {
        fn info(&self) -> &SourceInfo {
            &self.info
        }

        fn coord_crs(&self) -> Crs {
            Crs::Engineering
        }

        fn read(&self, _req: &Request) -> rustgis_data::Result<Batch> {
            Ok(Batch {
                features: vec![Feature::new(1, Some(Geometry::Point(Coord::new(100.0, 200.0))), vec![Attr::Int(7)])],
                matched: 1,
                complete: true,
                ..Batch::default()
            })
        }
    }

    let make_src = || EngineeringSource {
        info: SourceInfo {
            name: "EngSql".into(),
            format: "GeoParquet",
            geometry_type: GeometryType::Point,
            fields: vec![Field::new("id", FieldType::Integer)],
            extent: rustgis_geom::Extent::new(100.0, 200.0, 100.0, 200.0),
            // Large count that would stream in place if it were not a local Engineering CRS.
            count: Some(rustgis_map::source::STREAM_ABOVE + 1),
            crs: "ENGINEERING".into(),
            indexed: false,
            notes: {
                let mut notes = rustgis_data::loss::Notes::new();
                notes.push(rustgis_data::loss::Note::loss(
                    rustgis_data::loss::LossCode::AssumedEngineeringCrs,
                    "read as a local engineering system in metres",
                ));
                notes
            },
            zm_dropped: false,
            crs_block: None,
        },
    };

    for stream in [None, Some(true), Some(false)] {
        let src = make_src();
        let read = crate::cmd::layer::materialize_sql_source_for_test(&src, stream)
            .expect("local Engineering CRS source must materialize before landing")
            .expect("materialization succeeds");
        let key = read.0.features.allocation_key();
        assert_eq!(read.0.coord_crs(), Crs::Engineering);
        assert_eq!(read.0.features.len(), 1);

        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let mut q = json!({"name": "EngSql"});
        if let Some(st) = stream {
            q["stream"] = json!(st);
        }
        crate::cmd::layer::add_source_read(
            &mut s,
            &q,
            crate::cmd::layer::Origin::Path("eng.parquet"),
            Some(Box::new(src)),
            Some(Ok(read)),
            None,
        )
        .unwrap();
        let layer = s.map().layer_by_name("EngSql").expect("engineering layer landed");
        assert!(!layer.is_streamed());
        assert_eq!(layer.dataset.coord_crs(), Crs::Engineering);
        assert_eq!(s.map().projection, rustgis_map::Projection::Engineering);
        assert!(
            layer.dataset.features.allocation_key().ptr_eq(&key),
            "landing must move the pre-materialized Engineering dataset without re-reading rows"
        );
        assert_eq!(layer.dataset.features.geometry(0).as_deref(), Some(&Geometry::Point(Coord::new(100.0, 200.0))));
        assert_eq!(layer.dataset.features.value(0, 0).to_owned(), Attr::Int(7));
        assert!(
            s.notices_since(mark).iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::AssumedEngineeringCrs)
                && n.text.contains("EngSql: read as a local engineering system in metres")),
            "landing must preserve ReadReport LossCode notices from pre-materialized dataset: {:?}",
            s.notices_since(mark)
        );
    }
}

/// Streamed `layer.addSql` results (`"stream": true`) are NOT materialized on the background
/// worker and land streamed as before; changing `"stream"` between prepare and land is refused
/// instead of falling back to window-thread materialization (#5201).
#[test]
fn add_sql_background_keeps_streamed_result_unchanged() {
    use rustgis_data::source::{Family, duckdb, parquet};
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};

    let dir = std::env::temp_dir().join(format!("rustgis-add-sql-stream-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pq = dir.join("streamed.parquet");
    let mut ds = Dataset::new("StreamPts", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Attr::Int(1)]);
    std::fs::write(&pq, parquet::write(&ds).unwrap()).unwrap();

    let output = duckdb::Output {
        parts: vec![duckdb::Part { path: pq.clone(), family: Family::Points, count: 1, zm_dropped: 0 }],
        skipped: 0,
        other_family: 0,
    };

    let stream_params = json!({"sql": SAMPLE_SQL, "name": "StreamPts", "stream": true});
    let spec = crate::cmd::layer::sql_spec_from_params(&stream_params).unwrap();
    let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone());
    assert_eq!(prepared.materialized_count(), 0, "streamed result must not materialize rows on worker");

    let mut s = Session::new(Project::default());
    let res =
        crate::cmd::reads::taking(&mut s, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| s.run("layer.addSql", &stream_params)).unwrap();
    assert_eq!(res["streamed"], true);
    let layer = s.map().layer_by_name("StreamPts").expect("streamed layer landed");
    assert!(layer.is_streamed());
    assert_eq!(layer.feature_count(), Some(1));

    // Preparing with `"stream": true` and landing with `"stream": false` must refuse rather than
    // materializing rows on the window thread.
    let spec = crate::cmd::layer::sql_spec_from_params(&stream_params).unwrap();
    let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, output);
    let mut s_mismatch = Session::new(Project::default());
    let err = crate::cmd::reads::taking(&mut s_mismatch, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| {
        s.run("layer.addSql", &json!({"sql": SAMPLE_SQL, "name": "StreamPts", "stream": false}))
    })
    .unwrap_err();
    assert!(err.contains("changed since it was prepared"), "mismatched stream must refuse: {err}");
    assert!(s_mismatch.map().layers.is_empty());

    // Live DuckDB streamed check when installed.
    if rustgis_data::source::duckdb::test_runs().unwrap() {
        let mut s_live = Session::new(Project::default());
        let read = read_ahead(&mut s_live, "layer.addSql", &stream_params).unwrap().run(&Control::stoppable()).unwrap();
        let live_prepared = crate::cmd::reads::prepared::<crate::cmd::layer::PreparedSql>(&read).expect("PreparedSql");
        assert_eq!(live_prepared.materialized_count(), 0, "live streamed addSql must not materialize on worker");
        read_land(&mut s_live, read).unwrap();
        assert!(s_live.map().layer_by_name("StreamPts").unwrap().is_streamed());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Cancelling during background materialization of non-streamed SQL parts stops cleanly, drops
/// partially materialized datasets, removes fresh DuckDB output files, allows an immediate retry,
/// and leaves the session unchanged (#5201).
#[test]
fn add_sql_background_materialization_stops_on_cancel() {
    use rustgis_data::source::{Family, duckdb, parquet};
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};

    let dir = std::env::temp_dir().join(format!("rustgis-add-sql-cancel-mat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pq = dir.join("cancel.parquet");
    let mut ds = Dataset::new("CancelPts", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Attr::Int(1)]);
    let pq_bytes = parquet::write(&ds).unwrap();

    let output = duckdb::Output {
        parts: vec![duckdb::Part { path: pq.clone(), family: Family::Points, count: 1, zm_dropped: 0 }],
        skipped: 0,
        other_family: 0,
    };

    let params = json!({"sql": SAMPLE_SQL, "name": "CancelPts", "stream": false});
    let mut cancelled_checks = 0u64;
    let mut succeeded = false;
    for n in 1..256u64 {
        std::fs::write(&pq, &pq_bytes).unwrap();
        let spec = crate::cmd::layer::sql_spec_from_params(&params).unwrap();
        let control = Control::cancelled_at_look(n);
        let _guard = rustgis_analysis::control::install_progress(Some(control.clone()));
        let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone());
        drop(_guard);
        if control.is_cancelled() {
            assert!(prepared.is_err(), "cancel at check {n} must fail materialization");
            assert_eq!(prepared.materialized_count(), 0, "cancel at check {n} must drop datasets");
            assert!(!pq.exists(), "cancel at check {n} must remove fresh DuckDB output file");
            // Immediate retry (same run, no cancel) must succeed cleanly.
            std::fs::write(&pq, &pq_bytes).unwrap();
            let retry_spec = crate::cmd::layer::sql_spec_from_params(&params).unwrap();
            let _retry_guard = rustgis_analysis::control::install_progress(Some(Control::stoppable()));
            let retried = crate::cmd::layer::finish_sql_spec_for_test(retry_spec, output.clone());
            drop(_retry_guard);
            assert!(!retried.is_err(), "immediate retry after cancel at check {n} must succeed");
            assert_eq!(retried.materialized_count(), 1);
            let retry_key = retried.materialized_allocation_key(0).expect("retried dataset");
            let mut retry_session = Session::new(Project::default());
            crate::cmd::reads::taking(&mut retry_session, crate::cmd::layer::ADD_SQL_AHEAD, retried, |s| s.run("layer.addSql", &params))
                .unwrap();
            assert!(retry_session.map().layer_by_name("CancelPts").unwrap().dataset.features.allocation_key().ptr_eq(&retry_key));
            cancelled_checks += 1;
        } else {
            assert!(!prepared.is_err(), "uncancelled run after {cancelled_checks} checks must succeed");
            assert_eq!(prepared.materialized_count(), 1);
            assert!(pq.exists(), "uncancelled run must keep output file for landing");
            let key = prepared.materialized_allocation_key(0).expect("materialized dataset");
            let mut s = Session::new(Project::default());
            crate::cmd::reads::taking(&mut s, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| s.run("layer.addSql", &params)).unwrap();
            assert!(s.map().layer_by_name("CancelPts").unwrap().dataset.features.allocation_key().ptr_eq(&key));
            succeeded = true;
            break;
        }
    }
    assert!(cancelled_checks >= 2, "materialization must check Cancel before, during, and after reading: {cancelled_checks}");
    assert!(succeeded, "materialization must complete in fewer than 256 checks");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A non-cancellation worker open error is carried as that part's materialization error so landing
/// reports or skips it per existing single-/multi-part rules and never opens or materializes rows
/// for that part on the window thread (#5201).
#[test]
fn add_sql_worker_open_error_does_not_materialize_at_landing() {
    use rustgis_data::source::{Family, duckdb, parquet};
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};

    let dir = std::env::temp_dir().join(format!("rustgis-add-sql-open-err-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let pq_pt = dir.join("bad_pts.parquet");
    let mut ds_pt = Dataset::new("SqlPts", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    ds_pt.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Attr::Int(1)]);
    let valid_pt_bytes = parquet::write(&ds_pt).unwrap();

    let pq_poly = dir.join("good_polys.parquet");
    let mut ds_poly = Dataset::new("SqlPolys", GeometryType::Polygon, vec![Field::new("id", FieldType::Integer)]);
    ds_poly.push(
        Some(Geometry::Polygon(vec![vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)]]])),
        vec![Attr::Int(2)],
    );
    std::fs::write(&pq_poly, parquet::write(&ds_poly).unwrap()).unwrap();

    // 1. Single-part: corrupt during worker preparation, replaced with a valid Parquet before
    // landing. Landing must fail with the worker's open error and never materialize rows.
    std::fs::write(&pq_pt, b"not a parquet file").unwrap();
    let single_output = duckdb::Output {
        parts: vec![duckdb::Part { path: pq_pt.clone(), family: Family::Points, count: 1, zm_dropped: 0 }],
        skipped: 0,
        other_family: 0,
    };
    let single_params = json!({"sql": SAMPLE_SQL, "name": "BadSingle", "stream": false});
    let spec = crate::cmd::layer::sql_spec_from_params(&single_params).unwrap();
    let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, single_output);
    assert_eq!(prepared.materialized_count(), 0, "failed open must not count as materialized");
    std::fs::write(&pq_pt, &valid_pt_bytes).unwrap();
    let mut s_single = Session::new(Project::default());
    let err =
        crate::cmd::reads::taking(&mut s_single, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| s.run("layer.addSql", &single_params))
            .unwrap_err();
    assert!(!err.is_empty(), "single-part open error must be returned at landing");
    assert!(s_single.map().layers.is_empty(), "landing must not materialize rows for a part that failed to open on the worker");

    // 2. Multi-part (`[Points (corrupt), Polygons (valid)]`): replacing the corrupt file with a
    // valid Parquet before landing must still report the worker's error notice for the points part,
    // skip materializing it, and land the worker-materialized polygons part.
    std::fs::write(&pq_pt, b"not a parquet file").unwrap();
    let mixed_output = duckdb::Output {
        parts: vec![
            duckdb::Part { path: pq_pt.clone(), family: Family::Points, count: 1, zm_dropped: 0 },
            duckdb::Part { path: pq_poly.clone(), family: Family::Polygons, count: 1, zm_dropped: 0 },
        ],
        skipped: 0,
        other_family: 0,
    };
    let mixed_params = json!({"sql": SAMPLE_SQL, "name": "MixedErr", "stream": false});
    let spec = crate::cmd::layer::sql_spec_from_params(&mixed_params).unwrap();
    let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, mixed_output.clone());
    assert_eq!(prepared.materialized_count(), 1, "only the readable polygons part should materialize");
    let poly_key = prepared.materialized_allocation_key(0).expect("part 0 (Polygons) materialized");
    std::fs::write(&pq_pt, &valid_pt_bytes).unwrap();
    let mut s_mixed = Session::new(Project::default());
    let mark = s_mixed.notice_mark();
    crate::cmd::reads::taking(&mut s_mixed, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| s.run("layer.addSql", &mixed_params)).unwrap();
    let landed_poly = s_mixed.map().layer_by_name("MixedErr (polygons)").expect("valid polygons part must land");
    assert!(landed_poly.dataset.features.allocation_key().ptr_eq(&poly_key));
    assert!(s_mixed.map().layer_by_name("MixedErr (points)").is_none(), "failed points part must not be opened or materialized at landing");
    assert!(
        s_mixed.notices_since(mark).iter().any(|n| n.error && n.text.contains("MixedErr (points)")),
        "multi-part landing must notify the worker's open error for MixedErr (points): {:?}",
        s_mixed.notices_since(mark)
    );

    // 3. Multi-part when the corrupt file stays corrupt on disk: same error notice + good part lands.
    std::fs::write(&pq_pt, b"not a parquet file").unwrap();
    let spec = crate::cmd::layer::sql_spec_from_params(&mixed_params).unwrap();
    let prepared = crate::cmd::layer::finish_sql_spec_for_test(spec, mixed_output);
    let mut s_still_bad = Session::new(Project::default());
    let mark = s_still_bad.notice_mark();
    crate::cmd::reads::taking(&mut s_still_bad, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| s.run("layer.addSql", &mixed_params))
        .unwrap();
    assert!(s_still_bad.map().layer_by_name("MixedErr (polygons)").is_some());
    assert!(s_still_bad.map().layer_by_name("MixedErr (points)").is_none());
    assert!(s_still_bad.notices_since(mark).iter().any(|n| n.error && n.text.contains("MixedErr (points)")));

    let _ = std::fs::remove_dir_all(&dir);
}

/// Queued `layer.addSql` preparation bounds peak memory across steps: the check runs before each
/// step so the first step and the step that crosses the budget are still kept in full (admitted
/// materialized data can reach the budget plus one step), and once already-prepared non-streamed
/// datasets reach the preparation budget, the next non-streamed step is refused with
/// `MemoryBudgetExceeded` (naming `"stream": true` and filtering) instead of accumulating uncapped
/// datasets or falling back to window-thread materialization. Steps that fit within the budget, or
/// streamed steps, all prepare ahead and land cleanly (#5201).
#[test]
fn add_sql_prepare_steps_refuses_past_materialization_budget() {
    use rustgis_data::error::ErrorCode;
    let (dir, output, one_bytes) = make_sql_budget_fixture("main");

    let p1 = json!({"sql": SAMPLE_SQL, "name": "Q1", "stream": false});
    let p2 = json!({"sql": SAMPLE_SQL, "name": "Q2", "stream": false});
    let p3 = json!({"sql": SAMPLE_SQL, "name": "Q3", "stream": false});
    let p4 = json!({"sql": SAMPLE_SQL, "name": "Q4", "stream": false});
    let script = format!(
        "layer.template {{\"template\":\"points\",\"name\":\"Seed\"}}\nlayer.addSql {p1}\nlayer.addSql {p2}\nlayer.addSql {p3}\nlayer.addSql {p4}"
    );

    // 1. Cap of `one_bytes + 1`: steps 1 and 2 prepare ahead (cumulative sum reaches `2 * one_bytes`),
    // step 3 is refused without running step 3 or step 4, and landing refuses with
    // MemoryBudgetExceeded rather than falling back to window-thread materialization.
    let mut ran_count = 0usize;
    let prepared_capped = crate::cmd::workflows::with_sql_prepare_budget(one_bytes.saturating_add(1), || {
        crate::cmd::workflows::prepare_sql_steps_with(make_sql_step_specs(&[&p1, &p2, &p3, &p4], 2), |spec| {
            ran_count += 1;
            crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone())
        })
    });
    assert_eq!(ran_count, 2, "only steps while under the cap should run");
    assert_eq!(prepared_capped.len(), 3, "two prepared steps plus refused third step (fourth skipped)");
    assert!(!prepared_capped[0].1.is_err());
    assert_eq!(prepared_capped[0].1.materialized_count(), 1);
    assert!(!prepared_capped[1].1.is_err());
    assert_eq!(prepared_capped[1].1.materialized_count(), 1);
    assert!(prepared_capped[2].1.is_err(), "step past the cap must be refused");

    // Landing in script.run returns MemoryBudgetExceeded with actionable guidance and rolls back.
    let mut s_script = Session::new(Project::default());
    let err = crate::cmd::reads::taking(&mut s_script, "script.run", crate::cmd::gp::RanAheads::from_sql_steps(prepared_capped), |s| {
        s.run("script.run", &json!({"script": script}))
    })
    .unwrap_err();
    assert_eq!(ErrorCode::from_message(&err), Some(ErrorCode::MemoryBudgetExceeded), "{err}");
    assert!(err.contains("\"stream\": true") && err.contains("filter"), "refusal must name stream/filter way out: {err}");
    assert!(s_script.map().layers.is_empty(), "refused script must roll back cleanly");

    // Landing in task.run likewise returns MemoryBudgetExceeded and rolls back.
    let mut s_task = Session::new(Project::default());
    s_task
        .run(
            "task.new",
            &json!({
                "name": "CappedTask",
                "steps": [
                    {"title": "Q1", "command": "layer.addSql", "params": p1},
                    {"title": "Q2", "command": "layer.addSql", "params": p2},
                    {"title": "Q3", "command": "layer.addSql", "params": p3}
                ]
            }),
        )
        .unwrap();
    let task_specs = make_sql_step_specs(&[&p1, &p2, &p3], 0);
    let task_prepared = crate::cmd::workflows::with_sql_prepare_budget(one_bytes, || {
        crate::cmd::workflows::prepare_sql_steps_with(task_specs, |spec| crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone()))
    });
    let selected_steps = s_task.project.tasks[0].steps.iter().cloned().enumerate().collect();
    let err = crate::cmd::reads::taking(
        &mut s_task,
        "task.run",
        crate::cmd::items::PreparedTaskSql { task_name: "CappedTask".into(), selected_steps, steps: task_prepared },
        |s| s.run("task.run", &json!({"task": "CappedTask"})),
    )
    .unwrap_err();
    assert_eq!(ErrorCode::from_message(&err), Some(ErrorCode::MemoryBudgetExceeded), "{err}");
    assert!(err.contains("\"stream\": true") && err.contains("filter"), "{err}");
    assert!(s_task.map().layers.is_empty(), "refused task must roll back cleanly");

    // 2. Budget large enough for all 4 non-streamed steps: all prepare ahead and land cleanly.
    let mut ran_fit = 0usize;
    let prepared_fit = crate::cmd::workflows::with_sql_prepare_budget(one_bytes.saturating_mul(5), || {
        crate::cmd::workflows::prepare_sql_steps_with(make_sql_step_specs(&[&p1, &p2, &p3, &p4], 2), |spec| {
            ran_fit += 1;
            crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone())
        })
    });
    assert_eq!(ran_fit, 4, "all steps under budget must prepare ahead");
    let keys: Vec<_> = (0..4).map(|i| prepared_fit[i].1.materialized_allocation_key(0).expect("materialized")).collect();
    let mut s_fit = Session::new(Project::default());
    crate::cmd::reads::taking(&mut s_fit, "script.run", crate::cmd::gp::RanAheads::from_sql_steps(prepared_fit), |s| {
        s.run("script.run", &json!({"script": script}))
    })
    .unwrap();
    for (name, key) in [("Q1", &keys[0]), ("Q2", &keys[1]), ("Q3", &keys[2]), ("Q4", &keys[3])] {
        let layer = s_fit.map().layer_by_name(name).expect("layer landed");
        assert!(layer.dataset.features.allocation_key().ptr_eq(key), "{name} must move worker-materialized dataset");
    }

    // 3. Streamed steps (`"stream": true`) hold 0 materialized bytes, so all prepare ahead and
    // land even under the tiny budget.
    let s1 = json!({"sql": SAMPLE_SQL, "name": "S1", "stream": true});
    let s2 = json!({"sql": SAMPLE_SQL, "name": "S2", "stream": true});
    let s3 = json!({"sql": SAMPLE_SQL, "name": "S3", "stream": true});
    let stream_script =
        format!("layer.template {{\"template\":\"points\",\"name\":\"Seed\"}}\nlayer.addSql {s1}\nlayer.addSql {s2}\nlayer.addSql {s3}");
    let mut ran_stream = 0usize;
    let prepared_stream = crate::cmd::workflows::with_sql_prepare_budget(one_bytes, || {
        crate::cmd::workflows::prepare_sql_steps_with(make_sql_step_specs(&[&s1, &s2, &s3], 2), |spec| {
            ran_stream += 1;
            crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone())
        })
    });
    assert_eq!(ran_stream, 3, "streamed steps materialize 0 bytes and must not hit the cap");
    let mut s_stream = Session::new(Project::default());
    crate::cmd::reads::taking(&mut s_stream, "script.run", crate::cmd::gp::RanAheads::from_sql_steps(prepared_stream), |s| {
        s.run("script.run", &json!({"script": stream_script}))
    })
    .unwrap();
    for name in ["S1", "S2", "S3"] {
        assert!(s_stream.map().layer_by_name(name).expect("streamed layer landed").is_streamed());
    }

    // 4. End-to-end live DuckDB check when DuckDB is installed.
    if rustgis_data::source::duckdb::test_runs().unwrap() {
        let mut s_live = Session::new(Project::default());
        let read = crate::cmd::workflows::with_sql_prepare_budget(1, || {
            read_ahead(&mut s_live, "script.run", &json!({"script": script})).unwrap().run(&Control::stoppable()).unwrap()
        });
        let err = read_land(&mut s_live, read).unwrap_err();
        assert_eq!(ErrorCode::from_message(&err), Some(ErrorCode::MemoryBudgetExceeded), "{err}");
        assert!(err.contains("\"stream\": true") && err.contains("filter"), "{err}");
        assert!(s_live.map().layers.is_empty());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Shared fixture for queued `layer.addSql` preparation budget tests: writes a 1-point GeoParquet
/// file and returns `(temp_dir, output, one_materialized_bytes)` (#5201).
fn make_sql_budget_fixture(tag: &str) -> (std::path::PathBuf, rustgis_data::source::duckdb::Output, usize) {
    use rustgis_data::source::{Family, duckdb, parquet};
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};

    let dir = std::env::temp_dir().join(format!("rustgis-add-sql-budget-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let pq = dir.join("pts.parquet");
    let mut ds = Dataset::new("SqlPts", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Attr::Int(1)]);
    std::fs::write(&pq, parquet::write(&ds).unwrap()).unwrap();

    let output = duckdb::Output {
        parts: vec![duckdb::Part { path: pq, family: Family::Points, count: 1, zm_dropped: 0 }],
        skipped: 0,
        other_family: 0,
    };
    let probe_params = json!({"sql": SAMPLE_SQL, "name": "Probe", "stream": false});
    let probe =
        crate::cmd::layer::finish_sql_spec_for_test(crate::cmd::layer::sql_spec_from_params(&probe_params).unwrap(), output.clone());
    let one_bytes = probe.materialized_bytes();
    assert!(one_bytes > 0, "non-empty materialized dataset must report nonzero held_bytes");
    (dir, output, one_bytes)
}

/// Builds indexed `SqlSpec` items starting at `first_index` for queued SQL preparation tests (#5201).
fn make_sql_step_specs(params: &[&serde_json::Value], first_index: usize) -> Vec<(usize, crate::cmd::layer::SqlSpec)> {
    params.iter().enumerate().map(|(i, p)| (i + first_index, crate::cmd::layer::sql_spec_from_params(p).unwrap())).collect()
}

/// The rows of a query read ahead are counted in what the process holds until they land, so other
/// work's limits plan for them; those of one read in place aren't (#6242).
#[test]
fn add_sql_rows_waiting_to_land_are_counted() {
    let (dir, output, one_bytes) = make_sql_budget_fixture("held");
    for (stream, counted) in [(false, one_bytes as u64), (true, 0)] {
        let p = json!({"sql": SAMPLE_SQL, "name": "Q", "stream": stream});
        let spec = crate::cmd::layer::sql_spec_from_params(&p).unwrap();
        let waiting = crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone());
        assert!(!waiting.is_err());
        assert_eq!(waiting.counted_bytes(), counted, "stream={stream}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A `"stream": true` step queued after a budget-reaching non-streamed step still prepares ahead
/// and lands streamed, while any later `"stream": false` step is refused before running (#5201).
#[test]
fn add_sql_prepare_steps_allows_streamed_step_after_budget_reached() {
    use rustgis_data::error::ErrorCode;

    let (dir, output, one_bytes) = make_sql_budget_fixture("stream-after-cap");
    let p1 = json!({"sql": SAMPLE_SQL, "name": "Q1", "stream": false});
    let s2 = json!({"sql": SAMPLE_SQL, "name": "S2", "stream": true});
    let s3 = json!({"sql": SAMPLE_SQL, "name": "S3", "stream": true});
    let p4 = json!({"sql": SAMPLE_SQL, "name": "Q4", "stream": false});

    // 1. Non-streamed step reaches budget; following `"stream": true` steps still prepare and land.
    let mut ran_count = 0usize;
    let prepared = crate::cmd::workflows::with_sql_prepare_budget(one_bytes, || {
        crate::cmd::workflows::prepare_sql_steps_with(make_sql_step_specs(&[&p1, &s2, &s3], 2), |spec| {
            ran_count += 1;
            crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone())
        })
    });
    assert_eq!(ran_count, 3, "streamed steps after a budget-reaching step must still run");
    assert_eq!(prepared.len(), 3);
    assert!(!prepared[0].1.is_err());
    assert_eq!(prepared[0].1.materialized_count(), 1);
    let q1_key = prepared[0].1.materialized_allocation_key(0).expect("Q1 materialized");
    assert!(!prepared[1].1.is_err());
    assert_eq!(prepared[1].1.materialized_count(), 0);
    assert!(!prepared[2].1.is_err());
    assert_eq!(prepared[2].1.materialized_count(), 0);

    let script =
        format!("layer.template {{\"template\":\"points\",\"name\":\"Seed\"}}\nlayer.addSql {p1}\nlayer.addSql {s2}\nlayer.addSql {s3}");
    let mut s = Session::new(Project::default());
    crate::cmd::reads::taking(&mut s, "script.run", crate::cmd::gp::RanAheads::from_sql_steps(prepared), |s| {
        s.run("script.run", &json!({"script": script}))
    })
    .unwrap();
    let q1 = s.map().layer_by_name("Q1").expect("Q1 landed");
    assert!(!q1.is_streamed());
    assert!(q1.dataset.features.allocation_key().ptr_eq(&q1_key));
    assert!(s.map().layer_by_name("S2").expect("S2 landed").is_streamed());
    assert!(s.map().layer_by_name("S3").expect("S3 landed").is_streamed());

    // 2. A non-streamed step after that streamed step is still refused before running.
    let mut ran_mixed = 0usize;
    let prepared_mixed = crate::cmd::workflows::with_sql_prepare_budget(one_bytes, || {
        crate::cmd::workflows::prepare_sql_steps_with(make_sql_step_specs(&[&p1, &s2, &p4], 2), |spec| {
            ran_mixed += 1;
            crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone())
        })
    });
    assert_eq!(ran_mixed, 2, "streamed S2 runs, then non-streamed Q4 is refused before running");
    assert_eq!(prepared_mixed.len(), 3);
    assert!(!prepared_mixed[0].1.is_err());
    assert!(!prepared_mixed[1].1.is_err());
    assert!(prepared_mixed[2].1.is_err());
    let mixed_script =
        format!("layer.template {{\"template\":\"points\",\"name\":\"Seed\"}}\nlayer.addSql {p1}\nlayer.addSql {s2}\nlayer.addSql {p4}");
    let mut s_mixed = Session::new(Project::default());
    let err = crate::cmd::reads::taking(&mut s_mixed, "script.run", crate::cmd::gp::RanAheads::from_sql_steps(prepared_mixed), |s| {
        s.run("script.run", &json!({"script": mixed_script}))
    })
    .unwrap_err();
    assert_eq!(ErrorCode::from_message(&err), Some(ErrorCode::MemoryBudgetExceeded), "{err}");
    assert!(s_mixed.map().layers.is_empty(), "refused script must roll back cleanly");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A `"stream": true` step queued after the budget is reached that materializes anyway (for
/// example, an Engineering CRS source where `streams_source` disables streaming) and pushes the
/// total past the budget is refused with `MemoryBudgetExceeded`, drops its materialized dataset,
/// removes its fresh output files, and stops later steps from running (#5201).
#[test]
fn add_sql_prepare_steps_refuses_streamed_step_that_still_materializes_past_budget() {
    use rustgis_data::error::ErrorCode;

    let (dir, output, one_bytes) = make_sql_budget_fixture("stream-forced-mat");
    let pq1 = output.parts[0].path.clone();
    let pq2 = dir.join("forced_step.parquet");
    std::fs::copy(&pq1, &pq2).unwrap();
    let mut output2 = output.clone();
    output2.parts[0].path = pq2.clone();

    let p1 = json!({"sql": SAMPLE_SQL, "name": "Q1", "stream": false});
    let s2 = json!({"sql": SAMPLE_SQL, "name": "EngS2", "stream": true});
    let s2_forced_mat = json!({"sql": SAMPLE_SQL, "name": "EngS2", "stream": false});
    let s3 = json!({"sql": SAMPLE_SQL, "name": "S3", "stream": true});

    let mut ran_count = 0usize;
    let mut forced_key = None;
    let prepared = crate::cmd::workflows::with_sql_prepare_budget(one_bytes, || {
        crate::cmd::workflows::prepare_sql_steps_with(make_sql_step_specs(&[&p1, &s2, &s3], 2), |spec| {
            ran_count += 1;
            if ran_count == 2 {
                // Simulate a `"stream": true` step whose source still materializes anyway.
                let forced = crate::cmd::layer::finish_sql_spec_for_test(
                    crate::cmd::layer::sql_spec_from_params(&s2_forced_mat).unwrap(),
                    output2.clone(),
                );
                forced_key = forced.materialized_allocation_key(0);
                forced
            } else {
                crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone())
            }
        })
    });
    assert_eq!(ran_count, 2, "Q1 and EngS2 run; S3 after the refusal must not run");
    assert_eq!(prepared.len(), 2, "Q1 plus refused EngS2; S3 skipped");
    assert!(!prepared[0].1.is_err());
    assert!(prepared[1].1.is_err(), "streamed step that materialized past the budget must be refused");
    assert_eq!(prepared[1].1.materialized_count(), 0, "refused step must drop its materialized parts");
    assert!(
        forced_key.expect("simulated step produced materialized data").upgrade().is_none(),
        "refused step must drop and free its materialized dataset"
    );
    assert!(pq1.exists(), "kept first step's output file must remain intact");
    assert!(!pq2.exists(), "post-run refusal must remove the discarded step's fresh output file");

    let script =
        format!("layer.template {{\"template\":\"points\",\"name\":\"Seed\"}}\nlayer.addSql {p1}\nlayer.addSql {s2}\nlayer.addSql {s3}");
    let mut s = Session::new(Project::default());
    let err = crate::cmd::reads::taking(&mut s, "script.run", crate::cmd::gp::RanAheads::from_sql_steps(prepared), |s| {
        s.run("script.run", &json!({"script": script}))
    })
    .unwrap_err();
    assert_eq!(ErrorCode::from_message(&err), Some(ErrorCode::MemoryBudgetExceeded), "{err}");
    assert!(err.contains("\"stream\": true") && err.contains("filter"), "{err}");
    assert!(s.map().layers.is_empty(), "refused script must roll back cleanly");

    let _ = std::fs::remove_dir_all(&dir);
}

/// An automatic-streaming step (omitted `"stream"`) queued after the budget is reached is not
/// pre-refused: if it streams in place (0 materialized bytes) it succeeds; if it materializes
/// (such as a small result) it is refused post-run, dropping its dataset and removing its fresh
/// output files (#5201).
#[test]
fn add_sql_prepare_steps_handles_automatic_streaming_after_budget_reached() {
    use rustgis_data::error::ErrorCode;

    let (dir, output, one_bytes) = make_sql_budget_fixture("auto-stream-after-cap");
    let pq1 = output.parts[0].path.clone();
    let pq_auto_mat = dir.join("auto_mat.parquet");
    std::fs::copy(&pq1, &pq_auto_mat).unwrap();
    let mut output_auto_mat = output.clone();
    output_auto_mat.parts[0].path = pq_auto_mat.clone();

    let p1 = json!({"sql": SAMPLE_SQL, "name": "Q1", "stream": false});
    let auto_stream = json!({"sql": SAMPLE_SQL, "name": "AutoLarge"});
    let auto_small = json!({"sql": SAMPLE_SQL, "name": "AutoSmall"});
    let s_after = json!({"sql": SAMPLE_SQL, "name": "S3", "stream": true});

    // 1. Omitted `"stream"` step that streams automatically (0 materialized bytes) runs and is kept.
    let mut ran_auto = 0usize;
    let prepared_auto = crate::cmd::workflows::with_sql_prepare_budget(one_bytes, || {
        crate::cmd::workflows::prepare_sql_steps_with(make_sql_step_specs(&[&p1, &auto_stream], 2), |spec| {
            ran_auto += 1;
            if ran_auto == 2 {
                crate::cmd::layer::PreparedSql::streamed_for_test(spec, output.clone())
            } else {
                crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone())
            }
        })
    });
    assert_eq!(ran_auto, 2, "omitted stream must not be pre-refused before checking whether it streams");
    assert_eq!(prepared_auto.len(), 2);
    assert!(!prepared_auto[0].1.is_err());
    assert!(!prepared_auto[1].1.is_err());
    assert_eq!(prepared_auto[1].1.materialized_count(), 0);

    // 2. Omitted `"stream"` step that materializes (small result <= STREAM_ABOVE) is refused
    // post-run, freeing its dataset, removing its fresh output file, and skipping later steps.
    let mut ran_mat = 0usize;
    let mut mat_key = None;
    let prepared_mat = crate::cmd::workflows::with_sql_prepare_budget(one_bytes, || {
        crate::cmd::workflows::prepare_sql_steps_with(make_sql_step_specs(&[&p1, &auto_small, &s_after], 2), |spec| {
            ran_mat += 1;
            if ran_mat == 2 {
                let res = crate::cmd::layer::finish_sql_spec_for_test(spec, output_auto_mat.clone());
                mat_key = res.materialized_allocation_key(0);
                res
            } else {
                crate::cmd::layer::finish_sql_spec_for_test(spec, output.clone())
            }
        })
    });
    assert_eq!(ran_mat, 2, "Q1 and AutoSmall run; S3 after refusal must not run");
    assert_eq!(prepared_mat.len(), 2);
    assert!(!prepared_mat[0].1.is_err());
    assert!(prepared_mat[1].1.is_err());
    assert_eq!(prepared_mat[1].1.materialized_count(), 0);
    assert!(mat_key.expect("AutoSmall materialized before post-run refusal").upgrade().is_none());
    assert!(pq1.exists(), "kept first step's output file must remain intact");
    assert!(!pq_auto_mat.exists(), "post-run refusal must remove the discarded step's fresh output file");

    let script = format!(
        "layer.template {{\"template\":\"points\",\"name\":\"Seed\"}}\nlayer.addSql {p1}\nlayer.addSql {auto_small}\nlayer.addSql {s_after}"
    );
    let mut s = Session::new(Project::default());
    let err = crate::cmd::reads::taking(&mut s, "script.run", crate::cmd::gp::RanAheads::from_sql_steps(prepared_mat), |s| {
        s.run("script.run", &json!({"script": script}))
    })
    .unwrap_err();
    assert_eq!(ErrorCode::from_message(&err), Some(ErrorCode::MemoryBudgetExceeded), "{err}");
    assert!(s.map().layers.is_empty(), "refused script must roll back cleanly");

    let _ = std::fs::remove_dir_all(&dir);
}

/// `ST_Read` of a KML may give only names and descriptions, so adding one says so (#5517). Runs
/// without the `duckdb` program: the query's result is handed in as prepared.
#[test]
fn add_sql_says_that_st_read_of_a_kml_may_leave_out_extended_data() {
    use rustgis_data::source::{Family, duckdb, parquet};
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};

    let dir = std::env::temp_dir().join(format!("rustgis-add-sql-kml-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pq = dir.join("prepared.parquet");
    let mut ds = Dataset::new("Kml", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
    std::fs::write(&pq, parquet::write(&ds).unwrap()).unwrap();
    let output = duckdb::Output {
        parts: vec![duckdb::Part { path: pq, family: Family::Points, count: 1, zm_dropped: 0 }],
        skipped: 0,
        other_family: 0,
    };

    for (sql, said) in [("SELECT * FROM ST_Read('big.kml')", true), ("SELECT * FROM ST_Read('big.gpkg')", false)] {
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let prepared = crate::cmd::layer::PreparedSql::from_output_for_test(sql, None, None, output.clone());
        crate::cmd::reads::taking(&mut s, crate::cmd::layer::ADD_SQL_AHEAD, prepared, |s| {
            s.run("layer.addSql", &json!({"sql": sql, "name": "Kml", "stream": false}))
        })
        .unwrap();
        let notices = s.notices_since(mark);
        let notice = notices.iter().find(|n| n.text.contains("ExtendedData"));
        assert_eq!(notice.is_some(), said, "{sql}");
        if let Some(n) = notice {
            assert!(n.loss.is_none(), "KML notice is a 'may', not a counted loss");
            assert_eq!(
                n.translated(|key, args| format!("{key}|{args:?}")).as_deref(),
                Some(
                    "{name}: ST_Read may give only a KML or KMZ file's name and description, without its ExtendedData fields|[(\"name\", \"Kml\")]"
                )
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
