//! Choose Layers (#934): a file holding several layers (a File Geodatabase, a GeoPackage, a DuckDB
//! database, a file GDAL reads) asks which to add when it is dropped on the window, picked with
//! Add Data or double-clicked in the Browser. Built on `info.fileLayers` (read off the frame) and
//! `layer.addData`'s `"layer"`; with Home › Add Data › Ask Which Layers to Add off, every layer is
//! added, as before. A file Add Data can link instead of copying asks which, at the foot of the
//! same window, or in it alone for a file of one layer (#2350).
use crate::RustGisApp;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use crate::readjob::DropGroup;
use crate::theme::Tokens;
use serde_json::{Value, json};

// The browser sends data through the inbox and never starts a desktop file drop.
#[cfg(target_arch = "wasm32")]
pub(crate) type DropGroup = std::convert::Infallible;

/// A file whose layers are being listed, then chosen.
pub struct Chooser {
    group: Option<DropGroup>,
    path: String,
    /// The listing on its way (`info.fileLayers`, off the frame).
    listing: Option<crate::Slot<Result<Value, String>>>,
    /// Its layers, and whether each is ticked.
    layers: Vec<(String, bool)>,
    /// Whether some are in a geodatabase's feature datasets: with all ticked, the whole file is
    /// added, which puts each dataset's layers in a group.
    datasets: bool,
    filter: String,
    encoding: String,
    /// Whether its layers are chosen (Ask Which Layers to Add on, and a file that lists them).
    pick: bool,
    /// Copy into the project or link to the file, for a file Add Data can link (`"link"`).
    link: Option<Link>,
    /// The file's one layer, when it opens only by its name ([`named_layer`]).
    only: Option<String>,
    /// A GeoParquet's nested columns, read as fields only when ticked (`"columns"`, #3889): each
    /// path with its kind, none ticked at first, as reading them takes memory for every row.
    columns: Vec<(String, String, bool)>,
    /// The project it was opened for (`Session::opened`): another project opened since drops it,
    /// so its layers never go to the wrong project.
    opened: u64,
    /// Asked for while a project was being read to open: it is for that project once it opens.
    #[cfg(not(target_arch = "wasm32"))]
    follows_open: bool,
    /// The folder chosen for this request to unpack its package in (#5086), if one was asked for.
    folder: Option<std::path::PathBuf>,
    /// Set when it is dropped (answered, cancelled, closed, or its project replaced): the listing
    /// still on its way stops between a GeoPackage's tables.
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Chooser {
    fn window_id(&self) -> egui::Id {
        egui::Id::unique(("choose_layers", &self.path))
    }

    /// egui releases focus before shortcuts run. A button in this window still
    /// gives its Escape to Cancel. Text fields and other panes keep theirs.
    pub(crate) fn owns_escape(&self, ctx: &egui::Context) -> bool {
        !crate::widgets::text_box_has_escape(ctx)
            && crate::widgets::escaped_this_pass(ctx)
                .or_else(|| ctx.memory(|m| m.focused()))
                .is_none_or(|id| ctx.read_response(id).is_some_and(|r| r.layer_id.id == self.window_id()))
    }
}

#[cfg(test)]
impl Chooser {
    /// The file it asks about.
    pub(crate) fn path(&self) -> &str {
        &self.path
    }
}

#[cfg(all(test, target_os = "linux"))]
impl Chooser {
    /// A chooser whose listing (`listing`) has landed, for the project `opened`, as the layout
    /// test shows it.
    pub(crate) fn landed(opened: u64, path: &str, listing: Value) -> Self {
        let slot: crate::Slot<Result<Value, String>> = crate::Slot::default();
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(listing));
        Chooser {
            group: None,
            path: path.to_string(),
            listing: Some(slot),
            layers: Vec::new(),
            datasets: false,
            filter: String::new(),
            encoding: String::new(),
            pick: false,
            link: None,
            only: None,
            columns: Vec::new(),
            opened,
            #[cfg(not(target_arch = "wasm32"))]
            follows_open: false,
            folder: None,
            stop: Default::default(),
        }
    }
}

impl Drop for Chooser {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Add Data's question for a file it can link instead of copying (#2350), from `info.fileLayers`'
/// `"link"`: `linked` starts as what Add Data does without asking, and `copy` says whether the
/// file can be read whole at all. `rule` is what Add Data does unasked: an answer left untouched
/// at it sends nothing, so each of a GeoPackage's tables keeps its own size rule; a click on either
/// answer (`answered`) is sent for every table.
struct Link {
    linked: bool,
    copy: bool,
    rule: bool,
    /// The file holds several tables, one answer for all of them (a GeoPackage).
    tables: bool,
    answered: bool,
}

/// Whether Add Data asks whether to copy a file into the project or link to it: the formats it
/// reads in place on the desktop (`info.fileLayers` says how, [`Link`]). A `.json` may be a city
/// model, and LiDAR is always linked: neither asks. The browser has no paths to link.
fn links(path: &str) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        rustgis_engine::cmd::layer::asks_link(path.trim())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        false
    }
}

/// Whether a file lists its layers without reading their features, so it can ask which to add:
/// a File Geodatabase (or one of its tables), a GeoPackage, a GeoParquet (one layer for each
/// geometry column), a DuckDB database, a file GDAL reads, or an ArcGIS package (unpacked first,
/// the listing's Cancel stopping it). A GeoParquet of one geometry column lists one layer, and is
/// added as before. Files read whole (KML, GPX, zips), those that always hold one layer
/// (FlatGeobuf, LAS/LAZ) and those whose "layer" means something else (a DXF's drawing layers, a
/// spreadsheet's sheet) add as before.
pub fn lists_layers(path: &str) -> bool {
    if cfg!(target_arch = "wasm32") {
        return false;
    }
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_engine::data::raster::aig::is_grid_path(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with(".gdb") || lower.ends_with(".gdbtable") {
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_engine::data::source;
        if source::duckdb::is_duckdb_name(&lower) || source::gdal::is_gdal_name(&lower) {
            return true;
        }
    }
    // An ArcGIS package, unpacked to list the datasets it holds (#4159).
    #[cfg(not(target_arch = "wasm32"))]
    if is_package(trimmed) {
        return true;
    }
    // Of the formats read in place, a GeoPackage holds several layers, and a GeoParquet one for
    // each geometry column.
    lower.ends_with(".gpkg") || lower.ends_with(".parquet") || lower.ends_with(".geoparquet")
}

/// Whether `path` names an ArcGIS package (#4159), skipping an Arc/Info grid folder named like one (#4633).
#[cfg(not(target_arch = "wasm32"))]
pub fn is_package(path: &str) -> bool {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    let lower = trimmed.to_ascii_lowercase();
    crate::ESRI_PACKAGE_EXTS.iter().any(|ext| lower.ends_with(&format!(".{ext}")))
        && !rustgis_engine::data::raster::aig::is_grid_path(trimmed)
}

/// Whether [`add_file`] takes `path` by the route that waits for a project being read to open
/// (the listing and `layer.addData`): not a project, a template, a connection file or a drawing,
/// which are read or asked about at once.
pub(crate) fn waits_for_the_open(path: &str) -> bool {
    let lower = path.trim().to_ascii_lowercase();
    rustgis_engine::project::open_command(path) == "layer.addData"
        && !lower.ends_with(".rgistemplate")
        && !lower.ends_with(".sde")
        && !rustgis_engine::data::dxf::is_dxf_name(path)
}

/// Whether `path` can be added as part of a multi-file Add Data selection: projects, templates,
/// connection files and DXF drawings replace the project or open a separate import form, so they
/// must be chosen individually.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn adds_in_batch(path: &str) -> bool {
    waits_for_the_open(path)
}

/// Adds a file the user dropped, picked or double-clicked: a project opens, and a file with
/// several layers asks which first (when the setting says to).
pub fn add_file(app: &mut RustGisApp, path: &str) -> Result<Value, String> {
    add_file_in_drop(app, path, None)
}

/// Only data additions share the Undo step of a desktop drop, even when a prompt answers later.
pub(crate) fn add_file_in_drop(app: &mut RustGisApp, path: &str, group: Option<DropGroup>) -> Result<Value, String> {
    // Opening a project replaces this one: asked about first when it has unsaved changes. Only
    // the interface comes here (drops, Add Data, the Browser pane, `ui.addFile`).
    // A project template starts a new project from it, named after the file.
    if path.trim().to_ascii_lowercase().ends_with(".rgistemplate") {
        let name = std::path::Path::new(path.trim()).file_stem().map(|s| s.to_string_lossy().into_owned());
        return app.run_by_user("project.fromTemplate", json!({"path": path, "name": name}));
    }
    if crate::setup::is_setup(path) {
        // It replaces no project, so there is nothing to ask to save first.
        return app.run("ui.setup", json!({"open": path}));
    }
    let command = rustgis_engine::project::open_command(path);
    if command != "layer.addData" {
        return app.run_by_user(command, json!({"path": path}));
    }
    // An ArcGIS Pro database connection file opens the geodatabase connection form, filled from it.
    if path.trim().to_ascii_lowercase().ends_with(".sde") {
        return app.run("ui.connection", json!({"kind": "sqlserver", "form": true, "sdeFile": path}));
    }
    // A drawing asks for its coordinate system and whether its blocks are drawn first.
    if rustgis_engine::data::dxf::is_dxf_name(path) {
        return crate::dialogs::open_dxf_in_drop(app, path, crate::dialogs::DxfSource::Path(path.to_string()), group);
    }
    with_package_folder(app, path, move |app, path| open_data(app, path, group))
}

/// A folder asked for to unpack a package in, until the dialog answers (#5086): the project it
/// was asked for, followed as a [`Chooser`]'s is.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct FolderAsk {
    id: u64,
    opened: u64,
    /// Asked for while a project was being read to open: it is for that project once it opens.
    follows_open: bool,
    /// That project didn't open.
    lost: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl FolderAsk {
    /// Why the package it was asked for may not be added now.
    fn refusal(&self, app: &RustGisApp) -> Option<String> {
        let reading = crate::reading_a_project(app);
        let follows = self.follows_open && reading;
        let text = if self.lost {
            tl!("Data asked for while a project was opening wasn't added, as the project didn't open: add it again.")
        } else if !follows && app.session.opened != self.opened {
            tl!("A file chosen for a project that was replaced wasn't added: add it again.")
        } else if crate::saveprompt::waiting(app) {
            tl!("Another file wasn't opened: open it again once you've answered about the unsaved changes.")
        } else if !follows && reading {
            tl!("A project is opening: wait for it, or cancel it, then try again.")
        } else {
            return None;
        };
        Some(text.to_string())
    }
}

/// Runs `add`, which asks for the package at `path` to be added, with the `folder` chosen for
/// that one request (#5086): what it starts reading or holds keeps it.
pub(crate) fn unpacking_in<T>(
    app: &mut RustGisApp,
    path: &str,
    folder: Option<std::path::PathBuf>,
    add: impl FnOnce(&mut RustGisApp) -> T,
) -> T {
    #[cfg(not(target_arch = "wasm32"))]
    app.session.set_package_folder_for(path, folder);
    #[cfg(target_arch = "wasm32")]
    let _ = (path, folder);
    let done = add(app);
    #[cfg(not(target_arch = "wasm32"))]
    app.session.set_package_folder_for(path, None);
    done
}

/// Runs `then` with the path to add `path` by. For an ArcGIS package, with Ask Where to Unpack
/// Packages on, the folder to unpack it in is asked for first (#5086): cancelled, nothing is
/// opened. Nothing is asked while `RUSTGIS_PACKAGES_DIR` names the folder, or on a phone.
pub(crate) fn with_package_folder(
    app: &mut RustGisApp,
    path: &str,
    then: impl FnOnce(&mut RustGisApp, &str) -> Result<Value, String> + 'static,
) -> Result<Value, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if is_package(path) && asks_package_folder(app) {
        let file = std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
        return ask_package_folder(app, path, &file, then);
    }
    then(app, path)
}

/// Whether the folder to unpack each package in is asked for: Ask Where to Unpack Packages is on,
/// `RUSTGIS_PACKAGES_DIR` names none, and it isn't a phone.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn asks_package_folder(app: &RustGisApp) -> bool {
    let named = std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty());
    app.ui.ask_packages_folder && !named && !cfg!(any(target_os = "android", target_os = "ios"))
}

/// Asks for the folder to unpack the package `file` in, then runs `then` with its `path`, or its
/// address, and that folder set for it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn ask_package_folder(
    app: &mut RustGisApp,
    path: &str,
    file: &str,
    then: impl FnOnce(&mut RustGisApp, &str) -> Result<Value, String> + 'static,
) -> Result<Value, String> {
    // Kept as given: a relative one is read from the folder of the project it is added to.
    let path = path.to_string();
    let title = crate::i18n::fmt("Choose Where to Unpack {name}", &[("name", file)]);
    let id = app.ui.folder_asks.iter().map(|a| a.id).max().map_or(0, |id| id.wrapping_add(1));
    let follows_open = crate::reading_a_project(app);
    app.ui.folder_asks.push(FolderAsk { id, opened: app.session.opened, follows_open, lost: false });
    app.ask_folder(Some(&title), move |app, folder| {
        let Some(i) = app.ui.folder_asks.iter().position(|a| a.id == id) else { return Ok(Value::Null) };
        let asked = app.ui.folder_asks.remove(i);
        let Some(folder) = folder else { return Ok(Value::Null) };
        // The dialog may answer later: what was asked for in one project may not land in
        // another. One asked for while a project is still being read goes with that open.
        if let Some(refusal) = asked.refusal(app) {
            app.session.notify(refusal, false);
            return Ok(Value::Null);
        }
        // The pickers hand paths over as text: a name that isn't would be another folder.
        if folder.contains('\u{FFFD}') {
            let text = tl!("That folder's name isn't readable as text, so nothing was added: choose another folder.");
            app.session.notify(text.to_string(), false);
            return Ok(Value::Null);
        }
        unpacking_in(app, &path, Some(std::path::PathBuf::from(folder)), |app| then(app, &path))
    })
}

/// [`add_file`] for a data file: asks which layers to add, or adds it.
fn open_data(app: &mut RustGisApp, path: &str, group: Option<DropGroup>) -> Result<Value, String> {
    let pick = app.ui.ask_layers && lists_layers(path);
    if !pick && !links(path) {
        return add_grouped(app, json!({"path": path}), group);
    }
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let wake = app.frame_ctx.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let folder = app.session.packages_folder_for(path);
    #[cfg(target_arch = "wasm32")]
    let folder = None;
    let opened = app.session.opened;
    #[cfg(not(target_arch = "wasm32"))]
    let follows_open = crate::reading_a_project(app);
    #[cfg(target_arch = "wasm32")]
    let follows_open = false;
    // Asked for while a project opens: listed once it has ([`follow_open`]), as a relative path is
    // read from its folder.
    let (slot, listed) =
        if follows_open { (Default::default(), path.to_string()) } else { start_listing(&app.session, path, folder, stop.clone(), wake) };
    // Keyed by the path as given, as it is read before the chooser takes the listed one.
    #[cfg(not(target_arch = "wasm32"))]
    let chosen = app.session.package_folder_chosen(path);
    app.ui.choosing.push(Chooser {
        group,
        path: listed,
        listing: Some(slot),
        layers: Vec::new(),
        datasets: false,
        filter: String::new(),
        encoding: String::new(),
        pick,
        link: None,
        only: None,
        columns: Vec::new(),
        opened,
        #[cfg(not(target_arch = "wasm32"))]
        follows_open,
        #[cfg(not(target_arch = "wasm32"))]
        folder: chosen,
        #[cfg(target_arch = "wasm32")]
        folder: None,
        stop,
    });
    Ok(json!({"choosing": path}))
}

/// Starts [`list_in_background`] on a thread for `path`, read from the open project's folder
/// when relative, as Add Data reads it (#5992). Also gives the path listed, which the chooser adds
/// by, made full (from the working folder for a project not yet saved), so a Save As while it is
/// open doesn't change the file added.
fn start_listing(
    session: &rustgis_engine::Session,
    path: &str,
    folder: Option<std::path::PathBuf>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    wake: Option<egui::Context>,
) -> (crate::Slot<Result<Value, String>>, String) {
    let params = json!({"path": path});
    let params = session.command_paths("layer.addData", &params);
    let path = rustgis_engine::cmd::given_paths::from_working_folder(params["path"].as_str().unwrap_or(path));
    let slot = list_in_background(&path, folder, stop, wake, |slot, work| crate::work_off_frame("rustgis-list-layers", slot, work));
    (slot, path)
}

/// Lists `path`'s layers (and Add Data's question about it) off the frame: a geodatabase's or
/// GDAL's listing can take a while. A `stop` set, by a chooser cancelled or closed, ends the
/// question between a GeoPackage's tables ([`list_layers`]). A package is unpacked in `folder`,
/// as Add Data will unpack it. `start` starts the thread with the work (a test runs the work where
/// it stands).
fn list_in_background(
    path: &str,
    folder: Option<std::path::PathBuf>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    wake: Option<egui::Context>,
    start: impl FnOnce(&crate::Slot<Result<Value, String>>, Box<dyn FnOnce() + Send>),
) -> crate::Slot<Result<Value, String>> {
    let slot: crate::Slot<Result<Value, String>> = crate::Slot::default();
    let out = slot.clone();
    let listed = path.to_string();
    start(
        &slot,
        Box::new(move || {
            let result = list_layers(&listed, folder, stop);
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
            // Done, cancelled or failed: the window draws again, so what it says (a folder left
            // from unpacking a package) is said with the app idle too.
            if let Some(wake) = wake {
                wake.request_repaint();
            }
        }),
    );
    slot
}

/// What [`list_in_background`] runs on its thread: `info.fileLayers` with Add Data's question,
/// which a `stop` already set (or set while it runs) leaves unmade. The listing itself still runs to
/// the end, but for a package's, whose unpack and datasets look at it. What it said of the datasets
/// it left out (a File Geodatabase's past its 512th) is kept in `"leftOutSaid"`, for the app to say
/// when it offers the rest ([`show`]).
fn list_layers(
    path: &str,
    folder: Option<std::path::PathBuf>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<Value, String> {
    let _stop = rustgis_engine::data::progress::also_stop_when(stop);
    let mut session = rustgis_engine::Session::new(rustgis_engine::Project::default());
    session.set_packages_folder(folder);
    // Its notices aren't read: the app says the unpacking folders a package's listing couldn't
    // remove, cancelled or not (#4159).
    #[cfg(not(target_arch = "wasm32"))]
    session.leave_packages_left_behind();
    let mark = session.notice_mark();
    let mut listing = session.run("info.fileLayers", &json!({"path": path, "link": true}))?;
    let over = Some(rustgis_engine::data::loss::LossCode::DroppedOverLimit);
    let said: Vec<&str> = session.notices_since(mark).iter().filter(|n| n.loss() == over).map(|n| n.text.as_str()).collect();
    if !said.is_empty() {
        listing["leftOutSaid"] = json!(said);
    }
    Ok(listing)
}

/// Adds a file, read on a thread of its own when the desktop app reads it so ([`crate::readjob`]).
pub(crate) fn add(app: &mut RustGisApp, p: Value) -> Result<Value, String> {
    #[cfg(not(target_arch = "wasm32"))]
    return crate::readjob::run(app, "layer.addData", p);
    #[cfg(target_arch = "wasm32")]
    app.run("layer.addData", p)
}

pub(crate) fn add_grouped(app: &mut RustGisApp, p: Value, group: Option<DropGroup>) -> Result<Value, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(group) = group {
        return crate::readjob::run_dropped(app, p, group);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = group;
    add(app, p)
}

/// The request that adds the layers ticked of `path` (none ticked: the whole file); `linked` as the
/// user answered (#2350). One is added by its name; two or more go in one request (`"layers"`), so
/// one Undo step takes them away, and those that fail are said while the rest are added (#4652,
/// #5089).
fn request(path: &str, layers: &[String], linked: Option<bool>, encoding: &str, columns: &[String]) -> Value {
    let with = |mut p: Value| {
        if let Some(linked) = linked {
            p["stream"] = json!(linked);
        }
        if !encoding.is_empty() {
            p["encoding"] = json!(encoding);
        }
        if !columns.is_empty() {
            p["columns"] = json!(columns);
        }
        p
    };
    with(match layers {
        [] => json!({"path": path}),
        [layer] => json!({"path": path, "layer": layer}),
        _ => json!({"path": path, "layers": layers}),
    })
}

/// The layers [`request`] takes for those ticked in `layers`: none, for the whole file, when all
/// are and some are in a feature dataset (`datasets`), whose group only the whole file makes.
fn ticked(layers: &[(String, bool)], datasets: bool) -> Vec<String> {
    if datasets && layers.iter().all(|(_, on)| *on) {
        return Vec::new();
    }
    layers.iter().filter(|(_, on)| *on).map(|(n, _)| n.clone()).collect()
}

/// The Add Data request for a file whose listing (`listed`) gave one layer, or failed: the whole
/// file, but a package's one entry of a geodatabase in it by that entry ([`one_class`], #4687),
/// as the whole geodatabase would be sized, and refused if over the memory budget.
fn one_layer_request(path: &str, listed: Result<Value, String>) -> Value {
    match listed.ok().and_then(|v| one_class(path, &v).or_else(|| named_layer(&v))) {
        Some(layer) => json!({"path": path, "layer": layer}),
        None => json!({"path": path}),
    }
}

/// The one layer of a listing that opens only by its name (`"named"`): of a GeoParquet whose main
/// geometry column can't be read (#5341).
fn named_layer(listing: &Value) -> Option<String> {
    if listing["named"] != true || listing["count"].as_u64() != Some(1) {
        return None;
    }
    listing["layers"][0].as_str().map(str::to_string)
}

/// The one layer a package's listing gives when its name is under a geodatabase in it
/// (`p30/a.gdb/roads`: a feature class, a table or a raster), which Add Data takes as `"layer"`.
fn one_class(path: &str, listing: &Value) -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    if is_package(path) && listing["count"].as_u64() == Some(1) {
        let layer = listing["layers"][0].as_str()?;
        let lower = layer.to_ascii_lowercase();
        return lower.find(".gdb/").is_some_and(|at| at + 5 < layer.len()).then(|| layer.to_string());
    }
    let _ = (path, listing);
    None
}

/// Whether a listing found several layers in the file.
fn several(listing: &Value) -> bool {
    listing["count"].as_u64().is_some_and(|n| n > 1)
}

/// Whether the layers of a listing are shown to choose from: several, with Ask Which Layers to Add
/// on (`pick`), or that open only by name (`"named"`), as the file without one is refused.
fn lists(pick: bool, listing: &Value) -> bool {
    several(listing) && (pick || listing["named"] == true)
}

/// The files asked for while a project was read to open, for the project it replaced (`was`): they
/// are for the project it opened.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn follow_open(app: &mut RustGisApp, was: u64) {
    let opened = app.session.opened;
    for c in app.ui.choosing.iter_mut().filter(|c| c.follows_open && c.opened == was) {
        c.opened = opened;
        c.follows_open = false;
        let folder = c.folder.clone().or_else(|| app.session.packages_folder_for(&c.path));
        let (slot, listed) = start_listing(&app.session, &c.path, folder, c.stop.clone(), app.frame_ctx.clone());
        c.listing = Some(slot);
        c.path = listed;
    }
    for a in app.ui.folder_asks.iter_mut().filter(|a| a.follows_open && a.opened == was) {
        a.opened = opened;
        a.follows_open = false;
    }
}

/// The files asked for while a project was read to open that didn't open: dropped (their listings
/// stopped), as they were for it, not the project still open. How many, for the notice.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_not_landed(app: &mut RustGisApp) -> usize {
    // A folder still being asked for says so when it answers.
    for a in app.ui.folder_asks.iter_mut().filter(|a| a.follows_open) {
        a.lost = true;
        a.follows_open = false;
    }
    let before = app.ui.choosing.len();
    app.ui.choosing.retain(|c| !c.follows_open);
    before - app.ui.choosing.len()
}

/// Shows the first file waiting to be chosen from; one that turns out to hold a single layer (or
/// can't be listed) is added as it would have been.
pub fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    // Files chosen from for a project since replaced (new, open, sample) are dropped, and said.
    let opened = app.session.opened;
    let before = app.ui.choosing.len();
    app.ui.choosing.retain(|c| c.opened == opened);
    let dropped = before - app.ui.choosing.len();
    if dropped == 1 {
        app.session.notify(tl!("A file chosen for a project that was replaced wasn't added: add it again.").to_string(), false);
    } else if dropped > 1 {
        let text = crate::i18n::fmt(
            "{n} files chosen for a project that was replaced weren't added: add them again.",
            &[("n", &dropped.to_string())],
        );
        app.session.notify(text, false);
    }
    // One asked for the project open before another started opening waits for the open to end: a
    // file with one layer would be added to the project that replaces it.
    #[cfg(not(target_arch = "wasm32"))]
    let waits = app.ui.choosing.first().is_some_and(|c| !c.follows_open) && crate::reading_a_project(app);
    #[cfg(target_arch = "wasm32")]
    let waits = false;
    // So does any while the save prompt asks about replacing this project.
    let asking = crate::saveprompt::waiting(app);
    let waits = waits || asking;
    let Some(c) = app.ui.choosing.first_mut() else { return };
    if let Some(slot) = &c.listing {
        let landed = if waits { None } else { slot.lock().unwrap_or_else(|e| e.into_inner()).take() };
        match landed {
            None => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            Some(Ok(v)) if lists(c.pick, &v) || v["link"].is_object() => {
                if lists(c.pick, &v) {
                    c.layers =
                        v["layers"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|l| (l.to_string(), true)).collect();
                    c.datasets = v["items"].as_array().into_iter().flatten().any(|i| i["dataset"].is_string());
                    // Those the listing left out aren't offered: said, as the listing said them.
                    for text in v["leftOutSaid"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        let over = rustgis_engine::data::loss::LossCode::DroppedOverLimit;
                        app.session.say(rustgis_engine::data::loss::Note::loss(over, text));
                    }
                    // A package's datasets whose layers couldn't be listed, offered by name: said
                    // here, as one left unticked isn't read after.
                    if let Some(text) = v["unlistedSaid"].as_str() {
                        app.session.notify(text, false);
                    }
                }
                c.only = named_layer(&v);
                // One that can't be read whole can only be linked.
                c.link = v["link"]["copy"].as_bool().map(|copy| {
                    let rule = v["link"]["linked"] == true;
                    Link { linked: !copy || rule, copy, rule, tables: several(&v), answered: false }
                });
                c.columns = v["columns"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| Some((c["path"].as_str()?.to_string(), c["kind"].as_str().unwrap_or_default().to_string(), false)))
                    .collect();
                c.listing = None;
            }
            // One layer, or a listing error: layer.addData adds it, or says what is wrong.
            Some(listed) => {
                let (path, folder) = (c.path.clone(), c.folder.clone());
                let group = app.ui.choosing.remove(0).group;
                // A failure is told by the command.
                let _ = unpacking_in(app, &path, folder, |app| add_grouped(app, one_layer_request(&path, listed), group));
                app.map.invalidate();
                return;
            }
        }
    }
    // Enter activates a focused control before it can accept the whole chooser.
    let keys_free = ctx.memory(|m| m.focused().is_none());
    let t = Tokens::get(ctx);
    let mut open = true;
    let mut add: Option<Vec<String>> = None;
    let mut cancel = false;
    let file = std::path::Path::new(c.path.trim_end_matches(['/', '\\']))
        .file_name()
        .map_or_else(|| c.path.clone(), |n| n.to_string_lossy().into_owned());
    let title = if c.layers.is_empty() { tl!("Add Data") } else { tl!("Choose Layers") };
    egui::Window::new(title)
        .id(c.window_id())
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center() + egui::vec2(0.0, -40.0))
        .show(ctx, |ui| {
            ui.set_width(420.0);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            ui.add(egui::Label::new(egui::RichText::new(&file).strong()).wrap()).on_hover_text(&c.path);
            if c.listing.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tl!("Reading the file's layers…"));
                });
                ui.horizontal(|ui| {
                    cancel = crate::widgets::dialog_button(ui, tl!("Cancel"), None, egui::vec2(84.0, 28.0)).clicked();
                });
                return;
            }
            if let Some(link) = &mut c.link
                && c.layers.is_empty()
            {
                link_choice(ui, link, &t);
                if !c.columns.is_empty() {
                    column_choice(ui, &mut c.columns, &t);
                }
                if c.path.to_ascii_lowercase().ends_with(".shp") {
                    ui.horizontal_wrapped(|ui| {
                        let label = ui.label(tl!("dBASE encoding"));
                        ui.add(egui::TextEdit::singleline(&mut c.encoding).hint_text(tl!("Automatic")).desired_width(144.0))
                            .labelled_by(label.id)
                            .on_hover_text(tl!("Enter a code page name or number, such as Shift_JIS or 932."));
                    });
                }
                ui.horizontal(|ui| {
                    if crate::widgets::dialog_button(ui, tl!("Add"), Some(t.accent), egui::vec2(84.0, 28.0)).clicked()
                        || (keys_free && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)))
                    {
                        add = Some(Vec::new());
                    }
                    cancel = crate::widgets::dialog_button(ui, tl!("Cancel"), None, egui::vec2(84.0, 28.0)).clicked();
                });
                return;
            }
            let total = c.layers.len().to_string();
            ui.label(egui::RichText::new(crate::i18n::fmt("{n} layers: choose the ones to add.", &[("n", &total)])).color(t.text_dim));
            // A filter for a long list (a geodatabase can hold hundreds of tables).
            if c.layers.len() > 8 {
                ui.add(egui::TextEdit::singleline(&mut c.filter).hint_text(tl!("Filter layers")).desired_width(f32::INFINITY));
            }
            let needle = c.filter.trim().to_lowercase();
            let shows = |name: &str| needle.is_empty() || name.to_lowercase().contains(&needle);
            ui.horizontal(|ui| {
                if ui.small_button(tl!("Select All")).clicked() {
                    c.layers.iter_mut().filter(|(n, _)| shows(n)).for_each(|(_, on)| *on = true);
                }
                if ui.small_button(tl!("Select None")).clicked() {
                    c.layers.iter_mut().filter(|(n, _)| shows(n)).for_each(|(_, on)| *on = false);
                }
            });
            egui::Frame::NONE.stroke(egui::Stroke::new(1.0, t.border)).corner_radius(6).inner_margin(6).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                    for (name, on) in c.layers.iter_mut().filter(|(n, _)| shows(n)) {
                        ui.checkbox(on, name.as_str());
                    }
                });
            });
            if let Some(link) = &mut c.link {
                link_choice(ui, link, &t);
            }
            let chosen: Vec<String> = c.layers.iter().filter(|(_, on)| *on).map(|(n, _)| n.clone()).collect();
            ui.horizontal(|ui| {
                let n = chosen.len().to_string();
                let label = crate::i18n::fmt("Add {n}", &[("n", &n)]);
                let enabled = !chosen.is_empty();
                let clicked = ui
                    .add_enabled_ui(enabled, |ui| crate::widgets::dialog_button(ui, &label, Some(t.accent), egui::vec2(84.0, 28.0)))
                    .inner
                    .clicked();
                if enabled && (clicked || (keys_free && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)))) {
                    add = Some(ticked(&c.layers, c.datasets));
                }
                cancel = crate::widgets::dialog_button(ui, tl!("Cancel"), None, egui::vec2(84.0, 28.0)).clicked();
            });
        });
    if c.owns_escape(ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        app.ui.choosing.remove(0);
        crate::inuse::drop_repeats(app, egui::Key::Escape);
        return;
    }
    if let Some(mut layers) = add {
        if layers.is_empty() {
            layers.extend(c.only.clone());
        }
        let (path, folder) = (c.path.clone(), c.folder.clone());
        // A GeoJSON file's answer is always sent: it starts from its size, and `layer.addData` unasked
        // would decide by its count once it is read in place.
        let geojson = path.trim().to_ascii_lowercase().ends_with(".geojson");
        let linked = c.link.as_ref().filter(|l| geojson || l.answered || l.linked != l.rule).map(|l| l.linked);
        let encoding = c.encoding.trim().to_owned();
        let columns: Vec<String> = c.columns.iter().filter(|(_, _, on)| *on).map(|(p, _, _)| p.clone()).collect();
        // Nothing is added while the save prompt asks about replacing this project (no dialog
        // covers this one while it saves). It stays, to answer after.
        if asking {
            let text = tl!("Another file wasn't opened: open it again once you've answered about the unsaved changes.");
            app.session.notify(text.to_string(), false);
            return;
        }
        // Asked for the project open before another started opening: not added to that one. It
        // stays, to answer once the open ends.
        #[cfg(not(target_arch = "wasm32"))]
        let for_the_open = c.follows_open || !crate::reading_a_project(app);
        #[cfg(target_arch = "wasm32")]
        let for_the_open = true;
        if !for_the_open {
            app.session.notify(tl!("A project is opening: wait for it, or cancel it, then try again.").to_string(), false);
            return;
        }
        let group = app.ui.choosing.remove(0).group;
        let p = request(&path, &layers, linked, &encoding, &columns);
        let _ = unpacking_in(app, &path, folder, |app| add_grouped(app, p, group));
        app.map.invalidate();
    } else if cancel || !open {
        app.ui.choosing.remove(0);
    }
}

/// Copy into the project or link to the file (#2350), with what each means: a linked layer is
/// read in place, so editing it or defining its projection asks for Load All Features first.
/// While the question is unanswered for a file of several tables ([`Link::tables`]), and it starts
/// at "Link to the file" for a rule that would link some table, the dialog says each table follows
/// its own size (#2977).
fn link_choice(ui: &mut egui::Ui, link: &mut Link, t: &Tokens) {
    let dim = |text: &str| egui::RichText::new(text.to_string()).color(t.text_dim);
    ui.add_enabled_ui(link.copy, |ui| {
        link.answered |= ui.radio_value(&mut link.linked, false, tl!("Copy into the project")).clicked();
        ui.label(dim(tl!("Editable. The project file grows with its data.")));
    })
    .response
    .on_disabled_hover_text(tl!("Too large to read whole: it can only be linked."));
    link.answered |= ui.radio_value(&mut link.linked, true, tl!("Link to the file")).clicked();
    ui.add(
        egui::Label::new(dim(tl!(
            "The project keeps where the file is. Read in place, a view at a time: to edit it or define its projection, Load All Features first."
        )))
        .wrap(),
    );
    if link.tables && link.rule && !link.answered {
        ui.add(
            egui::Label::new(dim(tl!("Until you choose, each table follows its own size: large ones are linked, small ones copied.")))
                .wrap(),
        );
    }
}

/// A GeoParquet's nested columns (#3889), each a checkbox, none ticked at first: one ticked is
/// read as a field too, a list, map or struct as its JSON text. At most as many as
/// `layer.addData` reads can be ticked; past that the others are greyed out.
fn column_choice(ui: &mut egui::Ui, columns: &mut [(String, String, bool)], t: &Tokens) {
    ui.label(egui::RichText::new(tl!("Nested columns")).strong());
    ui.add(
        egui::Label::new(
            egui::RichText::new(crate::i18n::fmt(
                "Read the ones ticked as fields too: a list, map or struct as its JSON text. Each takes memory for every row. At most {n} at once.",
                &[("n", &rustgis_engine::data::source::parquet::MAX_COLUMNS.to_string())],
            ))
            .color(t.text_dim),
        )
        .wrap(),
    );
    egui::Frame::NONE.stroke(egui::Stroke::new(1.0, t.border)).corner_radius(6).inner_margin(6).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("nested_columns").max_height(132.0).auto_shrink([false, true]).show(ui, |ui| {
            let full = columns.iter().filter(|(_, _, on)| *on).count() >= rustgis_engine::data::source::parquet::MAX_COLUMNS;
            for (path, kind, on) in columns.iter_mut() {
                let kind = match kind.as_str() {
                    "list" => tl!("list"),
                    "map" => tl!("map"),
                    "struct" => tl!("struct"),
                    _ => tl!("value"),
                };
                let label = crate::i18n::fmt("{path} ({kind})", &[("path", path.as_str()), ("kind", kind)]);
                ui.add_enabled(*on || !full, egui::Checkbox::new(on, label));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_engine::{Project, Session};

    /// A file's one layer that opens only by its name is added by it (#5341).
    #[test]
    fn a_layer_that_needs_its_name_is_added_by_it() {
        let listing = json!({"count": 1, "layers": ["centroid"], "named": true});
        assert_eq!(one_layer_request("b.parquet", Ok(listing.clone())), json!({"path": "b.parquet", "layer": "centroid"}));
        let plain = json!({"count": 1, "layers": ["b"]});
        assert_eq!(one_layer_request("b.parquet", Ok(plain.clone())), json!({"path": "b.parquet"}));
        assert_eq!(named_layer(&plain), None);
        // Several are chosen from.
        assert_eq!(named_layer(&json!({"count": 2, "layers": ["a", "b"], "named": true})), None);
    }

    /// A package's one listed layer under a geodatabase is added by it (#4687); one that is a
    /// dataset, a file, a listing of several, or a failed listing isn't.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_packages_one_feature_class_is_added_by_it() {
        let one = |layer: &str| json!({"count": 1, "layers": [layer]});
        assert_eq!(one_class("G.mpkx", &one("p30/a.gdb/roads")).as_deref(), Some("p30/a.gdb/roads"));
        assert_eq!(one_class("G.MPKX", &one("p30/A.GDB/roads")).as_deref(), Some("p30/A.GDB/roads"));
        assert_eq!(one_class("G.mpkx", &one("p30/a.gdb")), None);
        assert_eq!(one_class("G.mpkx", &one("p30/towns.geojson")), None);
        assert_eq!(one_class("G.mpkx", &json!({"count": 2, "layers": ["p30/a.gdb/roads", "p30/a.gdb/rivers"]})), None);
        assert_eq!(one_class("data.gdb", &one("roads")), None);
        // The request the chooser sends for its one layer.
        assert_eq!(one_layer_request("G.mpkx", Ok(one("p30/a.gdb/roads"))), json!({"path": "G.mpkx", "layer": "p30/a.gdb/roads"}));
        assert_eq!(one_layer_request("G.mpkx", Ok(one("p30/towns.geojson"))), json!({"path": "G.mpkx"}));
        assert_eq!(one_layer_request("G.mpkx", Err("unreadable".into())), json!({"path": "G.mpkx"}));
    }

    /// A geodatabase with feature datasets and every layer ticked is added whole, so they become
    /// groups; with one unticked, or with no dataset, the ticked layers are added by name (#4514).
    #[test]
    fn a_geodatabase_with_feature_datasets_ticked_whole_is_added_whole() {
        let layers = |on: bool| vec![("roads".to_string(), true), ("rails".to_string(), on)];
        let asked = |on, datasets| request("t.gdb", &ticked(&layers(on), datasets), None, "", &[]);
        assert_eq!(asked(true, true), json!({"path": "t.gdb"}));
        assert_eq!(asked(false, true), json!({"path": "t.gdb", "layer": "roads"}));
        assert_eq!(asked(true, false), json!({"path": "t.gdb", "layers": ["roads", "rails"]}));
    }

    /// A `.sde` file dropped or added opens the geodatabase form filled from it, and adds no layer.
    #[test]
    fn a_sde_file_added_opens_the_geodatabase_form() {
        let path = format!("{}/../data/testdata/sde/sqlserver-os.sde", env!("CARGO_MANIFEST_DIR"));
        let mut app = crate::RustGisApp::with_sample();
        let layers = app.session.project.maps.first().map_or(0, |m| m.layers.len());
        add_file(&mut app, &path).unwrap();
        assert_eq!(app.dialogs.open, Some("newConnection"));
        assert!(app.ui.connection.form);
        assert_eq!(app.ui.connection.server, "gisdb.example.invalid");
        assert_eq!(app.session.project.maps.first().map_or(0, |m| m.layers.len()), layers);
    }

    /// The app drawn for a test, past its first frames (which install the fonts).
    fn harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h
    }

    /// Writes `ds` to a GeoPackage at `path` as two tables, `a` and `b`.
    fn two_table_gpkg(ds: &rustgis_engine::data::Dataset, path: &std::path::Path) {
        for table in ["a", "b"] {
            let add = rustgis_engine::data::io::GpkgTable { mode: rustgis_engine::data::io::GpkgMode::AddTable, name: Some(table.into()) };
            rustgis_engine::data::io::write_path_to(ds, path, rustgis_engine::data::raster::Crs::LonLat, &add).unwrap();
        }
    }

    /// A chooser whose listing has already landed, for the project `opened`.
    fn listed(opened: u64, path: &str, result: Result<Value, String>) -> Chooser {
        let slot: crate::Slot<Result<Value, String>> = crate::Slot::default();
        *slot.lock().unwrap() = Some(result);
        Chooser {
            group: None,
            path: path.to_string(),
            listing: Some(slot),
            layers: Vec::new(),
            datasets: false,
            filter: String::new(),
            encoding: String::new(),
            pick: true,
            link: None,
            only: None,
            columns: Vec::new(),
            opened,
            #[cfg(not(target_arch = "wasm32"))]
            follows_open: false,
            folder: None,
            stop: Default::default(),
        }
    }

    const KML: &str = r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
<Placemark><name>A</name><Point><coordinates>8.5,47.4</coordinates></Point></Placemark>
<Placemark><name>B</name><LineString><coordinates>8.5,47.4 8.6,47.5</coordinates></LineString></Placemark>
</Document></kml>"#;

    #[test]
    fn geolibre_local_drop_and_browser_route_import_without_replacing_work() {
        let dir = std::env::temp_dir().join(format!("rustgis-geolibre-add-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = json!({"version":"0.2.0","name":"Dropped map","mapView":{},"basemapStyleUrl":"","layers":[]}).to_string();
        for name in ["map.geolibre", "map.geolibre.json"] {
            let path = dir.join(name);
            std::fs::write(&path, &text).unwrap();
            let mut app = RustGisApp::with_sample();
            let original = app.session.map().name.clone();
            let maps = app.session.project.maps.len();
            add_file(&mut app, &path.to_string_lossy()).unwrap();
            assert_eq!(app.session.project.maps.len(), maps + 1);
            assert_eq!(app.session.project.maps[0].name, original);
            assert_eq!(app.session.map().name, "Dropped map");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A file in Recent or Favourites with several layers asks which to add, as Add Data does; one
    /// recorded with its layer adds that layer.
    #[test]
    fn a_recent_file_with_several_layers_asks_which() {
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let gdb = std::env::temp_dir().join("rustgis-recent-asks.gdb").display().to_string();
        let file =
            |extra: Value| rustgis_engine::sources::Source { kind: "file".into(), name: "Parcels".into(), address: gdb.clone(), extra };
        crate::sourcespane::open(&mut app, &file(Value::Null)).unwrap();
        assert_eq!(app.ui.choosing.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), [gdb.as_str()]);
        app.ui.choosing.clear();
        // (The geodatabase isn't there, so adding its layer fails: but it asks nothing.)
        let _ = crate::sourcespane::open(&mut app, &file(json!({"layer": "roads"})));
        assert!(app.ui.choosing.is_empty());
    }

    /// A file with several layers lists them, all ticked, and adds the ones chosen, each by name;
    /// one with a single layer, or that can't be listed, is added as before.
    #[test]
    fn several_layers_are_chosen_one_is_added() {
        use egui_kittest::kittest::Queryable;
        let dir = tempfile::tempdir().unwrap();
        let kml = dir.path().join("two.kml");
        std::fs::write(&kml, KML).unwrap();
        let kml = kml.display().to_string();
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let listing = app.session.run("info.fileLayers", &json!({"path": kml}));
        let names: Vec<String> =
            listing.as_ref().unwrap()["layers"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        assert_eq!(names.len(), 2, "{listing:?}");
        let mut h = harness(app);
        let opened = h.state().session.opened;
        let before = h.state().session.map().layers.len();
        h.state_mut().ui.choosing.push(listed(opened, &kml, listing));
        h.run_steps(2);
        let c = h.state().ui.choosing.first().unwrap();
        assert!(c.listing.is_none());
        assert_eq!(c.layers, names.iter().map(|n| (n.clone(), true)).collect::<Vec<_>>());
        // The first unticked, the second added.
        h.get_by_label(&names[0]).click();
        h.run_steps(2);
        h.get_by_label("Add 1").click();
        h.run_steps(2);
        assert!(h.state().ui.choosing.is_empty());
        let map = h.state().session.map();
        assert_eq!(map.layers.len(), before + 1);
        assert_eq!(map.layers.last().map(|l| l.name.as_str()), Some(names[1].as_str()));
        // One layer: added without asking. A listing error: layer.addData says what is wrong.
        let geojson = dir.path().join("one.geojson");
        std::fs::write(&geojson, r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#).unwrap();
        let geojson = geojson.display().to_string();
        h.state_mut().ui.choosing.push(listed(opened, &geojson, Ok(json!({"count": 1, "layers": ["one"]}))));
        h.run_steps(2);
        assert!(h.state().ui.choosing.is_empty());
        assert_eq!(h.state().session.map().layers.len(), before + 2);
        let mark = h.state().session.notice_mark();
        h.state_mut().ui.choosing.push(listed(opened, "/nonexistent/x.gpkg", Err("no such file".into())));
        h.run_steps(2);
        assert!(h.state().ui.choosing.is_empty());
        assert_eq!(h.state().session.notices_since(mark).len(), 1, "a failure is told once");
        // A listing that left datasets out (a File Geodatabase past its 512th) offers the rest and
        // says those left out once, as a loss; a listing that left none out says nothing (#4585).
        let said = "many: 8 datasets past the first 512 aren't listed: t512, t513, t514, t515, t516 and 3 more";
        let mark = h.state().session.notice_mark();
        let many = json!({"count": 2, "layers": ["t000", "t001"], "leftOut": 8, "leftOutSaid": [said]});
        h.state_mut().ui.choosing.push(listed(opened, "/data/many.gdb", Ok(many)));
        h.run_steps(2);
        assert_eq!(h.state().ui.choosing.first().map(|c| c.layers.len()), Some(2));
        let notices: Vec<_> = h.state().session.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        assert_eq!(notices, [(said.to_string(), Some(rustgis_engine::data::loss::LossCode::DroppedOverLimit))]);
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        // A package's datasets whose layers couldn't be listed are offered by name, and said once.
        let said = "Broken.ppkx: the layers of 2 datasets couldn't be listed, so each is listed by its name: a.gpkg; b.gpkg";
        let mark = h.state().session.notice_mark();
        let broken = json!({"count": 3, "layers": ["a.gpkg", "b.gpkg", "towns.geojson"], "unlistedSaid": said});
        h.state_mut().ui.choosing.push(listed(opened, "/data/Broken.ppkx", Ok(broken)));
        h.run_steps(2);
        assert_eq!(h.state().ui.choosing.first().map(|c| c.layers.len()), Some(3));
        let notices: Vec<_> = h.state().session.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        assert_eq!(notices, [(said.to_string(), None)]);
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(h.state().ui.choosing.is_empty());
        // Cancel adds nothing.
        let mark = h.state().session.notice_mark();
        h.state_mut().ui.choosing.push(listed(opened, &kml, Ok(json!({"count": 2, "layers": names.clone()}))));
        h.run_steps(2);
        assert!(h.state().session.notices_since(mark).is_empty());
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(h.state().ui.choosing.is_empty());
        assert_eq!(h.state().session.map().layers.len(), before + 2);
        // Another project opened while a file waits: its layers never go to the new project.
        h.state_mut().ui.choosing.push(listed(opened, &kml, Ok(json!({"count": 2, "layers": names}))));
        h.state_mut().session.run("project.new", &json!({})).unwrap();
        assert_ne!(h.state().session.opened, opened);
        let fresh = h.state().session.map().layers.len();
        h.run_steps(2);
        assert!(h.state().ui.choosing.is_empty());
        assert_eq!(h.state().session.map().layers.len(), fresh);
    }

    /// The dialog asks by the engine's list ([`rustgis_engine::cmd::layer::asks_link`]), reading
    /// a typed path without the spaces around it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_dialog_asks_by_the_engines_list_of_formats() {
        assert!(super::links("roads.gpkg") && super::links("  ROADS.GeoJSON "));
        assert!(!super::links("roads.json") && !super::links(" scan.laz ") && !super::links(""));
    }

    /// A file Add Data can link asks whether to copy it into the project or link to it (#2350),
    /// starting from what Add Data does without asking; a GeoPackage of several tables asks once,
    /// at the foot of Choose Layers, or on its own with Ask Which Layers to Add off.
    #[test]
    fn a_linkable_file_asks_whether_to_copy_or_link() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        let dir = tempfile::tempdir().unwrap();
        let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for i in 0..3 {
            ds.push(Some(Geometry::Point(Coord::new(i as f64, 1.0))), vec![V::Text(format!("p{i}"))]);
        }
        let fgb = dir.path().join("one.fgb");
        rustgis_engine::data::io::write_path(&ds, &fgb).unwrap();
        let gpkg = dir.path().join("two.gpkg");
        two_table_gpkg(&ds, &gpkg);
        let (fgb, gpkg) = (fgb.display().to_string(), gpkg.display().to_string());
        let mut app = RustGisApp::new(Session::new(Project::default()));
        // Dropped, picked or double-clicked, it waits for the answer.
        assert_eq!(add_file(&mut app, &fgb).unwrap(), json!({"choosing": fgb}));
        assert!(app.ui.choosing.len() == 1 && app.session.map().layers.is_empty());
        app.ui.choosing.clear();
        let listing = |h: &mut egui_kittest::Harness<'static, RustGisApp>, path: &str| {
            let v = h.state_mut().session.run("info.fileLayers", &json!({"path": path, "link": true}));
            let opened = h.state().session.opened;
            let mut c = listed(opened, path, v);
            c.pick = h.state().ui.ask_layers && lists_layers(path);
            h.state_mut().ui.choosing.push(c);
            h.run_steps(2);
        };
        let newest_linked =
            |h: &egui_kittest::Harness<'static, RustGisApp>| h.state().session.map().layers.first().map(|l| l.is_streamed());
        let geojson = dir.path().join("big.geojson");
        rustgis_engine::data::io::write_path(&ds, &geojson).unwrap();
        let geojson = geojson.display().to_string();
        let mut h = harness(app);
        // A GeoJSON file starts at Link by its size, and `layer.addData` unasked would decide by
        // its count once read in place: the answer shown is sent, untouched, so Add does it.
        let opened = h.state().session.opened;
        h.state_mut().ui.choosing.push(listed(
            opened,
            &geojson,
            Ok(json!({"count": 1, "layers": ["big"], "link": {"linked": true, "copy": true}})),
        ));
        h.run_steps(2);
        h.get_by_label("Add").click();
        h.run_steps(2);
        assert_eq!(newest_linked(&h), Some(true), "Link shown: linked");
        // Small: Copy is chosen, so Add (or Enter) adds it as today.
        listing(&mut h, &fgb);
        h.get_by_label("Link to the file");
        h.get_by_label("Add").click();
        h.run_steps(2);
        assert!(h.state().ui.choosing.is_empty());
        assert_eq!(newest_linked(&h), Some(false));
        // Link chosen: read in place, the project keeps its path.
        listing(&mut h, &fgb);
        h.get_by_label("Link to the file").click();
        h.run_steps(2);
        h.get_by_label("Add").click();
        h.run_steps(2);
        assert_eq!(newest_linked(&h), Some(true));
        // Too large to read whole: Copy can't be chosen.
        let opened = h.state().session.opened;
        h.state_mut().ui.choosing.push(listed(
            opened,
            &fgb,
            Ok(json!({"count": 1, "layers": ["one"], "link": {"linked": false, "copy": false}})),
        ));
        h.run_steps(2);
        h.get_by_label("Copy into the project").click();
        h.run_steps(2);
        h.get_by_label("Add").click();
        h.run_steps(2);
        assert_eq!(newest_linked(&h), Some(true));
        // Several tables: one choice for the tables ticked.
        let before = h.state().session.map().layers.len();
        listing(&mut h, &gpkg);
        h.get_by_label("Link to the file").click();
        h.run_steps(2);
        h.get_by_label("Add 2").click();
        h.run_steps(2);
        let layers = &h.state().session.map().layers;
        assert_eq!(layers.len(), before + 2);
        // New layers go on top.
        assert!(layers[..2].iter().all(|l| l.is_streamed()));
        // The answer left as it starts sends nothing, so each table keeps its own size rule (a
        // small table of a GeoPackage whose large one starts the answer at Link is still copied).
        let before = h.state().session.map().layers.len();
        let opened = h.state().session.opened;
        let mut c = listed(opened, &gpkg, Ok(json!({"count": 2, "layers": ["a", "b"], "link": {"linked": true, "copy": true}})));
        c.pick = true;
        h.state_mut().ui.choosing.push(c);
        h.run_steps(2);
        h.get_by_label("Add 2").click();
        h.run_steps(2);
        let layers = &h.state().session.map().layers;
        assert_eq!(layers.len(), before + 2);
        assert!(layers[..2].iter().all(|l| !l.is_streamed()), "small tables keep their rule: copied");
        // Link clicked, though it was already selected: every table ticked is linked.
        let mut c = listed(opened, &gpkg, Ok(json!({"count": 2, "layers": ["a", "b"], "link": {"linked": true, "copy": true}})));
        c.pick = true;
        h.state_mut().ui.choosing.push(c);
        h.run_steps(2);
        h.get_by_label("Link to the file").click();
        // The note goes with the answer and moves the buttons up; the Add button is found a frame later.
        h.run_steps(2);
        h.get_by_label("Add 2").click();
        h.run_steps(2);
        let layers = &h.state().session.map().layers;
        assert_eq!(layers.len(), before + 4);
        assert!(layers[..2].iter().all(|l| l.is_streamed()), "Link answered: every table linked");
        let before = before + 2;
        // Ask Which Layers to Add off: every table, with the same question.
        h.state_mut().ui.ask_layers = false;
        assert_eq!(add_file(h.state_mut(), &gpkg).unwrap(), json!({"choosing": gpkg}));
        h.state_mut().ui.choosing.clear();
        listing(&mut h, &gpkg);
        assert!(h.query_by_label("Select All").is_none(), "no list of tables");
        h.get_by_label("Add").click();
        h.run_steps(2);
        let layers = &h.state().session.map().layers;
        assert_eq!(layers.len(), before + 4);
        assert!(layers[..2].iter().all(|l| !l.is_streamed()));
    }

    /// Two tables ticked of a GeoPackage are one request, so one Undo step takes both away
    /// (#5089).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn two_ticked_tables_are_one_undo_step() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        let dir = tempfile::tempdir().unwrap();
        let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 1.0))), vec![V::Text("p".into())]);
        let gpkg = dir.path().join("two.gpkg");
        two_table_gpkg(&ds, &gpkg);
        let gpkg = gpkg.display().to_string();
        let mut h = harness(RustGisApp::new(Session::new(Project::default())));
        // Read as the desktop app reads it, on a thread of its own.
        h.state_mut().reads_off_frame = true;
        let opened = h.state().session.opened;
        h.state_mut().ui.choosing.push(listed(opened, &gpkg, Ok(json!({"count": 2, "layers": ["a", "b"]}))));
        h.run_steps(2);
        h.get_by_label("Add 2").click();
        h.run_steps(1);
        let started = std::time::Instant::now();
        while crate::readjob::busy(h.state()) {
            assert!(started.elapsed().as_secs() < 60, "the read never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the read thread
            h.run_steps(1);
        }
        h.run_steps(2);
        let names = |h: &egui_kittest::Harness<'static, RustGisApp>| {
            h.state().session.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(&h), ["b", "a"]);
        h.state_mut().session.run("edit.undo", &json!({})).unwrap();
        assert!(names(&h).is_empty(), "one Undo takes both away: {:?}", names(&h));
    }

    /// A GeoParquet's nested columns are offered unticked (#3889): added untouched, none is asked
    /// for; one ticked goes in `"columns"` (here a path the file hasn't, which the add then says).
    #[test]
    fn a_geoparquets_nested_columns_are_read_only_when_ticked() {
        use egui_kittest::kittest::Queryable;
        let path = format!("{}/../engine/testdata/reading-losses/xy.parquet", env!("CARGO_MANIFEST_DIR"));
        let mut h = harness(RustGisApp::new(Session::new(Project::default())));
        let asked = |h: &mut egui_kittest::Harness<'static, RustGisApp>, tick: bool| {
            let opened = h.state().session.opened;
            let listing = json!({"count": 1, "layers": ["xy"], "link": {"linked": false, "copy": true},
                "columns": [{"path": "names", "kind": "struct"}, {"path": "names.primary", "kind": "value"}]});
            h.state_mut().ui.choosing.push(listed(opened, &path, Ok(listing)));
            h.run_steps(2);
            h.get_by_label("Nested columns");
            let name = h.get_by_label("names.primary (value)");
            use egui_kittest::kittest::NodeT;
            assert_eq!(name.accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
            if tick {
                name.click();
                h.run_steps(2);
            }
            let mark = h.state().session.notice_mark();
            h.get_by_label("Add").click();
            h.run_steps(4);
            assert!(h.state().ui.choosing.is_empty());
            h.state().session.notices_since(mark).iter().any(|n| n.text.contains("1 column asked for isn't in the file: names.primary"))
        };
        assert!(!asked(&mut h, false), "nothing ticked: no column asked for");
        assert!(asked(&mut h, true), "the one ticked is asked for");
        assert_eq!(h.state().session.map().layers.len(), 2);
    }

    /// A GeoPackage whose question starts at "Link to the file" for a rule that links some table
    /// says, until the user answers, that each table follows its own size (#2977), with the list of
    /// tables or without it (Ask Which Layers to Add off); a file answered, one that copies all,
    /// and a file of one table say nothing of the kind.
    #[test]
    fn a_link_question_says_each_table_follows_its_size_until_answered() {
        use egui_kittest::kittest::Queryable;
        const NOTE: &str = "Until you choose, each table follows its own size: large ones are linked, small ones copied.";
        // Whether the note is there before the answer and after a click on Link.
        let shown = |listing: Value, pick: bool| {
            let mut h = harness(RustGisApp::new(Session::new(Project::default())));
            let opened = h.state().session.opened;
            let mut c = listed(opened, "/nonexistent/survey.gpkg", Ok(listing));
            c.pick = pick;
            h.state_mut().ui.choosing.push(c);
            h.run_steps(2);
            let before = h.query_by_label(NOTE).is_some();
            h.get_by_label("Link to the file").click();
            h.run_steps(2);
            (before, h.query_by_label(NOTE).is_some())
        };
        let mixed = json!({"count": 2, "layers": ["a", "b"], "link": {"linked": true, "copy": true}});
        assert_eq!(shown(mixed.clone(), true), (true, false), "said until the answer, then no longer");
        assert_eq!(shown(mixed, false), (true, false), "the same with no list of tables");
        let small = json!({"count": 2, "layers": ["a", "b"], "link": {"linked": false, "copy": true}});
        assert_eq!(shown(small, true), (false, false), "every table copied: nothing to say");
        let one = json!({"count": 1, "layers": ["a"], "link": {"linked": true, "copy": true}});
        assert_eq!(shown(one, false), (false, false), "one table: no rule to follow per table");
    }

    /// Several layers that open only by name are listed with Ask Which Layers to Add off too, as
    /// the file added without one is refused (#5341); others aren't.
    #[test]
    fn layers_that_open_only_by_name_are_always_listed() {
        let listed_names = |named: bool| {
            let mut h = harness(RustGisApp::new(Session::new(Project::default())));
            let opened = h.state().session.opened;
            let listing = json!({"count": 2, "layers": ["a", "b"], "named": named, "link": {"linked": false, "copy": true}});
            let mut c = listed(opened, "/nonexistent/buildings.parquet", Ok(listing));
            c.pick = false;
            h.state_mut().ui.choosing.push(c);
            h.run_steps(2);
            h.state().ui.choosing[0].layers.clone()
        };
        assert_eq!(listed_names(true), [("a".to_string(), true), ("b".to_string(), true)]);
        assert!(listed_names(false).is_empty());
    }

    /// Cancel, or the window closed, stops the listing still on its way (AGENTS.md › Never hold
    /// the window): a GeoPackage's tables stop being opened and counted (#2350).
    #[test]
    fn cancel_stops_the_listing_on_its_way() {
        use egui_kittest::kittest::Queryable;
        let app = RustGisApp::new(Session::new(Project::default()));
        let mut h = harness(app);
        let opened = h.state().session.opened;
        let mut c = listed(opened, "/nonexistent/survey.gpkg", Ok(json!({})));
        c.listing = Some(crate::Slot::default());
        let stop = c.stop.clone();
        h.state_mut().ui.choosing.push(c);
        h.run_steps(2);
        assert!(!stop.load(std::sync::atomic::Ordering::Relaxed));
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(h.state().ui.choosing.is_empty());
        assert!(stop.load(std::sync::atomic::Ordering::Relaxed), "the listing is told to stop");
    }

    /// The listing Add Data starts stops when Cancel sets its flag (#2827): through
    /// [`list_in_background`], a flag already set on a GeoPackage of two tables lands a listing
    /// with no question made, one still clear lands it with one. Deleting `also_stop_when` from
    /// [`list_layers`], or `list_in_background` passing it another flag, fails the first.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_listing_told_to_stop_makes_no_question() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        use std::sync::{Arc, atomic::AtomicBool};
        let dir = tempfile::tempdir().unwrap();
        let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 1.0))), vec![V::Text("p".into())]);
        let gpkg = dir.path().join("two.gpkg");
        two_table_gpkg(&ds, &gpkg);
        let gpkg = gpkg.display().to_string();
        let inline = |_: &crate::Slot<Result<Value, String>>, work: Box<dyn FnOnce() + Send>| work();
        let landed = |slot: crate::Slot<Result<Value, String>>| slot.lock().unwrap().take().expect("the work ran").unwrap();
        // Stopped (as on Cancel), it still wakes the window, which then says what it left.
        // A new context asks for its first frames itself: drawn until it doesn't.
        let wake = egui::Context::default();
        for _ in 0..4 {
            wake.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        }
        assert!(!wake.has_requested_repaint(), "settled");
        let told = landed(list_in_background(&gpkg, None, Arc::new(AtomicBool::new(true)), Some(wake.clone()), inline));
        assert!(wake.has_requested_repaint(), "the window is woken when the listing ends");
        assert_eq!(told["layers"], json!(["a", "b"]));
        assert!(told.get("link").is_none(), "stopped: no question made: {told}");
        let free = landed(list_in_background(&gpkg, None, Arc::new(AtomicBool::new(false)), None, inline));
        assert_eq!(free["link"], json!({"linked": false, "copy": true}), "not stopped: a question: {free}");
    }

    /// Another project opened while the listing is on its way drops the chooser, and the listing
    /// stops as on Cancel (#2827).
    #[test]
    fn another_project_stops_the_listing_on_its_way() {
        let app = RustGisApp::new(Session::new(Project::default()));
        let mut h = harness(app);
        let opened = h.state().session.opened;
        let mut c = listed(opened, "/nonexistent/survey.gpkg", Ok(json!({})));
        c.listing = Some(crate::Slot::default());
        let stop = c.stop.clone();
        h.state_mut().ui.choosing.push(c);
        h.run_steps(2);
        assert!(!stop.load(std::sync::atomic::Ordering::Relaxed));
        h.state_mut().session.run("project.new", &json!({})).unwrap();
        h.run_steps(2);
        assert!(h.state().ui.choosing.is_empty());
        assert!(stop.load(std::sync::atomic::Ordering::Relaxed), "the listing is told to stop");
    }

    /// A relative path is listed from the open project's folder, as Add Data reads it, and one
    /// asked for while a project opens from the folder of the project that opens (#5992).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_relative_path_is_listed_from_the_project_it_is_added_to() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 1.0))), vec![V::Text("p".into())]);
        let landed = |app: &mut RustGisApp| {
            let slot = app.ui.choosing[0].listing.clone().expect("a listing");
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                if let Some(listed) = slot.lock().unwrap().take() {
                    return listed.expect("listed")["layers"].clone();
                }
                assert!(std::time::Instant::now() < end, "the listing never landed");
                std::thread::yield_now();
            }
        };
        let saved = |dir: &std::path::Path| {
            let mut session = Session::new(Project::default());
            session.run("project.saveAs", &json!({"path": dir.join("p.rgis").display().to_string()})).unwrap();
            session
        };
        let (old, new) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // A file of the same name in each folder, told apart by its tables.
        two_table_gpkg(&ds, &new.path().join("rel-5992.gpkg"));
        rustgis_engine::data::io::write_path(&ds, &old.path().join("rel-5992.gpkg")).unwrap();

        // As a saved file source adds it, by the path it holds.
        let mut app = RustGisApp::new(saved(new.path()));
        add_file(&mut app, "rel-5992.gpkg").unwrap();
        assert_eq!(landed(&mut app), json!(["a", "b"]));
        let listed = new.path().join("rel-5992.gpkg").display().to_string();
        assert_eq!(app.ui.choosing[0].path, listed, "added by the path listed");
        // A Save As elsewhere while the chooser is open: still that file.
        app.session.run("project.saveAs", &json!({"path": old.path().join("q.rgis").display().to_string()})).unwrap();
        assert_eq!(app.ui.choosing[0].path, listed);

        // Asked for while a project opens: listed from the folder of the one that opens.
        let mut h = harness(RustGisApp::new(saved(old.path())));
        h.state_mut().reads_off_frame = true;
        h.state_mut().run("project.open", json!({"path": new.path().join("p.rgis").display().to_string()})).unwrap();
        assert!(crate::reading_a_project(h.state()), "the project is read on its own thread");
        h.state_mut().run("ui.addFile", json!({"path": "rel-5992.gpkg"})).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while h.state().ui.choosing.first().is_some_and(|c| c.layers.is_empty()) {
            assert!(std::time::Instant::now() < end, "the listing never landed");
            h.step();
            std::thread::yield_now();
        }
        let listed: Vec<&str> = h.state().ui.choosing.iter().flat_map(|c| &c.layers).map(|(name, _)| name.as_str()).collect();
        assert_eq!(listed, ["a", "b"]);
    }

    /// Only data waits for an open with its path as given: the rest is read at once, from the
    /// folder its path is resolved against (#5992).
    #[test]
    fn only_data_waits_for_an_open() {
        for data in ["a.gpkg", "a.gdb", "a.shp", "a.tif", "a.ppkx"] {
            assert!(waits_for_the_open(data), "{data}");
        }
        for at_once in ["a.rgis", "a.rgistemplate", "a.SDE", "a.dxf"] {
            assert!(!waits_for_the_open(at_once), "{at_once}");
        }
    }

    /// With no saved project, a relative path is listed from the working folder and added by its
    /// full path, so a first save elsewhere doesn't change the file (#5992).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_unsaved_projects_relative_path_is_made_full() {
        let mut app = RustGisApp::new(Session::new(Project::default()));
        add_file(&mut app, "rel-5992-none.gpkg").unwrap();
        let full = std::env::current_dir().unwrap().join("rel-5992-none.gpkg").display().to_string();
        assert_eq!(app.ui.choosing[0].path, full);
    }

    /// The setting: off, a file is added whole without listing it; it is kept as a preference.
    #[test]
    fn the_setting_adds_every_layer() {
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let saved = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = saved.clone();
        app.services.save_pref = Some(Box::new(move |k, v| log.lock().unwrap().push((k.to_string(), v.to_string()))));
        assert!(app.ui.ask_layers);
        assert_eq!(app.run("ui.askLayers", json!({"on": false})).unwrap(), json!({"on": false}));
        // A value that isn't true or false is refused and changes nothing.
        for junk in [json!({"on": "true"}), json!({"on": 1}), json!({"on": [true]})] {
            assert!(app.run("ui.askLayers", junk).is_err());
            assert!(!app.ui.ask_layers);
        }
        assert_eq!(saved.lock().unwrap().last().cloned(), Some(("ask_file_layers".to_string(), "off".to_string())));
        // A geodatabase that isn't there: added straight away (and refused), never listed. (A
        // GeoPackage is listed either way, to ask whether to copy or link it: #2350.)
        assert!(app.run("ui.addFile", json!({"path": "/nonexistent/x.gdb"})).is_err());
        assert!(app.ui.choosing.is_empty());
        app.run("ui.askLayers", json!({"on": true})).unwrap();
        assert!(app.run("ui.addFile", json!({"path": "/nonexistent/x.gdb"})).is_ok());
        assert_eq!(app.ui.choosing.len(), 1);
        assert!(app.run("ui.addFile", json!({})).is_err());
    }

    /// Ask Where to Unpack Packages (#5086): a folder is asked for before a package is opened.
    /// Cancelling adds nothing, the setting is kept, and turned off, the packages folder is used
    /// again.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn ask_where_to_unpack_asks_for_a_folder() {
        // The variable is used over any choice, and nothing is asked.
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let pick = |folder: Option<&std::path::Path>| {
            crate::dialogs::PICKED.with(|p| *p.borrow_mut() = folder.map(|f| f.display().to_string()));
        };
        let dir = tempfile::tempdir().unwrap();
        // 32 bytes are all that is read of a package before the folder it unpacks to is looked
        // through, and a file stands where that folder would be: nothing is written.
        let package = dir.path().join("Chile.ppkx");
        std::fs::write(&package, [0u8; 32]).unwrap();
        let path = package.display().to_string();
        let chosen = dir.path().join("chosen");
        std::fs::write(&chosen, "").unwrap();
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let saved = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = saved.clone();
        app.services.save_pref = Some(Box::new(move |k, v| log.lock().unwrap().push((k.to_string(), v.to_string()))));
        assert!(!app.ui.ask_packages_folder);
        assert_eq!(app.run("ui.askPackagesFolder", json!({"on": true})).unwrap(), json!({"on": true}));
        for junk in [json!({"on": "true"}), json!({"on": 1}), json!({"on": [true]})] {
            assert!(app.run("ui.askPackagesFolder", junk).is_err());
            assert!(app.ui.ask_packages_folder);
        }
        assert_eq!(saved.lock().unwrap().last().cloned(), Some(("ask_packages_folder".to_string(), "on".to_string())));

        pick(None);
        app.run("ui.addFile", json!({"path": &path})).unwrap();
        assert!(app.ui.choosing.is_empty(), "cancelled, nothing is opened");

        pick(Some(&chosen));
        app.run("ui.addFile", json!({"path": &path})).unwrap();
        assert_eq!(app.ui.choosing.len(), 1);
        assert_eq!(app.session.packages_folder_for(&path), app.session.packages_folder(), "the choice is for that request alone");
        // Choose Layers lists the package there too: its listing fails on that file and names it.
        let slot = app.ui.choosing[0].listing.clone().unwrap();
        let started = web_time::Instant::now();
        let listed = loop {
            if let Some(listed) = slot.lock().unwrap().take() {
                break listed;
            }
            assert!(started.elapsed().as_secs() < 60, "the listing didn't land");
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the listing runs on its own thread
        };
        let error = listed.unwrap_err();
        assert!(error.contains(&chosen.display().to_string()), "{error}");

        app.run("ui.askPackagesFolder", json!({"on": false})).unwrap();
        app.run("ui.addFile", json!({"path": &path})).unwrap();
        assert_eq!(app.session.packages_folder_for(&path), app.session.packages_folder());

        // Kept for the next start.
        let services = crate::Services {
            load_pref: Some(Box::new(|k| (k == "ask_packages_folder").then(|| "on".to_string()))),
            ..crate::Services::default()
        };
        let next = RustGisApp::new(Session::new(Project::default())).with_services(services);
        assert!(next.ui.ask_packages_folder);
    }

    /// A package by its address (#5086): the folder is asked for before anything is fetched, and
    /// the package that comes is unpacked there, off the frame.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn a_package_by_address_asks_for_its_folder_first() {
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let _turn = crate::fetching::turn();
        let dir = tempfile::tempdir().unwrap();
        // As above: a file stands where the folder would be, so nothing is written.
        let chosen = dir.path().join("chosen");
        std::fs::write(&chosen, "").unwrap();
        let server = crate::fetching::slow_ranges(vec![0u8; 32]);
        let p = json!({"url": format!("{}/Chile.ppkx", server.origin)});
        let mut app = RustGisApp::new(Session::new(Project::default()));
        app.ui.ask_packages_folder = true;

        // What a package doesn't take is refused before its folder is asked for.
        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(chosen.display().to_string()));
        for key in ["cog", "cube"] {
            let mut p = p.clone();
            p[key] = json!(true);
            let error = app.run("ui.addUrl", p).unwrap_err();
            assert!(error.contains(&format!("leave out \"{key}\"")), "{error}");
        }
        assert!(app.ui.downloads.is_empty() && crate::dialogs::PICKED.with(|p| p.borrow().is_some()), "no folder was asked for");

        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = None);
        app.run("ui.addUrl", p.clone()).unwrap();
        assert!(app.ui.downloads.is_empty(), "cancelled, nothing is fetched");

        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(chosen.display().to_string()));
        let mark = app.session.notice_mark();
        app.run("ui.addUrl", p).unwrap();
        assert_eq!(app.ui.downloads.len(), 1);
        let started = web_time::Instant::now();
        while !app.ui.downloads.is_empty() || !app.ui.page_reads.is_empty() || !app.ui.page_queue.is_empty() {
            assert!(started.elapsed().as_secs() < 60, "the package didn't land");
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: it is downloaded and unpacked on threads
        }
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains(&chosen.display().to_string())), "{said:?}");
        app.poll_data_downloads();
        assert!(app.ui.package_folders.is_empty());
    }

    /// The system's folder dialog answers later: an answer for a project replaced meanwhile adds
    /// nothing, and says so (#5086).
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn a_folder_chosen_for_a_replaced_project_adds_nothing() {
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Chile.ppkx").display().to_string();
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        app.services.path_picker = true;
        app.services.open_async = Some(Box::new(move |purpose| log.lock().unwrap().push(purpose.to_string())));
        app.run("ui.askPackagesFolder", json!({"on": true})).unwrap();
        let answer = |app: &mut RustGisApp| {
            let purpose = asked.lock().unwrap().last().cloned().expect("a folder was asked for");
            assert!(app.answer_path_then(&purpose, &[dir.path().join("chosen")]));
        };

        app.run("ui.addFile", json!({"path": &path})).unwrap();
        assert!(app.ui.choosing.is_empty(), "nothing is opened before the answer");
        answer(&mut app);
        assert_eq!(app.ui.choosing.len(), 1);

        app.ui.choosing.clear();
        app.run("ui.addFile", json!({"path": &path})).unwrap();
        app.run("project.new", json!({})).unwrap();
        let mark = app.session.notice_mark();
        answer(&mut app);
        assert!(app.ui.choosing.is_empty());
        let said = app.session.notices_since(mark);
        assert!(said.iter().any(|n| n.text.contains("for a project that was replaced")), "{said:?}");
    }

    /// The folder dialog answers around a project being read (#5086): one asked for while it read
    /// is for that project, and is dropped, saying so, if it didn't open; one asked for before it
    /// started is refused while it reads, without saying the project was already replaced.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn a_folder_chosen_around_a_project_opening() {
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Chile.ppkx").display().to_string();
        let good = dir.path().join("Good.rgis");
        Session::new(Project::default()).run("project.save", &json!({"path": good})).unwrap();
        let bad = dir.path().join("Bad.rgis");
        std::fs::write(&bad, "not a project").unwrap();

        let mut app = RustGisApp::new(Session::new(Project::default()));
        app.reads_off_frame = true;
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        app.services.path_picker = true;
        app.services.open_async = Some(Box::new(move |purpose| log.lock().unwrap().push(purpose.to_string())));
        app.run("ui.askPackagesFolder", json!({"on": true})).unwrap();
        let ask = |app: &mut RustGisApp| {
            app.run("ui.addFile", json!({"path": &path})).unwrap();
        };
        let answer = |app: &mut RustGisApp| {
            let purpose = asked.lock().unwrap().last().cloned().expect("a folder was asked for");
            let mark = app.session.notice_mark();
            assert!(app.answer_path_then(&purpose, &[dir.path().join("chosen")]));
            app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>()
        };
        let open = |app: &mut RustGisApp, project: &std::path::Path| {
            app.run("project.open", json!({"path": project})).unwrap();
            assert!(crate::readjob::opening(app), "read on a thread of its own");
        };
        let land = |app: &mut RustGisApp| {
            let started = web_time::Instant::now();
            while crate::readjob::land(app) {
                assert!(started.elapsed().as_secs() < 60, "the read didn't land");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the project is read on its own thread
            }
        };
        let not_opened = "as the project didn't open";

        // Answered after the project it was asked for failed to open.
        open(&mut app, &bad);
        ask(&mut app);
        land(&mut app);
        let said = answer(&mut app);
        assert!(app.ui.choosing.is_empty());
        assert!(said.iter().any(|t| t.contains(not_opened)), "{said:?}");
        assert_eq!(app.session.packages_folder_for(&path), app.session.packages_folder());

        // Answered while it still reads: it waits with that open, and goes when the open fails.
        open(&mut app, &bad);
        ask(&mut app);
        assert!(answer(&mut app).is_empty());
        assert_eq!(app.ui.choosing.len(), 1);
        let mark = app.session.notice_mark();
        land(&mut app);
        assert!(app.ui.choosing.is_empty());
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains(not_opened)));

        // Answered after it opened: it is for the project now open.
        open(&mut app, &good);
        ask(&mut app);
        land(&mut app);
        assert!(answer(&mut app).is_empty());
        assert_eq!(app.ui.choosing.len(), 1);
        app.ui.choosing.clear();

        // A project that started opening after the ask hasn't replaced this one yet.
        ask(&mut app);
        open(&mut app, &good);
        let said = answer(&mut app);
        assert!(app.ui.choosing.is_empty());
        assert!(said.iter().any(|t| t.starts_with("A project is opening")), "{said:?}");
        assert!(!said.iter().any(|t| t.contains("was replaced")), "{said:?}");
        land(&mut app);
        app.ui.choosing.clear();

        // Asked for while a project was read, but that one has been replaced since it opened.
        open(&mut app, &good);
        ask(&mut app);
        land(&mut app);
        app.run("project.new", json!({})).unwrap();
        let said = answer(&mut app);
        assert!(app.ui.choosing.is_empty());
        assert!(said.iter().any(|t| t.contains("for a project that was replaced")), "{said:?}");

        // Or another is being read after it.
        open(&mut app, &good);
        ask(&mut app);
        land(&mut app);
        open(&mut app, &good);
        let said = answer(&mut app);
        assert!(app.ui.choosing.is_empty());
        assert!(said.iter().any(|t| t.starts_with("A project is opening")), "{said:?}");
        land(&mut app);

        // Or another project was opened instead of the one it was asked for.
        open(&mut app, &bad);
        ask(&mut app);
        open(&mut app, &good);
        let said = answer(&mut app);
        assert!(app.ui.choosing.is_empty());
        assert!(said.iter().any(|t| t.contains(not_opened)), "{said:?}");
        land(&mut app);
    }

    /// The same package asked for again before it's added leaves the first request its folder,
    /// from Choose Layers and from a wait for a project to open (#5086).
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn each_request_for_a_package_keeps_its_own_folder() {
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("Chile.ppkx");
        std::fs::write(&package, [0u8; 32]).unwrap();
        let path = package.display().to_string();
        let folders = ["first-folder", "second-folder"].map(|name| dir.path().join(name));
        for folder in &folders {
            std::fs::write(folder, "").unwrap();
        }
        let good = dir.path().join("Good.rgis");
        Session::new(Project::default()).run("project.save", &json!({"path": good})).unwrap();
        let mut app = RustGisApp::new(Session::new(Project::default()));
        app.run("ui.askPackagesFolder", json!({"on": true})).unwrap();
        let ask_twice = |app: &mut RustGisApp| {
            for folder in &folders {
                crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(folder.display().to_string()));
                app.run("ui.addFile", json!({"path": &path})).unwrap();
            }
        };
        let said = |app: &RustGisApp, mark, folder: &std::path::Path| {
            app.session.notices_since(mark).iter().any(|n| n.text.contains(&folder.display().to_string()))
        };

        ask_twice(&mut app);
        assert_eq!(app.ui.choosing.len(), 2);
        let ctx = egui::Context::default();
        for folder in &folders {
            let slot = app.ui.choosing[0].listing.clone().unwrap();
            let started = web_time::Instant::now();
            while slot.lock().unwrap().is_none() {
                assert!(started.elapsed().as_secs() < 60, "the listing didn't land");
                std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the listing runs on its own thread
            }
            let mark = app.session.notice_mark();
            show(&mut app, &ctx);
            assert!(said(&app, mark, folder), "{:?}", app.session.notices_since(mark));
        }

        app.reads_off_frame = true;
        app.run("ui.askLayers", json!({"on": false})).unwrap();
        app.run("project.open", json!({"path": good})).unwrap();
        ask_twice(&mut app);
        let mark = app.session.notice_mark();
        let started = web_time::Instant::now();
        while crate::readjob::land(&mut app) {
            assert!(started.elapsed().as_secs() < 60, "the reads didn't land");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the reads run on their own threads
        }
        for folder in &folders {
            assert!(said(&app, mark, folder), "{:?}", app.session.notices_since(mark));
        }
        assert_eq!(app.session.packages_folder_for(&path), app.session.packages_folder());
    }

    /// While the save prompt asks about replacing the project, nothing is added to it: neither for a
    /// folder answered then, nor for a listing that lands then (#5086).
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn nothing_is_added_while_the_save_prompt_asks() {
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Chile.ppkx").display().to_string();
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        app.services.path_picker = true;
        app.services.open_async = Some(Box::new(move |purpose| log.lock().unwrap().push(purpose.to_string())));
        app.run("ui.askPackagesFolder", json!({"on": true})).unwrap();
        app.run("layer.template", json!({"template": "points", "name": "Unsaved"})).unwrap();

        app.run("ui.addFile", json!({"path": &path})).unwrap();
        app.run_by_user("project.new", Value::Null).unwrap();
        assert!(crate::saveprompt::waiting(&app), "asks about the unsaved layer");
        let purpose = asked.lock().unwrap().last().cloned().unwrap();
        let mark = app.session.notice_mark();
        assert!(app.answer_path_then(&purpose, &[dir.path().join("chosen")]));
        assert!(app.ui.choosing.is_empty());
        let said = app.session.notices_since(mark);
        assert!(said.iter().any(|n| n.text.contains("answered about the unsaved changes")), "{said:?}");

        app.ui.choosing.push(listed(app.session.opened, "places.geojson", Err("unreadable".into())));
        show(&mut app, &egui::Context::default());
        assert_eq!(app.ui.choosing.len(), 1, "held until the prompt is answered");
    }

    /// Choose Layers already on screen adds nothing while the save prompt asks, and stays (#5086).
    #[test]
    fn choose_layers_add_is_refused_while_the_save_prompt_asks() {
        let mut app = RustGisApp::new(Session::new(Project::default()));
        app.run("layer.template", json!({"template": "points", "name": "Unsaved"})).unwrap();
        app.run_by_user("project.new", Value::Null).unwrap();
        assert!(crate::saveprompt::waiting(&app), "asks about the unsaved layer");
        let mut chooser = listed(app.session.opened, "places.gpkg", Ok(Value::Null));
        chooser.listing = None;
        chooser.layers = vec![("roads".to_string(), true), ("rivers".to_string(), true)];
        app.ui.choosing.push(chooser);
        let enter =
            egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let mark = app.session.notice_mark();
        let ctx = egui::Context::default();
        let input = egui::RawInput { events: vec![enter], ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| show(&mut app, ui.ctx()));
        output.textures_delta.clear();
        let said = app.session.notices_since(mark);
        assert_eq!(app.ui.choosing.len(), 1, "{said:?}");
        assert!(said.iter().any(|n| n.text.contains("answered about the unsaved changes")), "{said:?}");
    }

    /// A picked folder whose name didn't come through as text isn't unpacked into: that would be
    /// another folder than the one chosen (#5086).
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn a_folder_whose_name_is_not_text_is_refused() {
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Chile.ppkx").display().to_string();
        let mut app = RustGisApp::new(Session::new(Project::default()));
        app.run("ui.askPackagesFolder", json!({"on": true})).unwrap();
        let lossy = dir.path().join("caf\u{FFFD}").display().to_string();
        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(lossy));
        let mark = app.session.notice_mark();
        app.run("ui.addFile", json!({"path": &path})).unwrap();
        assert!(app.ui.choosing.is_empty());
        let said = app.session.notices_since(mark);
        assert!(said.iter().any(|n| n.text.contains("isn't readable as text")), "{said:?}");
    }

    #[test]
    fn files_that_list_their_layers() {
        if cfg!(target_arch = "wasm32") {
            return;
        }
        // ArcGIS packages too, in any case (#4159).
        for p in [
            "/data/roads.gdb",
            "/data/roads.gdb/",
            "/data/roads.gdb/a00000009.gdbtable",
            "x.gpkg",
            "x.duckdb",
            "x.ppkx",
            "X.MPKX",
            "x.lpkx",
            "x.mpk",
            "x.lpk",
            "x.parquet",
            "x.GeoParquet",
        ] {
            assert!(lists_layers(p), "{p}");
        }
        for p in
            ["ppkx", "x.geojson", "x.kml", "x.zip", "x.dxf", "x.xlsx", "x.tif", "x.csv", "x.fgb", "x.las", "x.laz", "x.shp", "x.ppkx.zip"]
        {
            assert!(!lists_layers(p), "{p}");
        }
        assert!(is_package("C:/data/Chile.PPKX") && !is_package("Chile.ppkx.zip") && !is_package("ppkx"));
        // An Arc/Info grid folder named like a package goes straight to Add Data, not the package chooser (#4633).
        let grid_dir = std::env::temp_dir().join(format!("rustgis-LayerChooser-aig-{}", std::process::id())).join("Rain.LPK");
        let _ = std::fs::remove_dir_all(grid_dir.parent().unwrap());
        std::fs::create_dir_all(&grid_dir).unwrap();
        std::fs::write(grid_dir.join("hdr.adf"), b"GRID1.2").unwrap();
        let grid_path = grid_dir.display().to_string();
        assert!(!is_package(&grid_path), "grid folder named .lpk must not be treated as a package");
        assert!(!lists_layers(&grid_path), "grid folder named .lpk must not open the layer chooser");
        let _ = std::fs::remove_dir_all(grid_dir.parent().unwrap());
    }

    /// Two or more ticked go in one request (one Undo step), with the answers; one ticked by its
    /// name (#4652, #5089).
    #[test]
    fn ticked_layers_are_one_request() {
        let ticked = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let two = ticked(&["p30/a.geojson", "p30/b.geojson"]);
        assert_eq!(request("C:/data/Chile.ppkx", &two, None, "", &[]), json!({"path": "C:/data/Chile.ppkx", "layers": two}));
        // The answers go with it.
        assert_eq!(
            request("Chile.gpkg", &two, Some(true), "cp1252", &ticked(&["names"])),
            json!({"path": "Chile.gpkg", "layers": two, "stream": true, "encoding": "cp1252", "columns": ["names"]})
        );
        // One ticked is added by its name, as a layer of a package is exempt from the sizing of all of it.
        let one = ticked(&["p30/a.geojson"]);
        assert_eq!(request("Chile.ppkx", &one, None, "", &[]), json!({"path": "Chile.ppkx", "layer": "p30/a.geojson"}));
        assert_eq!(request("Chile.ppkx", &[], None, "", &[]), json!({"path": "Chile.ppkx"}));
        for path in ["two.gpkg", "two.gdb", "two.duckdb", "two.tab", "two.parquet"] {
            assert_eq!(request(path, &two, None, "", &[]), json!({"path": path, "layers": two}));
        }
    }

    /// Every file the picker lists the layers of takes them in one request.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn every_file_the_picker_lists_takes_its_layers_together() {
        use rustgis_engine::cmd::layer_picks::takes_layers;
        for path in [
            "x.gdb",
            "x.GDB/",
            "x.gdb/a00000009.gdbtable",
            "x.gpkg",
            "x.GPKG",
            "x.parquet",
            "x.geoparquet",
            "x.duckdb",
            "x.tab",
            "x.dwg",
            "x.gmt",
            "x.osm",
        ] {
            assert!(lists_layers(path) && takes_layers(path), "{path}");
        }
        for path in ["x.ppkx", "x.geojson", "x.kml", "x.zip", "x.tif", "x.fgb", "x.shp", "x.mbtiles", "x.pmtiles"] {
            assert!(!takes_layers(path), "{path}");
        }
    }
}
