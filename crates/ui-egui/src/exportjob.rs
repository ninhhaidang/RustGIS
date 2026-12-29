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

/// What an export worker hands back to the interface thread when it finishes.
struct ExportDone {
    wrote: Result<Wrote, String>,
    write: Option<crate::diskwatch::Write>,
    /// Hash of the mosaic or point cloud list a STAC download wrote, computed on the export worker
    /// thread.
    list_hash: Option<u64>,
}

/// An export under way: what it is called, its Cancel and progress, and what it wrote once done.
pub struct ExportJob {
    started: exports::Started,
    command: &'static str,
    name: &'static str,
    control: Arc<Control>,
    /// What it wrote (or why it failed), the watched file it wrote into as looked at on its
    /// thread just before and after, and any saved list hash computed on that thread.
    slot: crate::Slot<ExportDone>,
    /// The watched file it writes, if any: what scans see there meanwhile is RustGIS's own write.
    writes: Option<String>,
    /// Export Table's replayable parameters and active layer, captured before it runs.
    table_step: Option<TableStep>,
    /// The map that asked for the archive, and whether to add it as an overlay.
    extract_after: Option<(crate::dialogs::MapOwner, bool)>,
    /// A Download as mosaic or as point cloud request, until the download lands. Kept here rather
    /// than in the replaceable STAC pane state.
    list_after: Option<(MosaicFor, crate::stacui::ListFor)>,
    /// The PDF of a layout or map to print, opened once it is written ([`print_after_export`]).
    print: Option<std::path::PathBuf>,
}

/// The project ([`rustgis_engine::Session::opened`]) and the map (`instance_id`) a Download as
/// mosaic or as point cloud was asked for in: its layer goes there and nowhere else.
#[derive(Clone, Copy)]
pub(crate) struct MosaicFor {
    opened: u64,
    map: u64,
}

impl MosaicFor {
    pub(crate) fn active(app: &RustGisApp) -> Self {
        Self { opened: app.session.opened, map: app.session.map().instance_id() }
    }
}

/// Maximum bytes a list fingerprint read consumes, matching
/// `rustgis_data::raster::mosaic::MAX_LIST_BYTES` (64 MiB).
const MAX_MOSAIC_LIST_BYTES: u64 = 64 << 20;

/// A downloaded mosaic or point cloud waiting for its map to be active and for its background
/// runner. The download itself has already landed and no longer occupies the export slot.
pub(crate) struct PendingMosaic {
    to: MosaicFor,
    kind: crate::stacui::ListFor,
    list: String,
    /// The list as the download left it, so one replaced while this waits isn't added as its own.
    wrote: Option<u64>,
    /// Off-frame check of the list's current bytes, in flight while its map is active and the
    /// target slot is free.
    check: Option<crate::Slot<bool>>,
    /// The wait for its map has been said, which is done once.
    said: bool,
}

/// What a mosaic list holds, as a hash of its bytes; `None` for one that doesn't read or exceeds
/// `MAX_MOSAIC_LIST_BYTES`. Streams in fixed chunks so memory stays bounded.
fn list_contents(list: &str) -> Option<u64> {
    list_contents_within(list, MAX_MOSAIC_LIST_BYTES)
}

fn list_contents_within(list: &str, max_bytes: u64) -> Option<u64> {
    use std::hash::{DefaultHasher, Hasher};
    use std::io::Read;
    let mut file = std::fs::File::open(list).ok()?;
    let mut hasher = DefaultHasher::new();
    let mut chunk = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        total = total.saturating_add(read as u64);
        if total > max_bytes {
            return None;
        }
        if let Some(part) = chunk.get(..read) {
            hasher.write(part);
        }
    }
    hasher.write_u64(total);
    Some(hasher.finish())
}

impl PendingMosaic {
    fn new(to: MosaicFor, kind: crate::stacui::ListFor, list: String, wrote: Option<u64>) -> Self {
        Self { to, kind, list, wrote, check: None, said: false }
    }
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

#[cfg(test)]
pub(crate) fn save_is_idle(app: &RustGisApp) -> bool {
    save_idle(app).is_ok()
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
            let list_hash =
                if command == "stac.download" { wrote.as_ref().ok().and_then(Wrote::saved_list).and_then(list_contents) } else { None };
            // Filled even when its lock is poisoned, or the export would show as running forever.
            *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ExportDone { wrote, write, list_hash });
        })
        .map_err(|e| e.to_string())?;
    app.export_job =
        Some(ExportJob { started, command, name, control, slot, writes, table_step, list_after: None, extract_after: None, print: None });
    Ok(json!({"started": name}))
}

/// Cancel may arrive after the write was committed, before the next frame.
fn land_extract(app: &mut RustGisApp, owner: crate::dialogs::MapOwner, overlay: bool, answer: &Value, cancelled: bool) {
    if cancelled {
        app.session.notify(tl!("The extract was saved but not added because the operation was cancelled."), false);
    } else {
        add_extract_after(app, owner, overlay, answer);
    }
}

/// A user choice in the dialog, not a side effect of the export command.
/// The ordinary Add gives the file its own Undo step.
pub(crate) fn add_extract_after(app: &mut RustGisApp, owner: crate::dialogs::MapOwner, overlay: bool, answer: &Value) {
    if let Some(job) = &mut app.export_job
        && job.command == "map.extractTiles"
    {
        job.extract_after = Some((owner, overlay));
    } else if owner.in_view(&app.session) {
        // The writer resolved a project-relative path or ~. Add its actual file, not the text the user entered.
        // `run` already reports a refusal through `command_failed`.
        let _ = app.run("map.addTiles", json!({"url":answer.get("path"),"kind":"pmtiles","overlay":overlay}));
    } else {
        app.session.notify(tl!("The extract was saved but not added because the map changed."), false);
    }
}

/// Marks an admitted STAC download as Download as mosaic or as point cloud, asked for in `to`. An
/// off-frame download keeps the request on its export job (whose worker hashes the saved list off
/// the window thread); a synchronous answer (`reads_off_frame == false`, or direct tests) hashes
/// the list here and queues the add.
pub(crate) fn add_list_after_download(app: &mut RustGisApp, answer: &Value, to: MosaicFor, kind: crate::stacui::ListFor) {
    if let Some(job) = &mut app.export_job
        && job.command == "stac.download"
    {
        job.list_after = Some((to, kind));
    } else if let Some(list) = answer.get("list").and_then(Value::as_str) {
        let wrote = list_contents(list);
        app.pending_mosaics.push(PendingMosaic::new(to, kind, list.to_string(), wrote));
        poll_pending_mosaics(app);
    } else {
        missing_list_notice(app, kind);
    }
}

/// Prints layout `li`, called `name`: its PDF is written on another thread, then opened in the
/// system's viewer, which owns the printers.
pub(crate) fn print_layout(app: &mut RustGisApp, li: usize, name: &str) -> Result<Value, String> {
    let georeference = app.ui.pdf_georeference;
    print(app, "layout.export", name, json!({"layout": li, "dpi": 300, "georeference": georeference}))
}

/// [`print_layout`] for the map view, called `name`.
pub(crate) fn print_map(app: &mut RustGisApp, name: &str) -> Result<Value, String> {
    print(app, "share.exportMap", name, json!({"dpi": 300}))
}

fn print(app: &mut RustGisApp, command: &'static str, name: &str, mut p: Value) -> Result<Value, String> {
    // Before an earlier print's folder, which may still be written, is removed.
    if let Err(e) = idle(app) {
        app.session.notify(e.clone(), true);
        return Err(e);
    }
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { '_' }).collect();
    let path = crate::print_dir()?.join(format!("{safe}.pdf"));
    // As text: a path that isn't can't be a command's parameter.
    let text = path.to_str().ok_or_else(|| crate::i18n::fmt("Couldn't open {file}.", &[("file", &path.display().to_string())]))?;
    p["path"] = json!(text);
    app.run(command, p)?;
    print_after_export(app, command, path)
}

/// Opens the PDF at `path`, which `command` was just run for, in the system's viewer to be
/// printed: once it is written, or now when that command ran here.
fn print_after_export(app: &mut RustGisApp, command: &str, path: std::path::PathBuf) -> Result<Value, String> {
    match &mut app.export_job {
        Some(job) if job.command == command => {
            job.print = Some(path);
            Ok(json!({"started": job.name}))
        }
        _ => open_to_print(app, &path).map(|()| Value::Null),
    }
}

fn open_to_print(app: &mut RustGisApp, path: &std::path::Path) -> Result<(), String> {
    crate::open_with_system(path)?;
    app.session.notify(crate::i18n::fmt("Opened {name} for printing", &[("name", &path.display().to_string())]), false);
    Ok(())
}

#[cfg(test)]
pub(crate) fn add_mosaic_after_download(app: &mut RustGisApp, answer: &Value, to: MosaicFor) {
    add_list_after_download(app, answer, to, crate::stacui::ListFor::Mosaic);
}

#[cfg(test)]
pub(crate) fn worker_finished(app: &RustGisApp) -> bool {
    app.export_job.as_ref().is_some_and(|job| job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some())
}

#[cfg(test)]
pub(crate) fn cancel_running(app: &RustGisApp) {
    if let Some(job) = &app.export_job {
        job.control.cancel();
    }
}

/// Says what an export wrote once it's done (or why it failed), and starts a downloaded mosaic
/// once its map is active and the raster slot is free: called every frame. `true` while an export
/// runs, a mosaic waits for that slot, or the mosaic it just started is running. One waiting for its
/// map needs no frames: activating the map draws one.
pub fn land(app: &mut RustGisApp) -> bool {
    let export_running = land_export(app);
    let waiting_for_slot = poll_pending_mosaics(app);
    export_running || waiting_for_slot
}

fn land_export(app: &mut RustGisApp) -> bool {
    let Some(job) = &mut app.export_job else { return false };
    let done = job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    let Some(ExportDone { wrote: done, write, list_hash }) = done else { return true };
    let (started, command, name) = (job.started.clone(), job.command, job.name);
    let cancelled = job.control.is_cancelled();
    let table_step = job.table_step.take();
    let list_after = job.list_after.take();
    let extract_after = job.extract_after.take();
    let print = job.print.take();
    // Read before delivery: replacing the project can refuse the answer after the worker has
    // already written the files and list.
    let saved_list = (command == "stac.download" && list_after.is_some())
        .then(|| done.as_ref().ok().and_then(Wrote::saved_list).map(str::to_string))
        .flatten();
    app.export_job = None;
    // Its notices (a failure among them) are the command's; the answer was for a script, which
    // waits for its own.
    let mark = app.session.notice_mark();
    let on = started.started_on();
    let (landed, outcome) = exports::export_land_with_outcome(&mut app.session, started, done);
    if let Err(error) = &landed
        && !error.starts_with(rustgis_engine::cmd::geolens::STOPPED_AT_WARNINGS)
        && !(cancelled
            && rustgis_engine::data::error::ErrorCode::from_message(error)
                == Some(rustgis_engine::data::error::ErrorCode::OperationCancelled))
    {
        app.session.keep_background_failure(mark, command, error, on, outcome);
    }
    if crate::geolensui::COMMANDS.contains(&command) {
        crate::geolensui::landed(app, command, &landed, mark);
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
    if let Ok(answer) = &landed
        && let Some((owner, overlay)) = extract_after
    {
        land_extract(app, owner, overlay, answer, cancelled);
    }
    // A download asked to add its files as a mosaic or a point cloud does so now, from the list it
    // saved: another background step, so the window isn't held for the tiles. A download that failed
    // or was cancelled adds nothing.
    if command == "stac.download"
        && let Some((to, kind)) = list_after
    {
        finish_list_download(app, to, kind, saved_list.as_deref(), list_hash, cancelled || landed.is_err());
    }
    if let Some(path) = print.filter(|_| landed.is_ok() && !cancelled)
        && let Err(e) = open_to_print(app, &path)
    {
        app.session.notify(e, true);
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

/// Says how to add a downloaded mosaic or point cloud whose layer isn't added.
fn saved_list_notice(app: &mut RustGisApp, kind: crate::stacui::ListFor, list: &str) {
    let text = match kind {
        crate::stacui::ListFor::Mosaic => {
            let line = format!("stac.addMosaic {}", json!({"path": list}));
            crate::i18n::fmt(
                "The downloaded files and mosaic list {path} were saved, but the mosaic was not added. To add it, run this in the Script pane: {line}",
                &[("path", list), ("line", &line)],
            )
        }
        crate::stacui::ListFor::PointCloud => {
            let line = format!("layer.addData {}", json!({"path": list}));
            crate::i18n::fmt(
                "The downloaded files and point cloud list {path} were saved, but the point cloud was not added. To add it, open it with Add Data or run this in the Script pane: {line}",
                &[("path", list), ("line", &line)],
            )
        }
    };
    app.session.notify(text, false);
}

/// Says why a Download as mosaic or as point cloud request has nothing it can add.
fn missing_list_notice(app: &mut RustGisApp, kind: crate::stacui::ListFor) {
    let text = match kind {
        crate::stacui::ListFor::Mosaic => tl!("The download did not save a mosaic list, so the mosaic was not added."),
        crate::stacui::ListFor::PointCloud => tl!("The download did not save a point cloud list, so the point cloud was not added."),
    };
    app.session.notify(text.to_string(), false);
}

/// Keeps or says a mosaic or point cloud request after its download worker has finished. A download
/// that failed before saving a list has said so itself; one cancelled before saving a list needs no
/// second notice.
fn finish_list_download(
    app: &mut RustGisApp,
    to: MosaicFor,
    kind: crate::stacui::ListFor,
    saved_list: Option<&str>,
    list_hash: Option<u64>,
    could_not_add: bool,
) {
    match saved_list {
        Some(list) if could_not_add => saved_list_notice(app, kind, list),
        Some(list) => app.pending_mosaics.push(PendingMosaic::new(to, kind, list.to_string(), list_hash)),
        None if could_not_add => {}
        None => missing_list_notice(app, kind),
    }
}

/// Says that a waiting mosaic or point cloud was skipped because its list changed or disappeared on
/// disk.
fn list_changed_notice(app: &mut RustGisApp, kind: crate::stacui::ListFor, list: &str) {
    let text = match kind {
        crate::stacui::ListFor::Mosaic => crate::i18n::fmt(
            "The mosaic was not added because its list {path} was changed or removed after its download.",
            &[("path", list)],
        ),
        crate::stacui::ListFor::PointCloud => crate::i18n::fmt(
            "The point cloud was not added because its list {path} was changed or removed after its download.",
            &[("path", list)],
        ),
    };
    app.session.notify(text, false);
}

/// Verifies a waiting list's bytes off the interface thread so slow or stalled storage cannot hold
/// the window.
fn start_list_check(list: &str, expected: u64) -> Result<crate::Slot<bool>, String> {
    let path = list.to_string();
    let slot = crate::Slot::default();
    let out = slot.clone();
    std::thread::Builder::new()
        .name("Check STAC List".into())
        .spawn(move || {
            let same = list_contents(&path) == Some(expected);
            *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(same);
        })
        .map_err(|e| e.to_string())?;
    Ok(slot)
}

/// Starts the first waiting mosaic or point cloud whose map is active, once its background runner
/// is ready and its saved list is verified unchanged. `true` while one waits for that runner or a
/// check.
fn poll_pending_mosaics(app: &mut RustGisApp) -> bool {
    let active = MosaicFor::active(app);
    let mut ready = None;
    let mut checking = false;
    for mut pending in std::mem::take(&mut app.pending_mosaics) {
        // Another project (opened by the user, an agent or a script) or no such map any more:
        // nowhere left to add it.
        let map = (pending.to.opened == active.opened)
            .then(|| app.session.project.maps.iter().find(|m| m.instance_id() == pending.to.map).map(|m| m.name.clone()))
            .flatten();
        let Some(map) = map else {
            saved_list_notice(app, pending.kind, &pending.list);
            continue;
        };
        if pending.to.map == active.map {
            let slot_free = match pending.kind {
                crate::stacui::ListFor::Mosaic => app.workflow.job.is_none(),
                // While another project is opening, `readjob::run("layer.addData", …)` holds the
                // add for the incoming project; wait for the open to finish so `opened` decides.
                crate::stacui::ListFor::PointCloud => !crate::readjob::opening(app),
            };
            if ready.is_none() && !checking && slot_free {
                match (pending.wrote, app.reads_off_frame) {
                    (Some(expected), true) => {
                        if let Some(slot) = &pending.check {
                            let checked = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                            match checked {
                                None => {
                                    checking = true;
                                }
                                Some(true) => {
                                    pending.check = None;
                                    ready = Some(pending);
                                    continue;
                                }
                                Some(false) => {
                                    list_changed_notice(app, pending.kind, &pending.list);
                                    continue;
                                }
                            }
                        } else {
                            match start_list_check(&pending.list, expected) {
                                Ok(slot) => {
                                    pending.check = Some(slot);
                                    checking = true;
                                }
                                Err(error) => {
                                    app.session.notify(error, true);
                                    saved_list_notice(app, pending.kind, &pending.list);
                                    continue;
                                }
                            }
                        }
                    }
                    (Some(expected), false) => {
                        if list_contents(&pending.list) != Some(expected) {
                            list_changed_notice(app, pending.kind, &pending.list);
                            continue;
                        }
                        ready = Some(pending);
                        continue;
                    }
                    (None, _) => {
                        ready = Some(pending);
                        continue;
                    }
                }
            } else {
                // Another job took the slot or another request went ahead: discard any stale check
                // so the file is verified again once this request is next.
                pending.check = None;
            }
        } else {
            pending.check = None;
            if !std::mem::replace(&mut pending.said, true) {
                let text = match pending.kind {
                    crate::stacui::ListFor::Mosaic => crate::i18n::fmt(
                        "The mosaic from {path} will be added when the map {map} is active again.",
                        &[("path", &pending.list), ("map", &map)],
                    ),
                    crate::stacui::ListFor::PointCloud => crate::i18n::fmt(
                        "The point cloud from {path} will be added when the map {map} is active again.",
                        &[("path", &pending.list), ("map", &map)],
                    ),
                };
                app.session.notify(text, false);
            }
        }
        app.pending_mosaics.push(pending);
    }
    if let Some(pending) = ready {
        match pending.kind {
            crate::stacui::ListFor::Mosaic => {
                // The run it waited for may have just landed, with its answer or error only in the
                // Workflows pane, which this start clears: the error is said, and the answer stays
                // until the mosaic lands.
                let answer = app.workflow.result.take();
                if let Some(error) = app.workflow.error.take() {
                    app.session.notify(error, true);
                }
                if app.run("stac.addMosaic", json!({"path": &pending.list})).is_err() {
                    saved_list_notice(app, pending.kind, &pending.list);
                }
                if answer.is_some() {
                    app.workflow.result = answer;
                }
                return app.workflow.job.is_some() || app.pending_mosaics.iter().any(|p| p.to.map == active.map);
            }
            crate::stacui::ListFor::PointCloud => {
                // Read off the window, as Add Data reads a file.
                if crate::readjob::run(app, "layer.addData", json!({"path": &pending.list})).is_err() {
                    saved_list_notice(app, pending.kind, &pending.list);
                }
                return crate::readjob::under_way(app).is_some() || app.pending_mosaics.iter().any(|p| p.to.map == active.map);
            }
        }
    }
    app.pending_mosaics.iter().any(|p| p.to.map == active.map)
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

/// How far export `command` has come, when it is the one under way: its current step's progress
/// when its work counts, and whether Cancel can still stop it.
pub(crate) fn progress_of(app: &RustGisApp, command: &str) -> Option<(Option<(u64, u64)>, bool)> {
    let job = app.export_job.as_ref().filter(|job| job.command == command)?;
    Some((job.control.progress(), !job.control.is_cancelled()))
}

/// What the step of export `command` under way waits for, when it has nothing to count.
pub(crate) fn waiting_of(app: &RustGisApp, command: &str) -> Option<&'static str> {
    app.export_job.as_ref().filter(|job| job.command == command)?.control.waiting()
}

/// Cancels export `command` when it is the one under way, as the status bar's Cancel does.
pub(crate) fn cancel(app: &RustGisApp, command: &str) {
    if let Some(job) = app.export_job.as_ref().filter(|job| job.command == command) {
        job.control.cancel();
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

    /// A mosaic started by the poller keeps frame polling active until `land_job` takes over on
    /// the next frame.
    #[test]
    fn starting_a_pending_mosaic_keeps_repainting() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run("raster.rasterize", json!({"layer": "Countries", "field": "name", "cellSize": 5})).unwrap();
        let to = MosaicFor::active(&app);
        add_mosaic_after_download(&mut app, &json!({"list": "missing-mosaic.json"}), to);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::analysispane::land_job(&mut app) {
            assert!(std::time::Instant::now() < end, "the raster job never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the raster worker publishes completion to its polled slot
        }

        assert!(land(&mut app), "starting the mosaic must keep frame polling active");
        assert!(app.workflow.job.is_some());
    }

    #[test]
    fn a_saved_extract_opens_as_requested_only_in_the_original_map() {
        use rustgis_engine::render::rustgis_tiles::pmtiles::{self, NewArchive, TileType};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("region.pmtiles");
        let archive = NewArchive { tile_type: TileType::Mvt, gzipped_tiles: false, bounds: [0.0, 0.0, 10.0, 10.0], metadata: json!({}) };
        std::fs::write(&path, pmtiles::write(vec![(0, 0, 0, vec![1])], &archive).unwrap()).unwrap();
        let mut app = RustGisApp::with_sample();
        app.run("project.new", json!({})).unwrap();
        let owner = crate::dialogs::MapOwner::of(&app.session);
        for overlay in [true, false] {
            add_extract_after(&mut app, owner.clone(), overlay, &json!({"path":path}));
            assert_eq!(app.session.map().tiles[0].overlay, overlay);
            assert_eq!(std::path::Path::new(&app.session.map().tiles[0].url), path);
            app.run("edit.undo", Value::Null).unwrap();
            assert!(app.session.map().tiles.is_empty());
            assert!(path.is_file());
        }
        let mark = app.session.notice_mark();
        land_extract(&mut app, owner.clone(), false, &json!({"path":path}), true);
        assert!(app.session.map().tiles.is_empty() && path.is_file());
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("saved but not added") && n.text.contains("cancelled")));
        // A refused Add must still reach Messages, exactly once.
        use rustgis_engine::map::tiles::{MAX_TILE_LAYERS, TileKind, TileLayer};
        app.session
            .map_mut()
            .tiles
            .resize_with(MAX_TILE_LAYERS, || TileLayer::new("Full", TileKind::Raster, "https://tiles.invalid/{z}/{x}/{y}"));
        let mark = app.session.notice_mark();
        land_extract(&mut app, owner.clone(), false, &json!({"path":path}), false);
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.error && n.text.contains("tile layers")).count(), 1);
        assert_eq!(app.session.map().tiles.len(), MAX_TILE_LAYERS);
        assert_eq!(pmtiles::read_info_local(path.to_str().unwrap()).unwrap().bounds, archive.bounds);
        app.run("project.new", json!({})).unwrap();
        add_extract_after(&mut app, owner, false, &json!({"path":path}));
        assert!(app.session.map().tiles.is_empty());
        assert!(app.session.notices.iter().any(|n| n.text.contains("not added because the map changed")));
    }

    /// A written list is named when delivery cannot add it.
    #[test]
    fn a_failed_mosaic_delivery_names_the_list_already_on_disk() {
        let mut app = RustGisApp::with_sample();
        let to = MosaicFor::active(&app);
        let dir = tempfile::tempdir().unwrap();
        let tile = dir.path().join("tile.tif");
        let list = dir.path().join("mosaic.json");
        std::fs::write(&tile, b"tile").unwrap();
        std::fs::write(&list, b"list").unwrap();
        let list = list.display().to_string();

        finish_list_download(&mut app, to, crate::stacui::ListFor::Mosaic, Some(&list), None, true);
        assert!(tile.is_file());
        assert!(
            app.session.notices.iter().any(|notice| !notice.error && notice.text.contains(&list) && notice.text.contains("stac.addMosaic"))
        );
    }

    /// A landed download with no written list says so and never claims a list path; one that
    /// failed or was cancelled before its list adds no notice of its own.
    #[test]
    fn a_finished_mosaic_download_without_a_list_says_so() {
        let mut app = RustGisApp::with_sample();
        let to = MosaicFor::active(&app);
        let mark = app.session.notice_mark();
        finish_list_download(&mut app, to, crate::stacui::ListFor::Mosaic, None, None, true);
        assert!(app.session.notices_since(mark).is_empty());
        finish_list_download(&mut app, to, crate::stacui::ListFor::Mosaic, None, None, false);
        assert!(app.session.notices.iter().any(|notice| !notice.error && notice.text.contains("did not save a mosaic list")));
        assert!(app.session.notices.iter().all(|notice| !notice.text.contains("stac.addMosaic")));
    }

    /// A list replaced while its mosaic waits (by a later download, a script or another program)
    /// names other tiles: the waiting request says so and adds nothing.
    #[test]
    fn a_list_replaced_while_its_mosaic_waits_is_not_added() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("mosaic.json").display().to_string();
        std::fs::write(&list, "first").unwrap();
        let asked_in = app.session.map().name.clone();
        let to = MosaicFor::active(&app);
        app.run("map.new", json!({"name": "Other"})).unwrap();
        add_mosaic_after_download(&mut app, &json!({"list": &list}), to);
        assert_eq!(app.pending_mosaics.len(), 1);

        std::fs::write(&list, "other").unwrap();
        app.run("map.activate", json!({"name": asked_in})).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "the off-frame list check never finished");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the list-check worker publishes its result to its polled slot
        }
        assert!(app.workflow.job.is_none() && app.pending_mosaics.is_empty());
        assert!(app.session.notices.iter().any(|n| !n.error && n.text.contains(&list) && n.text.contains("changed or removed")));
    }

    /// The list fingerprint read is bounded, refusing files past the byte limit without reading
    /// them whole.
    #[test]
    fn list_contents_rejects_files_past_the_byte_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mosaic.json");
        std::fs::write(&path, vec![b'a'; 16]).unwrap();
        let path_str = path.display().to_string();
        assert!(list_contents_within(&path_str, 16).is_some());
        assert!(list_contents_within(&path_str, 15).is_none());
    }

    /// Save Item asks for the file first, then starts the command that writes a large item on the
    /// export worker, of the layer that was active when it was asked for. A file not
    /// chosen starts nothing, and an item that can't be made is refused before it is asked for.
    #[test]
    fn save_item_starts_the_export_worker_once_its_file_is_chosen() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let dir = tempfile::tempdir().unwrap();
        let choose = |to: Option<String>| crate::dialogs::PICKED.with(|p| *p.borrow_mut() = to);
        choose(None);
        assert_eq!(app.run("ui.saveItem", json!({"kind": "map"})).unwrap(), Value::Null);
        assert!(app.export_job.is_none(), "no file, no export");
        let e = app.run("ui.saveItem", json!({"kind": "gpPackage"})).unwrap_err();
        assert!(e.contains("no geoprocessing has been run yet"), "{e}");
        let countries = app.session.map().layer_by_name("Countries").unwrap().id;
        app.session.active_layer = Some(countries);
        // Refused before the file is asked for: one waiting to be chosen isn't taken.
        choose(Some(dir.path().join("never.obj").display().to_string()));
        let e = app.run("ui.saveItem", json!({"kind": "obj", "heightField": "nothing"})).unwrap_err();
        assert!(e.contains("no field 'nothing'"), "{e}");
        assert!(crate::dialogs::PICKED.with(|p| p.borrow().is_some()), "asked where to save a refused model");
        for (kind, file, command, started) in [
            ("map", "m.rgismap", "map.save", "Save Map File"),
            ("layer", "l.rgislyr", "layer.save", "Save Layer File"),
            ("projectPackage", "p.rgispkg", "project.package", "Package Project"),
            ("mapPackage", "m.rgismpk", "map.package", "Package Map"),
            ("mobilePackage", "phone.rgismpk", "map.package", "Package Map"),
            ("obj", "c.stl", "share.export3d", "Export To 3D File"),
        ] {
            let path = dir.path().join(file);
            choose(Some(path.display().to_string()));
            app.session.active_layer = Some(countries);
            assert_eq!(app.run("ui.saveItem", json!({"kind": kind})).unwrap()["started"], started, "{kind}");
            assert!(app.export_job.is_some(), "{kind}");
            app.session.active_layer = None;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while land(&mut app) {
                assert!(std::time::Instant::now() < end, "{kind} never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the export worker publishes completion to its polled slot
            }
            assert!(path.is_file(), "{kind}: {:?}", app.session.notices);
            if kind == "obj" {
                assert!(std::fs::read(&path).unwrap().starts_with(b"#"), "an OBJ, whatever its name");
            }
            let ran = app.session.log.entries().last().unwrap();
            assert_eq!((ran.command.as_str(), ran.ok), (command, true));
            let given: Value = serde_json::from_str(&ran.params.to_string()).unwrap();
            assert_eq!(given["mobile"] == true, kind == "mobilePackage", "{given}");
            if kind == "obj" {
                assert_eq!(given["layer"], countries, "{given}");
            }
        }
    }

    /// Export Mesh refuses what it can before it asks for a file, says a refusal once its pane shows
    /// another section too, and doesn't use a file chosen for a layer that is another by then; a
    /// layer elsewhere whose file is gone isn't said to be missing from the mesh.
    #[test]
    fn export_mesh_is_refused_before_its_file_is_asked_for() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dem.obj");
        let choose = || crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(path.display().to_string()));
        let asked = || crate::dialogs::PICKED.with(|p| p.borrow().is_none());
        choose();
        crate::analysispane::export_mesh(&mut app, "mesh.obj", json!({"layer": ""}));
        assert!(app.workflow.error.take().is_some() && !asked() && app.export_job.is_none());
        let grid = "ncols 3\nnrows 3\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2 3\n4 5 6\n7 8 9\n";
        app.session.run("layer.addDataText", &json!({"fileName": "dem.asc", "text": grid})).unwrap();
        let dem = app.session.map().layers.iter().find(|l| l.raster.is_some()).unwrap().name.clone();
        let points = dir.path().join("sites.shp");
        app.session.run("share.exportLayer", &json!({"layer": "Cities", "path": points})).unwrap();
        app.session.run("layer.addData", &json!({"path": points, "name": "gone", "stream": true})).unwrap();
        app.session.map_mut().layers.iter_mut().find(|l| l.name == "gone").unwrap().source.as_mut().unwrap().error = Some("gone".into());
        // Said once of the map itself.
        app.session.notice_landed_rasters();
        let mark = app.session.notice_mark();
        crate::analysispane::export_mesh(&mut app, "mesh.obj", json!({"layer": dem}));
        assert!(asked() && app.workflow.error.is_none() && app.export_job.is_some(), "{:?}", app.workflow.error);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "the mesh never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the export worker publishes completion to its polled slot
        }
        assert!(path.is_file());
        let said: Vec<_> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.starts_with("Exported ")) && !said.iter().any(|t| t.contains("gone")), "{said:?}");
    }

    /// Print draws the page or the map on another thread and opens it once it is written; a second
    /// one waits for the first, whose file it would remove.
    #[test]
    fn print_draws_its_page_off_the_window() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run("layout.new", json!({"name": "Page", "template": "map"})).unwrap();
        let map = app.session.map().name.clone();
        for (print, file) in [("ui.printLayout", "Page.pdf".to_string()), ("ui.printMap", format!("{map}.pdf"))] {
            crate::OPENED.with(|o| o.borrow_mut().clear());
            let mark = app.session.notice_mark();
            app.run(print, json!({})).unwrap();
            let opened = || crate::OPENED.with(|o| o.borrow().clone());
            assert!(app.export_job.is_some() && opened().is_empty(), "{print} is drawn on the window's thread");
            for again in ["ui.printLayout", "ui.printMap"] {
                let e = app.run(again, json!({})).unwrap_err();
                assert!(e.contains("still running"), "{again}: {e}");
            }
            let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while land(&mut app) {
                assert!(std::time::Instant::now() < end, "the page never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the export worker publishes completion to its polled slot
            }
            let opened = opened();
            assert!(
                matches!(opened.as_slice(), [path] if path.ends_with(&file) && std::fs::read(path).unwrap().starts_with(b"%PDF")),
                "{print}: {opened:?}"
            );
            assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("for printing")), "{print}");
        }
    }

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
            *slot.lock().unwrap() = Some(ExportDone { wrote, write: None, list_hash: None });
            app.export_job = Some(ExportJob {
                started,
                command: "share.exportTable",
                name: "Export Table",
                control,
                slot,
                writes: None,
                table_step: Some(TableStep { params, active, recording_gen: app.ws.recording_gen }),
                list_after: None,
                extract_after: None,
                print: None,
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
    fn export_by_id_lands_the_requested_layer_file() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cities.geojson");
        let params = json!({"layer": "Cities", "path": path});
        let mark = app.session.notice_mark();
        app.run("share.exportLayer", params.clone()).unwrap();
        let error = app.run("share.exportLayer", params).unwrap_err();
        assert!(error.contains("Export Features") && error.contains("still running"), "{error}");
        assert!(app.session.notices_since(mark).iter().any(|n| n.error && n.text == error));

        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land(&mut app) {
            assert!(std::time::Instant::now() < end, "the export never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: export workers publish completion to the frame's polled slot
        }
        let (written, _) = rustgis_engine::data::io::read_path(&path).unwrap();
        let cities = &app.session.map().layer_by_name("Cities").unwrap().dataset;
        assert_eq!(written.features.len(), cities.features.len());
        let exported = format!("Exported {}", path.display());
        assert!(app.session.notices_since(mark).iter().any(|n| n.text == exported && !n.error));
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
        let slot: crate::Slot<ExportDone> = crate::Slot::default();
        *slot.lock().unwrap() =
            Some(ExportDone { wrote: Err("cancelled.geojson: permission denied".into()), write: None, list_hash: None });
        app.export_job = Some(ExportJob {
            started,
            command: "share.exportLayer",
            name: "Export Features",
            control,
            slot,
            writes: None,
            table_step: None,
            list_after: None,
            extract_after: None,
            print: None,
        });
        let mark = app.session.notice_mark();
        assert!(!land(&mut app));
        let notice = app.session.notices_since(mark).iter().find(|n| n.error).unwrap();
        assert_eq!(notice.command(), Some("share.exportLayer"));
        let failed = notice.failed().expect("real error must keep its Failed record even when Cancel was pressed");
        assert_eq!(failed.outcome, Outcome::ProjectUnchanged);
    }

    /// A pending point cloud download waits while another project is opening (never riding
    /// `readjob::opening` into the incoming project), and names its saved `.vpc` list once the
    /// project is replaced.
    #[test]
    fn a_pending_point_cloud_never_attaches_to_an_opening_project() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("incoming.rgis");
        let list = dir.path().join("points.vpc");
        std::fs::write(&list, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        let list_str = list.display().to_string();
        // Save a real project to open off the UI thread.
        let mut saver = RustGisApp::with_sample();
        saver.run("project.saveAs", json!({"path": &project})).unwrap();

        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let to = MosaicFor::active(&app);
        crate::readjob::run(&mut app, "project.open", json!({"path": &project})).unwrap();
        assert!(crate::readjob::opening(&app), "project.open must be in flight on the read worker");

        // The point cloud finishes downloading while project.open is in flight: it must wait, not
        // enqueue onto `readjob`'s `after_open` list for the incoming project.
        add_list_after_download(&mut app, &json!({"list": &list_str}), to, crate::stacui::ListFor::PointCloud);
        assert_eq!(app.pending_mosaics.len(), 1);

        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::readjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "project.open never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the read worker publishes project.open to its polled slot
        }
        assert!(!land(&mut app));
        assert!(app.pending_mosaics.is_empty());
        assert!(crate::readjob::under_way(&app).is_none(), "must not start Add Data in the incoming project");
        assert!(app.session.map().layer_by_name("points").is_none());
        assert!(
            app.session.notices.iter().any(|n| !n.error && n.text.contains(&list_str) && n.text.contains("layer.addData")),
            "expected a notice naming the saved .vpc and layer.addData: {:?}",
            app.session.notices
        );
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
