//! Preparing workflows and selections before landing their results.

use crate::common::layer_fixtures::grid_fgb;
#[cfg(not(target_arch = "wasm32"))]
use crate::common::layer_fixtures::view_of;
use crate::common::new_session;
#[cfg(not(target_arch = "wasm32"))]
use crate::common::scopeguard_remove;
use crate::common::session_fixtures::similar_lifecycle_session;
#[cfg(not(target_arch = "wasm32"))]
use crate::common::session_fixtures::world_with_items;
#[cfg(not(target_arch = "wasm32"))]
use crate::common::world;
use rustgis_engine::Project;
use serde_json::{Value, json};

/// A task or notebook changed while its run was worked out is refused, and a cancelled one is an
/// error: neither adds anything.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_task_or_notebook_changed_or_cancelled_while_worked_out_adds_nothing() {
    use rustgis_analysis::control::Control;
    for (command, p, change, edit) in [
        ("task.run", json!({"task": "Dots"}), "task.removeStep", json!({"task": "Dots", "step": 1})),
        ("notebook.run", Value::Null, "notebook.editCell", json!({"notebook": "Dots", "cell": 2, "source": "# nothing"})),
    ] {
        let mut s = world_with_items(world());
        let layers = s.map().layers.len();
        let read = rustgis_engine::cmd::reads::read_ahead(&mut s, command, &p).unwrap().run(&Control::stoppable()).unwrap();
        s.run(change, &edit).unwrap();
        let depth = s.undo_depth();
        let e = rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap_err();
        assert!(e.contains("changed since it was prepared: run it again"), "{command}: {e}");
        assert_eq!((s.map().layers.len(), s.undo_depth()), (layers, depth), "{command}");

        let control = Control::cancelled_once_started();
        let e = rustgis_engine::cmd::reads::read_ahead(&mut s, command, &p).unwrap().run(&control).err().expect("cancelled");
        assert!(e.contains("cancelled"), "{command}: {e}");
        assert_eq!((s.map().layers.len(), s.undo_depth()), (layers, depth), "{command}");
    }
}

#[test]
fn merge_reads_complete_streamed_inputs_and_supports_undo() {
    let path = grid_fgb("merge", 3);
    let mut s = new_session(Project::default());
    let loaded = s.run("layer.addData", &json!({"path":path,"stream":true})).unwrap();
    let id = loaded["layer"].as_u64().unwrap() as u32;
    let name = s.map().layer(id).unwrap().name.clone();
    let total = s.map().layer(id).unwrap().load_all().unwrap().features.len();
    assert_eq!(total, 9);
    // A streamed map layer only holds its current window, not every source feature.
    s.map_mut().layer_mut(id).unwrap().dataset.features.truncate_rows(1);
    assert!(s.map().layer(id).unwrap().dataset.features.len() < total);
    let mut other = rustgis_data::Dataset::new("Other", rustgis_data::GeometryType::Point, vec![]);
    other.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![]);
    s.map_mut().add_dataset(other);
    for inputs in [json!(format!("{name};Other")), json!([name, "Other"]), json!([path.to_string_lossy(), "Other"])] {
        let before = s.map().layers.len();
        s.run("gp.run", &json!({"tool":"merge","params":{"inputs":inputs,"output":"Merged"}})).unwrap();
        assert_eq!(s.map().layer_by_name("Merged").unwrap().dataset.features.len(), total + 1);
        assert_eq!(s.map().layers.len(), before + 1);
        assert!(s.run("edit.undo", &serde_json::Value::Null).is_ok());
        assert!(s.map().layer_by_name("Merged").is_none());
        assert!(s.map().layer(id).unwrap().is_streamed());
    }
    std::fs::remove_file(path).unwrap();
}

/// Find Similar prepared ahead for a partly read streamed layer says how much of the layer it
/// ranked once, when the read lands.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn prepared_similar_on_a_streamed_layer_says_how_much_it_looked_at_once() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let path = grid_fgb("streamedsimilar", 50);
    let _file = scopeguard_remove(&path);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let layer = s.map().layers[0].id;
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 60.0, 40.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let read_count = s.map().layer(layer).unwrap().dataset.features.len();
    assert!(read_count > 0 && read_count < 2500, "part of the layer is read: {read_count}");
    let p = json!({"layer": layer, "row": 0, "fields": ["x"], "select": false});
    let mark = s.notice_mark();
    let read = read_ahead(&mut s, "data.similar", &p).unwrap().run(&Control::stoppable()).unwrap();
    assert!(s.notices_since(mark).is_empty(), "prepared work says nothing until it lands");
    read_land(&mut s, read).unwrap();
    let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(notices.len(), 1, "landing: {notices:?}");
    assert!(
        notices[0].contains("streamedsimilar")
            && notices[0].contains(&format!("only {read_count} of its 2500 features read for the view were analyzed"))
            && notices[0].contains("layer.loadAll"),
        "{notices:?}"
    );
}

/// Completion order may differ for embedded prepared reads and a direct command. An older
/// ranking still returns, but only a newer selecting result may replace the current selection.
#[test]
fn older_similar_completion_preserves_a_newer_similar_selection() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for queued_newer in [false, true] {
        for newer_selects in [false, true] {
            let (mut s, id) = similar_lifecycle_session(new_session(Project::default()));
            let old = json!({"layer":id,"row":0,"fields":["n"],"count":1});
            let new = json!({"layer":id,"row":2,"fields":["n"],"count":1,"select":newer_selects});
            let pending = read_ahead(&mut s, "data.similar", &old).unwrap();
            if queued_newer {
                let newer = read_ahead(&mut s, "data.similar", &new).unwrap().run(&Control::stoppable()).unwrap();
                read_land(&mut s, newer).unwrap();
            } else {
                s.run("data.similar", &new).unwrap();
            }
            let mark = s.notice_mark();
            assert_eq!(read_land(&mut s, pending.run(&Control::stoppable()).unwrap()).unwrap()["similar"][0]["row"], 1);
            assert_eq!(s.map().layer(id).unwrap().selection, if newer_selects { vec![1, 2] } else { vec![0, 1] });
            let notices = s.notices_since(mark);
            if newer_selects {
                assert!(notices.iter().any(|n| n.text.contains("newer Similar result")));
            } else {
                assert!(notices.is_empty(), "a nonselecting newer request leaves selection ownership alone");
            }
        }
    }
}

/// Script admission precedes its worker's execution. A later Similar request owns selection
/// whether the script or that request completes first.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn script_admission_preserves_later_similar_and_user_selection() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for script_lands_first in [false, true] {
        for user_selects in [false, true] {
            let (mut s, id) = similar_lifecycle_session(new_session(Project::default()));
            let script = json!({"script":"data.similar {\"layer\":\"values\",\"row\":0,\"fields\":[\"n\"],\"count\":1}"});
            let script = read_ahead(&mut s, "script.run", &script).unwrap();
            assert!(script.reads());
            let newer = read_ahead(&mut s, "data.similar", &json!({"layer":id,"row":2,"fields":["n"],"count":1})).unwrap();
            if user_selects {
                s.run("select.rows", &json!({"layer":id,"rows":[2]})).unwrap();
            }
            // The script's worker reaches its inner command only after the newer admission.
            let script = script.run(&Control::stoppable()).unwrap();
            let newer = newer.run(&Control::stoppable()).unwrap();
            if script_lands_first {
                read_land(&mut s, script).unwrap();
                let mark = s.notice_mark();
                assert_eq!(read_land(&mut s, newer).unwrap()["similar"][0]["row"], 1);
                if user_selects {
                    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("without replacing the current selection")));
                } else {
                    assert!(s.notices_since(mark).is_empty(), "an earlier script cannot invalidate later selection intent");
                }
            } else {
                read_land(&mut s, newer).unwrap();
                read_land(&mut s, script).unwrap();
            }
            assert_eq!(
                s.map().layer(id).unwrap().selection,
                if user_selects { vec![2] } else { vec![1, 2] },
                "the later intent owns selection"
            );
        }
    }
}
