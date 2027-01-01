//! Named checkpoints: taking, listing and restoring them (#4884).

use super::*;
use rustgis_data::loss::LossCode;

fn run(s: &mut Session, id: &str, params: Value) -> Value {
    s.run(id, &params).unwrap()
}

fn take(s: &mut Session, name: &str) {
    run(s, "project.checkpoint", json!({"name": name}));
}

fn restore(s: &mut Session, name: &str) -> Value {
    run(s, "project.restore", json!({"name": name}))
}

fn names(s: &mut Session) -> Vec<String> {
    let list = run(s, "project.checkpoints", json!({}));
    list.as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_string()).collect()
}

fn layers(s: &Session) -> Vec<String> {
    s.map().layers.iter().map(|l| l.name.clone()).collect()
}

fn rows(s: &Session, layer: &str) -> usize {
    s.map().layer_by_name(layer).unwrap().dataset.features.len()
}

fn add_city(s: &mut Session) {
    run(s, "edit.addFeature", json!({"layer": "Cities", "geometry": {"type": "Point", "coordinates": [1.0, 2.0]}}));
}

#[test]
fn restore_brings_the_project_back_as_one_undo_step() {
    let mut s = world();
    let (before, cities) = (layers(&s), rows(&s, "Cities"));
    s.path = Some("kept.rgis".into());
    s.mark_saved();
    take(&mut s, "start");
    run(&mut s, "layer.rename", json!({"layer": "Rivers", "name": "Streams"}));
    run(&mut s, "layer.remove", json!({"layer": "Lakes"}));
    add_city(&mut s);
    let changed = layers(&s);
    let depth = s.undo_depth();
    let mark = s.notice_mark();
    assert_eq!(restore(&mut s, "start"), json!({"name": "start", "savedSince": []}));
    assert_eq!((layers(&s), rows(&s, "Cities")), (before, cities));
    assert_eq!(s.undo_depth(), depth + 1);
    assert_eq!(s.path.as_deref(), Some(std::path::Path::new("kept.rgis")));
    assert!(s.dirty());
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    let restored = "Restored checkpoint \"start\"; Undo returns to how the project was. The project wasn't saved, \
                    and files written since the checkpoint stay as they are.";
    assert_eq!(said, [restored]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!((layers(&s), rows(&s, "Cities")), (changed, cities + 1));
    // The checkpoint stays, to go back to again.
    restore(&mut s, "start");
    assert_eq!(rows(&s, "Cities"), cities);
}

#[test]
fn a_checkpoint_reaches_past_the_undo_limit() {
    let mut s = world();
    let name = s.project.name.clone();
    take(&mut s, "start");
    for i in 0..250 {
        run(&mut s, "project.rename", json!({"name": format!("try {i}")}));
    }
    assert!(s.undo_depth() < 250);
    restore(&mut s, "start");
    assert_eq!(s.project.name, name);
}

#[test]
fn a_script_takes_and_restores_a_checkpoint_in_one_step() {
    let mut s = world();
    let cities = rows(&s, "Cities");
    let depth = s.undo_depth();
    let script = "project.checkpoint {\"name\": \"a\"}\nlayer.remove {\"layer\": \"Cities\"}\nproject.restore {\"name\": \"a\"}";
    run(&mut s, "script.run", json!({"script": script}));
    assert_eq!(rows(&s, "Cities"), cities);
    assert_eq!(s.undo_depth(), depth + 1);
}

#[test]
fn a_failed_restore_changes_nothing() {
    let mut s = world();
    let depth = s.undo_depth();
    let err = s.run("project.restore", &json!({"name": "none"})).unwrap_err();
    assert!(err.contains("no checkpoint named \"none\""), "{err}");
    for bad in [json!({}), json!({"name": "  "}), json!({"name": "x".repeat(201)})] {
        assert!(s.run("project.checkpoint", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.undo_depth(), depth);
    assert!(names(&mut s).is_empty());
}

#[test]
fn the_oldest_checkpoints_go_past_ten_and_are_named() {
    let mut s = world();
    for i in 0..10 {
        take(&mut s, &format!("c{i}"));
    }
    // A name used again is replaced, not a new one.
    let mark = s.notice_mark();
    assert_eq!(run(&mut s, "project.checkpoint", json!({"name": "c3"})), json!({"name": "c3", "replaced": true, "count": 10}));
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()));
    let mark = s.notice_mark();
    take(&mut s, "last");
    let dropped = s.notices_since(mark).iter().find(|n| n.loss() == Some(LossCode::DroppedCheckpoints)).unwrap();
    assert_eq!(dropped.text, "Dropped the checkpoints c0: a project keeps up to 10, within its memory budget.");
    assert_eq!(names(&mut s), ["c1", "c2", "c4", "c5", "c6", "c7", "c8", "c9", "c3", "last"]);
}

#[test]
fn checkpoints_stay_within_the_memory_budget() {
    let mut s = world();
    take(&mut s, "small");
    s.undo_memory.limit = 1;
    let mark = s.notice_mark();
    take(&mut s, "newest");
    assert_eq!(names(&mut s), ["newest"]);
    assert!(s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedCheckpoints)));
}

#[test]
fn checkpoints_count_what_the_project_no_longer_shares_and_go_with_it() {
    let mut s = world();
    take(&mut s, "a");
    let size = |s: &mut Session| run(s, "project.checkpoints", json!({}))[0]["bytes"].as_u64().unwrap();
    let shared = size(&mut s);
    add_city(&mut s);
    assert!(size(&mut s) > shared, "the rows as they were are now the checkpoint's own");
    run(&mut s, "project.new", json!({}));
    assert!(names(&mut s).is_empty());
}

#[test]
fn an_agent_does_not_restore_over_the_users_changes() {
    let mut s = world();
    s.actor = Some("agent".into());
    take(&mut s, "a");
    add_city(&mut s);
    restore(&mut s, "a");
    s.actor = None;
    add_city(&mut s);
    s.actor = Some("agent".into());
    let err = s.run("project.restore", &json!({"name": "a"})).unwrap_err();
    assert_eq!(err, "an agent cannot restore \"a\": the user changed the project since it was taken");
    s.actor = None;
    restore(&mut s, "a");
}

#[test]
fn an_edit_short_of_memory_drops_checkpoints_before_it_is_refused() {
    let mut s = world();
    let without = s.undo_memory.held(&s.project, &[], &[]);
    take(&mut s, "a");
    take(&mut s, "b");
    let with = s.undo_memory.held(&s.project, &[], &[]);
    assert!(with > without);
    // The least memory whose share for RustGIS holds the project and a one byte copy.
    let (mut low, mut high) = (0u64, 1u64 << 40);
    while low < high {
        let middle = (low + high) / 2;
        if rustgis_data::memory::usable(Some(middle)).is_some_and(|usable| usable > without) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    s.undo_memory.memory = Some(low);
    let (mut undo, mut redo) = (Vec::new(), Vec::new());
    assert!(s.undo_memory.can_fit(&s.project, &undo, &redo, 1, s.state).is_ok());
    assert!(s.undo_memory.make_room(&s.project, &mut undo, &mut redo, 1, |_, _| Ok(None), s.state).is_ok());
    assert_eq!(s.undo_memory.dropped_checkpoints, ["a", "b"]);
    assert!(s.undo_memory.checkpoints.is_empty());
}

#[test]
fn the_session_log_has_the_checkpoint_a_restore_names() {
    let mut s = world();
    take(&mut s, "a");
    restore(&mut s, "a");
    let log = run(&mut s, "project.log", json!({"command": "project."}));
    let logged: Vec<_> = log["entries"].as_array().unwrap().iter().filter_map(|e| e["command"].as_str()).collect();
    for command in ["project.checkpoint", "project.restore"] {
        assert!(logged.contains(&command), "{logged:?}");
    }
}

/// A script that replaces a checkpoint and then fails has still replaced it, and that stays said.
#[test]
fn a_replaced_checkpoint_is_said_though_its_script_fails() {
    let mut s = world();
    take(&mut s, "a");
    let mark = s.notice_mark();
    let script = "layer.remove {\"layer\": \"Lakes\"}\nproject.checkpoint {\"name\": \"a\"}\nlayer.remove {\"layer\": \"no such\"}";
    assert!(s.run("script.run", &json!({"script": script})).is_err());
    assert!(layers(&s).contains(&"Lakes".to_string()));
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t == "Checkpoint \"a\" was replaced."), "{said:?}");
}

fn said_since(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

#[test]
fn a_deleted_checkpoint_leaves_the_project_and_the_others() {
    let mut s = world();
    take(&mut s, "a");
    take(&mut s, "b");
    add_city(&mut s);
    let (cities, undo) = (rows(&s, "Cities"), s.undo.len());
    let mark = s.notice_mark();
    assert_eq!(run(&mut s, "project.deleteCheckpoint", json!({"name": " a "})), json!({"name": "a", "deleted": true, "count": 1}));
    assert_eq!(said_since(&s, mark), ["Checkpoint \"a\" was deleted."]);
    assert_eq!(names(&mut s), ["b"]);
    assert_eq!((rows(&s, "Cities"), s.undo.len()), (cities, undo));
    let gone = "no checkpoint named \"a\" (project.checkpoints lists them; they last until the project closes)";
    assert_eq!(s.run("project.restore", &json!({"name": "a"})).unwrap_err(), gone);
    let mark = s.notice_mark();
    assert_eq!(run(&mut s, "project.deleteCheckpoint", json!({"name": "a"})), json!({"name": "a", "deleted": false, "count": 1}));
    assert_eq!(said_since(&s, mark), ["No checkpoint is named \"a\": nothing was deleted."]);
    for params in [json!({}), json!({"name": null}), json!({"name": "  "})] {
        assert_eq!(s.run("project.deleteCheckpoint", &params).unwrap_err(), "name is required", "{params}");
    }
    assert_eq!(names(&mut s), ["b"]);
    restore(&mut s, "b");
    assert_eq!(rows(&s, "Cities"), cities - 1);
}

#[test]
fn a_checkpoint_taken_before_save_as_keeps_the_new_name() {
    let dir = std::env::temp_dir().join(format!("rustgis-checkpoint-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    take(&mut s, "start");
    run(&mut s, "layer.remove", json!({"layer": "Lakes"}));
    run(&mut s, "project.saveAs", json!({"path": dir.join("Atlas.rgis")}));
    restore(&mut s, "start");
    assert_eq!(s.project.name, "Atlas");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn assistant_cannot_restore_over_users_changes_but_can_over_its_own() {
    use crate::policy::{AssistantAccess, Call, Effects, Revocation, Scope};
    use std::sync::Arc;
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let mut s = world();
    let scope = Scope::assistant(4884, Arc::new(Live)).with_access(AssistantAccess::Full);
    s.run_scoped(scope.clone(), &Call::command("project.checkpoint", json!({"name": "a"}))).unwrap();
    s.run_scoped(
        scope.clone(),
        &Call::command("edit.addFeature", json!({"layer": "Cities", "geometry": {"type": "Point", "coordinates": [1.0, 2.0]}})),
    )
    .unwrap();
    // Only Assistant edits since the checkpoint: restore succeeds.
    s.run_scoped(scope.clone(), &Call::command("project.restore", json!({"name": "a"}))).unwrap();
    // Native user edit after the checkpoint: Assistant restore is refused even at Full access.
    add_city(&mut s);
    let err = s.run_scoped(scope, &Call::command("project.restore", json!({"name": "a"}))).unwrap_err();
    assert_eq!(err.to_string(), "an agent cannot restore \"a\": the user changed the project since it was taken");
    // The user can still restore it.
    restore(&mut s, "a");
}

#[test]
fn user_script_checkpoint_boundary_respects_order() {
    use crate::policy::{AssistantAccess, Call, Effects, Revocation, Scope};
    use std::sync::Arc;
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let mut s = world();
    let scope = Scope::assistant(4885, Arc::new(Live)).with_access(AssistantAccess::Full);
    // Checkpoint taken as the last command of a user script: no user changes after it.
    run(&mut s, "script.run", json!({"script": "project.rename {\"name\": \"after\"}\nproject.checkpoint {\"name\": \"end\"}"}));
    s.run_scoped(scope.clone(), &Call::command("project.restore", json!({"name": "end"}))).unwrap();
    // User edit after a checkpoint inside the same script: agent restore is refused.
    run(&mut s, "script.run", json!({"script": "project.checkpoint {\"name\": \"mid\"}\nproject.rename {\"name\": \"later\"}"}));
    let err = s.run_scoped(scope, &Call::command("project.restore", json!({"name": "mid"}))).unwrap_err();
    assert_eq!(err.to_string(), "an agent cannot restore \"mid\": the user changed the project since it was taken");
}

#[test]
fn eviction_notice_survives_failed_script() {
    let mut s = world();
    for i in 0..10 {
        take(&mut s, &format!("c{i}"));
    }
    let mark = s.notice_mark();
    let script = "project.checkpoint {\"name\": \"c10\"}\nlayer.remove {\"layer\": \"no such\"}";
    assert!(s.run("script.run", &json!({"script": script})).is_err());
    assert!(s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedCheckpoints)));
    assert!(!names(&mut s).contains(&"c0".to_string()));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn linked_raster_reload_appears_in_saved_since() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let dir = std::env::temp_dir().join(format!("rustgis-checkpoint-raster-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dem.tif");
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let grid = Raster::new("dem", 2, 2, vec![vec![1.0, 2.0, 3.0, 4.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    std::fs::write(&path, geotiff::write(&grid, 0).unwrap()).unwrap();
    let mut s = Session::new(Project::default());
    run(&mut s, "layer.addData", json!({"path": path, "name": "DEM"}));
    take(&mut s, "before-reload");
    let updated = Raster::new("dem", 2, 2, vec![vec![5.0, 6.0, 7.0, 8.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    std::fs::write(&path, geotiff::write(&updated, 0).unwrap()).unwrap();
    run(&mut s, "layer.reloadData", json!({"layer": "DEM"}));
    let mark = s.notice_mark();
    let out = restore(&mut s, "before-reload");
    assert_eq!(out["savedSince"], json!(["DEM"]));
    let said = s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>().join("\n");
    assert!(said.contains("Saved or read again from their source since: DEM."), "{said}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn session_script_comments_out_restore_after_failed_script() {
    let mut s = world();
    take(&mut s, "a");
    let script = "layer.remove {\"layer\": \"Lakes\"}\nproject.checkpoint {\"name\": \"a\"}\nlayer.remove {\"layer\": \"no such\"}";
    assert!(s.run("script.run", &json!({"script": script})).is_err());
    restore(&mut s, "a");
    let out = run(&mut s, "project.sessionScript", json!({"format": "command"}));
    let text = out["text"].as_str().unwrap();
    assert!(text.contains("# project.restore"), "{text}");
    assert!(!text.lines().any(|l| l.trim_start().starts_with("project.restore")), "{text}");

    // Nested project.restore inside a later script.run must also be commented out in Python format.
    run(&mut s, "script.run", json!({"script": "project.restore {\"name\": \"a\"}\nproject.rename {\"name\": \"ok\"}"}));
    assert_eq!(lines_running(&mut s, "python", "script.run"), [""; 0]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn linked_raster_repair_appears_in_saved_since() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let dir = std::env::temp_dir().join(format!("rustgis-checkpoint-repair-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path1 = dir.join("dem1.tif");
    let path2 = dir.join("dem2.tif");
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let grid1 = Raster::new("dem1", 2, 2, vec![vec![1.0, 2.0, 3.0, 4.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let grid2 = Raster::new("dem2", 2, 2, vec![vec![5.0, 6.0, 7.0, 8.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    std::fs::write(&path1, geotiff::write(&grid1, 0).unwrap()).unwrap();
    std::fs::write(&path2, geotiff::write(&grid2, 0).unwrap()).unwrap();
    let mut s = Session::new(Project::default());
    run(&mut s, "layer.addData", json!({"path": path1, "name": "DEM"}));
    take(&mut s, "before-repair");
    run(&mut s, "layer.repairSource", json!({"layer": "DEM", "path": path2}));
    let out = restore(&mut s, "before-repair");
    assert_eq!(out["savedSince"], json!(["DEM"]));
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn plugin_can_restore_its_own_checkpoint_but_not_over_user_edits() {
    isolate_plugins();
    let plug_id = "checkpoint-edit-plugin";
    plugin(plug_id, &["edit"]);
    let loaded = rustgis_plugins::get(plug_id).unwrap();
    let mut s = world();
    let res = s
        .as_session_plugin(loaded.clone(), |s| {
            s.run("project.checkpoint", &json!({"name": "p"}))?;
            s.run("project.rename", &json!({"name": "ByPlugin"}))?;
            s.run("project.restore", &json!({"name": "p"}))
        })
        .unwrap();
    assert!(res.is_ok(), "plugin should restore its own checkpoint: {res:?}");
    // A native user edit blocks the plugin from restoring over it.
    add_city(&mut s);
    let err = s.as_session_plugin(loaded, |s| s.run("project.restore", &json!({"name": "p"}))).unwrap().unwrap_err();
    assert!(err.contains("the user changed the project since it was taken"), "{err}");
}

#[test]
fn restore_preserves_time_slider_position_across_map_rename() {
    let mut s = world();
    let mut slider = rustgis_map::time::TimeSlider::spanning(0.0, 100.0);
    slider.dates = vec![0.0, 50.0, 100.0];
    s.map_mut().time = Some(slider);
    take(&mut s, "t0");
    run(&mut s, "map.rename", json!({"name": "Renamed Map"}));
    s.map_mut().time.as_mut().unwrap().go_to(50.0);
    assert_eq!(s.map().time.as_ref().unwrap().current, 50.0);
    restore(&mut s, "t0");
    assert_eq!(s.map().time.as_ref().unwrap().current, 50.0);
}

#[test]
fn session_script_comments_out_task_restore_after_divergence() {
    let mut s = world();
    take(&mut s, "a");
    run(
        &mut s,
        "task.new",
        json!({"name": "Rollback", "steps": [{"title": "Restore", "command": "project.restore", "params": {"name": "a"}}]}),
    );
    // A failed script diverges checkpoints.
    assert!(
        s.run("script.run", &json!({"script": "project.checkpoint {\"name\": \"a\"}\nlayer.remove {\"layer\": \"missing\"}"})).is_err()
    );
    run(&mut s, "task.run", json!({"task": "Rollback"}));
    assert_eq!(lines_running(&mut s, "python", "task.run"), [""; 0]);
}

/// A failed step the session's script can't make as it was made then.
fn diverge(s: &mut Session) {
    let failing = "project.checkpoint {\"name\": \"a\"}\nlayer.remove {\"layer\": \"missing\"}";
    assert!(s.run("script.run", &json!({"script": failing})).is_err());
}

/// A task named Rollback whose steps are `steps`, each a command and its parameters.
fn rollback_task(s: &mut Session, steps: &[(&str, Value)]) {
    let steps: Vec<_> = steps.iter().map(|(command, params)| json!({"title": command, "command": command, "params": params})).collect();
    run(s, "task.new", json!({"name": "Rollback", "steps": steps}));
}

/// The lines of the session's script in `format` that run `command`.
fn lines_running(s: &mut Session, format: &str, command: &str) -> Vec<String> {
    let out = run(s, "project.sessionScript", json!({"format": format}));
    // In Python the command has a line of its own; a commented one starts with `#`.
    let starts = if format == "python" { format!("    \"{command}\",") } else { command.to_string() };
    out["text"].as_str().unwrap().lines().filter(|l| l.starts_with(&starts)).map(str::to_string).collect()
}

/// A task that restored a checkpoint is judged by what it did as it ran, whatever became of it.
#[test]
fn session_script_comments_out_a_task_restore_though_the_task_changed_since() {
    let restores = [("project.restore", json!({"name": "a"}))];
    let in_a_script = [("script.run", json!({"script": "project.restore {\"name\": \"a\"}"}))];
    for steps in [&restores[..], &in_a_script[..]] {
        for since in ["removed", "gone with the restore", "a step less", "another by its name"] {
            let mut s = world();
            if since == "gone with the restore" {
                // The checkpoint is of before the task: restoring it takes the task away.
                diverge(&mut s);
                rollback_task(&mut s, steps);
            } else {
                rollback_task(&mut s, steps);
                diverge(&mut s);
            }
            run(&mut s, "task.run", json!({"task": "Rollback"}));
            match since {
                "removed" => drop(run(&mut s, "task.remove", json!({"task": "Rollback"}))),
                "a step less" => drop(run(&mut s, "task.removeStep", json!({"task": "Rollback", "step": 0}))),
                "another by its name" => {
                    run(&mut s, "task.remove", json!({"task": "Rollback"}));
                    rollback_task(&mut s, &[("map.rename", json!({"name": "M"}))]);
                }
                _ => assert!(s.project.tasks.is_empty()),
            }
            for format in ["python", "command"] {
                assert_eq!(lines_running(&mut s, format, "task.run"), [""; 0], "{since}, {format}: {steps:?}");
            }
        }
    }
}

/// The other way: a run that restored nothing is run again, though its task has a restore since.
#[test]
fn session_script_runs_a_task_that_restored_nothing_when_it_ran() {
    let mut s = world();
    rollback_task(&mut s, &[("map.rename", json!({"name": "M"}))]);
    diverge(&mut s);
    run(&mut s, "task.run", json!({"task": "Rollback"}));
    run(&mut s, "task.addStep", json!({"task": "Rollback", "title": "Restore", "command": "project.restore", "params": {"name": "a"}}));
    for format in ["python", "command"] {
        assert_eq!(lines_running(&mut s, format, "task.run").len(), 1, "{format}");
    }
}

#[test]
fn session_script_comments_out_a_script_whose_task_restores() {
    for diverged in [true, false] {
        let mut s = world();
        rollback_task(&mut s, &[("project.restore", json!({"name": "a"}))]);
        take(&mut s, "a");
        if diverged {
            diverge(&mut s);
        }
        run(&mut s, "script.run", json!({"script": "task.run {\"task\": \"Rollback\"}"}));
        // Nothing before it is left out: it restores the checkpoint it did then.
        let kept = usize::from(!diverged);
        assert_eq!(lines_running(&mut s, "python", "script.run").len(), kept);
        assert_eq!(lines_running(&mut s, "command", "task.run").len(), kept);
    }
}

/// Rows a restore brings back keep their keys though the layer was saved, or another checkpoint
/// restored, earlier in the same script: with new ones, saving would add them again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_restore_across_saves_in_one_script_keeps_the_rows_keys() {
    let (save, a, b) = ("gpkg.saveEdits {\"layer\": \"R\"}", "project.restore {\"name\": \"a\"}", "project.restore {\"name\": \"b\"}");
    // A row added after the restore still takes a key of its own.
    let select = "select.rows {\"layer\": \"R\", \"rows\": [1]}";
    let add = "edit.addFeature {\"layer\": \"R\", \"geometry\": {\"type\": \"Point\", \"coordinates\": [9, 0]}}";
    let new_row = vec![save, a, select, "edit.delete", add];
    let remove = "layer.remove {\"layer\": \"R\"}";
    let cases = [
        (vec![save, a], vec![1, 2, 3], 0),
        (vec![a, b], vec![1, 3], 0),
        (vec![a, a], vec![1, 2, 3], 0),
        (vec![remove, a], vec![1, 2, 3], 0),
        (new_row, vec![1, 3, 4], 1),
    ];
    for (lines, want, edits) in cases {
        for how in ["commands", "script", "task", "script in a task"] {
            let fixture = GpkgRegressionFixture::new("restore-saves");
            let mut s = fixture.session();
            let parsed: Vec<_> = lines.iter().map(|l| crate::script_line(l).unwrap().unwrap()).collect();
            // The task is there before the checkpoint: restoring one older than it takes it away.
            let steps: Vec<_> = parsed.iter().map(|(id, p)| (id.as_str(), p.clone())).collect();
            let script = json!({"script": lines.join("\n")});
            let in_a_script = [("script.run", script.clone())];
            rollback_task(&mut s, if how == "task" { &steps } else { &in_a_script });
            take(&mut s, "a");
            delete_second(&mut s);
            if lines == [a, b] {
                run(&mut s, "gpkg.saveEdits", json!({"layer": "R"}));
                take(&mut s, "b");
                delete_second(&mut s);
            }
            match how {
                "commands" => parsed.into_iter().for_each(|(id, p)| drop(run(&mut s, &id, p))),
                "script" => drop(run(&mut s, "script.run", script)),
                _ => drop(run(&mut s, "task.run", json!({"task": "Rollback"}))),
            }
            assert_eq!(keys(&s, "R"), want, "{lines:?} as {how}");
            let pending = run(&mut s, "gpkg.pendingEdits", json!({"layer": "R"}));
            assert_eq!(
                (&pending["inserts"], &pending["updates"], &pending["deletes"]),
                (&json!(edits), &json!(0), &json!(edits)),
                "{lines:?} as {how}"
            );
        }
    }
}

/// The GeoPackage session of the tests below: checkpoint `a` has rows 1 to 3, and row 2 is deleted
/// since, not saved. A restore may hold 16 bytes of row keys, less than a set of any takes.
#[cfg(not(target_arch = "wasm32"))]
fn short_of_key_memory(fixture: &GpkgRegressionFixture) -> Session {
    let mut s = fixture.session();
    take(&mut s, "a");
    delete_second(&mut s);
    s.restore_budget = Some(16);
    s
}

#[cfg(not(target_arch = "wasm32"))]
fn delete_second(s: &mut Session) {
    run(s, "select.rows", json!({"layer": "R", "rows": [1]}));
    run(s, "edit.delete", json!({}));
}

fn keys(s: &Session, layer: &str) -> Vec<u64> {
    s.map().layer_by_name(layer).unwrap().dataset.features.rows().map(|f| f.id()).collect()
}

/// Saved before the script or task starts, the layer has another baseline than the checkpoint, so
/// the rows keep their keys with none noted, and the restore needs no memory for them.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_restore_after_a_save_of_its_own_needs_no_memory_for_keys() {
    for how in ["command", "script", "task"] {
        let fixture = GpkgRegressionFixture::new("restore-memory");
        let mut s = fixture.session();
        rollback_task(&mut s, &[("project.restore", json!({"name": "a"}))]);
        take(&mut s, "a");
        delete_second(&mut s);
        run(&mut s, "gpkg.saveEdits", json!({"layer": "R"}));
        s.restore_budget = Some(16);
        match how {
            "command" => drop(restore(&mut s, "a")),
            "script" => drop(run(&mut s, "script.run", json!({"script": "project.restore {\"name\": \"a\"}"}))),
            _ => drop(run(&mut s, "task.run", json!({"task": "Rollback"}))),
        }
        assert_eq!(keys(&s, "R"), [1, 2, 3], "{how}");
    }
}

/// A restore refused for memory changes nothing, and what its message says to do works.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_restore_short_of_memory_for_keys_says_what_works() {
    let refused = |s: &mut Session, id: &str, params: Value, why: &str| {
        let before = (serde_json::to_value(&s.project).unwrap(), s.undo_depth(), keys(s, "R"));
        let err = s.run(id, &params).unwrap_err();
        assert!(err.contains(why), "{err}");
        assert_eq!((serde_json::to_value(&s.project).unwrap(), s.undo_depth(), keys(s, "R")), before);
    };
    // Between two baselines in one script: each by itself needs none.
    let fixture = GpkgRegressionFixture::new("restore-refused");
    let mut s = short_of_key_memory(&fixture);
    run(&mut s, "gpkg.saveEdits", json!({"layer": "R"}));
    take(&mut s, "b");
    delete_second(&mut s);
    let both = json!({"script": "project.restore {\"name\": \"a\"}\nproject.restore {\"name\": \"b\"}"});
    let why = "restoring \"b\" inside a script, a task or another command needs more memory than planned to keep the row keys \
               of R: run project.restore as a command of its own";
    refused(&mut s, "script.run", both, why);
    restore(&mut s, "a");
    restore(&mut s, "b");
    assert_eq!(keys(&s, "R"), [1, 3]);

    // Over edits of the checkpoint's own baseline, by itself or not.
    let why = "restoring \"a\" needs more memory than planned to keep the row keys of R: save or discard that layer's \
               edits first, as a command of its own";
    for first in ["gpkg.saveEdits", "gpkg.discardEdits"] {
        let fixture = GpkgRegressionFixture::new("restore-refused");
        let mut s = short_of_key_memory(&fixture);
        refused(&mut s, "project.restore", json!({"name": "a"}), why);
        refused(&mut s, "script.run", json!({"script": "project.restore {\"name\": \"a\"}"}), why);
        run(&mut s, first, json!({"layer": "R"}));
        restore(&mut s, "a");
        assert_eq!(keys(&s, "R"), [1, 2, 3], "{first}");
    }
}

/// A restore undone with the command around it isn't one the log says that command made.
#[test]
fn a_restore_rolled_back_with_its_script_is_not_logged_as_one() {
    let mut s = world();
    take(&mut s, "a");
    let script = |last: &str| json!({"script": format!("project.restore {{\"name\": \"a\"}}\n{last}")});
    for (last, restored) in [("map.rename {\"name\": \"M\"}", true), ("layer.remove {\"layer\": \"missing\"}", false)] {
        assert_eq!(s.run("script.run", &script(last)).is_ok(), restored);
        assert_eq!(s.log.entries().last().unwrap().restored, restored, "{last}");
    }
}

/// The same for a PostGIS layer, between the baselines of two saves (made here without a server).
#[test]
fn a_restore_across_postgis_saves_in_one_script_keeps_the_rows_keys() {
    use rustgis_map::source::{PostgisEdit, PostgisOrigin, RowVersion, row_hash};
    let saved = |s: &mut Session| {
        let layer = s.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap();
        layer.postgis = Some(PostgisEdit {
            origin: PostgisOrigin {
                database: "postgres:host=127.0.0.1 port=1 dbname=gis".into(),
                table: "t".into(),
                family: None,
                crs: None,
            },
            key: "fid".into(),
            srid: 4326,
            writable: true,
            condition: None,
            limit: 0,
            versions: layer.dataset.features.rows().map(|f| (f.id(), RowVersion { version: 1, hash: row_hash(f) })).collect(),
        });
    };
    let delete = |s: &mut Session| {
        run(s, "select.rows", json!({"layer": "Cities", "rows": [1]}));
        run(s, "edit.delete", json!({}));
    };
    let mut s = world();
    let features = &mut s.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap().dataset.features;
    features.truncate_rows(3);
    for (row, key) in [1, 2, 3].into_iter().enumerate() {
        features.set_id(row, key);
    }
    saved(&mut s);
    take(&mut s, "a");
    delete(&mut s);
    saved(&mut s);
    take(&mut s, "b");
    delete(&mut s);
    run(&mut s, "script.run", json!({"script": "project.restore {\"name\": \"a\"}\nproject.restore {\"name\": \"b\"}"}));
    let layer = s.map().layer_by_name("Cities").unwrap();
    assert_eq!(keys(&s, "Cities"), [1, 3]);
    let pending = layer.postgis.as_ref().unwrap().versions.changes(layer.dataset.features.rows());
    assert_eq!((pending.inserts.len(), pending.updates.len(), pending.deletes.len()), (0, 0, 0));
}
