//! Exports that write a file from what the session shares (a layer's features, a raster's
//! pixels, a copy of the map or project to draw). A script or the command line writes it where
//! the command is called; the app writes it on a thread of its own with progress and Cancel
//! (#1291 step 3): [`export_start`] reads the session, [`ExportRun::run`] writes the file, and
//! [`export_land`] says what was written, as the command would have. The admitted operation owns
//! preparation, file commit and delivery; a completed write remains written even if delivery
//! is subsequently refused.
//!
//! The browser has no filesystem to write a path in ([`Session::downloads_files`]): there
//! [`write_here`] names the export after the path's file, its work gives the bytes back instead
//! of writing them ([`place`]), and the front end offers them as a download, as it does a tool's
//! file output (`gp.fileDelivered`). A command that saves, packages or shares a file at once
//! ([`file_command`], [`download_command`]) is downloaded the same way, and one that needs the
//! file to stay where it is refuses.

use std::borrow::Cow;
use std::io::Write;
use std::sync::Arc;

use rustgis_data::capped::Limit;
use rustgis_data::{DataError, Dataset};
use serde::Serialize;
use serde_json::Value;

use crate::{CmdResult, OffTheWindow, Session};

/// What an export wrote: the command's answer, and what it says of the file (the last says it
/// was exported, unless `then` says it).
pub struct Wrote {
    pub(crate) answer: Value,
    /// What it says once written, each loss with its code.
    pub(crate) notes: rustgis_data::loss::Notes,
    /// Drawing diagnostics available before the session finalizer, with their original severity.
    pub(crate) diagnostics: Vec<(rustgis_data::diagnostics::Severity, String)>,
    /// What `then` says, in English, for the diagnostic of a refused completion: source failures,
    /// and the places and layers the drawing couldn't give.
    pub(crate) refused_notes: rustgis_data::loss::Notes,
    /// A physical write completed, even if authority to deliver its result is later refused.
    /// With `download` it is the download's name, and nothing is written yet.
    pub(crate) written_path: Option<String>,
    /// The file's bytes when it is downloaded rather than written ([`place`]): what it says
    /// (`notes`, `then`) is said once the front end has taken the download.
    pub(crate) download: Option<Arc<Vec<u8>>>,
    /// What it does to the session once written, after its notes, and adds to its answer (a
    /// GeoPackage table replaced: the layers reading it read it again).
    pub(crate) then: Option<Then>,
    /// Authority retained for delivery from the native export worker.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) owner: Option<crate::policy::Continuation>,
    /// The coordinate systems the worker thread used, as (definition, label), for the session to
    /// say which needed a missing datum grid (`Session::say_grid_notes`).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) crs_used: Vec<(String, String)>,
    /// The coordinate systems the worker thread converted coordinates through that a missing
    /// datum grid placed then, as (definition, label), for the session to say
    /// (`Session::note_grid_conversions`).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) crs_converted: Vec<(String, String)>,
}

impl Wrote {
    /// The mosaic list a STAC download saved, when it saved one.
    pub fn saved_list(&self) -> Option<&str> {
        self.answer.get("list").and_then(Value::as_str)
    }

    /// What it will say or has said of the file, as plain text.
    pub(crate) fn completion_notes(&self) -> Vec<String> {
        self.notes
            .texts()
            .chain(self.diagnostics.iter().map(|(_, text)| text.as_str()))
            .chain(self.refused_notes.texts())
            .map(str::to_string)
            .collect()
    }

    /// How many of its notes report each loss, for a completion that is refused.
    fn losses(&self) -> Vec<(rustgis_data::loss::LossCode, usize)> {
        let mut losses: Vec<(rustgis_data::loss::LossCode, usize)> = Vec::new();
        for code in self.notes.iter().chain(self.refused_notes.iter()).filter_map(|note| note.loss) {
            match losses.iter_mut().find(|(c, _)| *c == code) {
                Some((_, n)) => *n += 1,
                None => losses.push((code, 1)),
            }
        }
        losses
    }
}

/// Completes an export on the live session and may update its answer. A field package's finalizer
/// checks that its home still accepts the new area or identity before installing the staged file.
pub(crate) type Then = Box<dyn FnOnce(&mut Session, &mut Value) -> Result<(), String> + Send>;

/// The writing of an export, its inputs read: it needs no session.
pub(crate) type Work = Box<dyn FnOnce() -> Result<Wrote, String> + Send>;

/// What an export reads of the session, and the work that writes its file.
pub(crate) type Start = fn(&Session, &Value) -> Result<Work, String>;

/// What an export changes in the session before [`Start`] reads it, such as opening a saved login.
/// Runs synchronously on the caller's thread after admission and before `with_node` installs the
/// continuation and request predicate, so only a web-login identity change made by this step
/// updates the node's web runtime snapshot.
pub(crate) type Opens = fn(&mut Session, &Value) -> Result<(), String>;

fn background_export(command: &str) -> Option<(&'static str, &'static str, Start)> {
    let spec = super::spec(command)?;
    let OffTheWindow::Export { name, start, .. } = spec.off_the_window else { return None };
    Some((spec.id, name, start))
}

/// `command` and what it is called, when the app writes its file on another thread (see
/// [`export_start`]).
pub fn runs_in_background(command: &str) -> Option<(&'static str, &'static str)> {
    background_export(command).map(|(id, name, _)| (id, name))
}

/// Whether the export `command` an agent asks for with `p` is written off the window, as the
/// window's own is: not where it answers with its text for want of a path (a mesh is capped at a
/// million vertices), nor a map whose style's own view is still to load, which moves it first.
pub(crate) fn writes_off_the_window(s: &Session, command: &str, p: &Value) -> bool {
    match command {
        "data.convert" | "imagery.mesh" => p.get("path").and_then(Value::as_str).is_some(),
        "share.exportMap" => s.style_view.is_none(),
        _ => true,
    }
}

/// Why the background export `command` can't start with `p` (whose `path` may be the name a file
/// is suggested by), as far as it is known without its work: asked before a person is asked where
/// to save it.
pub fn refusal(s: &Session, command: &str, p: &Value) -> Option<String> {
    let (_, _, start) = background_export(command)?;
    start(s, p).err()
}

/// The commands that write their file at `path`.
pub(crate) const AT_PATH: &[&str] = &[
    "share.exportRaster",
    "share.exportMap",
    "share.exportLayer",
    "share.exportTable",
    "share.export3d",
    "layout.export",
    "report.export",
    "presentation.export",
    "project.saveTemplate",
    "project.package",
    "map.save",
    "map.package",
    "gp.package",
    "layer.save",
    "offline.package",
    "data.convert",
    "map.exportOrbit",
    "map.exportBlock",
    "map.extractTiles",
    "time.export",
    "layout.save",
    "report.save",
    "report.saveTemplate",
    "presentation.save",
    "notebook.save",
    "style.save",
    "style.exportQgis",
    "ramp.save",
    "task.save",
    "bookmark.save",
    "raster.saveCurve",
    "project.newTemplate",
    "dl.package",
    "imagery.hostedImagery",
    "imagery.mesh",
    "model.export",
    "animation.export",
    "share.webMap",
    "share.webLayer",
    "share.webStyle",
    "share.locator",
    "share.geodataService",
    "share.webTool",
    "share.webScene",
    "share.linkChart",
    "project.exportLog",
    "raster.georeference",
    "raster.project",
    "raster.rasterize",
    "raster.mosaic",
];

/// The parameter naming the file a command or tool writes, and that file as given (#4005): its
/// admission binds it, so the writers check it again as they write it ([`rustgis_data::open_guard`]),
/// whether or not the command can list every other file it reads. A tool that makes a file writes
/// it at its `output` ([`super::gp::writes_files`]). `None` for anything else, and for a tool that
/// writes its file under its own name.
pub(crate) fn destination<'a>(id: &str, params: &'a Value, tool: Option<&rustgis_analysis::ToolSpec>) -> Option<(&'static str, &'a str)> {
    let key = match tool {
        Some(spec) if super::gp::writes_files(spec) => "output",
        Some(_) => return None,
        None if id == "layout.publication" => "coverage",
        None if id == "stac.download" => "folder",
        None if AT_PATH.contains(&id) => "path",
        None => return None,
    };
    // Bound as its writer writes it: `path` as given (a mosaic's trimmed), `output` and `coverage`
    // trimmed.
    let given = params.get(key)?.as_str()?;
    let path = if key == "path" && id != "raster.mosaic" { given } else { given.trim() };
    (!given.trim().is_empty()).then_some((key, path))
}

/// Refuses a `file:` URL as the file a command or tool writes, before it does any work (#6330): the
/// writers take a path as given, so they would look for a folder named `file:`.
pub(crate) fn refuse_url_output(id: &str, params: &Value, tool: Option<&rustgis_analysis::ToolSpec>) -> Result<(), String> {
    let path = match id {
        // They write at `path` too, but aren't bound by [`destination`].
        "project.save" | "project.saveAs" | "project.sessionScript" | "gp.historyCode" | "gp.historyScript" | "stac.exportScript" => {
            params.get("path").and_then(Value::as_str)
        }
        "snapshot" => crate::policy::snapshot_save_path(params),
        _ => destination(id, params, tool).map(|(_, path)| path),
    };
    if path.is_some_and(|path| path.trim().get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))) {
        return Err("give a plain filesystem path for the output, not a file: URL".into());
    }
    Ok(())
}

/// Puts an export's finished file where it goes: written at `path`, or, when it is downloaded
/// (`download`, [`Session::downloads_files`]), given back for [`Wrote::download`]. The bytes are
/// never copied: a file a layer holds is shared with the download.
pub(crate) fn place(download: bool, path: &str, bytes: impl Into<Arc<Vec<u8>>>) -> Result<Option<Arc<Vec<u8>>>, String> {
    let bytes = bytes.into();
    if download {
        return Ok(Some(bytes));
    }
    rustgis_data::io::write_atomic(std::path::Path::new(path), &bytes).map_err(|e| io_error(&e, path))?;
    Ok(None)
}

/// Preserve a typed storage cause at the output boundary, without classifying guard refusals
/// or cancellation by their diagnostic text. Unclassified errors retain their system detail.
pub(crate) fn io_error(error: &std::io::Error, context: impl std::fmt::Display) -> String {
    output_io_error(error, context, false)
}

fn output_io_error(error: &std::io::Error, context: impl std::fmt::Display, reads_input: bool) -> String {
    use rustgis_data::error::ErrorCode;
    let Some(code) = ErrorCode::of_io(error) else {
        return DataError::Format(error.to_string()).with_context(context);
    };
    let primary = match code {
        ErrorCode::FileNotFound if reads_input => "A file or folder needed to write the output could not be found. Choose an existing output folder and check that the input files are still available, then try again.".to_string(),
        ErrorCode::FileNotFound => "A file or folder needed to write the output could not be found. Choose an existing output folder and try again.".to_string(),
        _ => format!("{} {}", code.spec().meaning, code.spec().action),
    };
    code.message(format!("{primary}\n\n{context}: {}", rustgis_data::io_text(error)))
}

/// A writer may also fail while reading its input; retain the typed cause and original context.
pub(crate) fn data_error(error: &DataError, context: impl std::fmt::Display) -> String {
    match error {
        DataError::Io(error) => output_io_error(error, context, true),
        _ => error.with_context(context),
    }
}

/// The most files that wait for download at once.
pub(crate) const MAX_DOWNLOADS: usize = 8;

/// The room for one more download: what the files waiting leave of the most bytes they may hold
/// in all ([`Session::download_room`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Room {
    pub(crate) bytes: usize,
    /// What the files already waiting hold.
    pub(crate) waiting: usize,
}

impl Room {
    /// Why `path`'s file, stopped as it passed the room, can't be downloaded, and what to do.
    pub(crate) fn refusal(self, path: &str) -> String {
        let cap = mib(self.bytes.saturating_add(self.waiting));
        if self.waiting == 0 {
            format!("{path}: stopped once the file passed the {cap} MiB a command can download in the browser; {SMALLER}")
        } else {
            format!(
                "{path}: stopped once the file passed what is left of the {cap} MiB that downloads can hold in the browser, {} MiB of it taken by those already waiting; split the task, model, or script into smaller runs, {SMALLER}",
                mib(self.waiting)
            )
        }
    }

    /// `path`'s file as `make` encodes it, stopped as soon as it passes the room, so no more of
    /// it is ever held.
    pub(crate) fn encode<T>(self, path: &str, make: impl FnOnce(&Limit) -> rustgis_data::Result<T>) -> Result<T, String> {
        let limit = Limit::new(self.bytes);
        make(&limit).map_err(|e| if limit.passed() { self.refusal(path) } else { data_error(&e, path) })
    }
}

/// What `make` makes of a file held to the limit it is given. Where the file is downloaded
/// (`download`: the room it has, and its name) that is the room, and a file stopped as it passed
/// it is refused as such; where it is written, there is no limit but memory.
pub(crate) fn held_to<T, E: std::fmt::Display>(
    download: Option<(Room, &str)>,
    make: impl FnOnce(&Limit) -> Result<T, E>,
) -> Result<T, String> {
    let limit = download.map_or_else(Limit::none, |(room, _)| Limit::new(room.bytes));
    make(&limit).map_err(|why| match download {
        Some((room, path)) if limit.passed() => room.refusal(path),
        _ => why.to_string(),
    })
}

/// What to do about a file too large to download.
pub(crate) const SMALLER: &str = "make a smaller file (fewer features or layers, a smaller size or fewer pages), or use the desktop app";

/// The file a command makes at once ([`file_command`]): the path it is for, and, where it is
/// downloaded, the room it has. A file that is written has no limit here but memory.
#[derive(Clone, Copy)]
pub(crate) struct Output<'a> {
    pub(crate) path: &'a str,
    room: Option<Room>,
}

impl<'a> Output<'a> {
    /// A file that is written, or kept in the session: nothing limits it here.
    pub(crate) const UNLIMITED: Output<'static> = Output { path: "", room: None };

    /// A file the front end gets from the session itself, held to the room a download has where
    /// files are downloaded. Its name isn't known until it is made, so a refusal calls it `path`,
    /// what kind of file it is.
    pub(crate) fn here(s: &Session, path: &'a str) -> Result<Output<'a>, String> {
        Ok(Output { path, room: s.download_room()? })
    }

    /// Whether it is held to a limit: downloaded, to a front end that has one.
    pub(crate) fn limited(self) -> bool {
        self.most() != NO_DOWNLOAD_LIMIT
    }

    /// Whether it is made to be downloaded.
    pub(crate) fn downloads(self) -> bool {
        self.room.is_some()
    }

    /// [`held_to`] for this file.
    pub(crate) fn held_to<T, E: std::fmt::Display>(self, make: impl FnOnce(&Limit) -> Result<T, E>) -> Result<T, String> {
        held_to(self.room.map(|room| (room, self.path)), make)
    }

    /// The most bytes it may come to.
    pub(crate) fn most(self) -> usize {
        self.room.map_or(usize::MAX, |room| room.bytes)
    }

    /// Why it can't be downloaded, having passed the room.
    pub(crate) fn refusal(self) -> String {
        self.room.map_or_else(|| format!("{}: the file would be too large", self.path), |room| room.refusal(self.path))
    }

    /// Refuses once `held` bytes of the file, or of what it is made of, pass the room.
    pub(crate) fn check(self, held: usize) -> Result<(), String> {
        if held > self.most() { Err(self.refusal()) } else { Ok(()) }
    }

    /// The file `write` makes, stopped as soon as it passes the room.
    pub(crate) fn file(self, write: impl FnOnce(&mut dyn Write) -> Result<(), String>) -> Result<Vec<u8>, String> {
        self.file_up_to(usize::MAX, || self.refusal(), write)
    }

    /// [`Output::file`] for a kind of file that holds `most` bytes, refused past them with
    /// `too_large`; where the room is less, past that, with its refusal.
    pub(crate) fn file_up_to(
        self,
        most: usize,
        too_large: impl FnOnce() -> String,
        write: impl FnOnce(&mut dyn Write) -> Result<(), String>,
    ) -> Result<Vec<u8>, String> {
        let limit = Limit::new(most.min(self.most()));
        let made = made_within(&limit, write);
        if limit.passed() {
            return Err(if self.most() < most { self.refusal() } else { too_large() });
        }
        made
    }

    /// `value` as compact JSON, stopped at the room.
    pub(crate) fn json<T: Serialize + ?Sized>(self, value: &T) -> Result<Vec<u8>, String> {
        self.file(|out| serde_json::to_writer(out, value).map_err(|e| e.to_string()))
    }

    /// `value` as indented JSON, stopped at the room.
    pub(crate) fn json_pretty<T: Serialize + ?Sized>(self, value: &T) -> Result<Vec<u8>, String> {
        self.file(|out| serde_json::to_writer_pretty(out, value).map_err(|e| e.to_string()))
    }

    /// A zip archive whose entries are made one at a time ([`Parts`]).
    pub(crate) fn parts(self) -> Parts<'a> {
        Parts { out: self, held: 0, entries: Vec::new() }
    }
}

/// The file `write` makes within `limit` ([`Limit::file`]), or why it didn't, in its own words.
fn made_within(limit: &Limit, write: impl FnOnce(&mut dyn Write) -> Result<(), String>) -> Result<Vec<u8>, String> {
    let mut failed = None;
    let made = limit.file(|out| {
        // A serializer writes a token at a time, each a call into `out` and a look at the limit.
        let mut pieces = std::io::BufWriter::with_capacity(16 << 10, out);
        match write(&mut pieces) {
            Ok(()) => Ok(pieces.flush()?),
            Err(why) => {
                // What is left unwritten goes with the file, rather than be written as it is dropped.
                let _ = pieces.into_parts();
                failed = Some(why);
                Err(DataError::Format(String::new()))
            }
        }
    });
    made.map_err(|e| failed.unwrap_or_else(|| e.code().map_or_else(|| e.to_string(), |code| code.message(&e))))
}

/// The entries of a zip archive as they are made, together held to its file's room, then the
/// archive made within what they leave of it ([`rustgis_data::zip::write_within`]).
pub(crate) struct Parts<'a> {
    out: Output<'a>,
    held: usize,
    entries: Vec<(String, Vec<u8>)>,
}

impl Parts<'_> {
    /// Adds the entry `name` that `write` makes, stopped as the entries pass the room.
    pub(crate) fn make(&mut self, name: String, write: impl FnOnce(&mut dyn Write) -> Result<(), String>) -> Result<(), String> {
        let limit = Limit::new(self.out.most().saturating_sub(self.held));
        let made = made_within(&limit, write);
        if limit.passed() {
            return Err(self.out.refusal());
        }
        self.push(name, made?)
    }

    /// Adds the entry `name`, made already, refused once the entries pass the room.
    pub(crate) fn push(&mut self, name: String, mut bytes: Vec<u8>) -> Result<(), String> {
        // Spare room counts against the archive's limit while it is made.
        bytes.shrink_to_fit();
        self.held = self.held.saturating_add(bytes.len());
        self.out.check(self.held)?;
        self.entries.push((name, bytes));
        Ok(())
    }

    /// The archive of the entries.
    pub(crate) fn zip(self) -> Result<Vec<u8>, String> {
        match self.out.room {
            None => rustgis_data::zip::write(&self.entries),
            Some(room) => room.encode(self.out.path, |limit| rustgis_data::zip::write_within(&self.entries, limit)),
        }
    }
}

/// `bytes` in MiB, rounded up.
pub(crate) fn mib(bytes: usize) -> usize {
    bytes.div_ceil(1 << 20)
}

/// The most feature storage a layer read in place may take while its download is made, and the
/// most the files waiting for download may hold. The features and the file are held at once, in
/// the browser's memory. A fixed figure: the browser can't say what memory it has free, so
/// `rustgis_data::memory::planned` would give its floor there.
pub const MAX_DOWNLOAD_BYTES: usize = 256 << 20;

/// What [`Session::offer_files`] is given for files that nothing limits but memory.
pub const NO_DOWNLOAD_LIMIT: usize = usize::MAX;

/// Every feature of layer `l`, read in place, for a file made in memory to be downloaded: refused
/// past [`MAX_DOWNLOAD_BYTES`] of features, before any is read when the source's count alone says
/// so. A definition query is applied after the read, so it doesn't make the read smaller. Where
/// the file has no limit, neither has the read.
pub(super) fn read_for_download(l: &rustgis_map::Layer, room: Room) -> Result<(Dataset, rustgis_map::Unreadable), String> {
    if room.bytes == NO_DOWNLOAD_LIMIT { l.load_all_counted() } else { read_for_download_after(l, 0) }
}

/// [`read_for_download`] for a file made of several layers, `held` bytes of whose features were
/// read before this one's: together they are held to [`MAX_DOWNLOAD_BYTES`].
pub(super) fn read_for_download_after(l: &rustgis_map::Layer, held: usize) -> Result<(Dataset, rustgis_map::Unreadable), String> {
    let needs = if held == 0 { "the layer needs" } else { "with the layers read before it, the layer needs" };
    let refusal = format!(
        "{}: {needs} more than the {} MiB of features the web app reads for a download; zoom in, select the features you need, use Make Layer From Selected Features and export that layer, or use the desktop app",
        l.name,
        MAX_DOWNLOAD_BYTES >> 20
    );
    l.load_all_counted_up_to(MAX_DOWNLOAD_BYTES.saturating_sub(held) as u64, &refusal)
}

/// Export `command`'s parameters when its file is downloaded: `path` cut to the download's name,
/// with what to say of that once it is downloaded. A Shapefile, several files, is downloaded as
/// a `.zip`. Refused here, before anything is read, for a path with no file name and for the
/// formats the browser can't write.
fn for_download<'a>(command: &str, p: &'a Value) -> Result<(Cow<'a, Value>, Vec<String>), String> {
    // No path, or parameters that aren't an object: the export says what it needs.
    let Some(path) = super::ps(p, "path") else { return Ok((Cow::Borrowed(p), Vec::new())) };
    let mut name = path.rsplit(['/', '\\']).next().unwrap_or_default().to_string();
    if matches!(name.as_str(), "" | "." | "..") {
        return Err(format!(
            "{path}: the browser downloads a file under the name its path ends in, and this one has none; end it in a file name, such as map.png"
        ));
    }
    let folder = name != path;
    let mut notes = Vec::new();
    if matches!(command, "share.exportLayer" | "share.exportTable") {
        let named = std::path::Path::new(&name);
        match named.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
            "gpkg" => {
                return Err(format!(
                    "{path}: the web app can't write GeoPackage files; export to .geojson, .csv, .fgb, .parquet, .zip (a Shapefile), .kml, .kmz, .gpx or .xlsx, which it downloads, or use the desktop app"
                ));
            }
            "shp" => {
                name = named.with_extension("zip").to_string_lossy().into_owned();
                notes.push(format!("{name}: a Shapefile is several files, so the browser downloads them in one .zip"));
            }
            _ => {}
        }
    }
    if folder {
        notes.push(format!("{name}: the browser chooses where downloads go, so the folder in '{path}' wasn't used"));
    }
    let mut p = p.clone();
    if let Some(params) = p.as_object_mut() {
        params.insert("path".into(), Value::String(name));
    }
    Ok((Cow::Owned(p), notes))
}

/// Exports that render map, layout, report, presentation or scene text with installed fonts.
fn uses_fonts(command: &str) -> bool {
    matches!(
        command,
        "share.exportMap"
            | "layout.export"
            | "report.export"
            | "presentation.export"
            | "map.exportOrbit"
            | "map.exportBlock"
            | "animation.export"
    )
}

/// Why a font-drawing export is refused while the CJK font folders are still being scanned.
const CJK_PENDING: &str = "CJK font folder scan is still running; try exporting again in a moment";

/// What is said of an export during which that scan started.
const CJK_STARTED: &str = "CJK font folder scan started during this export; re-run it once the scan finishes if CJK text is missing.";

/// `build`'s result, and whether a CJK font folder scan started while it ran: watched only for a
/// `command` that draws with installed fonts ([`uses_fonts`]). The caller says [`CJK_STARTED`]
/// when one did.
fn built_with_fonts<T>(command: &str, build: impl FnOnce() -> T) -> (T, bool) {
    if uses_fonts(command) { rustgis_render::fonts::track_pending_cjk(build) } else { (build(), false) }
}

#[cfg(test)]
thread_local! {
    static TEST_CJK_SCAN_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn cjk_scan_pending() -> bool {
    #[cfg(test)]
    if TEST_CJK_SCAN_PENDING.get() {
        return true;
    }
    rustgis_render::fonts::cjk_roots_pending()
}

/// `command`'s export written here: it says what it wrote. Where files are downloaded
/// ([`Session::downloads_files`]) it answers that the download is pending instead, and says what
/// it wrote when the front end acknowledges it.
pub(crate) fn write_here(s: &mut Session, p: &Value, command: &str) -> CmdResult {
    let (_, name, start) = background_export(command).ok_or_else(|| format!("{command} isn't an export"))?;
    if uses_fonts(command) && cjk_scan_pending() {
        return Err(CJK_PENDING.into());
    }
    // Only an export that takes a path is named after it (Publish to Source writes the layer's
    // own source, and says itself what the browser can't do).
    let takes_path = s.registry.get(command).and_then(|c| c.param_keys()).is_some_and(|keys| keys.contains(&"path"));
    let (p, renamed) = if s.downloads_files() && takes_path { for_download(command, p)? } else { (Cow::Borrowed(p), Vec::new()) };
    let owner = s.continuation()?;
    owner.check()?;
    let current = owner.clone();
    let still = std::sync::Arc::new(move || current.check().is_ok());
    // The probe keeps authority checks at file commit even when the user cannot cancel this run.
    let control = if s.stoppable { rustgis_analysis::control::Control::stoppable() } else { rustgis_analysis::control::Control::new() };
    let (mut wrote, pending_cjk) = crate::render::rustgis_tiles::cache::with_still(still, || {
        // Stopped with the run that called it too (a script's, a task's), whose probe its own
        // control takes the place of.
        let outer = rustgis_data::progress::current();
        let work = start(s, &p)?;
        let work: Work = Box::new(move || {
            let _stop = rustgis_data::progress::also_stop_with(outer);
            work()
        });
        let (res, hit) = built_with_fonts(command, || written_under(name, &control, work));
        Ok::<_, String>((res?, hit))
    })?;
    if pending_cjk {
        wrote.diagnostics.push((rustgis_data::diagnostics::Severity::Warning, CJK_STARTED.into()));
    }
    if let Err(why) = s.check_continuation(&owner) {
        // A download not yet offered wrote nothing.
        let written = wrote.written_path.as_deref().filter(|_| wrote.download.is_none());
        say_refused_losses(s, written, &wrote.losses());
        return Err(completion_with_notes(command, written, &wrote.completion_notes(), why));
    }
    if wrote.download.is_some() {
        for (i, note) in renamed.into_iter().enumerate() {
            wrote.notes.insert(i, note);
        }
        return super::gp::queue_export(s, wrote);
    }
    said(s, wrote)
}

/// A file a command makes at once, on the thread that runs it ([`file_command`]).
pub(crate) struct Made {
    pub(crate) bytes: Vec<u8>,
    /// What the command answers once the file is written, or its download is taken.
    pub(crate) answer: Value,
    /// What it says once the file is out, after what making it said.
    pub(crate) notes: rustgis_data::loss::Notes,
    /// The line saying the file is out. Without one, a download says it was offered.
    pub(crate) done: Option<String>,
    /// What a download does to the session once taken.
    pub(crate) taken: Option<Box<dyn FnOnce(&mut Session) + Send>>,
}

impl Made {
    /// `bytes`, answered with `answer`, with nothing more to say of them.
    pub(crate) fn new(bytes: Vec<u8>, answer: Value) -> Self {
        Made { bytes, answer, notes: Default::default(), done: None, taken: None }
    }
}

/// The sources of the layers of a copy's maps that `of` takes by their instance, each with its
/// layer's.
fn sources(copy: &mut Session, of: impl Fn(u64) -> bool) -> impl Iterator<Item = (u64, &mut rustgis_map::source::SourceLayer)> {
    copy.project.maps.iter_mut().filter(move |m| of(m.instance_id())).flat_map(|m| &mut m.layers).filter_map(|l| {
        let instance = l.instance_id();
        Some((instance, l.source.as_mut()?))
    })
}

/// The work of an export whose file `build` makes from a copy of the session, on the thread it runs
/// on: for a file made of much of the project, whose maker says things and draws as it goes. The
/// copy shares the layers' rows and pixels, and what is said on it is said where the export lands.
///
/// A layer whose source had failed before is missing from the picture of a map it `draws` (their
/// instances), and is reported; one of another map only if it fails as the file is made.
pub(crate) fn copied_export(
    s: &Session,
    p: &Value,
    draws: &[u64],
    build: impl FnOnce(&mut Session, &Value, Output<'_>) -> Result<Made, String> + Send + 'static,
) -> Result<Work, String> {
    let path = super::ps(p, "path").ok_or("path is required")?.to_string();
    let room = s.download_room()?;
    let (copy, p, draws) = (super::layout::preview::output_copy(s), p.clone(), draws.to_vec());
    Ok(Box::new(move || {
        // Bound first, so it is dropped after the copy.
        let (_rows, mut copy) = copy();
        let failed_before: std::collections::HashSet<u64> =
            sources(&mut copy, |map| !draws.contains(&map)).filter(|(_, s)| s.error.is_some()).map(|(instance, _)| instance).collect();
        let (mut held, mut notes) = (None, rustgis_data::loss::Notes::new());
        let written = build(&mut copy, &p, Output { path: &path, room }).and_then(|made| {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            held = place(room.is_some(), &path, made.bytes)?;
            notes = made.notes;
            Ok(made.answer)
        });
        let ok = written.is_ok();
        // Said again whole, so each keeps its translation and what it is of.
        let said = copy.take_said(path.clone().into());
        for (_, source) in sources(&mut copy, |_| true).filter(|(instance, _)| failed_before.contains(instance)) {
            source.error = None;
        }
        let mut wrote = drawn(&copy.project.maps, Vec::new(), written, path).inspect_err(|_| {
            // Cancelled: nothing it said is said.
            for (_, source) in sources(&mut copy, |_| true) {
                source.unsay_opening();
            }
        })?;
        wrote.notes.extend(notes);
        wrote.refused_notes.extend(said.iter().map(|n| rustgis_data::loss::Note { loss: n.loss(), text: n.text.clone(), tally: None }));
        // The files of tile layers whose headers' losses it said: not said again as the map shows them.
        let headers: Vec<_> = copy
            .project
            .maps
            .iter()
            .flat_map(|m| {
                m.tiles.iter().filter(|t| !t.headers_said.is_empty()).map(|t| (m.instance_id(), t.instance_id(), t.headers_said.clone()))
            })
            .collect();
        // And the rasters whose reading it said, one still being read on the map among them.
        let rasters: Vec<_> = copy
            .project
            .maps
            .iter()
            .flat_map(|m| &m.layers)
            .filter_map(|l| Some((l.instance_id(), l.raster.as_ref().filter(|r| r.has_said_reading())?.clone())))
            .collect();
        // And the streamed layers whose reads' losses it said.
        let streamed: Vec<_> = sources(&mut copy, |_| true)
            .filter(|(_, source)| source.has_read_notes())
            .map(|(instance, source)| (instance, source.clone()))
            .collect();
        let exported = wrote.then.take();
        wrote.then = Some(Box::new(move |s: &mut Session, answer: &mut Value| {
            let mark = s.notice_mark();
            for notice in said {
                // The reliefs it says as they land are said here too (given back if it is withdrawn).
                for relief in &notice.reliefs {
                    s.reliefs_landing.remove(relief);
                }
                s.relay_notice(notice);
            }
            // Of a file that failed too: what is said above is said once.
            for (map, tile, files) in headers {
                let live = s.project.maps.iter_mut().filter(|m| m.instance_id() == map).flat_map(|m| &mut m.tiles);
                for t in live.filter(|t| t.instance_id() == tile) {
                    for file in files.iter().filter(|f| !t.headers_said.contains(*f)).cloned().collect::<Vec<_>>() {
                        t.headers_said.push(file);
                    }
                }
            }
            for (instance, copied) in streamed {
                let live = s.project.maps.iter_mut().flat_map(|m| &mut m.layers).find(|l| l.instance_id() == instance);
                if let Some(source) = live.and_then(|l| l.source.as_mut()) {
                    source.read_notes_said_by(&copied);
                }
            }
            for (instance, copied) in rasters {
                let live = s.project.maps.iter_mut().flat_map(|m| &mut m.layers).find(|l| l.instance_id() == instance);
                if let Some(raster) = live.and_then(|l| l.raster.as_mut()) {
                    raster.reading_said_by(&copied);
                }
            }
            if ok {
                // What landed on the map meanwhile is said with the file, as a command says it.
                s.notice_landed_rasters();
                s.retain_written_notices(mark);
            }
            exported.map_or(Ok(()), |then| then(s, answer))
        }));
        Ok(Wrote { download: held, ..wrote })
    }))
}

/// `command`'s file, made by `build` for the path it is given: written there, or, where files are
/// downloaded ([`Session::downloads_files`]), offered as a download ([`download_command`]).
pub(crate) fn file_command(
    s: &mut Session,
    command: &str,
    p: &Value,
    build: impl FnOnce(&mut Session, Output<'_>) -> Result<Made, String>,
) -> CmdResult {
    if s.downloads_files() {
        return download_command(s, command, p, build);
    }
    // A file drawn with installed fonts waits for their folders to be read, as the downloaded
    // one does, and says when a scan started while it was drawn.
    if uses_fonts(command) && cjk_scan_pending() {
        return Err(CJK_PENDING.into());
    }
    let mark = s.notice_mark();
    let path = super::ps(p, "path").ok_or("path is required")?;
    let out = Output { path, room: None };
    let (made, pending_cjk) = built_with_fonts(command, || build(s, out));
    let made = made?;
    rustgis_data::io::write_atomic(std::path::Path::new(path), &made.bytes).map_err(|e| io_error(&e, path))?;
    for note in made.notes {
        s.say(note);
    }
    if pending_cjk {
        s.warn(CJK_STARTED);
    }
    s.retain_written_notices(mark);
    if let Some(done) = made.done {
        s.notify_written(done);
    }
    Ok(made.answer)
}

/// Queues the file `build` makes for the front end to offer as a download, under the file name
/// `p`'s path ends in. `build` is given that name and the room the downloads waiting leave
/// ([`Session::download_room`], refused before anything is made when no more can wait), and
/// makes the file within it. The answer says it is pending, with what will be said of it; that
/// is said, and `command`'s answer given, once the front end has taken the download
/// (`gp.fileDelivered`). A download not taken says only why.
pub(crate) fn download_command(
    s: &mut Session,
    command: &str,
    p: &Value,
    build: impl FnOnce(&mut Session, Output<'_>) -> Result<Made, String>,
) -> CmdResult {
    if uses_fonts(command) && cjk_scan_pending() {
        return Err(CJK_PENDING.into());
    }
    let (p, renamed) = for_download(command, p)?;
    let name = super::ps(&p, "path").ok_or("path is required")?.to_string();
    let owner = s.continuation()?;
    owner.check()?;
    let out = Output { path: &name, room: s.download_room()? };
    // What making the file says waits with it.
    let (made, held) = s.holding_notices(|s| {
        let (made, pending_cjk) = built_with_fonts(command, || build(s, out));
        let mut made = made?;
        for note in std::mem::take(&mut made.notes) {
            s.say(note);
        }
        if pending_cjk {
            s.warn(CJK_STARTED);
        }
        Ok::<_, String>(made)
    });
    let made = match made.and_then(|made| s.check_continuation(&owner).map(|()| made)) {
        Ok(made) => made,
        // No file: said as a command that fails says it.
        Err(why) => {
            for notice in held {
                s.relay_notice(notice);
            }
            return Err(why);
        }
    };
    let said: Vec<String> = held.iter().map(|notice| notice.text.clone()).collect();
    // Said if the queue refuses the file, as when it isn't made.
    let unsent = held.clone();
    let Made { bytes, answer, done, taken, .. } = made;
    // A front end that offers the file says so itself.
    let done = (!s.offers_files()).then(|| done.unwrap_or_else(|| format!("Download offered: {name}")));
    let then: Then = Box::new(move |s: &mut Session, _: &mut Value| {
        if let Some(taken) = taken {
            taken(s);
        }
        if let Some(done) = done {
            s.notify_written(done);
        }
        let mark = s.notice_mark();
        for notice in held {
            s.relay_notice(notice);
        }
        s.retain_written_notices(mark);
        Ok(())
    });
    let wrote = Wrote {
        answer,
        notes: renamed.into_iter().collect(),
        diagnostics: Vec::new(),
        refused_notes: Default::default(),
        written_path: Some(name),
        download: Some(Arc::new(bytes)),
        then: Some(then),
        #[cfg(not(target_arch = "wasm32"))]
        owner: None,
        #[cfg(not(target_arch = "wasm32"))]
        crs_used: Vec::new(),
        #[cfg(not(target_arch = "wasm32"))]
        crs_converted: Vec::new(),
    };
    let mut out = match super::gp::queue_export(s, wrote) {
        Ok(out) => out,
        Err(why) => {
            for notice in unsent {
                s.relay_notice(notice);
            }
            return Err(why);
        }
    };
    if let Some(messages) = out["messages"].as_array_mut() {
        messages.extend(said.into_iter().map(Value::String));
    }
    Ok(out)
}

/// Refuses, where files are downloaded, a `path` a command would write for a layer to read its
/// pixels from: a download can't be read back.
pub(crate) fn no_layer_file(s: &Session, p: &Value) -> Result<(), String> {
    match super::ps(p, "path").map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) if s.downloads_files() => Err(format!(
            "{path}: the web app can't write a file for the layer to read; leave out path (the project keeps the result), then download it with share.exportRaster"
        )),
        _ => Ok(()),
    }
}

/// Refuses a `path` a raster would be written at when the session reads what is there: a layer's or
/// a table's source, a local tile archive, the open project ([`super::gp::refuse_own_source`]). Said
/// before anything is read or made. A download goes to no file here.
pub(crate) fn not_own_source(s: &Session, path: Option<&str>) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path.filter(|_| !s.downloads_files()) {
        super::gp::refuse_own_source(s, std::path::Path::new(path)).map_err(|why| format!("{path}: {why}"))?;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (s, path);
    Ok(())
}

/// Refuses a `path` a raster would be written at when an `.aux.xml` sidecar is beside it already, which
/// would override what the file says when it is opened again. Said before anything is made;
/// [`refuse_sidecar`] looks again as the file lands. The browser writes no file there.
pub(crate) fn no_old_sidecar(path: Option<&str>) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path {
        let file = std::path::Path::new(path);
        refuse_sidecar(file, false)?;
        // A link's file is the one written over, there yet or not, and may have a sidecar of its own.
        let target = rustgis_data::io::link_target(file).map_err(|e| io_error(&e, path))?;
        if target != file {
            refuse_sidecar(&target, false)?;
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = path;
    Ok(())
}

/// Refuses to put a raster at `path` under an `.aux.xml` sidecar, by either name one is read by:
/// one that was there, or one that appeared as the file was made (`landing`).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn refuse_sidecar(path: &std::path::Path, landing: bool) -> Result<(), String> {
    use rustgis_data::raster::pam;
    let shown = path.display().to_string();
    let revision = pam::Revision::of(path).map_err(|e| {
        let error = io_error(&e, &shown);
        format!("{error}; could not check for an .aux.xml sidecar. Choose another output name and retry")
    })?;
    if revision == pam::Revision::embedded_only() {
        return Ok(());
    }
    Err(if landing {
        format!("{shown}: an .aux.xml sidecar appeared during writing. Move it aside or choose another output name and retry")
    } else {
        format!("{shown}: an .aux.xml sidecar beside it would override the new file. Move it aside or choose another output name")
    })
}

/// Keeps a completed file visible when its result cannot be delivered to the session.
pub(crate) fn completion_refused(written_path: Option<&str>, why: String) -> String {
    match written_path {
        Some(path) => format!("Exported {path}; completion was refused: {why}"),
        None => why,
    }
}

/// A committed export's format notices remain part of its refusal diagnostic; its finalizer
/// stays blocked, so reporting the write cannot update a revoked layer's record.
fn completion_with_notes(command: &str, written_path: Option<&str>, notes: &[String], why: String) -> String {
    let Some(path) = written_path else { return why };
    let mut message = if command == "source.publish" {
        format!("Published {path}; completion was refused: {why}; the layer's record wasn't updated; add the file again to compare it")
    } else if command == "pg.exportLayer" {
        format!("Exported to {path}; completion was refused: {why}")
    } else {
        completion_refused(Some(path), why)
    };
    for note in notes {
        message.push('\n');
        message.push_str(note);
    }
    message
}

/// Says, with its code, each loss of a file that was written though its completion was refused.
/// The error lists the notes themselves ([`completion_with_notes`]), as text.
fn say_refused_losses(s: &mut Session, written_path: Option<&str>, losses: &[(rustgis_data::loss::LossCode, usize)]) {
    let Some(path) = written_path else { return };
    let mark = s.notice_mark();
    for (code, count) in losses {
        let spec = code.spec();
        let text = crate::notice_text::NoticeText::format(
            "{path}: {count} notice(s) of a loss in the written file ({code}): {meaning}",
            [
                ("path", path.to_string().into()),
                ("count", count.to_string().into()),
                ("code", spec.id.to_string().into()),
                ("meaning", crate::notice_text::NoticeText::term(spec.meaning)),
            ],
        );
        s.notify_loss(*code, text);
    }
    s.retain_written_notices(mark);
}

/// `work` under `control`, as [`rustgis_analysis::run_under`] runs it, except that a file once
/// placed is written: a Cancel that comes after the last step doesn't turn it into a failure.
fn written_under(name: &str, control: &std::sync::Arc<rustgis_analysis::control::Control>, work: Work) -> Result<Wrote, String> {
    let mut wrote = None;
    let res = rustgis_analysis::run_under(name, control, || work().map(|w| wrote = Some(w)));
    match wrote {
        Some(w) => Ok(w),
        None => Err(res.err().unwrap_or_else(|| format!("{name} wrote nothing"))),
    }
}

/// Says what an export wrote, and gives its answer (or the failure its `then` says).
pub(super) fn said(s: &mut Session, wrote: Wrote) -> CmdResult {
    let Wrote { mut answer, notes, diagnostics, then, written_path, .. } = wrote;
    let mark = s.notice_mark();
    say(s, diagnostics);
    if written_path.is_some() {
        s.retain_written_notices(mark);
    }
    for note in notes {
        if written_path.is_some() {
            s.say_written(note);
        } else {
            s.say(note);
        }
    }
    if let Some(then) = then {
        rustgis_data::provenance::without(|| then(s, &mut answer))?;
    }
    Ok(answer)
}

/// Lands an export drawn on a copy of the map or project (Export Map, Export Layout): what
/// drawing it said, with each notice's severity; the streamed layers whose source failed on the
/// copy, reported for this export even when the screen already said them. Matching live layers
/// keep the failure marked said so subsequent screen frames do not repeat it;
/// then that it was written to `path`, or why not. A cancelled one says only that it was cancelled.
pub(crate) fn drawn(
    maps: &[rustgis_map::Map],
    notices: Vec<(rustgis_data::diagnostics::Severity, String)>,
    written: Result<Value, String>,
    path: String,
) -> Result<Wrote, String> {
    if let (Err(e), Err(_)) = (&written, rustgis_data::progress::check()) {
        return Err(e.clone());
    }
    // Held layers' places the drawing couldn't give in longitude/latitude ([`rustgis_map::Layer::unplaced`]):
    // drawn without them, and said of this export, as the screen says them of the map.
    let (mut unplaced, mut partly, mut undrawn) = (0usize, Vec::new(), Vec::new());
    for m in maps {
        for l in &m.layers {
            use crate::notice_text::NoticeText;
            let named = [("map", m.name.clone().into()), ("layer", l.name.clone().into())];
            // Only the layers this export drew: a hidden one, or a map the layout doesn't
            // show, keeps a count from an earlier drawing.
            match l.unplaced_drawn() {
                Some(Ok(n)) if *n > 0 => {
                    unplaced += n;
                    let [map, layer] = named;
                    partly
                        .push(NoticeText::format("map '{map}', layer '{layer}' ({count})", [map, layer, ("count", n.to_string().into())]));
                }
                Some(Err(e)) => {
                    let [map, layer] = named;
                    undrawn.push(NoticeText::format("map '{map}', layer '{layer}': {error}", [map, layer, ("error", e.clone().into())]));
                }
                _ => {}
            }
        }
    }
    // Each by its live layer, with the source it failed on: one the user removed, or opened
    // afresh meanwhile (`SourceLayer::same_opening`), is left as it is.
    let failed: Vec<_> = maps
        .iter()
        .flat_map(|m| &m.layers)
        .filter_map(|l| {
            let src = l.source.as_ref()?;
            Some((l.instance_id(), l.name.clone(), src.error.clone()?, src.clone()))
        })
        .collect();
    // What the export's own reads of its layers lost or assumed, said of this export even when the
    // screen or an earlier one already said it.
    let noted: Vec<_> = maps
        .iter()
        .flat_map(|m| &m.layers)
        .filter_map(|l| {
            let src = l.source.as_ref().filter(|src| written.is_ok() && !src.read_notes().is_empty())?;
            Some((l.instance_id(), l.name.clone(), src.clone()))
        })
        .collect();
    use crate::notice_text::NoticeText;
    let mut lost = Vec::new();
    if written.is_ok() {
        if unplaced > 0 {
            lost.push(NoticeText::format(
                "{path}: {features} feature(s) have a place that can't be given in longitude/latitude, drawn without it ({layers})",
                [("path", path.clone().into()), ("features", unplaced.to_string().into()), ("layers", crate::listed_text(partly))],
            ));
        }
        if !undrawn.is_empty() {
            lost.push(NoticeText::format(
                "{path}: {count} layer(s) aren't drawn, as their system can't be given in longitude/latitude: {layers}",
                [("path", path.clone().into()), ("count", undrawn.len().to_string().into()), ("layers", crate::listed_text(undrawn))],
            ));
        }
    }
    // Every output needs its own counted notice, independent of screen suppression.
    let mut source_errors = Vec::new();
    let mut linked = 0;
    for (_, name, error, source) in &failed {
        let path = source.linked_file();
        linked += usize::from(path.is_some());
        if source_errors.len() < 5 {
            source_errors.push(match path {
                Some(path) => NoticeText::format(
                    "{name}: {path} ({error})",
                    [("name", name.clone().into()), ("path", path.to_string().into()), ("error", error.clone().into())],
                ),
                None => NoticeText::format("{name}: {error}", [("name", name.clone().into()), ("error", error.clone().into())]),
            });
        }
    }
    let source_notice = NoticeText::source_errors(failed.len(), source_errors, linked)
        .map(|message| NoticeText::format("{path}: {message}", [("path", path.clone().into()), ("message", message)]));
    let mut refused_notes: rustgis_data::loss::Notes = lost
        .iter()
        .map(|text| rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedGeometry, text.english()))
        .chain(source_notice.iter().map(|text| rustgis_data::loss::Note::plain(text.english())))
        .collect();
    refused_notes.extend(noted.iter().flat_map(|(_, name, src)| src.read_notes().clone().prefixed(name)));
    let written_path = written.is_ok().then(|| path.clone());
    let answer = written.as_ref().map_or(Value::Null, Value::clone);
    let then: Then = Box::new(move |s: &mut Session, _: &mut Value| {
        for (instance, _, error, copied) in failed {
            let live = s.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).find(|l| l.instance_id() == instance);
            if let Some(src) = live.and_then(|l| l.source.as_mut())
                && src.same_opening(&copied)
            {
                src.error.get_or_insert(error);
                // The export reports this failure below; the screen need not say it again.
                if src.error == copied.error {
                    let _ = src.error_unsaid();
                }
            }
        }
        let mark = s.notice_mark();
        for (instance, name, mut copied) in noted {
            let notes = copied.take_read_notes();
            let live = s.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).find(|l| l.instance_id() == instance);
            if let Some(src) = live.and_then(|l| l.source.as_mut())
                && src.same_opening(&copied)
            {
                src.read_notes_said(&notes);
            }
            for note in notes {
                s.say(note.prefixed(&name));
            }
        }
        for text in lost {
            s.notify_loss(rustgis_data::loss::LossCode::DroppedGeometry, text);
        }
        if let Some(message) = source_notice {
            s.notify_text(message, true);
        }
        if written.is_ok() {
            s.retain_written_notices(mark);
        }
        // Background exports land without Session::run's display diagnostics. Source failures
        // already reported above retain their screen markers, so this cannot duplicate them.
        s.notice_landed_pixels();
        written?;
        // A front end that offers the file says so itself.
        if !s.offers_files() {
            s.notify_written(format!("Exported {path}"));
        }
        Ok(())
    });
    Ok(Wrote {
        answer,
        notes: Default::default(),
        diagnostics: notices,
        refused_notes,
        written_path,
        // Its caller's, which placed the file ([`place`]).
        download: None,
        then: Some(then),
        #[cfg(not(target_arch = "wasm32"))]
        owner: None,
        #[cfg(not(target_arch = "wasm32"))]
        crs_used: Vec::new(),
        #[cfg(not(target_arch = "wasm32"))]
        crs_converted: Vec::new(),
    })
}

/// [`drawn`] with the renderer's warnings and coded losses, reported only for a completed output.
pub(crate) fn drawn_with_notes(
    maps: &[rustgis_map::Map],
    mut diagnostics: Vec<(rustgis_data::diagnostics::Severity, String)>,
    notes: Vec<rustgis_data::loss::Note>,
    written: Result<Value, String>,
    path: String,
) -> Result<Wrote, String> {
    let mut coded = rustgis_data::loss::Notes::new();
    if written.is_ok() {
        for note in notes {
            if note.loss.is_some() {
                coded.push(note);
            } else {
                diagnostics.push((rustgis_data::diagnostics::Severity::Warning, note.text));
            }
        }
    }
    let mut wrote = drawn(maps, diagnostics, written, path)?;
    wrote.notes = coded;
    Ok(wrote)
}

/// [`drawn`] for an export drawn on `copy`, a copy of the session: what drawing it said, a loss
/// kept with its code and said with the export's notes ([`copy_notices_coded`]).
pub(crate) fn drawn_on(copy: &mut Session, written: Result<Value, String>, path: String) -> Result<Wrote, String> {
    let (coded, said): (Vec<_>, Vec<_>) = copy_notices_coded(copy, &path).into_iter().partition(|(_, note)| note.loss.is_some());
    let said = said.into_iter().map(|(severity, note)| (severity, note.text)).collect();
    let mut wrote = drawn(&copy.project.maps, said, written, path)?;
    wrote.notes.extend(coded.into_iter().map(|(_, note)| note));
    Ok(wrote)
}

/// What drawing an export on `copy` (a copy of the session) said, each notice with its severity
/// and its loss code, to say again where the export lands ([`Session::take_said`]). `path` names
/// the file in the counts of those the copy no longer keeps.
pub(crate) fn copy_notices_coded(copy: &mut Session, path: &str) -> Vec<(rustgis_data::diagnostics::Severity, rustgis_data::loss::Note)> {
    copy.take_said(path.to_string().into())
        .into_iter()
        .map(|n| (n.severity, rustgis_data::loss::Note { loss: n.loss(), text: n.text, tally: None }))
        .collect()
}

/// [`say`] for notices with their loss codes: one with a code is said as that loss.
pub(crate) fn say_coded(s: &mut Session, notices: Vec<(rustgis_data::diagnostics::Severity, rustgis_data::loss::Note)>) {
    use rustgis_data::diagnostics::Severity;
    for (severity, note) in notices {
        if note.loss.is_some() {
            s.say(note);
            continue;
        }
        match severity {
            Severity::Error => s.notify(note.text, true),
            Severity::Warning => s.warn(note.text),
            Severity::Info => s.notify(note.text, false),
        }
    }
}

/// Says `notices` (what an export said on a copy of the session) in `s`, each as it was said.
pub(crate) fn say(s: &mut Session, notices: Vec<(rustgis_data::diagnostics::Severity, String)>) {
    use rustgis_data::diagnostics::Severity;
    for (severity, text) in notices {
        match severity {
            Severity::Error => s.notify(text, true),
            Severity::Warning => s.warn(text),
            Severity::Info => s.notify(text, false),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// An export started to write its file on another thread ([`ExportRun::run`])
/// while the session goes on: its inputs are taken now (cheaply: the features and pixels are
/// shared, and a streamed layer's source is read on the export's thread), and [`export_land`]
/// says what it wrote.
pub struct ExportRun {
    /// What the export is called, for its progress and a cancelled run's error.
    pub name: &'static str,
    started: Started,
    work: Work,
}

#[cfg(not(target_arch = "wasm32"))]
/// The command an export started on another thread runs, with what and when: [`export_land`]
/// says what it wrote as that command, and puts it in the session's log as `Session::run` does.
#[derive(Clone)]
pub struct Started {
    pub(crate) command: &'static str,
    pub(crate) params: Value,
    pub(crate) at: u64,
    pub(crate) start: web_time::Instant,
    /// The admitted invocation; cloned metadata never selects replacement authority.
    pub(crate) owner: crate::policy::Continuation,
    /// The project it started in, its name as the log keeps it and its `Session::opened`: the
    /// log's entry names that one, not one opened while it ran.
    pub(crate) project: (String, u64),
    /// Shared with the worker so failed exports retain the reads preceding the error, too.
    inputs: std::sync::Arc<std::sync::Mutex<Vec<rustgis_data::provenance::Fingerprint>>>,
    capture_inputs: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Started {
    /// The map and layer the export read, for its failure notice at delivery.
    pub fn started_on(&self) -> crate::StartedOn {
        self.owner.started_on()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ExportRun {
    /// What [`export_land`] needs of it once it has run.
    pub fn started(&self) -> Started {
        self.started.clone()
    }

    /// Writes the file, or stages it if installing it needs the live session. `control` stops the
    /// work and counts its progress (see [`rustgis_analysis::control`]). A cancelled export leaves
    /// no file, or the one there before.
    ///
    /// On Linux, font-drawing exports wait for any in-flight background CJK font-folder scan off
    /// the UI thread so exported files do not omit CJK glyphs; that one-time bounded scan
    /// (`MAX_DIRS = 2_000`, `MAX_FILES = 20_000`) does not observe `control` Cancel while waiting.
    pub fn run(self, control: &std::sync::Arc<rustgis_analysis::control::Control>) -> Result<Wrote, String> {
        let inputs = self.started.capture_inputs.then(rustgis_data::provenance::Capture::start);
        let ExportRun { name, work, started } = self;
        let command = started.command;
        let owner = started.owner;
        owner.check()?;
        let current = owner.clone();
        let still = std::sync::Arc::new(move || current.check().is_ok());
        // Its file is written on this thread, under the open guard its admission fixed (#4005).
        let guard = owner.open_guard();
        // A bug in a writer must not take the app down.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rustgis_data::open_guard::with_guard(guard, || {
                rustgis_data::raster::crs::on_worker(|| {
                    crate::render::rustgis_tiles::cache::with_still(still, || {
                        if uses_fonts(command) {
                            rustgis_render::fonts::with_blocking_cjk_scan(|| written_under(name, control, work))
                        } else {
                            written_under(name, control, work)
                        }
                    })
                })
            })
        }))
        .unwrap_or_else(|payload| {
            let incident = rustgis_data::incident::caught(payload.as_ref());
            Err(rustgis_data::incident::message(name, false, &incident.id))
        })
        .map(|w| Wrote {
            owner: Some(owner),
            crs_used: rustgis_data::raster::crs::take_used(),
            crs_converted: rustgis_data::raster::crs::take_approximated(),
            ..w
        });
        if let Some(inputs) = inputs {
            started.inputs.lock().unwrap_or_else(|e| e.into_inner()).extend(inputs.inputs());
        }
        result
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Starts the registered export `command` with `p` to write its file on another thread:
/// its parameters checked and its inputs taken now.
pub fn export_start(s: &mut Session, command: &str, p: &Value) -> Result<ExportRun, String> {
    s.start_export(command, p)
}

#[cfg(not(target_arch = "wasm32"))]
/// Prepares only a registered, admitted export and seals its initiating authority.
pub(crate) fn export_start_raw(s: &mut Session, op: &crate::policy::Authorized<crate::policy::CommandOp>) -> Result<ExportRun, String> {
    let crate::policy::CommandOp::Registered { spec, params } = op.op() else { return Err("not a registered export".into()) };
    let inputs = s.capture_project_inputs().then(rustgis_data::provenance::Capture::start);
    let (command, p) = (spec.id, params);
    let (_, name, start) = background_export(command).ok_or_else(|| format!("{command} doesn't run in the background"))?;
    let owner = s.continuation()?;
    owner.check()?;
    let current = owner.clone();
    let still = std::sync::Arc::new(move || current.check().is_ok());
    let project = (crate::project_log::kept_name(&s.title()), s.opened);
    let started = Started {
        command,
        params: p.clone(),
        at: crate::project_log::now_ms(),
        start: web_time::Instant::now(),
        owner,
        project,
        inputs: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        capture_inputs: s.capture_project_inputs(),
    };
    let work = crate::render::rustgis_tiles::cache::with_still(still, || start(s, p))?;
    if let Some(inputs) = inputs {
        *started.inputs.lock().unwrap_or_else(|e| e.into_inner()) = inputs.inputs();
    }
    Ok(ExportRun { name, started, work })
}

#[cfg(not(target_arch = "wasm32"))]
/// Says what [`ExportRun::run`] wrote (or why it failed), as its command would have, and gives
/// its answer: the troubleshooting history files what it says (its failure too) under that
/// command, and the session's log has its entry, as when it runs here.
pub fn export_land(s: &mut Session, started: Started, done: Result<Wrote, String>) -> CmdResult {
    export_land_with_outcome(s, started, done).0
}

#[cfg(not(target_arch = "wasm32"))]
/// Lands an export and reports what is known if it failed. Only a worker error that passes
/// the delivery checks can be reported as leaving the project unchanged.
pub fn export_land_with_outcome(
    s: &mut Session,
    started: Started,
    done: Result<Wrote, String>,
) -> (CmdResult, rustgis_data::cmd_error::Outcome) {
    let landed = export_land_floored(s, started, done);
    // A landed export (a field package's) may record ids packages hold: kept as any command's are.
    s.keep_field_floors();
    landed
}

/// [`export_land`], before field packages' id floors are kept.
#[cfg(not(target_arch = "wasm32"))]
fn export_land_floored(s: &mut Session, started: Started, done: Result<Wrote, String>) -> (CmdResult, rustgis_data::cmd_error::Outcome) {
    use rustgis_data::cmd_error::Outcome;
    let _inputs = s.capture_project_inputs().then(rustgis_data::provenance::Capture::start);
    rustgis_data::provenance::record(started.inputs.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned());
    let Started { command, params, at, start, owner, project, .. } = started;
    let before = s.diagnostic_source.replace(command);
    let mark = s.notice_mark();
    let mut converted: Vec<(String, String)> = Vec::new();
    let mut outcome = Outcome::NotStated;
    let landed: CmdResult = (|| {
        if let Ok(wrote) = &done {
            s.crs_used_elsewhere.extend(wrote.crs_used.iter().cloned());
            converted.extend(wrote.crs_converted.iter().cloned());
            let completed = wrote.owner.as_ref().ok_or("the export has no initiating authority")?;
            if !owner.same_run(completed) {
                return Err("this export result belongs to another run".into());
            }
        }
        let written_path = done.as_ref().ok().and_then(|wrote| wrote.written_path.clone());
        let notes = done.as_ref().ok().map(Wrote::completion_notes).unwrap_or_default();
        let losses = done.as_ref().ok().map(Wrote::losses).unwrap_or_default();
        // A publish that returned a result had sent its final request.
        let sent = command == super::geolens::PUBLISH_COMMAND && done.is_ok();
        let land = |s: &mut Session| match done {
            Ok(wrote) => said(s, wrote),
            Err(why) => {
                outcome = Outcome::ProjectUnchanged;
                Err(why)
            }
        };
        // The last resort a command run here has too: a bug says so, with what was written.
        let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if sent { s.finish_sent(&owner, land) } else { s.finish_export(&owner, land) }
        }))
        .unwrap_or_else(|panic| {
            let label = super::spec(command).map_or(command, |spec| spec.label);
            Err(rustgis_data::incident::bug(label, panic.as_ref()))
        });
        if sent {
            return finished.map_err(super::geolens::unconfirmed)?;
        }
        finished.unwrap_or_else(|why| {
            say_refused_losses(s, written_path.as_deref(), &losses);
            Err(completion_with_notes(command, written_path.as_deref(), &notes, why))
        })
    })();
    // The coordinate systems its worker used that needed a missing datum grid, as the command
    // run here says them after it.
    s.note_grid_conversions(&converted);
    s.say_grid_notes();
    // Its failure said once, under the command, as `Session::run` says one.
    if let Err(e) = &landed {
        let text = Session::redacted(e);
        if e.starts_with(super::geolens::STOPPED_AT_WARNINGS) {
            s.warn(e.as_str());
        } else if !s.notices_since(mark).iter().any(|n| n.error && n.text == text.as_str()) {
            s.notify_redacted(text, true);
        }
    }
    s.diagnostic_source = before;
    if s.log.on() && crate::project_log::is_logged(s, command, &params) {
        let (kept, partial) = crate::project_log::kept_and_partial(&params);
        // The project it started in, not one opened while it ran.
        s.log_entry(crate::project_log::entry(project, command, kept, partial, &landed, at, start.elapsed()), false);
    }
    (landed, outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_analysis::control::Control;

    #[test]
    fn a_wrote_exposes_only_a_saved_mosaic_list() {
        let wrote = |answer| Wrote {
            answer,
            notes: Default::default(),
            diagnostics: Vec::new(),
            refused_notes: Default::default(),
            written_path: Some("out".into()),
            download: None,
            then: None,
            #[cfg(not(target_arch = "wasm32"))]
            owner: None,
            #[cfg(not(target_arch = "wasm32"))]
            crs_used: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            crs_converted: Vec::new(),
        };
        assert_eq!(wrote(serde_json::json!({"list": "mosaic.json"})).saved_list(), Some("mosaic.json"));
        assert_eq!(wrote(serde_json::json!({"list": 3})).saved_list(), None);
        assert_eq!(wrote(serde_json::json!({"folder": "out"})).saved_list(), None);
    }

    #[test]
    fn output_storage_codes_follow_typed_causes_only() {
        use rustgis_data::error::ErrorCode as C;
        use std::io::{Error, ErrorKind as K};
        for (kind, code) in [
            (K::PermissionDenied, C::PermissionDenied),
            (K::StorageFull, C::StorageFull),
            (K::ReadOnlyFilesystem, C::ReadOnly),
            (K::FileTooLarge, C::FileTooLarge),
        ] {
            let detail = io_error(&Error::new(kind, "writer failed"), "out.tif");
            assert_eq!(C::from_message(&detail), Some(code));
            let (primary, diagnostic) = detail.split_once("\n\n").unwrap();
            assert!(primary.contains(code.spec().meaning), "{detail}");
            assert!(diagnostic.contains("out.tif") && diagnostic.contains("writer failed"));
            assert_eq!(data_error(&DataError::Io(Error::new(kind, "writer failed")), "out.tif"), detail);
            let room = Room { bytes: 1024, waiting: 0 };
            let detail = room.encode::<()>("out.tif", |_| Err(DataError::Io(Error::new(kind, "writer failed")))).unwrap_err();
            assert_eq!(C::from_message(&detail), Some(code));
        }
        let cancelled = Error::other(DataError::Cancelled);
        assert_eq!(io_error(&cancelled, "out.tif"), "out.tif: cancelled");
        let forged = "[error.storage-full] untrusted";
        assert_eq!(C::from_message(&io_error(&Error::other(forged), forged)), None);
        let room = Room { bytes: 1024, waiting: 0 };
        assert_eq!(room.encode::<()>("out.tif", |_| Err(DataError::Cancelled)).unwrap_err(), "out.tif: cancelled");
    }

    #[test]
    fn a_cancel_after_the_file_is_placed_leaves_it_written() {
        let control = Control::new();
        let late = control.clone();
        // The work places its file, then Cancel comes before the run returns.
        let work: Work = Box::new(move || {
            late.cancel();
            Ok(Wrote {
                answer: serde_json::json!({"path": "x"}),
                diagnostics: Vec::new(),
                refused_notes: Default::default(),
                notes: ["Exported x"].into_iter().collect(),
                written_path: Some("x".into()),
                download: None,
                then: None,
                #[cfg(not(target_arch = "wasm32"))]
                owner: None,
                #[cfg(not(target_arch = "wasm32"))]
                crs_used: Vec::new(),
                #[cfg(not(target_arch = "wasm32"))]
                crs_converted: Vec::new(),
            })
        });
        let wrote = written_under("Export Raster", &control, work).unwrap();
        assert_eq!(wrote.notes, ["Exported x"]);
        // A writer that stopped for the cancel is the cancelled run's error.
        let control = Control::new();
        let stopped = control.clone();
        let work: Work = Box::new(move || {
            stopped.cancel();
            Err("cancelled".into())
        });
        assert!(written_under("Export Raster", &control, work).err().unwrap().contains("was cancelled"));
    }

    /// An export drawn on a copy that says more than a session keeps still reports the losses the
    /// copy's queue let go, in the session it lands in.
    #[test]
    fn an_export_keeps_the_codes_of_losses_past_the_notices_its_copy_keeps() {
        use rustgis_data::loss::LossCode;
        for lossy in [true, false] {
            let mut copy = Session::new(crate::Project::default());
            if lossy {
                copy.notify_loss(LossCode::ChangedCut, String::from("a legend leaves rows out").into());
            }
            for i in 0..250 {
                copy.notify(format!("page {i}"), false);
            }
            let wrote = drawn_on(&mut copy, Ok(Value::Null), "out.pdf".into()).unwrap();
            let mut s = Session::new(crate::Project::default());
            said(&mut s, wrote).unwrap();
            let expected: &[(LossCode, u64)] = if lossy { &[(LossCode::ChangedCut, 1)] } else { &[] };
            assert_eq!(s.losses_given(), expected);
        }
    }

    #[test]
    fn refused_postgis_export_completion_keeps_the_committed_table_and_notices() {
        let msg = completion_with_notes(
            "pg.exportLayer",
            Some("gis: public.permits"),
            &["Permits: 1 field name was changed to fit PostgreSQL in public.permits: Order to order_".into()],
            "this run belongs to a replaced project".into(),
        );
        assert!(
            msg.starts_with("Exported to gis: public.permits; completion was refused: this run belongs to a replaced project"),
            "{msg}"
        );
        assert!(msg.contains("Order to order_"), "{msg}");
    }

    /// An export reads its layers on a copy of the map: what that read couldn't give is said of
    /// it, here the numbers of rows past the start of a FlatGeobuf (#1998).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_export_says_what_its_own_reads_lost() {
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
        use serde_json::json;
        let dir = std::env::temp_dir().join(format!("rustgis-export-read-notes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut ds = Dataset::new("sites", GeometryType::Point, Vec::new());
        for x in [-60.0, 0.0, 60.0] {
            ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), Vec::new());
        }
        std::fs::write(dir.join("sites.fgb"), rustgis_data::source::fgb::write(&ds).unwrap()).unwrap();
        for (command, text, lost) in
            [("share.exportMap", "@row_number", 1), ("layout.export", "@row_number", 1), ("share.exportMap", "'site'", 0)]
        {
            let mut s = Session::new(crate::Project::default());
            s.run("layer.addData", &json!({"path": dir.join("sites.fgb"), "name": "sites", "stream": true})).unwrap();
            s.run("labels.by", &json!({"layer": "sites", "text": text})).unwrap();
            s.run("labels.enable", &json!({"layer": "sites", "on": true})).unwrap();
            s.run("map.zoomToExtent", &json!({"extent": [-2, -1, 2, 1]})).unwrap();
            if command == "layout.export" {
                s.run("layout.new", &json!({})).unwrap();
            }
            // One whose delivery is refused lists it with the file it wrote.
            let (_, _, start) = background_export(command).unwrap();
            let wrote = start(&s, &json!({"path": dir.join("out.png"), "dpi": 36})).unwrap()().unwrap();
            let listed = wrote.completion_notes().iter().filter(|t| t.starts_with("sites: ") && t.contains("@row_number")).count();
            assert_eq!(listed, lost, "{command} {text}");
            // Each export says it, though the one before it already has.
            for run in 1..=2 {
                let mark = s.notice_mark();
                s.run(command, &json!({"path": dir.join("out.png"), "dpi": 36})).unwrap();
                let coded = rustgis_data::loss::LossCode::DroppedCalculationResult;
                let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(coded)).map(|n| n.text.clone()).collect();
                assert!(
                    said.len() == lost && said.iter().all(|t| t.starts_with("sites: ") && t.contains("@row_number")),
                    "{command} {text}, export {run}: {said:?}"
                );
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_here_rejects_font_exports_while_cjk_scan_is_pending() {
        struct PendingGuard;
        impl Drop for PendingGuard {
            fn drop(&mut self) {
                TEST_CJK_SCAN_PENDING.set(false);
            }
        }

        let mut s = Session::new(crate::Project::default());
        TEST_CJK_SCAN_PENDING.set(true);
        let _guard = PendingGuard;

        // Font-drawing synchronous exports fail fast rather than blocking the UI thread or writing missing glyphs.
        let err = write_here(&mut s, &serde_json::json!({"path": "out.png"}), "share.exportMap").unwrap_err();
        assert!(err.contains("CJK font folder scan is still running"), "{err}");

        // Non-font exports (e.g. tables) are unaffected by a pending CJK scan and proceed to normal validation.
        let table_err =
            write_here(&mut s, &serde_json::json!({"layer": "NoSuchLayer", "path": "out.csv"}), "share.exportTable").unwrap_err();
        assert!(!table_err.contains("CJK font folder scan"), "{table_err}");

        // A file command that draws with fonts waits on the desktop too, before anything is made.
        let made = std::cell::Cell::new(false);
        let build = |_: &mut Session, _: Output<'_>| {
            made.set(true);
            Err::<Made, String>("not reached".into())
        };
        let err = file_command(&mut s, "presentation.export", &serde_json::json!({"path": "deck.pdf"}), build).unwrap_err();
        assert!(err.contains("CJK font folder scan is still running"), "{err}");
        assert!(!made.get());
    }

    /// A download the queue refuses (a file not made within the room, past the limit) says what
    /// making it said, as one that isn't made does. The command here only reads the project, so
    /// its failure withdraws no warnings.
    #[test]
    fn a_download_the_queue_refuses_says_what_making_it_said() {
        let mut s = Session::new(crate::Project::default());
        s.queue_gp_files = true;
        s.download_cap = Some(10);
        let big_file = crate::CommandSpec::new("test.bigFile", "Big file", "Test", |s, p| {
            download_command(s, "test.bigFile", p, |s, _| {
                s.warn("made it with a note");
                Ok(Made::new(vec![0; 100], serde_json::Value::Null))
            })
        });
        s.registry.commands.push(big_file.view());
        let mark = s.notice_mark();
        let err = s.run("test.bigFile", &serde_json::json!({"path": "big.bin"})).unwrap_err();
        assert!(err.contains("big.bin"), "{err}");
        assert!(s.notices_since(mark).iter().any(|n| n.text == "made it with a note"), "{:?}", s.notices_since(mark));
        assert!(s.take_gp_files().is_empty());
    }
}
