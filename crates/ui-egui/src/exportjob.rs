//! Export Features, Export Raster, Export Map, Export Animation and Export Layout on the desktop
//! write their file on a thread of their own (#1291 step 3), so a large layer, raster or map
//! doesn't hold the window: the status bar shows the export under way, how far it has come and
//! Cancel, and [`land`] says what it wrote, as the command says when it runs here.

use std::sync::Arc;

use egui::Ui;
use rustgis_engine::analysis::control::Control;
use rustgis_engine::cmd::exports::{self, Wrote};
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::theme::Tokens;

/// An export under way: what it is called, its Cancel and progress, and what it wrote once done.
pub struct ExportJob {
    started: exports::Started,
    command: &'static str,
    name: &'static str,
    control: Arc<Control>,
    /// What it wrote (or why it failed), and the watched file it wrote into as looked at on its
    /// thread just before and after.
    slot: crate::Slot<(Result<Wrote, String>, Option<crate::diskwatch::Write>)>,
    /// The watched file it writes, if any: what scans see there meanwhile is RustGIS's own write.
    writes: Option<String>,
    /// Export Table's replayable parameters and active layer, captured before it runs.
    table_step: Option<TableStep>,
}

/// The same recording inputs as synchronous dispatch, retained until a successful completion.
struct TableStep {
    params: Value,
    active: Option<(String, bool)>,
    recording_gen: u64,
}

/// Whether Save or Save As is writing the project on its thread.
pub(crate) fn saving(app: &RustGisApp) -> bool {
    app.export_job.as_ref().is_some_and(|job| matches!(job.command, "project.save" | "project.saveAs"))
}

/// The watched file the export under way writes into: what scans see there meanwhile is the
/// export's own work, not another program's.
pub(crate) fn writing(app: &RustGisApp) -> Option<&str> {
    app.export_job.as_ref()?.writes.as_deref()
}

/// Refuses an export while another runs, whichever way it would run (one at a time), or while a
/// read or table edit is still to land.
pub fn idle(app: &RustGisApp) -> Result<(), String> {
    if let Some(job) = &app.export_job {
        return Err(crate::i18n::fmt("{tool} is still running: wait for it, or cancel it.", &[("tool", tl_raw!(job.name))]));
    }
    // A read or table edit on its own thread changes the data only when it lands: an export now
    // would write the data without it.
    if let Some(read) = crate::readjob::under_way(app) {
        return Err(crate::i18n::fmt("{read} is queued or running: wait for it, or cancel it, then export.", &[("read", tl_raw!(read))]));
    }
    Ok(())
}

/// Name of a running background export/share whose completion will append a step to the active
/// task recording, if any.
pub fn recorded_running_name(app: &RustGisApp) -> Option<&'static str> {
    app.export_job.as_ref().filter(|j| j.table_step.as_ref().is_some_and(|s| s.recording_gen == app.ws.recording_gen)).map(|j| j.name)
}

/// Refuses a save while an export or another save runs (one at a time). A read or table edit
/// still to land doesn't hold it: a save writes the project as it is now, and what lands after
/// is a change not saved yet.
fn save_idle(app: &RustGisApp) -> Result<(), String> {
    match &app.export_job {
        Some(job) => {
            Err(crate::i18n::fmt("{tool} is still running: wait for it, or cancel it, then save.", &[("tool", tl_raw!(job.name))]))
        }
        None => Ok(()),
    }
}

/// Starts `command` ([`exports::runs_in_background`]) with `p` on a thread of its own. One at a
/// time: a second is refused while the first runs.
pub fn start(app: &mut RustGisApp, command: &'static str, p: Value) -> Result<Value, String> {
    if matches!(command, "project.save" | "project.saveAs") {
        save_idle(app)?;
    } else {
        idle(app)?;
    }
    // Export Table, Save, and the sharing commands used the synchronous recording path before
    // moving to this worker; capture their original parameters and target so Record Task still
    // records them upon successful completion (never on failure or cancellation).
    let table_step = if matches!(
        command,
        "share.exportTable"
            | "project.save"
            | "project.saveAs"
            | "share.webMap"
            | "share.webLayer"
            | "share.locator"
            | "share.geodataService"
            | "share.webScene"
            | "share.linkChart"
            | "share.saveWebMap"
            | "share.replaceWebLayer"
            | "share.saveWebScene"
            | "share.saveWebLinkChart"
            | "share.upload"
    ) && app.ws.recording.is_some()
    {
        Some(TableStep { params: p.clone(), active: app.layer_acted_on(command, &p), recording_gen: app.ws.recording_gen })
    } else {
        None
    };
    // Which watched file it writes is known here; the file itself is looked at on its thread,
    // where a stalled drive holds only the export.
    let mut write = crate::diskwatch::plan_write(app, command, &p);
    let writes = write.as_ref().map(|w| w.key().to_string());
    let run = exports::export_start(&mut app.session, command, &p)?;
    let (started, name) = (run.started(), run.name);
    // Cancel stops it.
    let control = Control::stoppable();
    let (ctl, slot) = (control.clone(), crate::Slot::default());
    let out = slot.clone();
    // A streamed layer's source read on the thread keeps its requests in the session's diagnostics.
    let diagnostics = app.session.diagnostics.capture();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _diagnostics = diagnostics.enter();
            if let Some(w) = write.as_mut() {
                w.observe_before();
            }
            let wrote = run.run(&ctl);
            if let Some(w) = write.as_mut() {
                w.observe_after();
            }
            // Filled even when its lock is poisoned, or the export would show as running forever.
            *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((wrote, write));
        })
        .map_err(|e| e.to_string())?;
    app.export_job = Some(ExportJob { started, command, name, control, slot, writes, table_step });
    Ok(json!({"started": name}))
}

/// Says what an export wrote once it's done (or why it failed): called every frame. `true` while
/// one is still running.
pub fn land(app: &mut RustGisApp) -> bool {
    let Some(job) = &mut app.export_job else { return false };
    let done = job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    let Some((done, write)) = done else { return true };
    let (started, command, name) = (job.started.clone(), job.command, job.name);
    let cancelled = job.control.is_cancelled();
    let table_step = job.table_step.take();
    app.export_job = None;
    // Its notices (a failure among them) are the command's; the answer was for a script, which
    // waits for its own.
    let mark = app.session.notice_mark();
    let on = started.started_on();
    let (landed, outcome) = exports::export_land_with_outcome(&mut app.session, started, done);
    if let Err(error) = &landed
        && !(cancelled
            && rustgis_engine::data::error::ErrorCode::from_message(error)
                == Some(rustgis_engine::data::error::ErrorCode::OperationCancelled))
    {
        app.session.keep_background_failure(mark, command, error, on, outcome);
    }
    if let Ok(answer) = &landed {
        if let Some(step) = table_step {
            if app.ws.recording.is_some() && app.ws.recording_gen == step.recording_gen {
                app.record_step(command, &step.params, step.active);
            } else {
                app.session.notify(
                    crate::i18n::fmt(
                        "{tool} finished after its task recording ended, so it was not added to the current recording.",
                        &[("tool", tl_raw!(name))],
                    ),
                    false,
                );
            }
        }
        if let Some(write) = write {
            crate::diskwatch::wrote(app, write, answer);
        }
    }
    // A download asked to add its files as a mosaic does so now, from the list it saved: another
    // background step, so the window isn't held for the tiles. A download that failed or was
    // cancelled adds nothing.
    if command == "stac.download" && std::mem::take(&mut app.ui.stac.mosaic_after) {
        let list = landed.as_ref().ok().and_then(|answer| answer.get("list")).and_then(serde_json::Value::as_str).map(str::to_string);
        if let Some(list) = list {
            app.ui.stac.error = app.run("stac.addMosaic", json!({"path": list})).err();
        }
    }
    if matches!(command, "project.save" | "project.saveAs") {
        if landed.is_ok() {
            app.note_recent_project();
            app.note_last_project();
        }
        crate::saveprompt::saved_off_frame(app, landed.is_ok());
    }
    false
}

/// Cancels the export under way and waits up to `wait` for its thread to stop: the writers stop
/// within a moment and remove their temporary file. One that is still going then is left to the
/// process's end.
pub fn stop(app: &mut RustGisApp, wait: std::time::Duration) {
    let Some(job) = app.export_job.take() else { return };
    job.control.cancel();
    let end = std::time::Instant::now() + wait;
    while job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_none() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The export under way in the status bar: its name, progress and Cancel.
pub fn status(app: &RustGisApp, ui: &mut Ui, t: &Tokens) {
    let Some(job) = &app.export_job else { return };
    let size = crate::chrome::StripSize::of(app);
    let cancellable = !job.control.is_cancelled();
    ui.spinner();
    let mut cancel = size.cancel_first(ui, cancellable);
    // Two labels, not one sentence put together from translated pieces.
    ui.label(egui::RichText::new(tl!("Running…")).size(size.text).color(t.text_dim));
    ui.label(egui::RichText::new(tl!(job.name)).size(size.text).strong());
    // How far its current step has come, when its writer counts.
    if let Some((done, total)) = job.control.progress() {
        size.progress(ui, done as f32 / total.max(1) as f32);
    }
    cancel |= size.cancel_last(ui, cancellable);
    if cancel {
        job.control.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The desktop command dispatch starts the table export worker, rather than sorting inline.
    /// Its completion lands through the frame's export finalizer and writes the ranked rows.
    #[test]
    fn export_table_dispatches_and_lands_on_the_export_worker() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.addDataText", json!({"fileName": "ranks.csv", "text": "name,score\na,1\nc,3\nb,3\n"})).unwrap();
        app.reads_off_frame = true;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("top.csv");
        let params = json!({"table": "ranks", "path": path, "sort": [{"field": "score", "descending": true}], "limit": 2});
        app.ws.recording = Some(Vec::new());
        assert_eq!(app.run("share.exportTable", params.clone()).unwrap()["started"], "Export Table");
        assert!(app.export_job.is_some());
        assert!(app.ws.recording.as_ref().unwrap().is_empty(), "starting is not a successful export");
        app.session.active_layer = app.session.map().layer_by_name("Countries").map(|l| l.id);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "the table export never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: export workers publish completion to the frame's polled slot
        }
        let steps = app.ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].command, "share.exportTable");
        assert_eq!(steps[0].params, params, "record the original sort and limit without an unrelated active layer");
        assert!(!land(&mut app));
        assert_eq!(app.ws.recording.as_ref().unwrap().len(), 1, "a later frame must not record it twice");
        let csv = std::fs::read_to_string(path).unwrap();
        assert_eq!(csv.lines().skip(1).collect::<Vec<_>>(), ["c,3", "b,3"]);
        assert!(app.session.notices.iter().any(|n| n.text.contains("1 row(s) left out by the requested limit")));
        // The synchronous dispatcher uses the same recording helper and keeps the same options.
        app.reads_off_frame = false;
        let mut again = params;
        again["path"] = json!(dir.path().join("sync.csv"));
        app.run("share.exportTable", again.clone()).unwrap();
        let steps = app.ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[1].command, "share.exportTable");
        assert_eq!(steps[1].params, again);
    }

    /// A table edit still on the reads worker would be missing from the file: the export is
    /// refused, naming it, until the edit lands, and then holds it.
    #[test]
    fn an_export_waits_for_a_table_edit_under_way() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.addDataText", json!({"fileName": "ranks.csv", "text": "name,score\na,1\n"})).unwrap();
        app.reads_off_frame = true;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ranks.csv");
        let export = json!({"table": "ranks", "path": path});
        app.run("edit.setValue", json!({"table": "ranks", "row": 0, "field": "score", "value": 5})).unwrap();
        assert_eq!(crate::readjob::under_way(&app), Some("Edit Attribute"), "the edit runs on the reads worker");
        let refused = app.run("share.exportTable", export.clone()).unwrap_err();
        assert!(refused.starts_with("Edit Attribute is queued or running"), "{refused}");
        assert!(app.export_job.is_none() && !path.exists());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while crate::readjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the edit never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the reads worker publishes its result to the frame's polled slot
        }
        assert_eq!(app.run("share.exportTable", export).unwrap()["started"], "Export Table");
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "the export never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: export workers publish completion to the frame's polled slot
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "name,score\na,5\n");
    }

    /// Delivers actual failed and cancelled export runs without a thread timing race. Neither
    /// may enter Record Task; a written file whose completion is refused is excluded too.
    #[test]
    fn export_table_records_only_successful_completions() {
        for mode in ["failed", "cancelled", "refused"] {
            let mut app = RustGisApp::with_sample();
            app.run("layer.addDataText", json!({"fileName":"ranks.csv","text":"number\n1\n2\n"})).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = if mode == "failed" { dir.path().join("missing/top.csv") } else { dir.path().join("top.csv") };
            let params = json!({"table":"ranks","path":path,"limit":1});
            app.ws.recording = Some(Vec::new());
            let active = app.layer_acted_on("share.exportTable", &params);
            let run = exports::export_start(&mut app.session, "share.exportTable", &params).unwrap();
            let started = run.started();
            let control = Control::stoppable();
            if mode == "cancelled" {
                control.cancel();
            }
            let wrote = run.run(&control);
            assert_eq!(wrote.is_ok(), mode == "refused", "{mode}");
            if mode == "refused" {
                app.session.run("project.new", &json!({})).unwrap();
            }
            let slot = crate::Slot::default();
            *slot.lock().unwrap() = Some((wrote, None));
            app.export_job = Some(ExportJob {
                started,
                command: "share.exportTable",
                name: "Export Table",
                control,
                slot,
                writes: None,
                table_step: Some(TableStep { params, active, recording_gen: app.ws.recording_gen }),
            });
            assert!(!land(&mut app));
            assert!(app.export_job.is_none());
            assert!(app.ws.recording.as_ref().unwrap().is_empty(), "{mode}: must not record a failed completion");
            assert!(app.session.notices.iter().any(|n| n.error), "{mode}: completion must report its failure");
        }
    }

    /// A save writes the project as it is: a table edit still to land doesn't hold it, and lands
    /// after it as a change not saved. Another save or an export running refuses it, saying so.
    #[test]
    fn a_save_starts_past_a_table_edit_under_way_and_waits_for_an_export() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.addDataText", json!({"fileName": "ranks.csv", "text": "name,score\na,1\n"})).unwrap();
        app.reads_off_frame = true;
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("p.rgis");
        app.run("edit.setValue", json!({"table": "ranks", "row": 0, "field": "score", "value": 5})).unwrap();
        assert_eq!(crate::readjob::under_way(&app), Some("Edit Attribute"));
        assert_eq!(app.run("project.saveAs", json!({"path": project})).unwrap()["started"], "Save Project As");
        let refused = app.run("project.save", Value::Null).unwrap_err();
        assert_eq!(refused, "Save Project As is still running: wait for it, or cancel it, then save.");
        // Quit after the save: the edit still to land isn't in the file, so it asks again.
        app.save_prompt.after_save = Some(crate::saveprompt::Discard::Quit);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "the save never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the save's thread publishes to the frame's polled slot
        }
        assert!(crate::readjob::under_way(&app).is_some(), "the edit lands only when the frame takes it");
        assert!(app.save_prompt.asking.is_some() && !app.quit_requested, "it asks rather than quitting without the edit");
        while crate::readjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the edit never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the edit's thread publishes to the frame's polled slot
        }
        assert_eq!(app.session.path.as_deref(), Some(project.as_path()));
        assert!(app.session.dirty(), "the edit landed after the save started isn't saved");
    }

    #[test]
    fn export_features_writes_on_a_thread_and_lands() {
        let mut app = RustGisApp::with_sample();
        app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        let dir = std::env::temp_dir().join(format!("rustgis-export-job-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, other) = (dir.join("cities.geojson"), dir.join("again.geojson"));
        let pick = |p: &std::path::Path| crate::dialogs::PICKED.with(|c| *c.borrow_mut() = Some(p.display().to_string()));
        pick(&path);
        app.ws.recording = Some(Vec::new());
        assert_eq!(app.run("ui.exportLayer", json!({"format": "geojson"})).unwrap()["started"], "Export Features");
        // One at a time: a second waits for the first.
        pick(&other);
        assert!(app.run("ui.exportLayer", json!({"format": "geojson"})).err().unwrap().contains("still running"));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        // Another layer picked while it writes: the export still lands, for the layer it started on.
        app.session.active_layer = app.session.map().layer_by_name("Countries").map(|l| l.id);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "the export never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for background export completion
        }
        assert!(app.export_job.is_none());
        assert!(app.ws.recording.as_ref().unwrap().is_empty(), "other background exports remain unrecorded");
        let exported = format!("Exported {}", path.display());
        assert!(app.session.notices.iter().any(|n| n.text == exported && !n.error), "{:?}", app.session.notices.last());
        assert!(!other.exists(), "the refused export wrote nothing");
        let (written, _) = rustgis_engine::data::io::read_path(&path).unwrap();
        assert_eq!(written.features.len(), app.session.map().layer_by_name("Cities").unwrap().dataset.features.len());
        // Closing the app cancels an export under way and waits for it: no temporary file is left.
        pick(&other);
        app.run("ui.exportLayer", json!({"format": "geojson"})).unwrap();
        stop(&mut app, std::time::Duration::from_secs(60));
        assert!(app.export_job.is_none());
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert!(left.iter().all(|n| !n.to_string_lossy().ends_with(".tmp")), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_map_and_export_layout_draw_on_a_thread() {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        let dir = std::env::temp_dir().join(format!("rustgis-export-drawn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (command, name, file) in [("ui.exportMap", "Export Map", "map.png"), ("ui.exportLayout", "Export Layout", "layout.png")] {
            let path = dir.join(file);
            crate::dialogs::PICKED.with(|c| *c.borrow_mut() = Some(path.display().to_string()));
            assert_eq!(app.run(command, Value::Null).unwrap()["started"], name);
            let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while land(&mut app) {
                assert!(std::time::Instant::now() < end, "{name} never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for background export completion
            }
            let exported = format!("Exported {}", path.display());
            assert!(app.session.notices.iter().any(|n| n.text == exported && !n.error), "{:?}", app.session.notices.last());
            assert!(std::fs::metadata(&path).is_ok_and(|m| m.len() > 100), "{file}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// View › Scene › Export Orbit opens its dialog with the command's defaults, and the frames it
    /// asks for are drawn on a thread of their own, the view left where it is.
    #[test]
    fn export_orbit_opens_its_dialog_and_draws_on_a_thread() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "exportOrbit"})).unwrap();
        assert_eq!(app.dialogs.open, Some("exportOrbit"));
        assert_eq!([&app.dialogs.a, &app.dialogs.b, &app.dialogs.e], ["60", "360", "50"]);
        let camera = app.session.map().camera;
        let dir = std::env::temp_dir().join(format!("rustgis-export-orbit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("orbit.zip");
        crate::dialogs::PICKED.with(|c| *c.borrow_mut() = Some(path.display().to_string()));
        // Parameters that aren't an object are refused before the file is picked.
        for junk in [json!([]), json!(3), json!("orbit")] {
            assert!(app.run("ui.exportOrbit", junk).unwrap_err().contains("object"));
        }
        // So is a number out of its range: the picked file is still there, untaken.
        for (bad, key) in [
            (json!({"frames": 5000}), "frames"),
            (json!({"turn": 0}), "turn"),
            (json!({"frames": 2000, "width": 4096, "height": 4096}), "million pixels"),
        ] {
            assert!(app.run("ui.exportOrbit", bad).unwrap_err().contains(key));
        }
        assert!(crate::dialogs::PICKED.with(|c| c.borrow().is_some()));
        // A picker cancelled answers null (the dialog stays open) and starts nothing.
        let picked = crate::dialogs::PICKED.with(|c| c.borrow_mut().take());
        assert_eq!(app.run("ui.exportOrbit", Value::Null).unwrap(), Value::Null);
        assert!(idle(&app).is_ok());
        crate::dialogs::PICKED.with(|c| *c.borrow_mut() = picked);
        let asked = json!({"frames": 3, "turn": 90, "width": 96, "height": 64});
        assert_eq!(app.run("ui.exportOrbit", asked).unwrap()["started"], "Export Orbit");
        // A second one is refused while it runs, before its file is picked.
        assert!(app.run("ui.exportOrbit", Value::Null).unwrap_err().contains("still running"));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "Export Orbit never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for background export completion
        }
        let exported = format!("Exported {}", path.display());
        assert!(app.session.notices.iter().any(|n| n.text == exported && !n.error), "{:?}", app.session.notices.last());
        assert_eq!(rustgis_engine::data::zip::read(&std::fs::read(&path).unwrap()).unwrap().len(), 3);
        assert_eq!(app.session.map().camera, camera);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// View › Animation › Export draws its frames on a thread of its own (#4600): a second
    /// export is refused before its file is picked, the view stays where it is, and a cancelled one
    /// leaves the file there before as it was.
    #[test]
    fn export_animation_draws_on_a_thread() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run("map.goToXY", json!({"lon": 10.0, "lat": 45.0, "scale": 20_000_000})).unwrap();
        app.run("animation.add", Value::Null).unwrap();
        app.run("map.goToXY", json!({"lon": 2.0, "lat": 48.0, "scale": 4_000_000})).unwrap();
        app.run("animation.add", json!({"seconds": 0.2})).unwrap();
        let camera = app.session.map().camera;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("animation.zip");
        let pick = || crate::dialogs::PICKED.with(|c| *c.borrow_mut() = Some(path.display().to_string()));
        let landed = |app: &mut RustGisApp| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while land(app) {
                assert!(std::time::Instant::now() < end, "Export Animation never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: export workers publish completion to the frame's polled slot
            }
        };
        pick();
        assert_eq!(app.run("ui.exportAnimation", Value::Null).unwrap()["started"], "Export Animation");
        pick();
        assert!(app.run("ui.exportAnimation", Value::Null).unwrap_err().contains("still running"));
        assert!(crate::dialogs::PICKED.with(|c| c.borrow_mut().take()).is_some(), "refused before the file is picked");
        landed(&mut app);
        let exported = format!("Exported {}", path.display());
        assert!(app.session.notices.iter().any(|n| n.text == exported && !n.error), "{:?}", app.session.notices.last());
        // Two frames for 0.2 s at 10 a second, then the last view.
        let written = std::fs::read(&path).unwrap();
        assert_eq!(rustgis_engine::data::zip::read(&written).unwrap().len(), 3);
        assert_eq!(app.session.map().camera, camera);
        // Close to 3,000 frames: Cancel comes long before the last.
        app.run("animation.add", json!({"seconds": 299})).unwrap();
        pick();
        app.run("ui.exportAnimation", Value::Null).unwrap();
        app.export_job.as_ref().unwrap().control.cancel();
        landed(&mut app);
        assert!(
            app.session.notices.last().is_some_and(|n| n.error && n.text.contains("cancelled") && n.failed().is_none()),
            "{:?}",
            app.session.notices.last()
        );
        assert!(std::fs::read(&path).unwrap() == written, "the file there before is as it was");
        assert_eq!(app.session.map().camera, camera);
    }

    /// Clicking Cancel after the worker has already returned a real error must keep the failure
    /// record and outcome, even when the error text mentions the word "cancelled".
    #[test]
    fn real_error_after_cancel_keeps_its_failure_record() {
        use rustgis_engine::data::cmd_error::Outcome;
        let dir = tempfile::tempdir().unwrap();
        let mut app = RustGisApp::with_sample();
        let run = exports::export_start(
            &mut app.session,
            "share.exportLayer",
            &json!({"layer": "Cities", "path": dir.path().join("cancelled.geojson")}),
        )
        .unwrap();
        let started = run.started();
        let control = Control::stoppable();
        control.cancel();
        let slot: crate::Slot<(Result<Wrote, String>, Option<crate::diskwatch::Write>)> = crate::Slot::default();
        *slot.lock().unwrap() = Some((Err("cancelled.geojson: permission denied".into()), None));
        app.export_job = Some(ExportJob {
            started,
            command: "share.exportLayer",
            name: "Export Features",
            control,
            slot,
            writes: None,
            table_step: None,
        });
        let mark = app.session.notice_mark();
        assert!(!land(&mut app));
        let notice = app.session.notices_since(mark).iter().find(|n| n.error).unwrap();
        assert_eq!(notice.command(), Some("share.exportLayer"));
        let failed = notice.failed().expect("real error must keep its Failed record even when Cancel was pressed");
        assert_eq!(failed.outcome, Outcome::ProjectUnchanged);
    }

    /// The ribbon's Export Map to a `.tif` writes a GeoTIFF on a thread like the PNG, at 192 DPI
    /// where that fits (the engine's `fit`).
    #[test]
    fn export_map_to_a_geotiff_runs_on_a_thread() {
        let mut app = RustGisApp::with_sample();
        app.session.view_size = (400.0, 300.0);
        let dir = std::env::temp_dir().join(format!("rustgis-export-tif-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("map.tif");
        crate::dialogs::PICKED.with(|c| *c.borrow_mut() = Some(path.display().to_string()));
        assert_eq!(app.run("ui.exportMap", Value::Null).unwrap()["started"], "Export Map");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "Export Map never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for background export completion
        }
        let r = rustgis_engine::data::raster::geotiff::read(std::io::Cursor::new(std::fs::read(&path).unwrap()), "map").unwrap();
        // 400 × 300 points at 192 DPI.
        assert_eq!((r.width, r.height, r.bands.len()), (800, 600, 3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A background Export Table started during one recording must not append into a later
    /// recording started after the first ended, and must notify rather than dropping silently (#2643).
    #[test]
    fn background_export_does_not_record_into_a_later_recording() {
        let mut app = RustGisApp::with_sample();
        let dir = std::env::temp_dir().join(format!("rustgis-export-recgen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cities.csv");
        // Add a standalone table, start recording #1 via ui.taskRecord, and start background export.
        app.run("layer.addDataText", json!({"fileName": "ranks.csv", "text": "name,score\na,1\n"})).unwrap();
        app.run("ui.taskRecord", Value::Null).unwrap();
        start(&mut app, "share.exportTable", json!({"table": "ranks", "path": path.display().to_string()})).unwrap();
        // Stopping recording #1 directly is refused while its export is still running.
        assert!(app.run("ui.taskRecord", Value::Null).is_err());
        // Simulate recording #1 ending before the export lands and recording #2 starting.
        app.ws.recording = None;
        app.run("ui.taskRecord", Value::Null).unwrap();
        let mark = app.session.notice_mark();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "Export Table never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for background export completion
        }
        assert!(app.ws.recording.as_ref().unwrap().is_empty(), "export from recording #1 must not land in recording #2");
        assert!(
            app.session.notices_since(mark).iter().any(|n| n.text.contains("Export Table") && n.text.contains("recording")),
            "dropping a recorded export step across a recording boundary must notify: {:?}",
            app.session.notices_since(mark)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Record Task refuses to stop while a recorded background share is running, appends the step
    /// once it succeeds, and records nothing when a background share fails or is cancelled (#5016).
    #[test]
    fn background_share_refuses_stop_recording_and_records_only_on_success() {
        let mut app = RustGisApp::with_sample();
        let dir = std::env::temp_dir().join(format!("rustgis-export-share-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ok_path = dir.join("map_ok.html");

        app.run("ui.taskRecord", Value::Null).unwrap();
        start(&mut app, "share.webMap", json!({"path": ok_path.display().to_string()})).unwrap();
        let err = app.run("ui.taskRecord", Value::Null).unwrap_err();
        assert!(err.contains("still running"), "{err}");

        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "share.webMap never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for background share completion
        }
        let recorded = app.ws.recording.as_ref().unwrap();
        assert_eq!(recorded.len(), 1, "completed share.webMap must be recorded once");
        assert_eq!(recorded[0].command, "share.webMap");

        // A failing background share (unwritable parent directory) must not append another step.
        let fail_path = dir.join("no_such_dir").join("map_fail.html");
        start(&mut app, "share.webMap", json!({"path": fail_path.display().to_string()})).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "failing share.webMap never finished");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for failing share finish
        }
        assert_eq!(app.ws.recording.as_ref().unwrap().len(), 1, "failed share must not be recorded");

        // A cancelled background share must not append a step or install its output.
        let cancel_path = dir.join("map_cancelled.html");
        start(&mut app, "share.webMap", json!({"path": cancel_path.display().to_string()})).unwrap();
        app.export_job.as_ref().unwrap().control.cancel();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "cancelled share.webMap never finished");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for cancelled share finish
        }
        assert_eq!(app.ws.recording.as_ref().unwrap().len(), 1, "cancelled share must not be recorded");
        assert!(!cancel_path.exists(), "cancelled share must not leave output file");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
