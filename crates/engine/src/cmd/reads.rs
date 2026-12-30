//! Reads the desktop app makes on a thread of its own before a command adds what they read
//! (#1291 step 3): Add Data's whole-file reads (a raster, a raster GDAL converts, a GeoJSON,
//! delimited text or spreadsheet read whole, a ZIP or CityJSON/CityGML model's layers, the opening
//! of a large Shapefile or GeoJSON file read in place, #2446), a Parquet file's contents given to
//! Add Data from file contents (#3539), Repair/Reload Data, Load All
//! Features, Convert To Annotation's read of a layer read in place, native models or scripts, the
//! Error Inspector's topology check (#1291), Source File State's hashing of a layer's file, Column Statistics' count of a column, Import QGIS Style's file and images, and Import QGIS Project's import on a copy of the session. [`read_ahead`]
//! takes what the read needs of the session, [`ReadAhead::run`] reads on the thread, and [`read_land`]
//! runs the admitted command under its initiating owner: the command takes
//! it instead of reading again, so what it adds, says, logs and puts in Undo is the same as when
//! it reads here. A script or the command line reads where the command runs.

use std::any::Any;

use serde_json::Value;

use crate::policy::{Authorized, CommandOp, Continuation};
use crate::{CmdResult, OffTheWindow, Session};

/// The admitted arguments available while an adapter prepares a read.
#[derive(Clone, Copy)]
pub(crate) struct ReadContext {
    pub(super) command: &'static str,
    pub(super) name: &'static str,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) native: bool,
}

/// A read's work, retained source and any result already available before the worker starts.
#[derive(Default)]
pub(crate) struct Preparation {
    pub(super) work: Option<ReadWork>,
    pub(super) source: Option<rustgis_map::source::SourceLayer>,
    pub(super) ready: Option<Ready>,
    pub(super) identify: Option<Value>,
}

impl From<Option<ReadWork>> for Preparation {
    fn from(work: Option<ReadWork>) -> Self {
        Self { work, ..Self::default() }
    }
}

/// Captures the inputs after admission, before the worker runs.
pub(crate) type Ahead = fn(&mut Session, &Value, ReadContext) -> Result<Preparation, String>;

/// The preparation and progress details declared for a command that reads ahead.
#[derive(Clone, Copy)]
pub(crate) struct ReadSpec {
    pub(crate) name: &'static str,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) refuses_without_thread: bool,
    pub(crate) ahead: Ahead,
    /// What it opens in the session before its preparation (a saved login).
    pub(crate) opens: Option<super::exports::Opens>,
}

#[cfg(target_arch = "wasm32")]
pub(super) fn no_read(_: &mut Session, _: &Value, _: ReadContext) -> Result<Preparation, String> {
    Ok(Preparation::default())
}

/// The `opens` step of a command the browser doesn't read ahead: nothing to open first.
#[cfg(target_arch = "wasm32")]
pub(super) fn no_open(_: &mut Session, _: &Value) -> Result<(), String> {
    Ok(())
}

pub(super) fn surface_ahead(s: &mut Session, p: &Value, ctx: ReadContext) -> Result<Preparation, String> {
    super::surface::ahead(s, ctx.command, p).map(Into::into)
}

/// A prepared value accessible only while its original admitted command runs.
pub(crate) struct Ready {
    pub(crate) key: String,
    pub(crate) value: Box<dyn Any + Send>,
}

/// What a read gave, together with the command and authority that alone may consume it.
pub struct Read {
    pub(crate) op: Authorized<CommandOp>,
    pub(crate) owner: Continuation,
    pub(crate) source: Option<rustgis_map::source::SourceLayer>,
    pub(crate) ready: Option<Ready>,
    pub(crate) inputs: Vec<rustgis_data::provenance::Fingerprint>,
    /// History set aside to make room for an edit's copy, and the copy counted as held until it
    /// lands (#2431).
    pub(crate) room: Option<crate::RoomMade>,
    pub(crate) reservation: Option<crate::undo_memory::Reservation>,
    /// An export's file written, or why not, in place of a read ([`ReadAhead::exporting`]).
    #[cfg(not(target_arch = "wasm32"))]
    export: Option<Box<(super::exports::Started, Result<super::exports::Wrote, String>)>>,
}

impl Read {
    /// Whether this is an export that finished, its file written or its item published: neither a
    /// Cancel nor a changed project takes that back, so it lands to say so.
    pub fn exported(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.export.as_ref().is_some_and(|export| export.1.is_ok());
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// The export this is, or the read back.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn into_export(mut self) -> Result<(super::exports::Started, Result<super::exports::Wrote, String>), Box<Self>> {
        match self.export.take() {
            Some(export) => Ok(*export),
            None => Err(Box::new(self)),
        }
    }

    /// Whether the admitted coordinate point creates its own layer, independently of selection.
    pub fn creates_point_layer(&self) -> bool {
        matches!(self.op.op(), CommandOp::Registered {spec, ..} if spec.id == "edit.addPoint")
            && matches!(super::surface::prepared_target(self.ready.as_ref()), Ok(Some(None)))
    }

    /// Re-prepares a shape-conversion preview on the background queue when its read saw a pending
    /// image overview that has since landed, preserving the original authorization and owner.
    /// Returns `Err(Box::new(self))` unchanged when no retry applies.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn retry_shape_conversion(self, s: &mut Session) -> Result<ReadAhead, Box<Self>> {
        let CommandOp::Registered { spec, params } = self.op.op() else { return Err(Box::new(self)) };
        if spec.id != "edit.previewShapeConversion"
            || !crate::shape_conversion::needs_overview_retry(s, self.ready.as_ref(), params)
            || s.check_delivery(&self.owner).is_err()
        {
            return Err(Box::new(self));
        }
        let Some(work) = crate::shape_conversion::ahead(s, params) else { return Err(Box::new(self)) };
        let name = work.name;
        Ok(ReadAhead {
            name,
            op: self.op,
            owner: self.owner,
            source: None,
            work: Some(work),
            ready: None,
            identify: None,
            table: None,
            preview: None,
            capture_inputs: s.capture_project_inputs(),
            room: None,
            reservation: None,
            rows: None,
            #[cfg(not(target_arch = "wasm32"))]
            model: None,
            #[cfg(not(target_arch = "wasm32"))]
            export: None,
        })
    }
}

/// A reader chosen only after the command and its original input have been admitted.
pub(crate) struct ReadWork {
    name: &'static str,
    key: String,
    work: Work,
}

type Answer = Box<dyn Any + Send>;
#[cfg(target_arch = "wasm32")]
type AsyncWork = Box<dyn FnOnce(Box<dyn FnOnce(Answer) + Send>) + Send>;
enum Work {
    Blocking(Box<dyn FnOnce() -> Answer + Send>),
    #[cfg(target_arch = "wasm32")]
    Async(AsyncWork),
}
impl Work {
    fn run(self) -> Result<Answer, String> {
        match self {
            Self::Blocking(work) => Ok(work()),
            #[cfg(target_arch = "wasm32")]
            Self::Async(_) => Err("use the asynchronous read path in the browser".into()),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ReadWork {
    /// Lets an alternate file pick consume the same prepared value without choosing its
    /// reader again when the result lands (a DBF pick routed to its companion Shapefile).
    pub(crate) fn with_key(mut self, key: String) -> Self {
        self.key = key;
        self
    }

    /// Names the read's progress `name`, for one whose notices are said by another.
    pub(crate) fn named(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }

    /// Has `look` see what the read gave, on the read's own thread, before the command takes it.
    pub(crate) fn looked_through(self, look: fn(&(dyn Any + Send))) -> Self {
        let ReadWork { name, key, work: Work::Blocking(work) } = self;
        let work = Box::new(move || {
            let answer = work();
            look(&*answer);
            answer
        });
        ReadWork { name, key, work: Work::Blocking(work) }
    }

    /// The key the command takes this read by.
    #[cfg(test)]
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Makes a second read on the same thread after this one (Add Data's style beside its file),
    /// for the command to take with [`take_beside`]; its own read is taken as before. A Cancel
    /// reaches `beside` as it reaches the first read, through the read's progress checks (Add
    /// Data's style read checks before and after its pictures), and fails the whole read: neither
    /// lands. `beside` opens its files under the open guard of the run that made it, as the read
    /// does ([`ahead`]): a native raster's style is one of the files its admission checked.
    pub(crate) fn with_beside<B: Send + 'static>(self, beside: impl FnOnce() -> B + Send + 'static) -> Self {
        let ReadWork { name, key, work: Work::Blocking(work) } = self;
        let guard = rustgis_data::open_guard::current();
        let work = Box::new(move || {
            let inner = work();
            Box::new(Beside { inner, beside: Box::new(rustgis_data::open_guard::with_guard(guard, beside)) }) as Answer
        });
        ReadWork { name, key, work: Work::Blocking(work) }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ReadWork {
    /// Runs the read on this thread, already a read's (an ArcGIS package's datasets, read once it
    /// is unpacked), for the command to take with [`placing`] as it would have taken it itself.
    pub(crate) fn run_here(self) -> Result<Ready, String> {
        let ReadWork { key, work, .. } = self;
        Ok(Ready { key, value: work.run()? })
    }
}

/// Runs `run` with `ready` placed for it ([`ReadWork::run_here`]), and the command's own read
/// back in place after it, on every return and unwind.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn placing(s: &mut Session, ready: Option<Ready>, run: impl FnOnce(&mut Session) -> CmdResult) -> CmdResult {
    let previous = std::mem::replace(&mut s.read_ahead, ready);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(s)));
    s.read_ahead = previous;
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// A read made beside a command's own ([`ReadWork::with_beside`]).
#[cfg(not(target_arch = "wasm32"))]
struct Beside {
    inner: Box<dyn Any + Send>,
    beside: Box<dyn Any + Send>,
}

/// Takes the read made beside the command's own ([`ReadWork::with_beside`]), when it is a `B`,
/// leaving the command's own read placed for it to take by its key.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn take_beside<B: 'static>(s: &mut Session) -> Option<B> {
    let Ready { key, value } = s.read_ahead.take()?;
    match value.downcast::<Beside>() {
        Ok(both) => {
            let Beside { inner, beside } = *both;
            s.read_ahead = Some(Ready { key, value: inner });
            beside.downcast::<B>().ok().map(|b| *b)
        }
        Err(value) => {
            s.read_ahead = Some(Ready { key, value });
            None
        }
    }
}

/// A read started for a command, to run on a thread of its own.
pub struct ReadAhead {
    /// What the read is called, for its progress and a cancelled run's error.
    pub name: &'static str,
    op: Authorized<CommandOp>,
    owner: Continuation,
    source: Option<rustgis_map::source::SourceLayer>,
    work: Option<ReadWork>,
    // Candidates prepared without I/O land without repeating their hit tests or notices.
    ready: Option<Ready>,
    identify: Option<Value>,
    capture_inputs: bool,
    /// A table write retains its admitted project and table identity across queue waits.
    table: Option<(u64, u32, u64)>,
    preview: Option<rustgis_data::Dataset>,
    /// Set when the edit starts ([`Self::refresh_table_input`]), carried to its landing.
    room: Option<crate::RoomMade>,
    reservation: Option<crate::undo_memory::Reservation>,
    /// The rows a layer edit copies or a row-addressed standalone-table edit names, as prepared.
    rows: Option<std::sync::Weak<rustgis_data::Table>>,
    /// Saved project model resolved when a background `model.run` was prepared, checked on
    /// queue dequeue so a model edited while waiting never starts stale work (#5877).
    #[cfg(not(target_arch = "wasm32"))]
    model: Option<Option<super::workflows::PreparedModel>>,
    /// An agent's export, which this writes instead of reading.
    #[cfg(not(target_arch = "wasm32"))]
    export: Option<Box<super::exports::ExportRun>>,
}

impl ReadAhead {
    /// An export an agent asked for, written on the thread its reads are made on and landed as
    /// the window's own exports are ([`super::exports::export_land`]), not by running `op` again.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn exporting(op: Authorized<CommandOp>, run: super::exports::ExportRun) -> Self {
        Self {
            name: run.name,
            op,
            owner: run.started().owner,
            source: None,
            work: None,
            ready: None,
            identify: None,
            // The export keeps the inputs it reads itself.
            capture_inputs: false,
            table: None,
            preview: None,
            room: None,
            reservation: None,
            rows: None,
            model: None,
            export: Some(Box::new(run)),
        }
    }

    /// The immutable registered invocation retained by this read, for queue presentation only.
    pub fn command(&self) -> Option<(&'static str, &Value)> {
        match self.op.op() {
            CommandOp::Registered { spec, params } => Some((spec.id, params)),
            _ => None,
        }
    }
    /// Identify candidates prepared by this admitted read, before pixel values arrive.
    pub fn identify_candidates(&self) -> Option<&Value> {
        self.identify.as_ref()
    }

    /// Whether this command has a read to make before it lands; otherwise landing runs it inline.
    pub fn reads(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.export.is_some() {
            return true;
        }
        self.work.is_some()
    }

    /// Keeps the rows approved in a UI preview across a queue wait. Ordinary table writes
    /// still refresh their input when they start.
    pub fn keep_preview(&mut self, dataset: rustgis_data::Dataset) {
        self.preview = Some(dataset);
    }

    /// Refreshes a table write's input immediately before its worker starts, so queued writes
    /// see earlier writes' output. The admitted operation, owner and table contents identity stay fixed;
    /// landing still rejects changes made while the worker runs. Other reads keep their input.
    ///
    /// An edit's copy is checked against memory here, with the session's history as it is now and
    /// the copies of edits still running counted (#2431): refused when it can't fit, or with
    /// older history set aside for it, freed on the worker just before it copies. Height-only
    /// surface reads and inline layer calculations check their current memory needs when they land.
    pub fn refresh_table_input(self, s: &mut Session) -> Result<Self, String> {
        self.owner.check()?;
        // An export took its inputs when it was admitted, and changes no rows.
        #[cfg(not(target_arch = "wasm32"))]
        if self.export.is_some() {
            return Ok(self);
        }
        let mut ahead = self.refresh_input(s)?;
        ahead.make_room(s)?;
        Ok(ahead)
    }

    fn make_room(&mut self, s: &mut Session) -> Result<(), String> {
        let CommandOp::Registered { spec, params } = self.op.op() else { return Ok(()) };
        s.reclaim_rooms();
        // Heights retain no destination rows, and a layer calculation uses the selection at landing.
        if self.work.as_ref().is_some_and(|work| super::surface::is_prepared_key(&work.key)) || is_layer_calculation(spec.id, params) {
            return Ok(());
        }
        let table = s.named_table(spec, params);
        let layer = s.edit_preflight_target(spec, params, s.layer_id(params).ok(), s.active_layer, table)?;
        let pending = s.room_pending();
        let Some(room) = s.room_for_edit(spec.id, spec.mutates, spec.label, layer, table, params)? else { return Ok(()) };
        if pending && room.count > 0 {
            // One edit's history out at a time, so each goes back in its place.
            s.put_back(&room, true, true);
            return Err(format!(
                "{}: not enough memory to start it while another edit is running; run it again once that one has finished",
                spec.label
            ));
        }
        self.reservation = Some(s.undo_memory.reserve(room.copy));
        s.remember_room(&room);
        self.room = Some(room);
        Ok(())
    }

    fn refresh_input(mut self, s: &Session) -> Result<Self, String> {
        let CommandOp::Registered { spec, params } = self.op.op() else { return Err("not a registered read command".into()) };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(prepared) = &self.model {
            let current = super::workflows::resolved_project_model(s, params);
            if current != *prepared {
                return Err(super::workflows::model_changed_error(prepared.as_ref(), current.as_ref(), &s.project.models));
            }
        }
        if let Some(preview) = &self.preview {
            let dataset = if let Some(table) = s.named_table(spec, params) {
                &s.project.table(table).ok_or("no table")?.dataset
            } else {
                &s.map().layer(s.layer_id(params)?).ok_or("no layer")?.dataset
            };
            if dataset.fields != preview.fields || !dataset.features.shares(&preview.features) {
                return Err("the data changed after its date preview: choose the format again".into());
            }
        }
        if let Some(rows) = &self.rows {
            let now = match self.table {
                Some((_, id, _)) => s.project.table(id).map(|t| &t.dataset.features),
                None => s.layer_id(params).ok().and_then(|id| s.map().layer(id)).map(|l| &l.dataset.features),
            };
            let now = now.map(rustgis_data::Features::allocation_key);
            if !now.is_some_and(|now| now.ptr_eq(rows)) {
                let target = if self.table.is_some() { "table" } else { "layer" };
                return Err(format!("the {target} changed while the edit was waiting: run the edit again"));
            }
        }
        // A move or turn that waited behind another starts from the pixels and the turn that one left: its plan is made again,
        // so it holds the raster the layer has now, and one that had no work when it was asked (a plain move) has the work of the
        // turn it now undoes, off the window (#5932).
        if spec.id == "raster.moveScan" {
            self.work = super::imagery::move_scan_ahead(s, params)?;
            return Ok(self);
        }
        let Some((opened, table, instance)) = self.table else { return Ok(self) };
        if s.opened != opened
            || s.named_table(spec, params) != Some(table)
            || s.project.table(table).is_none_or(|t| t.instance_id() != instance)
        {
            return Err("the table changed while the edit was waiting: run the edit again".into());
        }
        if self.preview.is_some() {
            return Ok(self);
        }
        self.work = super::edit::table_ahead(s, spec.id, params)?;
        Ok(self)
    }

    /// [`Self::run`], called on the read's own thread (which the front end starts; never the
    /// window's): a file whose coordinate system needs a datum grid RustGIS doesn't have first
    /// waits for it, when its user downloads them ([`crate::grids`]), so its features land where
    /// the grid puts them.
    pub fn run_waiting_for_grids(self, control: &std::sync::Arc<rustgis_analysis::control::Control>) -> Result<Read, String> {
        rustgis_data::raster::crs::waiting_for_grids(|| self.run(control))
    }

    /// Runs an asynchronous admitted read without holding the browser thread. The callback
    /// returns the same owned read record as `run`; landing still validates its original owner.
    #[cfg(target_arch = "wasm32")]
    pub fn run_async(self, then: Box<dyn FnOnce(Result<Read, String>) + Send>) {
        let ReadAhead { op, owner, source, work, ready, room, reservation, .. } = self;
        if let Err(error) = owner.check() {
            then(Err(error));
            return;
        }
        let Some(ReadWork { key, work, .. }) = work else {
            then(Ok(Read { op, owner, source, ready, inputs: Vec::new(), room, reservation }));
            return;
        };
        let Work::Async(work) = work else {
            then(Err("this read has no asynchronous browser path".into()));
            return;
        };
        let current = owner.clone();
        let still = std::sync::Arc::new(move || current.check().is_ok());
        let done = Box::new(move |value| {
            let result =
                owner.check().map(|_| Read { op, owner, source, ready: Some(Ready { key, value }), inputs: Vec::new(), room, reservation });
            then(result);
        });
        crate::render::rustgis_tiles::cache::with_still(still, || work(done));
    }

    /// Reads, blocking until it's done; `control` stops it and counts its progress (see
    /// [`rustgis_analysis::control`]). A read that fails gives its failure to the command, which
    /// says it as it would have; only a cancelled run (or a bug in a reader) is an error here.
    pub fn run(self, control: &std::sync::Arc<rustgis_analysis::control::Control>) -> Result<Read, String> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(run) = self.export {
            let started = run.started();
            let export = Some(Box::new((started, run.run(control))));
            let (op, owner) = (self.op, self.owner);
            return Ok(Read { op, owner, source: None, ready: None, inputs: Vec::new(), room: None, reservation: None, export });
        }
        let inputs = self.capture_inputs.then(rustgis_data::provenance::Capture::start);
        let ReadAhead { name, op, owner, source, work, mut ready, room, reservation, .. } = self;
        owner.check()?;
        let current = owner.clone();
        let still = std::sync::Arc::new(move || current.check().is_ok());
        // A bug in a reader must not take the app down.
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::render::rustgis_tiles::cache::with_still(still, || {
                rustgis_analysis::run_under(name, control, || {
                    if work.is_none() {
                        return Ok(());
                    }
                    ready = work
                        .map(|ReadWork { key, work, .. }| {
                            // History set aside for this edit is freed just before it copies.
                            let value = match &room {
                                Some(room) => room.copying(|| work.run()),
                                None => work.run(),
                            }?;
                            Ok::<_, String>(Ready { key, value })
                        })
                        .transpose()?;
                    Ok(())
                })
            })
        }))
        .unwrap_or_else(|payload| {
            let incident = rustgis_data::incident::caught(payload.as_ref());
            Err(rustgis_data::incident::message(name, false, &incident.id))
        });
        res?;
        Ok(Read {
            op,
            owner,
            source,
            ready,
            inputs: inputs.as_ref().map_or_else(Vec::new, rustgis_data::provenance::Capture::inputs),
            room,
            reservation,
            #[cfg(not(target_arch = "wasm32"))]
            export: None,
        })
    }
}

/// The read `command` makes with `p`, when the app makes it on a thread of its own before the
/// command runs. Admission precedes all preparation; even a command without an off-thread read
/// keeps its original operation for synchronous landing.
pub fn read_ahead(s: &mut Session, command: &str, p: &Value) -> Result<ReadAhead, String> {
    s.start_read(command, p)
}

/// Layer calculations have no worker and use the selection from the live layer at landing.
pub(crate) fn is_layer_calculation(command: &str, params: &Value) -> bool {
    command == "edit.calculateField" && params.get("table").is_none_or(Value::is_null)
}

/// An import of a QGIS project's first part, which the desktop app makes on a thread of its own
/// before [`read_ahead_scanned`] (`control` stops it): its file read and parsed and the web
/// addresses its layers name found, so that the window opens their logins and starts the import
/// without reading the file. Its failure (a file that isn't a project, too large) is the import's.
/// With `capture_inputs`, the files it reads (the project's, its markers' images) go to the
/// session log or recovery journal.
#[cfg(not(target_arch = "wasm32"))]
pub fn scan_import(
    p: &Value,
    control: &std::sync::Arc<rustgis_analysis::control::Control>,
    capture_inputs: bool,
) -> Result<super::qgis::ImportScan, String> {
    let mut scanned = Err(String::new());
    let capture = capture_inputs.then(rustgis_data::provenance::Capture::start);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rustgis_analysis::run_under("Import QGIS Project", control, || {
            scanned = super::qgis::scan(p);
            Ok(())
        })
    }))
    .unwrap_or_else(|payload| Err(crate::bug("Import QGIS Project", payload.as_ref())));
    let inputs = capture.as_ref().map_or_else(Vec::new, rustgis_data::provenance::Capture::inputs);
    res?;
    scanned.map(|scan| scan.with_inputs(inputs))
}

/// [`read_ahead`] for `project.importQgis`, given the project [`scan_import`] read for `p`.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_ahead_scanned(s: &mut Session, p: &Value, scan: super::qgis::ImportScan) -> Result<ReadAhead, String> {
    s.import_scanned = Some(scan);
    let read = s.start_read("project.importQgis", p);
    s.import_scanned = None;
    read
}

fn background(command: &str) -> Option<(OffTheWindow, &'static str)> {
    let mode = super::spec(command)?.off_the_window;
    let name = mode.read().map(|read| read.name).or(matches!(mode, OffTheWindow::TableEdit { .. }).then_some("Edit Table"))?;
    Some((mode, name))
}

/// The progress label of a background read or table edit.
pub(crate) fn in_background(command: &str) -> Option<&'static str> {
    background(command).map(|(_, name)| name)
}

/// Whether a read must be refused when its worker cannot start.
#[cfg(not(target_arch = "wasm32"))]
pub fn refuses_without_thread(command: &str) -> bool {
    background(command).is_some_and(|(mode, _)| {
        matches!(mode, OffTheWindow::TableEdit { .. }) || mode.read().is_some_and(|read| read.refuses_without_thread)
    })
}

/// Why `command` can't be read ahead.
pub(crate) fn not_in_background(command: &str) -> String {
    let those: Vec<_> = super::all().into_iter().filter(|spec| spec.off_the_window.read().is_some()).map(|spec| spec.id).collect();
    format!("{command} doesn't prepare background work; those that do: {}, and table edits", those.join(", "))
}

/// Picks work only for an already admitted command, retaining its exact streamed-source opening.
pub(crate) fn prepare(s: &mut Session, op: Authorized<CommandOp>, owner: Continuation) -> Result<ReadAhead, String> {
    let CommandOp::Registered { spec, params } = op.op() else { return Err("not a registered read command".into()) };
    let (mode, name) = background(spec.id).ok_or_else(|| not_in_background(spec.id))?;
    let context = ReadContext {
        command: spec.id,
        name,
        #[cfg(not(target_arch = "wasm32"))]
        native: owner.native_tool_owner(),
    };
    let mut plan = if let Some(read) = mode.read() { (read.ahead)(s, params, context)? } else { Preparation::default() };
    // Add Feature prepares a surface read for a layer and a table write for a standalone table.
    if plan.work.is_none() && matches!(mode, OffTheWindow::TableEdit { .. }) {
        plan.work = super::edit::prepare_table_edit(s, params, context)?.work;
    }
    let Preparation { work, source, ready, identify } = plan;
    let name = work.as_ref().map_or(name, |work| work.name);
    let table = super::edit::table_edit_in_background(spec.id)
        .and_then(|_| s.named_table(spec, params))
        .and_then(|id| s.project.table(id).map(|t| (s.opened, id, t.instance_id())));
    // A layer edit's worker copies the rows taken here: they must still be the layer's when it
    // starts, so the memory checked then is what it copies (#2431). A row-addressed table edit
    // (delete, or Calculate Field with `rows`) takes the same identity only as a guard: it is
    // refused if the table's row storage changed while it waited, a value edit included.
    let rows = match table {
        Some((_, id, _))
            if spec.id == "edit.delete" || (spec.id == "edit.calculateField" && params.get("rows").is_some_and(|rows| !rows.is_null())) =>
        {
            s.project.table(id).map(|t| t.dataset.features.allocation_key())
        }
        None if work.is_some() && spec.mutates && crate::edits_features(spec.id) && !super::surface::reads_in_place(s, spec.id, params) => {
            s.layer_id(params).ok().and_then(|id| s.map().layer(id)).map(|l| l.dataset.features.allocation_key())
        }
        _ => None,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let model = (spec.id == "model.run" && params.get("graph").is_none_or(Value::is_null))
        .then(|| super::workflows::resolved_project_model(s, params));
    Ok(ReadAhead {
        name,
        op,
        owner,
        source,
        work,
        ready,
        identify,
        table,
        preview: None,
        capture_inputs: s.capture_project_inputs(),
        room: None,
        reservation: None,
        rows,
        #[cfg(not(target_arch = "wasm32"))]
        model,
        #[cfg(not(target_arch = "wasm32"))]
        export: None,
    })
}

/// Consumes a completed read under its initiating owner, with ordinary command history and undo.
pub fn read_land(s: &mut Session, read: Read) -> CmdResult {
    s.finish_read(read)
}

/// Captures the archive selected now, so a queued UI read cannot retarget an index or name.
#[cfg(not(target_arch = "wasm32"))]
pub fn archive_target(s: &Session, p: &Value) -> Option<(usize, rustgis_map::TileLayer)> {
    let i = super::tiles::find(s, p).ok()??;
    let tile = s.map().tiles.get(i)?;
    tile.archive_file()?;
    Some((i, tile.clone()))
}

/// `work` as a read for the command to take under `key`, on its thread under the request predicate
/// and the open guard of the run that made it ([`rustgis_data::open_guard`]).
pub(crate) fn ahead<T: Send + 'static>(name: &'static str, key: String, work: impl FnOnce() -> T + Send + 'static) -> ReadWork {
    let still = crate::render::rustgis_tiles::cache::current_still();
    let guard = rustgis_data::open_guard::current();
    ReadWork {
        name,
        key,
        work: Work::Blocking(Box::new(move || {
            rustgis_data::open_guard::with_guard(guard, || {
                crate::render::rustgis_tiles::cache::with_optional_still(still, || Box::new(work()) as Answer)
            })
        })),
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Makes one script line's prepared result available only to its ordinary admitted invocation.
/// Restore the enclosing read on every path, including a panic raised again for its caller.
pub(crate) fn taking<T: Send + 'static>(s: &mut Session, key: &str, value: T, run: impl FnOnce(&mut Session) -> CmdResult) -> CmdResult {
    let previous = s.read_ahead.replace(Ready { key: key.into(), value: Box::new(value) });
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(s)));
    s.read_ahead = previous;
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn ahead_async<T: Send + 'static>(
    name: &'static str,
    key: String,
    start: impl FnOnce(Box<dyn FnOnce(T) + Send>) + Send + 'static,
) -> ReadWork {
    let still = crate::render::rustgis_tiles::cache::current_still();
    ReadWork {
        name,
        key,
        work: Work::Async(Box::new(move |done| {
            crate::render::rustgis_tiles::cache::with_optional_still(still, || start(Box::new(move |answer| done(Box::new(answer)))))
        })),
    }
}

/// The read placed for `key`, taken: `None` when none was, so the caller reads here.
pub(crate) fn take<T: 'static>(s: &mut Session, key: &str) -> Option<T> {
    if s.read_ahead.as_ref().is_none_or(|r| r.key != key) {
        return None;
    }
    let read = s.read_ahead.take()?;
    read.value.downcast::<T>().ok().map(|v| *v)
}

/// Borrows prepared metadata during its admitted command, without consuming the value.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn peek<'a, T: 'static>(s: &'a Session, key: &str) -> Option<&'a T> {
    s.read_ahead.as_ref().filter(|r| r.key == key)?.value.downcast_ref()
}

/// What `read` prepared, when it is a `T`, for a test to look at before it lands: its own read,
/// under any read made beside it ([`ReadWork::with_beside`]).
#[cfg(test)]
pub(crate) fn prepared<T: 'static>(read: &Read) -> Option<&T> {
    let value = &read.ready.as_ref()?.value;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(both) = value.downcast_ref::<Beside>() {
        return both.inner.downcast_ref::<T>();
    }
    value.downcast_ref::<T>()
}

/// Whether a read is placed for `key`, without taking it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn placed_for(s: &Session, key: &str) -> bool {
    s.read_ahead.as_ref().is_some_and(|r| r.key == key)
}

#[cfg(test)]
mod tests {
    /// A read made beside a command's own (a native raster's style, one of the files its
    /// admission checked) runs under the open guard of the run that made it, as the read does
    /// (#4005).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_read_beside_runs_under_the_open_guard_of_its_run() {
        use rustgis_data::open_guard::{Guard, current, with_guard};
        let guard = Guard::new(Vec::new(), &[], "run it yourself in RustGIS");
        let made = with_guard(Some(guard), || super::ahead("Add Data", "key".into(), || ()).with_beside(|| current().is_some()));
        let super::Work::Blocking(work) = made.work;
        let read = work().downcast::<super::Beside>().unwrap();
        assert_eq!(read.beside.downcast_ref::<bool>(), Some(&true));
        assert!(current().is_none());
    }
}
