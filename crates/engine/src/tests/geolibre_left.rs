//! A plugin command's `gp.run` of a GeoLibre tool in the web app (#3890): left to the app, whose
//! runner (here, pretend) answers on a later turn, and the command runs again with what it gave.
//! The tool list is process-wide, so each test runs in a process of its own.

use super::{isolate_process_test, utm_tiff_b64};
use crate::cmd::gp::{BROWSER_STAGED_ROOM, ExternalOutput, ExternalRun, external_complete, external_load_manifests, external_start};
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

/// Bytes in a run's files, worked out independently of the production accounting helper.
fn staged_bytes(run: &ExternalRun) -> u64 {
    run.files.iter().map(|(_, data)| u64::try_from(data.capacity()).unwrap()).sum()
}

/// The exact refusal text, with its figures worked out independently of the production helper.
fn bytes_refusal(name: &str, held: u64, add: Option<u64>, cap: u64) -> String {
    let up = |bytes: u64| bytes.saturating_mul(10).div_ceil(1 << 20);
    let down = |bytes: u64| bytes.saturating_mul(10) / (1 << 20);
    let mb = |tenths: u64| format!("{}.{:01}", tenths / 10, tenths % 10);
    match add {
        Some(add) => format!(
            "{name}: GeoLibre runs already waiting hold about {} MB of copied input layers, and this one would add about {} MB, more than the {} MB the web app keeps for them; run it again once they have finished, or filter or select the features it needs, or clip its input layers to new layers first",
            mb(up(held)),
            mb(up(add)),
            mb(down(cap))
        ),
        None => format!(
            "{name}: GeoLibre runs already waiting hold about {} MB of copied input layers, at or past the {} MB the web app keeps for them; run it again once they have finished",
            mb(up(held)),
            mb(down(cap))
        ),
    }
}

#[test]
fn a_tools_pane_geolibre_run_past_the_staged_byte_limit_is_refused_without_a_trace() {
    if isolate_process_test("tests::geolibre_left::a_tools_pane_geolibre_run_past_the_staged_byte_limit_is_refused_without_a_trace") {
        return;
    }
    let (mut s, _) = session("eng-gl-byte-pane", true);
    let first = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    let bytes = staged_bytes(&first);
    let cap = bytes.saturating_mul(2).saturating_sub(1);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(cap)));
    let (started, pending, notices) = (s.started.len(), s.next_pending, s.notice_mark());

    let error = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).err().unwrap();

    assert_eq!(error, bytes_refusal("Slope", bytes, Some(bytes), cap));
    assert_eq!(s.started.len(), started, "no run is added or evicted");
    assert_eq!(s.next_pending, pending, "no id is consumed");
    assert!(s.notices_since(notices).is_empty(), "no staging notice is left");
    rustgis_plugins::unload("eng-gl-byte-pane");
}

#[test]
fn staged_byte_accounting_uses_buffer_capacity() {
    if isolate_process_test("tests::geolibre_left::staged_byte_accounting_uses_buffer_capacity") {
        return;
    }
    let (mut s, _) = session("eng-gl-byte-capacity", true);
    let mut data = Vec::with_capacity(32);
    data.push(0);
    let files = std::sync::Arc::new(vec![("held.tif".to_string(), data)]);
    s.staged_geolibre_files.push(std::sync::Arc::downgrade(&files));
    let held = u64::try_from(files[0].1.capacity()).unwrap();
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(held)));

    let error = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).err().unwrap();

    assert_eq!(error, bytes_refusal("Slope", held, None, held));
    rustgis_plugins::unload("eng-gl-byte-capacity");
}

#[test]
fn a_plugins_geolibre_run_past_the_staged_byte_limit_leaves_nothing_to_run() {
    if isolate_process_test("tests::geolibre_left::a_plugins_geolibre_run_past_the_staged_byte_limit_leaves_nothing_to_run") {
        return;
    }
    let (mut s, _) = session("eng-gl-byte-plugin", true);
    let first = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    let bytes = staged_bytes(&first);
    let cap = bytes.saturating_mul(2).saturating_sub(1);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(cap)));
    // A slot can go while the runner still owns its copy (cancellation, eviction or a project
    // replacement). The weak accounting, not `started`, must carry that copy into the plugin call.
    s.started.clear();
    s.leave_downloads = true;
    s.call_requests = Some(Vec::new());

    let error = s.run("gp.run", &json!({"tool": "geolibre:slope", "params": {"input": "scene"}})).unwrap_err();

    assert_eq!(error, bytes_refusal("Slope", bytes, Some(bytes), cap));
    assert!(s.started.is_empty(), "no run is added");
    assert_eq!(s.call_requests.as_ref().map(Vec::len), Some(0));
    assert!(s.call_geolibre_runs.is_empty() && s.next_geolibre_run().is_none(), "nothing is left to run");
    rustgis_plugins::unload("eng-gl-byte-plugin");
}

#[test]
fn the_staged_byte_limit_accepts_its_exact_boundary() {
    if isolate_process_test("tests::geolibre_left::the_staged_byte_limit_accepts_its_exact_boundary") {
        return;
    }
    let (mut s, _) = session("eng-gl-byte-boundary", true);
    let first = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    let bytes = staged_bytes(&first);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes.saturating_mul(2))));

    let second = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();

    assert_eq!(staged_bytes(&second), bytes);
    assert_eq!(s.started.len(), 2);
    rustgis_plugins::unload("eng-gl-byte-boundary");
}

#[test]
fn a_first_geolibre_run_larger_than_the_staged_byte_limit_starts() {
    if isolate_process_test("tests::geolibre_left::a_first_geolibre_run_larger_than_the_staged_byte_limit_starts") {
        return;
    }
    let (mut s, _) = session("eng-gl-byte-first", true);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(1)));

    let run = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();

    assert!(staged_bytes(&run) > 1);
    assert_eq!(s.started.len(), 1);
    rustgis_plugins::unload("eng-gl-byte-first");
}

#[test]
fn completing_and_dropping_a_geolibre_run_frees_its_staged_room() {
    if isolate_process_test("tests::geolibre_left::completing_and_dropping_a_geolibre_run_frees_its_staged_room") {
        return;
    }
    let (mut s, _) = session("eng-gl-byte-complete", true);
    let first = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    let bytes = staged_bytes(&first);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));
    let output = ran(&first);
    external_complete(&mut s, first.id, output).unwrap();
    drop(first);

    let next = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();

    assert_eq!(staged_bytes(&next), bytes);
    rustgis_plugins::unload("eng-gl-byte-complete");
}

#[test]
fn a_failed_and_dropped_geolibre_run_frees_its_staged_room() {
    if isolate_process_test("tests::geolibre_left::a_failed_and_dropped_geolibre_run_frees_its_staged_room") {
        return;
    }
    let (mut s, _) = session("eng-gl-byte-failed", true);
    let first = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    let bytes = staged_bytes(&first);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));
    external_complete(&mut s, first.id, Err("the runner failed".into())).unwrap();
    drop(first);

    assert!(external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).is_ok());
    rustgis_plugins::unload("eng-gl-byte-failed");
}

#[test]
fn a_cancelled_geolibre_run_keeps_its_room_until_the_runner_drops_it() {
    if isolate_process_test("tests::geolibre_left::a_cancelled_geolibre_run_keeps_its_room_until_the_runner_drops_it") {
        return;
    }
    let (mut s, command) = session("eng-gl-byte-cancel", true);
    ask(&mut s, &command, "scene").unwrap();
    let (run, running) = s.next_geolibre_run().unwrap().start();
    let bytes = staged_bytes(&run);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));
    s.geolibre_run_cancelled(&running);

    let held = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).err().unwrap();
    assert_eq!(held, bytes_refusal("Slope", bytes, None, bytes));
    drop(run);
    assert!(external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).is_ok());
    rustgis_plugins::unload("eng-gl-byte-cancel");
}

#[test]
fn the_full_staged_room_is_refused_before_an_input_is_staged() {
    if isolate_process_test("tests::geolibre_left::the_full_staged_room_is_refused_before_an_input_is_staged") {
        return;
    }
    let (mut s, _) = session("eng-gl-byte-before", true);
    let first = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    let bytes = staged_bytes(&first);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));

    let error = external_start(&mut s, "geolibre:slope", &json!({"input": "missing"})).err().unwrap();

    assert_eq!(error, bytes_refusal("Slope", bytes, None, bytes));
    assert_eq!(s.started.len(), 1);
    rustgis_plugins::unload("eng-gl-byte-before");
}

#[test]
fn a_geolibre_tool_with_no_staged_input_starts_when_the_room_is_full() {
    if isolate_process_test("tests::geolibre_left::a_geolibre_tool_with_no_staged_input_starts_when_the_room_is_full") {
        return;
    }
    external_load_manifests(
        &json!([
            {
                "id": "slope", "display_name": "Slope", "params": [
                    {"name": "input", "data_kind": "raster", "io_role": "input", "required": true},
                    {"name": "output", "data_kind": "raster", "io_role": "output"}
                ]
            },
            {
                "id": "constant", "display_name": "Constant", "params": [
                    {"name": "value", "data_kind": "number", "required": true, "schema": {"kind": "scalar"}},
                    {"name": "output", "data_kind": "raster", "io_role": "output"}
                ]
            }
        ])
        .to_string(),
    )
    .unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": utm_tiff_b64()})).unwrap();
    let first = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(staged_bytes(&first))));

    let run = external_start(&mut s, "geolibre:constant", &json!({"value": 2})).unwrap();

    assert!(run.files.is_empty(), "the number-only tool stages no input");
}

#[test]
fn opening_a_new_project_does_not_forget_staged_files_the_runner_holds() {
    if isolate_process_test("tests::geolibre_left::opening_a_new_project_does_not_forget_staged_files_the_runner_holds") {
        return;
    }
    let (mut s, _) = session("eng-gl-byte-project", true);
    let run = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).unwrap();
    let bytes = staged_bytes(&run);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));
    s.run("project.new", &json!({})).unwrap();

    let held = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).err().unwrap();
    assert_eq!(held, bytes_refusal("Slope", bytes, None, bytes));
    drop(run);
    let unstaged = external_start(&mut s, "geolibre:slope", &json!({"input": "scene"})).err().unwrap();
    assert_eq!(unstaged, "there is no layer or file named 'scene'");
    assert!(s.staged_geolibre_files.is_empty(), "the dead weak entry was pruned");
    rustgis_plugins::unload("eng-gl-byte-project");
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
    let bytes = staged_bytes(&s.url_waits.runs[0].run);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));
    // Run again before the app took its run: the later call replaces it.
    ask(&mut s, &command, "other").unwrap();
    assert_eq!(s.started.len(), 1, "the replaced run's staged files go");
    let (run, _) = s.next_geolibre_run().unwrap().start();
    assert!(run.argv.iter().any(|a| a.contains("other")), "{:?}", run.argv);
    assert!(s.next_geolibre_run().is_none());
    rustgis_plugins::unload("eng-gl-replaced");
}

#[test]
fn a_replacement_leaves_out_every_queued_geolibre_run_it_gives_up() {
    if isolate_process_test("tests::geolibre_left::a_replacement_leaves_out_every_queued_geolibre_run_it_gives_up") {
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
    for name in ["scene", "other", "replacement"] {
        s.run("layer.addDataBytes", &json!({"fileName": format!("{name}.tif"), "data": utm_tiff_b64()})).unwrap();
    }
    s.geolibre_runs_left = true;
    let id = "eng-gl-two-replaced";
    let run = |input| json!({"op": "gp.run", "params": {"tool": "geolibre:slope", "params": {"input": input}}});
    let own_and_shared = [run("other"), run("scene")];
    let replacement = run("replacement");
    let other_params = json!({"input": "other"});
    let replacement_params = json!({"input": "replacement"});
    let request = json!({"abi": 1, "kind": "command", "id": "f", "params": other_params, "lang": "en"}).to_string();
    let input_at = request.find("other").unwrap();
    let wasm = rustgis_plugins::testing::wasm_with_host_calls_by_command_and_byte(&[
        ('h', None, std::slice::from_ref(&own_and_shared[1])),
        ('f', Some((input_at, b'o')), &own_and_shared),
        ('f', Some((input_at, b'r')), std::slice::from_ref(&replacement)),
    ]);
    let manifest = rustgis_plugins::testing::manifest(id, &["edit", "files"]);
    let zip = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&zip).unwrap(), "test").unwrap();

    // `f` holds its own run and `h`'s shared run. Once `h` stops waiting, replacing `f` gives up both.
    s.run_leaving_downloads(&format!("plugin:{id}/h"), &json!({})).unwrap();
    s.run_leaving_downloads(&format!("plugin:{id}/f"), &other_params).unwrap();
    assert_eq!(s.url_waits.runs.len(), 2);
    let bytes = staged_bytes(&s.url_waits.runs[0].run);
    assert_eq!(staged_bytes(&s.url_waits.runs[1].run), bytes);
    s.plugin_retries.remove(0);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));

    s.run_leaving_downloads(&format!("plugin:{id}/f"), &replacement_params).unwrap();

    assert_eq!(s.url_waits.runs.len(), 1, "both replaced runs went, and the replacement remains");
    let (run, _) = s.next_geolibre_run().unwrap().start();
    assert!(run.argv.iter().any(|a| a.contains("replacement")), "{:?}", run.argv);
    rustgis_plugins::unload(id);
}

#[test]
fn another_commands_queued_geolibre_run_still_counts() {
    if isolate_process_test("tests::geolibre_left::another_commands_queued_geolibre_run_still_counts") {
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
    s.run("layer.addDataBytes", &json!({"fileName": "other.tif", "data": utm_tiff_b64()})).unwrap();
    s.geolibre_runs_left = true;
    let id = "eng-gl-other-command";
    let scene = json!({"op": "gp.run", "params": {"tool": "geolibre:slope", "params": {"input": "scene"}}});
    let other = json!({"op": "gp.run", "params": {"tool": "geolibre:slope", "params": {"input": "other"}}});
    let wasm = rustgis_plugins::testing::wasm_with_host_calls_by_command(&[('f', &[scene]), ('h', &[other])]);
    let manifest = rustgis_plugins::testing::manifest(id, &["edit", "files"]);
    let zip = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&zip).unwrap(), "test").unwrap();
    s.run_leaving_downloads(&format!("plugin:{id}/f"), &json!({})).unwrap();
    let bytes = staged_bytes(&s.url_waits.runs[0].run);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));

    let error = s.run_leaving_downloads(&format!("plugin:{id}/h"), &json!({})).unwrap_err();

    assert!(error.contains(&bytes_refusal("Slope", bytes, None, bytes)), "{error}");
    assert_eq!(s.url_waits.runs.len(), 1, "the other command's run stays queued");
    rustgis_plugins::unload(id);
}

#[test]
fn a_shared_queued_geolibre_run_still_counts_for_a_commands_replacement() {
    if isolate_process_test("tests::geolibre_left::a_shared_queued_geolibre_run_still_counts_for_a_commands_replacement") {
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
    s.run("layer.addDataBytes", &json!({"fileName": "other.tif", "data": utm_tiff_b64()})).unwrap();
    s.geolibre_runs_left = true;
    let id = "eng-gl-other-command";
    let scene = json!({"op": "gp.run", "params": {"tool": "geolibre:slope", "params": {"input": "scene"}}});
    let other = json!({"op": "gp.run", "params": {"tool": "geolibre:slope", "params": {"input": "other"}}});
    let scene_params = json!({"input": "scene"});
    let other_params = json!({"input": "other"});
    let request = json!({"abi": 1, "kind": "command", "id": "f", "params": scene_params, "lang": "en"}).to_string();
    let input_at = request.find("scene").unwrap();
    let wasm = rustgis_plugins::testing::wasm_with_host_calls_by_command_and_byte(&[
        ('f', Some((input_at, b's')), std::slice::from_ref(&scene)),
        ('f', Some((input_at, b'o')), std::slice::from_ref(&other)),
        ('h', None, std::slice::from_ref(&scene)),
    ]);
    let manifest = rustgis_plugins::testing::manifest(id, &["edit", "files"]);
    let zip = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&zip).unwrap(), "test").unwrap();
    // `h` asks first, so the queued run is named for it; `f` then waits for the same one.
    s.run_leaving_downloads(&format!("plugin:{id}/h"), &json!({})).unwrap();
    s.run_leaving_downloads(&format!("plugin:{id}/f"), &scene_params).unwrap();
    assert_eq!(s.url_waits.runs.len(), 1, "the commands share one queued run");
    let bytes = staged_bytes(&s.url_waits.runs[0].run);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));

    // A different command input starts `f` over, but `h` still waits for its old queued run.
    let error = s.run_leaving_downloads(&format!("plugin:{id}/f"), &other_params).unwrap_err();

    assert!(error.contains(&bytes_refusal("Slope", bytes, None, bytes)), "{error}");
    assert_eq!(s.url_waits.runs.len(), 1, "the other command's run stays queued");

    // Once `h` no longer waits, replacing `f` drops the run, though it is still named for `h`.
    s.plugin_retries.remove(0);
    s.run_leaving_downloads(&format!("plugin:{id}/f"), &other_params).unwrap();
    assert_eq!(s.url_waits.runs.len(), 1, "the old run went with its last waiting command");
    let (run, _) = s.next_geolibre_run().unwrap().start();
    assert!(run.argv.iter().any(|a| a.contains("other")), "{:?}", run.argv);
    rustgis_plugins::unload(id);
}

#[test]
fn a_geolibre_run_the_app_took_still_counts_for_its_commands_replacement() {
    if isolate_process_test("tests::geolibre_left::a_geolibre_run_the_app_took_still_counts_for_its_commands_replacement") {
        return;
    }
    let (mut s, command) = session("eng-gl-taken-replacement", true);
    s.run("layer.addDataBytes", &json!({"fileName": "other.tif", "data": utm_tiff_b64()})).unwrap();
    ask(&mut s, &command, "scene").unwrap();
    let (run, _running) = s.next_geolibre_run().unwrap().start();
    let bytes = staged_bytes(&run);
    BROWSER_STAGED_ROOM.with(|room| room.set(Some(bytes)));

    let error = ask(&mut s, &command, "other").unwrap_err();

    assert!(error.contains(&bytes_refusal("Slope", bytes, None, bytes)), "{error}");
    assert_eq!(staged_bytes(&run), bytes, "the runner still owns its files");
    rustgis_plugins::unload("eng-gl-taken-replacement");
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

/// Inverse PCA's `pca_report` is text that may name a table or layer, which is refused like any
/// other input when the same command made it (#5948). One there before the command is read as ever.
#[test]
fn a_geolibre_report_made_in_the_same_plugin_command_is_refused() {
    if isolate_process_test("tests::geolibre_left::a_geolibre_report_made_in_the_same_plugin_command_is_refused") {
        return;
    }
    external_load_manifests(
        &json!([{
            "id": "inverse_pca", "display_name": "Inverse PCA", "params": [
                {"name": "inputs", "data_kind": "raster", "io_role": "input", "required": true, "schema": {"cardinality": "multiple"}},
                {"name": "pca_report", "data_kind": "json", "io_role": "input", "required": true,
                 "schema": {"kind": "input", "mode": "existing", "dataset": {"kind": "json"}, "cardinality": "single"}},
                {"name": "output", "data_kind": "raster", "io_role": "output"}
            ]
        }])
        .to_string(),
    )
    .unwrap();
    let id = "eng-gl-report-same-call";
    let rows = json!({"fileName": "report.csv", "text": "component\n1\n", "name": "report"});
    let points = json!({"fileName": "report.csv", "text": "lon,lat,component\n1,2,1\n", "name": "report"});
    let inverse = json!({"tool": "geolibre:inverse_pca", "params": {"inputs": "scene", "pca_report": "report"}});
    let mut wrong = Vec::new();
    for (what, made) in [("table", &rows), ("layer", &points)] {
        for before in [false, true] {
            let mut s = Session::new(Project::default());
            s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": utm_tiff_b64()})).unwrap();
            if before {
                s.run("layer.addDataText", made).unwrap();
            }
            s.geolibre_runs_left = true;
            let run = json!({"op": "gp.run", "params": inverse});
            let add = json!({"op": "layer.addDataText", "params": made});
            let wasm = rustgis_plugins::testing::wasm_with_host_calls(&if before { vec![run] } else { vec![add, run] });
            let manifest = rustgis_plugins::testing::manifest(id, &["edit", "files"]);
            let zip = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
            rustgis_plugins::load(rustgis_plugins::Package::from_zip(&zip).unwrap(), "test").unwrap();

            let answer = s.run_leaving_downloads(&format!("plugin:{id}/h"), &json!({}));
            let refused = answer.as_ref().is_err_and(|e| e.contains(&format!("{what} 'report' was created in this plugin command")));
            if refused == before || (!before && (!s.started.is_empty() || s.next_geolibre_run().is_some())) {
                wrong.push(format!("{what}, before {before}: {answer:?}"));
            }
            rustgis_plugins::unload(id);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // Nor can one script do both: a plugin that could run one would bind the report before it is made.
    let mut s = Session::new(Project::default());
    let package = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package(id, &["edit", "files"])).unwrap();
    rustgis_plugins::load(package, "test").unwrap();
    let script = format!("layer.addDataText {rows}\ngp.run {inverse}");
    let err = s.run_leaving_downloads(&format!("plugin:{id}/f"), &json!({"op": "script.run", "params": {"script": script}})).unwrap_err();
    assert!(err.contains("cannot run 'script.run'"), "{err}");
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
