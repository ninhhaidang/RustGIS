//! A plugin command's `gp.run` of a GeoLibre tool in the web app (#3890): left to the app, whose
//! runner (here, pretend) answers on a later turn, and the command runs again with what it gave.
//! The tool list is process-wide, so each test runs in a process of its own.

use super::{isolate_process_test, utm_tiff_b64};
use crate::cmd::gp::{ExternalOutput, ExternalRun, external_load_manifests, external_start};
use crate::{CmdResult, Project, Session};
use serde_json::json;

/// A session where plugin commands leave GeoLibre runs to the app, with the raster "scene", the
/// Slope tool listed (as loading the browser's runner lists it) when `listed`, and the test plugin
/// `plugin`: its forwarding command's id.
fn session(plugin: &str, listed: bool) -> (Session, String) {
    if listed {
        external_load_manifests(
            &json!([{
                "id": "slope", "display_name": "Slope", "params": [
                    {"name": "input", "data_kind": "raster", "io_role": "input", "required": true},
                    {"name": "output", "data_kind": "raster", "io_role": "output"}
                ]
            }])
            .to_string(),
        )
        .unwrap();
    }
    let mut s = Session::new(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": utm_tiff_b64()})).unwrap();
    s.geolibre_runs_left = true;
    let package = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package(plugin, &["edit", "files"])).unwrap();
    rustgis_plugins::load(package, "test").unwrap();
    (s, format!("plugin:{plugin}/f"))
}

/// The plugin command, run as the app runs one, running Slope on `input`.
fn ask(s: &mut Session, command: &str, input: &str) -> CmdResult {
    s.run_leaving_downloads(command, &json!({"op": "gp.run", "params": {"tool": "geolibre:slope", "params": {"input": input}}}))
}

/// What the runner answers: the staged input written back as the output.
fn ran(run: &ExternalRun) -> ExternalOutput {
    let output = run.argv.iter().find_map(|a| a.strip_prefix("--output=/work/")).unwrap().to_string();
    Ok((vec![(output, run.files[0].1.clone())], vec![]))
}

#[test]
fn a_plugins_geolibre_run_is_left_to_the_app_and_its_command_runs_again() {
    if isolate_process_test("tests::geolibre_left::a_plugins_geolibre_run_is_left_to_the_app_and_its_command_runs_again") {
        return;
    }
    let (mut s, command) = session("eng-gl-left", true);
    let before = s.map().layers.len();
    assert_eq!(ask(&mut s, &command, "scene").unwrap(), json!({"pending": true, "running": ["geolibre:slope"]}));
    assert_eq!(s.map().layers.len(), before, "nothing is added yet");
    let left = s.next_geolibre_run().unwrap();
    assert!(s.next_geolibre_run().is_none(), "one run");
    let (run, running) = left.start();
    assert_eq!((run.tool.as_str(), running.name.as_str(), running.command.as_str()), ("slope", "Slope", command.as_str()));
    assert!(s.poll_plugin_retries().is_empty(), "the command waits for its run");
    s.geolibre_run_landed(&running, ran(&run));
    assert_eq!(s.map().layers.len(), before + 1, "applied as gp.finish applies it");
    assert!(s.project.gp_history.last().is_some_and(|h| h.ok && h.tool == "Slope"));
    let again = s.poll_plugin_retries();
    assert_eq!(again.len(), 1, "it ran again");
    let answer = again[0].1.as_ref().unwrap();
    assert_eq!(answer["layers"].as_array().map(Vec::len), Some(1), "{answer}");
    assert_eq!(s.map().layers.len(), before + 1, "added once");
    assert!(s.started.is_empty() && !s.plugin_retries_waiting());
    rustgis_plugins::unload("eng-gl-left");
}

#[test]
fn a_cancelled_geolibre_run_answers_its_command_cancelled() {
    if isolate_process_test("tests::geolibre_left::a_cancelled_geolibre_run_answers_its_command_cancelled") {
        return;
    }
    let (mut s, command) = session("eng-gl-cancel", true);
    let before = s.map().layers.len();
    ask(&mut s, &command, "scene").unwrap();
    let (run, running) = s.next_geolibre_run().unwrap().start();
    let still = run.still();
    s.geolibre_run_cancelled(&running);
    assert!(!still(), "a runner that hasn't started it doesn't");
    let again = s.poll_plugin_retries();
    assert_eq!(again.len(), 1, "it ran again");
    assert_eq!(again[0].1, Err("Forward: [error.operation-cancelled] Slope was cancelled".to_string()));
    assert_eq!(s.map().layers.len(), before, "nothing is applied");
    assert!(s.started.is_empty() && !s.plugin_retries_waiting());
    // An answer the runner gives after is refused, and said.
    let mark = s.notice_mark();
    s.geolibre_run_landed(&running, ran(&run));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said, ["Slope: it finished after its plugin command stopped waiting, so its result wasn't added"]);
    assert_eq!(s.map().layers.len(), before);
    rustgis_plugins::unload("eng-gl-cancel");
}

#[test]
fn a_geolibre_run_waits_for_the_runner_to_be_loaded() {
    if isolate_process_test("tests::geolibre_left::a_geolibre_run_waits_for_the_runner_to_be_loaded") {
        return;
    }
    // Empty manifests make the tool list empty deterministically, even if a native runner is installed.
    external_load_manifests("[]").unwrap();
    let (mut s, command) = session("eng-gl-unloaded", false);
    assert!(crate::cmd::gp::geolibre_tools().is_empty());
    let e = ask(&mut s, &command, "scene").unwrap_err();
    assert_eq!(e, "Forward: geolibre:slope: load the GeoLibre tools in the Tools pane first (about 25 MB), then run the command again");
    assert!(s.next_geolibre_run().is_none() && !s.plugin_retries_waiting() && s.started.is_empty(), "nothing is left to run");
    rustgis_plugins::unload("eng-gl-unloaded");
}

#[test]
fn geolibre_runs_in_one_call_start_one_at_a_time() {
    if isolate_process_test("tests::geolibre_left::geolibre_runs_in_one_call_start_one_at_a_time") {
        return;
    }
    let (mut s, _) = session("eng-gl-once", true);
    s.run("layer.addDataBytes", &json!({"fileName": "other.tif", "data": utm_tiff_b64()})).unwrap();
    // Inside a plugin's call the app runs.
    s.leave_downloads = true;
    s.call_requests = Some(Vec::new());
    let slope = json!({"tool": "geolibre:slope", "params": {"input": "scene"}});
    assert_eq!(s.run("gp.run", &slope).unwrap(), json!({"pending": true}));
    assert_eq!(s.run("gp.run", &slope).unwrap(), json!({"pending": true}), "the same call again");
    let named = json!({"tool": "GeoLibre:slope", "params": {"input": "scene"}});
    assert_eq!(s.run("gp.run", &named).unwrap(), json!({"pending": true}), "the same tool named in another case");
    let other = json!({"tool": "geolibre:slope", "params": {"input": "other"}});
    assert_eq!(s.run("gp.run", &other).unwrap(), json!({"pending": true}), "left for the run again");
    assert_eq!(s.call_geolibre_runs.len(), 1, "one run is started");
    assert_eq!(s.started.len(), 1);
    assert_eq!(s.call_requests.as_ref().map(Vec::len), Some(1));
    rustgis_plugins::unload("eng-gl-once");
}

#[test]
fn a_plugins_geolibre_run_past_the_limit_is_refused() {
    if isolate_process_test("tests::geolibre_left::a_plugins_geolibre_run_past_the_limit_is_refused") {
        return;
    }
    let (mut s, _) = session("eng-gl-limit", true);
    for _ in 0..8 {
        external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    }
    s.leave_downloads = true;
    s.call_requests = Some(Vec::new());
    let e = s.run("gp.run", &json!({"tool": "geolibre:slope", "params": {"input": "scene"}})).unwrap_err();
    assert_eq!(e, "Slope: 8 GeoLibre runs are waiting already; run the command again once they have finished");
    assert_eq!(s.started.len(), 8, "none dropped");
    assert_eq!(s.call_requests.as_ref().map(Vec::len), Some(0), "nothing is left to run");
    rustgis_plugins::unload("eng-gl-limit");
}

#[test]
fn a_replaced_commands_queued_geolibre_run_is_given_up() {
    if isolate_process_test("tests::geolibre_left::a_replaced_commands_queued_geolibre_run_is_given_up") {
        return;
    }
    let (mut s, command) = session("eng-gl-replaced", true);
    s.run("layer.addDataBytes", &json!({"fileName": "other.tif", "data": utm_tiff_b64()})).unwrap();
    ask(&mut s, &command, "scene").unwrap();
    // Run again before the app took its run: the later call replaces it.
    ask(&mut s, &command, "other").unwrap();
    assert_eq!(s.started.len(), 1, "the replaced run's staged files go");
    let (run, _) = s.next_geolibre_run().unwrap().start();
    assert!(run.argv.iter().any(|a| a.contains("other")), "{:?}", run.argv);
    assert!(s.next_geolibre_run().is_none());
    rustgis_plugins::unload("eng-gl-replaced");
}

#[test]
fn a_failed_command_forgets_the_geolibre_runs_it_left() {
    if isolate_process_test("tests::geolibre_left::a_failed_command_forgets_the_geolibre_runs_it_left") {
        return;
    }
    let (mut s, command) = session("eng-gl-rollback", true);
    let r = s.guarded("Test", true, |s| {
        s.leave_test_geolibre_run("geolibre:slope", &json!({"input": "scene"}), &command)?;
        Err("the command failed".into())
    });
    assert_eq!(r, Err("the command failed".to_string()));
    assert!(s.started.is_empty(), "its run holds no staged files, nor counts toward the limit");
    assert!(s.next_geolibre_run().is_none());
    rustgis_plugins::unload("eng-gl-rollback");
}

#[test]
fn a_refused_geolibre_completion_retires_its_started_slot() {
    if isolate_process_test("tests::geolibre_left::a_refused_geolibre_completion_retires_its_started_slot") {
        return;
    }
    let (mut s, command) = session("eng-gl-retire", true);
    // Repeat past MAX_ASYNC_RUNS (8): each refused completion must free its slot in `s.started`.
    for i in 0..9 {
        let name = format!("scene-{i}");
        s.run("layer.addDataBytes", &json!({"fileName": format!("{name}.tif"), "data": utm_tiff_b64()})).unwrap();
        assert_eq!(ask(&mut s, &command, &name).unwrap(), json!({"pending": true, "running": ["geolibre:slope"]}));
        let (run, running) = s.next_geolibre_run().unwrap().start();
        // Removing the input layer makes `external_complete`'s continuation check fail.
        s.run("layer.remove", &json!({"layer": name})).unwrap();
        s.geolibre_run_landed(&running, ran(&run));
        assert!(s.started.is_empty(), "refused completion must retire its started slot (iteration {i})");
        let again = s.poll_plugin_retries();
        assert_eq!(again.len(), 1);
        assert!(again[0].1.is_err());
    }
    rustgis_plugins::unload("eng-gl-retire");
}

#[test]
fn a_geolibre_run_refuses_an_input_created_in_the_same_plugin_command() {
    if isolate_process_test("tests::geolibre_left::a_geolibre_run_refuses_an_input_created_in_the_same_plugin_command") {
        return;
    }
    external_load_manifests(
        &json!([{
            "id": "slope", "display_name": "Slope", "params": [
                {"name": "input", "data_kind": "raster", "io_role": "input", "required": true},
                {"name": "output", "data_kind": "raster", "io_role": "output"}
            ]
        }])
        .to_string(),
    )
    .unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": utm_tiff_b64()})).unwrap();
    s.geolibre_runs_left = true;
    let id = "eng-gl-same-call";
    let wasm = rustgis_plugins::testing::wasm_with_host_calls(&[
        json!({"op": "layer.addDataBytes", "params": {"fileName": "prepared.tif", "data": utm_tiff_b64()}}),
        json!({"op": "gp.run", "params": {"tool": "geolibre:slope", "params": {"input": "prepared"}}}),
    ]);
    let manifest = rustgis_plugins::testing::manifest(id, &["edit", "files"]);
    let zip = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&zip).unwrap(), "test").unwrap();

    let err = s.run_leaving_downloads(&format!("plugin:{id}/h"), &json!({})).unwrap_err();
    assert!(err.contains("prepared"), "error should name the created layer: {err}");
    assert!(s.started.is_empty() && s.next_geolibre_run().is_none() && !s.plugin_retries_waiting());
    rustgis_plugins::unload(id);
}

#[test]
fn a_geolibre_file_input_created_in_the_same_plugin_command_is_refused() {
    if isolate_process_test("tests::geolibre_left::a_geolibre_file_input_created_in_the_same_plugin_command_is_refused") {
        return;
    }
    external_load_manifests(
        &json!([{
            "id": "copy_file", "display_name": "Copy File", "params": [
                {"name": "input", "data_kind": "file", "io_role": "input", "required": true},
                {"name": "output", "data_kind": "raster", "io_role": "output"}
            ]
        }])
        .to_string(),
    )
    .unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": utm_tiff_b64()})).unwrap();
    s.geolibre_runs_left = true;
    let id = "eng-gl-file-same-call";
    let wasm = rustgis_plugins::testing::wasm_with_host_calls(&[
        json!({"op": "layer.addDataBytes", "params": {"fileName": "prepared.tif", "data": utm_tiff_b64()}}),
        json!({"op": "gp.run", "params": {"tool": "geolibre:copy_file", "params": {"input": "prepared"}}}),
    ]);
    let manifest = rustgis_plugins::testing::manifest(id, &["edit", "files"]);
    let zip = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&zip).unwrap(), "test").unwrap();

    let err = s.run_leaving_downloads(&format!("plugin:{id}/h"), &json!({})).unwrap_err();
    assert!(err.contains("prepared"), "error should name the created layer: {err}");
    assert!(s.started.is_empty() && s.next_geolibre_run().is_none() && !s.plugin_retries_waiting());
    rustgis_plugins::unload(id);
}

#[test]
fn an_unloaded_geolibre_call_without_permission_reports_the_permission_error() {
    if isolate_process_test("tests::geolibre_left::an_unloaded_geolibre_call_without_permission_reports_the_permission_error") {
        return;
    }
    external_load_manifests("[]").unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": utm_tiff_b64()})).unwrap();
    s.geolibre_runs_left = true;
    let id = "eng-gl-no-files-perm";
    // Only `edit`, missing `files` which a GeoLibre run requires.
    let package = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package(id, &["edit"])).unwrap();
    rustgis_plugins::load(package, "test").unwrap();

    let err = ask(&mut s, &format!("plugin:{id}/f"), "scene").unwrap_err();
    assert!(err.contains("permission"), "expected permission refusal, got: {err}");
    assert!(!err.contains("load the GeoLibre tools"), "must not show load hint before permission check: {err}");
    rustgis_plugins::unload(id);
}
