//! The Assistant's `gp.run` of a GeoLibre tool in the web app (#3890): left to the browser's
//! runner (here, pretend), which answers on a later turn, and the call waits for it as for a read.
//! The tool list is process-wide, so each test runs in a process of its own.

use rustgis_engine::cmd::gp::{ExternalOutput, ExternalRun, external_load_manifests};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

use super::open_guard::isolated;
use crate::agent::{Agent, Entry, Step};

/// A session that leaves GeoLibre runs to the app, with the raster "scene", and the Slope tool
/// listed (as loading the browser's runner lists it) when `listed`.
fn session(listed: bool) -> Session {
    use base64::Engine;
    use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    if listed {
        let slope = json!([{"id": "slope", "display_name": "Slope", "params": [
            {"name": "input", "data_kind": "raster", "io_role": "input", "required": true},
            {"name": "output", "data_kind": "raster", "io_role": "output"}
        ]}]);
        external_load_manifests(&slope.to_string()).unwrap();
    } else {
        // An empty list, deterministically, even where a native runner is installed.
        external_load_manifests("[]").unwrap();
    }
    let gt = GeoTransform { origin_x: 497_000.0, origin_y: 4_651_000.0, pixel_width: 500.0, pixel_height: -500.0 };
    let band = (0..48).map(|i| (i * 5 % 256) as f32).collect();
    let r = Raster::new("utm", 8, 6, vec![band], gt, Crs::from_epsg(32617).unwrap(), None, ColorHint::Gray, "UInt8").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
    let mut s = Session::new(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": data})).unwrap();
    s.set_geolibre_runs_left(true);
    s
}

/// The Assistant, approved, asking for Slope on "scene": the step its call leaves.
fn ask(s: &mut Session) -> (Agent, Step) {
    let mut a = Agent::new(super::cfg("openai"), s);
    let Step::Send(_) = a.ask("slope of the scene", s) else { panic!("expected a request") };
    let args = json!({"tool": "geolibre:slope", "params": {"input": "scene"}});
    let mut step = a.receive(a.generation(), super::ok(super::call("gl1", "run_tool", args)), s);
    if step == Step::Confirm {
        step = super::answer(&mut a, true, false, s);
    }
    (a, step)
}

/// What the runner answers: the staged input written back as the output.
fn ran(run: &ExternalRun) -> ExternalOutput {
    let output = run.argv.iter().find_map(|a| a.strip_prefix("--output=/work/")).unwrap().to_string();
    Ok((vec![(output, run.files[0].1.clone())], vec![]))
}

/// The Assistant's last tool result, and whether it failed.
fn last_result(a: &Agent) -> (Value, bool) {
    a.transcript
        .iter()
        .rev()
        .find_map(|entry| match entry {
            Entry::Tool { result, error, .. } => Some((serde_json::from_str(result).unwrap_or_else(|_| json!(result)), *error)),
            _ => None,
        })
        .expect("a tool result")
}

/// The call waits for the run: nothing is added until the runner answers, the run is handed to
/// the app once, and its answer is applied as the Tools pane's is (one Undo step, a history
/// entry) and becomes the call's result, after which the Assistant goes on with its reply.
#[test]
fn the_assistants_geolibre_run_waits_for_the_web_runner() {
    if isolated("tests::geolibre_web::the_assistants_geolibre_run_waits_for_the_web_runner") {
        return;
    }
    let mut s = session(true);
    let (mut a, step) = ask(&mut s);
    assert_eq!(step, Step::Read, "the call waits for the runner");
    assert_eq!(s.map().layers.len(), 1, "nothing is added yet");
    let left = a.take_geolibre_run().expect("the run, for the app to start");
    assert!(a.take_geolibre_run().is_none(), "handed over once");
    let (run, running) = left.start();
    assert_eq!(running.name, "Slope");
    let step = a.finish_geolibre_run(a.generation(), &running, Some(ran(&run)), &mut s);
    assert!(matches!(step, Step::Send(_)), "the reply goes on: {step:?}");
    assert_eq!(s.map().layers.len(), 2, "applied as gp.finish applies it");
    assert!(s.project.gp_history.last().is_some_and(|h| h.ok && h.tool == "Slope"));
    let (result, error) = last_result(&a);
    assert!(!error && result.get("pending").is_none(), "{result}");
    assert_eq!(result["layersAdded"], json!(["Slope"]), "what applying it answered: {result}");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.map().layers.len(), 1, "one Undo step takes it back");
}

/// Cancel answers the call with the cancelled error and applies nothing; a run whose Assistant
/// was stopped, or whose conversation was cleared while a new call waits for another run, is
/// dropped when it lands, nothing applied either, and the new call still waits for its own.
#[test]
fn a_cancelled_or_stopped_geolibre_run_adds_nothing() {
    if isolated("tests::geolibre_web::a_cancelled_or_stopped_geolibre_run_adds_nothing") {
        return;
    }
    let mut s = session(true);
    let (mut a, _) = ask(&mut s);
    let (run, running) = a.take_geolibre_run().unwrap().start();
    let step = a.finish_geolibre_run(a.generation(), &running, None, &mut s);
    assert!(matches!(step, Step::Send(_)), "the reply goes on: {step:?}");
    assert_eq!(last_result(&a), (json!({"error": "[error.operation-cancelled] Slope was cancelled"}), true));
    assert!(!(run.still())(), "a runner that hasn't started it doesn't");
    assert_eq!(a.finish_geolibre_run(a.generation(), &running, Some(ran(&run)), &mut s), Step::Done);
    assert_eq!(s.map().layers.len(), 1, "nothing is applied");

    let (mut a, _) = ask(&mut s);
    let (run, running) = a.take_geolibre_run().unwrap().start();
    a.stop();
    assert_eq!(a.finish_geolibre_run(a.generation(), &running, Some(ran(&run)), &mut s), Step::Done);
    assert_eq!(s.map().layers.len(), 1, "nothing is applied after Stop");
    assert!(!(run.still())());

    let (mut a, _) = ask(&mut s);
    let (old, old_running) = a.take_geolibre_run().unwrap().start();
    a.clear();
    let Step::Send(_) = a.ask("slope of the scene", &s) else { panic!("expected a request") };
    let args = json!({"tool": "geolibre:slope", "params": {"input": "scene"}});
    let mut step = a.receive(a.generation(), super::ok(super::call("gl2", "run_tool", args)), &mut s);
    if step == Step::Confirm {
        step = super::answer(&mut a, true, false, &mut s);
    }
    assert_eq!(step, Step::Read);
    let new = a.take_geolibre_run().unwrap();
    assert_eq!(a.finish_geolibre_run(a.generation(), &old_running, Some(ran(&old)), &mut s), Step::Done);
    assert_eq!(s.map().layers.len(), 1, "the old conversation's run isn't the new call's");
    assert!(a.waits_for_geolibre_run(new.run.id) && !a.waits_for_geolibre_run(old.id));
}

/// With 8 GeoLibre runs waiting already, the call is refused at once, saying so, and nothing is
/// left to run.
#[test]
fn a_ninth_waiting_geolibre_run_is_refused() {
    if isolated("tests::geolibre_web::a_ninth_waiting_geolibre_run_is_refused") {
        return;
    }
    let mut s = session(true);
    let waiting: Vec<_> = (0..8)
        .map(|_| {
            let (mut a, step) = ask(&mut s);
            assert_eq!(step, Step::Read);
            a.take_geolibre_run().unwrap()
        })
        .collect();
    let (mut a, step) = ask(&mut s);
    assert!(matches!(step, Step::Send(_)), "refused at once: {step:?}");
    let error = "Slope: 8 GeoLibre runs are waiting already; run the command again once they have finished";
    assert_eq!(last_result(&a), (json!({"error": error}), true));
    assert!(a.take_geolibre_run().is_none());
    assert_eq!((waiting.len(), s.map().layers.len()), (8, 1));
}

/// Before the user has loaded the GeoLibre tools, the call is refused at once, saying to load
/// them, and nothing is left to run.
#[test]
fn the_assistant_is_told_to_load_the_geolibre_tools_first() {
    if isolated("tests::geolibre_web::the_assistant_is_told_to_load_the_geolibre_tools_first") {
        return;
    }
    let mut s = session(false);
    let (mut a, step) = ask(&mut s);
    assert!(matches!(step, Step::Send(_)), "refused at once: {step:?}");
    let error = "geolibre:slope: load the GeoLibre tools in the Tools pane first (about 25 MB), then run the command again";
    assert_eq!(last_result(&a), (json!(error), true), "refused before it runs, as said");
    assert!(a.take_geolibre_run().is_none());
}

/// Opening another project or switching the active map invalidates ownership of a waiting GeoLibre
/// run before it starts or lands: `waits_for_geolibre_run_in` turns false, and finishing with
/// `None` drops the run and interrupts the waiting call instead of leaving it stuck.
#[test]
fn opening_another_project_invalidates_a_waiting_geolibre_run() {
    if isolated("tests::geolibre_web::opening_another_project_invalidates_a_waiting_geolibre_run") {
        return;
    }
    let mut s = session(true);
    let (mut a, step) = ask(&mut s);
    assert_eq!(step, Step::Read);
    let left = a.take_geolibre_run().unwrap();
    let id = left.run.id;
    let still = left.run.still();
    assert!(a.waits_for_geolibre_run_in(id, &s));

    s.run("project.new", &json!({})).unwrap();
    assert!(!a.waits_for_geolibre_run_in(id, &s), "the new project does not own the waiting run");

    let running = left.discard();
    assert_eq!(a.finish_geolibre_run(a.generation(), &running, None, &mut s), Step::Done);
    assert!(!still(), "discarded run is marked cancelled");
    assert!(!a.busy(), "the waiting call batch was interrupted cleanly");
    assert!(!a.waits_for_geolibre_run(id));
    assert_eq!(s.map().layers.len(), 0);
}
