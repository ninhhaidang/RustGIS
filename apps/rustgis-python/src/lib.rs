//! Python bindings to the RustGIS engine: the native half of the `rustgis` package on PyPI.
//!
//! The surface is deliberately small. Everything RustGIS does is a command with an id and JSON
//! parameters, so the module exposes `run(id, params_json) -> result_json` and leaves the Pythonic
//! API (keyword arguments, `geopandas`, Jupyter display) to `python/rustgis/__init__.py`. The few
//! things that aren't commands are here too: the map as PNG bytes, a layer as GeoJSON, and the
//! notices commands leave behind.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};
use rustgis_engine::data::cmd_error::CmdError;
use rustgis_engine::data::loss::LossCode;
use rustgis_engine::data::subject::Subject;
use rustgis_engine::{Project, Session};
use serde_json::Value;
use std::io::Write;
use std::sync::{Arc, Mutex};

#[cfg(feature = "test-stores")]
mod test_support;

create_exception!(_rustgis, RustGISError, PyException, "A RustGIS command or file operation failed.");

/// A layer as Python names it: by id (a `Layer` keeps its id), or by name.
#[derive(FromPyObject)]
enum LayerRef {
    Id(u32),
    Name(String),
}

/// Engine commands also change process-global connection activations. Before releasing the GIL,
/// Python implicitly serialized these calls across sessions; retain that ordering without keeping
/// unrelated Python code waiting. Always acquire this before a session lock, and release both
/// before calling Python (including diagnostic logging).
static NATIVE_OPERATIONS: Mutex<()> = Mutex::new(());

fn with_native<T: Send>(py: Python<'_>, operation: impl FnOnce() -> T + Send) -> T {
    py.detach(move || {
        let _native = NATIVE_OPERATIONS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        operation()
    })
}

/// Runs `operation`, a bug in it told as its failure, named by `what` it does.
fn caught<T>(what: &str, operation: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation))
        .unwrap_or_else(|payload| Err(rustgis_engine::data::incident::bug(what, payload.as_ref())))
}

/// The store `use_saved_secrets` reads: the system keychain. A build for the Python tests
/// (`--features test-stores`) reads the store the tests installed instead, and never the
/// user's keychain.
#[cfg(not(feature = "test-stores"))]
fn saved_store() -> impl rustgis_engine::data::secrets::SecretStore + 'static {
    rustgis_keychain::Keychain::default()
}

#[cfg(feature = "test-stores")]
fn saved_store() -> impl rustgis_engine::data::secrets::SecretStore + 'static {
    test_support::installed()
}

/// Tells the Python user something went on without a saved secret, through the `rustgis` logger
/// at WARNING. Never fails and never raises: the caller already has an operation result that a
/// diagnostic must not replace, so a logging hook that raises (or no usable `logging`) falls back
/// to stderr. Logging, unlike `warnings`, doesn't drop a repeated message from the same place, so
/// every session that has something to say says it.
fn report(py: Python<'_>, messages: Vec<String>) {
    for message in messages {
        let logged = py
            .import("logging")
            .and_then(|logging| logging.call_method1("getLogger", ("rustgis",)))
            .and_then(|logger| logger.call_method1("warning", ("%s", message.as_str())));
        if logged.is_err() {
            let _ = writeln!(std::io::stderr(), "rustgis: warning: {message}");
        }
    }
}

/// One RustGIS session: a project with its maps, layers, undo history and selection.
///
/// Usable from any thread (Jupyter delivers a widget's messages on one of its own). Native calls
/// take turns across all sessions because connection activations are process-global. The work
/// and lock waits release the GIL, so unrelated Python threads keep running during a long call.
#[pyclass(frozen, module = "rustgis._rustgis")]
struct Engine {
    /// Only ever locked with the GIL released: a thread that waited for the lock while holding the
    /// GIL would deadlock with the one that has it and needs the GIL to finish.
    session: Mutex<Session>,
    /// What the session's store reported (the first failure of the keychain, a preferences file
    /// that couldn't be read), waiting to be logged by the call that is running or the next one.
    diagnostics: Arc<Mutex<Vec<String>>>,
    /// Classified losses not yet raised as warnings, and where collecting them last stopped (the
    /// notice mark and the session's loss counts). Only locked inside the session's lock.
    losses: Mutex<Losses>,
}

impl Engine {
    /// Runs `operation` on the session, then sets aside the losses it reported for the thread that
    /// called it, under the same lock, so a call on another thread can't take them.
    fn with_session<T: Send>(&self, py: Python<'_>, operation: impl FnOnce(&mut Session) -> T + Send) -> T {
        with_native(py, || {
            let mut session = self.session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let result = operation(&mut session);
            self.losses.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).collect(&session);
            result
        })
    }

    /// [`Engine::with_session`] for an operation that can fail: a bug in it fails it too, as one in
    /// a command does, and doesn't reach Python as a panic no `except Exception` catches.
    fn attempt<T: Send>(
        &self,
        py: Python<'_>,
        what: &str,
        operation: impl FnOnce(&mut Session) -> Result<T, String> + Send,
    ) -> Result<T, String> {
        self.with_session(py, |session| caught(what, || operation(session)))
    }

    /// Logs what the session's store reported since the last call. Done after the operation, with
    /// its result in hand, by every method that can read the store.
    fn flush(&self, py: Python<'_>) {
        let messages = std::mem::take(&mut *self.diagnostics.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        if !messages.is_empty() {
            report(py, messages);
        }
    }
}

/// See [`Engine::losses`].
struct Losses {
    /// `(kind, code, text)` for the thread whose call reported it.
    pending: Vec<(std::thread::ThreadId, (String, String, String))>,
    mark: u64,
    given: Vec<(LossCode, u64)>,
}

impl Losses {
    /// Sets aside the losses `session` gave since the last call, for the calling thread. It runs
    /// after each native call; the notice mark and the counts taken then keep the tally right
    /// whatever has drained the queue since. One the queue no longer keeps (past its last 200) is
    /// set aside as one entry per code that says how many ([`Session::losses_not_kept`]).
    fn collect(&mut self, session: &Session) {
        let thread = std::thread::current().id();
        let kept: Vec<(LossCode, String)> =
            session.notices_since(self.mark).iter().filter_map(|n| n.loss().map(|code| (code, n.text.clone()))).collect();
        for (code, lost) in session.losses_not_kept(self.mark, &self.given) {
            let spec = code.spec();
            let text = format!("{lost} further {} notice(s) were not kept", spec.id);
            self.pending.push((thread, (spec.kind.id().into(), spec.id.into(), text)));
        }
        self.pending.extend(kept.into_iter().map(|(code, text)| (thread, (code.spec().kind.id().into(), code.spec().id.into(), text))));
        self.mark = session.notice_mark();
        self.given = session.losses_given().to_vec();
    }
}

/// The exception for a failure: its message, with `code`, `subject` and `outcome` where known.
fn failure(py: Python<'_>, error: impl Into<CmdError>) -> PyErr {
    let error = error.into();
    let exception = RustGISError::new_err(error.message().to_string());
    let value = exception.value(py);
    let subject = error.subject().map(|subject| match subject {
        Subject::Layer { id } => {
            let subject = PyDict::new(py);
            subject.set_item("kind", "layer").and_then(|()| subject.set_item("id", id)).map(|()| subject)
        }
        Subject::Feature { layer, fingerprint } => {
            let subject = PyDict::new(py);
            subject
                .set_item("kind", "feature")
                .and_then(|()| subject.set_item("layer", layer))
                .and_then(|()| subject.set_item("fingerprint", fingerprint.to_string()))
                .map(|()| subject)
        }
    });
    // `RustGISError` is a fresh `PyException` subclass with an instance `__dict__`, so `setattr`
    // can only fail under OOM or if user code replaced the class attributes with read-only
    // descriptors; keeping the message and class-default `None` avoids masking the failure.
    let _ = subject.transpose().and_then(|subject| value.setattr("subject", subject));
    let _ = value.setattr("code", error.code().map(|code| code.spec().id));
    let _ = value.setattr("outcome", error.outcome().id());
    exception
}

#[pymethods]
impl Engine {
    /// An empty session; `use_saved_secrets` reads the desktop app's saved connections, and
    /// asks the system keychain for a secret only when a command needs one.
    #[new]
    #[pyo3(signature = (use_saved_secrets=false))]
    fn new(py: Python<'_>, use_saved_secrets: bool) -> Self {
        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let sink = diagnostics.clone();
        // Opting in reads the preferences file, so it runs without the GIL; it reads no secret.
        let session = with_native(py, move || {
            let mut session = Session::new(Project::default());
            if use_saved_secrets {
                let _ = rustgis_engine::prefs::opt_in(&mut session, saved_store(), move |message| {
                    sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(message);
                });
            }
            session
        });
        let losses = Losses { pending: Vec::new(), mark: session.notice_mark(), given: session.losses_given().to_vec() };
        let engine = Engine { session: Mutex::new(session), diagnostics, losses: Mutex::new(losses) };
        engine.flush(py);
        engine
    }

    /// Runs command `id` with `params` (JSON text) and returns its result as JSON text.
    fn run(&self, py: Python<'_>, id: &str, params: &str) -> PyResult<String> {
        let params: Value = if params.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(params).map_err(|e| PyValueError::new_err(format!("parameters aren't JSON: {e}")))?
        };
        let result = self.with_session(py, |session| {
            session
                .run_detailed(id, &params)
                .map(|value| value.to_string())
                .map_err(|e| e.map_message(|e| rustgis_engine::data::error::ErrorCode::with_context(&e, id)))
        });
        self.flush(py);
        result.map_err(|e| failure(py, e))
    }

    /// Writes a startup setting, optionally conditioned on the generation of its last write.
    #[pyo3(signature = (key, params, expected=None))]
    fn _write_setting(
        &self,
        py: Python<'_>,
        key: &str,
        params: &str,
        expected: Option<u64>,
    ) -> PyResult<Option<rustgis_engine::data::SettingWrite>> {
        let params: Value = serde_json::from_str(params).map_err(|e| PyValueError::new_err(e.to_string()))?;
        let value = params.get(key).ok_or_else(|| PyValueError::new_err("missing process setting"))?;
        let command = match key {
            "threads" => "gp.threads",
            "mib" => "gp.readBudget",
            _ => return Err(RustGISError::new_err("unknown process setting")),
        };
        let written = with_native(py, || rustgis_engine::cmd::workflows::write_process_setting(command, value, expected))
            .map_err(|e| RustGISError::new_err(format!("{command}: {e}")))?;
        // As `gp.readBudget` itself does, a cap the memory can't give in full goes in the notices.
        if command == "gp.readBudget"
            && let Some(note) = rustgis_engine::data::source::read_budget::lowered_note()
        {
            self.with_session(py, |session| session.notify(note, false));
        }
        Ok(written)
    }

    /// The map as a PNG: `width` and `height` in pixels (the view's own size when left out) at
    /// `dpi` (96 when left out).
    #[pyo3(signature = (width=None, height=None, dpi=None))]
    fn render_png<'py>(&self, py: Python<'py>, width: Option<f64>, height: Option<f64>, dpi: Option<f64>) -> PyResult<Bound<'py, PyBytes>> {
        let result = self.attempt(py, "Drawing the map", |session| {
            session.follow_style_view();
            rustgis_engine::cmd::share::map_png(session, width, height, dpi)
        });
        self.flush(py);
        result.map(|png| PyBytes::new(py, &png)).map_err(|e| failure(py, e))
    }

    /// Layer `layer` of the active map as GeoJSON text: an id, or a name (a name that is a number
    /// is read as an id after the names). All its features (a layer read in place, which holds
    /// only the features of the last view, is read whole from its source, and rows that couldn't
    /// be read are said), or only its selected ones when `selected`.
    #[pyo3(signature = (layer, selected=false))]
    fn layer_geojson(&self, py: Python<'_>, layer: LayerRef, selected: bool) -> PyResult<String> {
        let result = self.attempt(py, "Writing the layer as GeoJSON", |session| {
            let map = session.map();
            let found = match &layer {
                LayerRef::Id(id) => map
                    .layer(*id)
                    .ok_or_else(|| rustgis_engine::data::error::ErrorCode::LayerNotFound.message(format!("no layer with id {id}"))),
                LayerRef::Name(name) => map
                    .layer_by_name(name)
                    .or_else(|| name.trim().parse::<u32>().ok().and_then(|id| map.layer(id)))
                    .ok_or_else(|| rustgis_engine::data::error::ErrorCode::LayerNotFound.message(format!("no layer named '{name}'"))),
            }?;
            if !selected && found.is_streamed() {
                // Source metadata was reported when this layer opened. A fresh whole read may
                // discover further notes, which must survive this boundary without replaying those.
                let opened_notes: Vec<rustgis_engine::data::loss::Note> = found
                    .source
                    .as_ref()
                    .and_then(|source| source.info())
                    .map(|info| info.notes.iter().map(|note| note.clone().prefixed(&info.name)).collect())
                    .unwrap_or_default();
                let (ds, report) =
                    found.load_all_reported().map_err(|e| rustgis_engine::data::error::ErrorCode::with_context(&e, &found.name))?;
                let name = found.name.clone();
                if report.skipped > 0 {
                    session.say(rustgis_engine::cmd::whole::unread_note(&name, report.skipped));
                }
                // A Z/M loss this export says from its read; one said only when the layer opened
                // isn't said here again, so the export's own note says it.
                let mut read_zm = false;
                for message in report.messages.into_iter().filter(|message| !opened_notes.contains(message)) {
                    read_zm |= message.loss == Some(rustgis_engine::data::loss::LossCode::DroppedZm);
                    session.say(message);
                }
                // What GeoJSON, in WGS 84, lacks of it, as an export to GeoJSON says it; a Z/M loss
                // the read just said isn't said again, as the file writer leaves it
                // (`share::coalesce_read_zm`).
                let target = format!("{name} as GeoJSON");
                let generic = rustgis_engine::data::zm_export_note([&ds], &target).filter(|_| read_zm);
                for note in rustgis_engine::data::export_notes_holding(
                    [(&ds, ds.lonlat_extent())],
                    &target,
                    rustgis_engine::data::raster::Crs::LonLat,
                    rustgis_engine::data::ZmHeld::Heights,
                ) {
                    if generic.as_ref() != Some(&note) {
                        session.say(note);
                    }
                }
                // GeoJSON is longitude/latitude, whatever system the source holds its coordinates in;
                // a feature with a place that can't be given there is in it without its geometry.
                let (lonlat, unplaced) = ds.in_lonlat_leaving_out()?;
                if let Some(note) = rustgis_engine::data::io::geojson_names_note(&ds, &target) {
                    session.say(note);
                }
                if let Some(note) = rustgis_engine::data::unplaced_note(&format!("{name} as GeoJSON"), &ds.name, unplaced) {
                    session.say(note);
                }
                return rustgis_engine::data::io::to_geojson_text(&lonlat).map_err(|e| e.to_string());
            }
            if !selected {
                let (lonlat, unplaced) = found.dataset.in_lonlat_leaving_out()?;
                let text = rustgis_engine::data::io::to_geojson_text(&lonlat).map_err(|e| e.to_string())?;
                let target = format!("{} as GeoJSON", found.name);
                let mut notes = rustgis_engine::data::export_notes_holding(
                    [(&found.dataset, found.dataset.lonlat_extent())],
                    &target,
                    rustgis_engine::data::raster::Crs::LonLat,
                    rustgis_engine::data::ZmHeld::Heights,
                );
                notes.extend(rustgis_engine::data::io::geojson_names_note(&found.dataset, &target));
                let unplaced = rustgis_engine::data::unplaced_note(&target, &found.name, unplaced);
                for note in notes {
                    session.say(note);
                }
                if let Some(note) = unplaced {
                    session.say(note);
                }
                return Ok(text);
            }
            let mut ds = rustgis_engine::data::Dataset::new(found.name.clone(), found.geometry_type(), found.dataset.fields.clone());
            ds.zm_dropped = found.dataset.zm_dropped;
            // Copied in longitude/latitude, the system a new dataset holds its coordinates in:
            // exactly through WGS 84, as the whole layer's GeoJSON is, whatever map it is shown on.
            // A layer whose system can't be converted fails only with a geometry to convert, as
            // it did when each geometry was converted on its own.
            // A geometry with a place that can't be given there is left out, and counted.
            let to = found.dataset.lonlat_conversion();
            let heights = found.dataset.heights_to(rustgis_engine::data::raster::Crs::LonLat);
            let (mut unplaced, mut measured, mut high) = (0usize, 0usize, 0usize);
            for r in found.selection.iter().filter_map(|&i| found.dataset.features.row(i)) {
                // Of the row in the layer: one left out without its geometry loses its measures too.
                measured += rustgis_engine::data::ZmHeld::Heights.left_out([r]);
                let shape = match r.geometry() {
                    Some(g) => {
                        let to = to.as_ref().map_err(|e| format!("{}: {e}", found.name))?;
                        let place = |g| rustgis_engine::data::Dataset::geometry_to_lonlat_by(to, &g).map(std::borrow::Cow::into_owned);
                        // Converted vertex for vertex, so its heights and measures are the copy's
                        // too, and `drops` counts nothing: they are dropped only for another number
                        // of vertices. Heights above the ellipsoid are above WGS 84's there.
                        let mut drops = rustgis_engine::data::ZmDrops::default();
                        let shape = match r.shape().filter(|_| r.zm().is_some()) {
                            Some(shape) => {
                                // Refused where no height can be, rather than each shape left out.
                                if rustgis_engine::data::has_height(r) {
                                    heights.check().map_err(|e| format!("{}: {e}", found.name))?;
                                }
                                heights.moved_by(shape, place, &mut drops).ok()
                            }
                            None => place(g.into_owned()).ok().map(rustgis_engine::data::Shape::flat),
                        };
                        unplaced += usize::from(shape.is_none());
                        shape
                    }
                    None => None,
                };
                let at = ds.features.len();
                ds.push(None, r.values().map(|v| v.to_value()).collect());
                if let Some(shape) = shape {
                    high += usize::from(rustgis_engine::data::has_height(r));
                    ds.features.set_shape(at, Some(shape), &mut rustgis_engine::data::ZmDrops::default());
                }
            }
            let text = rustgis_engine::data::io::to_geojson_text(&ds).map_err(|e| e.to_string())?;
            // The selected rows lack what the layer's do: said of the layer, whose system and body
            // the copy in longitude/latitude no longer holds, at the selected rows' places.
            let target = format!("{} as GeoJSON", ds.name);
            // The measures and the vertical system GeoJSON leaves out are of the selected rows alone.
            let vertical = rustgis_engine::data::vertical_left_out_of(
                &found.dataset,
                high,
                &target,
                rustgis_engine::data::raster::Crs::LonLat,
                rustgis_engine::data::ZmHeld::Heights,
            );
            // `Both` suppresses the whole-layer measure note (`measured` counts selected rows
            // below); any vertical note is filtered out in favour of `vertical` above.
            for note in rustgis_engine::data::export_notes_holding(
                [(&found.dataset, ds.extent())],
                &target,
                rustgis_engine::data::raster::Crs::LonLat,
                rustgis_engine::data::ZmHeld::Both,
            ) {
                if note.loss != Some(rustgis_engine::data::loss::LossCode::DroppedVerticalCrs) {
                    session.say(note);
                }
            }
            if let Some(note) = vertical {
                session.say(note);
            }
            if let Some(note) = rustgis_engine::data::zm_left_out_of(&ds.name, measured, &target, rustgis_engine::data::ZmHeld::Heights) {
                session.say(note);
            }
            if let Some(note) = rustgis_engine::data::io::geojson_names_note(&ds, &target) {
                session.say(note);
            }
            if let Some(note) = rustgis_engine::data::unplaced_note(&target, &ds.name, unplaced) {
                session.say(note);
            }
            Ok::<String, String>(text)
        });
        self.flush(py);
        result.map_err(|e| failure(py, e))
    }

    /// The project as `.rgis` JSON text, as `project.saveAs` writes it (what `project.openText`
    /// opens). This save-equivalent output retains a bounded same-process restore snapshot;
    /// repeated identical text replaces that snapshot. Unfinished imports are refused.
    fn project_json(&self, py: Python<'_>) -> PyResult<String> {
        let result = self.attempt(py, "Writing the project", |session| {
            let (text, report) = session.project.saved_text(None)?;
            for notice in report.notices() {
                session.notify(notice, false);
            }
            Ok::<_, String>(text)
        });
        self.flush(py);
        result.map_err(|e| failure(py, e))
    }

    /// Private bridge output: never remembered, and never includes keys in widget state.
    fn _peer_text(&self, py: Python<'_>) -> PyResult<(String, u32, Vec<String>)> {
        let result = self.attempt(py, "Writing the project", |session| {
            let (text, report) = session.peer_text(rustgis_engine::Peer::Bridge)?;
            let addresses = report.layer_addresses();
            let notices = report.notices_without_layer_addresses();
            Ok::<_, String>((text, addresses, notices))
        });
        self.flush(py);
        result.map_err(|e| failure(py, e))
    }

    /// Private bridge ingress bypasses the saved-text cache and creates no User authority.
    fn _open_peer_text(&self, py: Python<'_>, text: String) -> PyResult<()> {
        let result = self.attempt(py, "Opening the project", |session| {
            let report = session.open_peer_text(rustgis_engine::Peer::Bridge, &text)?;
            for notice in report.notices() {
                session.notify(notice, false);
            }
            Ok::<_, String>(())
        });
        self.flush(py);
        result.map_err(|e| failure(py, e))
    }

    /// The classified losses this thread's calls reported since it last asked, as
    /// `(kind, code, text)`, oldest first, which the package raises as warnings; `take_notices`
    /// still returns them too.
    fn _take_losses(&self, py: Python<'_>) -> Vec<(String, String, String)> {
        let thread = std::thread::current().id();
        let losses = &self.losses;
        // This thread's own call set them aside under the session's lock and has returned, so
        // only their own lock is needed: taking them doesn't wait for another session's work.
        py.detach(|| {
            let mut losses = losses.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let (mine, others) = std::mem::take(&mut losses.pending).into_iter().partition(|(t, _)| *t == thread);
            losses.pending = others;
            mine.into_iter().map(|(_, loss)| loss).collect::<Vec<_>>()
        })
    }

    /// The notices commands have given since the last call (a file's warnings, a tool's
    /// summary): `(text, is_error)` pairs, oldest first.
    fn take_notices(&self, py: Python<'_>) -> Vec<(String, bool)> {
        let notices: Vec<(String, bool)> = self.with_session(py, |session| {
            // A client made on a background thread since the last command may have chosen the trust.
            session.notice_trust();
            session.notices.drain(..).map(|n| (n.text, n.error)).collect()
        });
        self.flush(py);
        notices
    }
}

/// Loads the plugins installed for the desktop app, so their commands and tools run here too.
/// Returns the problems found, one message per plugin that couldn't load.
#[pyfunction]
fn load_plugins(py: Python<'_>) -> Vec<String> {
    // Reads and compiles the installed plugins' files: no reason to hold the GIL for it.
    with_native(py, || {
        caught("Loading the installed plugins", || Ok(rustgis_engine::cmd::plugins::load_installed())).unwrap_or_else(|bug| vec![bug])
    })
}

/// Private entry point for the `rustgis-mcp` package's console script (`rustgis._cli:mcp`). Runs
/// `rustgis-cli` on `args` as the whole work of a standalone process (installing the panic hook
/// and stopping session plugins on exit) and releases the GIL until it returns. Not part of the
/// typed Python API (`_rustgis.pyi`) and not meant to be called alongside an active `Session`.
#[pyfunction]
fn _command_line(py: Python<'_>, args: Vec<String>) -> u8 {
    py.detach(|| rustgis_cli::main_with(args))
}

/// Where the desktop app's MCP server listens when nothing else is set, and the file that keeps its
/// token, for `rustgis.connect()`. Reads neither, and makes no token.
#[pyfunction]
fn _mcp_http() -> (u16, Option<std::path::PathBuf>) {
    use rustgis_assistant::relay;
    (relay::default_http_port(), relay::http_token_path())
}

#[pymodule]
fn _rustgis(m: &Bound<'_, PyModule>) -> PyResult<()> {
    // Datum grids: RustGIS's own folder, then those PROJ uses on this computer (#2032 A4).
    rustgis_engine::data::raster::crs::use_grid_folders();
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    let error = m.py().get_type::<RustGISError>();
    // Every `RustGISError` has these, one raised in Python too.
    for part in ["code", "subject", "outcome"] {
        error.setattr(part, m.py().None())?;
    }
    m.add("RustGISError", error)?;
    m.add_class::<Engine>()?;
    m.add_function(wrap_pyfunction!(load_plugins, m)?)?;
    m.add_function(wrap_pyfunction!(_command_line, m)?)?;
    m.add_function(wrap_pyfunction!(_mcp_http, m)?)?;
    #[cfg(feature = "test-stores")]
    test_support::register(m)?;
    Ok(())
}
