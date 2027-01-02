//! Add Data's whole-file reads, layer repair/reload, Load All Features, Convert To Annotation's read of a
//! layer read in place, local archive validation and model/script tools on the desktop run on a
//! thread of their own (#1291 step 3), so large reads
//! and tools don't hold the window: the status bar shows the run under way,
//! how far it has come and Cancel, and [`land`] then runs the command, which takes what was made
//! ([`reads`]) and adds it as it does when it runs here. They go one at a time, in the order
//! asked for: files dropped together wait for the one before, and so does a file added while one
//! is read, so the layers come in that order.

use std::collections::VecDeque;
use std::sync::Arc;

use egui::Ui;
use rustgis_engine::analysis::control::Control;
use rustgis_engine::cmd::imagery::ScanMove;
use rustgis_engine::cmd::reads;
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::theme::Tokens;

/// A desktop drop can span several prompts and reads. Keep its identity on the requests,
/// never on the session while waiting for a file (#5089).
#[derive(Clone, Copy)]
pub(crate) struct DropGroup(u64);

impl DropGroup {
    pub(crate) fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// A refusal before the command starts must not group the next edit with this drop.
fn with_drop_group<T>(app: &mut RustGisApp, group: Option<DropGroup>, run: impl FnOnce(&mut RustGisApp) -> T) -> T {
    let Some(group) = group else { return run(app) };
    app.session.merge_undo(format!("file drop {}", group.0));
    let result = run(app);
    app.session.cancel_undo_merge();
    result
}

struct AfterOpen {
    command: String,
    params: Value,
    then: Option<Completion>,
    folder: Option<std::path::PathBuf>,
    group: Option<DropGroup>,
}

/// The reads under way and waiting.
#[derive(Default)]
pub struct Reads {
    job: Option<ReadJob>,
    /// The commands waiting for the read before, in order.
    waiting: VecDeque<Asked>,
    /// Scoped cancellations deliver their callbacks on the next landing pass, after the UI
    /// has replaced the old request, rather than dropping waiting completions silently.
    cancelled: VecDeque<Asked>,
    /// Add Data asked for while a project is read to open, by its parameters and optional
    /// completion: asked for once the project opens, in it ([`follow_open`]), or said not added if
    /// it doesn't.
    after_open: Vec<AfterOpen>,
    /// The start-up view (a shell's projection and extent) for the start-up project being read:
    /// set once it opens, as the start sets it, and dropped without a word if it doesn't.
    start_view: Vec<(String, Value)>,
    #[cfg(test)]
    pub(crate) fail_spawn: bool,
}

impl Reads {
    pub(crate) fn adding_class_field(&self, session: &rustgis_engine::Session, layer: u32) -> bool {
        let Some(instance) = session.map().layer(layer).map(|l| l.instance_id()) else { return false };
        let matches = |a: &Asked| {
            a.command == "edit.addField"
                && a.opened == session.opened
                && a.map == session.map().instance_id()
                && a.layer == Some(instance)
                && a.params.get("name").and_then(Value::as_str) == Some("class")
        };
        self.job.as_ref().is_some_and(|job| matches(&job.asked)) || self.waiting.iter().any(matches)
    }
    /// Whether a write to standalone table `id` (named `name`) of the project opened as `opened`
    /// is under way or waiting. Until it lands, row numbers picked in the rows on screen would be
    /// applied to the rows it leaves: a second Delete would remove other records. Only the
    /// desktop's: the browser queues no table edits (see [`crate::table::rows_moving`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn writing_table(&self, opened: u64, id: u32, name: &str) -> bool {
        // As the engine finds a table (`project::find_table`): its name, in any ASCII case, or its
        // id, spaces around it trimmed. Over-matching (two names alike but for case) only waits.
        let names = |t: &Value| match t {
            Value::Number(n) => n.as_u64() == Some(u64::from(id)),
            Value::String(s) => s.eq_ignore_ascii_case(name) || s.trim().parse::<u32>().ok() == Some(id),
            _ => false,
        };
        let matches = |a: &Asked| {
            a.opened == opened
                && rustgis_engine::cmd::edit::table_edit_in_background(a.command).is_some()
                && a.params.get("table").is_some_and(names)
        };
        self.job.as_ref().is_some_and(|job| job.gone.is_none() && matches(&job.asked)) || self.waiting.iter().any(matches)
    }

    /// Closing a conversion preview cancels only its read, leaving unrelated queued work alone.
    pub(crate) fn cancel_shape_conversion(&mut self, request: u64) {
        let belongs = |a: &Asked| {
            a.command == "edit.previewShapeConversion"
                && a.relay.is_none()
                && a.params.get("request").and_then(Value::as_u64) == Some(request)
        };
        self.cancel_where(belongs);
    }
    /// Feature Cache's Cancel: the fills under way or waiting.
    pub(crate) fn cancel_fill(&mut self) {
        self.cancel_where(|a| matches!(a.command, "cache.fill" | "cache.auto") && a.relay.is_none());
    }
    /// Auto Cache turned on, under way or waiting, that was asked before it was last turned off,
    /// here or by an agent, a plugin or a script (`turned_off`: how often it has been by now).
    fn cancel_stale_auto_cache(&mut self, turned_off: u64) {
        self.cancel_where(|a| a.command == "cache.auto" && a.auto_cache_offs != turned_off);
    }
    pub(crate) fn cancel_annotation_grid(&mut self, request: u64) {
        self.cancel_where(|a| {
            a.command == "raster.imageGrid"
                && a.relay.is_none()
                && matches!(a.then.as_ref(), Some(Completion::ImageGrid(id)) if *id == request)
        });
    }
    /// An automatic fit of the Georeference pane still waiting or running: its points changed, a newer one is to be asked.
    pub(crate) fn cancel_georef_fits(&mut self) {
        self.cancel_where(Asked::supersedable);
    }
    /// How many automatic fits of the Georeference pane are still to be made: under way or waiting, none of them cancelled.
    #[cfg(test)]
    pub(crate) fn georef_fits_live(&self) -> usize {
        let running = self.job.iter().filter(|j| !j.control.is_cancelled() && j.asked.supersedable()).count();
        running + self.waiting.iter().filter(|a| a.supersedable()).count()
    }
    pub(crate) fn cancel_info_chart(&mut self, request: u64) {
        self.cancel_where(|a| matches!(a.then, Some(Completion::InfoChart(id)) if id == request));
    }
    /// The status bar's Cancel leaves what waits behind the run too, but not what is asked after it.
    /// Called before a request is queued: those waiting when it was pressed are left now.
    fn leave_cancelled(&mut self) {
        if let Some(job) = &mut self.job
            && job.cancel_waiting
            && job.control.is_cancelled()
        {
            job.cancel_waiting = false;
            self.cancelled.append(&mut self.waiting);
        }
    }
    /// The `raster.moveScan`s of the layer (by its instance) still under way or waiting, in the order they were asked: not one that
    /// was cancelled, nor what the status bar's Cancel, pressed while the run went, leaves when it stops (`land` does that): their
    /// results are no longer where the scan will be. What the outline and a drag are worked out from, and what Undo leaves.
    fn live_scan_moves(&self, layer: u64) -> impl Iterator<Item = &Asked> {
        let dropped = self.job.as_ref().is_some_and(|j| j.cancel_waiting && j.control.is_cancelled());
        let running = self.job.iter().filter(|j| j.gone.is_none() && !j.control.is_cancelled()).map(|j| &j.asked);
        running
            .chain(self.waiting.iter().filter(move |_| !dropped))
            .filter(move |a| a.command == "raster.moveScan" && a.layer == Some(layer))
    }
    /// The pane's Move Scans of `layer` still under way or waiting that Undo leaves now: those with no retained step above the
    /// height they were asked at (none of a task, a script or the Assistant). `all`: whatever the steps, as an Undo jump does.
    fn scan_moves_to_leave<'a>(&'a self, layer: u64, session: &'a rustgis_engine::Session, all: bool) -> impl Iterator<Item = &'a Asked> {
        self.live_scan_moves(layer).filter(move |a| a.relay.is_none() && a.then.is_none() && (all || !session.has_step_above(a.history)))
    }
    /// Whether Undo of the Georeference section's scan would leave a Move Scan now (so Undo is available with nothing to undo).
    pub(crate) fn would_leave_scan_move(&self, layer: u64, session: &rustgis_engine::Session) -> bool {
        self.scan_moves_to_leave(layer, session, false).next().is_some()
    }
    /// Undo of the Georeference section's scan, with Move Scan on or off, leaves its Move Scans still under way or waiting (those the
    /// pane asked, none of a task or another layer) unless a step was pushed above the Undo stack's height they were asked at: they
    /// were asked of the scan as it was, and landing after the step before them went back would put the turn on top of the undone
    /// state (#5932). A step made after them is undone first, as it is the last; what queued work ahead of them lands doesn't count
    /// (`land`). An Undo jump leaves them all before its first step (`all`), so none lands in the middle of it and clears Redo. Redo
    /// leaves them alone. Whether anything was left: such a move has no Undo step yet, so leaving it is the undo.
    pub(crate) fn cancel_scan_moves(&mut self, layer: u64, session: &rustgis_engine::Session, all: bool) -> bool {
        let any = self.scan_moves_to_leave(layer, session, all).next().is_some();
        if any {
            self.cancel_where(|a| {
                a.command == "raster.moveScan"
                    && a.layer == Some(layer)
                    && a.relay.is_none()
                    && a.then.is_none()
                    && (all || !session.has_step_above(a.history))
            });
        }
        any
    }
    fn cancel_where(&mut self, belongs: impl Fn(&Asked) -> bool) {
        if let Some(job) = &mut self.job
            && belongs(&job.asked)
        {
            // A request-specific cancel must not downgrade an earlier status-bar Cancel.
            if !job.control.is_cancelled() {
                job.cancel_waiting = false;
            }
            job.control.cancel();
        }
        let waiting = std::mem::take(&mut self.waiting);
        for asked in waiting {
            if belongs(&asked) {
                self.cancelled.push_back(asked);
            } else {
                self.waiting.push_back(asked);
            }
        }
    }
}

impl Asked {
    /// The Georeference pane's automatic fit: a newer one takes its place at every edit, so its being cancelled is no news.
    fn supersedable(&self) -> bool {
        self.then.as_ref().is_some_and(Completion::is_georef_fit)
    }
}

/// A command asked for, with where it was asked: the project, map and layer then open.
/// A reload also retains its source and confirmed editable state until it lands.
struct Asked {
    group: Option<DropGroup>,
    command: &'static str,
    params: Value,
    /// Admitted when asked, including while another read runs; never recreated at start or landing.
    ahead: Option<reads::ReadAhead>,
    /// What it reads, as its notices name it: the file, or the layer.
    what: String,
    opened: u64,
    map: u64,
    layer: Option<u64>,
    /// The map (its identity) a Zoom Frame's layer is in, where its recorded step names it.
    frame_map: Option<u64>,
    /// The exact archive and its presentation when asked, not a reusable list index.
    archive: Option<(usize, rustgis_engine::map::TileLayer)>,
    reload: Option<crate::reloaddata::Form>,
    /// A service add keeps the connection's display name until its actual landing.
    origin: Option<String>,
    /// Given what the command answered when it runs, or why it didn't (cancelled, or left).
    then: Option<Completion>,
    /// How often Auto Cache had been turned off when it was asked.
    auto_cache_offs: u64,
    /// A direct relay archive call owns its real completion, rather than a Native callback.
    relay: Option<rustgis_assistant::relay::Relay>,
    /// The recording it was asked in, the only one its step goes to ([`RustGisApp::current_recording_gen`]).
    recording: Option<u64>,
    /// Bounds automatic background retries when an image overview lands during shape fitting.
    #[cfg(not(target_arch = "wasm32"))]
    retried_overview: bool,
    /// The open project's state, the state last saved, and its changes outside Undo
    /// ([`rustgis_engine::Session::recovery_unsaved_marks`]) when a project was asked to replace it
    /// (`project.open`): one changed since in any way isn't replaced by it ([`Gone::Edited`]). The
    /// desktop refuses changes while an open is under way; this catches those made around it (the
    /// Assistant, a script, a read that landed before the open started).
    replaces: Option<(u64, Option<u64>, u64)>,
    /// The Undo stack's height when it was asked ([`rustgis_engine::Session::undo_height`]), moved along when queued work ahead of
    /// it lands ([`land`]) and kept from rising above the stack: a step pushed above it is a step made after the move, which Undo
    /// takes first ([`rustgis_engine::Session::has_step_above`]).
    history: u64,
}

/// What a caller does once the command lands (Model Designer shows its run).
pub type Then = fn(&mut RustGisApp, Landed);

#[derive(Clone)]
enum Completion {
    Command(Then),
    Designer(Then, Vec<(String, u64)>),
    Arrived(crate::Slot<Landed>),
    ShapeConversion(Option<u64>),
    #[cfg(not(target_arch = "wasm32"))]
    StacCube(u64),
    WorkflowSimilar(u64),
    WorkflowRoute(u64),
    WorkflowSimulation(u64),
    /// Data Engineering or Exploratory Analysis, by its command.
    WorkflowRows(&'static str, u64),
    WorkflowSight(u64),
    WorkflowMeasure(u64),
    Profile(u64),
    WorkflowGeoref(u64),
    /// The Georeference pane's automatic fit of its points ([`crate::analysispane::georef_fit_ran`]).
    WorkflowGeorefFit(u64),
    ImageGrid(u64),
    InfoChart(u64),
    DelimitedText(Box<crate::dialogs::CsvRetry>),
    AddField(crate::table::RevealField),
    #[cfg(not(target_arch = "wasm32"))]
    TaskStep {
        task: String,
        step: usize,
        request: u64,
    },
}
impl Completion {
    /// The Georeference pane's own automatic fit: asked again at every pause in the points, so what it leaves is no news.
    fn is_georef_fit(&self) -> bool {
        matches!(self, Completion::WorkflowGeorefFit(_))
    }

    fn deliver(self, app: &mut RustGisApp, result: Landed) {
        match self {
            Self::Command(then) | Self::Designer(then, _) => then(app, result),
            Self::Arrived(slot) => {
                *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
            }
            Self::ShapeConversion(request) => crate::shapeconvert::landed(app, request, result),
            #[cfg(not(target_arch = "wasm32"))]
            Self::StacCube(setup) => crate::stacui::cube_landed(app, setup, result),
            Self::WorkflowSimilar(request) => crate::analysispane::similar_ran(app, request, result),
            Self::WorkflowRoute(request) => crate::analysispane::route_ran(app, request, result),
            Self::WorkflowSimulation(request) => crate::analysispane::simulation_ran(app, request, result),
            Self::WorkflowRows(command, request) => crate::analysispane::rows_ran(app, command, request, result),
            Self::WorkflowSight(request) => crate::analysispane::sight_ran(app, request, result),
            Self::WorkflowMeasure(request) => crate::analysispane::measure_ran(app, request, result),
            Self::Profile(request) => crate::workspacepanes::profile_ran(app, request, result),
            Self::WorkflowGeoref(request) => crate::analysispane::georef_ran(app, request, result),
            Self::WorkflowGeorefFit(request) => crate::analysispane::georef_fit_ran(app, request, result),
            Self::InfoChart(request) => crate::infocharts::landed(app, request, result),
            Self::ImageGrid(request) => crate::annotation::landed(app, request, result),
            Self::DelimitedText(retry) => crate::dialogs::csv_add_landed(app, *retry, result),
            Self::AddField(target) => crate::table::add_field_landed(app, target, result),
            #[cfg(not(target_arch = "wasm32"))]
            Self::TaskStep { task, step, request } => crate::workspacepanes::task_step_ran(app, &task, step, request, result),
        }
    }
}

pub use crate::Landed;

/// A read under way: what it is for, its Cancel and progress, and what it read once done.
struct ReadJob {
    asked: Asked,
    /// What it was for went while it read: cancelled, it keeps its place until its thread ends
    /// (a reader that doesn't stop for Cancel still runs), so reads still go one at a time.
    gone: Option<Gone>,
    name: &'static str,
    control: Arc<Control>,
    /// Status-bar cancellation stops the queue; closing one conversion leaves other reads alone.
    cancel_waiting: bool,
    slot: crate::Slot<Result<reads::Read, String>>,
    /// A reload's target and what its file held, looked at on its thread as the read started.
    seen: Option<(crate::diskwatch::Target, crate::Slot<crate::diskwatch::Seen>)>,
    /// A QGIS project's import's first part under way: its file read and parsed, before the
    /// import itself starts ([`scan`]).
    #[cfg(not(target_arch = "wasm32"))]
    scan: Option<crate::Slot<Result<rustgis_engine::cmd::qgis::ImportScan, String>>>,
}

impl ReadJob {
    /// What it was for went: it is cancelled. What waits goes on, unless the status bar's Cancel
    /// was pressed before.
    fn leave(&mut self, why: Gone) {
        if !self.control.is_cancelled() {
            self.cancel_waiting = false;
        }
        self.control.cancel();
        self.gone = Some(why);
    }
}

/// Runs Add Data, Load All, Repair/Reload Data, Convert To Annotation, archive reload/repair, model/script
/// tools or the topology check with `p`: its read on a thread of its own when the desktop app makes it
/// so ([`reads::read_ahead`]), after any under way; here and now otherwise. While one is under way or
/// waiting it answers that, not what the command installs, which comes as it lands.
pub fn run(app: &mut RustGisApp, command: &'static str, p: Value) -> Result<Value, String> {
    run_then(app, command, p, None)
}

/// Runs `command` as [`run_then`] when the app reads off the frame, else here and now, `then` told
/// either way.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run_and_tell(app: &mut RustGisApp, command: &'static str, p: Value, then: Then) {
    if app.reads_off_frame {
        // An error starting it is given to `then` too.
        let _ = run_then(app, command, p, Some(then));
    } else {
        let result = app.run(command, p);
        then(app, Landed::Ran(result));
    }
}

/// [`run`], then `then` with what the command answered once it ran, here or as it lands, or why
/// it never ran.
pub fn run_then(app: &mut RustGisApp, command: &'static str, p: Value, then: Option<Then>) -> Result<Value, String> {
    run_presented(app, command, p, then.map(Completion::Command), None, None)
}

/// Keep renamed inputs with this request even if the canvas changes while it waits.
pub(crate) fn run_designer(app: &mut RustGisApp, p: Value, then: Then, inputs: Vec<(String, u64)>) -> Result<Value, String> {
    run_presented(app, "model.run", p, Some(Completion::Designer(then, inputs)), None, None)
}

/// The caller keeps its input until this one-use completion slot receives the real result.
pub(crate) fn run_with_reply(app: &mut RustGisApp, command: &'static str, p: Value, slot: crate::Slot<Landed>) -> Result<Value, String> {
    run_presented(app, command, p, Some(Completion::Arrived(slot)), None, None)
}

/// Carries the originating request through success, failure and abandonment callbacks alike.
pub(crate) fn run_shape_conversion(app: &mut RustGisApp, p: Value) -> Result<Value, String> {
    let request = p.get("request").and_then(Value::as_u64);
    run_presented(app, "edit.previewShapeConversion", p, Some(Completion::ShapeConversion(request)), None, None)
}

/// Tells the STAC dialog as it was set up when it asked for a time series.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run_stac_cube(app: &mut RustGisApp, p: Value, setup: u64) -> Result<Value, String> {
    run_presented(app, "stac.addCube", p, Some(Completion::StacCube(setup)), None, None)
}

/// Gives the final ranking to the pane request that asked for it, rather than its queue receipt.
pub(crate) fn run_workflow_similar(app: &mut RustGisApp, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, "data.similar", p, Some(Completion::WorkflowSimilar(request)), None, None)
}

/// Gives a computed route to the Network section request that asked for it.
pub(crate) fn run_workflow_route(app: &mut RustGisApp, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, "analysis.route", p, Some(Completion::WorkflowRoute(request)), None, None)
}

/// Gives the simulated points to the Simulation section request that asked for them.
pub(crate) fn run_workflow_simulation(app: &mut RustGisApp, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, "analysis.simulate", p, Some(Completion::WorkflowSimulation(request)), None, None)
}

/// Gives a profile or an exploration of a layer (`command`, `data.profile` or `data.explore`) to the
/// Workflows section request that asked for it.
pub(crate) fn run_workflow_rows(app: &mut RustGisApp, command: &'static str, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, command, p, Some(Completion::WorkflowRows(command, request)), None, None)
}

/// Gives a line of sight to the pane request that asked for it.
pub(crate) fn run_workflow_sight(app: &mut RustGisApp, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, "analysis.lineOfSight", p, Some(Completion::WorkflowSight(request)), None, None)
}

/// Gives a measurement to the Mensuration section request that asked for it.
pub(crate) fn run_workflow_measure(app: &mut RustGisApp, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, "raster.measure", p, Some(Completion::WorkflowMeasure(request)), None, None)
}

/// Gives a profile (`command`, one of `profile.*`) to the Profile pane request that asked for it.
pub(crate) fn run_profile(app: &mut RustGisApp, command: &'static str, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, command, p, Some(Completion::Profile(request)), None, None)
}

/// Gives a fit or a warp to the Georeference pane attempt that asked for it, through every outcome.
pub(crate) fn run_workflow_georef(app: &mut RustGisApp, command: &'static str, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, command, p, Some(Completion::WorkflowGeoref(request)), None, None)
}

/// Gives the Georeference pane's automatic fit (`raster.gcpFit`) to the attempt numbered `request`, through every outcome.
pub(crate) fn run_georef_fit(app: &mut RustGisApp, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, "raster.gcpFit", p, Some(Completion::WorkflowGeorefFit(request)), None, None)
}

pub(crate) fn run_info_chart(app: &mut RustGisApp, p: Value, request: Option<u64>) -> Result<Value, String> {
    run_presented(app, "info.chart", p, request.map(Completion::InfoChart), None, None)
}

/// Original grid lookup shares the read queue and carries its request through every outcome.
pub(crate) fn run_image_grid(app: &mut RustGisApp, p: Value, request: u64) -> Result<Value, String> {
    run_presented(app, "raster.imageGrid", p, Some(Completion::ImageGrid(request)), None, None)
}

/// Runs Add Delimited Text's `layer.addData` through the read queue and restores the dialog's
/// file, explicit column picks, CRS, and separator if the background read fails.
pub(crate) fn run_delimited_text(app: &mut RustGisApp, p: Value, retry: crate::dialogs::CsvRetry) -> Result<Value, String> {
    run_presented(app, "layer.addData", p, Some(Completion::DelimitedText(Box::new(retry))), None, None)
}

/// Runs `edit.addField` through the read queue and reveals the new column once it lands.
pub(crate) fn run_add_field(app: &mut RustGisApp, p: Value, reveal: Option<crate::table::RevealField>) -> Result<Value, String> {
    run_presented(app, "edit.addField", p, reveal.map(Completion::AddField), None, None)
}

/// Keeps a service layer's title and connection display name outside recorded parameters
/// until its admitted discovery lands. The ordinary read queue owns progress and Cancel.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run_service(app: &mut RustGisApp, p: Value, name: &str, origin: Option<&str>) -> Result<Value, String> {
    run_presented(app, "service.add", p, None, Some((name.to_string(), origin.map(str::to_string))), None)
}

/// Keeps the connection a database was just asked for from with its read (`answer` is what
/// [`run`] said of it), for Recent to name it by as it lands.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn keep_origin(app: &mut RustGisApp, answer: &Value, origin: Option<&str>) {
    // Held for the project being opened: it isn't among the reads yet.
    if opening(app) {
        return;
    }
    let asked = if answer.get("waiting").is_some() {
        app.reads.waiting.back_mut()
    } else if answer.get("started").is_some() {
        app.reads.job.as_mut().map(|job| &mut job.asked)
    } else {
        None
    };
    if let Some(asked) = asked.filter(|asked| asked.command == "layer.addDatabase") {
        asked.origin = origin.map(str::to_string);
    }
}

/// Runs one step from the Tasks pane off the window thread when it prepares SQL work, updating
/// the pane's current step and message once it lands if that task and request still own it (#4846).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run_task_step(app: &mut RustGisApp, p: Value, task: String, step: usize, request: u64) -> Result<Value, String> {
    run_presented(app, "task.run", p, Some(Completion::TaskStep { task, step, request }), None, None)
}

/// Converts only the rows whose date interpretation the user previewed.
pub(crate) fn run_date_preview(app: &mut RustGisApp, p: Value, dataset: rustgis_engine::data::Dataset) -> Result<Value, String> {
    run_presented(app, "edit.convertField", p, None, None, Some(dataset))
}

/// Queues the admitted read with optional presentation supplied by the service dialog/tree.
fn run_presented(
    app: &mut RustGisApp,
    command: &'static str,
    p: Value,
    then: Option<Completion>,
    presentation: Option<(String, Option<String>)>,
    preview: Option<rustgis_engine::data::Dataset>,
) -> Result<Value, String> {
    queue(app, command, p, None, then, presentation, preview)
}

pub(crate) fn run_dropped(app: &mut RustGisApp, p: Value, group: DropGroup) -> Result<Value, String> {
    queue(app, "layer.addData", p, Some(group), None, None, None)
}

fn queue(
    app: &mut RustGisApp,
    command: &'static str,
    mut p: Value,
    group: Option<DropGroup>,
    then: Option<Completion>,
    presentation: Option<(String, Option<String>)>,
    preview: Option<rustgis_engine::data::Dataset>,
) -> Result<Value, String> {
    if !app.reads_off_frame {
        // Read here and now: what its file holds now is what it reads.
        if matches!(command, "layer.reloadData" | "map.reloadTiles") {
            crate::diskwatch::reading(app, command, &p);
        }
        app.ui.quiet_failure = then.as_ref().is_some_and(Completion::is_georef_fit);
        let r = with_drop_group(app, group, |app| app.run(command, p));
        app.ui.quiet_failure = false;
        return answered(app, then, r);
    }
    // Data asked for while a project opens is for that project: asked for there once it opens, as
    // what is asked for in one project may not land in another ([`follow_open`]).
    let holds_after_open = then.is_none() || matches!(then, Some(Completion::DelimitedText(_)));
    if command == "layer.addData" && holds_after_open && presentation.is_none() && opening(app) {
        return hold_for_open_with(app, command, p, then, group);
    }
    // Their buttons ask here rather than through `RustGisApp::run`, which refuses what would go
    // into the project the open replaces.
    if matches!(command, "layer.addZarr" | "stac.addCube" | "cube.open") && opening(app) {
        let why = app.refused_while_opening(command);
        not_run(app, then, why.clone());
        return Err(why);
    }
    #[cfg(test)]
    if let Some(answer) = app.probed_background_start(command) {
        return answer;
    }
    // A field edit given no layer or table works on the active layer: bound to it now, so
    // it lands on that layer and its recorded step names it, whichever layer is active by then.
    if matches!(command, "edit.convertField" | "edit.addField" | "edit.fieldTimeZone")
        && ["layer", "table"].iter().all(|k| p.get(*k).is_none_or(Value::is_null))
        && let Ok(id) = app.session.layer_id(&p)
    {
        if p.is_null() {
            p = json!({});
        }
        if let Some(params) = p.as_object_mut() {
            params.insert("layer".into(), json!(id));
        }
    }
    // A Zoom Frame to a layer: bound to it by its id in the frame's map, so it lands on that layer
    // and its recorded step names it, though layers are renamed before it lands.
    let frame_layer = (command == "layout.frameZoom").then(|| rustgis_engine::cmd::shown::frame_zoom_layer(&app.session, &p)).flatten();
    if let Some((_, id)) = frame_layer
        && let Some(params) = p.as_object_mut()
    {
        params.insert("layer".into(), json!(id));
    }
    let surface_target = rustgis_engine::cmd::surface::reads_in_place(&app.session, command, &p)
        && rustgis_engine::cmd::surface::target_id(&app.session, command, &p)?.is_some();
    let layer = (surface_target
        || matches!(
            command,
            "layer.loadAll"
                | "layer.reloadData"
                | "layer.repairSource"
                | "labels.convert"
                | "source.syncState"
                | "table.statistics"
                | "info.chart"
                | "data.similar"
                | "data.profile"
                | "data.explore"
                | "raster.imageGrid"
                | "raster.spectral"
                | "raster.scaled"
                | "edit.previewShapeConversion"
                | "layer.sizeBy"
                | "layer.styleRoads"
                | "map.checkColors"
                | "analysis.lineOfSight"
                | "profile.create"
                | "profile.autoComplete"
                | "profile.crossSection"
                | "profile.alongLine"
                | "profile.alongSelected"
                | "analysis.route"
                | "analysis.simulate"
                | "style.apply"
                | "style.importQgis"
                | "raster.georeference"
                | "raster.moveScan"
                | "edit.calculateGeometry"
                | "select.all"
                | "select.switch"
                | "select.layerFromSelection"
        )
        // Its layer is optional: without one it measures on the globe, not on the active layer.
        // One that is no name or id is left for the command to refuse.
        || (command == "raster.measure" && p.get("layer").is_some_and(|layer| layer.is_string() || layer.is_number()))
        || (matches!(command, "edit.convertField" | "edit.addField" | "edit.fieldTimeZone" | "select.byAttributes")
            && p.get("table").is_none_or(Value::is_null))
        // A store given by its address or folder is summarised, whatever layer is active.
        || (command == "zarr.reduce" && ["path", "url"].iter().all(|k| p.get(*k).is_none_or(Value::is_null)))
        // Nor whatever a trend's or a summary's cube is of.
        || (matches!(command, "cube.reduce" | "cube.trend")
            && ["cube", "layers", "collection", "path", "url"].iter().all(|k| p.get(*k).is_none_or(Value::is_null))))
    .then(|| app.session.layer_id(&p).ok().and_then(|id| app.session.map().layer(id)).map(|l| (l.instance_id(), l.name.clone())))
    .flatten();
    let notice_mark = app.session.notice_mark();
    if layer.is_some() {
        let id = app.session.layer_id(&p)?;
        if p.is_null() {
            p = json!({});
        }
        let Some(params) = p.as_object_mut() else {
            let error = tl!("Load All parameters must be an object").to_string();
            app.command_failed(command, &error, notice_mark);
            not_run(app, then, error.clone());
            return Err(error);
        };
        params.insert("layer".into(), json!(id));
    }
    // A QGIS project's import is admitted once its file has been read, on a thread ([`scan`]).
    let mut ahead = if command == "project.importQgis" && cfg!(not(target_arch = "wasm32")) {
        None
    } else {
        match reads::read_ahead(&mut app.session, command, &p) {
            Ok(ahead) => Some(ahead),
            Err(error) => {
                if !then.as_ref().is_some_and(Completion::is_georef_fit) {
                    app.command_failed(command, &error, notice_mark);
                }
                not_run(app, then, error.clone());
                return Err(error);
            }
        }
    };
    if let (Some(dataset), Some(ahead)) = (preview, ahead.as_mut()) {
        ahead.keep_preview(dataset);
    }
    app.reads.leave_cancelled();
    // Load All asked again for a layer it is reading already.
    if command == "layer.loadAll"
        && let Some((instance, _)) = &layer
    {
        let recording = app.current_recording_gen();
        // (One cancelled, or whose map or project went, never loads it: a new request waits behind it.)
        let running = app.reads.job.iter_mut().filter(|j| j.gone.is_none() && !j.control.is_cancelled()).map(|j| &mut j.asked);
        if let Some(asked) = running.chain(&mut app.reads.waiting).find(|a| a.command == command && a.layer == Some(*instance)) {
            // Asked for in a recording now, so its step goes there.
            if recording.is_some() {
                asked.recording = recording;
            }
            return Ok(json!({"reading": instance}));
        }
    }
    let archive = matches!(command, "map.reloadTiles" | "map.repairTiles").then(|| reads::archive_target(&app.session, &p)).flatten();
    if let Some((i, _)) = &archive
        && let Some(params) = p.as_object_mut()
    {
        params.insert("index".into(), json!(i));
    }
    let what = match &layer {
        Some((_, name)) => name.clone(),
        None if archive.is_some() => archive.as_ref().map(|(_, tile)| tile.name.clone()).unwrap_or_default(),
        // A model by its name (one drawn but not yet named has none: see `called`).
        None if command == "model.run" => p.get("name").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string(),
        None if command == "task.run" => p.get("task").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string(),
        None if command == "notebook.run" => p.get("notebook").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string(),
        None if command == "service.add" => {
            p.get("name").or_else(|| p.get("layer")).and_then(Value::as_str).unwrap_or_default().to_string()
        }
        None => p.get("path").and_then(Value::as_str).map(|path| file_name(path).to_string()).unwrap_or_default(),
    };
    let (what, origin) = presentation.unwrap_or((what, None));
    let reload = if command == "layer.reloadData" {
        match app.session.layer_id(&p).and_then(|id| crate::reloaddata::Form::for_read(&app.session, id)) {
            Ok(form) => Some(form),
            Err(why) => {
                not_run(app, then, why.clone());
                return Err(why);
            }
        }
    } else {
        None
    };
    let asked = Asked {
        group,
        command,
        params: p,
        ahead,
        what,
        opened: app.session.opened,
        map: app.session.map().instance_id(),
        layer: layer.map(|(instance, _)| instance),
        frame_map: frame_layer.map(|(map, _)| map),
        archive,
        reload,
        origin,
        then,
        relay: None,
        recording: app.current_recording_gen(),
        #[cfg(not(target_arch = "wasm32"))]
        retried_overview: false,
        replaces: (command == "project.open").then(|| revision(app)),
        history: app.session.undo_height(),
        auto_cache_offs: app.session.auto_cache_offs,
    };
    if command == "project.open" {
        // Text still being typed in the Format pane (a map text's, a layout element's) is saved
        // now, after the open noted the project as it was: the open then sees it as a change and is
        // left as it lands, rather than replacing it, and the pane can't be changed meanwhile.
        crate::graphicformat::commit_drafts(app);
        supersede_opens(app);
    }
    if busy(app) {
        app.reads.waiting.push_back(asked);
        return Ok(json!({"waiting": app.reads.waiting.len()}));
    }
    match placed(app, &asked) {
        Ok(p) => start(app, asked, p),
        Err(why) => {
            let why = why.to_string();
            not_run(app, asked.then.clone(), why.clone());
            Err(why)
        }
    }
}

/// A project asked for while another is read (or waits to be) opens instead of it: the one under
/// way is cancelled and those waiting are left, each said, so the last asked for opens.
fn supersede_opens(app: &mut RustGisApp) {
    if let Some(job) = app.reads.job.as_mut().filter(|job| job.asked.command == "project.open" && job.gone.is_none()) {
        job.leave(Gone::Superseded);
    }
    let (opens, others): (VecDeque<Asked>, VecDeque<Asked>) =
        std::mem::take(&mut app.reads.waiting).into_iter().partition(|asked| asked.command == "project.open");
    app.reads.waiting = others;
    let mut left = Vec::new();
    for asked in &opens {
        leave(app, &mut left, asked, Gone::Superseded);
    }
    for (what, why) in left {
        app.session.notify(crate::i18n::fmt("{what} was left: {why}", &[("what", &what), ("why", &why.to_string())]), false);
    }
    // What was asked for during the opens left was for them, not the one asked for now.
    drop_after_open(app);
}

/// Queues an archive or statistics read already admitted by the relay, without dispatching another command.
pub fn admitted(app: &mut RustGisApp, ahead: reads::ReadAhead, relay: rustgis_assistant::relay::Relay) {
    let Some((command, params)) = ahead.command() else {
        finish_relay(app, &relay, Err(tl!("This read was already started").to_string()));
        return;
    };
    let params = params.clone();
    let archive = matches!(command, "map.reloadTiles" | "map.repairTiles").then(|| reads::archive_target(&app.session, &params)).flatten();
    let layer = matches!(
        command,
        "table.statistics"
            | "info.chart"
            | "data.similar"
            | "data.profile"
            | "data.explore"
            | "layer.sizeBy"
            | "layer.styleRoads"
            | "map.checkColors"
            | "analysis.route"
            | "analysis.simulate"
    )
    .then(|| app.session.layer_id(&params).ok().and_then(|id| app.session.map().layer(id)).map(|l| (l.instance_id(), l.name.clone())))
    .flatten();
    let what =
        layer.as_ref().map(|(_, name)| name.clone()).or_else(|| archive.as_ref().map(|(_, tile)| tile.name.clone())).unwrap_or_default();
    let asked = Asked {
        group: None,
        command,
        params,
        ahead: Some(ahead),
        what,
        opened: app.session.opened,
        map: app.session.map().instance_id(),
        layer: layer.map(|(instance, _)| instance),
        frame_map: None,
        archive,
        reload: None,
        origin: None,
        then: None,
        relay: Some(relay),
        recording: app.current_recording_gen(),
        #[cfg(not(target_arch = "wasm32"))]
        retried_overview: false,
        replaces: None,
        history: app.session.undo_height(),
        auto_cache_offs: app.session.auto_cache_offs,
    };
    app.reads.leave_cancelled();
    if busy(app) {
        app.reads.waiting.push_back(asked);
    } else {
        match placed(app, &asked) {
            Ok(p) => {
                let _ = start(app, asked, p);
            }
            Err(why) => not_run_asked(app, &asked, why.to_string()),
        }
    }
}

/// Leaves every read still waiting, for the status bar's Cancel on the one that ran.
fn leave_waiting(app: &mut RustGisApp) {
    let (fits, waiting): (Vec<Asked>, Vec<Asked>) = std::mem::take(&mut app.reads.waiting).into_iter().partition(Asked::supersedable);
    // The pane's own fit is no news; it is told why it didn't run all the same.
    for asked in fits {
        let what = called(asked.command, &asked.what).to_string();
        not_run_asked(app, &asked, crate::i18n::fmt("{what} was cancelled before starting", &[("what", &what)]));
    }
    let n = waiting.len();
    let left_too = match n {
        1 => tl!("The one waiting after it was left too").to_string(),
        _ => crate::i18n::fmt("The {n} waiting after it were left too", &[("n", &n.to_string())]),
    };
    if n > 0 {
        app.session.notify(left_too.clone(), false);
    }
    for asked in waiting {
        not_run_asked(app, &asked, left_too.clone());
    }
}

fn not_run_asked(app: &mut RustGisApp, asked: &Asked, why: String) {
    service_result(app, asked, Err(why.clone()));
    if matches!(asked.command, "layer.reloadData" | "map.reloadTiles") {
        crate::diskwatch::not_read(app, asked.command, &asked.params);
    }
    not_run(app, asked.then.clone(), why.clone());
    if let Some(relay) = &asked.relay {
        relay.begin_archive_landing(&mut app.session);
        finish_relay(app, relay, Err(why));
    }
}

/// Updates only this service add's pending dialog line; generic failures already have notices.
fn service_result(app: &mut RustGisApp, asked: &Asked, result: Result<(), String>) {
    let pending = crate::serviceui::adding(&asked.what);
    if asked.command == "service.add"
        && asked.opened == app.session.opened
        && asked.map == app.session.map().instance_id()
        && app.dialogs.open == Some("addService")
        && app.dialogs.info.as_deref() == Some(pending.as_str())
    {
        app.report_step(true, Some(&pending), result.map(|()| crate::serviceui::added(&asked.what)));
    }
}

/// Resumed relay suffixes have the same interaction guard as calls run by `Relay::poll`.
fn finish_relay(app: &mut RustGisApp, relay: &rustgis_assistant::relay::Relay, result: Result<Value, String>) {
    let state = app.session.state();
    relay.finish_archive_read(&mut app.session, result);
    if app.session.state() != state {
        app.map.cancel_edit_drags();
    }
}

/// What the command answered, `r`, given to `then` first.
fn answered(app: &mut RustGisApp, then: Option<Completion>, r: Result<Value, String>) -> Result<Value, String> {
    if let Some(then) = then {
        then.deliver(app, Landed::Ran(r.clone()));
    }
    r
}

/// Why the command never ran, given to `then`.
fn not_run(app: &mut RustGisApp, then: Option<Completion>, why: String) {
    if let Some(then) = then {
        then.deliver(app, Landed::NotRun(why));
    }
}

/// `asked` left for `why`: its `then` told now, and kept in `left` for the notice.
fn leave(app: &mut RustGisApp, left: &mut Vec<(String, Gone)>, asked: &Asked, why: Gone) {
    let what = called(asked.command, &asked.what).to_string();
    not_run_asked(app, asked, crate::i18n::fmt("{what} was left: {why}", &[("what", &what), ("why", &why.to_string())]));
    // The pane's own fit is no news (it is asked again of the points the pane holds).
    if !asked.supersedable() {
        left.push((what, why));
    }
}

/// What a command asked for is called in a notice: a script, an unnamed model or anything else
/// that gives no name, by the command's name.
fn called<'a>(command: &str, what: &'a str) -> &'a str {
    match (what.is_empty(), command) {
        (false, _) => what,
        (true, "script.run") => tl_raw!("Run Script"),
        (true, "model.run") => tl_raw!("Run Model"),
        (true, "task.run") => tl_raw!("Run Task"),
        (true, "notebook.run") => tl_raw!("Run Cells"),
        (true, "layer.addSql") => tl_raw!("Add Data From SQL"),
        (true, "topology.validate") => tl_raw!("Error Inspector"),
        (true, "table.statistics") => tl_raw!("Column Statistics"),
        (true, "info.chart") => tl_raw!("Chart a Layer"),
        (true, "data.similar") => tl_raw!("Find Similar"),
        (true, "data.profile") => tl_raw!("Data Engineering"),
        (true, "data.explore") => tl_raw!("Exploratory Analysis"),
        (true, "raster.measure") => tl_raw!("Mensuration Tools"),
        (true, "analysis.route") => tl_raw!("Network Analysis"),
        (true, "analysis.simulate") => tl_raw!("Simulation"),
        (true, "labels.report") => tl_raw!("Label Report"),
        (true, "map.suggestScaleRanges") => tl_raw!("Suggest Visibility Ranges"),
        (true, "layer.sizeBy") => tl_raw!("Size by Field"),
        (true, "layer.styleRoads") => tl_raw!("Roads by Type"),
        (true, "map.checkColors") => tl_raw!("Check Map Colors"),
        (true, "cache.fill" | "cache.auto") => tl_raw!("Fill Cache"),
        (true, "plugin.prepare") => tl_raw!("Prepare Plugin Environment"),
        (true, "zarr.reduce") => tl_raw!("Summarise Zarr Over Time"),
        (true, "cube.reduce") => tl_raw!("Summarise a Data Cube over Time"),
        (true, "cube.trend") => tl_raw!("Trend Analysis"),
        (true, "layer.addZarr") => tl_raw!("Add Zarr Variable"),
        (true, "stac.addCube") => tl_raw!("Add STAC Data Cube"),
        (true, "cube.open") => tl_raw!("Open a Data Cube"),
        (true, "layer.zoomTo") => tl_raw!("Zoom To Layer"),
        (true, "map.zoomFull") => tl_raw!("Full Extent"),
        (true, "layout.frameZoom") => tl_raw!("Zoom Frame"),
        (true, "select.byRadius") => tl_raw!("Select by Radius"),
        (true, "select.byAttributes") => tl_raw!("Select By Attributes"),
        (true, "select.all") => tl_raw!("Select All"),
        (true, "select.switch") => tl_raw!("Switch Selection"),
        (true, "style.apply") => tl_raw!("Apply Style"),
        (true, "layer.pasteSymbology") => tl_raw!("Paste Symbology"),
        (true, "style.importQgis") => tl_raw!("Import QGIS Style"),
        (true, "project.importArcgisPro") => tl_raw!("Import ArcGIS Pro Layers"),
        (true, "project.importQgis") => tl_raw!("Import QGIS Project"),
        (true, "service.add") => tl_raw!("Add Service Layer"),
        (true, "service.layers") => tl_raw!("List Service Layers"),
        (true, "ee.add") => tl_raw!("Add Earth Engine Layer"),
        (true, "ee.composite") => tl_raw!("Add Earth Engine Composite"),
        (true, "ee.renew") => tl_raw!("Renew Earth Engine Layer"),
        (true, "info.fileLayers") => tl_raw!("List Layers in File"),
        (true, "edit.previewShapeConversion") => tl_raw!("Preview Shape Conversion"),
        (true, "raster.imageGrid") => tl_raw!("Original Image Grid"),
        (true, "source.syncState") => tl_raw!("Source File State"),
        (true, "map.reloadTiles") => tl_raw!("Reload Tile Archive"),
        (true, "map.repairTiles") => tl_raw!("Repair Tile Archive"),
        (true, "offline.keepRows") => tl_raw!("Keep Field Package Rows"),
        (true, _) => tl_raw!("A background read"),
    }
}

/// The file `asked` was to add, when it adds one ([`crate::diagnosticlog::added_file`]).
fn added(asked: &Asked) -> Option<String> {
    crate::diagnosticlog::added_file(asked.command, &asked.params)
}

/// A path's last part, as a notice names the file.
fn file_name(path: &str) -> &str {
    std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path)
}

/// Whether a read is under way or waiting: a file or layer read, a model or a script run.
pub(crate) fn busy(app: &RustGisApp) -> bool {
    app.reads.job.is_some() || !app.reads.waiting.is_empty() || !app.reads.cancelled.is_empty()
}

/// The box and the turn (degrees, from 0 up to 360) the last `raster.moveScan` of `layer` still under way or waiting (in the order
/// they were asked) leaves it at: until it lands the scan still has its old state, and the outline, a drag, a typed angle and the
/// next move are worked out from this one (#5932). `None` when no move of that layer is in the queue, so the scan's own are the
/// ones. One that was cancelled or whose project went counts for nothing.
pub(crate) fn pending_scan_move(app: &RustGisApp, layer: u32) -> Option<([f64; 4], f64)> {
    // By the layer's instance, as the queue holds it: the name or id a script asked with is the same layer, and another map's is not.
    let instance = app.session.map().layer(layer).map(|l| l.instance_id())?;
    let own = app
        .session
        .map()
        .layer(layer)
        .and_then(|l| l.raster.as_ref())
        .and_then(|r| r.turn)
        .map_or(0.0, rustgis_engine::cmd::imagery::turn_degrees);
    last_move_asked(own, app.reads.live_scan_moves(instance).map(|a| &a.params))
}

/// The box and angle the moves asked, in order, leave a scan at, given the angle `own` it has now. A move with no `turn` keeps the
/// angle the one before it leaves; one the command would refuse is passed over, not taken for the end of the queue.
fn last_move_asked<'a>(own: f64, moves: impl IntoIterator<Item = &'a Value>) -> Option<([f64; 4], f64)> {
    let none = |d: f64| Some(d).filter(|d| *d != 0.0);
    moves.into_iter().fold(None, |before: Option<([f64; 4], f64)>, params| {
        let Ok(asked) = ScanMove::parse(params) else { return before };
        let was = none(before.map_or(own, |(_, turn)| turn));
        Some((asked.bbox, asked.turn_after(was).unwrap_or(0.0)))
    })
}

/// Why a command asked for can't run now: what was open when it was asked isn't any more.
#[derive(Clone, Copy, PartialEq)]
enum Gone {
    Project,
    /// Another project was asked for while this one was read: the later one opens.
    Superseded,
    /// The project it would replace was changed, unsaved, while it was read.
    Edited,
    Map,
    ModelInput,
    Layer,
    Archive,
    Source,
    Data,
}

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            // Filled into a notice's template: in logical order (`tl_raw!`).
            Gone::Project => tl_raw!("another project was opened"),
            Gone::Superseded => tl_raw!("another project was asked for"),
            Gone::Edited => tl_raw!("the open project changed after the open was asked for; open it again to save those changes first"),
            Gone::Map => tl_raw!("the map it was asked for isn't open"),
            Gone::ModelInput => tl_raw!("a model input changed; check the layer and run again"),
            Gone::Layer => tl_raw!("its layer was removed"),
            Gone::Archive => tl_raw!("its tile archive changed or was removed"),
            Gone::Source => tl_raw!("its data source changed"),
            Gone::Data => tl_raw!("its data or pending edits changed; confirm Reload Data again"),
        })
    }
}

/// `asked`'s parameters for the command now (Load All's layer by its id in the open map), or why
/// it can't run.
fn placed(app: &RustGisApp, asked: &Asked) -> Result<Value, Gone> {
    if app.session.opened != asked.opened {
        return Err(Gone::Project);
    }
    // Changed since in any way, saved or not: what was read may be older than what was saved.
    if asked.replaces.is_some_and(|then| then != revision(app)) {
        return Err(Gone::Edited);
    }
    // Imports make maps, opens replace them, field-package rows and Feature Cache's fills are
    // project-wide, and sign-in and a plugin's environment own no map.
    if !matches!(
        asked.command,
        "project.importArcgisPro"
            | "project.importQgis"
            | "project.open"
            | "offline.keepRows"
            | "ee.signIn"
            | "cache.fill"
            | "cache.auto"
            | "plugin.prepare"
    ) && app.session.map().instance_id() != asked.map
    {
        return Err(Gone::Map);
    }
    if let Some(Completion::Designer(_, inputs)) = &asked.then
        && inputs.iter().any(|(name, id)| crate::modeldesigner::selected_layer(&app.session, name) != Some((asked.map, *id)))
    {
        return Err(Gone::ModelInput);
    }
    if let Some((i, original)) = &asked.archive
        && app.session.map().tiles.get(*i) != Some(original)
    {
        return Err(Gone::Archive);
    }
    let Some(instance) = asked.layer else { return Ok(asked.params.clone()) };
    let l = app.session.map().layers.iter().find(|l| l.instance_id() == instance).ok_or(Gone::Layer)?;
    if asked.reload.as_ref().is_some_and(|reload| !reload.is_current(&app.session)) {
        return Err(Gone::Source);
    }
    if asked.reload.as_ref().is_some_and(|reload| !reload.data_is_current(&app.session)) {
        return Err(Gone::Data);
    }
    let mut p = asked.params.clone();
    p["layer"] = json!(l.id);
    Ok(p)
}

/// Starts `asked`'s read with `p`, or runs it here when it reads nothing ahead (or its thread
/// can't start).
fn start(app: &mut RustGisApp, mut asked: Asked, p: Value) -> Result<Value, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if asked.command == "project.importQgis" && asked.ahead.is_none() {
        return scan(app, asked, p);
    }
    let Some(ahead) = asked.ahead.take() else {
        return complete_here(app, asked, p, Err(tl!("This read was already started").to_string()));
    };
    let ahead = match ahead.refresh_table_input(&mut app.session) {
        Ok(ahead) => ahead,
        Err(why) => return complete_here(app, asked, p, Err(why)),
    };
    let name = ahead.name;
    let reload = matches!(asked.command, "layer.reloadData" | "map.reloadTiles");
    let control = Control::stoppable();
    if !ahead.reads() {
        // Read here and now: what its file holds now is what it reads.
        if reload {
            crate::diskwatch::reading(app, asked.command, &p);
        }
        let read = ahead.run(&control);
        return complete_here(app, asked, p, read);
    }
    // A reload's file is looked at on its thread, just before it reads it: a stalled drive holds
    // the read, not the window.
    let watched = if reload { crate::diskwatch::read_target(app, asked.command, &p) } else { None };
    let looked = crate::Slot::default();
    let look_out = looked.clone();
    let look_path = watched.as_ref().map(|(_, path)| path.clone());
    let (ctl, slot) = (control.clone(), crate::Slot::default());
    let out = slot.clone();
    // Retain the admitted operation if the OS cannot start its worker: the synchronous
    // fallback must use that same owner, rather than dispatching a new native User command.
    let held = crate::Slot::default();
    *held.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ahead);
    let work = held.clone();
    let diagnostics = app.session.diagnostics.capture();
    let spawn = || {
        std::thread::Builder::new().name(name.into()).spawn(move || {
            let _diagnostics = diagnostics.enter();
            if let Some(path) = look_path {
                *look_out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(crate::diskwatch::observe(&path));
            }
            let ahead = work.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            let read =
                ahead.ok_or_else(|| tl!("This read was already started").to_string()).and_then(|ahead| ahead.run_waiting_for_grids(&ctl));
            *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(read);
        })
    };
    #[cfg(test)]
    let spawn = || if app.reads.fail_spawn { Err(std::io::Error::other("worker start refused for test")) } else { spawn() };
    let spawned = spawn();
    if let Err(e) = spawned {
        let refuses_inline = if asked.command == "script.run" {
            rustgis_engine::cmd::workflows::script_needs_worker(&p)
        } else {
            reads::refuses_without_thread(asked.command)
        };
        if refuses_inline {
            // The pane's own fit is no command to retry: it says itself how to go on.
            let why = if asked.supersedable() {
                crate::i18n::fmt("The background worker could not start ({error})", &[("error", &e.to_string())])
            } else {
                crate::i18n::fmt("The background worker could not start ({error}). Retry the command.", &[("error", &e.to_string())])
            };
            if !asked.supersedable() {
                app.session.notify(why.clone(), true);
            }
            not_run_asked(app, &asked, why.clone());
            return Err(why);
        }
        log::warn!("{name} reads here: its thread didn't start: {e}");
        if reload {
            crate::diskwatch::reading(app, asked.command, &p);
        }
        let read = held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or_else(|| tl!("This read was already started").to_string())
            .and_then(|ahead| ahead.run(&control));
        return complete_here(app, asked, p, read);
    }
    let seen = watched.map(|(target, _)| (target, looked));
    app.reads.job = Some(ReadJob {
        asked,
        gone: None,
        name,
        control,
        cancel_waiting: true,
        slot,
        seen,
        #[cfg(not(target_arch = "wasm32"))]
        scan: None,
    });
    Ok(json!({"started": name}))
}

/// The first part of a QGIS project's import (#3120): its file read and parsed on a thread of its
/// own, with Cancel, for the web addresses its layers name. When it is done, [`land`] opens their
/// logins here and starts the import itself, which takes the project as parsed ([`scanned`]).
#[cfg(not(target_arch = "wasm32"))]
fn scan(app: &mut RustGisApp, mut asked: Asked, p: Value) -> Result<Value, String> {
    let name = called(asked.command, "");
    let control = Control::stoppable();
    let (ctl, slot) = (control.clone(), crate::Slot::default());
    let out = slot.clone();
    // The file the command will read (#3390): a relative path is beside the saved project, else
    // in the working folder, made full so a save during the scan doesn't move it. The read keeps
    // it, so the scan is used by the read it was made for.
    let resolved = match app.session.command_paths(asked.command, &p) {
        std::borrow::Cow::Owned(resolved) => Some(resolved),
        std::borrow::Cow::Borrowed(_) => None,
    };
    let mut params = resolved.unwrap_or(p);
    for key in ["path", "dir"] {
        if let Some(text) = params.get(key).and_then(Value::as_str) {
            let full = rustgis_engine::cmd::given_paths::from_working_folder(text);
            if full != text {
                params[key] = Value::String(full);
            }
        }
    }
    asked.params = params.clone();
    let capture_inputs = app.session.capture_project_inputs();
    let diagnostics = app.session.diagnostics.capture();
    let spawn = || {
        std::thread::Builder::new().name(name.into()).spawn(move || {
            let _diagnostics = diagnostics.enter();
            let scanned = reads::scan_import(&params, &ctl, capture_inputs);
            *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(scanned);
        })
    };
    #[cfg(test)]
    let spawn = || if app.reads.fail_spawn { Err(std::io::Error::other("worker start refused for test")) } else { spawn() };
    if let Err(e) = spawn() {
        let why = crate::i18n::fmt("The background worker could not start ({error}). Retry the command.", &[("error", &e.to_string())]);
        app.session.notify(why.clone(), true);
        not_run_asked(app, &asked, why.clone());
        return Err(why);
    }
    app.reads.job = Some(ReadJob {
        asked,
        gone: None,
        name: "Import QGIS Project",
        control,
        cancel_waiting: true,
        slot: crate::Slot::default(),
        seen: None,
        scan: Some(slot),
    });
    Ok(json!({"started": name}))
}

/// A QGIS project's import whose file has been read ([`scan`]): admitted now, its logins opened,
/// it starts on a thread of its own, and `true`. One cancelled, left or failed meanwhile has its
/// outcome put in its slot for [`land`] to say, and `false`.
#[cfg(not(target_arch = "wasm32"))]
fn scanned(app: &mut RustGisApp) -> bool {
    let ready = app.reads.job.as_ref().and_then(|job| job.scan.as_ref()?.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take());
    let Some(found) = ready else { return false };
    let Some(mut job) = app.reads.job.take() else { return false };
    job.scan = None;
    let found = if job.gone.is_some() || job.control.is_cancelled() {
        Err(tl!("cancelled").to_string())
    } else {
        found.and_then(|found| match placed(app, &job.asked) {
            Ok(p) => Ok((p, found)),
            Err(why) => {
                job.gone = Some(why);
                Err(why.to_string())
            }
        })
    };
    let failed = match found {
        Ok((p, found)) => match reads::read_ahead_scanned(&mut app.session, &p, found) {
            Ok(ahead) => {
                job.asked.ahead = Some(ahead);
                let _ = start(app, job.asked, p);
                return true;
            }
            Err(e) => e,
        },
        Err(e) => e,
    };
    *job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Err(failed));
    app.reads.job = Some(job);
    false
}

/// Completes the admitted read, then calls its callback with the actual outcome.
/// A pre-dispatch failure is reported once even when a queued start discards its error.
fn complete_here(app: &mut RustGisApp, asked: Asked, p: Value, done: Result<reads::Read, String>) -> Result<Value, String> {
    let read = match done {
        Ok(read) => read,
        Err(error) => {
            let notice_mark = app.session.notice_mark();
            if !asked.supersedable() {
                app.command_failed(asked.command, &error, notice_mark);
            }
            // It never landed: what it was to add wasn't added. Anything else may have changed
            // meanwhile, so nothing more is said.
            let file = added(&asked);
            let outcome = crate::diagnosticlog::pre_land_outcome(asked.command);
            let on = app.session.started_on(asked.opened, asked.map, asked.layer);
            app.session.keep_failure_as(notice_mark, asked.command, &error, on, file, outcome);
            if asked.supersedable() {
                app.session.withdraw_error_notices_since(notice_mark, &error);
            }
            not_run_asked(app, &asked, error.clone());
            return Err(error);
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let read = if app.reads_off_frame && !asked.retried_overview {
        match read.retry_shape_conversion(&mut app.session) {
            Ok(ahead) => {
                let mut asked = asked;
                asked.ahead = Some(ahead);
                asked.retried_overview = true;
                return start(app, asked, p);
            }
            Err(read) => *read,
        }
    } else {
        read
    };
    if let Some(relay) = &asked.relay {
        relay.begin_archive_landing(&mut app.session);
    }
    let before = app.session.sources.changes();
    let was = app.session.opened;
    let file = added(&asked);
    let outer = app.ui.landing_read_recording.replace(asked.recording);
    app.ui.quiet_failure = asked.supersedable();
    // Only now has the read succeeded and its project and map been checked.
    let r = with_drop_group(app, asked.group, |app| app.run_read(asked.command, p, read, asked.frame_map, file, asked.layer));
    app.ui.quiet_failure = false;
    app.ui.landing_read_recording = outer;
    // What was asked for after the open (data dropped with it, data named after it on the command
    // line, a file chosen from meanwhile) goes into the project it opened.
    if asked.command == "project.open" && r.is_ok() {
        follow_open(app, was);
    }
    service_result(app, &asked, r.as_ref().map(|_| ()).map_err(Clone::clone));
    if r.is_ok() {
        crate::connectiontree::name_recent(app, before, asked.origin.as_deref());
    }
    if asked.command == "map.repairTiles"
        && let Ok(answer) = &r
        && let Some(index) = answer.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok())
        && let Some(tile) = app.session.map().tiles.get(index)
    {
        let text = crate::i18n::fmt("Repaired {name}", &[("name", &tile.name)]);
        app.session.notify(text, false);
    }
    if let Some(relay) = &asked.relay {
        finish_relay(app, relay, r.clone());
    }
    answered(app, asked.then, r)
}

/// Runs the command a read was for once it's done (or says why it wasn't), then starts the next
/// waiting: called every frame. `true` while one is under way or waiting.
pub fn land(app: &mut RustGisApp) -> bool {
    let before = app.session.undo_height();
    let more = land_reads(app);
    follow_stack(app, before);
    more
}

/// What landed since the Undo stack stood at `before` (queued reads, which were asked before every move still in the queue, and a
/// tool's or an export's result, which may not have been) is not a step made after the moves still in the queue: their asked heights
/// go up with the stack, so Undo leaves them first (`cancel_scan_moves`) and never lets one land on a state it undid. For a tool or an
/// export asked after the move that leaves the move first where the user made the tool's step later: only the order is inverted. A
/// step taken off the stack by something else (a script's Undo) leaves a height asked above it too high: it comes down with the
/// stack. Called around every landing of a frame.
pub(crate) fn follow_stack(app: &mut RustGisApp, before: u64) {
    let after = app.session.undo_height();
    let live = app.reads.job.iter_mut().map(|j| &mut j.asked).chain(app.reads.waiting.iter_mut());
    for asked in live {
        asked.history = if after > before { after } else { asked.history.min(after) };
    }
}

fn land_reads(app: &mut RustGisApp) -> bool {
    // History an ended edit set aside comes back now, not at the next command: Undo must see it.
    app.session.reclaim_rooms();
    app.reads.cancel_stale_auto_cache(app.session.auto_cache_offs);
    // Each one's caller hears why; the notices say it once a kind, with a count.
    let mut cancelled: Vec<(String, usize)> = Vec::new();
    for asked in std::mem::take(&mut app.reads.cancelled) {
        let what = called(asked.command, &asked.what).to_string();
        let why = crate::i18n::fmt("{what} was cancelled before starting", &[("what", &what)]);
        // The pane's own fit is taken over by a newer one at every edit of the points: nothing to say of it.
        if asked.supersedable() {
            not_run_asked(app, &asked, why);
            continue;
        }
        match cancelled.iter_mut().find(|(w, _)| *w == what) {
            Some((_, n)) => *n += 1,
            None => cancelled.push((what, 1)),
        }
        not_run_asked(app, &asked, why);
    }
    for (what, n) in cancelled {
        let why = if n == 1 {
            crate::i18n::fmt("{what} was cancelled before starting", &[("what", &what)])
        } else {
            crate::i18n::fmt("{what} was cancelled before starting ({n} requests)", &[("what", &what), ("n", &n.to_string())])
        };
        app.session.notify(why, false);
    }
    if !busy(app) {
        left_after_open(app);
        return false;
    }
    // Those left, for the notices below; each one's `then` is told as it is left, so callers
    // hear in the order asked, before a later one starts.
    let mut left: Vec<(String, Gone)> = Vec::new();
    // What it was for is gone: it is cancelled, and said with the rest below once it stops.
    let gone = app.reads.job.as_ref().filter(|j| j.gone.is_none()).and_then(|j| placed(app, &j.asked).err());
    if let (Some(why), Some(job)) = (gone, app.reads.job.as_mut()) {
        job.leave(why);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if scanned(app) {
        return true;
    }
    if let Some(job) = &app.reads.job {
        let done = job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        let Some(done) = done else { return true };
        let Some(job) = app.reads.job.take() else { return false };
        // Text still being typed in the Format pane is a change to the project an open would
        // replace: kept as Enter would keep it, so the check below sees it (#4062).
        if job.asked.command == "project.open" && job.gone.is_none() {
            crate::graphicformat::commit_drafts(app);
        }
        let waiting_left = job.cancel_waiting && job.control.is_cancelled();
        // An export that finished stays (its file, or the item it published), whatever was
        // cancelled or changed since: the engine says what became of its delivery.
        let wrote = done.as_ref().is_ok_and(reads::Read::exported);
        match (job.gone, placed(app, &job.asked)) {
            _ if wrote => {
                let p = job.asked.params.clone();
                let _ = complete_here(app, job.asked, p, done);
                if waiting_left {
                    leave_waiting(app);
                }
            }
            (Some(why), _) | (None, Err(why)) => {
                leave(app, &mut left, &job.asked, why);
                if waiting_left {
                    leave_waiting(app);
                }
            }
            (None, Ok(p)) => {
                if job.control.is_cancelled() {
                    // Cancelled even after reading: add nothing. Only queue-wide cancellation also drops waiting reads.
                    let said = if job.asked.what.is_empty() {
                        crate::i18n::fmt("{tool} was cancelled", &[("tool", tl_raw!(job.name))])
                    } else {
                        crate::i18n::fmt("{tool} of {what} was cancelled", &[("tool", tl_raw!(job.name)), ("what", &job.asked.what)])
                    };
                    if !job.asked.supersedable() {
                        app.session.notify(said.clone(), false);
                    }
                    not_run_asked(app, &job.asked, said);
                    if waiting_left {
                        leave_waiting(app);
                    }
                } else {
                    // What its file held as its read started is what this reload acknowledges.
                    if let Some((target, looked)) = job.seen {
                        let seen = looked.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                        if let Some(seen) = seen {
                            crate::diskwatch::read_started(app, target, seen);
                        }
                    }
                    // The engine consumes the original owner before the callback sees its result.
                    let rev = app.session.revision;
                    let _ = complete_here(app, job.asked, p, done);
                    // A command that changed the project moved `session.revision`, which the map
                    // view redraws off the UI thread with the last frame standing in (#4863);
                    // `invalidate()` would drop that frame and draw the whole map here.
                    if app.session.revision == rev {
                        app.map.invalidate();
                    }
                }
            }
        }
    }
    // The next waiting, until one reads on its thread.
    while app.reads.job.is_none() {
        let Some(asked) = app.reads.waiting.pop_front() else { break };
        match placed(app, &asked) {
            // A failure is said by the command.
            Ok(p) => {
                let rev = app.session.revision;
                let _ = start(app, asked, p);
                // A read now under way has changed nothing yet; it redraws when it lands.
                if app.session.revision == rev && app.reads.job.is_none() {
                    app.map.invalidate();
                }
            }
            Err(why) => leave(app, &mut left, &asked, why),
        }
    }
    // Those left, one notice for each reason, with a count, naming the first.
    for why in
        [Gone::Project, Gone::Superseded, Gone::Edited, Gone::Map, Gone::ModelInput, Gone::Layer, Gone::Archive, Gone::Source, Gone::Data]
    {
        let of: Vec<&String> = left.iter().filter(|(_, w)| *w == why).map(|(what, _)| what).collect();
        let reason = why.to_string();
        match of.as_slice() {
            [] => {}
            [what] => app.session.notify(crate::i18n::fmt("{what} was left: {why}", &[("what", what), ("why", &reason)]), false),
            [first, ..] => app.session.notify(
                crate::i18n::fmt(
                    "{n} reads were left, the first {what}: {why}",
                    &[("n", &of.len().to_string()), ("what", first), ("why", &reason)],
                ),
                false,
            ),
        }
    }
    left_after_open(app);
    busy(app)
}

/// Cancels the read under way, and what waits, and waits up to `wait` for its thread to stop.
/// Each one that never ran is told so, the one under way first and then those waiting in the
/// order asked: its `then`, and a relay's agent, whose batch is ended unrun rather than resumed.
pub fn stop(app: &mut RustGisApp, wait: std::time::Duration) {
    let why = tl!("RustGIS is closing").to_string();
    let job = app.reads.job.take();
    let waiting: Vec<Asked> = app.reads.cancelled.drain(..).chain(app.reads.waiting.drain(..)).collect();
    if let Some(job) = job {
        job.control.cancel();
        let end = std::time::Instant::now() + wait;
        // A QGIS import's first part ends in a slot of its own.
        #[cfg(not(target_arch = "wasm32"))]
        let ended = || job.scan.as_ref().is_some_and(|scan| scan.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some());
        #[cfg(target_arch = "wasm32")]
        let ended = || false;
        while job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_none() && !ended() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let done = job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        match done {
            // An export that wrote its file: its agent hears so.
            Some(Ok(read)) if read.exported() => {
                // Begun before it lands, so the losses it says are in the agent's answer.
                if let Some(relay) = &job.asked.relay {
                    relay.begin_archive_landing(&mut app.session);
                }
                let said = match reads::read_land(&mut app.session, read) {
                    Ok(answer) => crate::i18n::fmt("{why}: {answer}", &[("why", &why), ("answer", &answer.to_string())]),
                    Err(refused) => crate::i18n::fmt("{why}: {refused}", &[("why", &why), ("refused", &refused)]),
                };
                abandon_begun(app, &job.asked, said);
            }
            // Still putting its file in place, or publishing, which nothing here will hear of.
            None if rustgis_engine::cmd::exports::runs_in_background(job.asked.command).is_some() => {
                // Its file or folder; a layer published names the layer, whose own source it writes.
                let given = |key| job.asked.params.get(key).and_then(Value::as_str);
                let what = given("path").or_else(|| given("folder")).unwrap_or(&job.asked.what);
                let said = crate::i18n::fmt(
                    "{why}: {tool} may still finish: {what}",
                    &[("why", &why), ("tool", tl_raw!(job.name)), ("what", what)],
                );
                abandon_asked(app, &job.asked, said);
            }
            _ => abandon_asked(app, &job.asked, why.clone()),
        }
    }
    for asked in &waiting {
        abandon_asked(app, asked, why.clone());
    }
}

/// `asked` will never run: its `then` is told, and a relay's agent is answered with `why` for the
/// command and everything after it in its message, none of which runs.
fn abandon_asked(app: &mut RustGisApp, asked: &Asked, why: String) {
    if let Some(relay) = &asked.relay {
        relay.begin_archive_landing(&mut app.session);
    }
    abandon_begun(app, asked, why);
}

/// [`abandon_asked`], its relay's landing already begun.
fn abandon_begun(app: &mut RustGisApp, asked: &Asked, why: String) {
    not_run(app, asked.then.clone(), why.clone());
    if let Some(relay) = &asked.relay {
        relay.abandon_archive_read(&mut app.session, why);
    }
}

#[cfg(test)]
impl Reads {
    /// Presses Cancel on the run under way.
    pub fn cancel_for_tests(&self) {
        if let Some(job) = &self.job {
            job.control.cancel();
        }
    }

    /// Whether the run under way has finished reading on its thread (its answer waits to land).
    pub fn read_finished_for_tests(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some())
    }
}

/// The read or table edit under way, by its name, while one runs or waits: an export started now
/// would read the data before it lands.
pub(crate) fn under_way(app: &RustGisApp) -> Option<&'static str> {
    match &app.reads.job {
        Some(job) => Some(job.name),
        None => (!app.reads.waiting.is_empty()).then(|| crate::tl_raw!("A read")),
    }
}

/// An Earth Engine request records on landing, so it must not cross into a new recording.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn earth_engine_pending(app: &RustGisApp) -> bool {
    let records_on_landing = |asked: &Asked| matches!(asked.command, "ee.add" | "ee.composite" | "ee.renew");
    app.reads.job.as_ref().is_some_and(|job| records_on_landing(&job.asked)) || app.reads.waiting.iter().any(records_on_landing)
}

/// Name of a queued or running background read/edit whose completion will append a step to the
/// active task recording, if any.
#[cfg(not(target_arch = "wasm32"))]
pub fn recorded_running_name(app: &RustGisApp) -> Option<&'static str> {
    // One asked for before the recording started leaves no step in it, so isn't waited for.
    let records = |asked: &Asked| {
        asked.recording.is_some() && asked.recording == app.current_recording_gen() && app.records_command(asked.command, &asked.params)
    };
    if let Some(job) = &app.reads.job
        && job.gone.is_none()
        && !job.control.is_cancelled()
        && records(&job.asked)
    {
        return Some(job.name);
    }
    // Always inspect queued edits until they are actually discarded (a gone/cancelled front job
    // may still allow later queued edits to run on landing).
    app.reads.waiting.iter().find_map(|asked| {
        records(asked).then(|| {
            asked
                .ahead
                .as_ref()
                .map(|a| a.name)
                .or_else(|| app.session.registry.get(asked.command).map(|s| s.label))
                .unwrap_or_else(|| crate::tl_raw!("A read"))
        })
    })
}

/// The open project's revision an open compares as it lands: its state, the state last saved, and
/// its changes outside Undo.
fn revision(app: &RustGisApp) -> (u64, Option<u64>, u64) {
    (app.session.state(), app.session.saved_state(), app.session.recovery_unsaved_marks())
}

/// What was asked for while an open was read, for the project it replaced (`was`), goes into the
/// project it opened: Add Data is asked for now, in it, and a file still being chosen from is for it.
fn follow_open(app: &mut RustGisApp, was: u64) {
    crate::layerchooser::follow_open(app, was);
    // The start's view first, and not an edit to undo, as the start's own isn't.
    let view = std::mem::take(&mut app.reads.start_view);
    if !view.is_empty() {
        for (command, p) in view {
            // The extent is fitted by the map view as it next draws, to its real size, as the start
            // fits its own ([`crate::mapview`]): the window may not have drawn the map yet.
            let extent = (command == "map.zoomToExtent")
                .then(|| serde_json::from_value::<[f64; 4]>(p.get("extent").cloned().unwrap_or_default()).ok())
                .flatten();
            match extent {
                Some(e) => app.ui.start_view = Some(e),
                None => {
                    let _ = app.run(&command, p);
                }
            }
        }
        app.session.clear_history();
    }
    for AfterOpen { command, params: p, then, folder, group } in std::mem::take(&mut app.reads.after_open) {
        // Asked for as it was, now in the opened project: Add Data read on its thread, as the
        // interface asks for it, the others by the route `run` gives them. A refusal says why itself.
        let _ = if command == "layer.addData" {
            let path = p["path"].as_str().unwrap_or_default().to_string();
            crate::layerchooser::unpacking_in(app, &path, folder, |app| queue(app, "layer.addData", p, group, then, None, None))
        } else {
            app.run(&command, p)
        };
    }
}

/// Data asked for while a project opens: held, and asked for in the project once it opens
/// ([`follow_open`]), as what is asked for in one project may not land in another.
pub(crate) fn hold_for_open(app: &mut RustGisApp, command: &str, p: Value) -> Result<Value, String> {
    hold_for_open_with(app, command, p, None, None)
}

fn hold_for_open_with(
    app: &mut RustGisApp,
    command: &str,
    p: Value,
    then: Option<Completion>,
    group: Option<DropGroup>,
) -> Result<Value, String> {
    // A package keeps the folder chosen for this request while it waits (#5086).
    #[cfg(not(target_arch = "wasm32"))]
    let folder = p["path"].as_str().and_then(|path| app.session.package_folder_chosen(path));
    #[cfg(target_arch = "wasm32")]
    let folder = None;
    app.reads.after_open.push(AfterOpen { command: command.to_string(), params: p, then, folder, group });
    Ok(json!({"waiting": app.reads.after_open.len(), "afterOpen": true}))
}

/// The start-up view for the start-up project being read: set once it opens ([`follow_open`]).
pub(crate) fn start_view_after_open(app: &mut RustGisApp, command: &str, p: Value) {
    app.reads.start_view.push((command.to_string(), p));
}

/// Data asked for while an open was read, held or waiting to be chosen from, once no open is under
/// way or waiting and it didn't land: dropped, and said not added.
fn left_after_open(app: &mut RustGisApp) {
    if !opening(app) {
        drop_after_open(app);
    }
}

/// Drops the data asked for during an open that won't land, held or waiting to be chosen from, and
/// says how much.
fn drop_after_open(app: &mut RustGisApp) {
    app.reads.start_view.clear();
    let dropped = std::mem::take(&mut app.reads.after_open);
    let n = dropped.len() + crate::layerchooser::open_not_landed(app);
    if n == 0 {
        return;
    }
    let text = if n == 1 {
        tl!("Data asked for while a project was opening wasn't added, as the project didn't open: add it again.").to_string()
    } else {
        crate::i18n::fmt(
            "{n} additions asked for while a project was opening weren't added, as the project didn't open: add them again.",
            &[("n", &n.to_string())],
        )
    };
    app.session.notify(text.clone(), false);
    for AfterOpen { then, .. } in dropped {
        not_run(app, then, text.clone());
    }
}

/// Whether a project is being read to open, or waits to be.
pub(crate) fn opening(app: &RustGisApp) -> bool {
    app.reads.job.as_ref().is_some_and(|job| job.asked.command == "project.open" && job.gone.is_none())
        || app.reads.waiting.iter().any(|asked| asked.command == "project.open")
}

/// Whether the status bar shows a read.
pub fn showing(app: &RustGisApp) -> bool {
    app.reads.job.is_some()
}

/// The read under way in the status bar: its name, progress, how many wait, and Cancel.
pub fn status(app: &RustGisApp, ui: &mut Ui, t: &Tokens) {
    let Some(job) = &app.reads.job else { return };
    let size = crate::chrome::StripSize::of(app);
    let cancellable = !job.control.is_cancelled();
    ui.spinner();
    let mut cancel = size.cancel_first(ui, cancellable);
    // cancel_first draws only on touch. The default desktop puts surface Cancel here, before
    // words/progress can fill the strip, and skips its usual trailing button below.
    let surface = rustgis_engine::cmd::surface::COMMANDS.contains(&job.asked.command);
    if surface && app.chrome.is_none() {
        cancel |= ui.add_enabled(cancellable, egui::Button::new(tl!("Cancel")).small()).clicked();
    }

    // Two labels, not one sentence put together from translated pieces.
    ui.label(egui::RichText::new(tl!("Running…")).size(size.text).color(t.text_dim));
    ui.label(egui::RichText::new(tl!(job.name)).size(size.text).strong());
    // How far its current step has come, when its reader counts.
    if let Some((done, total)) = job.control.progress() {
        size.progress(ui, done as f32 / total.max(1) as f32);
    }
    let n = app.reads.waiting.len();
    if n > 0 {
        ui.label(egui::RichText::new(crate::i18n::fmt("{n} waiting", &[("n", &n.to_string())])).size(size.text).color(t.text_dim));
    }
    if !surface {
        cancel |= size.cancel_last(ui, cancellable);
    }
    if cancel {
        job.control.cancel();
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod drop_undo_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // Service-account sign-ins share one process-wide generation.
    static SERVICE_SIGN_IN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn surface_edits_land_through_app_frames_and_status_cancel_keeps_nothing() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, cogwrite};
        for (browser, cancel, replaced) in
            [(false, false, false), (false, true, false), (true, false, false), (true, true, false), (true, false, true)]
        {
            let file = tempfile::Builder::new().suffix(".tif").tempfile().unwrap();
            let full = Raster::new(
                "DEM",
                2,
                1,
                vec![vec![7144.75, -9999.]],
                GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 0.01, pixel_height: -0.01 },
                Crs::LonLat,
                Some(-9999.),
                ColorHint::Gray,
                "Float32",
            )
            .unwrap();
            std::fs::write(file.path(), cogwrite::write(&full, 0).unwrap()).unwrap();
            let mut held = full.clone();
            held.bands[0].data.fill(-9999.);
            held.overview = Some((2, 1));
            held.set_embedded_source_revision(rustgis_engine::data::raster::FileRevision::of(file.path()).unwrap());
            let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
            let mut raster = rustgis_engine::map::raster::RasterLayer::from_path(held.clone(), file.path().display().to_string());
            raster.in_place = true;
            let mut dem = s.map_mut().add_raster("DEM", raster);
            s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
            let mut target = s.active_layer.unwrap();
            s.run("edit.elevation", &json!({"mode":"surface","surface":"DEM"})).unwrap();
            let mut app = RustGisApp::new(s);
            app.reads_off_frame = true;
            app.ws.recording = Some(Vec::new());
            app.chrome = Some(|app, ui| {
                if crate::surfaceui::busy(app) {
                    crate::surfaceui::status(app, ui);
                } else {
                    status(app, ui, &Tokens::get(ui.ctx()));
                }
            });
            let add = |app: &mut RustGisApp, params| {
                if browser { crate::surfaceui::start(app, "edit.addPoint", params) } else { app.run("edit.addPoint", params) }
            };
            let mut copied = rustgis_engine::data::Dataset::new("copied", rustgis_engine::data::GeometryType::Point, Vec::new());
            copied.push(Some(rustgis_engine::data::Geometry::Point(rustgis_engine::geom::Coord::new(10.005, 45.995))), Vec::new());
            app.session.clipboard = Some(rustgis_engine::cmd::clipboard::Clipboard { data: copied });
            let completion = crate::Slot::default();
            if browser {
                crate::surfaceui::start_with_reply(&mut app, "edit.paste", Value::Null, completion.clone()).unwrap();
            } else {
                app.run("edit.paste", Value::Null).unwrap();
            }
            assert!(app.session.map().layer(target).unwrap().dataset.features.is_empty());
            assert!(app.reads.job.is_some() || crate::surfaceui::busy(&app));
            if replaced {
                // A new map admits its own requests before the old front is polled.
                app.run("map.new", json!({"name":"Next map"})).unwrap();
                let mut raster = rustgis_engine::map::raster::RasterLayer::from_path(held.clone(), file.path().display().to_string());
                raster.in_place = true;
                dem = app.session.map_mut().add_raster("DEM", raster);
                app.session.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
                target = app.session.active_layer.unwrap();
                app.session.run("edit.elevation", &json!({"mode":"surface","surface":"DEM"})).unwrap();
                add(&mut app, json!({"layer":"Survey","x":10.005,"y":45.995})).unwrap();
            }
            if !cancel {
                add(&mut app, json!({"layer":"Survey","x":10.015,"y":45.995})).unwrap();
                app.run("layer.rename", json!({"layer":target,"name":"Renamed survey"})).unwrap();
                app.run("layer.rename", json!({"layer":dem,"name":"Renamed DEM"})).unwrap();
            }
            let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(egui::vec2(800., 100.)).build_ui_state(
                |ui, (app, land): &mut (RustGisApp, bool)| {
                    if *land {
                        app.logic(ui.ctx());
                        app.ui(ui);
                    } else if crate::surfaceui::busy(app) {
                        crate::surfaceui::status(app, ui);
                    } else {
                        status(app, ui, &Tokens::get(ui.ctx()));
                    }
                },
                (app, false),
            );
            if cancel {
                h.get_by_label("Cancel").click();
                h.run_steps(1);
            }
            h.state_mut().1 = true;
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while busy(&h.state().0) || crate::surfaceui::busy(&h.state().0) {
                assert!(std::time::Instant::now() < deadline, "surface edit never landed");
                h.run_steps(1);
                std::thread::yield_now();
            }
            if browser {
                let result = completion.lock().unwrap().take().expect("a completed browser read reports its actual result");
                assert_eq!(matches!(result, Landed::Ran(Ok(_))), !cancel && !replaced);
            }
            let app = &h.state().0;
            let l = app.session.map().layer(target).unwrap();
            let recorded: Vec<_> = app
                .ws
                .recording
                .as_ref()
                .unwrap()
                .iter()
                .filter(|step| matches!(step.command.as_str(), "edit.addPoint" | "edit.paste"))
                .collect();
            // The paste of the session's clipboard isn't recorded, as a task couldn't paste it again;
            // a replaced map adds a point in its place.
            let expected = if cancel {
                0
            } else if replaced {
                2
            } else {
                1
            };
            assert_eq!(recorded.len(), expected, "only completed surface edits are recorded");
            assert!(recorded.iter().all(|step| step.command == "edit.addPoint"));
            assert!(recorded.iter().all(|step| step.params["layer"] == "Renamed survey"));
            if cancel {
                assert!(l.dataset.features.is_empty());
                assert!(l.dataset.field_index("z").is_none());
            } else {
                assert_eq!(l.dataset.features.len(), 2, "{:?}", app.session.notices);
                let z = l.dataset.field_index("z").unwrap();
                assert_eq!(l.dataset.value(0, z).as_f64(), Some(7144.75));
                assert!(l.dataset.value(1, z).is_null());
                assert!(
                    app.session.notices.iter().any(|n| n.loss() == Some(rustgis_engine::data::loss::LossCode::DroppedCalculationResult))
                );
            }
            if browser && !cancel && !replaced {
                let app = &mut h.state_mut().0;
                app.session.active_layer = Some(dem);
                let params = json!({"x":10.005,"y":45.995});
                let read = rustgis_engine::cmd::reads::read_ahead(&mut app.session, "edit.addPoint", &params)
                    .unwrap()
                    .run(&rustgis_engine::analysis::control::Control::new())
                    .unwrap();
                app.session.active_layer = Some(target);
                app.run_read("edit.addPoint", params, read, None, None, None).unwrap();
                let step = app.ws.recording.as_ref().unwrap().last().unwrap();
                assert_eq!(step.params["newLayer"], true);
                assert!(step.params.get("layer").is_none());
                let params = step.params.clone();
                let old = app.session.active_layer;
                app.session.active_layer = Some(target);
                let read = rustgis_engine::cmd::reads::read_ahead(&mut app.session, "edit.addPoint", &params)
                    .unwrap()
                    .run(&rustgis_engine::analysis::control::Control::new())
                    .unwrap();
                app.run_read("edit.addPoint", params, read, None, None, None).unwrap();
                assert_ne!(app.session.active_layer, old);
                assert_eq!(app.session.map().layer(target).unwrap().dataset.features.len(), 2);
            }
        }
    }

    /// Lands every read under way and waiting, failing past `secs`.
    pub(super) fn landed(app: &mut RustGisApp, secs: u64) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while land(app) {
            assert!(std::time::Instant::now() < end, "the reads never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for background read completion
        }
    }

    /// A Parquet file's contents added in the app are decoded, opened and read on the read thread,
    /// not on the frame: a standalone table and a GeoParquet land as the command adds them (#3539).
    #[test]
    fn parquet_contents_are_read_off_the_frame() {
        use base64::Engine;
        use rustgis_engine::data::{Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value as V};
        let encoded = |geometry: GeometryType| {
            let mut ds = Dataset::new("t", geometry, vec![Field::new("n", FieldType::Integer)]);
            for i in 0..3u32 {
                let at = (geometry == GeometryType::Point).then(|| Geometry::Point(rustgis_engine::geom::Coord::new(f64::from(i), 1.0)));
                ds.features.push_row(Feature::new(u64::from(i) + 1, at, vec![V::Int(i64::from(i))]));
            }
            base64::engine::general_purpose::STANDARD.encode(rustgis_engine::data::source::parquet::write(&ds).unwrap())
        };
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        app.run("layer.addDataBytes", json!({"fileName": "table.parquet", "data": encoded(GeometryType::None), "fields": ["n"]})).unwrap();
        app.run("layer.addDataBytes", json!({"fileName": "points.parquet", "data": encoded(GeometryType::Point)})).unwrap();
        assert!(app.reads.job.is_some(), "read on a thread of its own");
        assert!(app.session.map().layer_by_name("points").is_none() && app.session.project.tables.is_empty());
        landed(&mut app, 60);
        assert_eq!(app.session.project.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["table"]);
        let points = app.session.map().layer_by_name("points").expect("the GeoParquet is added");
        assert_eq!(points.dataset.features.len(), 3);
        // A scan asked of one is refused at once, with nothing read.
        let p = json!({"fileName": "scan.parquet", "data": encoded(GeometryType::None), "as": "scan"});
        let e = app.run("layer.addDataBytes", p).unwrap_err();
        assert!(e.contains("\"as\": \"scan\"") && app.reads.job.is_none(), "{e}");
        // A read whose thread can't start isn't decoded on the frame instead: it is refused, to retry.
        app.reads.fail_spawn = true;
        let e = app.run("layer.addDataBytes", json!({"fileName": "again.parquet", "data": encoded(GeometryType::None)})).unwrap_err();
        assert!(e.contains("worker could not start") && app.reads.job.is_none(), "{e}");
        assert_eq!(app.session.project.tables.len(), 1, "nothing added");
        app.reads.fail_spawn = false;
        // Other files' contents are added where the command runs, as before.
        app.run("layer.addDataBytes", json!({"fileName": "a.csv", "data": "bgoxCg=="})).unwrap();
        assert!(app.reads.job.is_none());
    }

    /// #6267: the Georeference pane's own fit, left with the reads waiting after a Cancel, makes no notice: it is asked again of
    /// the points the pane holds. What else waited is still said.
    #[test]
    fn the_panes_own_fit_left_with_the_waiting_reads_makes_no_notice() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let points = json!([[0, 0, 10.0, 50.0], [40, 0, 10.4, 50.0], [0, 20, 10.0, 49.8], [40, 20, 10.4, 49.8]]);
        let fit = json!({"points": points, "transform": "affine"});
        // The first runs on a thread of its own and the second waits behind it.
        run_georef_fit(&mut app, fit.clone(), 1).unwrap();
        run_georef_fit(&mut app, fit, 2).unwrap();
        assert_eq!(app.reads.georef_fits_live(), 2);
        leave_waiting(&mut app);
        assert_eq!(app.reads.waiting.len(), 0, "the waiting fit is left");
        assert!(app.session.notices.iter().all(|n| !n.text.contains("waiting after")), "{:?}", app.session.notices);
    }

    /// Adding a database on a server in the app connects and probes its tables on the read thread,
    /// not on the frame, and a DuckDB file's tables are converted there (#4605).
    #[test]
    fn a_database_is_added_off_the_frame() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        // Nothing listens on port 1: the read fails, after the command has returned.
        for scheme in ["postgresql", "mysql", "mssql"] {
            let database = format!("{scheme}://u:pw@127.0.0.1:1/gis_{scheme}");
            app.run("layer.addDatabase", json!({"database": database})).unwrap();
            assert!(app.reads.job.is_some(), "{scheme}: read on a thread of its own");
            landed(&mut app, 60);
            assert!(app.session.map().layers.is_empty());
            let named = format!("gis_{scheme}: ");
            assert!(app.session.notices.iter().any(|n| n.error && n.text.contains(&named)), "said: {:?}", app.session.notices.last());
        }
        // One asked for from a saved connection keeps its name for Recent, read at once or waiting.
        for name in ["City", "County"] {
            let p = json!({"database": "mysql://u:pw@127.0.0.1:1/gis"});
            crate::connectiontree::run_named(&mut app, "layer.addDatabase", p, Some(name)).unwrap();
        }
        assert_eq!(app.reads.job.as_ref().and_then(|job| job.asked.origin.as_deref()), Some("City"));
        assert_eq!(app.reads.waiting.iter().map(|asked| asked.origin.as_deref()).collect::<Vec<_>>(), [Some("County")]);
        landed(&mut app, 60);
        landed(&mut app, 60);
        assert!(app.reads.job.is_none() && app.reads.waiting.is_empty());
        // A DuckDB file that isn't there: converted on the read thread, so it fails after the
        // command has returned, as the PostGIS read above does.
        let missing = std::env::temp_dir().join(format!("rustgis-missing-{}.duckdb", std::process::id()));
        app.run("layer.addDatabase", json!({"database": missing})).unwrap();
        assert!(app.reads.job.is_some(), "converted on a thread of its own");
        landed(&mut app, 60);
        assert!(app.session.map().layers.is_empty());
        let named = missing.display().to_string();
        assert!(app.session.notices.iter().any(|n| n.error && n.text.contains(&named)), "said: {:?}", app.session.notices.last());
        // A read whose thread can't start isn't made on the frame instead: refused, to retry,
        // without connecting (nothing listens there, so connecting would say so).
        // The password in its address isn't remembered either.
        app.reads.fail_spawn = true;
        let address = "postgresql://u:refused-secret@127.0.0.1:1/refused";
        let e = app.run("layer.addDatabase", json!({"database": address})).unwrap_err();
        assert!(e.contains("worker could not start") && app.reads.job.is_none(), "{e}");
        assert!(app.session.map().layers.is_empty());
        use rustgis_engine::data::source::duckdb::{Database, has_explicit_password};
        let Database::Postgres(public) = Database::parse_secret(address).0 else { panic!("a PostgreSQL address") };
        assert!(!has_explicit_password(&public));
    }

    #[test]
    fn a_read_without_a_name_is_called_by_its_own_command() {
        assert_eq!(called("model.run", "Flood"), "Flood");
        assert_eq!(called("model.run", ""), "Run Model");
        assert_eq!(called("service.layers", ""), "List Service Layers");
        for command in ["edit.previewShapeConversion", "raster.imageGrid", "source.syncState", "map.reloadTiles", "map.repairTiles"] {
            assert_ne!(called(command, ""), "Run Model", "{command}");
        }
        assert_eq!(called("layer.loadAll", ""), "A background read");
    }

    #[test]
    fn annotation_grid_cancel_preserves_unrelated_waiting_reads() {
        annotation_grid_cancel_case(false);
    }
    #[test]
    fn annotation_classes_create_field_on_worker_and_refuse_stale_rows() {
        use rustgis_engine::{
            Project, Session,
            data::{Dataset, GeometryType},
        };
        let mut session = Session::new(Project::default());
        let mut data = Dataset::new("Objects", GeometryType::Polygon, vec![]);
        data.push(None, vec![]);
        session.active_layer = Some(session.map_mut().add_dataset(data));
        let mut app = RustGisApp::new(session);
        app.reads_off_frame = true;
        let layer = app.session.active_layer.unwrap();
        app.run("edit.enable", json!({"on":true})).unwrap();
        app.run("edit.addCircle", json!({"circle":{"center":[0,0],"radius":100,"tolerance":1}})).unwrap();
        let circle = app.session.circle_spec(layer, 1).unwrap();
        let depth = app.session.undo_depth();
        app.run("ui.annotationCreateClassField", json!({})).unwrap();
        app.reads.job.as_ref().unwrap().control.cancel();
        landed(&mut app, 30);
        assert_eq!(app.session.undo_depth(), depth);
        assert!(app.session.map().layer(layer).unwrap().dataset.field_index("class").is_none());
        app.run("ui.annotationCreateClassField", json!({})).unwrap();
        assert!(app.reads.adding_class_field(&app.session, layer));
        assert!(app.session.map().layer(layer).unwrap().dataset.field_index("class").is_none());
        assert!(app.run("ui.annotationCreateClassField", json!({})).is_err());
        assert!(app.run("ui.annotationClass", json!({"value":"car"})).is_err());
        app.run("tool.set", json!({"tool":"circle"})).unwrap();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
        assert!(!crate::circleedit::drag_start(&mut app, rect, rect.center(), true));
        assert_eq!(crate::circleedit::error(&app), Some("Wait for the class field before drawing."));
        let before = app.session.undo_depth();
        landed(&mut app, 30);
        assert_eq!(app.session.undo_depth(), before + 1);
        assert!(crate::circleedit::error(&app).is_none(), "a landed field clears its idle waiting reason");
        assert_eq!(app.session.circle_spec(layer, 1), Some(circle));
        app.run("ui.annotationClass", json!({"value":"car"})).unwrap();
        assert_eq!(crate::annotation_classes::drawing_attributes(&app).unwrap(), json!({"class":"car"}));
        app.run("edit.undo", json!({})).unwrap(); // The automatic class colour is its own step.
        assert!(app.session.map().layer(layer).unwrap().dataset.field_index("class").is_some());
        app.run("edit.undo", json!({})).unwrap(); // Then the background field creation.
        assert!(app.session.map().layer(layer).unwrap().dataset.field_index("class").is_none());
        assert!(crate::annotation_classes::drawing_attributes(&app).is_err());
        app.run("edit.redo", json!({})).unwrap();
        assert_eq!(crate::annotation_classes::drawing_attributes(&app).unwrap(), json!({"class":"car"}));
        app.run("edit.redo", json!({})).unwrap(); // Restore the class colour as well.
        let p = json!({"layer":layer,"name":"other","type":"text"});
        let ahead = reads::read_ahead(&mut app.session, "edit.addField", &p).unwrap();
        let done = ahead.run(&Control::new()).unwrap();
        app.session.map_mut().layer_mut(layer).unwrap().dataset.push(None, vec![rustgis_engine::data::Value::Null]);
        let before = serde_json::to_value(&app.session.project).unwrap();
        assert!(reads::read_land(&mut app.session, done).unwrap_err().contains("changed"));
        assert_eq!(serde_json::to_value(&app.session.project).unwrap(), before);
        // A request without an explicit layer stays bound when the user selects another layer.
        app.run("edit.addField", json!({"name":"notes","type":"text"})).unwrap();
        let other = app.session.map_mut().add_dataset(Dataset::new("Other", GeometryType::Polygon, vec![]));
        app.run("layer.select", json!({"layer":other})).unwrap();
        landed(&mut app, 30);
        assert!(app.session.map().layer(layer).unwrap().dataset.field_index("notes").is_some());
        assert!(app.session.map().layer(other).unwrap().dataset.fields.is_empty());
    }

    #[test]
    fn annotation_grid_cancel_preserves_an_earlier_queue_wide_cancel() {
        annotation_grid_cancel_case(true);
    }

    fn annotation_grid_cancel_case(queue_wide: bool) {
        use rustgis_engine::{
            Project, Session,
            data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff},
        };
        let raster = Raster::new(
            "image",
            1,
            1,
            vec![vec![1.]],
            GeoTransform { origin_x: 0., origin_y: 1., pixel_width: 1., pixel_height: -1. },
            Crs::from_epsg(3857).unwrap(),
            None,
            ColorHint::Gray,
            "UInt8",
        )
        .unwrap();
        let bytes = geotiff::write(&raster, 0).unwrap();
        let mut s = Session::new(Project::default());
        let id = s.map_mut().add_raster("Image", rustgis_engine::map::RasterLayer::from_bytes(raster, "image.tif", bytes));
        let mut app = RustGisApp::new(s);
        app.reads_off_frame = true;
        app.run("ui.annotationImage", json!({"image":id})).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("queued.csv");
        std::fs::write(&file, "name,lon,lat\nQueued,1,2\n").unwrap();
        run(&mut app, "layer.addData", json!({"path":file,"name":"Queued after grid"})).unwrap();
        if queue_wide {
            app.reads.cancel_for_tests();
        }
        app.run("ui.annotationCancel", Value::Null).unwrap();
        app.run("ui.annotationCancel", Value::Null).unwrap();
        let job = app.reads.job.as_ref().unwrap();
        assert!(job.control.is_cancelled());
        assert_eq!(job.cancel_waiting, queue_wide);
        assert_eq!(app.reads.waiting.len(), 1);
        landed(&mut app, 60);
        assert_eq!(app.session.map().layer_by_name("Queued after grid").is_some(), !queue_wide);
        assert!(crate::annotation::drawing_frame(&app).is_err());
    }

    #[test]
    fn annotation_grid_scoped_cancel_delivers_waiting_callbacks_once_and_keeps_other_reads() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.csv");
        std::fs::write(&path, "name,lon,lat\nA,1,2\n").unwrap();
        app.reads_off_frame = true;
        fn cancelled(app: &mut RustGisApp, result: Landed) {
            let Landed::NotRun(why) = result else { panic!("cancelled waiting read must not run") };
            assert!(why.contains("cancelled before starting"));
            app.session.notify("Waiting callback delivered", false);
        }
        run(&mut app, "layer.addData", json!({"path":path,"name":"First"})).unwrap();
        run_then(&mut app, "layer.addData", json!({"path":path,"name":"Cancel me"}), Some(cancelled)).unwrap();
        run(&mut app, "layer.addData", json!({"path":path,"name":"Keep me"})).unwrap();
        app.reads.cancel_where(|a| a.params["name"] == "Cancel me");
        app.reads.cancel_where(|a| a.params["name"] == "Cancel me");
        assert_eq!(app.reads.waiting.len(), 1);
        landed(&mut app, 60);
        assert!(app.session.map().layer_by_name("First").is_some());
        assert!(app.session.map().layer_by_name("Keep me").is_some());
        assert!(app.session.map().layer_by_name("Cancel me").is_none());
        assert_eq!(app.session.notices.iter().filter(|n| n.text == "Waiting callback delivered").count(), 1);
        assert!(app.reads.cancelled.is_empty());
        assert!(!land(&mut app));
    }

    #[test]
    fn annotation_grid_worker_failure_never_reads_headers_on_the_frame() {
        use rustgis_engine::{
            Project, Session,
            data::raster::{ColorHint, Crs, GeoTransform, Raster},
        };
        let raster = Raster::new(
            "image",
            1,
            1,
            vec![vec![1.]],
            GeoTransform { origin_x: 0., origin_y: 1., pixel_width: 1., pixel_height: -1. },
            Crs::from_epsg(3857).unwrap(),
            None,
            ColorHint::Gray,
            "UInt8",
        )
        .unwrap();
        let mut s = Session::new(Project::default());
        let id = s.map_mut().add_raster("Image", rustgis_engine::map::RasterLayer::from_bytes(raster, "image.tif", vec![0; 32]));
        let mut app = RustGisApp::new(s);
        app.reads_off_frame = true;
        app.reads.fail_spawn = true;
        app.run("ui.annotationImage", json!({"image":id})).unwrap();
        assert!(!showing(&app));
        assert!(crate::annotation::drawing_frame(&app).unwrap_err().contains("worker could not start"));
        assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("worker could not start")));
    }

    #[test]
    fn shape_conversion_worker_failure_does_not_fit_or_apply_on_the_frame() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::{
            Project, Session,
            data::{Dataset, GeometryType},
        };
        let mut session = Session::new(Project::default());
        let id = session.map_mut().add_dataset(Dataset::new("Polygons", GeometryType::Polygon, vec![]));
        session.active_layer = Some(id);
        session.run("edit.enable", &json!({"on":true})).unwrap();
        session
            .run(
                "edit.addFeature",
                &json!({"geometry":{"type":"Polygon","coordinates":[[[0.,0.],[0.01,0.],[0.01,0.01],[0.,0.01],[0.,0.]]]}}),
            )
            .unwrap();
        let before = session.map().layer(id).unwrap().dataset.features[0].clone();
        let depth = session.undo_depth();
        let mut app = RustGisApp::new(session);
        app.reads_off_frame = true;
        app.reads.fail_spawn = true;
        app.run("ui.convertShape", json!({"kind":"circle"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(1000).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.get_by_label("Convert Now").click();
        h.run();
        assert_eq!(h.state().session.map().layer(id).unwrap().dataset.features[0], before);
        assert_eq!(h.state().session.undo_depth(), depth);
        assert!(h.state().session.circle_spec(id, 0).is_none());
        assert!(!showing(h.state()));
        assert!(h.state().session.notices.iter().any(|n| n.error && n.text.contains("worker could not start")));
        assert!(h.query_by_label("Convert Now").is_some(), "the form remains available for retry");
    }

    /// When a shape preview read finishes with OVERVIEW_PENDING after the image overview has
    /// landed, the desktop queue retries the fit on a background worker rather than on the UI
    /// thread, and delivers the fitted proposal.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn shape_conversion_retries_on_worker_when_image_overview_lands() {
        use rustgis_engine::{
            Project, Session,
            box_edit::Frame,
            circle_edit::CircleSpec,
            data::{
                Dataset, GeometryType,
                raster::{ColorHint, Crs, FileRevision, GeoTransform, Raster, geotiff},
            },
        };
        let original = Raster::new(
            "original",
            8,
            6,
            vec![vec![1.; 48]],
            GeoTransform { origin_x: 500000., origin_y: 5700000., pixel_width: 2., pixel_height: -3. },
            Crs::from_epsg(32630).unwrap(),
            None,
            ColorHint::Gray,
            "UInt8",
        )
        .unwrap();
        let path = std::env::temp_dir().join(format!("rustgis-readjob-shape-retry-{}.tif", std::process::id()));
        std::fs::write(&path, geotiff::write(&original, 0).unwrap()).unwrap();
        let frame = Frame::from_grid(&geotiff::read_image_grid(std::io::Cursor::new(std::fs::read(&path).unwrap())).unwrap()).unwrap();
        let c = CircleSpec { frame, center: [4., 3.], radius: 1., tolerance: 0.01 };
        let mut session = Session::new(Project::default());
        let id = session.map_mut().add_dataset(Dataset::new("Polygons", GeometryType::Polygon, vec![]));
        session.active_layer = Some(id);
        session.run("edit.enable", &json!({"on":true})).unwrap();
        session
            .run("edit.addFeature", &json!({"geometry": rustgis_engine::data::io::geometry_to_geojson(&c.geometry().unwrap())}))
            .unwrap();
        let mut finish = None;
        let layer = rustgis_engine::map::RasterLayer::opening_tiled(path.display().to_string(), original.clone(), false, |done| {
            finish = Some(done)
        });
        let image = session.map_mut().add_raster("Image".to_string(), layer);
        let mut app = RustGisApp::new(session);
        app.reads_off_frame = true;
        let delivered = crate::Slot::<Landed>::default();
        let p = json!({"layer": id, "row": 0, "kind": "circle", "image": image, "request": 7});
        run_with_reply(&mut app, "edit.previewShapeConversion", p, delivered.clone()).unwrap();
        // Wait for the first background read (which sees OVERVIEW_PENDING) to finish its worker.
        let started = std::time::Instant::now();
        while app.reads.job.as_ref().is_some_and(|j| j.slot.lock().unwrap().is_none()) {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "first preview worker timed out");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: wait for first worker slot before landing overview
        }
        // Land the overview before the first read lands on the UI thread.
        let mut landed_raster = original;
        landed_raster.set_embedded_source_revision(FileRevision::of(&path).unwrap());
        finish.take().unwrap()(Ok((landed_raster, false)));
        app.session.notice_landed_rasters();
        // Landing the first read must re-queue on a worker instead of fitting inline on the frame.
        assert!(land(&mut app), "landing should start the background retry worker");
        assert!(delivered.lock().unwrap().is_none(), "must not deliver synchronously on the frame");
        assert!(app.reads.job.is_some(), "retry must run on a background worker");
        let retry_started = std::time::Instant::now();
        while delivered.lock().unwrap().is_none() {
            assert!(retry_started.elapsed() < std::time::Duration::from_secs(10), "retry worker timed out");
            land(&mut app);
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: wait for background retry worker completion
        }
        std::fs::remove_file(&path).unwrap();
        let outcome = delivered.lock().unwrap().take().unwrap();
        let answer = match outcome {
            Landed::Ran(Ok(answer)) => answer,
            Landed::Ran(Err(e)) => panic!("expected fitted shape, got Err({e})"),
            Landed::NotRun(e) => panic!("expected fitted shape, got NotRun({e})"),
        };
        assert!(answer.get("shape").is_some(), "{answer}");
    }

    #[test]
    fn shape_conversion_reopening_cancels_running_and_queued_fits() {
        use rustgis_engine::{
            Project, Session,
            data::{Dataset, GeometryType},
        };
        let mut session = Session::new(Project::default());
        let id = session.map_mut().add_dataset(Dataset::new("Polygons", GeometryType::Polygon, vec![]));
        session.active_layer = Some(id);
        session.run("edit.enable", &json!({"on":true})).unwrap();
        session
            .run(
                "edit.addFeature",
                &json!({"geometry":{"type":"Polygon","coordinates":[[[0.,0.],[0.01,0.],[0.01,0.01],[0.,0.01],[0.,0.]]]}}),
            )
            .unwrap();
        let mut app = RustGisApp::new(session);
        app.reads_off_frame = true;
        app.run("ui.convertShape", json!({"kind":"circle"})).unwrap();
        run_shape_conversion(&mut app, json!({"row":0,"kind":"circle","request":1})).unwrap();
        let control = app.reads.job.as_ref().unwrap().control.clone();
        app.run("ui.convertShape", json!({"kind":"rotatedBox"})).unwrap();
        assert!(control.is_cancelled());
        assert!(!app.reads.job.as_ref().unwrap().cancel_waiting);
        run_shape_conversion(&mut app, json!({"row":0,"kind":"rotatedBox","request":2})).unwrap();
        assert_eq!(app.reads.waiting.len(), 1);
        app.run("ui.convertShape", json!({"kind":"circle"})).unwrap();
        assert!(app.reads.waiting.is_empty(), "replacing a queued fit must remove only that fit");
        run_shape_conversion(&mut app, json!({"row":0,"kind":"circle","request":3})).unwrap();
        landed(&mut app, 60);
        assert!(!showing(&app));
        assert_eq!(app.session.map().layer(id).unwrap().dataset.features.len(), 1);
    }

    #[test]
    fn shape_conversion_cancel_keeps_other_reads_and_other_preview_requests() {
        use rustgis_engine::{
            Project, Session,
            box_edit::{BoxSpec, Frame},
            data::{Dataset, GeometryType},
        };
        let mut session = Session::new(Project::default());
        let id = session.map_mut().add_dataset(Dataset::new("Polygons", GeometryType::Polygon, vec![]));
        session.active_layer = Some(id);
        session.run("edit.enable", &json!({"on":true})).unwrap();
        let shape = BoxSpec { frame: Frame::default(), center: [1000., 1000.], width: 100., height: 50., angle: 20. };
        session
            .run("edit.addFeature", &json!({"geometry":rustgis_engine::data::io::geometry_to_geojson(&shape.geometry().unwrap())}))
            .unwrap();
        let mut app = RustGisApp::new(session);
        app.reads_off_frame = true;
        fn completed(app: &mut RustGisApp, result: Landed) {
            let Landed::Ran(Ok(value)) = result else { panic!("unrelated preview was cancelled") };
            assert_eq!(value["request"], 18);
            app.session.notify("Unrelated preview completed", false);
        }
        run(&mut app, "edit.previewShapeConversion", json!({"layer":id,"row":0,"kind":"circle","request":17})).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("queued.csv");
        std::fs::write(&file, "name,lon,lat\nQueued,1,2\n").unwrap();
        run(&mut app, "layer.addData", json!({"path":file,"name":"Queued layer"})).unwrap();
        run_then(&mut app, "edit.previewShapeConversion", json!({"layer":id,"row":0,"kind":"circle","request":18}), Some(completed))
            .unwrap();
        assert_eq!(app.reads.waiting.len(), 2);
        app.reads.cancel_shape_conversion(17);
        landed(&mut app, 60);
        assert!(app.session.map().layer_by_name("Queued layer").is_some());
        assert!(app.session.notices.iter().any(|n| n.text == "Unrelated preview completed"));
        assert!(app.session.circle_spec(id, 0).is_none());
    }

    fn relay_command(id: u64, command: &str, params: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"run_command","arguments":{"command":command,"params":params}}})
    }

    fn paused_relay(
        app: &mut RustGisApp,
        batch: Value,
    ) -> (rustgis_assistant::relay::Relay, rustgis_assistant::relay::Grant, std::net::TcpStream, reads::ReadAhead) {
        use rustgis_assistant::relay::{Relay, read_token_file};
        use std::io::Write;
        use std::net::TcpStream;
        let relay = Relay::start(0).unwrap();
        let grant = relay.grant(true).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", relay.port())).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let token = read_token_file(grant.token_file()).unwrap();
        writeln!(client, "{}", json!({"jsonrpc":"2.0","method":"rustgis/attach","params":{"token":token,"access":true}})).unwrap();
        writeln!(client, "{batch}").unwrap();
        client.flush().unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            relay.poll(&mut app.session);
            if let Some(ahead) = relay.take_archive_read() {
                return (relay, grant, client, ahead);
            }
            assert!(std::time::Instant::now() < end, "relay never paused at its archive read");
            std::thread::sleep(Duration::from_millis(5)); // test-wait: legacy polling for the relay archive barrier
        }
    }

    fn label_drag_harness(path: &std::path::Path) -> (egui_kittest::Harness<'static, RustGisApp>, egui::Pos2) {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("map.addTiles", json!({"url":path,"name":"Linked","overlay":true})).unwrap();
        app.run("layer.template", json!({"template":"points","name":"Labelled"})).unwrap();
        app.run(
            "edit.addFeature",
            json!({"layer":"Labelled","geometry":{"type":"Point","coordinates":[1,1]},"attributes":{"name":"Relay drag"}}),
        )
        .unwrap();
        app.run("labels.field", json!({"layer":"Labelled","field":"name"})).unwrap();
        app.run("tool.set", json!({"tool":"moveLabel"})).unwrap();
        app.reads_off_frame = true;
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1400.0, 860.0))
            .with_step_dt(0.016)
            .with_max_steps(10_000)
            .build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        h.step();
        h.state_mut().run("map.zoomToExtent", json!({"extent":[-1,-1,5,5]})).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        let at = loop {
            h.step();
            if let Some(at) = h.state().map.label_position_for_tests("Relay drag")
                && !h.state().map.drawing()
            {
                break at;
            }
            assert!(std::time::Instant::now() < end, "the label was never drawn");
            std::thread::sleep(Duration::from_millis(2)); // test-wait: legacy polling for the draggable label
        };
        label_pointer(&mut h, at, None);
        label_pointer(&mut h, at, Some(true));
        for i in 1..=6 {
            label_pointer(&mut h, at + egui::vec2(0.0, -8.0 * i as f32), None);
        }
        assert!(h.state().map.label_dragging_for_tests(), "a real label drag must be active");
        (h, at + egui::vec2(0.0, -48.0))
    }

    fn label_pointer(h: &mut egui_kittest::Harness<'_, RustGisApp>, at: egui::Pos2, pressed: Option<bool>) {
        h.event(egui::Event::PointerMoved(at));
        if let Some(pressed) = pressed {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.step();
    }

    #[test]
    fn resumed_relay_edits_cancel_label_drags_on_success_failure_and_cancel_but_reads_preserve_them() {
        use std::io::{BufRead, BufReader};
        let _turn = crate::fetching::turn();
        let dir = std::env::temp_dir().join(format!("rustgis-relay-label-drag-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for outcome in ["success", "failure", "cancel", "not_run"] {
            for removes in [true, false] {
                let path = dir.join(format!("{outcome}-{removes}.pmtiles"));
                archive(&path, "Label drag");
                let (mut h, release) = label_drag_harness(&path);
                let suffix = if removes {
                    relay_command(2, "layer.remove", json!({"layer":"Labelled"}))
                } else {
                    relay_command(2, "map.tiles", json!({}))
                };
                let batch = json!([relay_command(1, "map.reloadTiles", json!({"index":0})), suffix]);
                let (relay, _grant, client, ahead) = paused_relay(h.state_mut(), batch);
                assert!(h.state().map.label_dragging_for_tests());
                if outcome == "failure" {
                    std::fs::write(&path, b"not a PMTiles archive").unwrap();
                }
                admitted(h.state_mut(), ahead, relay.clone());
                if outcome == "cancel" {
                    h.state().reads.cancel_for_tests();
                } else if outcome == "not_run" {
                    let job = h.state_mut().reads.job.take().unwrap();
                    job.control.cancel();
                    not_run_asked(h.state_mut(), &job.asked, "The archive read could not start".into());
                    let end = std::time::Instant::now() + Duration::from_secs(10);
                    while job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_none() {
                        assert!(std::time::Instant::now() < end, "cancelled worker did not stop");
                        std::thread::sleep(Duration::from_millis(2)); // test-wait: legacy polling for cancelled worker completion
                    }
                }
                landed(h.state_mut(), 60);
                let mut line = String::new();
                BufReader::new(client).read_line(&mut line).unwrap();
                let reply: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(reply[0]["result"]["isError"], outcome != "success", "{outcome}: {reply}");
                assert_eq!(reply[1]["result"]["isError"], false, "{reply}");
                assert_eq!(h.state().map.label_dragging_for_tests(), !removes, "{outcome}: resumed edit guard");
                assert_eq!(h.state().session.map().layer_by_name("Labelled").is_none(), removes);
                let mark = h.state().session.notice_mark();
                let depth = h.state().session.undo_depth();
                label_pointer(&mut h, release, Some(false));
                assert!(!h.state().map.label_dragging_for_tests());
                if removes {
                    assert_eq!(h.state().session.undo_depth(), depth, "release must not dispatch labels.move");
                    assert!(h.state().session.notices_since(mark).is_empty(), "no stale labels.move error after removal");
                } else {
                    assert_eq!(h.state().session.map().layer_by_name("Labelled").unwrap().labels.default.moved.len(), 1);
                    assert_eq!(h.state().session.undo_depth(), depth + 1, "a read-only suffix preserves the pending move");
                }
                relay.stop();
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn archive_parameter_normalization_uses_objects_and_rejects_non_objects_without_panicking() {
        let _turn = crate::fetching::turn();
        let dir = std::env::temp_dir().join(format!("rustgis-archive-params-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("original.pmtiles");
        let replacement = dir.join("replacement.pmtiles");
        archive(&original, "Original");
        archive(&replacement, "Replacement");
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("map.addTiles", json!({"url":original,"name":"Linked","overlay":true})).unwrap();
        app.reads_off_frame = true;
        for command in ["map.reloadTiles", "map.repairTiles"] {
            for params in [Value::Null, json!(true), json!(7), json!([]), json!("not an object")] {
                assert!(run(&mut app, command, params).is_err());
                assert!(!busy(&app), "hostile parameters must not start a read");
            }
            let id = app.session.map().tiles[0].id.clone();
            for mut params in [json!({"index":0}), json!({"name":"Linked"}), json!({"id":id})] {
                if command == "map.repairTiles" {
                    params.as_object_mut().unwrap().insert("path".into(), json!(replacement));
                }
                run(&mut app, command, params).unwrap();
                let asked = &app.reads.job.as_ref().unwrap().asked;
                assert_eq!(asked.params.get("index"), Some(&json!(0)));
                assert_eq!(asked.archive.as_ref().unwrap().0, 0);
                landed(&mut app, 60);
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ogc_dataset_add_reads_on_a_thread_and_keeps_its_origin() {
        let base = "https://maps.example.org";
        let docs = [
            ("/dataset", json!({"links":[{"rel":"tilesets-vector","href":"/tiles?f=json"},{"rel":"styles","href":"/styles?f=json"}]})),
            (
                "/tiles?f=json",
                json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","dataType":"vector","links":[{"rel":"item","type":"application/vnd.mapbox-vector-tile","href":"/wm/{tileMatrix}/{tileRow}/{tileCol}"}]}]}),
            ),
            (
                "/styles?f=json",
                json!({"styles":[{"id":"good","links":[{"rel":"stylesheet","type":"application/vnd.mapbox.style+json","href":"/good?f=mapbox"}]}]}),
            ),
            (
                "/good?f=mapbox",
                json!({"version":8,"sources":{"base":{"type":"vector","tiles":["/wm/{z}/{y}/{x}"]}},"layers":[{"id":"roads","type":"line","source":"base","source-layer":"roads"}]}),
            ),
        ];
        let p = json!({"url":format!("{base}/dataset"),"type":"ogcapi","layer":"good","text":docs[0].1.to_string(),"documents":docs.iter().skip(1).map(|(path,body)|json!({"url":format!("{base}{path}"),"text":body.to_string()})).collect::<Vec<_>>()});
        for cancel in [false, true] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.reads_off_frame = true;
            let result = crate::connectiontree::run_named(&mut app, "service.add", p.clone(), Some("Fixture connection")).unwrap();
            assert_eq!(result["started"], "Add Service Layer");
            app.dialogs.open = Some("addService");
            app.dialogs.info = Some(crate::serviceui::adding("good"));
            assert!(showing(&app));
            assert!(app.session.map().tiles.is_empty());
            if cancel {
                let end = std::time::Instant::now() + Duration::from_secs(5);
                while app.reads.job.as_ref().unwrap().slot.lock().unwrap().is_none() {
                    assert!(std::time::Instant::now() < end);
                    std::thread::sleep(Duration::from_millis(1)); // test-wait: legacy polling for the dataset result slot
                }
                app.reads.cancel_for_tests();
            }
            landed(&mut app, 5);
            assert_eq!(app.session.map().tiles.len(), usize::from(!cancel));
            if cancel {
                assert!(app.dialogs.info.is_none());
                assert!(app.dialogs.error.as_ref().is_some_and(|e| e.contains("cancelled")));
            } else {
                assert_eq!(app.dialogs.info, Some(crate::serviceui::added("good")));
                assert_eq!(app.session.map().tiles[0].url, format!("{base}/good?f=mapbox"));
                assert_eq!(app.session.sources.recent[0].name, "Fixture connection");
                app.run("edit.undo", Value::Null).unwrap();
                assert!(app.session.map().tiles.is_empty());
            }
        }
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        crate::connectiontree::run_named(&mut app, "service.add", p.clone(), None).unwrap();
        app.run("project.new", json!({})).unwrap();
        crate::connectiontree::run_named(&mut app, "service.add", p, None).unwrap();
        app.dialogs.open = Some("addService");
        app.dialogs.info = Some(crate::serviceui::adding("good"));
        landed(&mut app, 30);
        assert_eq!(app.session.map().tiles.len(), 1);
        assert_eq!(app.dialogs.info, Some(crate::serviceui::added("good")), "an old project must not replace the new add's progress line");
    }

    #[test]
    fn files_added_read_on_a_thread_and_land_in_order() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let dir = std::env::temp_dir().join(format!("rustgis-read-job-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, "name,x,y\nA,8,47\nB,9,46\n").unwrap();
            path.display().to_string()
        };
        let (first, second, third) = (file("first.csv"), file("second.csv"), file("third.csv"));
        assert_eq!(crate::layerchooser::add_file(&mut app, &first).unwrap()["started"], "Add Data");
        // One at a time: the next waits for it, and lands after it.
        assert_eq!(crate::layerchooser::add_file(&mut app, &second).unwrap()["waiting"], 1);
        assert_eq!(crate::layerchooser::add_file(&mut app, &third).unwrap()["waiting"], 2);
        assert!(app.session.map().layers.is_empty(), "nothing is added before its read lands");
        landed(&mut app, 60);
        let names: Vec<&str> = app.session.map().layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names.len(), 3, "{names:?}");
        assert!(names.iter().all(|n| ["first", "second", "third"].contains(n)), "{names:?}");
        // The layer list's order: the last added on top, as when each reads as it's added.
        let mut again = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        for path in [&first, &second, &third] {
            crate::layerchooser::add_file(&mut again, path).unwrap();
        }
        let order: Vec<&str> = again.session.map().layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, order);
        // Undo takes the last back, as for one added here.
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(app.session.map().layers.len(), 2);

        // Cancel leaves the one under way and what waits, and says so.
        let before = app.session.map().layers.len();
        crate::layerchooser::add_file(&mut app, &first).unwrap();
        crate::layerchooser::add_file(&mut app, &second).unwrap();
        app.reads.job.as_ref().unwrap().control.cancel();
        landed(&mut app, 60);
        assert_eq!(app.session.map().layers.len(), before);
        assert!(app.session.notices.iter().any(|n| n.text == "Add Data of first.csv was cancelled"), "{:?}", app.session.notices.last());
        assert!(app.session.notices.iter().any(|n| n.text == "The one waiting after it was left too"), "{:?}", app.session.notices.last());

        // Another project opened meanwhile: they aren't added to it.
        crate::layerchooser::add_file(&mut app, &first).unwrap();
        crate::layerchooser::add_file(&mut app, &second).unwrap();
        app.run("project.new", Value::Null).unwrap();
        landed(&mut app, 60);
        assert!(app.session.map().layers.is_empty());
        assert!(app.session.notices.iter().any(|n| n.text == "2 reads were left, the first first.csv: another project was opened"));

        // Closing the app cancels a read under way and waits for it.
        crate::layerchooser::add_file(&mut app, &first).unwrap();
        stop(&mut app, std::time::Duration::from_secs(60));
        assert!(!busy(&app));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file added on a thread gives the project its coordinate system when the project takes
    /// it from the first layer added: the read lands through the same seam as a command.
    #[test]
    fn a_file_added_on_a_thread_gives_the_project_its_system() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bern.shp");
        let mut w = rustgis_engine::Session::new(rustgis_engine::Project::default());
        w.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
        w.run("layer.template", &json!({"template": "points", "name": "Bern"})).unwrap();
        w.map_mut().editing.settings.enabled = true;
        w.run("edit.addFeature", &json!({"layer": "Bern", "geometry": {"type": "Point", "coordinates": [7.43863, 46.95108]}})).unwrap();
        w.run("share.exportLayer", &json!({"layer": "Bern", "path": path})).unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        app.run("project.coordinateSystem", json!({"fromFirstLayer": true})).unwrap();
        // Added as Add Data adds it once Copy or Link is answered (a Shapefile asks, #2350).
        assert_eq!(crate::readjob::run(&mut app, "layer.addData", json!({"path": path})).unwrap()["started"], "Add Data");
        landed(&mut app, 60);
        assert_eq!(app.session.map().layers.len(), 1);
        assert_eq!(app.session.project.coordinate_system, Some(rustgis_engine::data::raster::Crs::Epsg(2056)));
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(app.session.project.coordinate_system, None, "Undo takes it back with the layer");
    }

    /// Scripted Delimited Text picks join the same background queue as ordinary file picks.
    #[test]
    fn scripted_delimited_picks_run_in_background() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let gzip = base64::engine::general_purpose::STANDARD.decode("H4sIAAAAAAAC/8tMqUlNLC6pycsvKsngcqwxNKgxMuACACT4xC0WAAAA").unwrap();
        for (name, bytes) in [("scripted.dat", b"id|east|north\nA|10|20\n".as_slice()), ("scripted.csv.gz", gzip.as_slice())] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.reads_off_frame = true;
            crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(path.display().to_string()));
            let result = app.run("ui.addDelimited", json!({"x":"east", "y":"north", "delimiter":"|"})).unwrap();
            assert_eq!(result["started"], "Add Data");
            assert!(app.session.map().layers.is_empty());
            landed(&mut app, 30);
            let point = app.session.map().layers[0].dataset.features[0].geometry.as_ref().unwrap().label_point().unwrap();
            assert_eq!((point.x, point.y), (10.0, 20.0));
        }
    }

    /// The Error Inspector's check runs on a thread of its own (#1291), and its errors are kept as
    /// it lands.
    #[test]
    fn a_topology_check_runs_on_a_thread() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let square = |x: f64| {
            json!({"type": "Feature", "properties": {}, "geometry": {"type": "Polygon",
            "coordinates": [[[x, 0.0], [x + 1.0, 0.0], [x + 1.0, 1.0], [x, 1.0], [x, 0.0]]]}})
        };
        let parcels = json!({"type": "FeatureCollection", "features": [square(0.0), square(0.5)]});
        app.run("layer.addDataText", json!({"fileName": "parcels.geojson", "text": parcels.to_string()})).unwrap();
        app.run("topology.rules", json!({"add": {"rule": "mustNotOverlap", "layer": "parcels"}})).unwrap();
        let mark = app.session.notice_mark();
        let started = app.run("topology.validate", Value::Null).unwrap();
        assert_eq!(started["started"], "Error Inspector", "{started}");
        landed(&mut app, 60);
        assert_eq!(app.session.topology_errors.len(), 1);
        assert!(app.session.notices_since(mark).iter().all(|n| !n.error), "it landed without an error");
    }

    /// A file read on a thread that can't be added says what it was to add; a layer's read that
    /// fails on its thread names the layer, and its fix, only while that layer is there.
    #[test]
    fn a_read_failing_on_its_thread_says_what_failed() {
        use rustgis_engine::data::cmd_error::Outcome;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let dir = tempfile::tempdir().unwrap();
        let failed_since = |app: &RustGisApp, mark| {
            let notice = app.session.notices_since(mark).iter().rev().find(|n| n.error).cloned().unwrap();
            (notice.command().map(str::to_string), notice.failed().cloned().unwrap())
        };
        let bad = dir.path().join("broken.geojson");
        std::fs::write(&bad, "{ not json").unwrap();
        let mark = app.session.notice_mark();
        assert_eq!(run(&mut app, "layer.addData", json!({"path": bad.display().to_string()})).unwrap()["started"], "Add Data");
        landed(&mut app, 60);
        assert!(app.session.map().layers.is_empty());
        let (command, failed) = failed_since(&app, mark);
        assert_eq!(command.as_deref(), Some("layer.addData"));
        // It failed as it landed: what it left is worked out, as for a command run in the window.
        assert_eq!((failed.outcome, failed.subject.clone()), (Outcome::ProjectUnchanged, None));
        let heading = crate::diagnosticlog::failure_heading(&app.session, "layer.addData", &failed, "");
        assert_eq!(heading, "Couldn't add broken.geojson.");

        // Load All of a layer whose file went: the layer, and Repair Data Source for it.
        let path = dir.path().join("streamed.geojson");
        std::fs::write(&path, r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[8,47]}}]}"#)
            .unwrap();
        let id = app.session.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap()["layer"]
            .as_u64()
            .unwrap() as u32;
        std::fs::remove_file(&path).unwrap();
        let mark = app.session.notice_mark();
        run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap();
        landed(&mut app, 60);
        let (command, failed) = failed_since(&app, mark);
        assert_eq!(command.as_deref(), Some("layer.loadAll"));
        assert_eq!(failed.subject, Some(rustgis_engine::data::subject::Subject::Layer { id }));
        // It failed as it landed: what it left is worked out, as for a command run in the window.
        assert_eq!(failed.outcome, Outcome::ProjectUnchanged);
        let heading = crate::diagnosticlog::failure_heading(&app.session, "layer.loadAll", &failed, "");
        assert_eq!(heading, "Couldn't run Load All Features on streamed.");
        let code = rustgis_engine::data::error::ErrorCode::from_message(&app.session.notices.iter().rev().find(|n| n.error).unwrap().text);
        // Repair Data Source is offered once the layer shows its file is gone, as drawing it does.
        let shows = |app: &mut RustGisApp| {
            if let Some(source) = app.session.map_mut().layer_mut(id).and_then(|layer| layer.source.as_mut()) {
                source.error = Some("No such file or directory".into());
            }
        };
        shows(&mut app);
        let fix = crate::diagnosticlog::fix(&app.session, code, &failed).map(|fix| (fix.command, fix.params["name"].clone()));
        assert_eq!(fix, Some(("ui.dialog", json!("repairSource"))));
        // Removed, and another layer given its id: neither the heading nor the fix is bound to it.
        app.run("layer.remove", json!({"layer": id})).unwrap();
        let other = dir.path().join("other.geojson");
        std::fs::write(&other, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        app.session.run("layer.addData", &json!({"path": other.display().to_string(), "stream": true})).unwrap();
        shows(&mut app);
        assert_eq!(crate::diagnosticlog::failure_heading(&app.session, "layer.loadAll", &failed, ""), "Couldn't run Load All Features.");
        assert_eq!(crate::diagnosticlog::fix(&app.session, code, &failed), None);
    }

    // Keep the real package's baseline files and the unpacked project inside a private directory.
    fn with_field_rows(case: &str, check: impl FnOnce(&mut RustGisApp, &std::path::Path)) {
        const TEST_ROOT: &str = "RUSTGIS_TEST_KEEP_FIELD_ROWS";
        let Some(root) = std::env::var_os(TEST_ROOT) else {
            let dir = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("readjob::tests::{case}")])
                .env(TEST_ROOT, dir.path())
                .env(rustgis_engine::data::dirs::APP_DATA_ENV, dir.path())
                .env("RUSTGIS_LANGUAGE", "en")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
            return;
        };
        let root = std::path::Path::new(&root);
        let package = root.join("Survey.rgisfield");
        let mut home = rustgis_engine::Session::new(rustgis_engine::Project::new("Home"));
        home.path = Some(root.join("Home.rgis"));
        home.run("layer.template", &json!({"template": "points", "name": "Sites"})).unwrap();
        home.run("edit.enable", &json!({"on": true})).unwrap();
        home.run("edit.addFeature", &json!({"layer": "Sites", "geometry": {"type": "Point", "coordinates": [10, 5]}})).unwrap();
        home.run("offline.package", &json!({"path": package, "name": "Survey", "extent": [9, 4, 11, 6]})).unwrap();

        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        // Open through the engine so the test controls when the automatic keep would be asked.
        app.session.statistics_need_read_ahead(true);
        app.session.run("project.open", &json!({"path": package})).unwrap();
        assert!(app.session.field_rows_waiting());
        assert_eq!(app.session.map().layers[0].dataset.features.len(), 1);
        app.reads_off_frame = true;
        check(&mut app, root);
    }

    fn field_rows_completion(app: &mut RustGisApp) -> crate::Slot<Landed> {
        let job = app.reads.job.as_mut().unwrap();
        assert_eq!(job.asked.command, "offline.keepRows");
        let reply = crate::Slot::default();
        job.asked.then = Some(Completion::Arrived(reply.clone()));
        reply
    }

    fn field_rows_kept(app: &mut RustGisApp, reply: crate::Slot<Landed>) {
        landed(app, 60);
        let Some(Landed::Ran(Ok(answer))) = reply.lock().unwrap().take() else { panic!("the keep did not land successfully") };
        assert_eq!(answer["kept"], true);
        assert!(!app.session.field_rows_waiting());
    }

    #[test]
    fn desktop_field_rows_keep_when_worker_cannot_start() {
        with_field_rows("desktop_field_rows_keep_when_worker_cannot_start", |app, _| {
            app.reads.fail_spawn = true;
            let mark = app.session.notice_mark();
            let answer = app.run_by_user("offline.keepRows", Value::Null).expect("a refused worker should still keep the rows inline");
            assert_eq!(answer["kept"], true);
            assert!(!app.session.field_rows_waiting());
            let notes = app.session.notices_since(mark);
            assert!(!notes.iter().any(|notice| notice.error), "{notes:?}");
        });
    }

    #[test]
    fn desktop_field_rows_start_from_command_search() {
        with_field_rows("desktop_field_rows_start_from_command_search", |app, _| {
            let answer = app.run_by_user("offline.keepRows", Value::Null).unwrap();
            assert_eq!(answer["started"], "Keep Field Package Rows");
            let reply = field_rows_completion(app);
            field_rows_kept(app, reply);
        });
    }

    #[test]
    fn desktop_field_rows_land_after_map_switch() {
        with_field_rows("desktop_field_rows_land_after_map_switch", |app, _| {
            run(app, "offline.keepRows", json!({})).unwrap();
            let reply = field_rows_completion(app);
            app.run("map.new", json!({"name": "Other"})).unwrap();
            field_rows_kept(app, reply);
        });
    }

    #[test]
    fn add_data_by_id_lands_on_the_requested_map_as_one_undo_step() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("places.geojson");
        publish_point(&path, 8.0);
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        app.run("map.new", json!({"name": "Imported sites"})).unwrap();
        let depth = app.session.undo_depth();

        app.run("layer.addData", json!({"path": path, "stream": false})).unwrap();
        assert!(app.session.map().layer_by_name("places").is_none(), "the layer was installed before the read landed");
        assert_eq!(app.session.undo_depth(), depth);
        landed(&mut app, 60);

        assert_eq!(app.session.map().name, "Imported sites");
        let layer = app.session.map().layer_by_name("places").unwrap();
        assert_eq!(layer.dataset.features.len(), 1);
        assert!(app.session.project.maps[0].layer_by_name("places").is_none());
        assert_eq!(app.session.undo_depth(), depth + 1);
        app.run("edit.undo", Value::Null).unwrap();
        assert!(app.session.map().layer_by_name("places").is_none());
    }

    #[test]
    fn georeference_by_id_lands_the_fit_and_raster_placement() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "grid.asc", "data": grid})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        let extent = |app: &RustGisApp| app.session.map().layer(id).unwrap().extent();
        let original = extent(&app);
        let depth = app.session.undo_depth();
        app.reads_off_frame = true;

        let points = json!([[0, 0, 10, 20], [2, 0, 12, 20], [0, 2, 10, 22]]);
        app.run("raster.gcpFit", json!({"points": points, "leaveOneOut": false})).unwrap();
        let reply = crate::Slot::default();
        app.reads.job.as_mut().expect("the fit should land through the read queue").asked.then = Some(Completion::Arrived(reply.clone()));
        landed(&mut app, 60);
        let Some(crate::Landed::Ran(Ok(fit))) = reply.lock().unwrap().take() else { panic!("the fit did not land successfully") };
        assert_eq!(fit["transform"], "affine");
        assert!(fit["rmse"]["map"].as_f64().unwrap() < 1e-9, "{fit}");
        assert_eq!(app.session.undo_depth(), depth);

        app.run("raster.georeference", json!({"layer": id, "extent": [10, 20, 12, 22]})).unwrap();
        assert_eq!(extent(&app), original);
        landed(&mut app, 60);
        let placed = extent(&app);
        assert_eq!([placed.min_x, placed.min_y, placed.max_x, placed.max_y], [10.0, 20.0, 12.0, 22.0]);
        assert_eq!(app.session.undo_depth(), depth + 1);
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(extent(&app), original);
    }

    /// #4735: a georeference that writes a file is made off the frame like one that doesn't: nothing is on disk or on the map
    /// until it lands, and then the file and the layer that reads it are both there.
    #[test]
    fn a_georeference_that_writes_a_file_lands_off_the_frame() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "grid.asc", "data": grid})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        let dir = std::env::temp_dir().join(format!("rustgis-georef-off-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("warped.tif");
        let depth = app.session.undo_depth();
        app.reads_off_frame = true;
        let points = json!([[0, 0, 10, 20], [2, 0, 12, 20], [0, 2, 10, 22], [2, 2, 12.1, 22.1]]);
        app.run(
            "raster.georeference",
            json!({"layer": id, "transform": "affine", "points": points, "name": "warped", "path": file.display().to_string()}),
        )
        .unwrap();
        let under_way = app.reads.job.is_some() || !app.reads.waiting.is_empty();
        let before = (file.exists(), app.session.map().layer_by_name("warped").is_some(), app.session.undo_depth());
        landed(&mut app, 60);
        let after = (file.exists(), app.session.map().layer_by_name("warped").is_some(), app.session.undo_depth());
        let stray: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(under_way, "a request with a file is made off the frame");
        assert_eq!(before, (false, false, depth), "nothing is on disk or on the map before it lands");
        assert_eq!(after, (true, true, depth + 1), "the file and the layer that reads it land together, as one Undo step");
        assert_eq!(stray, ["warped.tif"], "no staged file is left beside it");
    }

    /// #5932: a turn runs off the frame; a move asked while it is still under way waits behind it, so the two land in the order they
    /// were asked and the later one is not applied under the earlier one's pixels.
    #[test]
    fn a_move_asked_while_a_turn_runs_waits_behind_it() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        let state = |app: &RustGisApp| {
            let r = app.session.map().layer(id).unwrap().raster.clone().unwrap();
            (r.placement.unwrap(), r.turn)
        };
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        app.run("raster.moveScan", json!({"layer": id, "extent": [1.0, 1.0, 5.0, 5.0]})).unwrap();
        assert_eq!(state(&app), ([0.0, 0.0, 4.0, 4.0], None), "neither was applied on the frame");
        // Land the turn alone: the move behind it then starts its own worker (with Cancel), it is not made on the window.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !app.reads.waiting.is_empty() {
            land(&mut app);
            assert!(std::time::Instant::now() < end, "the turn never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the worker's completion is delivered by a real frame
        }
        assert_eq!(state(&app), ([0.0, 0.0, 4.0, 4.0], Some(30.0)), "the turn landed, the move has not");
        assert!(app.reads.job.is_some(), "the move behind the turn runs on a worker of its own");
        landed(&mut app, 60);
        assert_eq!(state(&app), ([1.0, 1.0, 5.0, 5.0], Some(30.0)), "the move asked last stands, at the angle the turn left");
    }

    /// #5932: a turn asked while another still runs is made from what that one leaves, so the last angle asked is the one that stands
    /// (not "the layer changed during the turn").
    #[test]
    fn a_second_turn_asked_while_one_runs_stands() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        let turn = |app: &RustGisApp| app.session.map().layer(id).unwrap().raster.as_ref().unwrap().turn;
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 60})).unwrap();
        landed(&mut app, 120);
        assert_eq!(app.workflow.error, None);
        assert_eq!(turn(&app), Some(60.0), "the turn asked last stands");
    }

    /// #5932: the angle typed is compared with the one asked last while a turn still runs, not the one the scan has now: 30 then 0
    /// before the first lands ends at 0, and a drag of the scan's body meanwhile keeps the 30 asked.
    #[test]
    fn a_turn_typed_while_one_runs_is_compared_with_the_one_asked() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        let turn = |app: &RustGisApp| app.session.map().layer(id).unwrap().raster.as_ref().unwrap().turn;
        app.reads_off_frame = true;
        crate::analysispane::georef_turn_typed(&mut app, "30");
        assert_eq!(crate::analysispane::georef_scan_turn(&app), 30.0, "the turn asked, while it runs");
        // Any other change to the session while it waits (the revision moves on) leaves the turn asked as it was.
        app.session.run("map.basemap", &json!({"name": "ocean"})).unwrap();
        assert_eq!(crate::analysispane::georef_scan_turn(&app), 30.0, "an unrelated change doesn't end the wait");
        crate::analysispane::georef_turn_typed(&mut app, "0");
        landed(&mut app, 120);
        assert_eq!(app.workflow.error, None);
        assert_eq!(turn(&app), None, "the 0 typed last stands");
        assert_eq!(crate::analysispane::georef_scan_turn(&app), 0.0, "nothing asked once the reads are done");
    }

    /// #5932: the box a queued move leaves the scan in is the one the next input starts from, as its angle is: a move to a new place
    /// waiting in the queue is not lost to an angle typed before it lands.
    #[test]
    fn a_turn_typed_behind_a_queued_move_keeps_its_box() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        let state = |app: &RustGisApp| {
            let r = app.session.map().layer(id).unwrap().raster.clone().unwrap();
            (r.placement.unwrap(), r.turn)
        };
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [1.0, 1.0, 5.0, 5.0], "turn": 30})).unwrap();
        assert_eq!(crate::analysispane::georef_move_active(&app), Some((id, [1.0, 1.0, 5.0, 5.0])), "the box asked, while it waits");
        crate::analysispane::georef_turn_typed(&mut app, "45");
        landed(&mut app, 120);
        assert_eq!(app.workflow.error, None);
        assert_eq!(state(&app), ([1.0, 1.0, 5.0, 5.0], Some(45.0)), "the angle typed after the move keeps the move's box");
        assert_eq!(crate::analysispane::georef_move_active(&app), Some((id, [1.0, 1.0, 5.0, 5.0])), "nothing queued: the installed box");
    }

    /// #5932: a drag that began on a pending state is dropped when that state is cancelled before the button comes up, not sent on
    /// top of it.
    #[test]
    fn a_drag_of_a_cancelled_move_is_dropped() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [1.0, 1.0, 5.0, 5.0], "turn": 30})).unwrap();
        let (start, turn) = (crate::analysispane::georef_move_active(&app).unwrap().1, crate::analysispane::georef_scan_turn(&app));
        assert_eq!((start, turn), ([1.0, 1.0, 5.0, 5.0], 30.0), "the drag begins on what was asked");
        assert!(crate::analysispane::georef_drag_base_holds(&app, start, turn));
        app.reads.cancel_for_tests();
        assert!(!crate::analysispane::georef_drag_base_holds(&app, start, turn), "cancelled: what the drag began on is gone");
    }

    /// #5932: Undo while a Move Scan of the scan the pane is on is under way or waits leaves it, and is that undo: the turn does not
    /// land on top of the undone state, and the step before it is not undone with it. Another Undo, with nothing pending, undoes it.
    #[test]
    fn undo_leaves_a_move_scan_still_under_way() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 3.0, 3.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        let state = |app: &RustGisApp| {
            let r = app.session.map().layer(id).unwrap().raster.clone().unwrap();
            (r.placement.unwrap(), r.turn)
        };
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 3.0, 3.0], "turn": 30})).unwrap();
        app.run("raster.moveScan", json!({"layer": id, "extent": [1.0, 1.0, 5.0, 5.0], "turn": 30})).unwrap();
        let depth = app.session.undo_depth();
        app.run("edit.undo", Value::Null).unwrap();
        landed(&mut app, 120);
        assert_eq!(state(&app), ([0.0, 0.0, 3.0, 3.0], None), "neither turn landed, and the step before them stands");
        assert_eq!(app.session.undo_depth(), depth, "the cancel was the undo: no step went back");
        assert_eq!(crate::analysispane::georef_scan_turn(&app), 0.0, "nothing is pending any more");
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(state(&app), ([0.0, 0.0, 4.0, 4.0], None), "with nothing pending, Undo undoes the step before");
    }

    /// #5932: Redo leaves a Move Scan under way alone: only Undo is the cancel of what is still queued.
    #[test]
    fn redo_leaves_a_move_scan_still_under_way() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        // Nothing was undone, so there is nothing to redo: the command says so, and the turn is still asked.
        assert!(app.run("edit.redo", Value::Null).is_err());
        landed(&mut app, 120);
        let r = app.session.map().layer(id).unwrap().raster.clone().unwrap();
        assert_eq!(r.turn, Some(30.0), "the turn landed");
    }

    /// #5932: Undo leaves the Move Scan still under way of the section's scan whether Move Scan is on or off (turned off, ended by an
    /// Edit, a pick, another section): it lands later as the top step, so going back past it would put it on the undone state.
    #[test]
    fn undo_leaves_a_move_scan_with_move_scan_off() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        assert!(crate::analysispane::georef_move_active(&app).is_none(), "Move Scan is off");
        let depth = app.session.undo_depth();
        let answer = app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(answer["cancelled"], "raster.moveScan");
        landed(&mut app, 120);
        let r = app.session.map().layer(id).unwrap().raster.clone().unwrap();
        assert_eq!(r.turn, None, "the turn did not land");
        assert_eq!(app.session.undo_depth(), depth, "no step went back");
    }

    /// #5932: a step made after a Move Scan was asked is behind it: Undo takes that step, as it is the last, and only the one after
    /// cancels the turn. A move asked after that step goes first.
    #[test]
    fn undo_takes_a_step_made_after_the_move_before_it_cancels_the_move() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        let name = |app: &RustGisApp| app.session.map().layer(id).unwrap().name.clone();
        let before = name(&app);
        app.run("layer.rename", json!({"layer": id, "name": "Renamed"})).unwrap();
        // The step made after the move is the last: Undo takes it, and the turn is still asked.
        assert!(app.run("edit.undo", Value::Null).unwrap().get("cancelled").is_none(), "the rename is undone, not the move");
        assert_eq!(name(&app), before);
        assert_eq!(pending_scan_move(&app, id), Some(([0.0, 0.0, 4.0, 4.0], 30.0)), "the move still waits");
        // Now nothing is after it: this Undo is the move's.
        assert_eq!(app.run("edit.undo", Value::Null).unwrap()["cancelled"], "raster.moveScan");
        assert_eq!(pending_scan_move(&app, id), None);
        landed(&mut app, 120);
        assert_eq!(app.session.map().layer(id).unwrap().raster.as_ref().unwrap().turn, None, "the turn did not land");
    }

    /// #5932: a move that waits behind another that lands is still the last thing asked when it lands: Undo takes the landed step
    /// only after leaving the waiting move, not first with the move landing on top of the undone state.
    #[test]
    fn a_move_waiting_behind_one_that_lands_is_still_left_by_undo() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 60})).unwrap();
        // A step of the user's between the asks and the landing: Undo still leaves the move before it takes the landed one.
        app.run("layer.rename", json!({"layer": id, "name": "Renamed"})).unwrap();
        let depth = app.session.undo_depth();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while app.session.undo_depth() == depth {
            assert!(land(&mut app) && std::time::Instant::now() < end, "the first move never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for background read completion
        }
        assert_eq!(pending_scan_move(&app, id), Some(([0.0, 0.0, 4.0, 4.0], 60.0)), "the second still waits or runs");
        assert_eq!(app.run("edit.undo", Value::Null).unwrap()["cancelled"], "raster.moveScan", "Undo leaves it first");
        landed(&mut app, 120);
        let r = app.session.map().layer(id).unwrap().raster.clone().unwrap();
        assert_eq!(r.turn, Some(30.0), "only the first landed");
        assert_eq!(app.session.map().layer(id).unwrap().name, "Renamed", "and the rename is still there to undo after it");
    }

    /// #5932: Undo in the order of the stack for a waiting move with a step behind a second one: that second move first, then the
    /// step, then the first.
    #[test]
    fn undo_leaves_waiting_moves_in_the_order_of_the_stack() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        app.reads_off_frame = true;
        let name = |app: &RustGisApp| app.session.map().layer(id).unwrap().name.clone();
        let before = name(&app);
        // A asked, a rename, B asked after it: Undo leaves B, then takes the rename, then leaves A.
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        app.run("layer.rename", json!({"layer": id, "name": "Renamed"})).unwrap();
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 60})).unwrap();
        assert_eq!(app.run("edit.undo", Value::Null).unwrap()["cancelled"], "raster.moveScan");
        assert_eq!(name(&app), "Renamed", "the rename is still there");
        assert_eq!(pending_scan_move(&app, id), Some(([0.0, 0.0, 4.0, 4.0], 30.0)), "A is the one left");
        assert!(app.run("edit.undo", Value::Null).unwrap().get("cancelled").is_none());
        assert_eq!(name(&app), before, "then the rename goes");
        assert_eq!(app.run("edit.undo", Value::Null).unwrap()["cancelled"], "raster.moveScan", "then A");
        assert_eq!(pending_scan_move(&app, id), None);
        landed(&mut app, 120);
        assert_eq!(app.session.map().layer(id).unwrap().raster.as_ref().unwrap().turn, None, "nothing landed");
    }

    /// An app with the scan "plate" laid over a box and the Georeference section open on it with Move Scan on, its Undo history cleared,
    /// and the layer's id.
    fn scan_with_move_scan_on() -> (RustGisApp, u32) {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.session.clear_history();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        app.reads_off_frame = true;
        (app, id)
    }
    fn ask_turn(app: &mut RustGisApp, id: u32, turn: f64) {
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": turn})).unwrap();
    }

    /// #5932: with nothing to undo, Undo is there for a Move Scan that waits: the shortcut and the buttons are not inert for it.
    #[test]
    fn undo_is_available_while_only_a_move_waits() {
        let (mut app, id) = scan_with_move_scan_on();
        assert!(!app.can_undo(), "nothing to undo, nothing waiting");
        ask_turn(&mut app, id, 30.0);
        assert!(app.can_undo() && crate::widgets::enabled(&app, "edit.undo") && crate::widgets::why_disabled(&app, "edit.undo").is_none());
        assert_eq!(app.run("edit.undo", Value::Null).unwrap()["cancelled"], "raster.moveScan");
        assert!(!app.can_undo(), "left, and nothing more to undo");
        landed(&mut app, 120);
        assert_eq!(app.session.map().layer(id).unwrap().raster.as_ref().unwrap().turn, None, "the turn did not land");
    }

    /// #5932: the step made after the move is taken first, and the next Undo, with the stack empty, still leaves the move.
    #[test]
    fn undo_after_the_last_step_still_leaves_the_move() {
        let (mut app, id) = scan_with_move_scan_on();
        ask_turn(&mut app, id, 30.0);
        app.run("layer.rename", json!({"layer": id, "name": "Renamed"})).unwrap();
        assert!(app.run("edit.undo", Value::Null).unwrap().get("cancelled").is_none(), "the rename first");
        assert!(!app.session.can_undo(), "the stack is empty");
        assert!(app.can_undo(), "and Undo is still there for the move");
        assert_eq!(app.run("edit.undo", Value::Null).unwrap()["cancelled"], "raster.moveScan");
    }

    /// #5932: steps pushed after the move stay above it when the bottom of the history is dropped for its budget, even when the move
    /// was asked with the stack already full (its length can't tell: the height does).
    #[test]
    fn a_step_dropped_from_the_bottom_does_not_hide_one_above_the_move() {
        let (mut app, id) = scan_with_move_scan_on();
        for i in 0..250 {
            app.run("layer.rename", json!({"layer": id, "name": format!("a{i}")})).unwrap();
        }
        let full = app.session.undo_depth();
        ask_turn(&mut app, id, 30.0);
        app.run("layer.rename", json!({"layer": id, "name": "after"})).unwrap();
        assert_eq!(app.session.undo_depth(), full, "the stack was full: a step went in and one left the bottom");
        assert!(app.run("edit.undo", Value::Null).unwrap().get("cancelled").is_none(), "the rename is undone, the move is not left");
        assert!(pending_scan_move(&app, id).is_some(), "the move still waits");
    }

    /// #5932: a script's Undo that takes a step off the stack brings a waiting move's asked height down with it, so a step made after
    /// is above the move.
    #[test]
    fn a_step_taken_off_the_stack_by_a_script_does_not_hide_the_next_one() {
        let (mut app, id) = scan_with_move_scan_on();
        app.run("layer.rename", json!({"layer": id, "name": "R1"})).unwrap();
        ask_turn(&mut app, id, 30.0);
        let before = app.session.undo_height();
        app.session.run("edit.undo", &Value::Null).unwrap();
        follow_stack(&mut app, before);
        app.run("layer.rename", json!({"layer": id, "name": "R2"})).unwrap();
        assert!(pending_scan_move(&app, id).is_some(), "the move still waits");
        assert!(app.run("edit.undo", Value::Null).unwrap().get("cancelled").is_none(), "R2 is on top of the move: undone first");
    }

    /// #5932: a result that lands by another way than the read queue (a tool's, an export's) is asked before the moves still waiting:
    /// the frame follows the stack around all of them, and Undo still leaves the move before taking that step.
    #[test]
    fn a_step_landed_by_another_way_counts_as_ahead_of_the_waiting_move() {
        let (mut app, id) = scan_with_move_scan_on();
        ask_turn(&mut app, id, 30.0);
        let before = app.session.undo_height();
        app.session.run("layer.rename", &json!({"layer": id, "name": "Landed"})).unwrap();
        follow_stack(&mut app, before);
        assert_eq!(app.run("edit.undo", Value::Null).unwrap()["cancelled"], "raster.moveScan", "the move is left first");
        assert_eq!(app.session.map().layer(id).unwrap().name, "Landed", "and the landed step is still there to undo");
    }

    /// #5932: an Undo jump leaves the section's Move Scan before its first step, so it can't land in the middle of the jump and clear
    /// Redo.
    #[test]
    fn an_undo_jump_leaves_the_move_before_its_first_step() {
        let (mut app, id) = scan_with_move_scan_on();
        ask_turn(&mut app, id, 30.0);
        app.run("layer.rename", json!({"layer": id, "name": "Renamed"})).unwrap();
        app.ui.history_jump = Some(crate::chrome::HistoryJump::undo(app.session.history_position(), 1));
        crate::chrome::advance_history_jump(&mut app, &egui::Context::default());
        assert!(pending_scan_move(&app, id).is_none(), "the move was left");
        landed(&mut app, 120);
        assert!(app.session.can_redo(), "Redo keeps the rename: nothing landed");
        assert_eq!(app.session.map().layer(id).unwrap().raster.as_ref().unwrap().turn, None);
    }

    /// #5932: an Undo jump (Undo History, the Messages pane's Undo to before this) that leaves a Move Scan under way still takes every
    /// step it asked: the cancel is not one of them.
    #[test]
    fn history_jump_leaves_a_move_scan_and_takes_every_step() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 3.0, 3.0]})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(&mut app);
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 3.0, 3.0], "turn": 30})).unwrap();
        app.ui.history_jump = Some(crate::chrome::HistoryJump::undo(app.session.history_position(), 1));
        crate::chrome::advance_history_jump(&mut app, &egui::Context::default());
        landed(&mut app, 120);
        let r = app.session.map().layer(id).unwrap().raster.clone().unwrap();
        assert_eq!((r.placement.unwrap(), r.turn), ([0.0, 0.0, 4.0, 4.0], None), "the step before went back, the turn did not land");
    }

    /// #5932: a move asked with no `turn` keeps the angle the one before it leaves, so the outline and the next input go on at it.
    #[test]
    fn a_move_with_no_turn_behind_a_turn_keeps_its_angle_in_the_queue() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        app.run("raster.moveScan", json!({"layer": id, "extent": [1.0, 1.0, 5.0, 5.0]})).unwrap();
        assert_eq!(pending_scan_move(&app, id), Some(([1.0, 1.0, 5.0, 5.0], 30.0)));
        landed(&mut app, 120);
        let r = app.session.map().layer(id).unwrap().raster.clone().unwrap();
        assert_eq!((r.placement.unwrap(), r.turn), ([1.0, 1.0, 5.0, 5.0], Some(30.0)));
    }

    /// #5932: a queued move whose box can't be read is passed over: the ones before it still say where the scan will be.
    #[test]
    fn a_queued_move_with_a_bad_box_does_not_drop_the_ones_before_it() {
        let good = json!({"extent": [1.0, 1.0, 5.0, 5.0], "turn": 30});
        let bad = json!({"extent": "not a box"});
        let after = json!({"extent": [2.0, 2.0, 6.0, 6.0]});
        assert_eq!(last_move_asked(0.0, [&good, &bad]), Some(([1.0, 1.0, 5.0, 5.0], 30.0)));
        assert_eq!(last_move_asked(0.0, [&bad]), None, "nothing readable is asked");
        // A box with an entry that is no number is not the box of the others: the command refuses it as a whole.
        let five = json!({"extent": [1.0, "x", 2.0, 3.0, 4.0]});
        assert_eq!(last_move_asked(0.0, [&five]), None);
        assert_eq!(last_move_asked(0.0, [&good, &five]), Some(([1.0, 1.0, 5.0, 5.0], 30.0)));
        // And what else it refuses: a west past its east.
        assert_eq!(last_move_asked(0.0, [&good, &json!({"extent": [5.0, 1.0, 1.0, 5.0]})]), Some(([1.0, 1.0, 5.0, 5.0], 30.0)));
        assert_eq!(last_move_asked(10.0, [&good, &bad, &after]), Some(([2.0, 2.0, 6.0, 6.0], 30.0)), "and the angle goes on past it");
        // The same for an angle it refuses (a string): it is the command's to refuse, not a 0 turn, which turns the scan back.
        let words = json!({"extent": [2.0, 2.0, 6.0, 6.0], "turn": "thirty"});
        assert_eq!(last_move_asked(0.0, [&good, &words]), Some(([1.0, 1.0, 5.0, 5.0], 30.0)));
        assert_eq!(last_move_asked(0.0, [&words]), None);
        // And a turn of 0 does turn it back.
        let back = json!({"extent": [2.0, 2.0, 6.0, 6.0], "turn": 0});
        assert_eq!(last_move_asked(0.0, [&good, &back]), Some(([2.0, 2.0, 6.0, 6.0], 0.0)));
    }

    /// #5932: the status bar's Cancel leaves the moves waiting behind the one it stops, so they are no longer where the scan will be:
    /// an angle typed after it is not compared with one that is being dropped.
    #[test]
    fn a_move_dropped_by_the_status_bars_cancel_is_not_pending() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 60})).unwrap();
        assert_eq!(pending_scan_move(&app, id), Some(([0.0, 0.0, 4.0, 4.0], 60.0)), "both are asked");
        app.reads.cancel_for_tests();
        assert_eq!(pending_scan_move(&app, id), None, "the one running and the one waiting are both left");
        // What is asked after the Cancel is not dropped with them.
        app.run("raster.moveScan", json!({"layer": id, "extent": [1.0, 1.0, 5.0, 5.0], "turn": 45})).unwrap();
        assert_eq!(pending_scan_move(&app, id), Some(([1.0, 1.0, 5.0, 5.0], 45.0)));
    }

    /// #5932: a move of a scan that is not turned and is not to be copies no pixel, so it is applied where it is asked (no worker,
    /// which the OS may refuse) even though the window always sends `turn`.
    #[test]
    fn a_plain_move_with_a_zero_turn_is_not_sent_to_a_worker() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [1.0, 1.0, 5.0, 5.0], "turn": 0})).unwrap();
        assert!(!busy(&app), "nothing was queued");
        let r = app.session.map().layer(id).unwrap().raster.clone().unwrap();
        assert_eq!((r.placement.unwrap(), r.turn), ([1.0, 1.0, 5.0, 5.0], None), "applied at once");
    }

    /// #5932: going back from a turn (`turn: 0`) reads the file again, so it runs off the frame too.
    #[test]
    fn going_back_from_a_turn_runs_off_the_frame() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let png = crate::georefscan::TEST_SCAN_PNG;
        let added = app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 30})).unwrap();
        let turn = |app: &RustGisApp| app.session.map().layer(id).unwrap().raster.as_ref().unwrap().turn;
        assert_eq!(turn(&app), Some(30.0));
        app.reads_off_frame = true;
        app.run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 0})).unwrap();
        assert_eq!(turn(&app), Some(30.0), "not applied on the frame");
        landed(&mut app, 60);
        assert_eq!(turn(&app), None, "back to the plain picture once the read lands");
    }

    #[test]
    fn whole_run_by_id_lands_model_with_one_undo_step() {
        let mut app = RustGisApp::with_sample();
        app.run(
            "model.new",
            json!({"name": "Buffer cities", "steps": [{"tool": "buffer", "params": {"input": "Cities", "distance": 100}}]}),
        )
        .unwrap();
        let before: Vec<_> = app.session.map().layers.iter().map(|layer| layer.id).collect();
        let depth = app.session.undo_depth();
        app.reads_off_frame = true;

        app.run("model.run", json!({"name": "Buffer cities"})).unwrap();
        assert_eq!(app.session.map().layers.len(), before.len(), "the model added its output before landing");
        assert_eq!(app.session.undo_depth(), depth);
        landed(&mut app, 60);
        assert_eq!(app.session.map().layers.len(), before.len() + 1);
        let output = app.session.map().layers.iter().find(|layer| !before.contains(&layer.id)).unwrap();
        assert_eq!(output.geometry_type(), rustgis_engine::data::GeometryType::Polygon);
        assert!(!output.dataset.features.is_empty());
        assert_eq!(app.session.undo_depth(), depth + 1);
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(app.session.map().layers.len(), before.len());
    }

    #[test]
    fn whole_run_by_id_lands_service_key_error() {
        let _turn = SERVICE_SIGN_IN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-a-key.json");
        std::fs::write(&path, "invalid JSON").unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let depth = app.session.undo_depth();
        let mark = app.session.notice_mark();

        let started = app.run("ee.signIn", json!({"project": "read-job-test", "serviceAccountKey": path}));
        assert!(started.is_ok(), "the service key was read on the window thread: {started:?}");
        app.run("map.new", json!({"name": "Other"})).unwrap();
        landed(&mut app, 60);
        let failures: Vec<_> = app.session.notices_since(mark).iter().filter(|notice| notice.error).collect();
        assert_eq!(failures.len(), 1, "the key failure must land after switching maps");
        assert_eq!(failures[0].command(), Some("ee.signIn"));
        assert!(failures[0].text.contains("not-a-key.json") && failures[0].text.ends_with("it isn't JSON"), "{failures:?}");
        assert_eq!(app.session.undo_depth(), depth + 1);
    }

    #[test]
    fn whole_run_by_id_lands_service_key_requests_in_order() {
        let _turn = SERVICE_SIGN_IN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let mark = app.session.notice_mark();
        for (name, receipt) in [("old-key.json", "started"), ("new-key.json", "waiting")] {
            let path = dir.path().join(name);
            std::fs::write(&path, "invalid JSON").unwrap();
            let result = app.run("ee.signIn", json!({"project": "read-job-test", "serviceAccountKey": path})).unwrap();
            assert!(result.get(receipt).is_some(), "{result}");
        }
        landed(&mut app, 60);
        let errors: Vec<_> = app.session.notices_since(mark).iter().filter(|notice| notice.error).collect();
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].command(), Some("ee.signIn"));
        assert!(errors[0].text.contains("cancelled or replaced"), "the earlier queued request must be superseded: {errors:?}");
        assert_eq!(errors[1].command(), Some("ee.signIn"));
        assert!(errors[1].text.contains("new-key.json") && errors[1].text.ends_with("it isn't JSON"), "{errors:?}");
    }

    #[test]
    fn desktop_background_load_all_reads_on_a_thread() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let dir = std::env::temp_dir().join(format!("rustgis-read-job-all-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("streamed.geojson");
        std::fs::write(&path, r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[8,47]}}]}"#)
            .unwrap();
        let id = app.session.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap()["layer"]
            .as_u64()
            .unwrap() as u32;
        app.session.active_layer = Some(id);
        assert_eq!(app.run_by_user("layer.loadAll", Value::Null).unwrap()["started"], "Load All Features");
        assert!(app.session.map().layer(id).unwrap().is_streamed());
        landed(&mut app, 60);
        let l = app.session.map().layer(id).unwrap();
        assert!(!l.is_streamed() && l.dataset.features.len() == 1);

        // Asked twice, it reads once; another map open when it lands leaves it, and says so.
        let id = app.session.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap()["layer"]
            .as_u64()
            .unwrap() as u32;
        run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap();
        assert!(run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap().get("reading").is_some());
        assert_eq!(app.reads.waiting.len(), 0);
        app.run("map.new", json!({"name": "Other"})).unwrap();
        landed(&mut app, 60);
        let notice = format!("{} was left: the map it was asked for isn't open", app.session.project.maps[0].layer(id).unwrap().name);
        assert!(app.session.notices.iter().any(|n| n.text == notice), "{:?}", app.session.notices.last());
        assert!(app.session.project.maps[0].layer(id).unwrap().is_streamed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn archive(path: &std::path::Path, credit: &str) {
        use rustgis_engine::render::rustgis_tiles::{mvt, pmtiles};
        let metadata = pmtiles::NewArchive {
            tile_type: pmtiles::TileType::Mvt,
            gzipped_tiles: false,
            bounds: [-180.0, -85.0, 180.0, 85.0],
            metadata: json!({"attribution":credit}),
        };
        let bytes = pmtiles::write(vec![(0, 0, 0, mvt::encode(&mvt::Tile { layers: Vec::new() }))], &metadata).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn direct_relay_archive_joins_existing_read_queue_and_answers_only_after_landing() {
        use rustgis_assistant::relay::{Relay, read_token_file};
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpStream;
        let _turn = crate::fetching::turn();
        let dir = std::env::temp_dir().join(format!("rustgis-relay-read-queue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("original.pmtiles");
        let replacement = dir.join("replacement.pmtiles");
        let csv = dir.join("first.csv");
        archive(&original, "Original");
        archive(&replacement, "Replacement");
        std::fs::write(&csv, "name,x,y\nA,8,47\n").unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("map.addTiles", json!({"url":original,"name":"Linked","overlay":true})).unwrap();
        app.reads_off_frame = true;
        run(&mut app, "layer.addData", json!({"path":csv})).unwrap();
        let relay = Relay::start(0).unwrap();
        let grant = relay.grant_reviewed(false).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", relay.port())).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let token = read_token_file(grant.token_file()).unwrap();
        writeln!(client, "{}", json!({"jsonrpc":"2.0","method":"rustgis/attach","params":{"token":token,"access":true}})).unwrap();
        writeln!(client, "{}", json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_command","arguments":{"command":"map.repairTiles","params":{"index":0,"path":replacement}}}})).unwrap();
        client.flush().unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            relay.poll(&mut app.session);
            if let Some(approval) = grant.pending().first() {
                grant.decide(approval.id, true);
            }
            if let Some(ahead) = relay.take_archive_read() {
                admitted(&mut app, ahead, relay.clone());
                break;
            }
            assert!(std::time::Instant::now() < end, "relay never admitted the archive");
            std::thread::sleep(Duration::from_millis(5)); // test-wait: legacy polling for relay archive admission
        }
        assert_eq!(app.reads.waiting.len(), 1, "the relay must reuse the one existing worker queue");
        assert_eq!(app.session.map().tiles[0].url, original.to_str().unwrap());
        client.set_nonblocking(true).unwrap();
        assert_eq!(client.peek(&mut [0u8; 1]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        client.set_nonblocking(false).unwrap();
        landed(&mut app, 60);
        let mut line = String::new();
        BufReader::new(client).read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("replacement") || text.contains("Repaired"), "the agent's own change is reported: {text}");
        assert!(!text.contains("layersAdded") && !text.contains("first"), "the queued user read is not the agent's change: {text}");
        assert_eq!(app.session.map().tiles[0].url, replacement.to_str().unwrap());
        assert_eq!(app.session.map().layers.len(), 1);
        assert!(app.session.undo_actor().flatten().is_some_and(|actor| actor.starts_with("agent 1 (relay run ")));
        relay.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    thread_local! {
        static TOLD: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    fn record(tag: &str, landed: Landed) {
        TOLD.with(|told| {
            told.borrow_mut().push(match landed {
                Landed::NotRun(why) => format!("{tag}: {why}"),
                Landed::Ran(_) => format!("{tag}: ran"),
            });
        });
    }

    fn told_running(_: &mut RustGisApp, landed: Landed) {
        record("running", landed);
    }

    fn told_waiting(_: &mut RustGisApp, landed: Landed) {
        record("waiting", landed);
    }

    #[test]
    fn stopping_ends_the_relay_batch_unrun_and_tells_the_reads_that_never_ran_in_order() {
        use std::io::{BufRead, BufReader, Write};
        let _turn = crate::fetching::turn();
        TOLD.with(|told| told.borrow_mut().clear());
        let dir = std::env::temp_dir().join(format!("rustgis-relay-read-stop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("original.pmtiles");
        let replacement = dir.join("replacement.pmtiles");
        let csv = dir.join("first.csv");
        archive(&original, "Original");
        archive(&replacement, "Replacement");
        std::fs::write(&csv, "name,x,y\nA,8,47\n").unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("map.addTiles", json!({"url":original,"name":"Linked","overlay":true})).unwrap();
        app.reads_off_frame = true;
        // One read under way and one waiting, each with a callback.
        assert_eq!(run_then(&mut app, "layer.addData", json!({"path":csv}), Some(told_running)).unwrap()["started"], "Add Data");
        assert_eq!(run_then(&mut app, "layer.addData", json!({"path":csv}), Some(told_waiting)).unwrap()["waiting"], 1);
        // The agent's batch: two archive commands, then a command that changes the map.
        let batch = json!([
            relay_command(1, "map.repairTiles", json!({"index":0,"path":replacement})),
            relay_command(2, "map.reloadTiles", json!({"index":0})),
            relay_command(3, "layer.template", json!({"template":"points","name":"Mutated"})),
        ]);
        let (relay, _grant, client, ahead) = paused_relay(&mut app, batch);
        admitted(&mut app, ahead, relay.clone());
        assert_eq!(app.reads.waiting.len(), 2);
        let layers = app.session.map().layers.len();
        // User work said after admission belongs to the user, not to the agent's closing error.
        app.session.notify("Unrelated user notice after admission".to_string(), false);
        stop(&mut app, Duration::from_secs(10));
        assert!(!busy(&app));
        let why = tl!("RustGIS is closing").to_string();
        assert_eq!(TOLD.with(|told| told.borrow().clone()), [format!("running: {why}"), format!("waiting: {why}")]);
        let mut client = BufReader::new(client);
        let mut line = String::new();
        client.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply[0]["result"]["isError"], true, "{reply}");
        assert!(!reply[0].to_string().contains("Unrelated user notice"), "the agent's error carries only its own notices: {reply}");
        for rest in [1, 2] {
            assert_eq!(reply[rest]["error"]["message"], why.as_str(), "{reply}");
        }
        assert_eq!(app.session.map().tiles[0].url, original.to_str().unwrap(), "the repair never ran");
        assert_eq!(app.session.map().layers.len(), layers, "the batch's later commands never ran");
        assert!(app.session.map().layer_by_name("Mutated").is_none());
        assert!(relay.take_archive_read().is_none(), "the second archive command was never admitted");
        // The relay is not left holding the batch: the agent's next call is served.
        writeln!(client.get_mut(), "{}", relay_command(4, "map.tiles", json!({}))).unwrap();
        client.get_mut().flush().unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        // Short waits, so each wait for the reply is followed by another poll.
        client.get_ref().set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        line.clear();
        let next = loop {
            relay.poll(&mut app.session);
            match client.read_line(&mut line) {
                Ok(n) if n > 0 => break serde_json::from_str::<Value>(&line).unwrap(),
                _ => assert!(std::time::Instant::now() < end, "the relay never answered the next call"),
            }
        };
        assert_eq!(next["result"]["isError"], false, "{next}");
        relay.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn archive_reload_lands_once_and_stale_or_cancelled_reads_keep_retained_metadata() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::pmtiles;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let dir = std::env::temp_dir().join(format!("rustgis-read-archive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("source.pmtiles");
        let url = path.to_str().unwrap();
        archive(&path, "Before");
        app.run("map.addTiles", json!({"url":url,"overlay":true})).unwrap();
        let retained = pmtiles::info_blocking(url, Duration::from_secs(10)).unwrap();
        let tile = app.session.map().tiles[0].clone();
        let camera = app.session.map().camera;
        archive(&path, "After");
        app.reads_off_frame = true;
        let depth = app.session.undo_depth();
        assert_eq!(app.run("map.reloadTiles", json!({"index":0})).unwrap()["started"], "Reload Data");
        assert!(Arc::ptr_eq(&pmtiles::info_blocking(url, Duration::from_secs(10)).unwrap(), &retained));
        assert_eq!(app.session.undo_depth(), depth, "validation has not installed anything");
        landed(&mut app, 60);
        let current = pmtiles::info_blocking(url, Duration::from_secs(10)).unwrap();
        assert_eq!(current.attribution(), "After");
        assert_eq!(app.session.map().tiles[0], tile);
        assert_eq!(app.session.map().camera, camera);
        assert_eq!(app.session.undo_depth(), depth + 1);

        archive(&path, "Must not land");
        app.run("map.reloadTiles", json!({"index":0})).unwrap();
        app.run("map.setTiles", json!({"index":0,"opacity":0.4})).unwrap();
        landed(&mut app, 60);
        assert_eq!(app.session.map().tiles[0].opacity, 0.4);
        assert!(Arc::ptr_eq(&pmtiles::info_blocking(url, Duration::from_secs(10)).unwrap(), &current));
        assert!(app.session.notices.iter().any(|n| n.text.contains("tile archive changed")));

        app.run("map.reloadTiles", json!({"index":0})).unwrap();
        app.reads.cancel_for_tests();
        landed(&mut app, 60);
        assert!(Arc::ptr_eq(&pmtiles::info_blocking(url, Duration::from_secs(10)).unwrap(), &current));
        app.run("map.reloadTiles", json!({"index":0})).unwrap();
        app.run("map.new", json!({"name":"Different map"})).unwrap();
        landed(&mut app, 60);
        assert!(app.session.map().tiles.is_empty());
        assert!(Arc::ptr_eq(&pmtiles::info_blocking(url, Duration::from_secs(10)).unwrap(), &current));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn archive_repair_does_not_report_success_before_validation_lands() {
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let dir = std::env::temp_dir().join(format!("rustgis-read-archive-repair-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("original.pmtiles");
        let replacement = dir.join("replacement.pmtiles");
        archive(&original, "Original");
        archive(&replacement, "Replacement");
        app.run("map.addTiles", json!({"url":original.to_str().unwrap(),"name":"Linked","overlay":true})).unwrap();
        app.reads_off_frame = true;
        let mark = app.session.notice_mark();
        assert_eq!(
            app.run("map.repairTiles", json!({"index":0,"path":replacement.to_str().unwrap()})).unwrap()["started"],
            "Repair Data Source"
        );
        assert_eq!(app.session.map().tiles[0].url, original.to_str().unwrap());
        assert!(!app.session.notices_since(mark).iter().any(|n| n.text.contains("Repaired")));
        landed(&mut app, 60);
        assert_eq!(app.session.map().tiles[0].url, replacement.to_str().unwrap());
        assert!(app.session.notices_since(mark).iter().any(|n| n.text == "Repaired Linked"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn labels_of_a_layer_in_memory_can_be_cancelled_then_converted_on_a_thread() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run_by_user("labels.enable", json!({"layer": "Cities", "on": true})).unwrap();
        let cities = app.session.map().layer_by_name("Cities").unwrap();
        assert!(!cities.is_streamed());
        let count = cities.dataset.features.len();
        let started = app.run_by_user("labels.convert", json!({"layer": "Cities"})).unwrap();
        assert_eq!(started["started"], "Convert To Annotation");
        assert!(app.session.map().layer_by_name("Cities Annotation").is_none());
        app.reads.job.as_ref().unwrap().control.cancel();
        landed(&mut app, 60);
        assert!(app.session.map().layer_by_name("Cities Annotation").is_none());
        assert!(app.session.map().layer_by_name("Cities").unwrap().labels.enabled);

        app.run_by_user("labels.convert", json!({"layer": "Cities"})).unwrap();
        landed(&mut app, 60);
        assert_eq!(app.session.map().layer_by_name("Cities Annotation").unwrap().dataset.features.len(), count);
        assert!(!app.session.map().layer_by_name("Cities").unwrap().labels.enabled);
    }

    #[test]
    fn labels_are_not_converted_when_the_worker_cannot_start() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run_by_user("labels.enable", json!({"layer": "Cities", "on": true})).unwrap();
        app.reads.fail_spawn = true;
        let error = app.run_by_user("labels.convert", json!({"layer": "Cities"})).unwrap_err();
        assert!(error.contains("background worker could not start"), "{error}");
        assert!(app.session.map().layer_by_name("Cities Annotation").is_none());
        assert!(app.session.map().layer_by_name("Cities").unwrap().labels.enabled);
    }

    /// The colour check runs on a thread of its own, asked for directly or by a script's line.
    #[test]
    fn colours_are_checked_on_the_worker_and_nothing_changes() {
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layer_by_name("Countries").unwrap().id;
        app.session.run("layer.symbology", &json!({"layer": id, "type": "unique", "field": "continent", "ramp": "Ember"})).unwrap();
        app.session.active_layer = Some(id);
        app.reads_off_frame = true;
        let (mark, undo) = (app.session.notice_mark(), app.session.undo_depth());
        let started = app.run_by_user("map.checkColors", Value::Null).unwrap();
        assert_eq!(started["started"], "Check Map Colors");
        landed(&mut app, 60);
        let said = app.session.notices_since(mark);
        assert!(said.iter().any(|n| n.text.starts_with("Check Map Colors: ")), "{said:?}");
        let script = json!({"script": "map.checkColors {\"layer\": \"Countries\"}"});
        assert_eq!(app.run_by_user("script.run", script).unwrap()["started"], "Run Script");
        let reply = crate::Slot::default();
        app.reads.job.as_mut().unwrap().asked.then = Some(Completion::Arrived(reply.clone()));
        landed(&mut app, 60);
        let Some(Landed::Ran(Ok(answer))) = reply.lock().unwrap().take() else { panic!("the script did not land") };
        assert!(answer["ran"][0]["result"]["problemCount"].is_u64(), "{answer}");
        assert_eq!(app.session.undo_depth(), undo);
    }

    #[test]
    fn labels_report_runs_on_the_worker_and_refuses_when_worker_cannot_start() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run_by_user("labels.enable", json!({"layer": "Cities", "on": true})).unwrap();
        let mark = app.session.notice_mark();
        let started = app.run_by_user("labels.report", json!({"layer": "Cities"})).unwrap();
        assert_eq!(started["started"], "Label Report");
        landed(&mut app, 60);
        let said = app.session.notices_since(mark);
        assert!(said.iter().any(|n| n.text.starts_with("Label Report: ")), "{said:?}");

        app.reads.fail_spawn = true;
        let error = app.run_by_user("labels.report", json!({"layer": "Cities"})).unwrap_err();
        assert!(error.contains("background worker could not start"), "{error}");
    }

    #[test]
    fn suggested_scale_ranges_are_measured_on_the_worker_and_change_nothing() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let layers = app.session.map().layers.len();
        let (mark, undo) = (app.session.notice_mark(), app.session.undo_depth());
        let started = app.run_by_user("map.suggestScaleRanges", Value::Null).unwrap();
        assert_eq!(started["started"], "Suggest Visibility Ranges");
        landed(&mut app, 60);
        let said = app.session.notices_since(mark);
        let end = format!("of {layers} layers");
        assert!(said.iter().any(|n| n.text.starts_with("Suggest Visibility Ranges: ") && n.text.ends_with(&end)), "{said:?}");
        assert_eq!(app.session.undo_depth(), undo);
        assert!(app.session.map().layers.iter().all(|l| l.min_scale.is_none() && l.max_scale.is_none()));
    }

    #[test]
    fn labels_without_text_still_route_through_the_worker_and_refuse_on_landing() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let id = app.session.map().layer_by_name("Cities").unwrap().id;
        app.session.map_mut().layer_mut(id).unwrap().labels.default.field.clear();
        let mark = app.session.notice_mark();
        let started = app.run_by_user("labels.convert", json!({"layer": "Cities"})).unwrap();
        assert_eq!(started["started"], "Convert To Annotation");
        landed(&mut app, 60);
        assert!(app.session.map().layer_by_name("Cities Annotation").is_none());
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("no label field")));

        let mark = app.session.notice_mark();
        let started = app.run_by_user("labels.convert", json!({"layer": "Cities"})).unwrap();
        assert_eq!(started["started"], "Convert To Annotation");
        app.session.map_mut().layer_mut(id).unwrap().labels.default.field = "name".into();
        landed(&mut app, 60);
        assert!(app.session.map().layer_by_name("Cities Annotation").is_none());
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("changed while the labels were placed")));
    }

    /// Convert To Annotation, clicked for a layer read in place (whose view holds none of its
    /// features), reads all of its source on a thread first: every feature gets its annotation.
    #[test]
    fn labels_of_a_layer_read_in_place_convert_after_a_read_on_a_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamed.geojson");
        let point = |name: &str, x: f64| json!({"type": "Feature", "properties": {"name": name}, "geometry": {"type": "Point", "coordinates": [x, 47.0]}});
        std::fs::write(&path, json!({"type": "FeatureCollection", "features": [point("A", 8.0), point("B", 9.0)]}).to_string()).unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let id = app.session.run("layer.addData", &json!({"path": path, "stream": true, "name": "places"})).unwrap()["layer"]
            .as_u64()
            .unwrap() as u32;
        assert!(app.session.map().layer(id).unwrap().dataset.features.is_empty(), "nothing read for a view yet");
        app.session.active_layer = Some(id);
        assert_eq!(app.run_by_user("labels.convert", Value::Null).unwrap()["started"], "Convert To Annotation");
        landed(&mut app, 60);
        let annotation = app.session.map().layer_by_name("places Annotation").unwrap();
        assert_eq!(annotation.dataset.features.len(), 2);
        let l = app.session.map().layer(id).unwrap();
        assert!(l.is_streamed() && !l.labels.enabled);
    }

    /// A size mapping set after a read on a thread is recorded naming its layer, as a step from
    /// the panes is, not by the id the read was bound to (#2130 review).
    #[test]
    fn a_size_mapping_read_on_a_thread_is_recorded_by_layer_name() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut ds =
            Dataset::new("towns", GeometryType::Point, vec![Field::new("k", FieldType::Text), Field::new("n", FieldType::Integer)]);
        for (k, n) in [("a", 1), ("b", 5)] {
            ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![V::Text(k.into()), V::Int(n)]);
        }
        let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        app.run("layer.symbology", json!({"layer": id, "type": "unique", "field": "k"})).unwrap();
        app.reads_off_frame = true;
        app.ws.recording = Some(Vec::new());
        app.run("layer.sizeBy", json!({"layer": id, "field": "n"})).unwrap();
        landed(&mut app, 60);
        assert!(app.session.map().layer(id).unwrap().size_by.is_some());
        let steps = app.ws.recording.clone().unwrap();
        let step = steps.iter().find(|s| s.command == "layer.sizeBy").expect("recorded");
        assert_eq!(step.params["layer"], json!("towns"));
    }

    /// A Zarr summary is of the layer active as it was asked for, whichever is as it lands, and its
    /// step names it; one of a store given by its folder names none (#2008).
    #[test]
    fn a_zarr_summary_keeps_the_layer_it_was_asked_for() {
        let dir = std::env::temp_dir().join(format!("rustgis-summary-layer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (file, text) in [
            (".zgroup", r#"{"zarr_format": 2}"#),
            ("time/.zattrs", r#"{"_ARRAY_DIMENSIONS": ["time"], "units": "days since 2001-01-01"}"#),
            ("t/.zattrs", r#"{"_ARRAY_DIMENSIONS": ["time", "lat", "lon"]}"#),
            ("lat/.zattrs", r#"{"_ARRAY_DIMENSIONS": ["lat"], "units": "degrees_north"}"#),
            ("lon/.zattrs", r#"{"_ARRAY_DIMENSIONS": ["lon"], "units": "degrees_east"}"#),
        ] {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let array = |name: &str, shape: &[usize], values: &[f32]| {
            let dims = json!(shape);
            let meta = json!({"zarr_format": 2, "shape": dims, "chunks": dims, "dtype": "<f4", "compressor": null, "fill_value": null, "order": "C", "filters": null});
            std::fs::write(dir.join(name).join(".zarray"), meta.to_string()).unwrap();
            let chunk = vec!["0"; shape.len()].join(".");
            std::fs::write(dir.join(name).join(chunk), values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        };
        array("time", &[2], &[0.0, 31.0]);
        array("lat", &[2], &[1.0, 0.0]);
        array("lon", &[2], &[10.0, 11.0]);
        array("t", &[2, 2, 2], &[1.0, 2.0, 3.0, 4.0, 3.0, 4.0, 5.0, 6.0]);
        let store = dir.display().to_string();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::sample::world_project()));
        let layer =
            app.run("layer.addZarr", json!({"path": store, "variable": "t", "name": "rain", "time": true})).unwrap()["layer"].clone();
        app.session.active_layer = layer.as_u64().map(|id| id as u32);
        app.reads_off_frame = true;
        app.ws.recording = Some(Vec::new());
        app.run("zarr.reduce", json!({"stat": "mean", "name": "mean rain"})).unwrap();
        assert!(app.reads.job.is_some(), "on its thread");
        app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        landed(&mut app, 60);
        assert!(app.session.map().layer_by_name("mean rain").is_some(), "{:?}", app.session.notices.last().map(|n| &n.text));
        app.run("zarr.reduce", json!({"path": store, "variable": "t", "stat": "max"})).unwrap();
        landed(&mut app, 60);
        let steps = app.ws.recording.clone().unwrap();
        let named: Vec<_> = steps.iter().filter(|s| s.command == "zarr.reduce").map(|s| s.params.get("layer").cloned()).collect();
        assert_eq!(named, [Some(json!("rain")), None]);
        // A variable added, a slice or one that follows the slider, is read there too; the slider
        // moved meanwhile, the layer comes to its step. One that isn't there says why.
        for time in [false, true] {
            let name = if time { "followed" } else { "slice" };
            app.run("time.set", json!({"dates": ["2001-01-01", "2001-02-01"], "date": "2001-01-01"})).unwrap();
            app.run("layer.addZarr", json!({"path": store, "variable": "t", "name": name, "time": time})).unwrap();
            assert!(app.reads.job.is_some() && app.session.map().layer_by_name(name).is_none(), "{name}: on its thread");
            app.session.run("time.set", &json!({"date": "2001-02-01"})).unwrap();
            landed(&mut app, 60);
            assert!(app.session.map().layer_by_name(name).is_some(), "{:?}", app.session.notices.last().map(|n| &n.text));
        }
        let shown = |app: &RustGisApp| {
            let layer = app.session.map().layer_by_name("followed").and_then(|l| l.raster.as_ref())?;
            layer.time_zarr.as_ref()?.shown
        };
        let until = web_time::Instant::now() + std::time::Duration::from_secs(60);
        while shown(&app) != Some(1) {
            assert!(web_time::Instant::now() < until, "the slider's step, not the one read: {:?}", shown(&app));
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the step is read on a thread of its own
            app.session.follow_time_landed();
        }
        let before = app.session.map().layers.len();
        app.run("layer.addZarr", json!({"path": store, "variable": "gone"})).unwrap();
        landed(&mut app, 60);
        assert!(app.session.notices.last().is_some_and(|n| n.error) && app.session.map().layers.len() == before);
        // A data cube's summary too, of the layer active when it was asked, and one that fails says
        // why there; a run a pane worked out is added here and now.
        app.session.active_layer = layer.as_u64().map(|id| id as u32);
        app.run("cube.reduce", json!({"stat": "max"})).unwrap();
        assert!(app.reads.job.is_some(), "on its thread");
        app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        let before = app.session.map().layers.len();
        landed(&mut app, 60);
        assert_eq!(app.session.map().layers.len(), before + 1, "{:?}", app.session.notices.last().map(|n| &n.text));
        let steps = app.ws.recording.clone().unwrap();
        assert_eq!(steps.last().map(|s| (s.command.as_str(), s.params["layer"].clone())), Some(("cube.reduce", json!("rain"))));
        app.run("cube.trend", json!({"path": store, "variable": "t"})).unwrap();
        assert!(app.reads.job.is_some(), "its store is opened on its thread");
        landed(&mut app, 60);
        assert!(app.session.notices.last().is_some_and(|n| n.error), "two dates are too few for a trend");
        assert_eq!(app.session.map().layers.len(), before + 1);
        let run =
            rustgis_engine::cmd::cube::reduce_start(&mut app.session, &json!({"path": store, "variable": "t", "stat": "min"})).unwrap();
        let made = run.run(&Default::default(), &Default::default()).unwrap();
        let ran = rustgis_engine::cmd::cube::land_for(&mut app.session, "cube.reduce", made, run.dates());
        app.run("cube.reduce", json!({"ran": ran})).unwrap();
        assert!(app.reads.job.is_none() && app.session.map().layers.len() == before + 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Fill Cache runs on the reads' thread, and Feature Cache's Cancel leaves it there (#2008).
    #[test]
    fn a_cache_fill_runs_off_the_frame_and_can_be_cancelled() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::sample::world_project()));
        app.reads_off_frame = true;
        let filled = |app: &RustGisApp| app.session.map().layers.iter().any(|l| !l.projected_cache().is_empty());
        app.run("cache.fill", Value::Null).unwrap();
        assert!(app.reads.job.is_some() && !filled(&app), "on its thread");
        app.run("cache.cancel", Value::Null).unwrap();
        landed(&mut app, 60);
        assert!(!filled(&app), "cancelled");
        app.run("cache.auto", json!({"on": true})).unwrap();
        landed(&mut app, 60);
        assert!(app.session.auto_cache && filled(&app));
        // Turned off again before it landed, it stays off; the map in view may change meanwhile.
        app.run("cache.cancel", Value::Null).unwrap();
        app.run("cache.empty", Value::Null).unwrap();
        app.run("cache.fill", Value::Null).unwrap();
        app.run("cache.auto", json!({"on": true})).unwrap();
        app.run("cache.auto", json!({"on": false})).unwrap();
        app.run("map.new", json!({"name": "Another"})).unwrap();
        landed(&mut app, 60);
        assert!(!app.session.auto_cache, "the earlier turn-on landed");
        assert!(app.session.project.maps[0].layers.iter().any(|l| !l.projected_cache().is_empty()), "the fill was left");
        // Nor when an agent turned it off, which reaches the engine alone; one asked for since lands.
        for (last, again) in [("cache.auto", false), ("cache.cancel", false), ("cache.auto", true)] {
            app.run("cache.empty", Value::Null).unwrap();
            app.run("cache.fill", Value::Null).unwrap();
            app.run("cache.auto", json!({"on": true})).unwrap();
            app.session.run(last, &json!({"on": false})).unwrap();
            if again {
                app.run("cache.auto", json!({"on": true})).unwrap();
            }
            landed(&mut app, 60);
            assert_eq!(app.session.auto_cache, again, "{last}");
        }
        // Nor one under way, not waiting behind a fill.
        app.session.run("cache.auto", &json!({"on": false})).unwrap();
        app.run("cache.empty", Value::Null).unwrap();
        app.run("cache.auto", json!({"on": true})).unwrap();
        assert!(app.reads.job.is_some(), "on its thread");
        app.session.run("cache.auto", &json!({"on": false})).unwrap();
        landed(&mut app, 60);
        assert!(!app.session.auto_cache, "the turn-on under way landed");
        app.run("map.activate", json!({"name": app.session.project.maps[0].name.clone()})).unwrap();
        // Turned off, by name or by the button's toggle, while another read runs: at once.
        for off in [json!({"on": false}), Value::Null] {
            app.session.auto_cache = true;
            app.run("cache.empty", Value::Null).unwrap();
            app.run("cache.fill", Value::Null).unwrap();
            assert!(app.reads.job.is_some());
            app.run("cache.auto", off).unwrap();
            assert!(!app.session.auto_cache);
            landed(&mut app, 60);
        }
    }

    /// A file that doesn't open is said once in the window, read on its thread as the desktop
    /// reads one given on the command line or by the system, or here (#2008); one that does says
    /// nothing.
    #[test]
    fn a_file_that_does_not_open_is_said_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name).display().to_string();
        std::fs::write(file("sites.csv"), "name,lon,lat\nA,8.5,47.4\n").unwrap();
        std::fs::write(file("bad.geojson"), "{").unwrap();
        for off_frame in [true, false] {
            for (name, said) in [("sites.csv", 0), ("missing.geojson", 1), ("bad.geojson", 1)] {
                let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
                app.reads_off_frame = off_frame;
                let mark = app.session.notice_mark();
                let _ = app.run("layer.addData", json!({"path": file(name)}));
                landed(&mut app, 60);
                assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.error).count(), said, "{name}, {off_frame}");
            }
        }
    }

    /// A database read in place: it applies a definition query exactly as it reads, and measures
    /// the extent of the rows it keeps.
    struct Database(Box<dyn rustgis_engine::data::source::FeatureSource>);
    impl rustgis_engine::data::source::FeatureSource for Database {
        fn info(&self) -> &rustgis_engine::data::source::SourceInfo {
            self.0.info()
        }
        fn read(&self, req: &rustgis_engine::data::source::Request) -> rustgis_engine::data::Result<rustgis_engine::data::source::Batch> {
            self.0.read(req)
        }
        fn measured_extent(&self) -> Option<rustgis_engine::data::Result<rustgis_engine::geom::Extent>> {
            Some(Ok(self.0.info().extent))
        }
        fn narrowed(
            &self,
            query: &rustgis_engine::data::query::Expr,
            fields: &[rustgis_engine::data::Field],
        ) -> Option<rustgis_engine::data::source::Narrowed> {
            use rustgis_engine::data::{Dataset, source};
            let mut all = Dataset::new("db", self.0.info().geometry_type, fields.to_vec());
            all.features = self.0.read(&source::Request::all()).ok()?.features.into();
            let mut kept = Dataset::new("db", self.0.info().geometry_type, fields.to_vec());
            for r in (0..all.features.len()).filter(|&r| rustgis_engine::data::query::eval(query, &all, r)) {
                let f = all.features.row(r)?;
                kept.push(f.geometry().map(std::borrow::Cow::into_owned), (0..fields.len()).map(|i| f.value(i).to_value()).collect());
            }
            let kept = source::open_bytes("kept.fgb", source::fgb::write(&kept).ok()?, None).ok()?;
            Some(source::Narrowed { source: Box::new(Database(kept)), applied: source::Applied::Exactly })
        }
    }

    #[test]
    fn desktop_background_dispatch_covers_declared_commands() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType};
        use rustgis_engine::map::{Layer, design::Elevation, source::SourceLayer};

        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut sites = Dataset::new("sites", GeometryType::Point, vec![Field::new("site", FieldType::Integer)]);
        sites.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![rustgis_engine::data::Value::Int(1)]);
        let bytes = std::sync::Arc::new(rustgis_engine::data::source::fgb::write(&sites).unwrap());
        let file = rustgis_engine::data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
        let source = SourceLayer::from_bytes("sites.fgb", bytes, None, Box::new(Database(file)));
        app.session.map_mut().layers.push(Layer::new_streamed(1, source));
        let s = &mut app.session;
        s.run("layer.definitionQuery", &json!({"layer": 1, "where": "site = 1"})).unwrap();
        s.run("layout.new", &json!({"name": "Page", "page": "a4", "template": "map"})).unwrap();
        s.run("layout.activate", &json!({"layout": "Page"})).unwrap();
        let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
        let dem = s.run("layer.addDataBytes", &json!({"fileName": "grid.asc", "data": grid})).unwrap();
        let dem_id = dem["layer"].as_u64().unwrap() as u32;
        let dem = s.map_mut().layer_mut(dem_id).unwrap();
        let dem_name = dem.name.clone();
        let raster = dem.raster.as_mut().unwrap();
        raster.tiled = true;
        raster.path = Some("grid.tif".into());
        s.map_mut().editing.settings.elevation = Elevation::Surface(dem_name);
        s.run("task.new", &json!({"name": "SQL", "steps": [{"title": "Query", "command": "layer.addSql", "params": {"sql": "SELECT 1"}}]}))
            .unwrap();
        s.run("notebook.new", &json!({"name": "SQL"})).unwrap();
        s.run("notebook.addCell", &json!({"source": "layer.addSql {\"sql\":\"SELECT 1\"}"})).unwrap();

        let mut polygon = Dataset::new("Polygon", GeometryType::Polygon, vec![]);
        let ring = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)];
        polygon.push(Some(Geometry::Polygon(vec![vec![ring.into_iter().map(|(x, y)| Coord::new(x, y)).collect()]])), vec![]);
        let source_id = s.map_mut().add_dataset(polygon.clone());
        s.run("style.new", &json!({"layer": source_id, "name": "Areas"})).unwrap();
        s.project.styles[0].labels.default.by.text = Some("$area".into());
        s.run("style.apply", &json!({"layer": source_id, "name": "Areas"})).unwrap();
        s.run("layer.copySymbology", &json!({"layer": source_id})).unwrap();
        let polygon_id = s.map_mut().add_dataset(polygon);

        let mut transect = Dataset::new("Transect", GeometryType::Polyline, vec![]);
        transect.push(Some(Geometry::Line(vec![vec![Coord::new(0.5, 0.5), Coord::new(1.5, 1.5)]])), vec![]);
        let transect_id = s.map_mut().add_dataset(transect);
        s.map_mut().layer_mut(transect_id).unwrap().selection = vec![0];

        // Only a large selection is copied off the frame.
        let mut many = Dataset::new("Many", GeometryType::Point, vec![]);
        for _ in 0..60_000 {
            many.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        }
        let many_id = s.map_mut().add_dataset(many);
        s.map_mut().layer_mut(many_id).unwrap().selection = (0..60_000).collect();

        app.reads_off_frame = true;
        app.probe_background_dispatch = true;
        for command in rustgis_engine::cmd::all().into_iter().filter(|c| c.declares_background_work()) {
            let id = command.id;
            // Exercise inputs that make each conditional route eligible.
            let params = match id {
                "analysis.lineOfSight" => json!({"layer": dem_id, "from": [0.5, 0.5], "to": [1.5, 1.5]}),
                "data.convert" => json!({"path": "sites.geojson", "format": "geojson"}),
                "ee.signIn" => json!({"project": "read-job-test", "serviceAccountKey": "missing.json"}),
                "script.run" => json!({"script": "edit.addField {\"table\":\"records\",\"name\":\"result\"}"}),
                "imagery.mesh" => json!({"layer": dem_id, "path": "dem.obj"}),
                "info.fileLayers" => json!({"path": "layers.lpk"}),
                "layer.addDatabase" => json!({"database": "layers.duckdb"}),
                "layer.addDataBytes" => json!({"fileName": "grid.asc"}),
                "layer.addDataText" => json!({"fileName": "grid.asc", "text": "ncols 2"}),
                "layer.pasteSymbology" => json!({"layer": polygon_id}),
                "layer.zoomTo" | "layer.loadAll" => json!({"layer": 1}),
                "layout.frameZoom" => json!({"to": "layer", "layer": 1}),
                "profile.alongLine" | "profile.alongSelected" => json!({"layer": dem_id, "lines": "Transect"}),
                "profile.autoComplete" | "profile.create" | "profile.crossSection" => {
                    json!({"layer": dem_id, "points": [[0.5, 0.5], [1.5, 1.5]]})
                }
                "raster.measure" => json!({"layer": dem_id, "kind": "volume", "points": [[0.5, 0.5], [1.5, 0.5], [1.5, 1.5]]}),
                "raster.moveScan" => json!({"turn": 30}),
                "raster.spectral" => json!({"layer": dem_id}),
                "select.all" | "select.switch" => json!({"layer": 1}),
                "stac.area" => json!({"path": "area.geojson"}),
                "stac.search" | "stac.exportScript" => json!({"intersects": "selection", "buffer": 5}),
                "select.byAttributes" => json!({"layer": 1, "where": "site = 1"}),
                "select.layerFromSelection" => json!({"layer": many_id}),
                "style.apply" => json!({"layer": polygon_id, "name": "Areas"}),
                _ => json!({}),
            };
            let mut answer = app.run_inner(id, params).unwrap();
            if answer.is_null() {
                // Standalone table edits require a table selector.
                answer = app.run_inner(id, json!({"table": "Table"})).unwrap();
            }
            assert_eq!(answer, json!(id), "desktop dispatcher must route {id}");
        }
    }

    /// Zoom To Layer on a database read in place with a definition query asks it for the extent
    /// of the features the query shows on the read thread, not on the frame, and zooms to them once
    /// it lands (#4301). With no thread to run on, it is refused rather than asked on the frame.
    #[test]
    fn zooming_to_a_filtered_layer_read_in_place_measures_it_off_the_frame() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        let mut ds = Dataset::new("sites", GeometryType::Point, vec![Field::new("site", FieldType::Integer)]);
        for i in 0..5 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i) * 10.0, 5.0))), vec![V::Int(i64::from(i))]);
        }
        let bytes = std::sync::Arc::new(rustgis_engine::data::source::fgb::write(&ds).unwrap());
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let add = |app: &mut RustGisApp, id: u32| {
            let file = rustgis_engine::data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
            let source = rustgis_engine::map::source::SourceLayer::from_bytes("sites.fgb", bytes.clone(), None, Box::new(Database(file)));
            let mut layer = rustgis_engine::map::Layer::new_streamed(id, source);
            layer.name = format!("sites {id}");
            app.session.map_mut().layers.push(layer);
            id
        };
        let id = add(&mut app, 1);
        app.session.run("layer.definitionQuery", &json!({"layer": id, "where": "site = 3"})).unwrap();
        app.reads_off_frame = true;
        let shown = |app: &RustGisApp| app.session.map().layer(id).unwrap().shown_extent();
        let whole = app.session.map().layer(id).unwrap().extent();
        app.run("layer.zoomTo", json!({"layer": id})).unwrap();
        assert_eq!(shown(&app), whole, "measured on the frame");
        landed(&mut app, 60);
        assert_eq!(shown(&app), rustgis_engine::geom::Extent::new(30.0, 5.0, 30.0, 5.0));
        assert!((app.session.map().center_lonlat().x - 30.0).abs() < 1e-6, "{:?}", app.session.map().center_lonlat());
        // As the ribbon asks, without params: Zoom To Layer lands on the layer selected when it was
        // asked, though another is selected by then, and Full Extent measures too.
        let other = add(&mut app, 2);
        app.session.run("layer.definitionQuery", &json!({"layer": other, "where": "site = 1"})).unwrap();
        app.session.run("layer.select", &json!({"layer": id})).unwrap();
        app.session.run("layer.definitionQuery", &json!({"layer": id, "where": "site = 3 OR site = 9"})).unwrap();
        app.run("layer.zoomTo", Value::Null).unwrap();
        app.session.run("layer.select", &json!({"layer": other})).unwrap();
        landed(&mut app, 60);
        assert!((app.session.map().center_lonlat().x - 30.0).abs() < 1e-6, "{:?}", app.session.map().center_lonlat());
        app.run("map.zoomFull", Value::Null).unwrap();
        landed(&mut app, 60);
        let shown = app.session.map().layer(other).unwrap().shown_extent();
        assert_eq!(shown, rustgis_engine::geom::Extent::new(10.0, 5.0, 10.0, 5.0));
        // No thread: refused, not asked on the frame.
        app.session.run("layer.definitionQuery", &json!({"layer": id, "where": "site = 2"})).unwrap();
        app.reads.fail_spawn = true;
        assert!(app.run("layer.zoomTo", json!({"layer": id})).is_err());
        assert_eq!(app.session.map().layer(id).unwrap().shown_extent(), whole);
        app.reads.fail_spawn = false;
    }

    /// Zoom Frame measured off the frame zooms the frame of the layout it was asked for, though
    /// another layout is opened before it lands.
    #[test]
    fn a_zoom_frame_measured_off_the_frame_lands_on_the_layout_it_was_asked_for() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        let mut ds = Dataset::new("sites", GeometryType::Point, vec![Field::new("site", FieldType::Integer)]);
        for i in 0..5 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i) * 10.0, 5.0))), vec![V::Int(i64::from(i))]);
        }
        let bytes = std::sync::Arc::new(rustgis_engine::data::source::fgb::write(&ds).unwrap());
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let file = rustgis_engine::data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
        let source = rustgis_engine::map::source::SourceLayer::from_bytes("sites.fgb", bytes.clone(), None, Box::new(Database(file)));
        app.session.map_mut().layers.push(rustgis_engine::map::Layer::new_streamed(1, source));
        app.session.run("layer.definitionQuery", &json!({"layer": 1, "where": "site = 3"})).unwrap();
        for name in ["A", "B"] {
            app.session.run("layout.new", &json!({"name": name, "page": "a4", "template": "map"})).unwrap();
        }
        app.session.run("layout.activate", &json!({"layout": "A"})).unwrap();
        let center = |app: &RustGisApp, i: usize| {
            let l = &app.session.project.layouts[i];
            match l.first_frame().and_then(|f| l.element(f)).map(|e| &e.kind) {
                Some(rustgis_engine::map::layout::ElementKind::MapFrame { center, .. }) => *center,
                _ => panic!("no frame"),
            }
        };
        let before = center(&app, 1);
        app.reads_off_frame = true;
        app.run("layout.frameZoom", json!({"to": "layer", "layer": 1})).unwrap();
        // Another opened, and the two renamed so that the other has its name.
        app.session.run("layout.activate", &json!({"layout": "B"})).unwrap();
        app.session.run("layout.rename", &json!({"layout": "A", "newName": "C"})).unwrap();
        app.session.run("layout.rename", &json!({"layout": "B", "newName": "A"})).unwrap();
        landed(&mut app, 60);
        assert!((center(&app, 0).x - 30.0).abs() < 1e-6, "{:?}", center(&app, 0));
        assert_eq!(center(&app, 1), before, "the other layout's frame is left");
        // Its layout removed before it lands: refused, and the other layout's frame left.
        app.session.run("layer.definitionQuery", &json!({"layer": 1, "where": "site = 1"})).unwrap();
        app.session.run("layout.activate", &json!({"layout": "C"})).unwrap();
        app.run("layout.frameZoom", json!({"to": "layer", "layer": 1})).unwrap();
        app.session.run("layout.remove", &json!({"layout": "C"})).unwrap();
        let mark = app.session.notice_mark();
        landed(&mut app, 60);
        assert_eq!(center(&app, 0), before, "the layout left takes no zoom");
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("was removed")), "{:?}", app.session.notices_since(mark));
        // A layer given by name: two layers renamed before it lands so that the other has its
        // name, and the frame still zooms to the layer it was asked for.
        let file = rustgis_engine::data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
        let source = rustgis_engine::map::source::SourceLayer::from_bytes("sites.fgb", bytes.clone(), None, Box::new(Database(file)));
        app.session.map_mut().layers.push(rustgis_engine::map::Layer::new_streamed(2, source));
        app.session.run("layer.definitionQuery", &json!({"layer": 2, "where": "site = 0"})).unwrap();
        app.session.run("layer.rename", &json!({"layer": 1, "name": "P"})).unwrap();
        app.session.run("layer.rename", &json!({"layer": 2, "name": "Q"})).unwrap();
        app.session.run("layout.activate", &json!({"layout": "A"})).unwrap();
        app.ws.recording = Some(Vec::new());
        app.run("layout.frameZoom", json!({"to": "layer", "layer": "P"})).unwrap();
        app.session.run("layer.rename", &json!({"layer": 1, "name": "R"})).unwrap();
        app.session.run("layer.rename", &json!({"layer": 2, "name": "P"})).unwrap();
        landed(&mut app, 60);
        assert!((center(&app, 0).x - 10.0).abs() < 1e-6, "layer 1's matches, not layer 2's: {:?}", center(&app, 0));
        // Its recorded step names the layer it zoomed to, by that layer's name now.
        let steps = app.ws.recording.clone().unwrap();
        let step = steps.iter().find(|s| s.command == "layout.frameZoom").expect("recorded");
        assert_eq!(step.params["layer"], "R", "{:?}", step.params);
        // Its frame's map kept, though a layout whose frame shows another map, with a layer of
        // the same id named otherwise, is opened before it lands: the step names the layer zoomed.
        let first = app.session.map().name.clone();
        app.session.run("map.new", &json!({"name": "M2"})).unwrap();
        // Elsewhere: its features far from the first map's.
        let mut far = Dataset::new("far", GeometryType::Point, vec![Field::new("site", FieldType::Integer)]);
        far.push(Some(Geometry::Point(Coord::new(200.0, 50.0))), vec![V::Int(1)]);
        let far = std::sync::Arc::new(rustgis_engine::data::source::fgb::write(&far).unwrap());
        let file = rustgis_engine::data::source::open_shared("far.fgb", far.clone(), None).unwrap();
        let source = rustgis_engine::map::source::SourceLayer::from_bytes("far.fgb", far, None, Box::new(Database(file)));
        let mut other = rustgis_engine::map::Layer::new_streamed(1, source);
        other.name = "Q".into();
        app.session.map_mut().layers.push(other);
        app.session.run("map.activate", &json!({"name": first})).unwrap();
        app.session.run("layout.new", &json!({"name": "D", "page": "a4", "template": "map"})).unwrap();
        let d = app.session.project.layouts.iter().position(|l| l.name == "D").unwrap();
        let frame = app.session.project.layouts[d].first_frame().unwrap();
        if let Some(rustgis_engine::map::layout::ElementKind::MapFrame { map, .. }) =
            app.session.project.layouts[d].element_mut(frame).map(|e| &mut e.kind)
        {
            *map = "M2".into();
        }
        // Another query, so that it measures again.
        app.session.run("layer.definitionQuery", &json!({"layer": 1, "where": "site = 1 OR site = 7"})).unwrap();
        app.ws.recording = Some(Vec::new());
        app.session.run("layout.activate", &json!({"layout": "A"})).unwrap();
        app.run("layout.frameZoom", json!({"to": "layer", "layer": "R"})).unwrap();
        app.session.run("layout.activate", &json!({"layout": "D"})).unwrap();
        landed(&mut app, 60);
        let a = app.session.project.layouts.iter().position(|l| l.name == "A").unwrap();
        assert!((center(&app, a).x - 10.0).abs() < 1e-6, "the first map's layer 1, not M2's: {:?}", center(&app, a));
        let steps = app.ws.recording.clone().unwrap();
        let step = steps.iter().find(|s| s.command == "layout.frameZoom").expect("recorded");
        assert_eq!(step.params["layer"], "R", "{:?}", step.params);
        // Its frame set to show another map, with a layer of the same id, before it lands: refused,
        // and the frame left, not zoomed to that map's layer.
        app.session.run("layer.definitionQuery", &json!({"layer": 1, "where": "site = 1 OR site = 6"})).unwrap();
        app.session.run("layout.activate", &json!({"layout": "A"})).unwrap();
        app.run("layout.frameZoom", json!({"to": "layer", "layer": "R"})).unwrap();
        let before = center(&app, a);
        let frame = app.session.project.layouts[a].first_frame().unwrap();
        if let Some(rustgis_engine::map::layout::ElementKind::MapFrame { map, .. }) =
            app.session.project.layouts[a].element_mut(frame).map(|e| &mut e.kind)
        {
            *map = "M2".into();
        }
        let mark = app.session.notice_mark();
        landed(&mut app, 60);
        assert_eq!(center(&app, a), before, "not zoomed to M2's layer");
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("another map")), "{:?}", app.session.notices_since(mark));
    }

    /// Import QGIS Project runs on a copy of the session on a thread of its own (#2476): the map it
    /// made comes in when it lands, in one Undo step, with what the import says.
    #[test]
    fn a_qgis_project_is_imported_on_a_thread_before_it_lands() {
        let dir = tempfile::tempdir().unwrap();
        let towns = json!({"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": {"name": "A"}, "geometry": {"type": "Point", "coordinates": [8.5, 47.4]}}]});
        std::fs::write(dir.path().join("towns.geojson"), towns.to_string()).unwrap();
        let path = dir.path().join("towns.qgs");
        std::fs::write(
            &path,
            r#"<qgis version="4.2.3"><title>Towns</title><layer-tree-group><layer-tree-layer id="Towns" checked="Qt::Checked"/>
            <layer-tree-layer id="Gone" checked="Qt::Checked"/></layer-tree-group><projectlayers>
            <maplayer type="vector"><id>Towns</id><datasource>./towns.geojson</datasource><layername>Towns</layername><provider>ogr</provider></maplayer>
            <maplayer type="vector"><id>Gone</id><datasource>./gone.geojson</datasource><layername>Gone</layername><provider>ogr</provider></maplayer>
            </projectlayers></qgis>"#,
        )
        .unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let maps = app.session.project.maps.len();
        app.reads_off_frame = true;
        let params = json!({"path": path.display().to_string()});
        assert_eq!(app.run_by_user("project.importQgis", params).unwrap()["started"], "Import QGIS Project");
        assert_eq!(app.session.project.maps.len(), maps, "a map only once it has been imported");
        let said = |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text.contains("Imported 1 of 2 QGIS layers")).count();
        assert_eq!(said(&app), 0);
        landed(&mut app, 60);
        assert_eq!(app.session.project.maps.len(), maps + 1);
        assert_eq!(app.session.map().name, "Towns");
        assert!(app.session.map().layer_by_name("Towns").is_some());
        assert_eq!(said(&app), 1, "said once, when it lands");
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(app.session.project.maps.len(), maps);
    }

    /// A project file named `name`, with one layer of that name, saved in `dir`.
    fn saved_project(dir: &std::path::Path, name: &str) -> Value {
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::new(name));
        s.map_mut().layers.clear();
        let place = json!({"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": {"name": "A"}, "geometry": {"type": "Point", "coordinates": [8.5, 47.4]}}]});
        s.run("layer.addDataText", &json!({"fileName": format!("{name}.geojson"), "text": place.to_string()})).unwrap();
        let path = dir.join(format!("{name}.rgis"));
        s.project.save(&path).unwrap();
        json!({"path": path.display().to_string()})
    }

    /// Opening a project reads and parses its file on a thread of its own: the project open until
    /// then stays, and the one read is put in place as it lands, with its file and notices,
    /// whichever map is shown by then.
    #[test]
    fn a_project_is_opened_on_a_thread_before_it_lands() {
        let dir = tempfile::tempdir().unwrap();
        let params = saved_project(dir.path(), "Towns");
        let mut app = RustGisApp::with_sample();
        let first = app.session.map().name.clone();
        app.run("map.new", json!({"name": "Other"})).unwrap();
        app.reads_off_frame = true;
        let opened = app.session.opened;
        assert_eq!(app.run("project.open", params).unwrap()["started"], "Open Project");
        assert_eq!(app.session.opened, opened, "replaced only once it has been read");
        // Another map shown while it reads changes nothing it replaces.
        app.run("map.activate", json!({"name": first})).unwrap();
        landed(&mut app, 60);
        assert_eq!(app.session.project.name, "Towns");
        assert!(app.session.map().layer_by_name("Towns").is_some());
        assert_eq!(app.session.path.as_deref(), Some(dir.path().join("Towns.rgis").as_path()));
        assert!(app.session.notices.iter().any(|n| n.text == "Opened Towns"), "{:?}", app.session.notices);
        assert!(!app.session.dirty());
    }

    /// A cube or Zarr slice its pane asks for while a project opens is refused, as from anywhere
    /// else, and the pane is told: it would land in the project that replaces this one (#2008).
    #[test]
    fn a_cube_asked_for_while_a_project_opens_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let params = saved_project(dir.path(), "Towns");
        for command in ["layer.addZarr", "stac.addCube", "cube.open"] {
            let mut app = RustGisApp::with_sample();
            app.reads_off_frame = true;
            app.run("project.open", params.clone()).unwrap();
            run_and_tell(&mut app, command, json!({}), |app, landed| {
                assert!(matches!(&landed, Landed::NotRun(why) if why.starts_with("A project is opening")));
                app.session.notify("told", false);
            });
            assert!(app.session.notices.iter().any(|n| n.text == "told"), "{command}");
            assert!(!app.reads.waiting.iter().any(|asked| asked.command == command), "{command}");
            landed(&mut app, 60);
            assert_eq!(app.session.project.name, "Towns");
        }
    }

    /// A project changed while another is read to replace it isn't replaced: what was changed
    /// would be lost without the question to save it. The open is left, and says why.
    #[test]
    fn a_project_changed_while_another_is_read_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let params = saved_project(dir.path(), "Towns");
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run("project.open", params.clone()).unwrap();
        // The interface doesn't change the project while another is read to open.
        let refused = app.run("layer.rename", json!({"layer": "Cities", "name": "Towns of the world"})).unwrap_err();
        assert!(refused.contains("A project is opening"), "{refused}");
        // So are the changes that start on a thread of their own: a field added (a queued table
        // edit) and a source published (an export).
        for (command, p) in
            [("edit.addField", json!({"layer": "Cities", "name": "added", "type": "int"})), ("source.publish", json!({"layer": "Cities"}))]
        {
            let refused = app.run(command, p).unwrap_err();
            assert!(refused.contains("A project is opening"), "{command}: {refused}");
        }
        // So is a QGIS project's import, which makes a map of its own.
        let refused = app.run("project.importQgis", json!({"path": "towns.qgs"})).unwrap_err();
        assert!(refused.contains("A project is opening"), "{refused}");
        // And says so, for controls that don't show what they're answered (the Format pane's).
        assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("A project is opening")), "{:?}", app.session.notices);
        // The Assistant or a script changes it on the session: the open is left.
        app.session.run("layer.rename", &json!({"layer": "Cities", "name": "Towns of the world"})).unwrap();
        landed(&mut app, 60);
        assert!(app.session.map().layer_by_name("Towns of the world").is_some(), "the changed project stays");
        let said =
            |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text.contains("changed after the open was asked for")).count();
        assert_eq!(said(&app), 1, "{:?}", app.session.notices);
        // So does one changed outside Undo (a published layer's new sync record), its state the same.
        app.run("project.open", params.clone()).unwrap();
        app.session.mark_unsaved();
        landed(&mut app, 60);
        assert!(app.session.map().layer_by_name("Towns of the world").is_some(), "the changed project stays");
        assert_eq!(said(&app), 2, "{:?}", app.session.notices);
        // And one changed and saved while its own file is read again, or saved and undone back to
        // the state asked about: the read may be older than the file.
        let path = std::path::PathBuf::from(params["path"].as_str().unwrap());
        app.reads_off_frame = false;
        app.run("project.open", params.clone()).unwrap();
        app.reads_off_frame = true;
        for undo in [false, true] {
            let name = if undo { "Undone towns" } else { "Saved towns" };
            app.run("project.open", params.clone()).unwrap();
            app.session.run("layer.rename", &json!({"layer": "Towns", "name": name})).unwrap();
            app.session.run("project.save", &Value::Null).unwrap();
            if undo {
                app.session.run("edit.undo", &Value::Null).unwrap();
            }
            landed(&mut app, 60);
            assert!(std::fs::read_to_string(&path).unwrap().contains(name));
            assert_eq!(app.session.map().layer_by_name(name).is_some(), !undo, "the project stays as it was changed");
            assert_eq!(said(&app), if undo { 4 } else { 3 }, "{:?}", app.session.notices);
            if !undo {
                app.session.run("layer.rename", &json!({"layer": name, "name": "Towns"})).unwrap();
            }
        }
    }

    /// A file being chosen from for the open project before another was asked for isn't added to
    /// the one that opens: it is dropped as it lands, and that is said.
    #[test]
    fn a_file_chosen_from_for_the_project_replaced_is_said_not_added() {
        let dir = tempfile::tempdir().unwrap();
        let params = saved_project(dir.path(), "Towns");
        let linked = dir.path().join("towns.geojson");
        std::fs::write(&linked, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        crate::layerchooser::add_file(&mut app, &linked.display().to_string()).unwrap();
        app.run("project.open", params).unwrap();
        landed(&mut app, 60);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| crate::layerchooser::show(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert!(app.ui.choosing.is_empty());
        assert!(app.session.notices.iter().any(|n| n.text.contains("chosen for a project that was replaced")), "{:?}", app.session.notices);
    }

    /// The Start With project is read on its thread and opens: the start-up project's history is
    /// cleared before it is asked for, not after, and a shell's extent is set on the project it
    /// opens, not an edit to undo. One that is gone leaves the sample and says so.
    #[test]
    fn the_start_up_project_opens_on_its_thread() {
        let dir = tempfile::tempdir().unwrap();
        let params = saved_project(dir.path(), "Towns");
        let path = params["path"].as_str().unwrap().to_string();
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.ui.start_with = crate::StartWith::File(path.clone());
        let start = crate::Start { extent: Some("5,45,11,48".into()), ..Default::default() };
        app.start(&start).unwrap();
        assert!(opening(&app), "read on its thread");
        assert!(app.ui.start_view.is_none(), "the shell's extent waits for the project being read");
        landed(&mut app, 60);
        assert_eq!(app.session.path.as_deref(), Some(std::path::Path::new(&path)), "{:?}", app.session.notices);
        assert!(!app.session.notices.iter().any(|n| n.text.contains("changed after")), "{:?}", app.session.notices);
        assert_eq!(app.session.undo_depth(), 0, "the shell's view isn't an edit to undo");
        assert_eq!(app.ui.start_view, Some([5.0, 45.0, 11.0, 48.0]), "fitted by the map view as it draws");
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.ui.start_with = crate::StartWith::File(dir.path().join("gone.rgis").display().to_string());
        app.start(&crate::Start::default()).unwrap();
        landed(&mut app, 60);
        assert!(app.session.path.is_none());
        assert!(app.session.notices.iter().any(|n| n.text.contains("didn't open")), "{:?}", app.session.notices);
    }

    /// The sample left by a start-up project that isn't one is on the Start-up basemap, as when it
    /// is read on the window; a project that opens keeps its own.
    #[test]
    fn a_start_up_project_that_fails_leaves_the_sample_on_the_chosen_basemap() {
        use rustgis_engine::map::Basemap;
        let dir = tempfile::tempdir().unwrap();
        let good = saved_project(dir.path(), "Towns")["path"].as_str().unwrap().to_string();
        let broken = dir.path().join("broken.rgis");
        std::fs::write(&broken, "not a project").unwrap();
        for off_frame in [true, false] {
            for (path, expected) in [(broken.display().to_string(), Basemap::Midnight), (good.clone(), Basemap::Paper)] {
                let mut app = RustGisApp::with_sample();
                app.reads_off_frame = off_frame;
                app.ui.start_with = crate::StartWith::File(path.clone());
                app.ui.start_basemap = Some((Basemap::Midnight, None));
                app.start(&crate::Start::default()).unwrap();
                landed(&mut app, 60);
                assert_eq!(app.session.path.is_some(), path == good, "{:?}", app.session.notices);
                assert_eq!(app.session.map().basemap, expected, "{path}, off the frame: {off_frame}");
                assert!(!app.session.dirty() && !app.session.can_undo());
            }
        }
    }

    /// Data asked for while a project is read to open goes into it once it opens; when the open
    /// doesn't land, it is said not added, and the open project is left as it was.
    #[test]
    fn data_asked_for_during_an_open_follows_it() {
        let dir = tempfile::tempdir().unwrap();
        let params = saved_project(dir.path(), "Towns");
        let data = dir.path().join("sites.csv");
        std::fs::write(&data, "name,lon,lat\nA,8.5,47.4\n").unwrap();
        let add = json!({"path": data.display().to_string()});
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run("project.open", params.clone()).unwrap();
        let held = app.run("layer.addData", add.clone()).unwrap();
        assert_eq!(held, json!({"waiting": 1, "afterOpen": true}));
        landed(&mut app, 60);
        assert_eq!(app.session.path.as_deref().map(|p| p.display().to_string()).as_deref(), params["path"].as_str());
        assert!(app.session.map().layer_by_name("sites").is_some(), "{:?}", app.session.notices);
        // An open that fails as it lands (not a project) adds nothing, and says so.
        let broken = dir.path().join("broken.rgis");
        std::fs::write(&broken, "not a project").unwrap();
        let layers = app.session.map().layers.len();
        app.run("project.open", json!({"path": broken.display().to_string()})).unwrap();
        app.run("layer.addData", add.clone()).unwrap();
        // A file whose layers are to be chosen (Add Data asks whether to link a GeoJSON file) is
        // dropped too: it was for the project that didn't open.
        let linked = dir.path().join("towns.geojson");
        std::fs::write(&linked, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        crate::layerchooser::add_file(&mut app, &linked.display().to_string()).unwrap();
        assert_eq!(app.ui.choosing.len(), 1);
        landed(&mut app, 60);
        assert_eq!(app.session.map().layers.len(), layers);
        assert!(app.ui.choosing.is_empty(), "the file asked for the project that didn't open isn't asked about");
        assert!(app.session.notices.iter().any(|n| n.text.starts_with("2 additions asked for")), "{:?}", app.session.notices);
        // Asked for during an open that another replaces: for that one, so not added to the other.
        let other = saved_project(dir.path(), "Other");
        app.run("project.open", params).unwrap();
        app.run("layer.addData", add.clone()).unwrap();
        let mark = app.session.notice_mark();
        app.run("project.open", other).unwrap();
        landed(&mut app, 60);
        assert_eq!(app.session.project.name, "Other");
        assert!(app.session.map().layer_by_name("sites").is_none(), "data asked for the open that was replaced");
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("wasn't added")), "{:?}", app.session.notices);
    }

    /// An open whose thread the system refuses isn't read on the window: it says so, and the open
    /// project stays.
    #[test]
    fn an_open_without_its_thread_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let params = saved_project(dir.path(), "Towns");
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.reads.fail_spawn = true;
        let opened = app.session.opened;
        let error = app.run("project.open", params).unwrap_err();
        assert!(error.contains("background worker could not start"), "{error}");
        assert_eq!(app.session.opened, opened);
        assert!(app.session.map().layer_by_name("Cities").is_some());
    }

    /// A second project asked for while the first is read opens instead of it, and the first says
    /// it was left; Cancel leaves the open project as it was.
    #[test]
    fn the_last_project_asked_for_opens_and_cancel_keeps_the_open_one() {
        let dir = tempfile::tempdir().unwrap();
        let first = saved_project(dir.path(), "First");
        let second = saved_project(dir.path(), "Second");
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run("project.open", first.clone()).unwrap();
        // A file it can't open is refused as it is asked, and leaves the open under way.
        let missing = dir.path().join("missing.rgis").display().to_string();
        assert!(app.run("project.open", json!({"path": missing})).is_err());
        // So is one it can't read (unless run as root, who reads any file).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = dir.path().join("locked.rgis");
            std::fs::write(&locked, "{}").unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::File::open(&locked).is_err() {
                assert!(app.run("project.open", json!({"path": locked.display().to_string()})).is_err());
            }
        }
        app.run("project.open", second).unwrap();
        landed(&mut app, 60);
        assert_eq!(app.session.project.name, "Second");
        assert!(app.session.notices.iter().any(|n| n.text.contains("another project was asked for")), "{:?}", app.session.notices);
        let opened = app.session.opened;
        app.run("project.open", first).unwrap();
        app.reads.cancel_for_tests();
        landed(&mut app, 60);
        assert_eq!((app.session.project.name.as_str(), app.session.opened), ("Second", opened));
        assert!(app.session.notices.iter().any(|n| n.text.contains("was cancelled")), "{:?}", app.session.notices);
    }

    /// A project written for the import tests below, with one GeoJSON layer.
    fn towns_project(dir: &std::path::Path) -> Value {
        let towns = json!({"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": {"name": "A"}, "geometry": {"type": "Point", "coordinates": [8.5, 47.4]}}]});
        std::fs::write(dir.join("towns.geojson"), towns.to_string()).unwrap();
        let path = dir.join("towns.qgs");
        std::fs::write(
            &path,
            r#"<qgis version="4.2.3"><title>Towns</title><layer-tree-group><layer-tree-layer id="Towns" checked="Qt::Checked"/>
            </layer-tree-group><projectlayers>
            <maplayer type="vector"><id>Towns</id><datasource>./towns.geojson</datasource><layername>Towns</layername><provider>ogr</provider></maplayer>
            </projectlayers></qgis>"#,
        )
        .unwrap();
        json!({"path": path.display().to_string()})
    }

    /// A project's import makes a map of its own (#3120): another map made active while it reads,
    /// or the map an import before it made, leaves it to land.
    #[test]
    fn a_qgis_import_lands_whichever_map_is_active() {
        let dir = tempfile::tempdir().unwrap();
        let params = towns_project(dir.path());
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("map.new", json!({"name": "Other"})).unwrap();
        app.session.project.active_map = 0;
        let maps = app.session.project.maps.len();
        app.reads_off_frame = true;
        assert_eq!(app.run_by_user("project.importQgis", params.clone()).unwrap()["started"], "Import QGIS Project");
        // The second waits behind the first, whose map is active when it starts.
        app.run_by_user("project.importQgis", params).unwrap();
        app.session.project.active_map = 1;
        landed(&mut app, 60);
        let names: Vec<_> = app.session.project.maps.iter().map(|m| m.name.as_str()).collect();
        let said: Vec<_> = app.session.notices.iter().map(|n| n.text.as_str()).collect();
        assert_eq!(names[maps..], ["Towns", "Towns2"], "{names:?} {said:?}");
        assert!(!app.session.notices.iter().any(|n| n.text.contains("was left")), "{:?}", app.session.notices);
    }

    /// A QGIS import cancelled while its file is read (its first part, on a thread of its own)
    /// adds nothing and says so; the next one lands.
    #[test]
    fn a_qgis_import_cancelled_while_its_file_is_read_adds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let params = towns_project(dir.path());
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let maps = app.session.project.maps.len();
        app.reads_off_frame = true;
        assert_eq!(app.run_by_user("project.importQgis", params.clone()).unwrap()["started"], "Import QGIS Project");
        app.reads.cancel_for_tests();
        landed(&mut app, 60);
        assert_eq!(app.session.project.maps.len(), maps);
        assert!(app.session.notices.iter().any(|n| n.text.contains("cancelled")), "{:?}", app.session.notices);
        app.run_by_user("project.importQgis", params).unwrap();
        landed(&mut app, 60);
        assert_eq!(app.session.project.maps.len(), maps + 1);
    }

    /// A QGIS import whose thread the system refuses is refused with it, not run on the window.
    #[test]
    fn a_qgis_import_whose_thread_wont_start_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let params = towns_project(dir.path());
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let maps = app.session.project.maps.len();
        app.reads_off_frame = true;
        app.reads.fail_spawn = true;
        let error = app.run_by_user("project.importQgis", params).unwrap_err();
        assert!(error.contains("worker could not start"), "{error}");
        assert_eq!(app.session.project.maps.len(), maps);
    }

    /// Import QGIS Style reads its file and its raster image and SVG markers' images on a thread first
    /// (#2620): the layer is styled when they have been read, with the notes the command gives.
    #[test]
    fn a_qgis_style_is_read_on_a_thread_before_it_lands() {
        use rustgis_engine::data::{Coord, Dataset, Geometry, GeometryType};
        let dir = tempfile::tempdir().unwrap();
        let picture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data/picture.png");
        let path = dir.path().join("pin.qml");
        std::fs::write(
            &path,
            format!(
                r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">
                <layer class="RasterMarker" enabled="1"><Option type="Map"><Option name="imageFile" value="{}"/><Option name="size" value="6"/>
                </Option></layer></symbol></symbols></renderer-v2></qgis>"#,
                picture.display()
            ),
        )
        .unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut ds = Dataset::new("towns", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        app.reads_off_frame = true;
        let params = json!({"layer": id, "path": path});
        assert_eq!(app.run_by_user("style.importQgis", params).unwrap()["started"], "Import QGIS Style");
        assert!(
            matches!(app.session.map().layer(id).unwrap().symbol(0).marker, rustgis_engine::map::Marker::Circle),
            "styled only once it has been read"
        );
        landed(&mut app, 60);
        assert!(matches!(app.session.map().layer(id).unwrap().symbol(0).marker, rustgis_engine::map::Marker::Picture(_)));
        app.run("edit.undo", Value::Null).unwrap();
        assert!(matches!(app.session.map().layer(id).unwrap().symbol(0).marker, rustgis_engine::map::Marker::Circle));
        // A clean style says nothing; one whose image isn't a PNG, JPEG or SVG says so once, on landing.
        let said = |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text.contains("isn't a PNG, JPEG or SVG")).count();
        assert_eq!(said(&app), 0);
        std::fs::write(dir.path().join("pin.gif"), b"GIF89a").unwrap();
        let gif = dir.path().join("gif.qml");
        let text = std::fs::read_to_string(&path).unwrap().replace(&picture.display().to_string(), "pin.gif");
        std::fs::write(&gif, text).unwrap();
        app.run_by_user("style.importQgis", json!({"layer": id, "path": gif})).unwrap();
        assert_eq!(said(&app), 0, "said on landing, not before");
        landed(&mut app, 60);
        assert_eq!(said(&app), 1);
    }

    /// Task steps cannot bypass the worker through direct or scripted table writes.
    #[test]
    fn a_task_refuses_table_writes_before_scanning_rows() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let csv = format!("n\n{}", "1\n".repeat(20_000));
        app.run("layer.addDataText", json!({"fileName": "records.csv", "text": csv})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.reads_off_frame = true;
        for (command, params) in [
            ("edit.calculateField", json!({"table": "records", "field": "n", "expression": "n + 1"})),
            ("edit.deleteField", json!({"table": "records", "field": "n"})),
            ("script.run", json!({"script": "edit.calculateField {\"table\":\"records\",\"field\":\"n\",\"expression\":\"n + 1\"}"})),
        ] {
            app.run("task.new", json!({"name": "Edit records", "steps": [{"title": "Write table", "command": command, "params": params}]}))
                .unwrap();
            let before = serde_json::to_value(&app.session.project.tables).unwrap();
            let depth = app.session.undo_depth();
            let error = app.run_by_user("task.run", json!({"task": "Edit records"})).unwrap_err();
            assert!(error.contains("run the table edit directly"), "{error}");
            assert_eq!(serde_json::to_value(&app.session.project.tables).unwrap(), before);
            assert_eq!(app.session.undo_depth(), depth);
            app.run("task.remove", json!({"task": "Edit records"})).unwrap();
        }
    }

    /// The actual app dispatch schedules a table calculation and installs it once with Undo.
    /// A cell edited while it runs prevents stale results from overwriting the new value.
    #[test]
    fn table_calculation_runs_off_frame_and_refuses_changed_input() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "calc.csv", "text": "n\n1\n2\n"})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.reads_off_frame = true;
        let p = json!({"table": "calc", "field": "n", "expression": "n / 2"});
        let depth = app.session.undo_depth();
        assert_eq!(app.run_by_user("edit.calculateField", p.clone()).unwrap()["started"], "Calculate Field");
        assert_eq!(app.session.undo_depth(), depth);
        assert_eq!(app.session.project.tables[0].dataset.value(0, 0).as_f64(), Some(1.0));
        landed(&mut app, 60);
        assert_eq!(app.session.project.tables[0].dataset.value(0, 0).as_f64(), Some(0.0));
        assert_eq!(app.session.undo_depth(), depth + 1);
        assert!(app.session.notices.iter().any(|n| n.text.contains("fraction")));
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(app.session.project.tables[0].dataset.value(0, 0).as_f64(), Some(1.0));
        app.run_by_user("edit.calculateField", p).unwrap();
        app.session.run("edit.setValue", &json!({"table": "calc", "row": 0, "field": "n", "value": 9})).unwrap();
        let depth = app.session.undo_depth();
        landed(&mut app, 60);
        assert_eq!(app.session.project.tables[0].dataset.value(0, 0).as_f64(), Some(9.0));
        assert_eq!(app.session.undo_depth(), depth);
        assert!(app.session.notices.iter().any(|n| n.text.contains("table changed")));
    }

    /// A task's and a notebook's tools are worked out off the window, and added when they land.
    #[test]
    fn a_task_and_a_notebook_run_off_the_window() {
        let mut app = RustGisApp::with_sample();
        let simulate = json!({"layer": "Countries", "count": 2});
        app.run("task.new", json!({"name": "Dots", "steps": [{"title": "Dots", "command": "analysis.simulate", "params": simulate}]}))
            .unwrap();
        app.run("notebook.new", json!({"name": "Dots"})).unwrap();
        app.run("notebook.addCell", json!({"source": format!("analysis.simulate {simulate}")})).unwrap();
        app.reads_off_frame = true;
        for (command, params, called) in [("task.run", json!({"task": "Dots"}), "Run Task"), ("notebook.run", Value::Null, "Run Cells")] {
            let layers = app.session.map().layers.len();
            assert_eq!(app.run(command, params).unwrap()["started"], called, "{command} finished synchronously");
            assert_eq!(app.session.map().layers.len(), layers, "{command}");
            landed(&mut app, 60);
            assert_eq!(app.session.map().layers.len(), layers + 1, "{command}: {:?}", app.session.notices);
        }
    }

    #[test]
    fn script_by_id_runs_in_background_and_lands_once() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.addDataText", json!({"fileName": "records.csv", "text": "n\n1\n2\n"})).unwrap();
        app.reads_off_frame = true;
        let depth = app.session.undo_depth();
        let params = json!({"script": "edit.addField {\"table\":\"records\",\"name\":\"result\",\"type\":\"long\"}"});
        assert_eq!(app.run("script.run", params).unwrap()["started"], "Run Script", "by-ID script finished synchronously");
        assert!(app.session.project.tables[0].dataset.field_index("result").is_none());
        assert_eq!(app.session.undo_depth(), depth);
        landed(&mut app, 60);
        assert!(app.session.project.tables[0].dataset.field_index("result").is_some());
        assert_eq!(app.session.undo_depth(), depth + 1);
        app.run("edit.undo", Value::Null).unwrap();
        assert!(app.session.project.tables[0].dataset.field_index("result").is_none());
        app.reads.fail_spawn = true;
        let params = json!({"script": "edit.addField {\"table\":\"records\",\"name\":\"result\"}"});
        assert!(app.run("script.run", params).unwrap_err().contains("worker could not start"));
        assert!(app.session.project.tables[0].dataset.field_index("result").is_none());
        let params = json!({"script": "gp.env {\"crs\":\"EPSG:3857\"}"});
        assert_eq!(app.run("script.run", params).unwrap()["ran"][0]["command"], "gp.env");
    }

    #[test]
    fn script_by_id_keeps_a_refused_prefix_inline() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("cities.geojson");
        let mut app = RustGisApp::with_sample();
        app.run("layer.addDataText", json!({"fileName": "records.csv", "text": "n\n1\n2\n"})).unwrap();
        app.reads_off_frame = true;
        let export = json!({"layer": "Cities", "path": output});
        let params = json!({"script": format!("share.exportLayer {export}\nedit.addField {{\"table\":\"records\",\"name\":\"result\",\"type\":\"long\"}}")});
        let depth = app.session.undo_depth();
        let mark = app.session.notice_mark();
        let before = app.session.log.entries().filter(|e| e.command == "script.run").count();
        assert!(reads::read_ahead(&mut app.session, "script.run", &params).err().unwrap().contains("separate scripts"));
        assert!(!output.exists());
        let reply = app.run("script.run", params).unwrap();
        let steps = reply["ran"].as_array().unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0]["command"], "share.exportLayer");
        assert_eq!(steps[1]["command"], "edit.addField");
        assert!(output.is_file());
        assert!(app.session.project.tables[0].dataset.field_index("result").is_some());
        assert_eq!(app.session.undo_depth(), depth + 1);
        assert_eq!(app.session.log.entries().filter(|e| e.command == "script.run").count(), before + 1);
        assert!(app.session.notices_since(mark).iter().all(|n| !n.error));
    }

    #[test]
    fn script_by_id_reports_a_landed_failure_once() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let mark = app.session.notice_mark();
        let depth = app.session.undo_depth();
        // A recordable first line makes this eligible for a worker even though the script fails.
        let params = json!({"script": "edit.addField {\"table\":\"missing-test-table\",\"name\":\"result\",\"type\":\"long\"}"});
        assert_eq!(app.run("script.run", params).expect("by-ID script reported its failure synchronously")["started"], "Run Script");
        landed(&mut app, 60);
        let errors: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.error).collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].command(), Some("script.run"));
        assert!(errors[0].text.contains("missing-test-table"), "{errors:?}");
        assert_eq!(app.session.undo_depth(), depth);
    }

    /// The Script pane dispatch prepares table writes off frame and lands them as one undo step.
    #[test]
    fn a_table_script_runs_off_frame() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "records.csv", "text": "n\n1\n2\n"})).unwrap();
        app.reads_off_frame = true;
        let before = serde_json::to_value(&app.session.project.tables).unwrap();
        let depth = app.session.undo_depth();
        let p = json!({"script": "edit.addField {\"table\":\"records\",\"name\":\"result\",\"type\":\"long\"}\nedit.enable {\"on\":true}\nedit.calculateField {\"table\":\"records\",\"field\":\"result\",\"expression\":\"n + 1\"}"});
        assert_eq!(run(&mut app, "script.run", p.clone()).unwrap()["started"], "Run Script");
        assert_eq!(serde_json::to_value(&app.session.project.tables).unwrap(), before);
        landed(&mut app, 60);
        let data = &app.session.project.tables[0].dataset;
        assert_eq!(data.value(1, data.field_index("result").unwrap()).as_f64(), Some(3.0));
        assert_eq!(app.session.undo_depth(), depth + 1);
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(serde_json::to_value(&app.session.project.tables).unwrap(), before);
        // A live edit invalidates the prepared script rather than rerunning its calculation.
        app.run("edit.enable", json!({"on": true})).unwrap();
        run(&mut app, "script.run", p.clone()).unwrap();
        app.session.run("edit.setValue", &json!({"table": "records", "row": 0, "field": "n", "value": 9})).unwrap();
        let current = (serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth());
        landed(&mut app, 60);
        assert_eq!((serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth()), current);
        assert!(app.session.notices.iter().any(|n| n.text.contains("table changed")));
        // An unsafe prefix is refused before the desktop script can reach a table write.
        let mixed = json!({"script": "project.new {}\nedit.addField {\"table\":\"records\",\"name\":\"extra\",\"type\":\"long\"}"});
        assert!(run(&mut app, "script.run", mixed).unwrap_err().contains("separate scripts"));
        assert_eq!((serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth()), current);
        app.reads.fail_spawn = true;
        assert!(run(&mut app, "script.run", p).unwrap_err().contains("worker could not start"));
        assert_eq!((serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth()), current);
    }

    /// A file-producing model before a table write must be refused before its file is written.
    #[test]
    fn a_table_script_refuses_a_file_model_before_any_live_line() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("model.pmtiles");
        let mut app = RustGisApp::with_sample();
        app.run("layer.addDataText", json!({"fileName": "records.csv", "text": "n\n1\n2\n"})).unwrap();
        app.run("model.new", json!({"name": "File", "steps": [{"tool": "vectorToPmtiles", "params": {"input": "Cities", "minZoom": 0, "maxZoom": 0, "output": output}}]})).unwrap();
        app.reads_off_frame = true;
        let before = (serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth());
        let p = json!({"script": "model.run {\"name\":\"File\"}\nedit.addField {\"table\":\"records\",\"name\":\"extra\"}"});
        let result = run(&mut app, "script.run", p);
        if result.is_ok() {
            landed(&mut app, 60);
        }
        assert!(!output.exists(), "the model must not write before a missing table result is refused");
        assert_eq!((serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth()), before);
        assert!(result.is_err() || app.session.notices.iter().any(|n| n.text.contains("separate scripts")));
    }

    /// A failed worker start refuses every registered table write without installing or undoing data.
    #[test]
    fn a_table_worker_failure_does_not_run_on_the_frame() {
        for (command, p) in [
            ("edit.setValue", json!({"table": "records", "row": 0, "field": "n", "value": 9})),
            ("edit.addFeature", json!({"table": "records", "attributes": {"n": 3}})),
            ("edit.addField", json!({"table": "records", "name": "extra", "type": "text"})),
            ("edit.deleteField", json!({"table": "records", "field": "day"})),
            ("edit.convertField", json!({"table": "records", "field": "day", "type": "date"})),
            ("edit.calculateField", json!({"table": "records", "field": "n", "expression": "n + 1"})),
            ("edit.delete", json!({"table": "records", "rows": [0]})),
        ] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.run("layer.addDataText", json!({"fileName": "records.csv", "text": "n,day\n1,2026-01-01\n2,2026-01-02\n"})).unwrap();
            app.run("edit.enable", json!({"on": true})).unwrap();
            app.reads_off_frame = true;
            app.reads.fail_spawn = true;
            let before = (serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth());
            let error = app.run_by_user(command, p).unwrap_err();
            assert!(error.contains("worker could not start"), "{command}: {error}");
            assert_eq!((serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth()), before, "{command}");
            assert!(!showing(&app));
        }
    }

    /// Waiting writes consume their predecessor's output, with one undo step per command.
    #[test]
    fn queued_table_writes_land_in_order() {
        let fixture = || {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.run("layer.addDataText", json!({"fileName": "records.csv", "text": "n\n1\n2\n"})).unwrap();
            app.run("edit.enable", json!({"on": true})).unwrap();
            app
        };
        let (mut app, mut expected) = (fixture(), fixture());
        app.reads_off_frame = true;
        let before = serde_json::to_value(&app.session.project.tables).unwrap();
        let depth = app.session.undo_depth();
        let commands = [
            ("edit.addFeature", json!({"table": "records", "attributes": {"n": 3}})),
            ("edit.addFeature", json!({"table": "records", "attributes": {"n": 4}})),
            ("edit.setValue", json!({"table": "records", "row": 3, "field": "n", "value": 9})),
            ("edit.addField", json!({"table": "records", "name": "extra", "type": "long"})),
            ("edit.calculateField", json!({"table": "records", "field": "extra", "expression": "n + 1"})),
        ];
        for (i, (command, p)) in commands.iter().enumerate() {
            expected.session.run(command, p).unwrap();
            let answer = app.run_by_user(command, p.clone()).unwrap();
            if i == 0 {
                assert!(answer.get("started").is_some());
            } else {
                assert_eq!(answer["waiting"], i);
            }
        }
        landed(&mut app, 60);
        assert_eq!(
            serde_json::to_value(&app.session.project.tables).unwrap(),
            serde_json::to_value(&expected.session.project.tables).unwrap()
        );
        assert_eq!(app.session.undo_depth(), depth + commands.len());
        assert!(app.session.notices.is_empty(), "{:?}", app.session.notices);
        for _ in commands {
            app.run("edit.undo", Value::Null).unwrap();
        }
        assert_eq!(serde_json::to_value(&app.session.project.tables).unwrap(), before);
        // Refreshing input must not retarget a waiting command, even if put_table keeps its id.
        for keeps_id in [false, true] {
            let mut app = fixture();
            app.reads_off_frame = true;
            let p = json!({"table": "records", "attributes": {"n": 3}});
            app.run_by_user("edit.addFeature", p.clone()).unwrap();
            app.run_by_user("edit.addFeature", p).unwrap();
            if keeps_id {
                let mut data = app.session.project.tables[0].dataset.clone();
                data.features.set_value(0, 0, rustgis_engine::data::Value::Int(7));
                app.session.project.put_table(data);
            } else {
                app.session.run("table.remove", &json!({"table": "records"})).unwrap();
                app.session.run("layer.addDataText", &json!({"fileName": "records.csv", "text": "n\n7\n"})).unwrap();
            }
            let replacement = (serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth());
            landed(&mut app, 60);
            assert_eq!((serde_json::to_value(&app.session.project.tables).unwrap(), app.session.undo_depth()), replacement);
            assert!(app.session.notices.iter().any(|n| n.text.contains("table changed while the edit was waiting")));
        }
    }

    /// While a write to a standalone table is under way or waiting, its rows can't be deleted by
    /// the numbers picked on screen: once the write lands, they would name other records. A
    /// second Delete is refused with the reason until then, whether the write names the table by
    /// id or by name, in any of the forms the engine finds it by (another case, an id with spaces);
    /// another table's rows can still be deleted.
    #[test]
    fn a_tables_rows_are_not_deleted_again_while_its_last_write_lands() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let added = app.run("layer.addDataText", json!({"fileName": "records.csv", "text": "n\n1\n2\n3\n4\n5\n"})).unwrap();
        let other = app.run("layer.addDataText", json!({"fileName": "others.csv", "text": "n\n7\n"})).unwrap();
        let (table, other) = (added["id"].as_u64().unwrap() as u32, other["id"].as_u64().unwrap() as u32);
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.reads_off_frame = true;
        let column = |app: &RustGisApp| -> Vec<String> {
            let t = &app.session.project.table(table).unwrap().dataset;
            (0..t.features.len()).map(|r| t.value(r, 0).to_string()).collect()
        };
        let spaced = format!(" {table} ");
        for named in [json!(table), json!("records"), json!("RECORDS"), json!(spaced)] {
            assert!(crate::table::rows_moving(&app, table).is_none());
            assert!(app.run_by_user("edit.delete", json!({"table": named, "rows": [0]})).unwrap().get("started").is_some());
            assert!(crate::table::rows_moving(&app, table).is_some(), "the first delete hasn't landed: {named}");
            assert!(crate::table::rows_moving(&app, other).is_none(), "another table isn't waiting for it");
            // A key bound to delete given rows waits too, whether it names the table by id or name.
            for bound in [
                json!({"table": table, "rows": [0]}),
                json!({"table": "records", "rows": [0]}),
                json!({"table": "RECORDS", "rows": [0]}),
                json!({"table": spaced, "rows": [0]}),
            ] {
                assert!(crate::table::targeted_delete_refusal(&mut app, &bound).is_some(), "{bound} while {named} lands");
            }
            assert!(crate::table::targeted_delete_refusal(&mut app, &json!({"table": other, "rows": [0]})).is_none());
            landed(&mut app, 60);
            assert!(crate::table::rows_moving(&app, table).is_none(), "landed: {named}");
            assert!(crate::table::targeted_delete_refusal(&mut app, &json!({"table": table, "rows": [0]})).is_none());
        }
        assert_eq!(column(&app), ["5"]);
    }

    /// Landing rechecks the current editing setting before installing any queued row edit.
    #[test]
    fn table_row_writes_are_refused_if_editing_is_turned_off_before_landing() {
        for (command, p) in [
            ("edit.setValue", json!({"table": "records", "row": 0, "field": "n", "value": 9})),
            ("edit.addFeature", json!({"table": "records", "attributes": {"n": 3}})),
            ("edit.calculateField", json!({"table": "records", "field": "n", "expression": "n + 1"})),
            ("edit.delete", json!({"table": "records", "rows": [1]})),
        ] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.run("layer.addDataText", json!({"fileName": "records.csv", "text": "n\n1\n2\n"})).unwrap();
            app.run("edit.enable", json!({"on": true})).unwrap();
            app.reads_off_frame = true;
            let before = serde_json::to_value(&app.session.project.tables).unwrap();
            assert!(app.run_by_user(command, p).unwrap().get("started").is_some(), "{command}");
            app.run("edit.enable", json!({"on": false})).unwrap();
            let depth = app.session.undo_depth();
            let mark = app.session.notice_mark();
            landed(&mut app, 60);
            assert_eq!(serde_json::to_value(&app.session.project.tables).unwrap(), before, "{command}");
            assert_eq!(app.session.undo_depth(), depth, "{command}");
            assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("editing is turned off")), "{command}");
        }
    }

    /// Every table write uses the actual app worker path and lands the same fields, rows and
    /// notices as synchronous dispatch, as one undo step. Field edits still work with editing off.
    #[test]
    fn table_writes_run_off_frame_with_undo_and_notices() {
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as Attr};
        let fixture = || {
            let mut data =
                Dataset::new("records", GeometryType::None, vec![Field::new("n", FieldType::Integer), Field::new("day", FieldType::Text)]);
            data.push(None, vec![Attr::Int(1), Attr::Text("2026-01-02".into())]);
            data.push(None, vec![Attr::Int(2), Attr::Text("bad date".into())]);
            let mut project = rustgis_engine::Project::default();
            project.add_table(data);
            RustGisApp::new(rustgis_engine::Session::new(project))
        };
        for (command, p, editing) in [
            ("edit.setValue", json!({"table": "records", "row": 0, "field": "n", "value": 9.5}), true),
            ("edit.addFeature", json!({"table": "records", "attributes": {"n": 3}}), true),
            ("edit.addField", json!({"table": "records", "name": "extra", "type": "text"}), false),
            ("edit.deleteField", json!({"table": "records", "field": "day"}), false),
            ("edit.convertField", json!({"table": "records", "field": "day", "type": "date"}), false),
            ("edit.calculateField", json!({"table": "records", "field": "n", "expression": "n / 2"}), true),
            ("edit.delete", json!({"table": "records", "rows": [1, 0]}), true),
        ] {
            let (mut app, mut expected) = (fixture(), fixture());
            for app in [&mut app, &mut expected] {
                app.run("edit.enable", json!({"on": editing})).unwrap();
            }
            let before = serde_json::to_value(&app.session.project.tables).unwrap();
            let depth = app.session.undo_depth();
            expected.session.run(command, &p).unwrap();
            app.reads_off_frame = true;
            assert!(app.run_by_user(command, p).unwrap().get("started").is_some(), "{command}");
            assert_eq!(serde_json::to_value(&app.session.project.tables).unwrap(), before, "not installed on this frame: {command}");
            landed(&mut app, 60);
            assert_eq!(
                serde_json::to_value(&app.session.project.tables).unwrap(),
                serde_json::to_value(&expected.session.project.tables).unwrap(),
                "{command}"
            );
            assert_eq!(app.session.notices, expected.session.notices, "{command}");
            assert_eq!(app.session.undo_depth(), depth + 1, "{command}");
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(serde_json::to_value(&app.session.project.tables).unwrap(), before, "{command}");
        }
    }

    /// Source File State hashes the file on a thread of its own and says what it found once
    /// it lands: Command Search shows no answer.
    #[test]
    fn a_source_file_state_check_runs_on_a_thread_and_says_what_it_found() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("places.geojson");
        publish_point(&path, 1.0);
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.run("layer.addData", json!({"path": path})).unwrap()["layer"].as_u64().unwrap();
        app.reads_off_frame = true;
        let mark = app.session.notice_mark();
        assert_eq!(app.run_by_user("source.syncState", json!({"layer": id})).unwrap()["started"], "Source File State");
        landed(&mut app, 60);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t == "places is in step with places.geojson"), "{said:?}");
    }

    #[test]
    fn relay_statistics_use_a_field_index_not_an_archive_index_while_queued() {
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};
        use std::io::{BufRead, BufReader};
        let dir = tempfile::tempdir().unwrap();
        let tiles = dir.path().join("context.pmtiles");
        archive(&tiles, "Context");
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("map.addTiles", json!({"url":tiles,"name":"Context","overlay":true})).unwrap();
        let mut ds = Dataset::new("numbers", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for n in [1, 2, 3] {
            ds.push(None, vec![V::Int(n)]);
        }
        let layer = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        app.reads_off_frame = true;
        app.run("table.statistics", json!({"layer":layer,"index":0})).unwrap();
        let (relay, _grant, client, ahead) = paused_relay(&mut app, relay_command(1, "table.statistics", json!({"layer":layer,"index":0})));
        admitted(&mut app, ahead, relay.clone());
        assert_eq!(app.reads.waiting.len(), 1);
        // The column index happens to match this unrelated tile archive's index. Removing the
        // archive while the count waits must not invalidate the column statistics request.
        app.session.map_mut().tiles.clear();
        landed(&mut app, 60);
        let mut text = String::new();
        BufReader::new(client).read_line(&mut text).unwrap();
        let answer: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains("\"sum\":6"), "{answer}");
        relay.stop();
    }

    /// The real pane button owns the final ranking, not the read queue's admission receipt.
    #[test]
    fn similar_pane_receives_success_failure_and_cancellation() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        for outcome in ["success", "error", "cancel", "spawn", "newer", "layer", "workflow", "reopen", "closed", "error_layer"] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let mut ds = Dataset::new("numbers", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
            for n in [0, 2, 10] {
                ds.push(
                    Some(Geometry::Point(rustgis_engine::geom::Coord::new(n as f64, n as f64))),
                    vec![if n == 0 && matches!(outcome, "error" | "error_layer") { V::Null } else { V::Int(n) }],
                );
            }
            let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds.clone());
            ds.name = "other".into();
            rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
            app.session.map_mut().layer_mut(id).unwrap().selection = vec![0];
            app.reads_off_frame = true;
            app.reads.fail_spawn = outcome == "spawn";
            if outcome == "workflow" {
                crate::analysispane::run_elsewhere(
                    &mut app,
                    "interpolate",
                    "analysis.interpolate",
                    // "numbers" has one feature selected, too few to interpolate from.
                    json!({"layer":"other","field":"n","cellSize":2}),
                );
                assert!(app.workflow.job.is_some(), "the raster workflow is pending before Similar starts");
            }
            app.run("ui.pane.workflows", json!({"section":"similar"})).unwrap();
            app.workflow.layer = "numbers".into();
            // Pause only the frame's completion pass until the button and queue ownership have
            // been inspected; draw the owning pane first, then use the real app frame's
            // completion hook below.
            let allow_landing = std::rc::Rc::new(std::cell::Cell::new(false));
            let allow = allow_landing.clone();
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(1000).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    if allow.get() {
                        app.logic(ui.ctx());
                        app.ui(ui);
                    } else {
                        crate::analysispane::workflows(app, ui, &Tokens::light());
                    }
                },
                app,
            );
            if outcome == "workflow" {
                // This deliberately held background job shows a spinner until we land it.
                for _ in 0..4 {
                    h.step();
                }
            } else {
                h.run();
            }
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Find Similar").click();
            for _ in 0..4 {
                h.step();
            }
            assert_eq!(showing(h.state()), outcome != "spawn", "{outcome}: worker admission");
            assert!(h.state().workflow.result.is_none(), "a receipt is not a ranking");
            if outcome == "reopen" {
                h.state_mut().run("ui.pane.workflows", json!({"section":"similar"})).unwrap();
            } else if outcome == "closed" {
                h.state_mut().run("ui.pane.workflows", json!({})).unwrap();
                assert_ne!(h.state().ui.right, Some(crate::RightPane::Workflows));
            }
            match outcome {
                "workflow" => {
                    let end = std::time::Instant::now() + Duration::from_secs(60);
                    while crate::analysispane::land_job(h.state_mut()) {
                        assert!(std::time::Instant::now() < end, "the raster workflow never landed");
                        std::thread::sleep(Duration::from_millis(5)); // test-wait: the real raster completion lands while Similar remains pending
                    }
                    assert!(h.state().session.map().layers.iter().any(|l| l.is_raster()));
                    assert!(h.state().workflow.result.is_none(), "another section cannot show its result in the Similar pane");
                }
                "cancel" => h.state().reads.cancel_for_tests(),
                "layer" | "error_layer" => {
                    h.state_mut().workflow.layer = "other".into();
                    h.state_mut().workflow.result = Some(json!({"kept":"other layer"}));
                }
                "newer" => {
                    // The older completion cannot erase the newer pending state or show its
                    // ranking. Keep the worker slots deterministic without timing the scan.
                    let end = std::time::Instant::now() + Duration::from_secs(60);
                    while !h.state().reads.read_finished_for_tests() {
                        assert!(std::time::Instant::now() < end);
                        std::thread::sleep(Duration::from_millis(5)); // test-wait: completion slot before testing queued pane ownership
                    }
                    h.get_by_role_and_label(egui::accesskit::Role::Button, "Find Similar").click();
                    for _ in 0..4 {
                        h.step();
                    }
                    assert_eq!(h.state().reads.waiting.len(), 1);
                    land(h.state_mut());
                    assert!(h.state().workflow.result.is_none(), "older ranking cannot replace the newer pending request");
                    h.state().reads.cancel_for_tests();
                }
                _ => {}
            }
            allow_landing.set(true);
            let end = std::time::Instant::now() + Duration::from_secs(60);
            while showing(h.state()) || !h.state().reads.waiting.is_empty() {
                assert!(std::time::Instant::now() < end, "{outcome}: pane read never landed");
                h.step();
                std::thread::sleep(Duration::from_millis(5)); // test-wait: worker completion delivered by the real app frame
            }
            if outcome == "closed" {
                assert!(h.state().workflow.result.is_some(), "closing the pane keeps its completed ranking for reopening");
                h.state_mut().run("ui.pane.workflows", json!({"section":"similar"})).unwrap();
                h.step();
            }
            // Completion used the full app frame above. Inspect the actual pane alone so its
            // diagnostic cannot be confused with the same text in another app surface.
            allow_landing.set(false);
            h.step();
            h.run();
            match outcome {
                "success" | "workflow" | "reopen" | "closed" => {
                    let answer = h.state().workflow.result.as_ref().expect("the pane shows the completed ranking");
                    assert_eq!(answer["similar"].as_array().unwrap().len(), 2);
                    assert!(answer["similar"][0]["distance"].is_number());
                    assert!(h.query_by_label_contains("distance").is_some(), "the ranking is drawn in the pane");
                    assert!(h.state().workflow.error.is_none());
                    if outcome == "success" {
                        let answer = h.state().workflow.result.clone();
                        h.step();
                        assert_eq!(h.state().workflow.result, answer, "an unchanged layer keeps its ranking");
                        h.state_mut().run("layer.remove", json!({"layer":id})).unwrap();
                        h.step();
                        assert_eq!(h.state().workflow.layer, "other");
                        assert!(h.state().workflow.result.is_none() && h.state().workflow.error.is_none());
                        assert!(h.query_by_label_contains("distance").is_none(), "a fallback layer cannot show the removed layer's rows");
                    }
                }
                "error" => {
                    assert!(h.state().workflow.result.is_none());
                    assert!(h.state().workflow.error.as_deref().is_some_and(|e| e.contains("reference row")));
                    assert!(
                        h.query_by_role_and_label(egui::accesskit::Role::Label, h.state().workflow.error.as_deref().unwrap()).is_some()
                    );
                }
                "spawn" => {
                    assert!(h.state().workflow.result.is_none());
                    assert!(h.state().workflow.error.as_deref().is_some_and(|e| e.contains("background worker could not start")));
                    assert!(
                        h.query_by_role_and_label(egui::accesskit::Role::Label, h.state().workflow.error.as_deref().unwrap()).is_some()
                    );
                }
                "cancel" | "newer" => {
                    assert!(h.state().workflow.result.is_none());
                    assert!(h.state().workflow.error.as_deref().is_some_and(|e| e.contains("cancelled")));
                    assert!(
                        h.query_by_role_and_label(egui::accesskit::Role::Label, h.state().workflow.error.as_deref().unwrap()).is_some()
                    );
                }
                "layer" | "error_layer" => {
                    if outcome == "error_layer" {
                        assert_eq!(h.state().session.notices.iter().filter(|n| n.error && n.text.contains("reference row")).count(), 1);
                    }
                    assert_eq!(h.state().workflow.result, Some(json!({"kept":"other layer"})));
                    assert!(h.state().workflow.error.is_none());
                }
                _ => panic!("unexpected Similar pane scenario"),
            }
        }
    }

    /// UI and direct relay Similar requests defer selection until the worker lands; a failed
    /// worker spawn must refuse rather than compute synchronously on the window thread.
    #[test]
    fn similarity_uses_the_read_queue_for_ui_and_relay() {
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};
        use std::io::{BufRead, BufReader};
        for relay_call in [false, true] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let mut ds = Dataset::new("numbers", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
            for n in [0, 2, 10] {
                ds.push(None, vec![V::Int(n)]);
            }
            let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
            let l = app.session.map_mut().layer_mut(id).unwrap();
            l.selection = vec![0];
            l.definition_query = Some("n >= 2".into());
            app.reads_off_frame = true;
            let p = json!({"layer":id,"fields":["n"],"count":2});
            let relay = if relay_call {
                let (relay, grant, client, ahead) = paused_relay(&mut app, relay_command(1, "data.similar", p.clone()));
                admitted(&mut app, ahead, relay.clone());
                Some((relay, grant, client))
            } else {
                assert_eq!(app.run("data.similar", p.clone()).unwrap()["started"], "Find Similar");
                None
            };
            assert_eq!(app.session.map().layer(id).unwrap().selection, vec![0]);
            landed(&mut app, 60);
            assert_eq!(app.session.map().layer(id).unwrap().selection, vec![1, 2]);
            if let Some((relay, _grant, client)) = relay {
                let mut text = String::new();
                BufReader::new(client).read_line(&mut text).unwrap();
                let answer: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(answer["result"]["isError"], false, "{answer}");
                assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains("similar"));
                relay.stop();
            }
            app.reads.fail_spawn = true;
            let before = app.session.map().layer(id).unwrap().selection.clone();
            assert!(app.run("data.similar", p).unwrap_err().contains("background worker could not start"));
            assert_eq!(app.session.map().layer(id).unwrap().selection, before);
        }
    }

    /// Earth Engine is asked off the window's thread, with the read queue's progress and Cancel, for
    /// the interface and an attached agent alike, and never here when no thread starts. Signed out,
    /// the worker says so before any request.
    #[test]
    fn earth_engine_is_asked_on_the_read_queue_for_ui_and_relay() {
        use std::io::{BufRead, BufReader};
        let p = json!({"expression": {"result": "0", "values": {"0": {"constantValue": 1}}}});
        let said = "sign in to Earth Engine first (ee.signIn)";
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let cannot_start = |app: &mut RustGisApp| {
            assert!(app.run_by_user("ui.taskRecord", Value::Null).unwrap_err().contains("Earth Engine request"));
            assert!(app.ws.recording.is_none());
        };
        assert_eq!(app.run("ee.add", p.clone()).unwrap(), json!({"started": "Add Earth Engine Layer"}));
        cannot_start(&mut app);
        landed(&mut app, 60);
        assert!(app.session.notices.iter().any(|n| n.error && n.text.contains(said)), "{:?}", app.session.notices);

        let (relay, _grant, client, ahead) = paused_relay(&mut app, relay_command(1, "ee.add", p.clone()));
        admitted(&mut app, ahead, relay.clone());
        landed(&mut app, 60);
        let mut text = String::new();
        BufReader::new(client).read_line(&mut text).unwrap();
        assert!(text.contains(said), "{text}");
        relay.stop();

        // Refused at once, not queued to be tried again later on the window's thread.
        let refused = app.run("ee.add", json!({"asset": "A/b", "bbox": [170, 0, -170, 10], "cellSize": 1})).unwrap_err();
        assert!(refused.contains("bbox") && !crate::readjob::busy(&app), "{refused}");

        let mark = app.session.notice_mark();
        let composite = json!({"collection": "MODIS/061/MOD11A1", "start": "2026-06-01", "end": "2026-09-01"});
        assert_eq!(app.run_by_user("ee.composite", composite).unwrap(), json!({"started": "Add Earth Engine Composite"}));
        cannot_start(&mut app);
        landed(&mut app, 60);
        assert!(app.session.notices_since(mark).iter().any(|n| n.error && n.text.contains(said)));
        // Command Search gives no parameters: the map's only layer is renewed.
        let mut tile = rustgis_engine::map::TileLayer::new(
            "A",
            rustgis_engine::map::TileKind::Raster,
            "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/m/tiles/{z}/{x}/{y}",
        );
        tile.earth_engine =
            Some(std::sync::Arc::new(rustgis_engine::map::tiles::EarthEngineSource { asset: Some("A/b".into()), ..Default::default() }));
        app.session.map_mut().tiles = vec![tile];
        let before = app.session.notices.iter().filter(|n| n.text.contains(said)).count();
        assert_eq!(app.run_by_user("ee.renew", Value::Null).unwrap(), json!({"started": "Renew Earth Engine Layer"}));
        cannot_start(&mut app);
        landed(&mut app, 60);
        assert_eq!(app.session.notices.iter().filter(|n| n.text.contains(said)).count(), before + 1);

        app.reads.fail_spawn = true;
        assert!(app.run("ee.add", p).unwrap_err().contains("background worker could not start"));
        assert_eq!(app.run_by_user("ui.taskRecord", Value::Null).unwrap()["recording"], true);
    }

    /// UI and direct relay routing requests run off the window thread, handle queued back-to-back
    /// requests safely, and refuse when the background worker cannot start.
    #[test]
    fn routing_uses_the_read_queue_for_ui_and_relay_and_handles_concurrent_requests() {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        use rustgis_engine::geom::Coord;
        use std::io::{BufRead, BufReader};
        for relay_call in [false, true] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.1, 0.0)]])), vec![]);
            let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
            let before = app.session.map().layers.len();
            app.reads_off_frame = true;
            let p1 = json!({"layer": id, "from": [0.0, 0.0], "to": [0.05, 0.0], "snapDistance": 100.0, "name": "R1"});
            let p2 = json!({"layer": id, "from": [0.05, 0.0], "to": [0.1, 0.0], "snapDistance": 100.0, "name": "R2"});
            let relay = if relay_call {
                let (relay, grant, client, ahead) = paused_relay(&mut app, relay_command(1, "analysis.route", p1.clone()));
                admitted(&mut app, ahead, relay.clone());
                Some((relay, grant, client))
            } else {
                assert_eq!(app.run("analysis.route", p1.clone()).unwrap()["started"], "Network Analysis");
                // Starting a second route while the first runs queues safely.
                let second = app.run("analysis.route", p2).unwrap();
                assert!(second["waiting"].is_u64() || second["started"].is_string(), "{second}");
                None
            };
            assert_eq!(app.session.map().layers.len(), before, "route must not land synchronously");
            let undo_before = app.session.undo_depth();
            landed(&mut app, 60);
            if let Some((relay, _grant, client)) = relay {
                assert_eq!(app.session.map().layers.len(), before + 1);
                assert_eq!(app.session.undo_depth(), undo_before + 1);
                let mut text = String::new();
                BufReader::new(client).read_line(&mut text).unwrap();
                let answer: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(answer["result"]["isError"], false, "{answer}");
                assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains("lengthKm"));
                relay.stop();
            } else {
                assert_eq!(app.session.map().layers.len(), before + 2, "both queued routes land cleanly");
                assert_eq!(app.session.undo_depth(), undo_before + 2);
                app.run("edit.undo", json!({})).unwrap();
                assert_eq!(app.session.map().layers.len(), before + 1);
            }
            app.reads.fail_spawn = true;
            let count = app.session.map().layers.len();
            assert!(app.run("analysis.route", p1).unwrap_err().contains("background worker could not start"));
            assert_eq!(app.session.map().layers.len(), count);
        }
        // Landing a mutating route read preserves the cached map key so mapview redraws off-thread
        // on the next frame rather than forcing a synchronous redraw on the UI thread (#4801).
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.1, 0.0)]])), vec![]);
        let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        app.reads_off_frame = true;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(640.0, 480.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        assert!(!h.state().map.drawing(), "initial map frame is settled before routing");
        let p = json!({"layer": id, "from": [0.0, 0.0], "to": [0.1, 0.0], "snapDistance": 100.0, "name": "R_ui"});
        assert_eq!(h.state_mut().run("analysis.route", p).unwrap()["started"], "Network Analysis");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while busy(h.state()) {
            assert!(std::time::Instant::now() < end, "route never landed");
            land(h.state_mut());
            if !busy(h.state()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: wait for background route worker
        }
        assert!(h.state().session.map().layer_by_name("R_ui").is_some());
        h.step();
        assert!(h.state().map.drawing(), "landing a route triggers an off-thread map redraw");
    }

    /// Simulation asked for over MCP is made on the read queue and answered once its points are
    /// added, as one Undo step (#5622).
    #[test]
    fn simulation_uses_the_read_queue_for_relay() {
        use std::io::{BufRead, BufReader};
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let (layers, undo) = (app.session.map().layers.len(), app.session.undo_depth());
        let asked = json!({"layer": "Countries", "count": 1, "name": "Dots"});
        let (relay, _grant, client, ahead) = paused_relay(&mut app, relay_command(1, "analysis.simulate", asked));
        admitted(&mut app, ahead, relay.clone());
        assert_eq!(app.session.map().layers.len(), layers, "nothing is added before it lands");
        landed(&mut app, 60);
        assert_eq!((app.session.map().layers.len(), app.session.undo_depth()), (layers + 1, undo + 1));
        let mut text = String::new();
        BufReader::new(client).read_line(&mut text).unwrap();
        let answer: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains("points"), "{answer}");
        relay.stop();
    }

    /// Topology's worker is used by both UI and scoped relay paths, with no inline spawn fallback.
    #[test]
    fn topology_uses_the_read_queue_for_ui_and_relay() {
        use std::io::{BufRead, BufReader};
        for relay_call in [false, true] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let mut ds = rustgis_engine::data::Dataset::new("points", rustgis_engine::data::GeometryType::Point, vec![]);
            ds.push(Some(rustgis_engine::data::Geometry::Point(rustgis_engine::geom::Coord::new(1.0, 2.0))), vec![]);
            rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
            app.run("topology.rules", json!({"add":{"rule":"mustNotSelfIntersect","layer":"points"}})).unwrap();
            app.reads_off_frame = true;
            let p = json!({});
            let relay = if relay_call {
                let (relay, grant, client, ahead) = paused_relay(&mut app, relay_command(1, "topology.validate", p.clone()));
                admitted(&mut app, ahead, relay.clone());
                Some((relay, grant, client))
            } else {
                assert_eq!(app.run("topology.validate", p.clone()).unwrap()["started"], "Error Inspector");
                None
            };
            landed(&mut app, 60);
            if let Some((relay, _grant, client)) = relay {
                let mut text = String::new();
                BufReader::new(client).read_line(&mut text).unwrap();
                let answer: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(answer["result"]["isError"], false, "{answer}");
                assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains("errors"));
                relay.stop();
            }
            app.reads.fail_spawn = true;
            assert!(app.run("topology.validate", p).unwrap_err().contains("background worker could not start"));
        }
    }

    /// Statistics… counts the column on a thread of its own and keeps the answer for its window
    /// once it lands; a layer changed meanwhile is left, and nothing is kept.
    #[test]
    fn column_statistics_are_counted_on_a_thread_and_kept_for_the_window() {
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut ds = Dataset::new("big", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in [9_007_199_254_740_993_i64, 1, 2] {
            ds.push(None, vec![V::Int(i)]);
        }
        let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        app.session.table_layer = Some(id);
        app.reads_off_frame = true;
        let asked = json!({"layer": id, "field": "n", "index": 0});
        assert_eq!(app.run("table.statistics", asked.clone()).unwrap()["started"], "Column Statistics");
        assert!(app.table_stats_kept().is_none(), "nothing shown before it lands");
        landed(&mut app, 60);
        let kept = app.table_stats_kept().expect("kept once landed");
        assert_eq!(kept["sum"], 9_007_199_254_740_996_i64, "exact, not rounded");
        // The layer edited while it counts: left for the user to ask again.
        app.session.table_layer = Some(id);
        assert_eq!(app.run("table.statistics", asked).unwrap()["started"], "Column Statistics");
        app.session
            .run("edit.addFeature", &json!({"layer": id, "geometry": {"type": "Point", "coordinates": [1.0, 2.0]}, "attributes": {"n": 5}}))
            .unwrap();
        let mark = app.session.notice_mark();
        landed(&mut app, 60);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("changed while") || t.contains("left")), "{said:?}");
    }

    /// The desktop's Add Data reads a Shapefile (in a coordinate system given, as Import
    /// Shapefile asks) and a GeoJSON with `"stream": false` on a thread of its own, recording the
    /// file with the read.
    #[test]
    fn whole_files_are_read_and_recorded_on_a_thread() {
        let dir = tempfile::tempdir().unwrap();
        let geojson = dir.path().join("places.geojson");
        publish_point(&geojson, 1.0);
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("layer.addData", json!({"path": geojson, "name": "seed"})).unwrap();
        let shp = dir.path().join("towns.shp");
        app.run("share.exportLayer", json!({"layer": "seed", "path": shp})).unwrap();
        app.reads_off_frame = true;
        for (p, name) in [
            (json!({"path": shp, "crs": "EPSG:4326", "name": "towns"}), "towns"),
            // Another system than the file's: the rows recorded are the rows as read in it.
            (json!({"path": shp, "crs": "EPSG:3857", "name": "projected"}), "projected"),
            (json!({"path": geojson, "stream": false, "name": "whole"}), "whole"),
        ] {
            assert_eq!(run(&mut app, "layer.addData", p).unwrap()["started"], "Add Data", "{name}");
            landed(&mut app, 60);
            let id = app.session.map().layer_by_name(name).unwrap().id;
            assert!(app.session.map().layer(id).unwrap().synced.is_some(), "{name}");
            if name == "projected" {
                assert_eq!(app.session.map().layer(id).unwrap().dataset.crs, rustgis_engine::data::raster::Crs::parse("EPSG:3857").ok());
            }
            app.reads_off_frame = false;
            assert_eq!(app.run("source.syncState", json!({"layer": id})).unwrap()["state"], "inSync", "{name}");
            app.reads_off_frame = true;
        }
    }

    fn reload_fixture() -> (tempfile::TempDir, RustGisApp, u32, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamed.geojson");
        publish_point(&path, 1.0);
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.run("layer.addData", json!({"path": path, "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
        app.reads_off_frame = true;
        (dir, app, id, path)
    }

    fn publish_point(path: &std::path::Path, x: f64) {
        std::fs::write(
            path,
            json!({
                "type": "FeatureCollection", "features": [{
                    "type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [x, 47]}
                }]
            })
            .to_string(),
        )
        .unwrap();
    }

    fn source_x(app: &RustGisApp, id: u32) -> f64 {
        app.session.map().layer(id).unwrap().source.as_ref().unwrap().info().unwrap().extent.center().x
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn editable_reload_fixture() -> (tempfile::TempDir, egui_kittest::Harness<'static, RustGisApp>, u32) {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, raster::Crs, source::gpkg};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("places.gpkg");
        let mut data = Dataset::new("places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        data.push(Some(Geometry::Point(Coord::new(1.0, 20.0))), vec![Value::Text("original".into())]);
        gpkg::write_in(&data, &path, Crs::LonLat).unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.run("gpkg.addLayer", json!({"path": path, "table": "places"})).unwrap()["layer"].as_u64().unwrap() as u32;
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.run("edit.setValue", json!({"layer": id, "row": 0, "field": "name", "value": "pending"})).unwrap();
        app.reads_off_frame = true;
        let mut fonts = false;
        let h = egui_kittest::Harness::builder().with_size(egui::vec2(700.0, 500.0)).with_max_steps(64).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                // Drive the real confirmation without landing reads on the harness's frames.
                // The tests hold the worker's completion slot and land explicitly below.
                if app.dialogs.open == Some("reloadData") {
                    crate::reloaddata::show(app, ui.ctx());
                }
            },
            app,
        );
        (dir, h, id)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn confirm_reload(h: &mut egui_kittest::Harness<'_, RustGisApp>, id: u32) {
        use egui_kittest::kittest::Queryable;
        h.state_mut().run("ui.reloadData", json!({"layer": id})).unwrap();
        h.run_steps(3);
        h.get_by_label("Inserts: 0; updates: 1; deletes: 0.");
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Discard Edits and Reload").click();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open, None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn edited_value(app: &RustGisApp, id: u32) -> rustgis_engine::data::Value {
        app.session.map().layer(id).unwrap().dataset.features[0].attrs[0].clone()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn chosen_vertex_reload_fixture(off_frame: bool, dragging: bool) -> (tempfile::TempDir, RustGisApp, u32, std::path::PathBuf) {
        use rustgis_engine::data::{Coord, Dataset, Geometry, GeometryType, VertexId, raster::Crs, source::gpkg};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roads.gpkg");
        let mut data = Dataset::new("roads", GeometryType::Polyline, vec![]);
        data.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(2.0, 1.0)]])), vec![]);
        gpkg::write_in(&data, &path, Crs::LonLat).unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.run("gpkg.addLayer", json!({"path": path, "table": "roads"})).unwrap()["layer"].as_u64().unwrap() as u32;
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.run("tool.set", json!({"tool": "editVertices"})).unwrap();
        app.run("select.rows", json!({"layer": id, "rows": [0]})).unwrap();
        app.reads_off_frame = off_frame;
        if dragging {
            app.session.map_mut().camera.res = 1000.0;
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 800.0));
            let from = crate::mapview::lonlat_to_screen(&app, rect, Coord::new(1.0, 0.0)).unwrap();
            assert!(crate::vertexedit::drag_start(&mut app, rect, from));
            assert!(app.map.vertex_drag_owner.is_some());
        } else {
            crate::vertexedit::choose(&mut app, Some((id, 0, VertexId::new(0, 0, 1))));
        }
        assert_eq!(app.map.vertex, Some((id, 0, VertexId::new(0, 0, 1))));
        (dir, app, id, path)
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn successful_reload_clears_chosen_vertex_and_drag_only_for_the_replaced_layer() {
        use rustgis_engine::data::{Coord, Dataset, Geometry, GeometryType, VertexId, raster::Crs, source::gpkg};
        for off_frame in [false, true] {
            for dragging in [false, true] {
                let (dir, mut app, id, path) = chosen_vertex_reload_fixture(off_frame, dragging);
                let replacement = Geometry::Line(vec![vec![Coord::new(10.0, 0.0), Coord::new(11.0, 0.0), Coord::new(12.0, 1.0)]]);
                let mut data = Dataset::new("roads", GeometryType::Polyline, vec![]);
                data.push(Some(replacement.clone()), vec![]);
                let fresh = dir.path().join("replacement.gpkg");
                gpkg::write_in(&data, &fresh, Crs::LonLat).unwrap();
                std::fs::copy(fresh, &path).unwrap();
                app.run("ui.reloadData", json!({"layer": id})).unwrap();
                if off_frame {
                    assert!(showing(&app));
                    assert!(app.map.vertex.is_some(), "starting a read must not clear the vertex before it succeeds");
                    assert_eq!(app.map.vertex_drag.is_some(), dragging);
                    landed(&mut app, 60);
                }
                assert!(app.map.vertex.is_none());
                assert!(app.map.vertex_drag.is_none());
                assert!(app.map.vertex_drag_owner.is_none());
                app.run("select.rows", json!({"layer": id, "rows": [0]})).unwrap();
                let undo = app.session.undo_label().map(str::to_string);
                assert!(!crate::vertexedit::delete_chosen(&mut app), "Delete has no chosen vertex on the replacement row");
                crate::vertexedit::drag_stop(&mut app);
                assert_eq!(app.session.map().layer(id).unwrap().dataset.features[0].geometry, Some(replacement));
                assert_eq!(app.session.undo_label(), undo.as_deref(), "stale Delete and release create no edit");

                let other = app.run("gpkg.addLayer", json!({"path": path, "table": "roads"})).unwrap()["layer"].as_u64().unwrap() as u32;
                let chosen = Some((other, 0, VertexId::new(0, 0, 1)));
                crate::vertexedit::choose(&mut app, chosen);
                app.run("ui.reloadData", json!({"layer": id})).unwrap();
                landed(&mut app, 60);
                assert_eq!(app.map.vertex, chosen, "reloading another layer keeps this layer's chosen vertex");
            }
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn nested_and_direct_reload_cannot_retarget_a_chosen_vertex_or_drag() {
        use rustgis_engine::data::{Coord, Dataset, Geometry, GeometryType, raster::Crs, source::gpkg};
        for dispatch in ["script", "session-delete", "session-frame", "discard"] {
            for off_frame in [false, true] {
                for dragging in [false, true] {
                    let (dir, mut app, id, path) = chosen_vertex_reload_fixture(off_frame, dragging);
                    let replacement = Geometry::Line(vec![vec![Coord::new(10.0, 0.0), Coord::new(11.0, 0.0), Coord::new(12.0, 1.0)]]);
                    let mut data = Dataset::new("roads", GeometryType::Polyline, vec![]);
                    data.push(Some(replacement.clone()), vec![]);
                    let fresh = dir.path().join("replacement.gpkg");
                    gpkg::write_in(&data, &fresh, Crs::LonLat).unwrap();
                    std::fs::copy(fresh, &path).unwrap();
                    if dispatch == "script" {
                        let script = format!("layer.reloadData {}", json!({"layer": id}));
                        app.run("script.run", json!({"script": script})).unwrap();
                        if off_frame {
                            landed(&mut app, 60);
                        }
                        assert!(app.map.vertex.is_none(), "a script's reload clears its chosen vertex on landing");
                        assert!(app.map.vertex_drag.is_none());
                    } else if dispatch == "discard" {
                        app.run("gpkg.discardEdits", json!({"layer": id})).unwrap();
                        assert!(app.map.vertex.is_none(), "discarding edits also replaces row identities");
                        assert!(app.map.vertex_drag.is_none());
                    } else {
                        app.session.run("layer.reloadData", &json!({"layer": id})).unwrap();
                    }
                    // Selection can return before the UI epilogue or the next frame; Delete must
                    // still recognize the replacement rather than editing the new row's vertex.
                    app.session.run("select.rows", &json!({"layer": id, "rows": [0]})).unwrap();
                    if dispatch == "session-frame" {
                        crate::vertexedit::cancel_stale_drag(&mut app);
                        assert!(app.map.vertex.is_none(), "the frame's ownership check sees direct session replacements");
                        assert!(app.map.vertex_drag.is_none());
                    }
                    let undo = app.session.undo_label().map(str::to_string);
                    assert!(!crate::vertexedit::delete_chosen(&mut app));
                    assert!(app.map.vertex.is_none());
                    assert!(app.map.vertex_owner.is_none());
                    assert!(app.map.vertex_drag.is_none());
                    assert!(app.map.vertex_drag_owner.is_none());
                    crate::vertexedit::drag_stop(&mut app);
                    assert_eq!(app.session.map().layer(id).unwrap().dataset.features[0].geometry, Some(replacement));
                    assert_eq!(app.session.undo_label(), undo.as_deref(), "stale Delete and release create no edit");
                }
            }
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn ordinary_vertex_move_keeps_the_chosen_vertex() {
        use rustgis_engine::data::Coord;
        for dispatch in ["ui", "session", "drag"] {
            let (_dir, mut app, id, _path) = chosen_vertex_reload_fixture(false, dispatch == "drag");
            let chosen = app.map.vertex;
            let revision = app.session.map().layer(id).unwrap().replacement_revision();
            if dispatch == "drag" {
                let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 800.0));
                let to = crate::mapview::lonlat_to_screen(&app, rect, Coord::new(1.25, 0.25)).unwrap();
                crate::vertexedit::drag_to(&mut app, rect, to);
                crate::vertexedit::drag_stop(&mut app);
            } else {
                let p = json!({"layer": id, "row": 0, "action": "move", "part": 0, "ring": 0, "index": 1, "lon": 1.25, "lat": 0.25});
                if dispatch == "ui" {
                    app.run("edit.vertex", p).unwrap();
                } else {
                    app.session.run("edit.vertex", &p).unwrap();
                }
            }
            crate::vertexedit::cancel_stale_drag(&mut app);
            assert_eq!(app.map.vertex, chosen, "ordinary moves keep the chosen vertex for {dispatch}");
            assert!(app.map.vertex_owner.is_some());
            assert_eq!(app.session.map().layer(id).unwrap().replacement_revision(), revision);
            assert!(crate::vertexedit::delete_chosen(&mut app), "the moved vertex remains usable");
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn failed_reload_retains_chosen_vertex_and_held_drag() {
        for off_frame in [false, true] {
            for dragging in [false, true] {
                let (_dir, mut app, id, path) = chosen_vertex_reload_fixture(off_frame, dragging);
                let chosen = app.map.vertex;
                let geometry = app.session.map().layer(id).unwrap().dataset.features[0].geometry.clone();
                let undo = app.session.undo_label().map(str::to_string);
                std::fs::write(path, b"not a GeoPackage").unwrap();
                let mark = app.session.notice_mark();
                let result = app.run("ui.reloadData", json!({"layer": id}));
                if off_frame {
                    assert!(result.unwrap().get("started").is_some());
                    landed(&mut app, 60);
                } else {
                    assert!(result.is_err());
                }
                assert_eq!(app.session.notices_since(mark).iter().filter(|notice| notice.error).count(), 1);
                assert_eq!(app.map.vertex, chosen);
                assert_eq!(app.map.vertex_drag.is_some(), dragging);
                assert_eq!(app.map.vertex_drag_owner.is_some(), dragging);
                assert_eq!(app.session.map().layer(id).unwrap().dataset.features[0].geometry, geometry);
                assert_eq!(app.session.undo_label(), undo.as_deref());
                assert!(crate::vertexedit::delete_chosen(&mut app), "the original chosen vertex remains usable");
                assert_ne!(app.session.map().layer(id).unwrap().dataset.features[0].geometry, geometry);
            }
        }
    }
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn queued_reload_retains_confirmed_rows_schema_and_edit_baseline() {
        use rustgis_engine::data::Value as DataValue;
        for change in ["unchanged", "value", "schema", "baseline"] {
            let (dir, mut h, id) = editable_reload_fixture();
            // A real failed read occupies the queue without introducing an unrelated undo step.
            let blocker = dir.path().join("blocked.geojson");
            std::fs::write(&blocker, b"not GeoJSON").unwrap();
            assert_eq!(run(h.state_mut(), "layer.addData", json!({"path": blocker})).unwrap()["started"], "Add Data");
            let slot = h.state().reads.job.as_ref().unwrap().slot.clone();
            let held = slot.lock().unwrap();
            confirm_reload(&mut h, id);
            assert_eq!(h.state().reads.waiting.len(), 1);
            let counts = h.state_mut().run("gpkg.pendingEdits", json!({"layer": id})).unwrap();
            match change {
                "value" => {
                    h.state_mut().run("edit.setValue", json!({"layer": id, "row": 0, "field": "name", "value": "later"})).unwrap();
                }
                "schema" => h.state_mut().session.map_mut().layer_mut(id).unwrap().dataset.fields[0].name = "renamed".into(),
                "baseline" => {
                    let edit = h.state_mut().session.map_mut().layer_mut(id).unwrap().gpkg.as_mut().unwrap();
                    // Equal baseline values with a new COW identity must also invalidate consent.
                    edit.versions = edit.versions.iter().collect();
                }
                "unchanged" => {}
                _ => panic!("unexpected reload scenario"),
            }
            assert_eq!(h.state_mut().run("gpkg.pendingEdits", json!({"layer": id})).unwrap(), counts, "{change}");
            let before = h.state().session.undo_label().map(str::to_string);
            drop(held);
            landed(h.state_mut(), 60);
            if change == "unchanged" {
                assert_eq!(edited_value(h.state(), id), DataValue::Text("original".into()));
                h.state_mut().run("edit.undo", Value::Null).unwrap();
                assert_eq!(edited_value(h.state(), id), DataValue::Text("pending".into()), "one reload undo step");
                continue;
            }
            let expected = if change == "value" { "later" } else { "pending" };
            assert_eq!(edited_value(h.state(), id), DataValue::Text(expected.into()), "{change}");
            assert_eq!(h.state().session.undo_label(), before.as_deref(), "refusal adds no reload undo step: {change}");
            assert!(
                h.state().session.notices.iter().any(|n| n.text.contains("its data or pending edits changed; confirm Reload Data again")),
                "{change}"
            );
            if change == "value" {
                h.state_mut().run("edit.undo", Value::Null).unwrap();
                assert_eq!(edited_value(h.state(), id), DataValue::Text("pending".into()), "the later edit is still the latest undo step");
                h.state_mut().run("edit.redo", Value::Null).unwrap();
                assert_eq!(edited_value(h.state(), id), DataValue::Text("later".into()));
            }
            // The rejected request does not poison a new, explicit confirmation.
            confirm_reload(&mut h, id);
            landed(h.state_mut(), 60);
            assert_eq!(edited_value(h.state(), id), DataValue::Text("original".into()), "{change}");
            h.state_mut().run("edit.undo", Value::Null).unwrap();
            assert_eq!(edited_value(h.state(), id), DataValue::Text(expected.into()), "one retry reload undo step: {change}");
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn running_reload_cannot_discard_a_later_same_count_edit() {
        use rustgis_engine::data::Value as DataValue;
        let (_dir, mut h, id) = editable_reload_fixture();
        confirm_reload(&mut h, id);
        let slot = h.state().reads.job.as_ref().unwrap().slot.clone();
        let held = slot.lock().unwrap();
        h.state_mut().run("edit.setValue", json!({"layer": id, "row": 0, "field": "name", "value": "later"})).unwrap();
        let before = h.state().session.undo_label().map(str::to_string);
        drop(held);
        landed(h.state_mut(), 60);
        assert_eq!(edited_value(h.state(), id), DataValue::Text("later".into()));
        assert_eq!(h.state().session.undo_label(), before.as_deref());
        confirm_reload(&mut h, id);
        landed(h.state_mut(), 60);
        assert_eq!(edited_value(h.state(), id), DataValue::Text("original".into()));
    }

    #[test]
    fn reload_lands_once_and_cancel_retains_the_current_layer() {
        let (_dir, mut app, id, path) = reload_fixture();
        publish_point(&path, 9.0);
        let before = app.session.undo_label().map(str::to_string);
        assert!(app.run("ui.reloadData", json!({"layer": id})).unwrap().get("started").is_some());
        assert_eq!(source_x(&app, id), 1.0, "the worker cannot install into the live session");
        assert_eq!(app.session.undo_label(), before.as_deref());
        landed(&mut app, 60);
        assert_eq!(source_x(&app, id), 9.0);
        let fresh = app.session.map().layer(id).unwrap().load_all_counted().unwrap().0;
        assert_eq!(fresh.features[0].geometry, Some(rustgis_engine::data::Geometry::Point(rustgis_engine::data::Coord::new(9.0, 47.0))));
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(source_x(&app, id), 1.0, "one undo restores the retained configuration");

        app.run("ui.reloadData", json!({"layer": id})).unwrap();
        app.reads.job.as_ref().unwrap().control.cancel();
        landed(&mut app, 60);
        assert_eq!(source_x(&app, id), 1.0);
        assert_eq!(app.session.undo_label(), before.as_deref());
    }

    #[test]
    fn queued_and_running_reload_cannot_target_a_repaired_source() {
        let (dir, mut app, id, path) = reload_fixture();
        publish_point(&path, 9.0);
        app.run("ui.reloadData", json!({"layer": id})).unwrap();
        assert_eq!(app.run("ui.reloadData", json!({"layer": id})).unwrap()["waiting"], 1);
        let replacement = dir.path().join("replacement.geojson");
        publish_point(&replacement, 5.0);
        // A direct command can repair while the UI has old reads queued; UI repairs now
        // join that queue themselves, so use the command API to exercise stale landing.
        app.session.run("layer.repairSource", &json!({"layer": id, "path": replacement})).unwrap();
        let before = app.session.undo_label().map(str::to_string);
        landed(&mut app, 60);
        assert_eq!(source_x(&app, id), 5.0);
        let fresh = app.session.map().layer(id).unwrap().load_all_counted().unwrap().0;
        assert_eq!(fresh.features[0].geometry, Some(rustgis_engine::data::Geometry::Point(rustgis_engine::data::Coord::new(5.0, 47.0))));
        assert_eq!(app.session.undo_label(), before.as_deref());
    }

    #[test]
    fn queued_load_all_after_reload_is_refused_until_requested_for_the_new_source() {
        let (_dir, mut app, id, path) = reload_fixture();
        publish_point(&path, 9.0);
        let original = app.session.map().layer(id).unwrap().source.clone().unwrap();
        app.run("ui.reloadData", json!({"layer": id})).unwrap();
        assert_eq!(run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap()["waiting"], 1);
        landed(&mut app, 60);
        let layer = app.session.map().layer(id).unwrap();
        assert!(layer.is_streamed(), "the queued Load All cannot silently retarget the new source");
        let reloaded = layer.source.clone().unwrap();
        assert!(!reloaded.same_opening(&original));
        assert_eq!(source_x(&app, id), 9.0);
        assert_eq!(app.session.undo_label(), Some("Reload Data"), "the stale Load All creates no undo step");
        assert!(app.session.notices.iter().any(|n| n.text.contains("source changed")));
        run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap();
        landed(&mut app, 60);
        let layer = app.session.map().layer(id).unwrap();
        assert!(!layer.is_streamed());
        assert_eq!(
            layer.dataset.features[0].geometry,
            Some(rustgis_engine::data::Geometry::Point(rustgis_engine::data::Coord::new(9.0, 47.0)))
        );
    }
    /// Direct layer conversions use the desktop worker too, and stale rows cannot be replaced.
    #[test]
    fn date_conversion_runs_off_frame_for_layers() {
        let mut app = RustGisApp::with_sample();
        app.run("edit.addField", json!({"layer":"Cities", "name":"opened", "type":"text"})).unwrap();
        app.run("edit.setValue", json!({"layer":"Cities", "row":0, "field":"opened", "value":"03/05/2026"})).unwrap();
        app.reads_off_frame = true;
        let p = json!({"field":"opened", "type":"date", "format":"%d/%m/%Y"});
        app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        let depth = app.session.undo_depth();
        app.ws.recording = Some(Vec::new());
        assert_eq!(app.run_by_user("edit.convertField", p.clone()).unwrap()["started"], "Convert Field");
        assert_eq!(app.session.undo_depth(), depth);
        app.session.active_layer = app.session.map().layers.iter().find(|l| l.name != "Cities").map(|l| l.id);
        landed(&mut app, 60);
        let ds = &app.session.map().layer_by_name("Cities").unwrap().dataset;
        assert_eq!(ds.value(0, ds.field_index("opened").unwrap()).to_string(), "2026-05-03");
        assert_eq!(app.session.undo_depth(), depth + 1);
        // Its step names the layer it was asked for, not the one active when it landed.
        let steps = app.ws.recording.take().unwrap();
        assert_eq!(steps.iter().find(|s| s.command == "edit.convertField").map(|s| s.params["layer"].clone()), Some(json!("Cities")));
        app.run("edit.undo", json!({})).unwrap();
        app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        app.run_by_user("edit.convertField", p).unwrap();
        app.session.run("edit.setValue", &json!({"layer":"Cities", "row":0, "field":"opened", "value":"new text"})).unwrap();
        let depth = app.session.undo_depth();
        landed(&mut app, 60);
        assert_eq!(app.session.undo_depth(), depth);
        assert!(app.session.notices.iter().any(|n| n.text.contains("layer changed")));
    }
    /// Calculate Geometry measures on the desktop worker (#4568): the window gets "started" at once,
    /// the values, one undo step and the count come as it lands, and a layer changed meanwhile is
    /// refused, with nothing written.
    #[test]
    fn calculate_geometry_runs_off_frame_and_refuses_changed_input() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let p = json!({"layer":"Countries", "field":"km2", "create":true, "property":"area", "unit":"km2", "scope":"all"});
        let depth = app.session.undo_depth();
        app.ws.recording = Some(Vec::new());
        let mark = app.session.notice_mark();
        assert_eq!(app.run_by_user("edit.calculateGeometry", p.clone()).unwrap()["started"], "Calculate Geometry");
        assert_eq!(app.session.undo_depth(), depth);
        assert!(app.session.map().layer_by_name("Countries").unwrap().dataset.field_index("km2").is_none(), "written before it lands");
        landed(&mut app, 60);
        let ds = &app.session.map().layer_by_name("Countries").unwrap().dataset;
        let fi = ds.field_index("km2").unwrap();
        assert!(ds.value(0, fi).to_string().parse::<f64>().is_ok_and(|v| v > 0.0), "{}", ds.value(0, fi));
        assert_eq!(app.session.undo_depth(), depth + 1);
        let said = format!("Calculated {} features", ds.features.len());
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.text == said).count(), 1, "{:?}", app.session.notices_since(mark));
        let steps = app.ws.recording.take().unwrap();
        assert_eq!(
            steps.iter().find(|s| s.command == "edit.calculateGeometry").map(|s| s.params["layer"].clone()),
            Some(json!("Countries"))
        );
        app.run("edit.undo", json!({})).unwrap();
        // A field added before the measures land: nothing is written, and it is said.
        app.run_by_user("edit.calculateGeometry", p).unwrap();
        app.session.run("edit.addField", &json!({"layer":"Countries", "name":"other", "type":"double"})).unwrap();
        let depth = app.session.undo_depth();
        landed(&mut app, 60);
        assert_eq!(app.session.undo_depth(), depth);
        assert!(app.session.map().layer_by_name("Countries").unwrap().dataset.field_index("km2").is_none());
        assert!(app.session.notices.iter().any(|n| n.text.contains("the layer changed while its geometry was calculated")));
        // Nor after Define Projection, which may keep the rows and change their system.
        app.session.run("edit.deleteField", &json!({"layer":"Countries", "field":"other"})).unwrap();
        app.run_by_user(
            "edit.calculateGeometry",
            json!({"layer":"Countries", "field":"km2", "create":true, "property":"area", "unit":"km2", "scope":"all"}),
        )
        .unwrap();
        app.session.run("layer.defineProjection", &json!({"layer":"Countries", "crs":"EPSG:3857"})).unwrap();
        let mark = app.session.notice_mark();
        landed(&mut app, 60);
        assert!(app.session.map().layer_by_name("Countries").unwrap().dataset.field_index("km2").is_none());
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("the layer changed while its geometry was calculated")));
    }
    /// Run here, with no worker (as in the browser), Calculate Geometry says its count once too (#4568).
    #[test]
    fn calculate_geometry_says_its_count_once_where_it_runs_here() {
        let mut app = RustGisApp::with_sample();
        let mark = app.session.notice_mark();
        let p = json!({"layer":"Countries", "field":"km2", "create":true, "property":"area", "unit":"km2", "scope":"all"});
        let rows = app.run_by_user("edit.calculateGeometry", p).unwrap()["rows"].clone();
        let said = format!("Calculated {rows} features");
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.text == said).count(), 1, "{:?}", app.session.notices_since(mark));
    }
    /// A queued preview cannot silently read rows edited after the user's format choice.
    #[test]
    fn date_preview_rejects_changed_queued_rows() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName":"dates.csv", "text":"opened\n03/05/2026\n04/06/2026\n"})).unwrap();
        app.run("edit.enable", json!({"on":true})).unwrap();
        app.reads_off_frame = true;
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocked.geojson");
        std::fs::write(&blocker, b"not GeoJSON").unwrap();
        assert_eq!(run(&mut app, "layer.addData", json!({"path":blocker})).unwrap()["started"], "Add Data");
        let dataset = app.session.project.tables[0].dataset.clone();
        assert_eq!(
            run_date_preview(&mut app, json!({"table":"dates", "field":"opened", "type":"date", "format":"%d/%m/%Y"}), dataset).unwrap()["waiting"],
            1
        );
        app.session.run("edit.setValue", &json!({"table":"dates", "row":1, "field":"opened", "value":"not a date"})).unwrap();
        let depth = app.session.undo_depth();
        landed(&mut app, 60);
        let dataset = &app.session.project.tables[0].dataset;
        assert_eq!(dataset.fields[0].ty, rustgis_engine::data::FieldType::Text);
        assert_eq!(dataset.value(1, 0).to_string(), "not a date");
        assert_eq!(app.session.undo_depth(), depth);
        assert!(app.session.notices.iter().any(|n| n.text.contains("changed after its date preview")));
    }

    /// A read asked for before Record Task starts leaves no step in the new recording, running or
    /// queued, and isn't waited for when the recording stops (#5764).
    #[test]
    fn a_read_asked_before_a_recording_leaves_no_step_in_it() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let add = |layer: &str| json!({"layer": layer, "name": "note", "type": "text"});
        assert_eq!(run(&mut app, "edit.addField", add("Countries")).unwrap()["started"], "Add Field");
        assert_eq!(run(&mut app, "edit.addField", add("Lakes")).unwrap()["waiting"], 1);
        app.run("ui.taskRecord", json!({})).unwrap();
        assert!(recorded_running_name(&app).is_none(), "neither is the recording's");
        assert_eq!(run(&mut app, "edit.addField", add("Rivers")).unwrap()["waiting"], 2);
        assert_eq!(recorded_running_name(&app), Some("Add Field"));
        landed(&mut app, 60);
        for name in ["Countries", "Lakes", "Rivers"] {
            let layer = app.session.map().layers.iter().find(|l| l.name == name).unwrap();
            assert!(layer.dataset.fields.iter().any(|f| f.name == "note"), "{name} has the field");
        }
        let steps = app.ws.recording.as_ref().unwrap();
        assert_eq!(steps.iter().map(|s| s.params["layer"].as_str()).collect::<Vec<_>>(), [Some("Rivers")]);
        // What is run after them is recorded as before.
        app.run("layer.rename", json!({"layer": "Cities", "name": "Towns"})).unwrap();
        assert_eq!(app.ws.recording.as_ref().unwrap().len(), 2);
    }

    /// Load All asked again in a recording, for a layer a read from before it is loading, is the
    /// recording's; one asked again after a cancel reads the layer anew (#5807).
    #[test]
    fn load_all_asked_again_is_the_recordings_or_replaces_a_cancelled_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamed.geojson");
        std::fs::write(&path, r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[8,47]}}]}"#)
            .unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        let add = |app: &mut RustGisApp| {
            app.run("layer.addData", json!({"path": path.display().to_string(), "stream": true})).unwrap();
            landed(app, 60);
            app.session.active_layer.unwrap()
        };
        let id = add(&mut app);
        assert!(run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap().get("started").is_some());
        app.run("ui.taskRecord", json!({})).unwrap();
        assert!(recorded_running_name(&app).is_none());
        assert!(run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap().get("reading").is_some());
        assert_eq!(recorded_running_name(&app), Some("Load All Features"));
        landed(&mut app, 60);
        let commands = |app: &RustGisApp| app.ws.recording.as_ref().unwrap().iter().map(|s| s.command.clone()).collect::<Vec<_>>();
        assert_eq!(commands(&app), ["layer.loadAll"]);

        // Cancel leaves the run and the one waiting, not the two asked after it.
        let layers = [add(&mut app), add(&mut app)];
        let before = commands(&app).len();
        for id in layers {
            run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap();
        }
        app.reads.cancel_for_tests();
        for (id, waiting) in layers.into_iter().zip([1, 2]) {
            assert_eq!(run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap()["waiting"], waiting);
        }
        landed(&mut app, 60);
        for id in layers {
            assert!(!app.session.map().layer(id).unwrap().is_streamed(), "{:?}", app.session.notices);
        }
        assert_eq!(commands(&app)[before..], ["layer.loadAll", "layer.loadAll"]);

        // So it does when the layer of the run goes after it.
        for asked_after in [false, true] {
            let layers = [add(&mut app), add(&mut app)];
            for id in layers {
                run(&mut app, "layer.loadAll", json!({"layer": id})).unwrap();
            }
            app.reads.cancel_for_tests();
            app.reads.job.as_mut().unwrap().leave(Gone::Layer);
            if asked_after {
                assert_eq!(run(&mut app, "layer.loadAll", json!({"layer": layers[1]})).unwrap()["waiting"], 1);
            }
            landed(&mut app, 60);
            assert_eq!(!app.session.map().layer(layers[1]).unwrap().is_streamed(), asked_after);
        }
    }

    /// Nor does it leave what an agent asks after it.
    #[test]
    fn a_relay_read_asked_after_cancel_runs() {
        use std::io::{BufRead, BufReader};
        let _turn = crate::fetching::turn();
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("first.csv");
        std::fs::write(&csv, "name,x,y\nA,8,47\n").unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.reads_off_frame = true;
        for _ in 0..2 {
            run(&mut app, "layer.addData", json!({"path": csv})).unwrap();
        }
        app.reads.cancel_for_tests();
        let p = json!({"expression": {"result": "0", "values": {"0": {"constantValue": 1}}}});
        let (relay, _grant, client, ahead) = paused_relay(&mut app, relay_command(1, "ee.add", p));
        admitted(&mut app, ahead, relay.clone());
        landed(&mut app, 60);
        assert!(app.session.map().layers.is_empty(), "the two before it were cancelled");
        let mut text = String::new();
        BufReader::new(client).read_line(&mut text).unwrap();
        assert!(text.contains("sign in to Earth Engine first"), "{text}");
        relay.stop();
    }

    /// Waits for the read under way to leave its result, not landed yet.
    fn written(app: &RustGisApp) {
        let end = std::time::Instant::now() + Duration::from_secs(60);
        while app.reads.job.as_ref().is_some_and(|j| j.slot.lock().unwrap().is_none()) {
            assert!(std::time::Instant::now() < end, "the export never ended");
            std::thread::sleep(Duration::from_millis(5)); // test-wait: polls the export's worker
        }
    }

    /// RustGIS closing tells an MCP client what became of the export it waits for (#2008): the file
    /// written, with the code of what it lost and none when it lost nothing, or the file one still
    /// under way may yet write.
    #[test]
    fn a_client_hears_of_its_export_as_rustgis_closes() {
        use std::io::{BufRead, BufReader};
        let dir = tempfile::tempdir().unwrap();
        // The map is small enough to leave some of the view out.
        let map = json!({"width": 64, "height": 48});
        let layer = json!({"layer": "Countries"});
        for (command, given, name, ended, lost) in [
            ("share.exportMap", map, "map.png", true, true),
            ("share.exportLayer", layer.clone(), "clean.geojson", true, false),
            ("share.exportLayer", layer, "late.geojson", false, false),
        ] {
            let file = dir.path().join(name);
            let mut app = RustGisApp::with_sample();
            app.reads_off_frame = true;
            let mut p = given;
            p["path"] = json!(file);
            let (relay, _grant, client, ahead) = paused_relay(&mut app, relay_command(1, command, p));
            admitted(&mut app, ahead, relay.clone());
            written(&app);
            if !ended {
                app.reads.job.as_mut().unwrap().slot = Default::default();
            }
            stop(&mut app, Duration::ZERO);
            let mut text = String::new();
            BufReader::new(client).read_line(&mut text).unwrap();
            assert!(text.contains("RustGIS is closing") && text.contains(name), "{text}");
            assert_eq!(text.contains("may still finish"), !ended, "{text}");
            assert_eq!(text.contains("dropped.view-extent"), lost, "{text}");
            relay.stop();
        }
    }

    /// An MCP client's export is written on the queue's thread, and its reply waits for the file
    /// (#2008). One written before a Cancel reached it is said to be there, not cancelled.
    #[test]
    fn a_relay_export_is_written_off_the_window() {
        use std::io::{BufRead, BufReader};
        let dir = tempfile::tempdir().unwrap();
        for cancelled in [false, true] {
            let file = dir.path().join(format!("countries-{cancelled}.geojson"));
            let mut app = RustGisApp::with_sample();
            app.reads_off_frame = true;
            let p = json!({"layer": "Countries", "path": file});
            let (relay, _grant, client, ahead) = paused_relay(&mut app, relay_command(1, "share.exportLayer", p));
            assert!(!file.exists(), "nothing is written on the window's thread");
            admitted(&mut app, ahead, relay.clone());
            assert!(busy(&app));
            if cancelled {
                written(&app);
                app.reads.cancel_for_tests();
            }
            landed(&mut app, 60);
            assert!(file.exists());
            let mut text = String::new();
            BufReader::new(client).read_line(&mut text).unwrap();
            assert!(text.contains(&format!("countries-{cancelled}.geojson")) && text.contains("\"isError\":false"), "{text}");
            relay.stop();
        }
    }

    /// Stopping Record Task (`ui.taskRecord`) is blocked while a recorded mutating readjob is
    /// running or queued, and succeeds once it lands with the step recorded (#5058).
    #[test]
    fn stop_recording_waits_for_running_and_queued_recorded_readjobs() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run("ui.taskRecord", json!({})).unwrap();
        let calc = json!({"layer":"Countries", "field":"km2", "create":true, "property":"area", "unit":"km2", "scope":"all"});
        assert_eq!(app.run_by_user("edit.calculateGeometry", calc).unwrap()["started"], "Calculate Geometry");
        let err = app.run("ui.taskRecord", json!({"name": "Early"})).unwrap_err();
        assert!(err.contains("Calculate Geometry"), "unexpected error: {err}");
        assert!(app.ws.recording.is_some(), "recording must stay open while edit.calculateGeometry is running");
        landed(&mut app, 60);
        let done = app.run("ui.taskRecord", json!({"name": "Recorded Area"})).unwrap();
        assert_eq!(done["recording"], false);
        let task = app.session.project.tasks.iter().find(|t| t.name == "Recorded Area").expect("task created");
        assert!(task.steps.iter().any(|s| s.command == "edit.calculateGeometry"), "{:?}", task.steps);

        // A non-mutating readjob (table.statistics) does not block Stop Recording by itself,
        // while a mutating readjob queued behind it does.
        app.run("ui.taskRecord", json!({})).unwrap();
        assert_eq!(
            run(&mut app, "table.statistics", json!({"layer":"Countries", "field":"name"})).unwrap()["started"],
            "Column Statistics"
        );
        assert!(recorded_running_name(&app).is_none(), "view-only readjob must not block stopping");
        let add = json!({"layer":"Countries", "name":"note", "type":"text"});
        assert_eq!(run(&mut app, "edit.addField", add).unwrap()["waiting"], 1);
        assert_eq!(recorded_running_name(&app), Some("Add Field"));
        let err = app.run("ui.taskRecord", json!({"name": "Queued"})).unwrap_err();
        assert!(err.contains("Add Field"), "unexpected error: {err}");
        landed(&mut app, 60);
        let done = app.run("ui.taskRecord", json!({"name": "Recorded Field"})).unwrap();
        assert_eq!(done["recording"], false);
        let task = app.session.project.tasks.iter().find(|t| t.name == "Recorded Field").expect("task created");
        assert!(task.steps.iter().any(|s| s.command == "edit.addField"), "{:?}", task.steps);

        // Even at the 200-step limit, keep Stop Recording blocked while a mutating readjob is
        // running so the pending edit cannot leak into a subsequent recording, matching
        // `exportjob::recorded_running_name`.
        app.run("ui.taskRecord", json!({})).unwrap();
        let dummy = rustgis_engine::project::TaskStep {
            title: "Step".into(),
            instructions: String::new(),
            command: "layer.color".into(),
            params: json!({}),
        };
        app.ws.recording.as_mut().unwrap().resize(200, dummy);
        let add2 = json!({"layer":"Countries", "name":"note2", "type":"text"});
        assert_eq!(run(&mut app, "edit.addField", add2).unwrap()["started"], "Add Field");
        assert_eq!(recorded_running_name(&app), Some("Add Field"));
        let err = app.run("ui.taskRecord", json!({"name": "Full Task"})).unwrap_err();
        assert!(err.contains("Add Field"), "unexpected error: {err}");
        landed(&mut app, 60);
        let done = app.run("ui.taskRecord", json!({"name": "Full Task"})).unwrap();
        assert_eq!(done["recording"], false);
    }

    /// Selections that prepare no worker work (unfiltered `select.all` / `select.switch`,
    /// standalone-table `select.byAttributes`, and invalid SQL) still execute inline immediately
    /// even while another background read is running.
    #[test]
    fn inline_selections_do_not_queue_behind_busy_readjob() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let cities = app.session.map().layer_by_name("Cities").unwrap().id;
        app.session.active_layer = Some(cities);
        let mut tbl = rustgis_engine::data::Dataset::new(
            "stats",
            rustgis_engine::data::GeometryType::None,
            vec![rustgis_engine::data::Field::new("n", rustgis_engine::data::FieldType::Integer)],
        );
        tbl.push(None, vec![rustgis_engine::data::Value::Int(1)]);
        app.session.project.add_table(tbl);

        // Start an unrelated background read so the read queue is busy.
        assert_eq!(
            run(&mut app, "table.statistics", json!({"layer": "Countries", "field": "name"})).unwrap()["started"],
            "Column Statistics"
        );
        assert!(app.reads.waiting.is_empty());

        // Unfiltered Select All completes immediately without queueing.
        assert_eq!(app.run("select.all", json!({})).unwrap(), Value::Null);
        assert!(app.reads.waiting.is_empty());
        assert!(!app.session.map().layer(cities).unwrap().selection.is_empty());

        // Unfiltered Switch Selection completes immediately without queueing.
        assert_eq!(app.run("select.switch", json!({})).unwrap(), Value::Null);
        assert!(app.reads.waiting.is_empty());
        assert!(app.session.map().layer(cities).unwrap().selection.is_empty());

        // Standalone-table Select By Attributes completes immediately without queueing.
        assert_eq!(
            app.run("select.byAttributes", json!({"table": "stats", "where": "n = 1"})).unwrap(),
            json!({"selected": 1, "matched": 1})
        );
        assert!(app.reads.waiting.is_empty());

        // Invalid SQL fails synchronously without queueing.
        assert!(app.run("select.byAttributes", json!({"layer": "Cities", "where": "missing > 1"})).is_err());
        assert!(app.reads.waiting.is_empty());

        landed(&mut app, 60);
    }
}
