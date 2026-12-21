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
    assert_eq!(layer.dataset.features.geometry(0), Some(&Geometry::Point(Coord::new(1.0, 2.0))));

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
    assert_eq!(renamed.dataset.features.geometry(0), Some(&Geometry::Point(Coord::new(1.0, 2.0))));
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
    assert_eq!(renamed.dataset.features.geometry(0), Some(&Geometry::Point(Coord::new(1.0, 2.0))));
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
