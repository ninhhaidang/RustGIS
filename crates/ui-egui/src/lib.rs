//! L6: the RustGIS desktop front end, built around a ribbon (Home, Data, Style, Labeling, Edit,
//! Analyze, View, Publish), the Layers and Browser panes, a Tools pane, the map view, the
//! attribute table and the status bar.
//!
//! The UI is thin: it reads [`Session`] state and runs commands by id ([`RustGisApp::run`]).
//! UI-only commands (`ui.*`: panes, dialogs, theme) are handled here.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[macro_use]
pub mod i18n;
#[cfg(not(target_arch = "wasm32"))]
mod agentthreads;
mod analysispane;
mod approvalcard;
mod arcgisui;
pub mod assistant;
#[cfg(not(target_arch = "wasm32"))]
mod assistantkeys;
pub mod assistantmentions;
mod assistantpane;
mod assistantpictures;
#[cfg(not(target_arch = "wasm32"))]
mod assistantstart;
mod autosave;
mod backstage;
mod bookmarkpane;
mod calcread;
mod catalogsui;
mod chrome;
mod comets;
mod completion;
mod conflictsui;
mod connectiontree;
mod connectionui;
#[cfg(not(target_arch = "wasm32"))]
mod connectui;
mod coordreadout;
mod copernicusui;
mod crsexplorer;
mod crspicker;
mod cswui;
mod cubeland;
mod cubesui;
mod detach;
mod diagnosticlog;
mod dialogs;
#[cfg(not(target_arch = "wasm32"))]
mod diskwatch;
mod docpanes;
mod earthaccessui;
mod editpanes;
mod embeddingsui;
#[cfg(not(target_arch = "wasm32"))]
mod exportjob;
mod exprcomplete;
mod extensionsui;
mod failureui;
mod fieldlists;
mod fieldmenu;
mod fieldvalues;
#[cfg(not(target_arch = "wasm32"))]
mod filedialog;
mod fill_editor;
#[cfg(not(target_arch = "wasm32"))]
mod fontloading;
mod geocodeui;
#[cfg(not(target_arch = "wasm32"))]
mod geolensui;
mod geolibreui;
mod geometrycalc;
mod georefcrs;
mod georefmarks;
mod georefscan;
mod globe_drape;
mod graphicformat;
mod holdwatch;
pub mod icons;
mod inuse;
mod keymap;
mod labelfonts;
mod labelpane;
mod labelweights;
mod layerchooser;
mod layerprops;
mod layoutview;
#[cfg(not(target_arch = "wasm32"))]
mod localagents;
mod mapgpu;
mod mapmenu;
mod mapview;
mod markerimages;
mod markerpick;
pub use markerpick::{MarkerImage, marker_file_too_large};
/// The check that every control and line of text on a surface can be reached, for this crate's
/// tests and, through the `testing` feature, the phone's.
#[cfg(all(any(test, feature = "testing"), target_os = "linux"))]
pub mod layout_reach;
mod matchcount;
mod measure_units;
mod modeldesigner;
mod navui;
mod nldiui;
mod opendataui;
mod panes;
mod plugindialog;
mod pluginpanel;
mod pluginstart;
mod pluginsui;
mod points;
mod pointscaleui;
mod popupmedia;
mod portalsui;
mod problemreport;
mod publicationwizard;
mod readbudgetui;
mod scalelistui;
#[cfg(not(target_arch = "wasm32"))]
pub use readbudgetui::read_budget_save_pending;
#[cfg(not(target_arch = "wasm32"))]
mod readjob;
#[cfg(any(target_arch = "wasm32", test))]
mod surfaceui;
#[cfg(not(target_arch = "wasm32"))]
mod syncmark;

/// How a command asked for ended ([`readjob::run_then`] on the desktop; the browser runs it where
/// it's asked): what it answered when it ran, or why it never ran (cancelled, or left), which is
/// said already.
pub enum Landed {
    Ran(Result<Value, String>),
    NotRun(String),
}
mod annotation;
mod annotation_classes;
mod boxedit;
mod circleedit;
mod infocharts;
mod panewindow;
#[cfg(not(target_arch = "wasm32"))]
mod relayshot;
#[cfg(not(target_arch = "wasm32"))]
mod reloaddata;
mod repairsource;
mod reportpane;
mod ribbon;
mod s3ui;
mod saveprompt;
mod scriptcollapse;
mod scriptcolor;
mod scriptcomplete;
mod scriptfind;
mod scriptwindow;
pub use scriptfind::FindChords;
mod searchbox;
mod serviceui;
mod sessionlog;
mod shapeconvert;
mod shortcutfile;
mod shortcutui;
mod showme;
mod sourcespane;
mod spectralui;
mod splitwindow;
mod sqlbox;
mod sqlpane;
#[cfg(not(target_arch = "wasm32"))]
mod stacformula;
mod stacui;
mod table;
mod textform;
pub mod theme;
mod threadsui;
mod tileformat;
mod tilelayer;
mod tilelegend;
mod tilt_drape;
#[cfg(not(target_arch = "wasm32"))]
mod tilt_place;
mod tilt_settle;
mod timebar;
mod uicmds;
mod update;
mod vertexedit;
mod webdataui;
mod widgets;
mod workspacepanes;
mod worldviewui;
mod zarrui;

use std::sync::Arc;

use rustgis_engine::cmd::service_added::Removal;
use rustgis_engine::render::rustgis_tiles::failure::Failure;
use rustgis_engine::render::rustgis_tiles::{address::Reach, cache};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
pub use autosave::FolderStore;
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub use autosave::ReplaySource;
pub use autosave::{Recovery, RecoveryStore};
pub use chrome::{DoubleClick, TitlebarMetrics};
pub use coordreadout::{CoordReadout, MapSystem};
pub use rustgis_assistant;
pub use rustgis_engine;
pub use uicmds::ui_command_ids;
pub use vertexedit::unplaced_feature_notice;
pub use widgets::big_split_menu;

/// Takes the Enter that sends a chat message out of the frame's input, before the box sees it.
/// Only Enter on its own: Shift+Enter stays for the box to start a new line with, which
/// [`egui::InputState::consume_key`] would take too, as it overlooks an extra Shift.
pub fn take_send_key(input: &mut egui::InputState) -> bool {
    let mut send = false;
    input.events.retain(|e| {
        let enter = matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
            if modifiers.matches_exact(egui::Modifiers::NONE));
        send |= enter;
        !enter
    });
    send
}

/// Reconciles only command-result wrappers, not parameters or other arbitrary JSON.
/// Script and model results retain their structure while file results become completed.
fn complete_gp_file(result: Result<Value, String>, id: u64, completed: &Result<Value, String>) -> Result<Value, String> {
    fn visit(result: &mut Value, id: u64, completed: &Result<Value, String>) -> Result<(), String> {
        if result.get("download").and_then(Value::as_u64) == Some(id) {
            *result = completed.as_ref().map_err(Clone::clone)?.clone();
            return Ok(());
        }
        if let Some(ran) = result.get_mut("ran").and_then(Value::as_array_mut) {
            for step in ran {
                visit(step, id, completed)?;
            }
        }
        if let Some(result) = result.get_mut("result") {
            visit(result, id, completed)?;
        }
        Ok(())
    }
    let mut result = result?;
    visit(&mut result, id, completed)?;
    Ok(result)
}

/// Another shell's interface around the map ([`RustGisApp::chrome`]): it lays out its own panels
/// in the window's `Ui` and draws the map with [`RustGisApp::map_view`] in what is left.
pub type Chrome = fn(&mut RustGisApp, &mut egui::Ui);

/// Whether running `spec` changes the open project in place: an edit, Undo or Redo. A command that
/// replaces the project is not one.
fn changes_project(spec: &rustgis_engine::CommandSpec) -> bool {
    use rustgis_engine::policy::Effect;
    !spec.effects.contains(Effect::Replaces)
        && (spec.mutates || spec.effects.contains(Effect::Edits) || spec.effects.contains(Effect::History))
}

/// Whether a project is being read to open on its own thread (the desktop's read queue).
fn reading_a_project(app: &RustGisApp) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        readjob::opening(app)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = app;
        false
    }
}

/// Whether opening file `name` replaces the open project (a project, a package or a template),
/// so a batch opens it before the data that came with it.
fn replaces_project(name: &str) -> bool {
    rustgis_engine::project::open_command(name) == "project.open" || name.to_ascii_lowercase().ends_with(".rgistemplate")
}

/// Takes out of `arrived` each QGIS style (`.qml`) picked or dropped together with a file of its
/// base name (`roads.qml` with `roads.shp`, which arrives as `roads.zip`, or `roads.geojson`), as
/// QGIS applies a style beside a file when it opens it (#882 piece 15): a picked file has no
/// folder to look in, so picking both together is how the browser does it. Gives each such file's
/// base name (lower case) with the style's file name and text. A style with no such file, or one
/// that isn't text, stays to be opened as it is (and says how a style is applied); so do files a
/// picker marked for something else. A data file's companions (`.prj`, `.shx` and the like) take
/// none.
fn pair_picked_styles(arrived: &mut Vec<(String, Vec<u8>)>) -> std::collections::HashMap<String, (String, String)> {
    let stem = |name: &str| std::path::Path::new(name).file_stem().map(|s| s.to_string_lossy().to_lowercase());
    let is_style = |name: &str| !name.starts_with('\u{1}') && name.to_ascii_lowercase().ends_with(".qml");
    let data: std::collections::HashSet<String> = arrived
        .iter()
        .filter(|(name, _)| !name.starts_with('\u{1}') && !is_style(name) && adds_layers(name))
        .filter_map(|(name, _)| stem(name))
        .collect();
    let mut styles = std::collections::HashMap::new();
    arrived.retain(|(name, bytes)| {
        let paired = is_style(name).then(|| stem(name)).flatten().filter(|base| data.contains(base) && !styles.contains_key(base));
        match (paired, std::str::from_utf8(bytes)) {
            (Some(base), Ok(text)) => {
                styles.insert(base, (name.clone(), text.to_string()));
                false
            }
            _ => true,
        }
    });
    styles
}

/// Whether `name` is a data file's companion (`.prj`, `.shx` and the like), which adds no layer of
/// its own and so takes no QGIS style picked with it ([`pair_picked_styles`]).
fn is_sidecar(name: &str) -> bool {
    let ext = std::path::Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    ["prj", "cpg", "cst", "shx", "sbn", "sbx", "qmd"].contains(&ext.as_str())
}

/// Whether a picked or dropped file is opened by Add Data. These files can take a QGIS style
/// picked with them and are subject to the browser's data upload limit.
#[doc(hidden)]
pub fn adds_layers(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    rustgis_engine::project::open_command(name) == "layer.addData"
        && !replaces_project(name)
        && !is_qgis_project_file(&lower)
        // RustGIS's own items, notebooks, models and colour ramps, which open as they are (a plain
        // `.json` is GeoJSON, so it does take one).
        && !lower.rsplit_once('.').is_some_and(|(_, ext)| ext.starts_with("rgis") || ["ipynb", "cpt", "rgplugin"].contains(&ext))
        && !lower.ends_with(".model.json")
        && !is_sidecar(name)
}

/// Files read asynchronously (browser uploads, drops) waiting to be opened: (file name, bytes).
pub type Inbox = std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<u8>)>>>;

/// The pending state one desktop picker request owns, restored before its answer is handled so
/// two pickers open at once can't run each other's command.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
pub(crate) struct PickKept {
    open: Option<&'static str>,
    csv: Option<Value>,
    shapefile: Option<Value>,
    marker: Option<MarkerImage>,
    layout_picture: bool,
    layout_picture_for: Option<(u64, u64)>,
    picture: Option<Vec<rustgis_engine::geom::Coord>>,
    tool_file: Option<(&'static str, &'static str)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PickKept {
    /// The pending state `ui` holds now. Only the desktop's picker (and the tests) snapshot it:
    /// Android and iOS have no `rfd` picker, so there it would be dead code.
    #[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
    pub(crate) fn of(ui: &UiState) -> Self {
        Self {
            open: ui.pending_open,
            csv: ui.pending_csv.clone(),
            shapefile: ui.pending_shapefile.clone(),
            marker: ui.pending_marker_image.clone(),
            layout_picture: ui.pending_layout_picture,
            layout_picture_for: ui.pending_layout_picture_for,
            picture: ui.pending_picture.clone(),
            tool_file: ui.pending_tool_file,
        }
    }

    /// Puts back only what `purpose`'s request set: another picker's pending state (an item
    /// opened while this one was up, say) stays its own.
    fn restore_for(self, purpose: &str, ui: &mut UiState) {
        match purpose {
            "text" => ui.pending_csv = self.csv,
            "shapefile" => ui.pending_shapefile = self.shapefile,
            "item" | "geolibre" | "qgisProject" | "ramp" | "video" => ui.pending_open = self.open,
            "picture" => {
                ui.pending_layout_picture = self.layout_picture;
                ui.pending_layout_picture_for = self.layout_picture_for;
                ui.pending_picture = self.picture;
                ui.pending_open = self.open;
            }
            p if p.starts_with("marker:") => ui.pending_marker_image = self.marker,
            p if p.starts_with(TOOL_FILE_PURPOSE) => ui.pending_tool_file = self.tool_file,
            _ => {}
        }
    }
}

/// Paths chosen by the desktop's asynchronous open picker, with the pending state its request
/// owned. An empty path list is a cancelled picker.
#[cfg(not(target_arch = "wasm32"))]
pub struct PickedPaths {
    pub(crate) purpose: String,
    pub(crate) paths: Vec<std::path::PathBuf>,
    pub(crate) kept: PickKept,
}

#[cfg(not(target_arch = "wasm32"))]
impl PickedPaths {
    #[cfg(test)]
    pub(crate) fn new(purpose: impl Into<String>, paths: Vec<std::path::PathBuf>) -> Self {
        Self { purpose: purpose.into(), paths, kept: PickKept::default() }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub type PathInbox = std::sync::Arc<std::sync::Mutex<Vec<PickedPaths>>>;

/// Starts the name of a delimited-text picker answer from a shell that snapshots the options
/// with the request, as the phone shell does.
pub const DELIMITED_PICK: &str = "\u{1}delimited:";

/// A browser delimited-text answer followed by its request ID, a colon, and the file name.
pub const DELIMITED_REQUEST_PICK: &str = "\u{1}delimited-request:";

fn delimited_request(name: &str) -> Option<(u64, &str)> {
    let (id, name) = name.strip_prefix(DELIMITED_REQUEST_PICK)?.split_once(':')?;
    Some((id.parse().ok()?, name))
}

/// Marks files returned by the source-CRS picker, so its override never applies to a drop or
/// another picker. Several selected Shapefiles share the same import options.
pub const SHAPEFILE_PICK: &str = "\u{1}shapefile:";

/// Starts the name of a drawing the web shell's `"dxf"` picker put in the inbox, so Import DXF
/// opens for it and no other dropped file.
pub const DXF_PICK: &str = "\u{1}dxf:";

/// The `open_async` purpose for a tool's file parameter, followed by the extensions it offers
/// (`toolfile:nc,nc4`; none for any file).
pub const TOOL_FILE_PURPOSE: &str = "toolfile:";

/// Marks a returned shortcut picker file; cancellation leaves no pending routing state.
pub const SHORTCUT_PICK: &str = "\u{1}shortcuts:";

/// Starts the name of a script file the shell's `"script"` picker put in the inbox, for the
/// Script pane's Load….
pub const SCRIPT_PICK: &str = "\u{1}script:";

/// Starts the name of a control point file the shell's `"georefPoints:<id>"` picker put in the inbox, for the
/// Georeference section's Load Points…, followed by the request's id and `:` (the table it was for is kept by it).
pub const GCP_PICK: &str = "\u{1}gcppoints:";

/// The extensions of a control point file, for the pickers of the desktop, the browser and the phone.
pub const GCP_FILE_EXTENSIONS: &[&str] = &["points", "json", "jsonld", "csv", "txt"];

/// Starts the name of an image the shell's `"marker:<id>"` picker put in the inbox, followed by
/// `<id>:`: it goes to the marker whose «Image…» asked for it, and only a file so marked, for the
/// request still waiting, does.
pub const MARKER_PICK: &str = "\u{1}marker:";

/// Starts the name of a picture the shell's `"assistantPicture"` picker put in the inbox: it is
/// attached to the AI Assistant's next message, not opened on the map.
pub const ASSISTANT_PICK: &str = "\u{1}assistantPicture:";

/// The largest picture file the AI Assistant takes; the browser's and the phone's shells refuse a
/// larger one before reading it.
pub const ASSISTANT_FILE_MAX_BYTES: usize = rustgis_assistant::attach::MAX_FILE_BYTES;

/// The largest image file a marker takes: one whose base64 fits the engine's limit
/// ([`rustgis_engine::map::symbology::MAX_PICTURE_BYTES`]). The browser's and the phone's shells
/// refuse a larger one before reading it.
pub const MARKER_FILE_MAX_BYTES: usize = rustgis_engine::map::symbology::MAX_PICTURE_BYTES / 4 * 3;

/// The files «Image…» lists for a marker, on the computer and in the browser (the phone's picker
/// lists every file).
pub const MARKER_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "svg"];

/// Extensions offered when opening a project, shared between desktop (`ui.open`) and browser
/// (`purpose == "project"`).
pub const PROJECT_EXTS: &[&str] = &["rgis", "rgisx", "rgispkg", "rgisfield", "qgs", "qgz", "geolibre", "json"];

/// ArcGIS packages, which the desktop's Add Data and Open Project unpack and add the data of
/// (#4159); the browser has no folder to unpack them to.
pub const ESRI_PACKAGE_EXTS: [&str; 5] = ["ppkx", "mpkx", "lpkx", "mpk", "lpk"];

/// Extensions Add Data offers on the desktop and in the async picker, in one place so the two
/// dialogs can't differ.
pub(crate) fn add_data_extensions() -> Vec<&'static str> {
    let mut exts = Vec::new();
    exts.extend_from_slice(rustgis_engine::data::io::READ_EXTENSIONS);
    exts.extend([
        "jpg", "jpeg", "duckdb", "ddb", "pmtiles", "mbtiles", "dwg", "gdbtable", "tab", "osm", "tif", "tiff", "asc", "grb", "grib", "grb2",
        "grib2",
    ]);
    exts.extend_from_slice(&rustgis_engine::data::raster::ELEVATION_EXTENSIONS);
    // GrADS descriptors, read by path with the data file they name (#3888).
    #[cfg(not(target_arch = "wasm32"))]
    exts.extend(["ctl"]);
    // Rasters GDAL reads (every one it is asked to read).
    #[cfg(not(target_arch = "wasm32"))]
    exts.extend_from_slice(rustgis_engine::data::raster::gdal::EXTENSIONS);
    // PDF pages, GeoPDFs placed by their coordinates, where this build reads them (#2336).
    if rustgis_engine::data::raster::PDF_PAGES {
        exts.extend(["pdf"]);
    }
    // ArcGIS packages, unpacked and their data added (#4159).
    #[cfg(not(target_arch = "wasm32"))]
    exts.extend_from_slice(&ESRI_PACKAGE_EXTS);
    exts
}

/// What Open's file filter is called, in the interface's language.
pub(crate) fn open_filter() -> String {
    if cfg!(target_arch = "wasm32") {
        tl!("Projects and JSON data (RustGIS, QGIS, GeoLibre)").to_string()
    } else {
        tl!("Projects, ArcGIS packages and JSON data (RustGIS, QGIS, ArcGIS, GeoLibre)").to_string()
    }
}

/// Extensions Open offers: projects, and on the desktop ArcGIS packages, whose data is added as
/// Add Data adds it (#4159).
pub(crate) fn open_extensions() -> Vec<&'static str> {
    #[cfg(not(target_arch = "wasm32"))]
    return [PROJECT_EXTS, &ESRI_PACKAGE_EXTS[..]].concat();
    #[cfg(target_arch = "wasm32")]
    PROJECT_EXTS.to_vec()
}

/// Extensions offered by the GeoLibre project import, on the desktop (`ui.openItem`) and in the
/// browser (`purpose == "geolibre"`).
pub const GEOLIBRE_EXTS: &[&str] = &["geolibre", "json"];

/// Extensions offered when opening a project item in the browser (`purpose == "item"`), kept in
/// sync with [`OPEN_ITEMS`], `ui.reportLayoutFile`, and Model Designer's import picker.
pub const ITEM_EXTS: &[&str] = &[
    "rgismap",
    "rgismpk",
    "rgispkg",
    "rgislyr",
    "rgisstyle",
    "rgisramp",
    "rgistemplate",
    "rgistask",
    "rgisbookmarks",
    "rgis",
    "rgisx",
    "qml",
    "rgisreport",
    "rgisrpttemplate",
    "rgispres",
    "rgisnb",
    "ipynb",
    "rgisdlpk",
    "rgisfield",
    "json",
    "rgistool",
    "rgislayout",
    "acv",
];

/// Whether lower-cased file name `lower` names a QGIS project (`.qgs` or `.qgz`), which an
/// embedded session refuses as it does every project that isn't peer project JSON.
fn is_qgis_project_file(lower: &str) -> bool {
    lower.ends_with(".qgs") || lower.ends_with(".qgz")
}

/// Every `ui.openItem` kind: `(kind, command, desktop extensions, filter label, web picker purpose)`.
const OPEN_ITEMS: &[(&str, &str, &[&str], &str, &str)] = &[
    ("map", "map.import", &["rgismap", "rgismpk", "rgis", "rgisx", "rgispkg"], "RustGIS maps and projects", "item"),
    ("layer", "layer.addLayerFile", &["rgislyr"], "RustGIS layer file", "item"),
    ("styles", "style.add", &["rgisstyle"], "RustGIS styles", "item"),
    ("ramps", "ramp.add", &["rgisramp", "xml", "qml", "txt", "clr", "cpt"], "Colour ramps (RustGIS, QGIS, GDAL, GMT)", "ramp"),
    ("importStyles", "style.import", &["rgislyr", "rgismap", "rgis", "rgisx"], "RustGIS layers, maps and projects", "item"),
    ("geolibreProject", "project.importGeolibre", GEOLIBRE_EXTS, "GeoLibre project", "geolibre"),
    ("qgisProject", "project.importQgis", &["qgs", "qgz"], "QGIS project", "qgisProject"),
    ("qgisStyle", "style.importQgis", &["qml"], "QGIS layer style", "item"),
    ("template", "project.fromTemplate", &["rgistemplate"], "RustGIS project template", "item"),
    ("task", "task.import", &["rgistask"], "RustGIS task", "item"),
    ("bookmarks", "bookmark.import", &["rgisbookmarks"], "RustGIS bookmarks", "item"),
    ("report", "report.open", &["rgisreport", "rgisrpttemplate"], "RustGIS report or report template", "item"),
    ("presentation", "presentation.import", &["rgispres"], "RustGIS presentation", "item"),
    ("notebook", "notebook.open", &["rgisnb", "ipynb"], "RustGIS or Jupyter notebook", "item"),
    ("dlPackage", "dl.import", &["rgisdlpk"], "RustGIS deep learning package", "item"),
    // A field package sent back from a phone: its edits, to the area it came from.
    ("fieldPackage", "offline.bringBack", &["rgisfield"], "RustGIS field package", "item"),
    // A tone curve (#3148), into the active raster layer.
    ("toneCurve", "raster.curve", &["acv"], "Photoshop curves", "item"),
];

/// The largest script file the Script pane's Load… reads, as the assistant's command file; the
/// browser's shell refuses a larger one before reading it.
pub const SCRIPT_FILE_MAX_BYTES: usize = 1024 * 1024;

/// The largest control point file Load Points… reads: what the engine takes, so a shell refuses a larger one before it reads it.
pub const GCP_FILE_MAX_BYTES: usize = rustgis_engine::data::gcp_file::MAX_BYTES;

/// The notice for a control point file over [`GCP_FILE_MAX_BYTES`], as every shell says it.
pub fn gcp_file_too_large(file: &str) -> String {
    let mb = (GCP_FILE_MAX_BYTES >> 20).to_string();
    i18n::fmt("{file} is larger than {mb} MB", &[("file", file), ("mb", &mb)])
}

/// Maximum portable shortcut document size: saved overrides plus room for version metadata.
pub const SHORTCUT_FILE_MAX_BYTES: usize = keymap::MAX_PREF_BYTES + keymap::MAX_PREF_ENVELOPE_BYTES + 100;

/// Starts the name of a file the web shell's tool file picker put in the inbox: it goes to the
/// Tools pane's file parameter, not onto the map.
pub const TOOL_FILE_PICK: &str = "\u{1}toolfile:";
/// A browser file handle, scoped to one form parameter.
#[cfg(target_arch = "wasm32")]
pub const WORKER_PICK: &str = "\u{1}workerfile:";

// The options of a GeoParquet export (`share.exportLayer`) that Export Features passes on.
use rustgis_engine::cmd::share::PARQUET_KEYS;

/// The preference the default raster style (`raster.setDefaultStyle`) is kept under.
const RASTER_DEFAULTS_PREF: &str = "raster_default_style";
/// The preference holding the favourite arrangement of publication layouts (`layout.arrangement`).
const LAYOUT_FAVOURITE_PREF: &str = "layout_favourite_arrangement";
/// The preference holding the arrangements of publication layouts saved by name.
const LAYOUT_ARRANGEMENTS_PREF: &str = "layout_saved_arrangements";
/// The Shaded Relief presets saved by name (`raster.saveReliefPreset`, #3150).
const RELIEF_PRESETS_PREF: &str = "relief_saved_presets";

/// A result an asynchronous service fills in when it's done (the app polls it each frame).
pub type Slot<T> = std::sync::Arc<std::sync::Mutex<Option<T>>>;

/// A link's files are known by download id, or by probe slot until a download starts.
/// Neither the URL (which may repeat) nor a command parameter identifies a link.
#[derive(Default)]
struct DataLink {
    downloads: Vec<u64>,
    probes: Vec<std::sync::Weak<std::sync::Mutex<Option<Result<bool, String>>>>>,
    zoomed: bool,
}

/// What a bug RustGIS caught while doing `what` says, in the interface's language, with its
/// incident's reference: the session finds the incident by it and keeps its details in Messages
/// once the text is said ([`rustgis_engine::data::incident`]).
pub(crate) fn bug(what: &str, payload: &(dyn std::any::Any + Send)) -> String {
    let incident = rustgis_engine::data::incident::caught(payload);
    crate::i18n::fmt(
        "{what} failed unexpectedly, a bug in RustGIS (incident {id}). The details are in Messages; please include them in a bug report",
        &[("what", what), ("id", &incident.id)],
    )
}

/// [`bug`] in logical order, for a message that goes into another as one of its values
/// ([`i18n::fmt`] puts the whole into display form once).
pub(crate) fn bug_raw(what: &str, payload: &(dyn std::any::Any + Send)) -> String {
    let incident = rustgis_engine::data::incident::caught(payload);
    crate::i18n::fmt_raw(
        "{what} failed unexpectedly, a bug in RustGIS (incident {id}). The details are in Messages; please include them in a bug report",
        &[("what", what), ("id", &incident.id)],
    )
}

/// Runs `work` on a thread of its own named `name`, off the frame. When the system refuses one,
/// `slot` gets the refusal as its error instead and `work` is dropped unrun, so the job ends with
/// an error rather than the app (AGENTS.md › Use the threads). In the browser, which has no
/// threads, that is every time.
pub(crate) fn work_off_frame<T, E: From<String>>(name: &str, slot: &Slot<Result<T, E>>, work: impl FnOnce() + Send + 'static) {
    work_off_frame_with(|work| std::thread::Builder::new().name(name.into()).spawn(work).map(drop), slot, work);
}

/// [`work_off_frame`] keeping the thread-refusal error in logical order for callers that
/// interpolate it into another `i18n::fmt` message.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn work_off_frame_raw<T, E: From<String>>(name: &str, slot: &Slot<Result<T, E>>, work: impl FnOnce() + Send + 'static) {
    work_off_frame_raw_with(|work| std::thread::Builder::new().name(name.into()).spawn(work).map(drop), slot, work);
}

/// [`work_off_frame`], its thread started by `spawn`, which a test can make refuse.
fn work_off_frame_with<T, E: From<String>>(
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    slot: &Slot<Result<T, E>>,
    work: impl FnOnce() + Send + 'static,
) {
    if let Err(e) = spawn(Box::new(work)) {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(E::from(thread_refused(&e))));
    }
}

/// [`work_off_frame_raw`], its thread started by `spawn`, which a test can make refuse.
#[cfg(not(target_arch = "wasm32"))]
fn work_off_frame_raw_with<T, E: From<String>>(
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    slot: &Slot<Result<T, E>>,
    work: impl FnOnce() + Send + 'static,
) {
    if let Err(e) = spawn(Box::new(work)) {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(E::from(thread_refused_raw(&e))));
    }
}

/// What a job the system refused a thread for says, in logical order so `i18n::fmt` shapes it once.
pub(crate) fn thread_refused_raw(e: &std::io::Error) -> String {
    i18n::fmt_raw("The system refused a thread to do this on ({error}); try again", &[("error", &e.to_string())])
}

/// What a job the system refused a thread for says, in the interface's language.
pub(crate) fn thread_refused(e: &std::io::Error) -> String {
    i18n::display(&thread_refused_raw(e))
}

#[cfg(test)]
mod work_off_frame_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A thread the system refuses ends the job with the refusal in its slot, its work unrun.
    #[test]
    fn a_refused_thread_ends_the_job_with_an_error() {
        let slot: super::Slot<Result<(), String>> = super::Slot::default();
        let ran = Arc::new(AtomicBool::new(false));
        let r = ran.clone();
        super::work_off_frame_with(|_| Err(std::io::Error::other("no threads left")), &slot, move || r.store(true, Ordering::Relaxed));
        let landed = slot.lock().unwrap().take();
        assert!(landed.is_some_and(|r| r.is_err_and(|e| e.contains("no threads left"))));
        assert!(!ran.load(Ordering::Relaxed));
    }

    /// `work_off_frame_raw_with` records the refusal in logical order without running the closure.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_raw_thread_ends_the_job_in_logical_order() {
        struct ResetLang(crate::i18n::Lang);
        impl Drop for ResetLang {
            fn drop(&mut self) {
                crate::i18n::set_current(self.0);
            }
        }
        let _reset = ResetLang(crate::i18n::current());
        crate::i18n::set_current(crate::i18n::Lang::from_code("fa").expect("Persian catalog"));
        let slot: super::Slot<Result<(), String>> = super::Slot::default();
        let ran = Arc::new(AtomicBool::new(false));
        let r = ran.clone();
        super::work_off_frame_raw_with(
            |_| Err(std::io::Error::other("no threads left")),
            &slot,
            move || {
                r.store(true, Ordering::Relaxed);
            },
        );
        let err = slot.lock().unwrap().take().unwrap().unwrap_err();
        assert_eq!(err, "سیستم از دادن یک رشته پردازشی برای انجام این کار خودداری کرد (no threads left)؛ دوباره تلاش کنید");
        assert!(!ran.load(Ordering::Relaxed));
    }
}

/// One window is read off the frame at a time, however many have started: each may hold 256 MB
/// and more. A read keeps its turn until the frame has taken what it read, so a frame that stalls
/// holds one window, not all of them. Those that wait for their command on the frame don't wait
/// for this.
#[cfg(not(target_arch = "wasm32"))]
static WINDOW_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How a window waiting for its turn in the browser starts ([`WindowTurns`]): with the token it
/// holds while it reads, or none when it was cancelled (or its project closed) while it waited.
#[cfg(any(target_arch = "wasm32", test))]
type WindowStart = Box<dyn FnOnce(Option<std::sync::Arc<()>>) + Send>;

/// The browser's windows take their turns as the desktop's threads take [`WINDOW_TURN`] (#3928):
/// one read at a time, each holding up to 256 MB of values and its decoded tiles, in the page's
/// one memory. The frame passes the turn ([`WindowTurns::pass`]). A read holds it until its last
/// request has answered, cancelled or not; a request that stalls is given up (the browser's
/// fetches of a file's parts are), so one that never answers doesn't hold it for good.
#[cfg(any(target_arch = "wasm32", test))]
#[derive(Default)]
pub(crate) struct WindowTurns {
    /// The token of the read holding the turn: it holds it while its count is above 0.
    held: Option<std::sync::Weak<()>>,
    /// The windows waiting for it, oldest first, each with its Cancel (`left`).
    waiting: std::collections::VecDeque<(std::sync::Arc<std::sync::atomic::AtomicBool>, WindowStart)>,
}

#[cfg(any(target_arch = "wasm32", test))]
impl WindowTurns {
    /// Adds a window to those waiting for the turn.
    fn wait(&mut self, left: std::sync::Arc<std::sync::atomic::AtomicBool>, start: WindowStart) {
        self.waiting.push_back((left, start));
    }

    /// Ends the waiting windows cancelled meanwhile and, while the turn is free, starts the next
    /// (one that ends at once, from what was read before, lets the next start too).
    fn pass(&mut self) {
        let left = |l: &std::sync::Arc<std::sync::atomic::AtomicBool>| l.load(std::sync::atomic::Ordering::Relaxed);
        let (given_up, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting).into_iter().partition(|(l, _)| left(l));
        self.waiting = waiting.into();
        for (_, start) in given_up {
            start(None);
        }
        while !self.held.as_ref().is_some_and(|t| t.strong_count() > 0) {
            let Some((_, start)) = self.waiting.pop_front() else {
                self.held = None;
                return;
            };
            let turn = std::sync::Arc::new(());
            self.held = Some(std::sync::Arc::downgrade(&turn));
            start(Some(turn));
        }
    }
}

/// How many off-frame window and whole-file download reads may be under way at once, being read or
/// waiting for their turn: each holds a thread. Whole-file download workers leave at least 4 places
/// free for COG window reads so downloads cannot crowd them out (#4965).
const MAX_WINDOW_READS: usize = 16;

/// Places under [`MAX_WINDOW_READS`] kept for COG window reads (#4965): a window read is refused
/// outright when all places are taken, whereas whole-file downloads queue in
/// [`UiState::page_queue`] until a place in their share is free.
#[cfg(not(target_arch = "wasm32"))]
const WINDOW_READS_KEPT_FOR_WINDOWS: usize = 4;

/// How many Parquet tables may be read by range at once ([`TableRead`]): each may fetch up to
/// `remote::READ_BUDGET` and decode what it fetched.
const MAX_TABLE_READS: usize = 4;

/// What reading a Parquet table by its web address gives ([`TableRead`]).
type TableReadResult = Result<Option<(rustgis_engine::data::Dataset, rustgis_engine::data::ReadReport)>, String>;

/// A Parquet table or vector area read by range off the frame, added when it lands.
pub struct TableRead {
    id: u64,
    url: String,
    /// The `ui.addUrl` parameters, to download the file whole when it can't be read by range.
    probe: Value,
    /// The `layer.addDownload` parameters it is added with.
    params: Value,
    slot: Slot<TableReadResult>,
    rows: Option<std::sync::Arc<rustgis_engine::analysis::control::Control>>,
}

/// A file downloading from its web address, to be added when it lands ([`UiState::downloads`]).
pub struct Download {
    /// The session's download id.
    pub id: u64,
    /// Its address.
    pub url: String,
    /// The parameters to add it with.
    pub params: Value,
    /// Where it lands. While the list holds this, the download is wanted: Cancel takes it out.
    pub slot: Slot<Result<Vec<u8>, String>>,
    /// How far it has come (the status bar's).
    pub progress: std::sync::Arc<rustgis_engine::render::rustgis_tiles::cache::Progress>,
    /// Where it connected, for a GeoLibre project ([`rustgis_engine::Session::download_read_at`]).
    pub reach: Slot<Reach>,
}

/// A download or a window's read under way, for the status bar ([`RustGisApp::downloads_under_way`]).
#[derive(Debug)]
pub(crate) struct UnderWay {
    /// Its download id, for [`RustGisApp::cancel_download`].
    pub id: u64,
    /// Its address, as messages name it.
    pub shown: String,
    /// How far a whole file's download has come; `None` for a window's read, which isn't counted.
    pub progress: Option<std::sync::Arc<rustgis_engine::render::rustgis_tiles::cache::Progress>>,
    pub rows: Option<(u64, u64)>,
}

/// Value written into a whole-file download worker's slot ([`PageRead`]).
#[cfg(not(target_arch = "wasm32"))]
type PageReadValue = Result<(std::sync::Arc<Vec<u8>>, String, rustgis_engine::cmd::raster::DownloadRead), String>;

/// Where a download's shared bytes and worker read land ([`UiState::page_reads`]).
#[cfg(not(target_arch = "wasm32"))]
type PageRead = Slot<PageReadValue>;

/// See [`UiState::window_reads`].
type WindowRead = (
    u64,
    String,
    Value,
    Slot<Result<rustgis_engine::cmd::layer::CogWindow, String>>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    Option<std::sync::Arc<rustgis_engine::render::rustgis_tiles::cache::Progress>>,
);

/// A window's turn to be read off the frame, or `None` once `left` says its project was closed or
/// its download was cancelled: one waiting for its turn then gives up its place at once, without
/// being read. One being read gives up its turn within a moment too ([`read_cog_window_until`]).
///
/// [`read_cog_window_until`]: rustgis_engine::cmd::layer::read_cog_window_until
#[cfg(not(target_arch = "wasm32"))]
fn window_turn(left: &std::sync::atomic::AtomicBool) -> Option<std::sync::MutexGuard<'static, ()>> {
    loop {
        if left.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        match WINDOW_TURN.try_lock() {
            Ok(turn) => return Some(turn),
            Err(std::sync::TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}

/// Reads a downloaded PDF's page, ASCII grid or GRIB file ([`read_download_shared_page`]), or a Parquet file's
/// rows as `layer.addDownload` with `p` reads them ([`read_download_rows`]), on the calling thread, with
/// `left` as its Cancel: the reader's progress checks look at it there, between messages and
/// before each band is laid out, so a GRIB file's read stops once the message or band under way
/// is done (one message's decode, of at most `max_samples` values, isn't stopped) and gives up
/// its turn. A bug is said, not left to end the
/// thread (no command's catch reaches it).
///
/// [`read_download_shared_page`]: rustgis_engine::cmd::raster::read_download_shared_page
/// [`read_download_rows`]: rustgis_engine::cmd::raster::read_download_rows
#[cfg(not(target_arch = "wasm32"))]
fn read_download(
    name: &str,
    bytes: &std::sync::Arc<Vec<u8>>,
    (page, place, layers): (Option<&str>, bool, bool),
    p: &Value,
    left: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<rustgis_engine::cmd::raster::DownloadRead, String> {
    use rustgis_engine::cmd::raster;
    let _probe = rustgis_engine::data::progress::install(Some(std::sync::Arc::new(syncmark::Stop(left.clone()))));
    // An ASCII grid's CRS must be text, as an import's is: a number or an object is refused, not read as none.
    let crs = raster::ascii_crs(p, name)?;
    // A GrADS descriptor's `UNDEF` cells kept as values when `"undef"` is false (#3888).
    let undef = raster::grads_undef(p)?;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // A GrADS data file with its descriptor given as text (`"ctl"`, #3888).
        if let Some(read) = raster::read_download_given(name, bytes, p) {
            return read;
        }
        if raster::reads_rows(name) {
            return raster::read_download_rows(name, bytes.clone(), p);
        }
        raster::read_download_shared_page(name, bytes.clone(), page, place, layers, crs, undef)
    }))
    .unwrap_or_else(|payload| Err(crate::bug(tl!("Reading the download"), payload.as_ref())))
}

/// Runs a window's read with its Cancel installed for data decoding and writing, and says a stop
/// the same way as one from its range requests.
#[cfg(not(target_arch = "wasm32"))]
fn window_read<T>(leaving: &std::sync::Arc<std::sync::atomic::AtomicBool>, read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let _probe = rustgis_engine::data::progress::install(Some(std::sync::Arc::new(syncmark::Stop(leaving.clone()))));
    read().map_err(|e| {
        let cancelled = rustgis_engine::data::DataError::Cancelled.to_string();
        // Readers may wrap cancellation with the address they actually read.
        if leaving.load(std::sync::atomic::Ordering::Relaxed)
            && (e.contains(rustgis_engine::render::rustgis_tiles::cog::STOPPED) || e == cancelled || e.ends_with(": cancelled"))
        {
            tl!("given up during its read: its project was closed, or more than 64 downloads started after it").to_string()
        } else {
            e
        }
    })
}

/// A shell's overrides of the Settings › Start-up preferences for one launch.
#[derive(Clone, Debug, Default)]
pub struct Start {
    /// Begin with an empty project (`Some(true)`) or the sample (`Some(false)`).
    pub blank: Option<bool>,
    /// A projection code: `EPSG:3010`, `ESRI:102033`, a preset id, `mercator` or `globe`.
    pub projection: Option<String>,
    /// The extent to open on, as `minLon,minLat,maxLon,maxLat`.
    pub extent: Option<String>,
    /// The last run didn't close cleanly (a crash, a kill, a power cut): don't open a Start With
    /// project, which may be what crashed (one that crashes every launch would leave no way into
    /// Settings to change it).
    pub after_crash: bool,
}

/// What RustGIS opens with: Settings › Start-up › Start With (#377).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StartWith {
    /// The World Atlas sample.
    #[default]
    Sample,
    /// An empty project.
    Blank,
    /// The project last opened or saved on this computer (the desktop app).
    Last,
    /// A project file the user picked (the desktop app).
    File(String),
}

impl StartWith {
    /// As the `start_project` preference stores it.
    fn pref(&self) -> String {
        match self {
            StartWith::Sample => "sample".into(),
            StartWith::Blank => "blank".into(),
            StartWith::Last => "last".into(),
            StartWith::File(p) => format!("file:{p}"),
        }
    }

    /// From the `start_project` preference; anything else is the sample.
    fn from_pref(v: &str) -> StartWith {
        match v {
            "blank" => StartWith::Blank,
            "last" => StartWith::Last,
            _ => v.strip_prefix("file:").map(str::trim).filter(|p| !p.is_empty()).map_or(StartWith::Sample, |p| StartWith::File(p.into())),
        }
    }

    /// As `ui.startup` takes and reports it: `"sample"`, `"blank"`, `"last"` or `{"path": …}`.
    pub fn json(&self) -> Value {
        match self {
            StartWith::File(p) => serde_json::json!({"path": p}),
            other => Value::String(other.pref()),
        }
    }

    /// A choice that opens a file: the desktop app's only.
    fn opens_a_file(&self) -> bool {
        matches!(self, StartWith::Last | StartWith::File(_))
    }

    /// From `ui.startup`'s `project`: `"sample"`, `"blank"`, `"last"` or `{"path": …}`, a project
    /// file that is there, kept by its full path.
    pub fn from_json(v: &Value) -> Result<StartWith, String> {
        match v {
            Value::String(s) if s == "sample" => Ok(StartWith::Sample),
            Value::String(s) if s == "blank" => Ok(StartWith::Blank),
            Value::String(s) if s == "last" => Ok(StartWith::Last),
            Value::Object(_) => {
                let path =
                    v.get("path").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).ok_or("project's path is required")?;
                if !rustgis_engine::project::is_project_file(path) {
                    return Err(format!("{path} isn't a RustGIS project file"));
                }
                let full = std::path::absolute(path).map_err(|e| format!("{path}: {e}"))?;
                if !full.is_file() {
                    return Err(format!("no project at {}", full.display()));
                }
                Ok(StartWith::File(full.display().to_string()))
            }
            _ => Err("project is \"sample\", \"blank\", \"last\" or {\"path\": a project file}".into()),
        }
    }
}

/// Reads `minLon,minLat,maxLon,maxLat` (commas or spaces) into a valid longitude/latitude extent.
pub fn parse_extent(text: &str) -> Option<[f64; 4]> {
    let n: Vec<f64> = text.split([',', ' ']).filter(|x| !x.is_empty()).map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    let e = rustgis_engine::cmd::navigate::lonlat_extent(Some(&serde_json::json!(n)))?;
    Some([e.min_x, e.min_y, e.max_x, e.max_y])
}

/// Why settings are still left to save after [`Services::retry_prefs`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrefsLeft {
    /// Another copy of the app kept its preferences busy.
    Busy,
    /// Writing them failed (the hook said why).
    Failed,
}

/// What a [`Services::update_pref`] came to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrefUpdate {
    Saved,
    /// The function gave back none: nothing was written.
    Unchanged,
    /// Another copy of the app is saving its preferences: try again later.
    Busy,
    /// Saving failed (the hook said why).
    Failed,
    /// What is stored is a newer version's, in a form this one can't read: never written over,
    /// and not tried again until something else changes.
    Refused,
}

/// Platform hooks. The desktop app supplies an asynchronous path picker (results arrive in
/// `path_inbox`); the web app supplies an asynchronous file picker (results arrive in `inbox`) and
/// browser downloads.
#[derive(Default)]
pub struct Services {
    /// Opens a file picker for `"data"`, `"project"`, or `"shapefile"`; results land in `inbox`
    /// (browser, phone) or `path_inbox` (desktop, when [`Self::path_picker`] is true). Shapefile
    /// picks carry [`SHAPEFILE_PICK`] after sidecars are gathered into ZIPs.
    pub open_async: Option<Box<dyn Fn(&str)>>,
    /// Whether `open_async` returns chosen paths in [`Self::path_inbox`] (the desktop app), not
    /// bytes in `inbox`.
    pub path_picker: bool,
    /// Results of the desktop's asynchronous open picker: each purpose's chosen paths and the
    /// pending state its request owned; an empty path list is a cancelled picker.
    #[cfg(not(target_arch = "wasm32"))]
    pub path_inbox: Option<PathInbox>,
    /// Snapshot the pending options immediately before a picker is submitted. Phone shells
    /// retain these only on admission, so a refused picker cannot overwrite an active request.
    pub open_options: Option<Box<dyn Fn(&UiState)>>,
    /// Asks the device's camera for a photo (a phone's shell): the photo arrives in
    /// [`RustGisApp::photos`]. `None` where there is no camera to ask.
    pub take_photo: Option<Box<dyn Fn() -> Result<(), String>>>,
    /// Offers bytes as a download named `file_name`; success means submission to the host's
    /// download mechanism. Browsers do not expose confirmation that the file was saved. The bytes
    /// may be shared with what the session holds (a raster layer's file), so they aren't copied
    /// to be offered.
    pub download: Option<Box<dyn Fn(&str, Arc<Vec<u8>>) -> Result<(), String>>>,
    /// Starts saving a project on a phone: written back to the document given (one the project
    /// was opened from or last saved as, with leave to write it), or through the native picker
    /// when there is none. The shell reports the eventual result through
    /// [`RustGisApp::complete_project_save`], and a document a picker save may write back to later
    /// through [`RustGisApp::project_document`] before it.
    pub save_project: Option<Box<dyn Fn(&str, Vec<u8>, Option<&str>) -> Result<(), String>>>,
    pub inbox: Option<Inbox>,
    /// Reads a saved preference (`language`, …).
    pub load_pref: Option<Box<dyn Fn(&str) -> Option<String>>>,
    /// Saves a preference.
    pub save_pref: Option<Box<dyn Fn(&str, &str)>>,
    /// Saves a preference made from the value stored now, which another copy of the app may have
    /// changed since it was read (the desktop's, locked against the others meanwhile): the
    /// function is given that value and returns the one to save, or none to leave it. It never
    /// waits for another copy: [`PrefUpdate::Busy`] instead. `None` where one copy of the app
    /// keeps its preferences (the browser): `save_pref` is used.
    pub update_pref: Option<Box<dyn Fn(&str, &mut dyn FnMut(Option<&str>) -> Option<String>) -> PrefUpdate>>,
    /// Like [`Services::update_pref`], letting the callback refuse to overwrite an unreadable or
    /// newer-build value (`Err(())` -> [`PrefUpdate::Refused`]). On native desktop and mobile,
    /// validates and writes under the cross-process settings lock (falling back to unlocked writes
    /// with a once-a-session notice on shares that cannot be locked) and supersedes any queued
    /// write for the key once replaced. On the browser, validates synchronously against the live
    /// `localStorage` entry because HTML `localStorage` has no cross-tab lock (#5025).
    pub update_pref_checked: Option<Box<dyn Fn(&str, &mut dyn FnMut(Option<&str>) -> Result<Option<String>, ()>) -> PrefUpdate>>,
    /// Saves again what `save_pref` left to save while another copy of the app saved its own
    /// preferences (the desktop's), waiting up to the given time for it (none during the run,
    /// a little as the app closes); whether any is still left. `None` where nothing is ever
    /// left (the browser).
    pub retry_prefs: Option<Box<dyn Fn(std::time::Duration) -> Option<PrefsLeft>>>,
    /// The keys whose change `retry_prefs` dropped since the last call, as another copy of the
    /// app saved them meanwhile: what the window keeps of them is read again
    /// ([`RustGisApp::reload_prefs`]). `None` where none is ever dropped (the browser).
    pub overtaken_prefs: Option<Box<dyn Fn() -> Vec<String>>>,
    /// Reads an assistant access preference. Returns `None` only for a known absent key.
    /// If omitted, assistant access uses `load_pref`.
    pub load_access_pref: Option<Box<dyn Fn(&str) -> Option<String>>>,
    /// The system's secret store (see `docs/architecture.md` › Secrets): the desktop's keychain.
    /// `None` in the browser and on the command line, where secrets last for the session only.
    pub secrets: Option<std::sync::Arc<dyn rustgis_engine::data::secrets::SecretStore>>,
    /// Downloads a font by URL (web); the bytes land in `font_inbox`.
    pub fetch_font: Option<Box<dyn Fn(&str)>>,
    pub font_inbox: Option<Inbox>,
    /// The browser's GeoLibre runner: lists the tools' manifests (a JSON array) into the slot.
    pub geolibre_manifests: Option<Box<dyn Fn(Slot<Result<String, String>>)>>,
    /// …and runs one tool in its in-memory `/work` folder, putting the new files and printed
    /// lines in the slot. The desktop app runs tools through the `geolibre` program instead.
    pub geolibre_run: Option<Box<dyn Fn(rustgis_engine::cmd::gp::ExternalRun, Slot<rustgis_engine::cmd::gp::ExternalOutput>)>>,
    /// Dispatch a packet and file handles to a dedicated analysis worker.
    #[cfg(target_arch = "wasm32")]
    pub analysis_run: Option<fn(Vec<u8>, Vec<(&'static str, u32)>, Slot<Result<Vec<u8>, String>>, Slot<String>)>,
    #[cfg(target_arch = "wasm32")]
    pub analysis_cancel: Option<fn()>,
    /// Release a browser file selection when the tool form drops it.
    #[cfg(target_arch = "wasm32")]
    pub analysis_release: Option<fn(u32)>,
    /// Downloads a URL into the slot (the browser's fetch; the desktop downloads on a thread).
    pub fetch: Option<Box<dyn Fn(&str, Slot<Result<Vec<u8>, String>>)>>,
    /// Makes an HTTP request (the AI assistant's calls to its model) and puts the response, of any
    /// status, in the slot (the browser's fetch; the desktop sends it on a thread).
    pub http: Option<Box<dyn Fn(rustgis_assistant::HttpRequest, Slot<Result<rustgis_assistant::HttpResponse, rustgis_assistant::Error>>)>>,
    /// Where autosave keeps the recovery copy of unsaved work (the native app's recovery folder).
    /// `None` turns autosave off: the browser for now, and a second copy of the desktop app
    /// running alongside the first, which mustn't touch its copy.
    pub recovery: Option<Box<dyn RecoveryStore>>,
    /// Reads the system clipboard's text into the slot (the browser's `navigator.clipboard`,
    /// which may ask the user first), for a text field's Paste; `None` where the window sends
    /// it (the desktop) or the browser can't read it (a page not served over HTTPS).
    pub read_clipboard: Option<Box<dyn Fn(Slot<Result<String, String>>)>>,
    /// Opens a text field of the system's for a field an interface draws as a box showing its
    /// value (a phone's, `rustgis_engine::platform::Platform::enter_text`): what is typed arrives
    /// in [`RustGisApp::typed`]. `None` where the interface's own fields take the system's typing.
    pub enter_text: Option<Box<dyn Fn(&rustgis_engine::platform::TextEntry) -> Result<(), String>>>,
    /// Signs in to an ArcGIS portal (its address and an OAuth client id, either blank for ArcGIS
    /// Online and RustGIS's own app) in a pop-up window, putting who signed in, or why not, in the
    /// slot (the browser; the desktop runs `arcgis.signIn`).
    pub arcgis_sign_in: Option<Box<dyn Fn(String, String, Slot<Result<String, String>>)>>,
    /// Signs in to Copernicus Data Space with a username, a password and a one-time code (blank
    /// for an account without two-factor authentication), putting who signed in, or why not, in
    /// the slot (the browser, which sends the request itself; the desktop runs `copernicus.login`).
    pub copernicus_sign_in: Option<Box<dyn Fn(String, String, String, Slot<Result<String, String>>)>>,
}

/// A new private folder for one print job: unique, created fresh (never an existing path) and,
/// on Unix, readable only by this user. Earlier jobs' folders from this run are removed first.
#[cfg(not(target_arch = "wasm32"))]
fn print_dir() -> Result<std::path::PathBuf, String> {
    let tmp = std::env::temp_dir();
    let prefix = format!("rustgis-print-{}-", std::process::id());
    if let Ok(rd) = std::fs::read_dir(&tmp) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with(&prefix) && e.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = tmp.join(format!("{prefix}{nanos}"));
    // Only Unix sets a mode on it.
    #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets a mode on the builder"))]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

#[cfg(target_arch = "wasm32")]
fn print_dir() -> Result<std::path::PathBuf, String> {
    Err(tl!("printing needs the desktop app").into())
}

#[cfg(test)]
thread_local! {
    /// The files [`open_with_system`] was asked to open on this thread: a test opens no program.
    pub(crate) static OPENED: std::cell::RefCell<Vec<std::path::PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn open_with_system(path: &std::path::Path) -> Result<(), String> {
    OPENED.with(|opened| opened.borrow_mut().push(path.to_path_buf()));
    Ok(())
}

/// Opens a file with the system's default application (native only).
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
pub(crate) fn open_with_system(path: &std::path::Path) -> Result<(), String> {
    let program = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program).arg(path).spawn().map(|_| ()).map_err(|e| format!("could not open {}: {e}", path.display()))
}

#[cfg(all(target_arch = "wasm32", not(test)))]
fn open_with_system(_: &std::path::Path) -> Result<(), String> {
    Err(tl!("printing needs the desktop app").into())
}

/// A map or feature service Add From Service connects to: its capabilities arrive in the
/// background, then its layers are listed.
pub struct ServiceConn {
    pub url: String,
    /// The saved connection captured when browsing began, never the current dialog selection.
    pub connection: Option<String>,
    /// `wms`, `wmts`, `wfs`, `ogcapi`, `arcgis`, or `auto`.
    pub kind: &'static str,
    pub slot: Slot<Result<Vec<u8>, Failure>>,
    /// Supplied-document parsing on a desktop worker, owned by this connection alone.
    pub reading: Option<serviceui::ListingRead>,
    /// The capabilities document, once it has arrived.
    pub text: Option<String>,
    /// Additional capabilities documents, keyed by their requested address.
    pub documents: Vec<Value>,
    /// The capabilities request currently in flight (independent of the entered address).
    pub pending: Option<String>,
    /// What `service.layers` made of it.
    pub listing: Option<Value>,
    /// The listing as Add From Service shows it, worked out when the session revision, the map or
    /// the filter changed (see `dialogs::refresh_added`).
    pub added: Option<ServiceAdded>,
    pub error: Option<String>,
    /// A capabilities request that failed, with what the server said (#509).
    pub failure: Option<Failure>,
    /// The filter as last typed, and when: a listing that stops short is searched whole once
    /// typing pauses (`dialogs::SEARCH_PAUSE`), not on every key (#1577).
    pub typed: Option<(String, web_time::Instant)>,
    /// `service.layers` run again with the filter, over every layer read of a listing that stops
    /// short.
    pub search: Option<ServiceSearch>,
}

/// A search of all of a service's layers (`service.layers` with `filter`), for Add From Service.
pub struct ServiceSearch {
    /// The filter it was run with.
    pub filter: String,
    /// Its answer (the first matches, with `matched`), or why it failed.
    pub listing: Result<Value, String>,
}

/// Add From Service's rows: the layers of a listing that match the filter, and for each the
/// command that removes it when it is on the map.
pub struct ServiceAdded {
    /// The session revision this was worked out for.
    pub revision: u64,
    /// A fingerprint of the map's layers and tile layers this was worked out for
    /// (`dialogs::map_stamp`), which the UI can change without a new revision.
    pub map: u64,
    /// The listing filter this was worked out with.
    pub filter: String,
    /// How many layers match the filter (the first `dialogs::SHOWN_LAYERS` are shown).
    pub matched: usize,
    /// The rows are places in the search's answer (`ServiceConn::search`), not in the listing.
    pub searched: bool,
    /// Each shown row: its place in the listing, and the command that removes it when it is on
    /// the map (`None`: the row says Add).
    pub rows: Vec<(usize, Option<Removal>)>,
}

/// How Add From Service's list is browsed.
#[derive(Default)]
pub struct ServiceBrowse {
    /// Words the listed layers' titles or names contain.
    pub filter: String,
    /// The date time-enabled layers are added at (their default when empty).
    pub time: String,
    /// Time-enabled layers are added at a fixed date (`time`, or their default when empty) rather
    /// than following the time slider, as they do by default.
    pub fixed: bool,
    /// Feature layers are asked only for the features crossing the map's view (Only the map's
    /// area), not whole.
    pub area: bool,
    /// The polygon layer map tile layers are added masked by (#2530), by name; none when `None`.
    pub mask: Option<String>,
    /// The directories (and their types) opened before the one shown, the last most recent.
    pub back: Vec<(String, &'static str)>,
}

/// Reading an OGC API layer's tile template from its tileset list (and tileset), off the frame.
pub struct TilesResolve {
    /// `service.add`'s parameters, given the template as `"tiles"` once read.
    pub params: Value,
    /// The tileset list, whose safe query options the template may inherit; the document being read; how many have
    /// been.
    pub list: String,
    pub doc: String,
    /// Runtime discovery lineage: once a document or template crosses origins, later hops
    /// stay anonymous even if they return to a saved connection's origin.
    pub crossed_origin: bool,
    pub read: u8,
    /// Destinations that lost inherited query settings across both document reads.
    pub withheld_addresses: u32,
    pub vector: bool,
    /// The usual-path template, when the advertised one can't be read.
    pub fallback: String,
    /// The document's answer, with the reach it was read at: what it names is judged by that,
    /// whatever the address's record says by the time it lands.
    pub slot: Slot<Result<(Vec<u8>, Reach), String>>,
    /// The map a masked layer was asked for on (#2530): its mask is that map's polygon layer, so
    /// the layer isn't added once another map is in view. `None` for a layer without a mask.
    pub owner: Option<dialogs::MapOwner>,
}

/// A service layer waiting on a document before it is added. `dialog` tells whether the add came
/// from the add-service dialog (its result shows there) or from the Connections tree (a notice);
/// `origin` is the connection a tree add is for, named in Recent once the layer is added.
/// `opened` binds every follow-up and final addition to the project that started discovery.
pub enum ServiceStep {
    /// An OGC API layer whose advertised tile template is being read.
    Tiles { resolve: TilesResolve, dialog: bool, origin: Option<String>, opened: u64 },
    /// A WCS coverage whose description is being read before it is asked for: `service.coverage`'s
    /// parameters and the description on its way.
    Coverage {
        params: Value,
        describe: String,
        slot: Slot<Result<(Vec<u8>, Reach), String>>,
        dialog: bool,
        origin: Option<String>,
        opened: u64,
    },
}

impl ServiceStep {
    /// The dialog's progress text is shared with its writer, so a retired step clears only
    /// its own message even when another project is reading a service with the same name.
    fn pending_message(&self) -> Option<String> {
        match self {
            Self::Tiles { resolve, dialog, .. } => {
                dialog.then(|| serviceui::reading_tileset(resolve.params.get("name").and_then(Value::as_str).unwrap_or("")))
            }
            Self::Coverage { params, dialog, .. } => {
                dialog.then(|| serviceui::describing(params.get("name").and_then(Value::as_str).unwrap_or("")))
            }
        }
    }
}

/// Fetches an address into a slot, off the frame.
pub(crate) fn fetch_into(url: &str) -> Slot<Result<Vec<u8>, String>> {
    fetch_into_limited(url, rustgis_engine::render::rustgis_tiles::cache::MAX_DOWNLOAD)
}

/// Fetches a service's document as [`fetch_into`] does, with what is known of a failure (#509).
/// One that came from the internet, wherever its name pointed, is recorded so
/// ([`restrict_to_public`](rustgis_engine::render::rustgis_tiles::cache::restrict_to_public)):
/// the documents it links to and the layers it lists are then fetched only from there.
pub(crate) fn fetch_detailed_into(url: &str) -> Slot<Result<Vec<u8>, Failure>> {
    fetch_document_as(url, |failure| failure)
}

/// [`fetch_detailed_into`], with a failure's message alone, led by its network code if the
/// transport knows one (#4972).
pub(crate) fn fetch_document_into(url: &str) -> Slot<Result<Vec<u8>, String>> {
    fetch_document_as(url, |failure| failure.coded_message())
}

/// [`fetch_detailed_into`], its failure told as `told` gives it.
fn fetch_document_as<E: Send + 'static>(url: &str, told: fn(Failure) -> E) -> Slot<Result<Vec<u8>, E>> {
    let slot: Slot<Result<Vec<u8>, E>> = Slot::default();
    let land = slot.clone();
    let asked = url.to_string();
    cache::download_detailed_with_origin(
        url,
        cache::MAX_DOWNLOAD,
        Box::new(move |r| {
            let r = r.map_err(told).map(|fetched| {
                if fetched.origin.reach() == Reach::Public {
                    cache::restrict_to_public(&asked);
                }
                fetched.bytes
            });
            *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        }),
    );
    slot
}

/// Fetches an address off the frame, connecting no wider than `ceiling`: the reach of the
/// document that named it, as that document's fetch observed it (`Reach::Local` for the user's own
/// address). It lands with the bytes and the reach it was read at, which the addresses it names in
/// turn are fetched within. Nothing is recorded for its address, so a long chain of reads (a
/// service's feature pages, a catalogue's results) adds nothing to the restricted addresses
/// ([`cache::restrict_to_public`]). Native downloads end at `timeout`, if it has one (the usual
/// download's otherwise); the browser's late answer is discarded by the polling read.
pub(crate) fn fetch_within(
    url: &str,
    max: usize,
    timeout: Option<std::time::Duration>,
    ceiling: Reach,
) -> Slot<Result<(Vec<u8>, Reach), String>> {
    #[cfg(all(any(test, feature = "testing"), target_os = "linux"))]
    crate::layout_reach::downloaded();
    let slot: Slot<Result<(Vec<u8>, Reach), String>> = Slot::default();
    let land = slot.clone();
    let done: cache::FetchedDone = Box::new(move |r| {
        let r = r.map(|fetched| (fetched.bytes, fetched.origin.reach()));
        *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
    });
    cache::download_limited_reaching_with_origin(url, max, timeout, ceiling, done);
    slot
}

/// [`fetch_document_into`], landing with the reach the document was read at (recorded too, if
/// from the internet), for a step that judges what the document names when it lands.
pub(crate) fn fetch_document_reaching(url: &str) -> Slot<Result<(Vec<u8>, Reach), String>> {
    let slot: Slot<Result<(Vec<u8>, Reach), String>> = Slot::default();
    let land = slot.clone();
    let asked = url.to_string();
    cache::download_detailed_with_origin(
        url,
        cache::MAX_DOWNLOAD,
        Box::new(move |r| {
            let r = r.map_err(|failure| failure.coded_message()).map(|fetched| {
                let reach = fetched.origin.reach();
                if reach == Reach::Public {
                    cache::restrict_to_public(&asked);
                }
                (fetched.bytes, reach)
            });
            *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        }),
    );
    slot
}

pub(crate) fn fetch_into_limited(url: &str, max: usize) -> Slot<Result<Vec<u8>, String>> {
    let slot: Slot<Result<Vec<u8>, String>> = Slot::default();
    let land = slot.clone();
    rustgis_engine::render::rustgis_tiles::cache::download_limited(
        url,
        max,
        Box::new(move |r| *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r)),
    );
    slot
}

/// How the Layers pane lists the map's layers (#301).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayersView {
    /// In drawing order, top first; the only view that reorders layers.
    #[default]
    DrawingOrder,
    /// Grouped under the file, web address or database each layer comes from.
    DataSource,
    /// Selectable and not selectable layers, with their selected feature counts.
    Selection,
}

/// Retains the GUI's legacy XML decoding while refusing malformed JSON text.
pub(crate) fn service_text(bytes: Vec<u8>) -> Result<String, std::string::FromUtf8Error> {
    String::from_utf8(bytes).or_else(|error| {
        let bytes = error.as_bytes();
        let without_bom = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        if without_bom.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'<') {
            Ok(String::from_utf8_lossy(bytes).into_owned())
        } else {
            Err(error)
        }
    })
}

/// Panes on the left of the map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftPane {
    Contents,
    Catalog,
    Sources,
}

/// Panes on the right of the map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightPane {
    Geoprocessing,
    Symbology,
    History,
    Editing,
    Annotation,
    Design,
    Workflows,
    Script,
    Tasks,
    Jobs,
    Profile,
    /// A Zarr variable's time series at points clicked on the map (#555).
    TimeSeries,
    Diagnostics,
    /// Session-local troubleshooting messages, separate from the performance monitor.
    DiagnosticLog,
    Infographics,
    Report,
    Presentation,
    Notebook,
    Assistant,
    Shares,
    Sql,
    Directions,
    Bookmarks,
    /// The selected layout element's properties (#516).
    Format,
    /// The selected feature layer's labels (#617).
    Labeling,
    /// The selected layer's settings in one place, a tab per topic (#1803).
    LayerProperties,
    /// A Home › Add › Web Data service: the one `UiState::web_data` names.
    WebData,
    /// A plugin's panel: the one `UiState::plugin_panel` names.
    Plugin,
    /// Publish › Share As › Web Layer › To GeoLens: a layer published to a GeoLens server.
    GeoLens,
}

/// A Unique Values field choice scoped to the layer and renderer that opened it.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingUniqueSymbology {
    project: u64,
    map: usize,
    layer: u32,
    renderer: std::sync::Arc<rustgis_engine::map::Renderer>,
    pub field: String,
}

impl PendingUniqueSymbology {
    fn new(session: &Session, layer: &rustgis_engine::map::Layer, field: String) -> Self {
        Self {
            project: session.opened,
            map: session.project.active_map,
            layer: layer.id,
            renderer: std::sync::Arc::new(layer.renderer.clone()),
            field,
        }
    }

    fn is_current(&self, session: &Session) -> bool {
        self.project == session.opened
            && self.map == session.project.active_map
            && Some(self.layer) == session.active_layer
            && session.map().layer(self.layer).is_some_and(|layer| layer.renderer == *self.renderer)
    }
}

pub struct UiState {
    pub tab: String,
    pub backstage: bool,
    pub backstage_page: &'static str,
    pub left: Option<LeftPane>,
    /// The right pane in view: one of `right_open`, or none. Changed through `open_right`,
    /// `close_right` and `toggle_right`, which keep the two in step.
    pub right: Option<RightPane>,
    /// The right panes open as tabs, in the order they were opened (#303).
    pub right_open: Vec<RightPane>,
    /// The right panes that go to windows of their own, in `panewindow::PANES`'s order (#3930).
    pub(crate) pane_windows: [detach::Detached; panewindow::COUNT],
    /// The Diagnostics pane's filter (it also picks what **Copy diagnostics** copies).
    pub diagnostic_filter: rustgis_engine::data::diagnostics::Filter,
    /// The Messages tab in view; `None` until the pane is first shown, which picks one.
    messages_tab: Option<diagnosticlog::Tab>,
    resolved_attention: diagnosticlog::Resolved,
    /// The History entry a toast's Show in Messages opens, until it is scrolled to.
    history_focus: Option<u64>,
    diagnostic_snapshot: Option<(u64, Vec<rustgis_engine::data::diagnostics::Record>)>,
    /// The Web Data service the Web Data pane shows (a `ui.dialog` name, see
    /// `panes::web_data_name`).
    pub web_data: &'static str,
    /// The Layer Properties pane's tab: the one last chosen, or asked for with
    /// `ui.pane.layerProperties {"tab"}`.
    pub layer_properties_tab: layerprops::Topic,
    pub dark: bool,
    /// The theme file in use, by name. Empty follows `dark` and the system.
    pub theme_name: String,
    /// The interface scale, 0.8 to 2.0, applied as egui's zoom factor.
    pub interface_scale: f32,
    /// Live measurement and map scale-bar units, chosen in Home › Measure.
    pub measurement_imperial: bool,
    /// The theme follows the system's light or dark setting until the user picks one.
    pub dark_follows_system: bool,
    /// Interface language preference: a language code or `auto`.
    pub language: String,
    /// Worldview preference for the built-in countries and world outline: a worldview's code
    /// (such as `default`, `chn` or `ind`), or `auto` until one is chosen (China's on a system in
    /// mainland China, else the default).
    pub worldview: String,
    /// How detailed a downloaded worldview is: `simplified` (the default) or `original`.
    pub worldview_detail: String,
    /// The worldview being downloaded.
    pub worldview_fetch: Option<worldviewui::Fetch>,
    /// Start-up preference: what RustGIS opens with.
    pub start_with: StartWith,
    /// Whether a file holding several layers asks which to add (#934), or adds them all.
    pub ask_layers: bool,
    /// Whether adding an ArcGIS package asks for the folder to unpack it in (#5086).
    pub ask_packages_folder: bool,
    /// Whether datum grids a coordinate system needs are downloaded from PROJ's grid server
    /// (#2032 A4): off unless turned on, as it reaches a server.
    pub download_grids: bool,
    /// Whether raster tiles and single pictures are fetched for a HiDPI display's own pixels
    /// (#2390): on unless turned off.
    pub sharp_tiles: bool,
    /// Key combinations the native menu bar keeps for itself (macOS: Quit, Close Window, Hide…):
    /// a shortcut on one would never reach the app, so the shortcut editor refuses them, except
    /// their own commands in `forwarded_shortcuts`.
    pub reserved_shortcuts: Vec<egui::KeyboardShortcut>,
    /// Native menu keys forwarded to the app: only their own command may use the chord. A
    /// focused text field still takes the event before the command, as when the key is typed.
    pub forwarded_shortcuts: Vec<(egui::KeyboardShortcut, &'static str)>,
    /// Files whose layers are being listed or chosen, the first one shown.
    pub choosing: Vec<layerchooser::Chooser>,
    /// Folders asked for to unpack a package in, until the system's dialog answers (#5086).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) folder_asks: Vec<layerchooser::FolderAsk>,
    /// The project last opened or saved on this computer, for Start With › Last Project.
    pub last_project: Option<String>,
    /// The projects last opened or saved on this computer, newest first, for the Project › Start
    /// page's Recent Projects (the desktop app).
    pub recent_projects: Vec<String>,
    /// Start-up preference: the projection the first map starts in (a [`Projection`] code);
    /// empty for Web Mercator.
    ///
    /// [`Projection`]: rustgis_engine::map::Projection
    pub start_projection: String,
    /// The EPSG or ESRI code typed in Settings › Start-up › Projection.
    pub start_projection_input: String,
    /// The coordinate system typed in View › Graticule's menu for the measured grid.
    pub graticule_crs_input: String,
    /// The coordinate systems last chosen in a coordinate system box, the latest first
    /// (`crspicker::RECENT_PREF`).
    pub recent_crs: Vec<String>,
    /// The coordinate systems starred in the coordinate systems window, in the order they were
    /// starred (`crsexplorer::FAVORITES_PREF`).
    pub favorite_crs: Vec<String>,
    /// Start-up preference: the extent the map opens on, `[minLon, minLat, maxLon, maxLat]`;
    /// `None` for the full extent.
    pub start_extent: Option<[f64; 4]>,
    /// The start extent, fitted again once the map view has its real size.
    pub start_view: Option<[f64; 4]>,
    /// The ribbon shows only its tabs; clicking a tab opens it until the next click elsewhere.
    pub ribbon_minimized: bool,
    /// A minimized ribbon temporarily opened from its tab strip.
    pub ribbon_peek: bool,
    pub command_search: Option<String>,
    command_search_composing: bool,
    /// A ribbon button being shown by a task step's Show Me.
    pub show_me: Option<showme::ShowMe>,
    pub about: bool,
    /// Help › Report a Problem, while open.
    pub problem_report: Option<problemreport::Window>,
    pub shortcuts: bool,
    /// The keyboard shortcuts.
    pub keymap: keymap::Keymap,
    pub(crate) shortcut_editor: shortcutui::Editor,
    /// Whether the Label Weights window is open.
    pub(crate) label_weights: bool,
    /// Preserve unreadable saved shortcuts until the user explicitly resets them.
    pub(crate) shortcut_preferences_blocked: bool,
    /// Saved shortcuts are stored as a non-string newer format that Reset All cannot replace.
    pub(crate) shortcut_preferences_unreplaceable: bool,
    /// Another copy of RustGIS changed readable saved shortcuts since this window loaded/saved;
    /// keep changes session-only without repeating the notice until Reset All (#5025).
    pub(crate) shortcut_preferences_overtaken: bool,
    /// The shortcut changes are too many to save: they apply only to this session.
    pub(crate) shortcut_preferences_full: bool,
    /// A checked shortcut save found the preferences lock busy and will be retried.
    pub(crate) shortcut_preferences_retry: bool,
    /// Earliest time to retry a busy checked shortcut save.
    pub(crate) shortcut_preferences_retry_at: Option<web_time::Instant>,
    /// Replacement authority for an explicit Reset All: either immediate (fresh under the lock) or
    /// pinned to the snapshot observed when a Reset All hit a busy lock (#5025).
    pub(crate) shortcut_preferences_reset_target: Option<shortcutui::ShortcutReset>,
    /// Last `shortcut_changes` preference payload this window loaded or persisted, so a concurrent
    /// readable write by another window is not silently overwritten (#5025).
    pub(crate) shortcut_preferences_base: Option<String>,
    pub tab_strip_rect: Option<egui::Rect>,
    /// Where the left and right panes were drawn on the last frame, while they show.
    pub pane_rects: [Option<egui::Rect>; 2],
    /// The pane the user is working in, for the keys that act on it.
    pub(crate) in_use: inuse::InUse,
    /// Tabs hidden from the ribbon (Settings › Customize › Ribbon).
    pub hidden_tabs: Vec<String>,
    /// Extra Quick Access Toolbar commands.
    pub quick_access: Vec<String>,
    pub(crate) history_jump: Option<chrome::HistoryJump>,
    /// Whether a layout's PDF georeferences its map frames (Layout › Export › Georeference PDF).
    pub(crate) pdf_georeference: bool,
    /// The resolution picked in Export Layout's menu, where files are downloaded (web, phones).
    pub(crate) layout_export_dpi: u32,
    /// The native title bar the header is drawn into; set by the desktop app on macOS.
    pub titlebar: Option<TitlebarMetrics>,
    /// Saved pane arrangements: (name, left pane, right pane in view, ribbon tab, right panes open).
    pub pane_sets: Vec<(String, Option<LeftPane>, Option<RightPane>, String, Vec<RightPane>)>,
    /// The Layers pane's name filter (#300) and the map it was typed for: another map in view
    /// starts unfiltered. Not saved.
    pub layer_filter: String,
    pub layer_filter_map: String,
    /// The active layer the filter hid (so it stopped being active), selected again once the
    /// filter shows it, unless another layer was picked meanwhile.
    pub layer_filter_hid: Option<u32>,
    /// The Layers pane's layer selection as the frame began (the rows tint from it), the layers its
    /// rows list in the order drawn (what a Shift+click spans), the row a Shift+click spans from,
    /// and the one it was made on, resolved once the rows are all drawn.
    pub layer_picked: Vec<u32>,
    pub layer_rows: Vec<u32>,
    pub layer_anchor: Option<u32>,
    pub layer_range: Option<u32>,
    /// How the Layers pane lists the layers (#301). Kept for the session, not saved.
    pub layers_view: LayersView,
    /// The command an item picked in the browser opens with (web).
    pub pending_open: Option<&'static str>,
    /// A QGIS style picked or dropped together with the file being opened (web): its file name and
    /// text, given to that file's Add Data ([`pair_picked_styles`]); taken as it is opened.
    pub style_with_next: Option<(String, String)>,
    /// The file the project was last saved or opened as (web), which Save downloads again.
    pub web_file: Option<String>,
    /// A project file the user opened is being opened (web): a `project.openText` that succeeds
    /// now names [`Self::web_file`]. One from a script, Command Search or the Assistant doesn't.
    pub opening_file: bool,
    /// Add Delimited Text, for the file being picked (web): `null` opens its dialog for the file,
    /// a script's options are read with it.
    pub pending_csv: Option<Value>,
    /// The last browser delimited-text picker request.
    csv_request: u64,
    /// Import DXF options by picker request (web): `null` opens the dialog; a script's options
    /// are read with its drawing even when other pickers finish first.
    pub pending_dxf: std::collections::BTreeMap<u64, Value>,
    /// Monotonic identifier keeps concurrently open DXF pickers distinct.
    pub next_dxf: u64,
    /// CRS override for the next Shapefile picked by Import Shapefile with Projection.
    pub pending_shapefile: Option<Value>,
    /// Drawings picked while Import DXF was open for one (several dropped together): each opens
    /// its dialog after the one before it closes.
    pub dxf_waiting: std::collections::VecDeque<dialogs::DxfFile>,
    /// Data downloading from web addresses (Home › Add › Add Data › From URL).
    pub downloads: Vec<Download>,
    /// A project downloading from its web address (`ui.openUrl`, a `?project=` link): the
    /// session's download id, the address and where the download lands, with the reach it was
    /// read at. A later one replaces it; opening another project meanwhile drops it.
    pub project_download: Option<(u64, String, Slot<Result<(Vec<u8>, Reach), String>>)>,
    /// The SQL pane's editor, results and history.
    pub sql: sqlpane::State,
    /// GeoTIFFs, FlatGeobufs and GeoParquets by address whose headers are being read: those
    /// that can be read in place are added so, others downloaded (the `ui.addUrl` parameters,
    /// and the answer).
    pub cog_probes: Vec<(Value, Option<u64>, Slot<Result<bool, String>>)>,
    /// The probes (their slots in `cog_probes`) that found a Parquet table (#3539), which is read
    /// by range ([`RustGisApp::start_range_read`]) instead of downloaded.
    pub probed_tables: std::sync::Arc<std::sync::Mutex<Vec<std::sync::Weak<std::sync::Mutex<Option<Result<bool, String>>>>>>>,
    /// Whether the `ui.addUrl` the frame runs now reads a table found by its probe.
    pub read_table: bool,
    /// Parquet tables and vector areas read off the frame, listed and cancelled as downloads.
    pub table_reads: Vec<TableRead>,
    /// Table reads cancelled or retired while their fetches were under way: each takes a place
    /// under [`MAX_TABLE_READS`] until its read ends (its slot is let go then).
    pub table_reads_ending: Vec<std::sync::Weak<std::sync::Mutex<Option<TableReadResult>>>>,
    /// Recording generation (`ws.recording_gen`) that started each in-flight window/table download
    /// (keyed by download id), so pre-existing or earlier-session reads never block or enter an
    /// unrelated Record Task session (#5114).
    pub(crate) recorded_downloads: std::collections::HashMap<u64, u64>,
    /// Recording generation (`ws.recording_gen`) that queued each deferred `layer.addUrl` request
    /// (keyed by `UrlRequest::key()`), so same-frame queued bbox reads block Stop Recording and
    /// preserve ownership when drained in `logic()` (#5114).
    pub(crate) recorded_url_requests: std::collections::HashMap<u64, u64>,
    /// Inherited recording owner (`Option<u64>`) while draining a queued `UrlRequest` in `logic()`.
    pub(crate) starting_recording_gen: Option<Option<u64>>,
    /// The recording the read (`readjob`) or background tool now landing was asked in: its step goes
    /// to no other.
    pub(crate) landing_read_recording: Option<Option<u64>>,
    /// Recording owner (`Option<u64>`) of the tracked `window_reads`/`table_reads` entry currently
    /// landing via `add_download`, checked by `record_step` (#5114).
    pub(crate) landing_download_recording: Option<Option<u64>>,
    /// The project (`Session::opened`) the off-frame reads above are for: another one opened by
    /// an agent or a script, which skips [`RustGisApp::reset_replaced_project`], retires them too.
    pub reads_opened: u64,
    /// Windows of cloud-optimised GeoTIFFs (`"bbox"`), and the rows of a box of GRIB records
    /// (`"bytes"` with `"bbox"`, #3055, on the desktop), being read off the frame, on threads on
    /// the desktop and with callbacks in the browser (`read_cog_window_async`, #3881): the
    /// session's download id, the address, the parameters to add it with, where the read lands,
    /// whether its project was closed, and how far a GRIB record's requests have come (a window's
    /// tiles aren't counted).
    pub window_reads: Vec<WindowRead>,
    /// Whole-file downloads (PDF pages, GRIB, Parquet, etc.) being read on a thread before they are
    /// added (#2336): the download, where its bytes and read land, and whether it was cancelled (or
    /// its project closed). They take their turns with the windows' reads and share
    /// [`MAX_WINDOW_READS`], capped at `MAX_WINDOW_READS - WINDOW_READS_KEPT_FOR_WINDOWS` (counting
    /// cancelled page threads still ending in [`UiState::windows_ending`]) so at least
    /// [`WINDOW_READS_KEPT_FOR_WINDOWS`] places stay open for COG window reads (#4965).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) page_reads: Vec<(serviceui::Landed, PageRead, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
    /// Windows and pages cancelled while their threads were still reading or drawing: each takes a
    /// place under [`MAX_WINDOW_READS`] until its thread ends (and lets its slot go).
    pub(crate) windows_ending: Vec<std::sync::Weak<dyn std::any::Any + Send + Sync>>,
    /// The browser's windows' turns, one read at a time ([`WindowTurns`]).
    #[cfg(target_arch = "wasm32")]
    pub(crate) window_turns: WindowTurns,
    /// Whole-file downloads waiting for a place among [`UiState::page_reads`] (once
    /// [`MAX_WINDOW_READS`] total reads or `MAX_WINDOW_READS - WINDOW_READS_KEPT_FOR_WINDOWS` page
    /// workers are under way, #4965), oldest first: the download, its bytes, and its page to draw
    /// ([`rustgis_engine::cmd::raster::download_page`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) page_queue: Vec<(serviceui::Landed, Vec<u8>, (String, Option<String>, bool, bool))>,
    /// Service layers whose features are being read page by page (an ArcGIS layer's description
    /// first).
    pub service_pages: Vec<serviceui::PageRead>,
    /// Only files started by the same `?data=` query share a first framing.
    data_links: Vec<DataLink>,
    /// While dispatching a link URL or resuming one after its header probe.
    starting_link: Option<usize>,
    /// The service Add From Service is connected (or connecting) to.
    pub service: Option<ServiceConn>,
    /// Add From Service's list: its filter, a time-enabled layer's date, and the directories
    /// opened on the way to the service shown (Back returns to them).
    pub service_browse: ServiceBrowse,
    /// Service layers added from the dialog or the Connections tree that wait on a document
    /// (a tileset list, a coverage's description) before they are added.
    pub service_steps: Vec<ServiceStep>,
    /// The Web Data panels of single services (NASA Earthdata, EnviroAtlas, FEMA NFHL, The
    /// National Map, Fields of the World): their documents, searches and choices.
    pub web_services: webdataui::State,
    pub service_import: Option<serviceui::Import>,
    pub service_group_name: String,
    /// Add From Service › Catalogue: the search and the records found.
    pub csw: cswui::State,
    /// STAC Search: its choices, results and the request under way.
    pub stac: stacui::State,
    /// WMS and WMTS layers' legend pictures, as the Layers pane shows them (#942).
    pub tile_legends: tilelegend::Legends,
    /// A text field's right-click menu: the field it's open on, and the row picked.
    pub field_menu: fieldmenu::FieldMenu,
    /// The parts of the main window in windows of their own, as saved, and the monitors.
    pub(crate) detached: detach::Saved,
    /// S3…: the connection form, the bucket browsed and the listing under way.
    pub s3: s3ui::State,
    /// New/Edit Connection: the form and the Test under way.
    pub connection: connectionui::State,
    /// Choose S3 connection: the saved connection picked for each bucket the project's S3
    /// sources wait on, for the project open.
    pub s3_chooser: connectionui::Chooser,
    /// The datasets saved connections list under Data Sources › Connections, and the selection.
    pub connection_tree: connectiontree::State,
    /// OpenStreetMap and Boundaries: their choices and the request under way.
    pub portals: portalsui::State,
    /// Overture Maps and Source Cooperative: choices, results and the request under way.
    pub catalogs: catalogsui::State,
    /// Search Open Data: the portal, the search under way and the datasets found.
    pub opendata: opendataui::State,
    /// Satellite Embeddings: the dataset, its choices, the read under way and the tiles found.
    pub embeddings: embeddingsui::State,
    /// Data Cubes: the filters, the period, and what the last action said.
    pub cubes: cubesui::State,
    /// The History pane: the tools run or the session log, and the log's filters (#797).
    pub session_log: sessionlog::State,
    /// NASA Earthaccess: the dataset, the granules found and the request under way.
    pub earthaccess: earthaccessui::State,
    /// Copernicus Data Space: the sign-in being typed and what the last one said.
    pub copernicus: copernicusui::State,
    /// Add From Service › Sign in to ArcGIS.
    pub arcgis: arcgisui::State,
    /// USGS NLDI: the point traced, its COMID, the navigation and the request under way.
    pub nldi: nldiui::State,
    /// Find Place searches and Geocode Addresses runs under way.
    pub geocode: geocodeui::State,
    /// The Directions pane: places, routes and a simulated drive.
    pub nav: navui::State,
    /// The Bookmarks pane: its filter and the bookmark being edited.
    pub bookmarks: bookmarkpane::State,
    /// The To GeoLens pane: what is chosen in it and what its last runs said, kept while it is closed.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) geolens: geolensui::State,
    /// The plugin panel pane: whose panel it shows, and a slider being dragged.
    pub plugin_panel: pluginpanel::State,
    /// The plugin command dialog open, and each one's last values.
    pub plugin_dialog: plugindialog::State,
    /// Plugin commands the user asked for, waiting for the window to show they started.
    plugin_start: pluginstart::State,
    /// A data cube summary the web app read is being added (#3883): its starting call is the
    /// task's step, so adding it records none.
    landing_summary: bool,
    /// The search box at the foot of the left pane.
    pub search: searchbox::State,
    /// The Data Sources pane's boxes, and the sources' generation last kept in the preferences.
    pub sources: sourcespane::State,
    pub sources_saved: u64,
    pub connections_saved: u64,
    /// The choice of a default raster style last kept in the preferences.
    pub raster_defaults_saved: u64,
    /// The favourite arrangement last saved, to save it again only when it changes.
    pub layout_favourite_saved: Value,
    /// The arrangements saved by name last kept in the preferences, likewise.
    pub layout_arrangements_saved: serde_json::Map<String, Value>,
    /// Entries of that preference this version can't use (a newer one's), saved again with it as
    /// they were.
    pub layout_arrangements_unread: serde_json::Map<String, Value>,
    /// That preference couldn't be read at all: it is left as it is, never saved over.
    pub layout_arrangements_unreadable: bool,
    /// The relief presets as last kept with the preferences (#3150).
    pub relief_presets_saved: serde_json::Map<String, Value>,
    /// The entries passed over as last kept with them: a removal can promote one, leaving the
    /// kept presets as they were, and the preference must still be written again.
    pub relief_presets_unread_saved: serde_json::Map<String, Value>,
    /// The saved relief presets couldn't be read: never saved over this session.
    pub relief_presets_unreadable: bool,
    /// Home › Add › Add Data › Zarr…: its store, choices and fetches.
    pub zarr: zarrui::State,
    /// Independent Zarr reads for imported GeoLibre layers; does not share the picker state.
    pub geolibre_zarr: Vec<geolibreui::Read>,
    /// A layout picture waiting for its image file (web or desktop).
    pub pending_layout_picture: bool,
    /// The project and layout instance a layout picture waits for: a picked picture is added to
    /// that layout, or rejected if it left the project meanwhile.
    pub pending_layout_picture_for: Option<(u64, u64)>,
    /// The corners of a picture graphic waiting for its image file.
    pub pending_picture: Option<Vec<rustgis_engine::geom::Coord>>,
    /// The tool and file parameter a desktop Browse request is choosing for.
    pub pending_tool_file: Option<(&'static str, &'static str)>,
    /// A marker whose «Image…» waits for its file (web and phone), which comes back marked
    /// ([`MARKER_PICK`]).
    pub pending_marker_image: Option<MarkerImage>,
    /// The value picked under Edit › Dynamic Text (a token such as `{scale}`): the text tool's
    /// dialog starts with it. Cleared when the tool changes.
    pub dynamic_text: Option<&'static str>,
    /// Text to put on the system clipboard at the end of the frame.
    pub copy_out: Option<String>,
    /// A web page to open at the end of the frame.
    pub open_url: Option<String>,
    /// An image to put on the system clipboard at the end of the frame.
    pub copy_image: Option<egui::ColorImage>,
    /// The scale being typed into the status bar, while its box has focus.
    pub scale_text: Option<String>,
    /// The scales the status bar's drop-down offers (Settings › Zoom › Scale List); None: the
    /// default list (`scalelistui::DEFAULT`). Kept for the next start, not in the project.
    pub scale_list: Option<Vec<f64>>,
    /// A field chosen in the Symbology pane before applying Unique Values.
    pub symbology_pending: Option<PendingUniqueSymbology>,
}

impl UiState {
    /// Opens right pane `pane` as a tab (after the others, if it isn't one yet) and shows it.
    pub fn open_right(&mut self, pane: RightPane) {
        // In a window of its own, the window comes forward instead.
        if let Some(w) = panewindow::index(pane).and_then(|i| self.pane_windows.get_mut(i)).filter(|w| w.out) {
            w.forward = true;
            // Opened again after a close asked for in the same frame: it comes back as a tab.
            w.closing = false;
            return;
        }
        if !self.right_open.contains(&pane) {
            self.right_open.push(pane);
        }
        self.right = Some(pane);
    }

    /// Closes right pane `pane`'s tab. Closing the one in view shows its neighbour (the next tab,
    /// else the one before); closing the last hides the right side.
    pub fn close_right(&mut self, pane: RightPane) {
        let Some(i) = self.right_open.iter().position(|p| *p == pane) else {
            if self.right == Some(pane) {
                self.right = None;
            }
            return;
        };
        self.right_open.remove(i);
        if self.right == Some(pane) {
            self.right = self.right_open.get(i).or_else(|| self.right_open.last()).copied();
        }
    }

    /// Whether right pane `pane` is in a window of its own.
    pub fn pane_out(&self, pane: RightPane) -> bool {
        panewindow::index(pane).and_then(|i| self.pane_windows.get(i)).is_some_and(|w| w.out)
    }

    /// Whether right pane `pane` is open: a tab in the right pane, or in its window.
    pub fn tab_or_window(&self, pane: RightPane) -> bool {
        self.right_open.contains(&pane) || self.pane_out(pane)
    }

    /// Whether right pane `pane` is shown: in view in the right pane, or in its window.
    pub fn shows(&self, pane: RightPane) -> bool {
        self.right == Some(pane) || self.pane_out(pane)
    }

    /// A ribbon toggle: closes `pane` when it is in view, and otherwise opens or shows it (a toggle
    /// never hides the other panes open).
    pub fn toggle_right(&mut self, pane: RightPane) {
        if self.right == Some(pane) { self.close_right(pane) } else { self.open_right(pane) }
    }
}

impl Default for UiState {
    /// Starts on Home with no pending picker or download, keeping transient imports out of saved state.
    fn default() -> Self {
        UiState {
            tab: "Home".into(),
            backstage: false,
            backstage_page: "open",
            left: Some(LeftPane::Contents),
            right: None,
            right_open: Vec::new(),
            pane_windows: Default::default(),
            diagnostic_filter: rustgis_engine::data::diagnostics::Filter::All,
            messages_tab: None,
            resolved_attention: Default::default(),
            history_focus: None,
            diagnostic_snapshot: None,
            web_data: "opendata",
            layer_properties_tab: layerprops::Topic::General,
            dark: false,
            theme_name: String::new(),
            interface_scale: 1.0,
            measurement_imperial: false,
            dark_follows_system: true,
            language: i18n::AUTO.into(),
            worldview: i18n::AUTO.into(),
            worldview_detail: rustgis_engine::sample::Detail::default().code().into(),
            worldview_fetch: None,
            start_with: StartWith::Sample,
            ask_layers: true,
            ask_packages_folder: false,
            download_grids: false,
            sharp_tiles: true,
            reserved_shortcuts: Vec::new(),
            forwarded_shortcuts: Vec::new(),
            choosing: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            folder_asks: Vec::new(),
            last_project: None,
            recent_projects: Vec::new(),
            start_projection: String::new(),
            start_projection_input: String::new(),
            graticule_crs_input: String::new(),
            recent_crs: Vec::new(),
            favorite_crs: Vec::new(),
            start_extent: None,
            start_view: None,
            ribbon_minimized: false,
            ribbon_peek: false,
            command_search: None,
            command_search_composing: false,
            show_me: None,
            about: false,
            problem_report: None,
            shortcuts: false,
            keymap: keymap::Keymap::default(),
            shortcut_editor: shortcutui::Editor::default(),
            label_weights: false,
            shortcut_preferences_blocked: false,
            shortcut_preferences_unreplaceable: false,
            shortcut_preferences_overtaken: false,
            shortcut_preferences_full: false,
            shortcut_preferences_retry: false,
            shortcut_preferences_retry_at: None,
            shortcut_preferences_reset_target: None,
            shortcut_preferences_base: None,
            tab_strip_rect: None,
            pane_rects: [None; 2],
            in_use: inuse::InUse::default(),
            copy_out: None,
            open_url: None,
            copy_image: None,
            pending_picture: None,
            pending_marker_image: None,
            pending_layout_picture: false,
            pending_layout_picture_for: None,
            pending_tool_file: None,
            pending_open: None,
            style_with_next: None,
            web_file: None,
            opening_file: false,
            pending_csv: None,
            csv_request: 0,
            pending_dxf: Default::default(),
            next_dxf: 0,
            pending_shapefile: None,
            dxf_waiting: std::collections::VecDeque::new(),
            downloads: Vec::new(),
            project_download: None,
            sql: Default::default(),
            cog_probes: Vec::new(),
            probed_tables: Default::default(),
            read_table: false,
            table_reads: Vec::new(),
            table_reads_ending: Vec::new(),
            recorded_downloads: std::collections::HashMap::new(),
            recorded_url_requests: std::collections::HashMap::new(),
            starting_recording_gen: None,
            landing_read_recording: None,
            landing_download_recording: None,
            reads_opened: 0,
            window_reads: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            page_reads: Vec::new(),
            windows_ending: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            window_turns: WindowTurns::default(),
            #[cfg(not(target_arch = "wasm32"))]
            page_queue: Vec::new(),
            service_pages: Vec::new(),
            data_links: Vec::new(),
            starting_link: None,
            service: None,
            service_browse: ServiceBrowse::default(),
            service_steps: Vec::new(),
            web_services: Default::default(),
            service_import: None,
            service_group_name: "My OGC Layer".into(),
            csw: Default::default(),
            stac: Default::default(),
            tile_legends: Default::default(),
            field_menu: Default::default(),
            detached: Default::default(),
            s3: Default::default(),
            connection: Default::default(),
            s3_chooser: Default::default(),
            connection_tree: Default::default(),
            portals: Default::default(),
            catalogs: Default::default(),
            opendata: Default::default(),
            embeddings: Default::default(),
            cubes: Default::default(),
            session_log: Default::default(),
            earthaccess: Default::default(),
            copernicus: Default::default(),
            arcgis: Default::default(),
            nldi: Default::default(),
            geocode: Default::default(),
            nav: Default::default(),
            bookmarks: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            geolens: Default::default(),
            plugin_panel: Default::default(),
            plugin_dialog: Default::default(),
            plugin_start: Default::default(),
            landing_summary: false,
            search: Default::default(),
            sources: Default::default(),
            sources_saved: 0,
            connections_saved: 0,
            raster_defaults_saved: Default::default(),
            layout_favourite_saved: Value::Null,
            layout_arrangements_saved: Default::default(),
            layout_arrangements_unread: Default::default(),
            layout_arrangements_unreadable: false,
            relief_presets_saved: Default::default(),
            relief_presets_unread_saved: Default::default(),
            relief_presets_unreadable: false,
            zarr: Default::default(),
            geolibre_zarr: Vec::new(),
            hidden_tabs: Vec::new(),
            quick_access: Vec::new(),
            history_jump: None,
            pdf_georeference: true,
            layout_export_dpi: 150,
            titlebar: None,
            pane_sets: Vec::new(),
            layer_filter: String::new(),
            layer_filter_map: String::new(),
            layer_filter_hid: None,
            layer_picked: Vec::new(),
            layer_rows: Vec::new(),
            layer_anchor: None,
            layer_range: None,
            layers_view: LayersView::DrawingOrder,
            dynamic_text: None,
            scale_text: None,
            scale_list: None,
            symbology_pending: None,
        }
    }
}

/// UI dispatch choices share one pre/post lifecycle; command JSON cannot select them.
enum AppDispatch {
    Direct,
    Prepared(Box<rustgis_engine::policy::PreparedCommand>),
    InPlace(u64),
    Download(u64),
    /// With the map (its identity) its layer is in, when that need not be the active one, and,
    /// for its failure, the file it adds and the layer (its live identity) it was asked for.
    Read(Box<rustgis_engine::cmd::reads::Read>, Option<u64>, Option<String>, Option<u64>),
    ResolvedTiles {
        template: String,
        crossed_origin: bool,
    },
}

/// The resolution of a layout copied to the clipboard.
const CAPTURE_DPI: f64 = 192.0;
/// The most pixels a layout copied to the clipboard has (a page above it is copied at a lower dpi).
const CAPTURE_PIXELS: f64 = 16_000_000.0;
/// The lowest dpi a layout is copied at: a page that would need less is an error.
const CAPTURE_MIN_DPI: f64 = 36.0;

/// The most positions [`RustGisApp::fixes`] keeps for an interface to take: more than two days of
/// one a second, as many as a phone's shell keeps out of sight (its `MOST_EVENTS`), so a batch it
/// hands over on coming back is taken whole into a track.
pub const FIXES_KEPT: usize = 200_000;

/// Removes offline areas made for a field package that wasn't saved, and marks the project
/// unsaved when that changes what it holds.
fn rollback_offline_areas(app: &mut RustGisApp, ids: &[String]) {
    let before = app.session.project.offline_areas.len();
    rustgis_engine::cmd::field::forget_areas(&mut app.session, ids);
    if app.session.project.offline_areas.len() != before {
        app.session.mark_unsaved();
    }
}

/// Says a path picked for an action was not used because what it was for changed meanwhile.
pub(crate) fn stale_pick(app: &mut RustGisApp, what: &str) {
    app.session.notify(i18n::fmt("Not used: {what} changed while the picker was open. Choose it again.", &[("what", what)]), true);
}

/// Clears an Export Features/Table picker's pending state, returning whether the dialog still
/// owns the answer (for a direct call without a dialog this is always true).
fn export_dialog_answered(app: &mut RustGisApp, dialog: Option<(u64, &'static str, u64)>) -> bool {
    let Some((opened, name, request)) = dialog else { return true };
    let owned = app.dialogs.export_request == Some(request);
    if owned {
        app.dialogs.export_picking = false;
        app.dialogs.export_request = None;
    }
    owned && app.dialogs.opened == opened && app.dialogs.open == Some(name)
}

/// Starts an export whose path was picked, closing its dialog on success or showing the refusal
/// in the dialog so its settings stay; a direct command call returns the refusal.
fn export_pick_started(app: &mut RustGisApp, command: &'static str, args: Value, dialog: bool) -> Result<Value, String> {
    #[cfg(not(target_arch = "wasm32"))]
    let result = exportjob::start(app, command, args);
    #[cfg(target_arch = "wasm32")]
    let result = app.run(command, args);
    if dialog {
        match result {
            Ok(answer) => {
                app.dialogs.open = None;
                Ok(answer)
            }
            Err(e) => {
                app.dialogs.error = Some(e);
                Ok(Value::Null)
            }
        }
    } else {
        result
    }
}

/// Whether an export target captured with a picker is still the same one in the same project/map.
fn export_target_alive(app: &RustGisApp, table: bool, id: u32, instance: Option<u64>, opened: u64, owner: &dialogs::MapOwner) -> bool {
    if table {
        app.session.opened == opened && app.session.project.table(id).map(|t| t.instance_id()) == instance
    } else {
        owner.holds(&app.session) && app.session.map().layer(id).map(|l| l.instance_id()) == instance
    }
}

impl RustGisApp {
    /// Updates the live position if this fix is recent and accurate enough. Queues every fix
    /// for tracking and averaging (the oldest dropped past [`FIXES_KEPT`]).
    pub fn report_position(&mut self, fix: rustgis_engine::platform::Fix) {
        if self.position.is_none_or(|current| replaces_live_position(current, fix)) {
            self.position = Some(fix);
        }
        if self.fixes.len() >= FIXES_KEPT {
            self.fixes.pop_front();
            self.fixes_dropped += 1;
        }
        self.fixes.push_back(fix);
    }

    /// The system is short of memory (a phone says so): drops what is kept only to draw again
    /// sooner ([`Session::release_memory`], the map's drapes, and its textures and buffers on the
    /// graphics card), and says so the first time.
    pub fn release_memory(&mut self) {
        // The map first: it stops the frames being drawn, which would keep more.
        self.map.release_memory();
        self.session.release_memory();
        self.layout.release_memory();
        self.reports.release_memory();
        if !std::mem::replace(&mut self.said_low_memory, true) {
            self.session.warn(tl!(
                "The device is low on memory: RustGIS dropped the map tiles and drawings it kept to draw faster. They are made or downloaded again when needed."
            ));
        }
    }
}

/// Whether `fix` replaces the shown position: not when it is older, nor when it is much less
/// accurate and the shown one is recent. Android compares its monotonic time, which a change to
/// the wall clock doesn't move. iOS has only the fix's UTC timestamp: a fix a little behind the
/// shown one is a late one and is dropped, while one further behind than the hold means the clock
/// was set back, and it is taken rather than freezing the position until the clock catches up.
fn replaces_live_position(current: rustgis_engine::platform::Fix, fix: rustgis_engine::platform::Fix) -> bool {
    use std::time::Duration;
    const HOLD: Duration = Duration::from_secs(5);

    let age = match (current.elapsed_realtime_nanos, fix.elapsed_realtime_nanos) {
        (Some(current), Some(new)) => match new.checked_sub(current) {
            Some(age) => Duration::from_nanos(age),
            None => return false,
        },
        (None, None) => match current.time.zip(fix.time) {
            Some((current, new)) if new >= current => Duration::from_millis(new.abs_diff(current)),
            Some((current, new)) => return Duration::from_millis(new.abs_diff(current)) >= HOLD,
            None => return true,
        },
        _ => return true,
    };
    // At the usual one fix per second this bridges a brief GPS dropout. After five seconds a
    // walking crew may already be outside the old fix's accuracy radius.
    if age >= HOLD {
        return true;
    }
    // Held back only when much worse (a network fix after a GPS one), so the usual jitter of a
    // few metres in GPS accuracy still moves the marker with every fix.
    let shown = current.accuracy.unwrap_or(f64::INFINITY);
    fix.accuracy.unwrap_or(f64::INFINITY) <= shown * 2.0
}

/// Runs when a desktop save, folder or plain-open picker answers; `None` is cancellation.
#[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
type PathThen = Box<dyn FnOnce(&mut RustGisApp, Option<String>) -> Result<Value, String>>;

pub struct RustGisApp {
    pub session: Session,
    pub(crate) boxes: boxedit::State,
    pub(crate) circles: circleedit::State,
    pub(crate) conversion: shapeconvert::State,
    pub(crate) annotation: annotation::State,
    pub ui: UiState,
    pub map: mapview::MapView,
    pub dialogs: dialogs::Dialogs,
    /// The Query tab's preview and the last UI pass that requested it.
    definition_query_count: Option<(u64, matchcount::Count)>,
    pub gp: panes::GpForm,
    /// While a command runs whose file is offered as a download ([`Self::run_offering`]): what is
    /// said once the host takes it.
    offering: Option<String>,
    /// The most bytes [`Self::run_offering`] takes, for a test to reach.
    #[cfg(test)]
    pub(crate) offer_most: Option<usize>,
    pub table: table::TableState,
    pub layout: layoutview::LayoutView,
    /// The text graphic the Format pane edits (#516).
    pub(crate) graphic_format: graphicformat::GraphicFormat,
    pub forms: editpanes::Forms,
    pub workflow: analysispane::Workflow,
    /// An export writing its file on its own thread (see [`exportjob`]).
    #[cfg(not(target_arch = "wasm32"))]
    export_job: Option<exportjob::ExportJob>,
    /// Completed STAC downloads whose mosaics wait for their map or the raster-workflow slot.
    #[cfg(not(target_arch = "wasm32"))]
    pending_mosaics: Vec<exportjob::PendingMosaic>,
    /// Add Data's and Load All's reads on their own thread, and those waiting (see [`readjob`]).
    #[cfg(not(target_arch = "wasm32"))]
    reads: readjob::Reads,
    #[cfg(any(target_arch = "wasm32", test))]
    surface_reads: surfaceui::State,
    /// Add Data and Load All Features read on a thread of their own (the desktop app; see
    /// [`readjob`]). Off, as for tests and the examples, they read as the command runs.
    pub reads_off_frame: bool,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    probe_background_dispatch: bool,
    /// What another shell draws around the map in place of the ribbon, the panes and the status
    /// bar (the touch interface, `rustgis-ui-touch`). `None` is the desktop interface. Dialogs
    /// and the Project menu's page are drawn either way.
    pub chrome: Option<Chrome>,
    /// The touch interface a phone's shell offers (`rustgis-ui-touch`), kept while the desktop
    /// interface is in its place so `ui.touchInterface` can bring it back. `None` elsewhere.
    pub touch: Option<Chrome>,
    /// How the app's last run ended, as its shell said at start, for Report a Problem: not
    /// reported where the shell doesn't keep track.
    pub last_run: rustgis_engine::problem_report::LastRun,
    /// Whether the user wants the device's position shown: a shell that can report one (a
    /// phone's) starts and stops its positioning by this, and fills in [`RustGisApp::position`].
    pub locate: bool,
    /// The selected live fix for the marker and capture cross, if positioning is on and a fix
    /// has arrived.
    pub position: Option<rustgis_engine::platform::Fix>,
    /// Every fix the shell reported since an interface last took them, in arrival order (at most
    /// [`FIXES_KEPT`]). A track or average needs each, including those that arrived together after
    /// the app was out of sight.
    pub fixes: std::collections::VecDeque<rustgis_engine::platform::Fix>,
    /// Whether the interface wants positions while the app is out of sight too (a track being
    /// recorded): a phone's shell keeps them coming then, with the notice its system requires.
    pub keep_locating: bool,
    /// Photos the camera took ([`Services::take_photo`]), by where they were written, until an
    /// interface takes them.
    pub photos: Vec<std::path::PathBuf>,
    /// What the system's text fields sent back ([`Services::enter_text`]), oldest first, until
    /// an interface takes it.
    pub typed: Vec<rustgis_engine::platform::Typed>,
    /// How many positions were dropped from [`RustGisApp::fixes`] past [`FIXES_KEPT`] since an
    /// interface last took them: the interface says so when a track or an average missed them.
    pub fixes_dropped: usize,
    /// Whether [`RustGisApp::release_memory`] has said so, which it does once.
    said_low_memory: bool,
    /// Watches linked local files for changes made outside RustGIS and offers Reload Data
    /// (the desktop app; see [`diskwatch`]). Off for tests, unless one turns it on (as `ui_shot`'s
    /// `watchFiles` does).
    #[cfg(not(target_arch = "wasm32"))]
    pub watch_files: bool,
    #[cfg(not(target_arch = "wasm32"))]
    diskwatch: diskwatch::Watch,
    /// Which layers hold edits their file lacks, for the Layers pane.
    #[cfg(not(target_arch = "wasm32"))]
    syncmark: syncmark::Marks,
    /// Model Designer's view: the model on its canvas.
    pub mb: modeldesigner::ModelDesigner,
    pub ws: workspacepanes::WorkspaceState,
    /// The time slider bar.
    pub time: timebar::TimeBarState,
    /// The Plugin Manager and plugin downloads.
    pub plugins: pluginsui::PluginsState,
    /// The Extensions window and the saved extension choices (#1752).
    pub extensions: extensionsui::ExtensionsState,
    /// Help › Check for Updates.
    pub update: update::UpdateState,
    pub reports: reportpane::ReportState,
    pub docs: docpanes::DocState,
    /// The AI Assistant's conversation and settings.
    pub assistant: assistant::AssistantState,
    /// "Let your Agents Control RustGIS" (desktop).
    #[cfg(not(target_arch = "wasm32"))]
    pub connect: connectui::ConnectState,
    fonts_frames: u32,
    /// When this frame's `logic` began, for the double-click delay `ui` sets when it ends.
    frame_start: Option<web_time::Instant>,
    /// What held this thread past a limit, when the app turned the warning on (#1562).
    holds: holdwatch::HoldWatch,
    applied_theme: Option<(String, bool)>,
    /// A fresh startup project created before the window reported the system theme.
    startup_theme_project: Option<(u64, u64)>,
    /// The themes the app can offer: built in, then the ones in the user's themes folder.
    pub themes: Vec<theme::Theme>,
    /// The theme files that did not load, with the reason.
    pub theme_errors: Vec<String>,
    /// What the reader changed in the loaded theme files, as the menu lists it.
    pub theme_notes: Vec<String>,
    themes_stamp: u64,
    /// Changes on every folder read, including explicit reloads with unchanged metadata.
    themes_revision: u64,
    themes_checked: f64,

    sent_title: String,
    pub quit_requested: bool,
    /// Hosted inside an untrusted web frame (`?embed`): project imports stay peer-contained.
    pub embedded: bool,
    logo: Option<egui::TextureHandle>,
    pub services: Services,
    /// Autosave's interval, its last copy, and the copy an earlier run left (#873).
    pub(crate) autosave: autosave::AutosaveState,
    /// The question asked before unsaved changes are discarded, and a quit the user agreed to.
    pub(crate) save_prompt: saveprompt::SavePromptState,
    /// The MCP relay for `rustgis-cli mcp --attach`: a loopback listener on the session this app
    /// already has open, started by the `ui.mcpRelay` command and off until then.
    #[cfg(not(target_arch = "wasm32"))]
    pub relay: Option<rustgis_assistant::relay::Relay>,
    /// The file bridge for agents that can't use MCP: on while agents are turned on, with or
    /// without the relay ([`connectui`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub file_bridge: Option<rustgis_assistant::filebridge::FileBridge>,
    /// A screen snapshot an agent attached through the relay asked for, while it is captured.
    #[cfg(not(target_arch = "wasm32"))]
    relay_shot: Option<relayshot::Shot>,
    /// Where the relay snapshot's window screenshot lands.
    #[cfg(not(target_arch = "wasm32"))]
    relay_arrived: relayshot::Arrived,
    /// The frame's context, retained for native relay wakes and browser surface-read completion.
    frame_ctx: Option<egui::Context>,
    /// Continuations of desktop save/folder/plain-open dialogs in flight, by request id.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    path_thens: std::collections::HashMap<u64, PathThen>,
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    next_path_then: u64,
    /// Counts Export Orbit picker requests so a stale answer cannot clear a newer one's state.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "the browser has no system file picker"))]
    orbit_request_next: u64,
    /// Counts Export Features/Table picker requests so a stale answer cannot clear a newer one's state.
    export_request_next: u64,
    /// Live Symbology class-colour picker drag preview (#314, #889), held on the app so external
    /// commands (MCP relay, plugins, file bridge, `run`) never capture an uncommitted preview in
    /// undo history and map switches clean up the preview in its originating map.
    pub(crate) class_color_drag: Option<panes::ClassColorDrag>,
    /// The Labeling pane's and ribbon's label colour drag, held like `class_color_drag` (#4241).
    pub(crate) label_color_drag: Option<labelpane::ColorDrag>,
    /// The ribbon's label size drag, held like `class_color_drag` (#4241).
    pub(crate) label_size_drag: Option<ribbon::LabelSizeDrag>,
    /// Set when `ui.mcpRelay` started the relay before the first frame, where there is no context
    /// to give its wake callback yet: `logic` installs the wake as soon as a context exists.
    #[cfg(not(target_arch = "wasm32"))]
    relay_wake_pending: bool,
    /// Whether session plugins' programs ask for a repaint when they send a line.
    #[cfg(not(target_arch = "wasm32"))]
    plugin_wake_set: bool,
    /// Extra font faces installed with the interface fonts: (name, face, script). The current
    /// language's face comes right after the interface font (before it for Arabic script), so its
    /// glyph shapes win; the others are last-resort fallbacks. Faces are shared, so reinstalling
    /// copies nothing.
    extra_fonts: Vec<(String, std::sync::Arc<egui::FontData>, Option<rustgis_engine::render::fonts::ScriptFont>)>,
    /// The script whose face was put first at the last font install.
    installed_region: Option<rustgis_engine::render::fonts::ScriptFont>,
    fonts_dirty: bool,
    fonts_requested: Vec<String>,
    /// Downloads that failed; cleared when a language is picked, which retries them.
    fonts_failed: Vec<String>,
    /// Fallbacks asked for by data/widget text, independent of the interface language.
    fonts_for_data: Vec<rustgis_engine::render::fonts::ScriptFont>,
    /// Non-CJK misses already handled with the current font stack; suppress repeated wakes.
    other_scripts_handled: Vec<rustgis_engine::render::fonts::ScriptFont>,
    /// CJK scripts `ensure_data_cjk_font` has dealt with: a face asked for, or none to be had said.
    cjk_scripts_handled: Vec<rustgis_engine::render::fonts::CjkScript>,
    /// CJK scripts whose characters the downloaded face lacks, said once each.
    cjk_lacking_said: Vec<rustgis_engine::render::fonts::CjkScript>,
    /// Fonts were installed this frame: `set_fonts` only takes effect on the next one.
    fonts_pending: bool,
    /// Whether the installed font families were indexed by a frame (see `families::warm_up`).
    label_fonts_indexed: bool,
    /// The language the interface is drawn in. It trails the chosen one until a font for its
    /// script is active, so switching to Chinese never draws a frame of missing-glyph boxes.
    shown_lang: i18n::Lang,
    /// Coverage of the last chosen catalog in the active font stack. Cleared when fonts change
    /// or a language is picked again, so checking thousands of letters is never a per-frame loop.
    language_coverage: Option<(i18n::Lang, bool)>,
    /// Bounded CJK font-scan summary held until the selected interface language is active (or
    /// known to lack font coverage), so the notice is translated into the active UI language.
    pending_cjk_scan_notice: Option<rustgis_engine::render::fonts::CjkRootScanSummary>,
    /// Whether the UI has already reconciled a completed background Linux CJK folder scan.
    cjk_roots_applied: bool,
    /// Whether `add_cjk_fallback` missed while an async Linux CJK folder scan was in flight and
    /// should retry once that scan finishes.
    cjk_fallback_deferred: bool,
    #[cfg(test)]
    test_cjk_roots_state: Option<(bool, bool)>,
    /// The project path last seen, so a change (whoever opened or saved it) updates Last Project.
    seen_project: Option<std::path::PathBuf>,
}

/// Says how many features Calculate Geometry wrote, as it ran here or once it lands (#4568).
fn geometry_said(app: &mut RustGisApp, landed: Landed) {
    let Landed::Ran(Ok(v)) = landed else { return };
    app.session.notify(i18n::fmt("Calculated {rows} features", &[("rows", &v["rows"].to_string())]), false);
}

/// Says what `source.syncState` found, once its check lands: whether the layer and its file are
/// in step, and which parts of the file changed. A check that failed was said already.
#[cfg(not(target_arch = "wasm32"))]
fn sync_state_said(app: &mut RustGisApp, landed: Landed) {
    let Landed::Ran(Ok(v)) = landed else { return };
    let layer = v.get("layer").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok());
    let layer = layer.and_then(|id| app.session.map().layer(id)).map(|l| l.name.clone()).unwrap_or_default();
    let path = v.get("path").and_then(Value::as_str).unwrap_or_default();
    let file = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).to_string();
    let parts: Vec<&str> = v.get("changed").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let parts = parts.join(", ");
    let args = [("layer", layer.as_str()), ("file", file.as_str()), ("parts", parts.as_str())];
    let text = match v.get("state").and_then(Value::as_str) {
        Some("inSync") => i18n::fmt("{layer} is in step with {file}", &args),
        Some("edited") => i18n::fmt("{layer} was edited since it was read from {file}", &args),
        Some("sourceChanged") => i18n::fmt("{file} changed since {layer} was read from it ({parts})", &args),
        _ => i18n::fmt("{layer} was edited, and {file} changed, since the layer was read from it ({parts})", &args),
    };
    app.session.notify(text, false);
}

#[cfg(not(target_arch = "wasm32"))]
fn label_report_said(app: &mut RustGisApp, landed: Landed) {
    let Landed::Ran(Ok(v)) = landed else { return };
    let layers = v.get("layers").and_then(Value::as_array);
    let (mut placed, mut unplaced, mut moved) = (0u64, 0u64, 0u64);
    for entry in layers.into_iter().flatten() {
        placed = placed.saturating_add(entry.get("placed").and_then(Value::as_u64).unwrap_or(0));
        unplaced = unplaced.saturating_add(entry.get("unplaced").and_then(Value::as_u64).unwrap_or(0));
        moved = moved.saturating_add(entry.get("moved").and_then(Value::as_u64).unwrap_or(0));
    }
    let text = if placed == 0 && unplaced == 0 {
        tl!("Label Report: no labels placed or unplaced").to_string()
    } else if moved > 0 {
        i18n::fmt(
            "Label Report: {placed} placed ({moved} moved), {unplaced} unplaced",
            &[("placed", &placed.to_string()), ("moved", &moved.to_string()), ("unplaced", &unplaced.to_string())],
        )
    } else {
        i18n::fmt(
            "Label Report: {placed} placed, {unplaced} unplaced",
            &[("placed", &placed.to_string()), ("unplaced", &unplaced.to_string())],
        )
    };
    app.session.notify(text, false);
}

impl RustGisApp {
    /// The layer to export: `layer` (an id or name, as commands take it; the dialog's is checked
    /// against its `instance`, so a reused id isn't taken for it), else the active layer.
    fn export_target(&self, p: &Value) -> Result<u32, String> {
        let gone = || tl!("the layer Export Features was opened on is gone").to_string();
        match p.get("layer") {
            None | Some(Value::Null) => {
                return self.session.active_layer.ok_or_else(|| tl!("select a layer in the Layers pane first").to_string());
            }
            Some(Value::Number(_) | Value::String(_)) => {}
            // Not taken for the active layer: with replaceTable that would overwrite a table.
            Some(other) => {
                return Err(crate::i18n::fmt(
                    "\"layer\" must be a layer's id or name, not {value}",
                    &[("value", &crate::theme::clip(&other.to_string()))],
                ));
            }
        }
        let id = self.session.layer_id(p)?;
        let l = self.session.map().layer(id).ok_or_else(gone)?;
        match p.get("instance") {
            None | Some(Value::Null) => Ok(id),
            Some(v) => match v.as_u64() {
                Some(instance) if instance == l.instance_id() => Ok(id),
                Some(_) => Err(gone()),
                None => Err(crate::i18n::fmt("\"instance\" must be a layer's instance number, not {value}", &[("value", &v.to_string())])),
            },
        }
    }

    /// The file name Export Features and Export Table (`table`) suggest for layer or table `id`.
    fn export_file_name(&self, id: u32, ext: &str, table: bool, annotation: bool) -> Result<String, String> {
        if !table {
            return annotation::export_name(self, id, ext, annotation);
        }
        Ok(self.session.project.table(id).map(|t| format!("{}.{ext}", t.dataset.name)).unwrap_or_default())
    }

    /// The standalone table `ui.exportTable` acts on: the one `p` names, refused when it no longer
    /// has the contents `"instance"` names (those Export Table was opened on), else the one in the
    /// attribute table.
    fn export_table_target(&self, p: &Value) -> Result<u32, String> {
        let gone = || tl!("the table Export Table was opened on is gone").to_string();
        if p.get("table").is_none_or(Value::is_null) {
            return self
                .session
                .table_standalone
                .filter(|&id| self.session.project.table(id).is_some())
                .ok_or_else(|| tl!("open a standalone table first").to_string());
        }
        let i = self.session.table_index(p)?;
        let t = self.session.project.tables.get(i).ok_or_else(gone)?;
        match p.get("instance") {
            None | Some(Value::Null) => Ok(t.id),
            Some(v) => match v.as_u64() {
                Some(instance) if instance == t.instance_id() => Ok(t.id),
                Some(_) => Err(gone()),
                None => Err(crate::i18n::fmt("\"instance\" must be a table's instance number, not {value}", &[("value", &v.to_string())])),
            },
        }
    }

    /// The Ctrl (⌘) shortcuts the keymap takes, as (Alt, Shift, key), the clipboard's left out:
    /// in a browser, what the web app keeps from the browser's own shortcuts (⌘D bookmarking
    /// the page, ⌘Y opening its history, ⌘= zooming it), as design tools in the browser do.
    /// While Command Search is open, ⌘1 … ⌘9 and ⌘0 too: they run its rows, not switch tabs.
    pub fn command_keys(&self) -> Vec<(bool, bool, egui::Key)> {
        let mut keys: Vec<(bool, bool, egui::Key)> = self
            .ui
            .keymap
            .bindings
            .iter()
            .map(|b| b.chord)
            .filter(|c| c.command && !keymap::is_clipboard(*c))
            .map(|c| (c.alt, c.shift, c.key))
            .collect();
        if self.ui.command_search.is_some() {
            keys.extend(chrome::NUMBER_KEYS.iter().map(|&key| (false, false, key)));
        }
        keys.sort_by_key(|k| (k.0, k.1, k.2 as u32));
        keys.dedup();
        keys
    }

    /// The chords the Script box and its find bar take now, none while neither has the focus: with
    /// [`Self::command_keys`], what the web app keeps from the browser's own shortcuts.
    pub fn script_find_keys(&self, ctx: &egui::Context) -> FindChords {
        scriptfind::browser_keys(ctx, &self.workflow.script_find)
    }

    /// The keyboard shortcuts of a command run without parameters, in the keymap's order, for a
    /// native menu to show (the macOS menu bar).
    pub fn shortcuts_of(&self, command: &str) -> Vec<egui::KeyboardShortcut> {
        self.ui.keymap.keys_for(command, &Value::Null).map(|c| egui::KeyboardShortcut::new(c.modifiers(), c.key)).collect()
    }

    /// The command a keyboard shortcut runs, if the keymap gives it one.
    pub fn shortcut_command(&self, shortcut: egui::KeyboardShortcut) -> Option<String> {
        let m = shortcut.modifiers;
        // A chord has no Ctrl apart from ⌘ (the Mac's Ctrl isn't one): ⌃T isn't the bare T.
        if m.ctrl && !m.command {
            return None;
        }
        let chord = keymap::Chord { command: m.command || m.mac_cmd, alt: m.alt, shift: m.shift, key: shortcut.logical_key };
        self.ui.keymap.command_for(chord).map(|b| b.command.clone())
    }

    /// Whether the keyboard shortcut editor is waiting for a key combination to record.
    pub fn capturing_shortcut(&self) -> bool {
        self.ui.shortcut_editor.capturing()
    }

    /// Whether a command exists and can run now: what the ribbon greys out.
    pub fn command_enabled(&self, command: &str) -> bool {
        widgets::enabled(self, command)
    }

    /// Whether `command` belongs to an extension that is off, so that a menu offering it leaves
    /// it out.
    pub fn command_hidden(&self, command: &str) -> bool {
        extensionsui::hidden(self, command)
    }

    /// A fingerprint of the keymap's key combinations and what they run: cheap to take every
    /// frame (no allocation), it changes when a shortcut is added, removed or rebound (to
    /// another key or another command), Command Search opens or closes, or an extension is
    /// turned on or off, so a caller can rebuild [`RustGisApp::command_keys`], or a menu, only
    /// then.
    pub fn shortcuts_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for b in &self.ui.keymap.bindings {
            b.chord.hash(&mut h);
            // And what it runs: a key rebound to another command changes it too.
            b.command.hash(&mut h);
            if !b.params.is_null() {
                // Written straight into the hash: no allocation.
                struct Feed<'a>(&'a mut std::collections::hash_map::DefaultHasher);
                impl std::io::Write for Feed<'_> {
                    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                        self.0.write(buf);
                        Ok(buf.len())
                    }
                    fn flush(&mut self) -> std::io::Result<()> {
                        Ok(())
                    }
                }
                let _ = serde_json::to_writer(Feed(&mut h), &b.params);
            }
        }
        self.ui.keymap.bindings.len().hash(&mut h);
        // Command Search takes the number keys while it is open.
        self.ui.command_search.is_some().hash(&mut h);
        for e in rustgis_engine::extensions::ALL {
            self.session.extensions().is_on(e.id).hash(&mut h);
        }
        h.finish()
    }

    /// Whether a browser key press (its `key` and `code`, Ctrl or ⌘ held, Alt, Shift) is one of
    /// [`RustGisApp::command_keys`]: as egui matches a shortcut, an extra Alt or Shift doesn't
    /// stop it (⌘+ is ⌘⇧= on most keyboards).
    pub fn takes_browser_key(keys: &[(bool, bool, egui::Key)], key: &str, code: &str, command: bool, alt: bool, shift: bool) -> bool {
        command
            && keymap::browser_key(key, code).is_some_and(|k| keys.iter().any(|&(a, s, bound)| bound == k && (!a || alt) && (!s || shift)))
    }

    /// egui's wgpu render state from the host (`frame.wgpu_render_state()`), feeding the GPU
    /// map backend. Cheap to call every frame: the state is Arc-backed.
    pub fn set_render_state(&mut self, rs: Option<egui_wgpu::RenderState>) {
        self.map.set_render_state(rs);
    }

    /// The app around `session`, with no platform hooks (see [`Self::with_services`]).
    pub fn new(session: Session) -> Self {
        // The installed fonts a label can be drawn in, indexed while the app starts.
        rustgis_engine::render::families::warm_up();
        let mut s = session;
        // A time slider move doesn't wait for a Zarr step to be read (#1291 step 3).
        s.zarr_off_frame = cfg!(not(target_arch = "wasm32"));
        s.vector_area_off_frame = true;
        // It draws the map, so an export leaves the map's label lock alone (#5115).
        s.live_view = true;
        // This front end has the Download Datum Grids setting, so a note about a missing grid can
        // point to it.
        s.offers_grid_downloads = true;
        rustgis_engine::claim_ui_cjk_scan_notice();
        if s.active_layer.is_none() {
            s.active_layer = s.map().layers.first().map(|l| l.id);
        }
        // The favourite arrangement counts as saved until a command changes it, so one never set
        // isn't written to the preferences.
        let ui = UiState {
            keymap: keymap::Keymap::new(&s.registry),
            layout_favourite_saved: s.layout_favourite.clone(),
            layout_arrangements_saved: s.layout_arrangements.clone(),
            relief_presets_saved: s.relief_presets.clone(),
            relief_presets_unread_saved: s.relief_presets_unread.clone(),
            // The project open now: reads registered before the first frame are for it.
            reads_opened: s.opened,
            ..UiState::default()
        };
        RustGisApp {
            session: s,
            boxes: boxedit::State::default(),
            circles: circleedit::State::default(),
            conversion: shapeconvert::State::default(),
            annotation: annotation::State::default(),
            ui,
            map: mapview::MapView::default(),
            dialogs: dialogs::Dialogs::default(),
            definition_query_count: None,
            gp: panes::GpForm::default(),
            offering: None,
            #[cfg(test)]
            offer_most: None,
            table: table::TableState::default(),
            layout: layoutview::LayoutView::default(),
            graphic_format: graphicformat::GraphicFormat::default(),
            forms: editpanes::Forms { distance_units: "Meters".into(), ..editpanes::Forms::default() },
            workflow: analysispane::Workflow::default(),
            #[cfg(not(target_arch = "wasm32"))]
            export_job: None,
            #[cfg(not(target_arch = "wasm32"))]
            pending_mosaics: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            reads: readjob::Reads::default(),
            #[cfg(any(target_arch = "wasm32", test))]
            surface_reads: surfaceui::State::default(),
            reads_off_frame: false,
            #[cfg(all(test, not(target_arch = "wasm32")))]
            probe_background_dispatch: false,
            chrome: None,
            touch: None,
            last_run: rustgis_engine::problem_report::LastRun::NotReported,
            locate: false,
            position: None,
            fixes: std::collections::VecDeque::new(),
            keep_locating: false,
            photos: Vec::new(),
            typed: Vec::new(),
            fixes_dropped: 0,
            said_low_memory: false,
            #[cfg(not(target_arch = "wasm32"))]
            watch_files: false,
            #[cfg(not(target_arch = "wasm32"))]
            diskwatch: diskwatch::Watch::default(),
            #[cfg(not(target_arch = "wasm32"))]
            syncmark: syncmark::Marks::default(),
            mb: modeldesigner::ModelDesigner::default(),
            ws: workspacepanes::WorkspaceState::default(),
            time: timebar::TimeBarState::default(),
            plugins: pluginsui::PluginsState::default(),
            extensions: extensionsui::ExtensionsState::default(),
            update: update::UpdateState::default(),
            reports: reportpane::ReportState::default(),
            docs: docpanes::DocState::default(),
            assistant: assistant::AssistantState::default(),
            fonts_frames: 0,
            frame_start: None,
            holds: holdwatch::HoldWatch::default(),
            applied_theme: None,
            startup_theme_project: None,
            themes: theme::Theme::builtin(),
            theme_errors: Vec::new(),
            theme_notes: Vec::new(),
            themes_stamp: 0,
            themes_revision: 0,
            themes_checked: 0.0,

            sent_title: String::new(),
            quit_requested: false,
            embedded: false,
            logo: None,
            services: Services::default(),
            #[cfg(not(target_arch = "wasm32"))]
            relay: None,
            #[cfg(not(target_arch = "wasm32"))]
            file_bridge: None,
            #[cfg(not(target_arch = "wasm32"))]
            relay_shot: None,
            #[cfg(not(target_arch = "wasm32"))]
            relay_arrived: relayshot::Arrived::default(),
            #[cfg(not(target_arch = "wasm32"))]
            connect: Default::default(),
            frame_ctx: None,
            #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
            path_thens: std::collections::HashMap::new(),
            #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
            next_path_then: 1,
            orbit_request_next: 1,
            export_request_next: 1,
            class_color_drag: None,
            label_color_drag: None,
            label_size_drag: None,
            #[cfg(not(target_arch = "wasm32"))]
            relay_wake_pending: false,
            #[cfg(not(target_arch = "wasm32"))]
            plugin_wake_set: false,
            extra_fonts: Vec::new(),
            installed_region: None,
            fonts_dirty: false,
            fonts_requested: Vec::new(),
            fonts_failed: Vec::new(),
            fonts_for_data: Vec::new(),
            other_scripts_handled: Vec::new(),
            cjk_scripts_handled: Vec::new(),
            cjk_lacking_said: Vec::new(),
            fonts_pending: false,
            label_fonts_indexed: false,
            shown_lang: i18n::Lang::EN,
            language_coverage: None,
            pending_cjk_scan_notice: None,
            cjk_roots_applied: rustgis_engine::render::fonts::cjk_roots_ready(),
            cjk_fallback_deferred: false,
            #[cfg(test)]
            test_cjk_roots_state: None,
            seen_project: None,
            autosave: Default::default(),
            save_prompt: Default::default(),
        }
    }

    /// Installs the shell's platform hooks and reads what they keep: preferences, saved
    /// connections and the recovery copy an earlier run left.
    pub fn with_services(mut self, services: Services) -> Self {
        // Saved database passwords, S3 keys and the remembered Earthdata Login token use the same
        // store, installed before prefs.
        self.session.database_logins.set_store(services.secrets.clone());
        rustgis_engine::render::rustgis_tiles::earthdata::set_secret_store(services.secrets.clone());
        rustgis_engine::render::rustgis_tiles::copernicus::set_secret_store(services.secrets.clone());
        self.services = services;
        sourcespane::load_connections(&mut self);
        autosave::load(&mut self);
        if let Some(lang) = self.services.load_pref.as_ref().and_then(|load| load("language")) {
            self.ui.language = lang;
        }
        // Theme readers and startup notices keep translated text, so select the language before reading.
        i18n::set_current(self.chosen_lang());
        shortcutui::load(&mut self);
        // After the language, so a notice about the saved value is in it.
        threadsui::load(&mut self);
        readbudgetui::load(&mut self, readbudgetui::OnMissing::Keep);
        pointscaleui::load(&mut self);
        scalelistui::load(&mut self);
        // A stored value that is neither `auto` nor a known worldview means `auto`; `china`, as
        // earlier versions saved it, is China's view. One this version doesn't know (from a newer
        // RustGIS) is said, and stays saved until another is chosen.
        let load = |key: &str| self.services.load_pref.as_ref().and_then(|load| load(key)).map(|v| v.trim().to_ascii_lowercase());
        let (stored, stored_detail) = (load("worldview"), load("worldview_detail"));
        if let Some(code) = stored.filter(|c| c != i18n::AUTO) {
            match rustgis_engine::sample::Worldview::from_code(&code) {
                Some(w) => self.ui.worldview = w.code().to_string(),
                None => self.session.notify(
                    i18n::fmt(
                        "The saved worldview '{code}' isn't one this version knows, so it is ignored until you choose one",
                        &[("code", &code)],
                    ),
                    false,
                ),
            }
        }
        if let Some(code) = stored_detail {
            match rustgis_engine::sample::Detail::from_code(&code) {
                Some(d) => self.ui.worldview_detail = d.code().to_string(),
                None => self.session.notify(
                    i18n::fmt(
                        "The saved worldview detail '{code}' isn't one this version knows; simplified borders are used",
                        &[("code", &code)],
                    ),
                    false,
                ),
            }
        }
        self.apply_worldview();
        self.ui.start_with =
            self.services.load_pref.as_ref().and_then(|load| load("start_project")).map_or(StartWith::Sample, |v| StartWith::from_pref(&v));
        // A shell without file paths (the web app) can't open a file at start.
        if self.ui.start_with.opens_a_file() && !self.opens_files() {
            self.ui.start_with = StartWith::Sample;
        }
        self.ui.last_project = self.services.load_pref.as_ref().and_then(|load| load("last_project")).filter(|p| !p.trim().is_empty());
        self.ui.recent_projects = self
            .services
            .load_pref
            .as_ref()
            .and_then(|load| load(backstage::RECENT_PREF))
            .map(|v| backstage::projects_from_pref(&v))
            .unwrap_or_default();
        self.ui.ask_layers = self.services.load_pref.as_ref().and_then(|load| load("ask_file_layers")).is_none_or(|v| v != "off");
        self.ui.ask_packages_folder =
            self.services.load_pref.as_ref().and_then(|load| load("ask_packages_folder")).is_some_and(|v| v == "on");
        self.ui.download_grids = self.services.load_pref.as_ref().and_then(|load| load("download_datum_grids")).is_some_and(|v| v == "on");
        rustgis_engine::grids::set_enabled(self.ui.download_grids);
        self.ui.sharp_tiles = self.services.load_pref.as_ref().and_then(|load| load("sharp_tiles")).is_none_or(|v| v != "off");
        rustgis_engine::render::rustgis_tiles::template::set_sharp(self.ui.sharp_tiles);
        // A stored projection this version can't use means Web Mercator.
        if let Some(code) = self.services.load_pref.as_ref().and_then(|load| load("start_projection"))
            && let Ok(p) = rustgis_engine::map::Projection::from_code(&code)
        {
            self.ui.start_projection = p.code();
        }
        self.ui.start_extent = self.services.load_pref.as_ref().and_then(|load| load("start_extent")).and_then(|v| parse_extent(&v));
        self.ui.recent_crs = self
            .services
            .load_pref
            .as_ref()
            .and_then(|load| load(crspicker::RECENT_PREF))
            .map(|v| crspicker::from_pref(&v))
            .unwrap_or_default();
        self.ui.favorite_crs = self
            .services
            .load_pref
            .as_ref()
            .and_then(|load| load(crsexplorer::FAVORITES_PREF))
            .map(|v| crspicker::from_pref(&v))
            .unwrap_or_default();
        // The parts of the main window that were in windows of their own, and where.
        let detached = self.services.load_pref.as_ref().and_then(|load| load(detach::PREF));
        detach::restore(&mut self, detached.as_deref());
        // How new single-band rasters are drawn (Save as Default in the raster Symbology pane).
        if let Some(d) = self.services.load_pref.as_ref().and_then(|load| load(RASTER_DEFAULTS_PREF))
            && let Ok(d) = serde_json::from_str::<rustgis_engine::map::RasterDefaults>(&d)
        {
            // Said when past its ranges, at each start: the preference is kept as it was saved (a
            // newer version may take it) until a default is chosen.
            rustgis_engine::cmd::raster::use_default_style(&mut self.session, d);
        }
        self.ui.raster_defaults_saved = self.session.raster_defaults_chosen;
        // The arrangements saved by name, before the favourite, which may name one; those this
        // version can't use are said, and kept as they are with the preference. Text that isn't a
        // list of them is said and never saved over: arrangements saved then last the session.
        if let Some(text) = self.services.load_pref.as_ref().and_then(|load| load(LAYOUT_ARRANGEMENTS_PREF)) {
            match rustgis_engine::cmd::layout::read_saved_arrangements(&text) {
                Some((kept, unread)) => {
                    if !unread.is_empty() {
                        self.session.notify(
                            crate::i18n::fmt(
                                "Saved arrangements of publication layouts left out: {count} (not usable by this version, a second name for one kept, or past the limit of 20). They are kept with the preferences.",
                                &[("count", &unread.len().to_string())],
                            ),
                            false,
                        );
                    }
                    (self.session.layout_arrangements, self.ui.layout_arrangements_unread) = (kept, unread);
                }
                None => {
                    self.ui.layout_arrangements_unreadable = true;
                    self.session.notify(
                        tl!("The saved arrangements of publication layouts can't be read: they are left as they are, and arrangements saved now last only until the app closes.").to_string(),
                        false,
                    );
                }
            }
        }
        self.ui.layout_arrangements_saved = self.session.layout_arrangements.clone();
        // The relief presets saved by name (#3150): those this version can't use are said, and kept
        // as they are with the preference; text that isn't a list of them is never saved over.
        if let Some(text) = self.services.load_pref.as_ref().and_then(|load| load(RELIEF_PRESETS_PREF)) {
            match rustgis_engine::cmd::relief_presets::read_saved(&text) {
                Some((kept, unread)) => {
                    if !unread.is_empty() {
                        self.session.notify(
                            crate::i18n::fmt(
                                "Saved relief presets left out: {count} (not usable by this version, a second name for one kept, or past the limit of 50). They are kept with the preferences.",
                                &[("count", &unread.len().to_string())],
                            ),
                            false,
                        );
                    }
                    (self.session.relief_presets, self.session.relief_presets_unread) = (kept, unread);
                }
                None => {
                    self.ui.relief_presets_unreadable = true;
                    self.session.notify(
                        tl!("The saved relief presets can't be read: they are left as they are, and presets saved now last only until the app closes.").to_string(),
                        false,
                    );
                }
            }
        }
        self.ui.relief_presets_saved = self.session.relief_presets.clone();
        self.ui.relief_presets_unread_saved = self.session.relief_presets_unread.clone();
        // The favourite arrangement of publication layouts; one no longer valid is passed over,
        // said, and classic used.
        if let Some(text) = self.services.load_pref.as_ref().and_then(|load| load(LAYOUT_FAVOURITE_PREF)) {
            let saved = &self.session.layout_arrangements;
            let read = serde_json::from_str::<Value>(&text)
                .map_err(|e| e.to_string())
                .and_then(|v| rustgis_engine::cmd::layout::parse_arrangement(&v, saved).map(|_| v));
            match read {
                // A saved null is the default, named.
                Ok(v) if v.is_null() => self.session.layout_favourite = Value::String("classic".into()),
                Ok(v) => self.session.layout_favourite = v,
                Err(why) => {
                    self.session.layout_favourite = Value::String("classic".into());
                    self.session.notify(
                        crate::i18n::fmt(
                            "The saved favourite arrangement of publication layouts can't be used ({why}), so \"classic\" is used.",
                            &[("why", &why)],
                        ),
                        false,
                    );
                }
            }
        }
        self.ui.layout_favourite_saved = self.session.layout_favourite.clone();
        self.forms.distance_units = self
            .services
            .load_pref
            .as_ref()
            .and_then(|load| load(editpanes::DISTANCE_UNITS_PREF))
            .and_then(|value| {
                editpanes::DISTANCE_UNITS.iter().find(|unit| unit.eq_ignore_ascii_case(value.trim())).map(|unit| (*unit).to_owned())
            })
            .unwrap_or_else(|| "Meters".into());
        self.ui.measurement_imperial =
            self.services.load_pref.as_ref().and_then(|load| load("measurement_units")).as_deref() == Some("imperial");
        // The pointer's coordinate format; a missing one reads in the map's coordinates. One this
        // version doesn't know (a newer RustGIS may have saved it) is said and read in the map's
        // coordinates too. It stays saved until the user picks a format (`ui.coordinateFormat`).
        if let Some(code) = self.services.load_pref.as_ref().and_then(|load| load(coordreadout::PREF)) {
            match CoordReadout::from_code(&code) {
                Some(format) => self.map.coord_format = format,
                None => {
                    self.session
                        .notify(tl!("The saved coordinate format isn't known to this version, so map coordinates are shown."), false);
                }
            }
        }
        // The GPU map backend: RUSTGIS_GPU forces it on, else the saved preference. Saved off, the
        // user turned the GPU off; never saved, the map is on the CPU but the GPU isn't turned off.
        let gpu = self.services.load_pref.as_ref().and_then(|load| load("ui.map.gpu"));
        self.map.gpu_enabled = std::env::var_os("RUSTGIS_GPU").is_some() || gpu.as_deref() == Some("1");
        self.map.gpu_turned_off = !self.map.gpu_enabled && gpu.as_deref() == Some("0");
        if let Some(m) = self.services.load_pref.as_ref().and_then(|load| load("ribbon_minimized")) {
            self.ui.ribbon_minimized = m == "true";
        }
        let list = |s: Option<String>| -> Vec<String> {
            s.map(|v| v.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()).unwrap_or_default()
        };
        // take_saved_look finds a saved theme only once the folder is read.
        self.load_themes();
        self.take_saved_look();
        // Which extensions are on, before the tabs they add are looked at.
        extensionsui::load(&mut self);
        self.ui.hidden_tabs = ribbon::current_hidden_tabs(list(self.services.load_pref.as_ref().and_then(|load| load("hidden_tabs"))));
        self.ui.quick_access.clear();
        for id in list(self.services.load_pref.as_ref().and_then(|load| load("quick_access"))) {
            let id = keymap::current_id(&id).to_string();
            if !self.ui.quick_access.contains(&id) {
                self.ui.quick_access.push(id);
            }
        }
        // The browser's GeoLibre tools, loaded in an earlier visit: load them again (the runner
        // comes from the browser's cache).
        if self.services.load_pref.as_ref().and_then(|load| load("geolibre_web")).as_deref() == Some("on") {
            panes::start_geolibre_load(&mut self);
        }
        // Plugins the web app installed in earlier visits (the desktop loads its plugins folder).
        // Their fetches (the blocklist, each plugin) are this session's: a failure is recorded
        // in its Diagnostics.
        {
            let _diagnostics = self.session.diagnostics.enter();
            pluginsui::restore(&mut self);
        }
        // A GeoLibre runner located earlier (Locate… in the Tools pane).
        if let Some(path) = self.services.load_pref.as_ref().and_then(|load| load("geolibre_runner")).filter(|p| !p.is_empty())
            && let Err(e) = self.session.run("gp.setGeolibre", &json!({"path": path}))
        {
            log::warn!("{e}");
        }
        self
    }

    /// The language the interface is drawn in now (see [`Self::chosen_lang`]).
    pub fn lang(&self) -> i18n::Lang {
        self.shown_lang
    }

    /// The language picked in Settings › Language (or the system's, for `auto`).
    pub fn chosen_lang(&self) -> i18n::Lang {
        i18n::Lang::from_pref(&self.ui.language)
    }

    /// Enables cached native font downloads for an interactive shell. Hosts opt in at setup,
    /// so headless tests and embedded applications do not start network work implicitly.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_native_font_downloads(&mut self, ctx: &egui::Context) {
        fontloading::install(&mut self.services, ctx);
    }

    /// Installs the desktop's asynchronous open picker: `rfd` shows the system dialog on a worker
    /// thread, lands the chosen paths in `path_inbox`, and wakes the window to open them.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    pub fn enable_desktop_file_pickers(&mut self, ctx: &egui::Context) {
        let inbox: PathInbox = Default::default();
        self.services.path_inbox = Some(inbox.clone());
        self.services.path_picker = true;
        let kept: std::sync::Arc<std::sync::Mutex<Option<PickKept>>> = Default::default();
        let snapshot = kept.clone();
        self.services.open_options = Some(Box::new(move |ui| {
            *snapshot.lock().unwrap_or_else(|e| e.into_inner()) = Some(PickKept::of(ui));
        }));
        let repaint = ctx.clone();
        self.services.open_async = Some(Box::new(move |purpose: &str| {
            let kept = kept.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let inbox = inbox.clone();
            let ctx = repaint.clone();
            let purpose_text = purpose.to_string();
            filedialog::open_async(purpose, move |paths| {
                inbox.lock().unwrap_or_else(|e| e.into_inner()).push(PickedPaths { purpose: purpose_text, paths, kept });
                ctx.request_repaint();
            });
        }));
    }

    /// Shows the desktop's async picker for a save, folder or plain-open prompt and keeps `then`
    /// until its answer; `purpose` builds the picker purpose from its request id and prompt.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    fn ask_desktop_path(
        &mut self,
        purpose: impl FnOnce(u64, &filedialog::Prompt) -> String,
        prompt: filedialog::Prompt,
        then: PathThen,
    ) -> Result<Value, String> {
        let id = self.next_path_then;
        self.next_path_then = self.next_path_then.wrapping_add(1);
        self.path_thens.insert(id, then);
        let purpose = purpose(id, &prompt);
        if let Some(open) = &self.services.open_async {
            open(&purpose);
            return Ok(Value::Null);
        }
        // No picker installed though one was expected: answer as a cancelled picker would.
        match self.path_thens.remove(&id) {
            Some(then) => then(self, None),
            None => Ok(Value::Null),
        }
    }

    /// Asks where to save the file of the background export `command`, then starts it with `params`
    /// and that path; `then` takes what starting it answered. What it refuses without its work is
    /// refused before the person is asked, and a file chosen once the map, or what `params` name to
    /// save, is another isn't used.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn ask_export(
        &mut self,
        command: &'static str,
        mut params: Value,
        name: &str,
        (ext, label): (&str, &str),
        then: impl FnOnce(&mut RustGisApp, Result<Value, String>) -> Result<Value, String> + 'static,
    ) -> Result<Value, String> {
        params["path"] = json!(name);
        let refused = exportjob::idle(self).err();
        if let Some(e) = refused.or_else(|| rustgis_engine::cmd::exports::refusal(&self.session, command, &params)) {
            self.session.notify(e.clone(), true);
            return Err(e);
        }
        let owner = dialogs::MapOwner::of(&self.session);
        let saves = rustgis_engine::cmd::items::saves(&self.session, command, &params);
        self.ask_save(name, &[ext], label, move |app, picked| {
            let Some(path) = picked else { return Ok(Value::Null) };
            if !owner.holds(&app.session) || rustgis_engine::cmd::items::saves(&app.session, command, &params) != saves {
                stale_pick(app, tl!("the project or map"));
                return Ok(Value::Null);
            }
            params["path"] = json!(path);
            let ran = app.run(command, params);
            then(app, ran)
        })
    }

    /// Asks for a save path with the desktop's async picker, or the sync stub in tests; `then`
    /// runs with the chosen path, or `None` when cancelled.
    pub(crate) fn ask_save(
        &mut self,
        name: &str,
        exts: &[&str],
        label: &str,
        then: impl FnOnce(&mut RustGisApp, Option<String>) -> Result<Value, String> + 'static,
    ) -> Result<Value, String> {
        #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
        if self.services.path_picker {
            let prompt = filedialog::Prompt {
                title: None,
                name: Some(name.to_string()),
                exts: exts.iter().map(|ext| (*ext).to_string()).collect(),
                label: Some(label.to_string()),
            };
            return self.ask_desktop_path(filedialog::save_purpose, prompt, Box::new(then));
        }
        #[cfg(not(target_arch = "wasm32"))]
        let picked = dialogs::pick_save(name, exts, label);
        #[cfg(target_arch = "wasm32")]
        let picked = dialogs::pick_save(name, exts, label);
        then(self, picked)
    }

    /// Asks for a folder, optionally with the system dialog's title.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "the browser has no folder picker"))]
    pub(crate) fn ask_folder(
        &mut self,
        title: Option<&str>,
        then: impl FnOnce(&mut RustGisApp, Option<String>) -> Result<Value, String> + 'static,
    ) -> Result<Value, String> {
        #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
        if self.services.path_picker {
            let prompt = filedialog::Prompt { title: title.map(str::to_string), ..Default::default() };
            return self.ask_desktop_path(filedialog::folder_purpose, prompt, Box::new(then));
        }
        #[cfg(not(target_arch = "wasm32"))]
        let picked = {
            let _ = title;
            dialogs::pick_folder()
        };
        #[cfg(target_arch = "wasm32")]
        let picked = {
            let _ = title;
            dialogs::pick_folder()
        };
        then(self, picked)
    }

    /// Asks for a plain file to open (not through the purpose-routed open picker).
    pub(crate) fn ask_open_file(
        &mut self,
        title: Option<&str>,
        exts: &[&str],
        label: Option<&str>,
        then: impl FnOnce(&mut RustGisApp, Option<String>) -> Result<Value, String> + 'static,
    ) -> Result<Value, String> {
        #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
        if self.services.path_picker {
            let prompt = filedialog::Prompt {
                title: title.map(str::to_string),
                name: None,
                exts: exts.iter().map(|ext| (*ext).to_string()).collect(),
                label: label.map(str::to_string),
            };
            return self.ask_desktop_path(filedialog::open_file_purpose, prompt, Box::new(then));
        }
        #[cfg(not(target_arch = "wasm32"))]
        let picked = {
            let _ = title;
            dialogs::pick_open(exts, label.unwrap_or(""))
        };
        #[cfg(target_arch = "wasm32")]
        let picked: Option<String> = {
            let _ = (title, exts, label);
            None
        };
        then(self, picked)
    }

    /// Waits for a requested face and the frame that activates it, then checks the actual
    /// catalog's letters in every UI family. With no usable font, keep the readable language
    /// and say why once; a failed download or an absent native font must not activate boxes.
    fn can_draw(&mut self, ctx: &egui::Context, lang: i18n::Lang) -> bool {
        if self.fonts_pending && Self::script_region(lang.script()).is_some() {
            return false;
        }
        if let Some(region) = Self::script_region(lang.script()) {
            if self.installed_region != Some(region) {
                return false;
            }
            let name = format!("script-{region:?}");
            let have = self.extra_fonts.iter().any(|(_, _, r)| *r == Some(region));
            if !have
                && !self.fonts_failed.contains(&name)
                && matches!(region, rustgis_engine::render::fonts::ScriptFont::Cjk(_))
                && self.cjk_scan_in_flight()
            {
                return false;
            }
            if !have
                && self.fonts_requested.contains(&name)
                && !self.fonts_failed.contains(&name)
                && self.services.fetch_font.is_some()
                && rustgis_engine::render::fonts::script_font_url(region).is_some()
            {
                return false;
            }
        }
        let families = [egui::FontFamily::Proportional, egui::FontFamily::Name("semibold".into()), egui::FontFamily::Monospace];
        // Text laid out by the host can defer our font install until the next pass. An undefined
        // family is pending, not proof that the catalog is unsupported.
        if ctx.fonts_mut(|fonts| families.iter().any(|family| !fonts.definitions().families.contains_key(family))) {
            ctx.request_repaint();
            return false;
        }
        if let Some((_, covered)) = self.language_coverage.filter(|(checked, _)| *checked == lang) {
            return covered;
        }
        let covered = ctx.fonts_mut(|fonts| {
            families.into_iter().all(|family| {
                let font = egui::FontId::new(14.0, family);
                lang.letters().iter().all(|c| fonts.has_glyph(&font, *c))
            })
        });
        // The host may have defined these families before our deferred install. Their old
        // coverage is usable for this frame, but must not become a cached result or a warning.
        if self.fonts_pending {
            ctx.request_repaint();
            return covered;
        }
        if !covered
            && let Some(region) = Self::script_region(lang.script())
            && let (Some(fetch), Some(url)) = (&self.services.fetch_font, rustgis_engine::render::fonts::script_font_url(region))
        {
            let downloading = format!("download-{region:?}");
            let failed = format!("script-{region:?}");
            let downloaded = self.extra_fonts.iter().any(|(name, _, script)| name.starts_with("web-") && *script == Some(region));
            if !downloaded && !self.fonts_failed.contains(&failed) {
                if !self.fonts_requested.contains(&downloading) {
                    self.fonts_requested.push(downloading);
                    fetch(url);
                }
                return false;
            }
        }
        self.language_coverage = Some((lang, covered));
        if !covered {
            self.session.notify(
                i18n::fmt(
                    "The available fonts can't display {language}. The interface stays in {previous}; choose the language again to retry.",
                    &[("language", lang.english()), ("previous", self.shown_lang.english())],
                ),
                true,
            );
        }
        covered
    }

    fn cjk_roots_pending(&self) -> bool {
        #[cfg(test)]
        if let Some((pending, _)) = self.test_cjk_roots_state {
            return pending;
        }
        rustgis_engine::render::fonts::cjk_roots_pending()
    }

    fn cjk_roots_ready(&self) -> bool {
        #[cfg(test)]
        if let Some((_, ready)) = self.test_cjk_roots_state {
            return ready;
        }
        rustgis_engine::render::fonts::cjk_roots_ready()
    }

    fn cjk_scan_in_flight(&self) -> bool {
        self.cjk_roots_pending() || (!self.cjk_roots_applied && self.cjk_roots_ready())
    }

    /// On the desktop, an installed CJK face as a last-resort fallback, so CJK text (language names
    /// in the picker, place names in data) renders whatever the interface language. The bytes are
    /// borrowed from the font cache, not copied. Returns `true` when a face was newly added.
    fn add_cjk_fallback(&mut self) -> bool {
        use rustgis_engine::render::fonts::{CjkRegion, cjk_font};
        if self.extra_fonts.iter().any(|(n, _, _)| n == "cjk-fallback") {
            return false;
        }
        let found = [CjkRegion::SimplifiedChinese, CjkRegion::Japanese, CjkRegion::Korean].into_iter().find_map(cjk_font);
        if let Some((bytes, index)) = found {
            let face = theme::installed_face(bytes, *index);
            self.extra_fonts.push(("cjk-fallback".into(), std::sync::Arc::new(face), None));
            return true;
        }
        if self.cjk_scan_in_flight() {
            self.cjk_fallback_deferred = true;
        }
        false
    }

    /// Captures any CJK font-folder scan diagnostic summary after font lookups run and emits a
    /// translated notice once the selected interface language is active (or confirmed unavailable).
    fn flush_cjk_scan_notice(&mut self) {
        if self.pending_cjk_scan_notice.is_none() {
            self.pending_cjk_scan_notice = rustgis_engine::render::fonts::take_cjk_scan_summary();
        }
        let chosen = self.chosen_lang();
        let settled = self.shown_lang == chosen || self.language_coverage == Some((chosen, false));
        if !settled {
            return;
        }
        let Some(summary) = self.pending_cjk_scan_notice.take() else { return };
        let prev = i18n::current();
        i18n::set_current(self.shown_lang);
        let msg = Self::format_cjk_scan_notice(&summary);
        i18n::set_current(prev);
        if let Some(msg) = msg {
            self.session.notify(msg, false);
        }
    }

    fn format_cjk_scan_notice(summary: &rustgis_engine::render::fonts::CjkRootScanSummary) -> Option<String> {
        if summary.is_clean() {
            return None;
        }
        let mut parts = Vec::new();
        if summary.thread_spawn_failed {
            parts.push(i18n::t_raw("background scan thread could not start").to_string());
        }
        if summary.truncated_dirs > 0 {
            parts.push(i18n::fmt_raw("{count} folder(s) reached the scan limit", &[("count", &summary.truncated_dirs.to_string())]));
        }
        if summary.unreadable_dirs > 0 {
            parts.push(i18n::fmt_raw("{count} unreadable folder(s)", &[("count", &summary.unreadable_dirs.to_string())]));
        }
        if summary.entry_errors > 0 {
            parts.push(i18n::fmt_raw("{count} directory entry error(s)", &[("count", &summary.entry_errors.to_string())]));
        }
        let details = parts.join(", ");
        let msg = match summary.sample_path.as_deref() {
            Some(path) => i18n::fmt(
                "CJK font folder search stopped early: {details} (e.g. {path}); some installed CJK fonts may not be found.",
                &[("details", &details), ("path", &path.display().to_string())],
            ),
            None => i18n::fmt(
                "CJK font folder search stopped early: {details}; some installed CJK fonts may not be found.",
                &[("details", &details)],
            ),
        };
        Some(msg)
    }

    /// On the desktop, an installed symbol face as a last-resort fallback, so marks the interface
    /// faces lack (Segoe UI has no "✓") don't draw as boxes. The bytes are borrowed from the font
    /// cache, not copied.
    fn add_symbol_fallback(&mut self) {
        if self.extra_fonts.iter().any(|(n, _, _)| n == "symbol-fallback") {
            return;
        }
        if let Some((bytes, index)) = rustgis_engine::render::fonts::symbol_font() {
            let face = theme::installed_face(bytes, *index);
            self.extra_fonts.push(("symbol-fallback".into(), std::sync::Arc::new(face), None));
        }
    }

    /// The script face the current language needs, if any.
    fn current_region(&self) -> Option<rustgis_engine::render::fonts::ScriptFont> {
        Self::script_region(self.chosen_lang().script())
    }

    /// The face a script needs beyond the interface fonts, if any.
    fn script_region(script: i18n::Script) -> Option<rustgis_engine::render::fonts::ScriptFont> {
        use rustgis_engine::render::fonts::{CjkRegion, ScriptFont};
        match script {
            i18n::Script::Cjk(i18n::CjkFont::SimplifiedChinese) => Some(ScriptFont::Cjk(CjkRegion::SimplifiedChinese)),
            i18n::Script::Cjk(i18n::CjkFont::TraditionalChinese) => Some(ScriptFont::Cjk(CjkRegion::TraditionalChinese)),
            i18n::Script::Cjk(i18n::CjkFont::Japanese) => Some(ScriptFont::Cjk(CjkRegion::Japanese)),
            i18n::Script::Cjk(i18n::CjkFont::Korean) => Some(ScriptFont::Cjk(CjkRegion::Korean)),
            i18n::Script::Arabic => Some(ScriptFont::Arabic),
            i18n::Script::Bengali => Some(ScriptFont::Bengali),
            i18n::Script::Lao => Some(ScriptFont::Lao),
            i18n::Script::Alphabetic => None,
            i18n::Script::LatinExtended => Some(ScriptFont::Latin),
        }
    }

    /// Makes sure the current language's script has a font: an installed face on the desktop, a
    /// download on the web.
    fn ensure_script_font(&mut self) {
        use rustgis_engine::render::fonts::{ScriptFont, script_font, script_font_url};
        // Switching between script languages reorders the faces already loaded.
        if self.current_region() != self.installed_region {
            self.fonts_dirty = true;
        }
        let Some(region) = self.current_region() else { return };
        let name = format!("script-{region:?}");
        if self.extra_fonts.iter().any(|(n, _, _)| *n == name) || self.fonts_requested.contains(&name) || self.fonts_failed.contains(&name)
        {
            return;
        }
        if let Some((bytes, index)) = script_font(region) {
            self.fonts_requested.push(name.clone());
            let face = theme::installed_face(bytes, *index);
            self.extra_fonts.push((name, std::sync::Arc::new(face), Some(region)));
            self.fonts_dirty = true;
            return;
        }
        if matches!(region, ScriptFont::Cjk(_)) && self.cjk_scan_in_flight() {
            // Linux CJK folder scan is running off the UI thread; retry once it finishes.
            return;
        }
        self.fonts_requested.push(name);
        if let (Some(fetch), Some(url)) = (&self.services.fetch_font, script_font_url(region)) {
            fetch(url);
        } else {
            log::warn!("no {region:?} font installed; text in that script may not display");
        }
    }

    /// Missing non-CJK text can come from any UI widget or renderer, regardless of interface
    /// language. Load one fallback per supported script and report a terminal missing-font case.
    fn ensure_other_script_fonts(&mut self, ctx: &egui::Context) {
        use rustgis_engine::render::fonts::{ScriptFont, script_font, script_font_url, take_missing_text};
        if self.fonts_dirty || self.fonts_pending {
            return;
        }
        for (script, chars) in take_missing_text().into_iter().filter(|(s, _)| !matches!(s, ScriptFont::Cjk(_))) {
            // A preceding script may just have queued a native face. Keep the remaining
            // reports until it is active; one face can cover more than one script.
            if self.fonts_dirty || self.fonts_pending {
                for c in chars {
                    rustgis_engine::render::fonts::note_missing_script(c);
                }
                continue;
            }
            if !text_still_missing(ctx, &chars) {
                continue;
            }
            if !self.other_scripts_handled.contains(&script) {
                self.other_scripts_handled.push(script);
            }
            let script_name = fallback_script_name(script);
            if !self.fonts_for_data.contains(&script) {
                self.fonts_for_data.push(script);
            }
            let name = format!("script-{script:?}");
            let loaded = self.extra_fonts.iter().any(|(_, _, s)| *s == Some(script));
            if loaded {
                let downloaded = self.extra_fonts.iter().any(|(n, _, s)| n.starts_with("web-") && *s == Some(script));
                let request = format!("download-{script:?}");
                if !downloaded
                    && !self.fonts_failed.contains(&name)
                    && let (Some(fetch), Some(url)) = (&self.services.fetch_font, script_font_url(script))
                {
                    if !self.fonts_requested.contains(&request) {
                        self.fonts_requested.push(request);
                        fetch(url);
                    }
                } else {
                    let lacking = format!("lacking-{script:?}");
                    if !self.fonts_failed.contains(&lacking) {
                        self.fonts_failed.push(lacking);
                        self.session.notify(
                            i18n::fmt(
                                "At least one character in the {script} text is missing from the available fonts.",
                                &[("script", script_name)],
                            ),
                            true,
                        );
                    }
                }
                continue;
            }
            if self.fonts_requested.contains(&name) || self.fonts_failed.contains(&name) {
                continue;
            }
            self.fonts_requested.push(name.clone());
            if let Some((bytes, index)) = script_font(script) {
                self.extra_fonts.push((name, std::sync::Arc::new(theme::installed_face(bytes, *index)), Some(script)));
                self.fonts_dirty = true;
            } else if let (Some(fetch), Some(url)) = (&self.services.fetch_font, script_font_url(script)) {
                fetch(url);
                self.session.notify(
                    i18n::fmt(
                        "Downloading a fallback font for {script} text. That text may be missing until the font arrives.",
                        &[("script", script_name)],
                    ),
                    false,
                );
            } else {
                self.fonts_failed.push(name);
                self.session.notify(i18n::fmt("No available font draws the {script} text.", &[("script", script_name)]), true);
            }
        }
    }

    /// In the browser, downloads a CJK face for the CJK text the renderer met with none to draw it
    /// in (map labels, a layout's text, an export), whatever the interface language: the browser
    /// has no installed fonts, and the interface downloads one only for its own language. Once the
    /// face arrives, the map and the layout page are drawn again with it, and the interface draws
    /// that text with it too.
    ///
    /// Either way it says so, once a script: the text is left out until the face arrives (an image
    /// exported meanwhile lacks it), or for good where nothing can be downloaded (a desktop with no
    /// CJK font installed).
    fn ensure_data_cjk_font(&mut self, ctx: &egui::Context) {
        use rustgis_engine::render::fonts::{CjkRegion, CjkScript, ScriptFont, script_font_url, take_missing_cjk};
        if self.fonts_dirty || self.fonts_pending || self.cjk_scan_in_flight() {
            return;
        }
        let fetching = self.services.fetch_font.is_some();
        let samples = rustgis_engine::render::fonts::peek_missing_text();
        let missing: Vec<_> = take_missing_cjk()
            .into_iter()
            .filter(|script| {
                let chars: Vec<char> =
                    samples.iter().flat_map(|(_, chars)| chars.iter().copied()).filter(|c| CjkScript::of(*c) == Some(*script)).collect();
                chars.is_empty() || text_still_missing(ctx, &chars)
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        let han = if missing.contains(&CjkScript::Han) { self.han_region() } else { CjkRegion::SimplifiedChinese };
        if !fetching {
            for script in missing {
                if self.cjk_scripts_handled.contains(&script) {
                    continue;
                }
                self.cjk_scripts_handled.push(script);
                let language = Self::cjk_language(cjk_downloads(&[script], han, |_| false).first().copied().unwrap_or(han));
                let msg = i18n::fmt(
                    "No available font draws the {language} text, so those characters cannot be displayed or exported.",
                    &[("language", language.english())],
                );
                self.session.notify(msg, false);
            }
            return;
        }
        let name = |r| format!("script-{:?}", ScriptFont::Cjk(r));
        let asked = |r| {
            let n = name(r);
            self.fonts_requested.contains(&n)
                || self.fonts_failed.contains(&n)
                || self.extra_fonts.iter().any(|(_, _, x)| *x == Some(ScriptFont::Cjk(r)))
        };
        let wanted = cjk_downloads(&missing, han, asked);
        // Characters the face for their script, already loaded, still lacks (rare ideographs past
        // its coverage, say) are left out: said once a script.
        for script in &missing {
            let region = cjk_downloads(&[*script], han, |_| false).first().copied().unwrap_or(han);
            let loaded = self.extra_fonts.iter().any(|(_, _, x)| *x == Some(ScriptFont::Cjk(region)));
            if loaded {
                let downloadable = ScriptFont::Cjk(region);
                let downloaded = self.extra_fonts.iter().any(|(n, _, s)| n.starts_with("web-") && *s == Some(downloadable));
                let request = format!("download-{downloadable:?}");
                if !downloaded
                    && !self.fonts_failed.contains(&name(region))
                    && let (Some(fetch), Some(url)) = (&self.services.fetch_font, script_font_url(downloadable))
                {
                    if !self.fonts_requested.contains(&request) {
                        self.fonts_requested.push(request);
                        fetch(url);
                    }
                    if !self.fonts_for_data.contains(&ScriptFont::Cjk(region)) {
                        self.fonts_for_data.push(ScriptFont::Cjk(region));
                    }
                    continue;
                }
            }
            if loaded && !self.cjk_lacking_said.contains(script) {
                self.cjk_lacking_said.push(*script);
                let msg = i18n::fmt(
                    "Some characters of the {language} text aren't in its downloaded font, so they cannot be displayed or exported.",
                    &[("language", Self::cjk_language(region).english())],
                );
                self.session.notify(msg, false);
            }
        }
        for script in missing {
            if !self.cjk_scripts_handled.contains(&script) {
                self.cjk_scripts_handled.push(script);
            }
        }
        for region in wanted {
            self.fonts_requested.push(name(region));
            if !self.fonts_for_data.contains(&ScriptFont::Cjk(region)) {
                self.fonts_for_data.push(ScriptFont::Cjk(region));
            }
            if let (Some(fetch), Some(url)) = (&self.services.fetch_font, script_font_url(ScriptFont::Cjk(region))) {
                fetch(url);
            }
            let msg = i18n::fmt(
                "Downloading the font for the {language} text. Those characters may be missing until the font arrives.",
                &[("language", Self::cjk_language(region).english())],
            );
            self.session.notify(msg, false);
        }
    }

    /// Asks again for the fallback faces that data text requested and failed to download: picking a
    /// language is the retry the failure notice offers, and text measured before (its widths
    /// cached) notes nothing again to ask for them.
    fn retry_data_fonts(&mut self, failed: &[String]) {
        use rustgis_engine::render::fonts::script_font_url;
        for script in self.fonts_for_data.clone() {
            let name = format!("script-{script:?}");
            let loaded = self.extra_fonts.iter().any(|(_, _, x)| *x == Some(script));
            let request = if loaded { format!("download-{script:?}") } else { name.clone() };
            if (loaded && !failed.contains(&name)) || self.fonts_requested.contains(&request) {
                continue;
            }
            self.fonts_requested.push(request);
            if let (Some(fetch), Some(url)) = (&self.services.fetch_font, script_font_url(script)) {
                fetch(url);
            }
            let msg = i18n::fmt(
                "Downloading the font for the {script} text. Those characters may be missing until the font arrives.",
                &[("script", fallback_script_name(script))],
            );
            self.session.notify(msg, false);
        }
    }

    /// The interface language whose script is `region`'s, to name a CJK face in a notice.
    fn cjk_language(region: rustgis_engine::render::fonts::CjkRegion) -> i18n::Lang {
        use rustgis_engine::render::fonts::ScriptFont;
        i18n::Lang::all().find(|l| Self::script_region(l.script()) == Some(ScriptFont::Cjk(region))).unwrap_or(i18n::Lang::EN)
    }

    /// The face ideographs in data are downloaded in: the interface's own CJK region, else that of
    /// the first CJK language among the system's (the browser's) preferred ones, so a Taiwanese
    /// browser gets Traditional Chinese forms, else Simplified Chinese, the renderer's first choice.
    fn han_region(&self) -> rustgis_engine::render::fonts::CjkRegion {
        han_region_for(self.current_region(), sys_locale::get_locales().take(16))
    }

    /// Adds the waiting picture graphic with its image (`path` or base64 `image`).
    fn add_picture(&mut self, mut p: Value) -> Result<Value, String> {
        let pts = self.ui.pending_picture.take().ok_or("drag the picture's rectangle on the map first")?;
        p["shape"] = json!("picture");
        p["points"] = json!(pts.iter().map(|c| [c.x, c.y]).collect::<Vec<_>>());
        let r = self.run("graphics.add", p);
        if r.is_ok() && !self.session.keep_tool {
            self.session.tool = rustgis_engine::Tool::Explore;
        }
        r
    }

    /// Opens a file by name and contents: a `.rgis` project, a raster, or vector data.
    /// Failures are reported to the user (command errors through `Session::run`, others here).
    pub fn open_bytes(&mut self, name: &str, bytes: &[u8]) -> Result<Value, String> {
        self.open_bytes_with(name, bytes, None)
    }

    /// Opens a file from the inbox. Delimited-text picks open Add Delimited Text or use options
    /// supplied by the request. A file the tool file picker marked
    /// ([`TOOL_FILE_PICK`]) goes to the Tools pane. Source-CRS picks carry [`SHAPEFILE_PICK`];
    /// shortcut picks carry [`SHORTCUT_PICK`] and open the validated merge preview; script picks
    /// carry [`SCRIPT_PICK`] and open in the Script pane; marker picks carry [`MARKER_PICK`] and
    /// become the waiting marker's image; DXF picks carry [`DXF_PICK`] and open Import DXF.
    pub fn open_picked(&mut self, name: &str, bytes: &[u8]) -> Result<Value, String> {
        if name.starts_with(SHORTCUT_PICK) {
            return shortcutfile::picked(self, bytes);
        }
        if let Some(rest) = name.strip_prefix(GCP_PICK) {
            // `<request id>:<file name>`; an answer with no name is a cancelled picker.
            let (id, name) = rest.split_once(':').unwrap_or_default();
            return analysispane::georef_points_picked(self, id, name, bytes);
        }
        if let Some(name) = name.strip_prefix(SCRIPT_PICK) {
            // An answer with no name is a cancelled picker.
            return if name.is_empty() { Ok(Value::Null) } else { analysispane::script_picked(self, name, bytes) };
        }
        if let Some(picked) = name.strip_prefix(MARKER_PICK) {
            // Only the request still waiting takes its answer: an earlier one's file, still on its
            // way when another «Image…» was clicked, is dropped, and said. An answer with no name
            // is a cancelled picker, which ends the wait.
            let (id, name) = picked.split_once(':').unwrap_or_default();
            if self.ui.pending_marker_image.as_ref().is_none_or(|m| m.request.to_string() != id) {
                if !name.is_empty() {
                    self.session.notify(tl!("An image picked for an earlier Image… was dropped: pick it again for that marker"), true);
                }
                return Ok(Value::Null);
            }
            return match self.ui.pending_marker_image.take() {
                Some(marker) if !name.is_empty() => marker.apply(self, bytes),
                _ => Ok(Value::Null),
            };
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(name) = name.strip_prefix(WORKER_PICK) {
            // Even a late answer that no longer has a form must release its file.
            let Ok(token) = <[u8; 4]>::try_from(bytes) else { return Ok(Value::Null) };
            let handle = panes::WorkerFile { id: u32::from_le_bytes(token), release: self.services.analysis_release };
            if let Some((request, name)) = name.split_once('/')
                && let Some((serial, param)) = request.split_once(':')
                && let Some((&key, &expected)) = self.gp.requests.get_key_value(param)
                && serial.parse::<u64>().ok() == Some(expected)
            {
                self.gp.requests.remove(key);
                self.gp.handles.insert(key, handle);
                self.gp.values.insert(key, name.to_string());
            }
            return Ok(Value::Null);
        }
        if let Some(name) = name.strip_prefix(TOOL_FILE_PICK) {
            panes::received_file(self, name, bytes);
            return Ok(Value::Null);
        }
        if let Some(name) = name.strip_prefix(ASSISTANT_PICK) {
            // An answer with no name is a cancelled picker.
            if !name.is_empty() {
                if extensionsui::hidden(self, "ui.pane.assistant") {
                    self.assistant.late_pictures += 1;
                } else {
                    assistantpictures::received(self, name, bytes.to_vec());
                }
            }
            return Ok(Value::Null);
        }
        if let Some(name) = name.strip_prefix(SHAPEFILE_PICK) {
            // An answer with no name is a cancelled picker: nothing to open, nothing to say.
            if name.is_empty() {
                return Ok(Value::Null);
            }
            if !name.to_ascii_lowercase().ends_with(".zip") {
                let error = tl!("Choose a zipped Shapefile, or pick its .shp and .dbf together.").to_string();
                self.session.notify(error.clone(), true);
                return Err(error);
            }
            let Some(options) = self.ui.pending_shapefile.clone() else {
                let error = tl!("Choose the source coordinate system before importing").to_string();
                self.session.notify(error.clone(), true);
                return Err(error);
            };
            // Remembered once a file is picked, as on the desktop, not when the picker opened.
            if let Some(crs) = options.get("crs").and_then(Value::as_str) {
                let crs = crs.to_string();
                self.remember_crs_if_listed(&crs);
            }
            return self.open_bytes_with(name, bytes, Some(options));
        }
        if let Some(picked) = name.strip_prefix(DXF_PICK) {
            let (id, name) = picked.split_once(':').ok_or(tl!("Invalid DXF picker request"))?;
            let id = id.parse::<u64>().map_err(|_| tl!("Invalid DXF picker request"))?;
            let options = self.ui.pending_dxf.remove(&id).ok_or(tl!("DXF picker request is no longer available"))?;
            if name.is_empty() {
                return Ok(Value::Null);
            }
            return if options.is_null() {
                dialogs::open_dxf(self, name, dialogs::DxfSource::Bytes(bytes.to_vec()))
            } else {
                self.import_dxf_bytes(name, bytes, options)
            };
        }
        if name.starts_with(DELIMITED_REQUEST_PICK) {
            let (id, name) = delimited_request(name).ok_or(tl!("Invalid Add Delimited Text picker request"))?;
            if id != self.ui.csv_request || self.ui.pending_csv.is_none() {
                if !name.is_empty() {
                    self.session.notify(tl!("The Add Delimited Text request for this file is no longer active."), false);
                }
                return Ok(Value::Null);
            }
            return self.open_delimited_pick(name, bytes);
        }
        if let Some(name) = name.strip_prefix(DELIMITED_PICK) {
            return self.open_delimited_pick(name, bytes);
        }
        self.open_bytes(name, bytes)
    }

    fn open_delimited_pick(&mut self, name: &str, bytes: &[u8]) -> Result<Value, String> {
        match self.ui.pending_csv.take() {
            _ if name.is_empty() => Ok(Value::Null),
            Some(Value::Null) => dialogs::open_csv(self, name, dialogs::CsvSource::Bytes(bytes.to_vec())),
            csv => self.open_bytes_with(name, bytes, csv),
        }
    }

    /// Gives Add Data from contents (`p`) the QGIS style picked with its file ([`pair_picked_styles`]).
    fn style_with(&mut self, p: &mut Value) {
        if let Some((file, text)) = self.ui.style_with_next.take() {
            p["qgisStyleText"] = json!(text);
            p["qgisStyleFile"] = json!(file);
        }
    }

    /// Imports a DXF drawing with its own options, leaving unrelated picker commands intact.
    fn import_dxf_bytes(&mut self, name: &str, bytes: &[u8], mut options: Value) -> Result<Value, String> {
        use base64::Engine;
        options["fileName"] = json!(name);
        options["data"] = Value::String(base64::engine::general_purpose::STANDARD.encode(bytes));
        self.run("layer.addDataBytes", options)
    }

    /// Opens file bytes with picker options (import options, a source CRS), forwarding them before
    /// ZIP parsing.
    fn open_bytes_with(&mut self, name: &str, bytes: &[u8], opts: Option<Value>) -> Result<Value, String> {
        let lower = name.to_ascii_lowercase();
        // A project import picked in an embedded session is refused whatever the file is called:
        // a GeoLibre or QGIS project named `map.json` would otherwise pass the name gate below.
        if self.embedded && matches!(self.ui.pending_open, Some("project.importGeolibre" | "project.importQgis")) {
            self.ui.pending_open = None;
            let error = tl!("Embedded sessions open peer project JSON only").to_string();
            self.session.notify(error.clone(), true);
            return Err(error);
        }
        // An embedded session takes a project file only as peer project JSON, however it was picked
        // or dropped: the same gate as a downloaded project ([`Self::open_project_bytes`]).
        if self.embedded
            && (rustgis_engine::project::is_project_file(name)
                || rustgis_engine::map::geolibre::is_project_file(name)
                || is_qgis_project_file(&lower)
                || lower.ends_with(".rgispkg"))
        {
            self.ui.pending_open.take();
            let result = self.open_project_bytes(Some(name), bytes);
            if let Err(error) = &result {
                self.session.notify(error.clone(), true);
            }
            return result;
        }
        // A plugin package: ask before installing it.
        if lower.ends_with(".rgplugin") {
            pluginsui::received(self, bytes.to_vec(), None);
            return Ok(Value::Null);
        }
        // Project items picked or dropped in the browser.
        let item = [
            (".geolibre", "project.importGeolibre"),
            (".geolibre.json", "project.importGeolibre"),
            (".qgs", "project.importQgis"),
            (".qgz", "project.importQgis"),
            (".rgismap", "map.import"),
            (".rgismpk", "map.import"),
            (".rgislyr", "layer.addLayerFile"),
            (".rgisstyle", "style.add"),
            (".rgisramp", "ramp.add"),
            (".cpt", "ramp.add"),
            (".rgistemplate", "project.fromTemplate"),
            (".rgistask", "task.import"),
            (".rgisbookmarks", "bookmark.import"),
            (".rgisshortcuts", "ui.shortcuts.import"),
            (".rgisreport", "report.open"),
            (".rgisrpttemplate", "report.open"),
            (".rgispres", "presentation.import"),
            (".rgisnb", "notebook.open"),
            (".ipynb", "notebook.open"),
            (".rgisdlpk", "dl.import"),
            (".model.json", "model.import"),
            (".rgistool", "model.import"),
            (".acv", "raster.curve"),
        ]
        .iter()
        .find(|(e, _)| lower.ends_with(e))
        .map(|(_, c)| *c);
        // A QGIS style opened as data, with no file of its name picked with it: said how it's applied.
        if self.ui.pending_open.is_none() && item.is_none() && lower.ends_with(".qml") {
            let e = crate::i18n::fmt(
                "{name} is a QGIS style: pick it together with its data file, or apply it to a layer with Import QGIS Style",
                &[("name", name)],
            );
            self.session.notify(e.clone(), true);
            return Err(e);
        }
        if let Some(cmd) = self.ui.pending_open.filter(|c| c.ends_with(".thumbnail")) {
            use base64::Engine;
            self.ui.pending_open = None;
            return self.run(cmd, json!({"image": base64::engine::general_purpose::STANDARD.encode(bytes)}));
        }
        if let Some(cmd) = self.ui.pending_open.take().or(item) {
            if cmd == "ui.shortcuts.import" {
                return shortcutfile::picked(self, bytes);
            }
            use base64::Engine;
            let mut p = json!({"data": base64::engine::general_purpose::STANDARD.encode(bytes)});
            // A colour ramp file's name tells its format and names its ramp.
            if cmd == "ramp.add" {
                p["file"] = json!(name);
            }
            let r = self.run_by_user(cmd, p);
            self.map.invalidate();
            // A model file opens in Model Designer.
            if cmd == "model.import"
                && let Ok(v) = &r
            {
                modeldesigner::imported(self, v);
            }
            return r;
        }
        // A field package's basemaps are files beside its project, which a page has no folder for.
        if lower.ends_with(".rgisfield") {
            return Err(tl!("A field package opens on a computer or a phone, which have a folder for its basemaps: open it there. Bring Back (Data › Offline) takes its edits into the project here.").to_string());
        }
        if lower.ends_with(".rgispkg") {
            let text = rustgis_engine::cmd::items::package_text(bytes)?;
            let r = self.run_by_user("project.openText", json!({"text": text, "package": true}));
            self.map.invalidate();
            return r;
        }
        if lower.ends_with(".rgislayout") {
            let text = std::str::from_utf8(bytes).map_err(|_| "not a RustGIS layout".to_string())?;
            return self.run("layout.import", json!({"text": text}));
        }
        if self.ui.pending_layout_picture && [".png", ".jpg", ".jpeg"].iter().any(|e| lower.ends_with(e)) {
            use base64::Engine;
            let Some(li) = self.take_layout_picture_target() else { return Ok(Value::Null) };
            let image = base64::engine::general_purpose::STANDARD.encode(bytes);
            let v = self.run("layout.addElement", json!({"layout": li, "kind": "picture", "image": image}))?;
            if self.session.active_layout == Some(li) {
                self.layout.selected = v["element"].as_u64().map(|v| v as u32);
            }
            return Ok(Value::Null);
        }
        if self.ui.pending_picture.is_some() && [".png", ".jpg", ".jpeg"].iter().any(|e| lower.ends_with(e)) {
            use base64::Engine;
            return self.add_picture(json!({"image": base64::engine::general_purpose::STANDARD.encode(bytes)}));
        }
        // A drawing asks for its coordinate system and whether its blocks are drawn first. Picker
        // and script options (`crs`, `blocks`) add it straight away, as the branch below does.
        if opts.is_none() && rustgis_engine::data::dxf::is_dxf_name(name) {
            return dialogs::open_dxf(self, name, dialogs::DxfSource::Bytes(bytes.to_vec()));
        }
        if rustgis_engine::data::raster::is_raster_name(name)
            || rustgis_engine::data::source::is_source_name(name)
            || rustgis_engine::data::io::is_multi_layer_name(name)
            || rustgis_engine::data::sheets::is_sheet_name(name)
            || lower.ends_with(".dbf")
            || lower.ends_with(".shp")
            || lower.ends_with(".shx")
            || lower.ends_with(".gz")
            || (lower.ends_with(".dat") && std::str::from_utf8(bytes).is_err())
        {
            use base64::Engine;
            let mut p = json!({"fileName": name});
            p["data"] = Value::String(base64::engine::general_purpose::STANDARD.encode(bytes));
            // Picked vector files and delimited tables retain their import options.
            let takes_options = rustgis_engine::data::sheets::is_sheet_name(name)
                || lower.ends_with(".zip")
                || rustgis_engine::data::dxf::is_dxf_name(name)
                || rustgis_engine::data::io::is_delimited_name(name);
            if let Some(Value::Object(opts)) = opts.filter(|_| takes_options) {
                for (k, v) in opts {
                    p[k] = v;
                }
            }
            self.style_with(&mut p);
            return self.run("layer.addDataBytes", p);
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            let e = crate::i18n::fmt("{name} is not a text file: RustGIS opens GeoJSON, CSV, GeoTIFF and .rgis here", &[("name", name)]);
            self.session.notify(e.clone(), true);
            return Err(e);
        };
        if rustgis_engine::project::is_project_file(name) {
            self.ui.opening_file = true;
            let r = self.run_by_user("project.openText", json!({"text": text, "fileName": name}));
            self.ui.opening_file = false;
            self.map.invalidate();
            r
        } else {
            let mut p = json!({"fileName": name, "text": text});
            if let Some(Value::Object(opts)) = opts.filter(|_| rustgis_engine::data::io::is_delimited_name(name)) {
                for (k, v) in opts {
                    p[k] = v;
                }
            }
            self.style_with(&mut p);
            self.run("layer.addDataText", p)
        }
    }

    /// Opens the project at `path` (desktop, from the sync or async picker).
    fn open_project_by_path(&mut self, path: &str) -> Result<Value, String> {
        // An ArcGIS package's data is added as Add Data adds it: asking which, read on a thread of
        // its own (#4159).
        #[cfg(not(target_arch = "wasm32"))]
        if rustgis_engine::project::open_command(path) == "layer.addData" && layerchooser::is_package(path) {
            self.ui.backstage = false;
            return layerchooser::add_file(self, path);
        }
        // A QGIS project opens as a new map of this one.
        let lower = path.to_ascii_lowercase();
        let cmd = if lower.ends_with(".qgs") || lower.ends_with(".qgz") {
            "project.importQgis"
        } else {
            rustgis_engine::project::open_command(path)
        };
        let r = self.run_by_user(cmd, json!({"path": path}));
        // Asking to save first: the Project tab stays until the answer, so Cancel goes back to it.
        if !saveprompt::waiting(self) {
            self.ui.backstage = false;
            self.map.invalidate();
        }
        r
    }

    /// Clears the pending state a cancelled asynchronous open picker left for `purpose`.
    #[cfg(not(target_arch = "wasm32"))]
    fn picked_paths_cancelled(&mut self, purpose: &str) {
        match purpose {
            "text" => self.ui.pending_csv = None,
            p if p.starts_with("dxf:") => {
                if let Some(id) = p.strip_prefix("dxf:").and_then(|s| s.parse::<u64>().ok()) {
                    self.ui.pending_dxf.remove(&id);
                }
            }
            "shapefile" => self.ui.pending_shapefile = None,
            p if p.starts_with("georefPoints:") => {
                analysispane::georef_points_cancelled(self, p.strip_prefix("georefPoints:").unwrap_or_default());
            }
            "item" | "geolibre" | "qgisProject" | "ramp" | "video" => self.ui.pending_open = None,
            "picture" => {
                self.ui.pending_layout_picture = false;
                self.ui.pending_layout_picture_for = None;
                self.ui.pending_picture = None;
                self.ui.pending_open = None;
            }
            p if p.starts_with("marker:") => {
                let id = p.strip_prefix("marker:").unwrap_or("");
                if self.ui.pending_marker_image.as_ref().is_some_and(|m| m.request.to_string() == id) {
                    self.ui.pending_marker_image = None;
                }
            }
            p if p.starts_with(TOOL_FILE_PURPOSE) => self.ui.pending_tool_file = None,
            _ => {}
        }
    }

    /// Runs the continuation waiting for a save, folder or plain-open picker purpose. Returns
    /// whether the answer was one of those (and so was handled here).
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    fn answer_path_then(&mut self, purpose: &str, paths: &[std::path::PathBuf]) -> bool {
        let Some(id) = filedialog::purpose_id(purpose) else { return false };
        let path = paths.first().map(|path| path.display().to_string());
        let mark = self.session.notice_mark();
        let result = match self.path_thens.remove(&id) {
            Some(then) => then(self, path),
            None => Ok(Value::Null),
        };
        if let Err(e) = result {
            let text = Session::redacted(&e);
            if !self.session.notices_since(mark).iter().any(|notice| notice.error && notice.text == text.as_str()) {
                self.session.notify_redacted(text, true);
            }
        }
        true
    }

    /// Takes paths the desktop's asynchronous picker returned and opens them in the window.
    #[cfg(not(target_arch = "wasm32"))]
    fn take_picked_paths(&mut self, ctx: &egui::Context) {
        let arrived: Vec<PickedPaths> = match &self.services.path_inbox {
            Some(inbox) => std::mem::take(&mut *inbox.lock().unwrap_or_else(|e| e.into_inner())),
            None => return,
        };
        let mut held = 0usize;
        let mut georef_held = 0usize;
        for picked in arrived {
            let PickedPaths { purpose, paths, kept } = picked;
            // Save/folder/plain-open pickers run their own continuation, keyed by request id.
            #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
            if self.answer_path_then(&purpose, &paths) {
                continue;
            }
            // The answer owns the state its request set, even when another picker overwrote the
            // single pending slots meanwhile.
            kept.restore_for(&purpose, &mut self.ui);
            // A project replaced elsewhere may still have the old canvas's confirmation up; clear
            // it before it holds a path meant for the project now open.
            modeldesigner::forget_old_project(self);
            analysispane::forget_gone_georef_question(self);
            if paths.is_empty() {
                self.picked_paths_cancelled(&purpose);
                continue;
            }
            // A model's discard question keeps unrelated paths with it, as the save prompt does;
            // another picked model waits for its own confirmation instead.
            let model_import = purpose == "item" && self.ui.pending_open == Some("model.import");
            let save_asking = saveprompt::waiting(self);
            let model_asking = self.mb.asking() && !model_import;
            let georef_asking = self.workflow.georef_blocks_picks();
            if save_asking || model_asking || georef_asking {
                self.picked_paths_cancelled(&purpose);
                if georef_asking && !save_asking && !model_asking {
                    georef_held += paths.len();
                } else {
                    held += 1;
                }
                continue;
            }
            if let Err(e) = self.paths_picked(&purpose, &paths, ctx) {
                self.session.notify(e, true);
            }
        }
        if held == 1 {
            self.session.notify(tl!("Another file wasn't opened: open it again once you've answered about the unsaved changes."), false);
        } else if held > 1 {
            let text = crate::i18n::fmt(
                "{n} other files weren't opened: open them again once you've answered about the unsaved changes.",
                &[("n", &held.to_string())],
            );
            self.session.notify(text, false);
        }
        if georef_held == 1 {
            self.session.notify(tl!("Another file wasn't opened: open it again once you've answered about the control points."), false);
        } else if georef_held > 1 {
            let text = crate::i18n::fmt(
                "{n} other files weren't opened: open them again once you've answered about the control points.",
                &[("n", &georef_held.to_string())],
            );
            self.session.notify(text, false);
        }
    }

    /// Opens the paths `purpose`'s asynchronous picker returned.
    #[cfg(not(target_arch = "wasm32"))]
    fn paths_picked(&mut self, purpose: &str, paths: &[std::path::PathBuf], ctx: &egui::Context) -> Result<Value, String> {
        if purpose == "assistantPicture" {
            // A picture picked while the extension is off waits, as the byte-result path does.
            if extensionsui::hidden(self, "ui.pane.assistant") {
                self.assistant.late_pictures += paths.len();
            } else {
                let names = paths.iter().map(|p| p.display().to_string()).collect();
                assistantpictures::attach_paths(self, names);
            }
            return Ok(Value::Null);
        }
        let Some(path) = paths.first() else { return Ok(Value::Null) };
        self.path_picked(purpose, &path.display().to_string(), ctx)
    }

    /// The layout a pending picture was asked for, if that layout is still in the same project;
    /// otherwise the request is rejected with a notice.
    fn take_layout_picture_target(&mut self) -> Option<usize> {
        self.ui.pending_layout_picture = false;
        let (opened, layout) = self.ui.pending_layout_picture_for.take()?;
        if opened != self.session.opened || !self.session.project.layouts.iter().any(|candidate| candidate.instance_id() == layout) {
            self.session.notify(tl!("The layout the picture was for is no longer open: choose the picture again.").to_string(), false);
            return None;
        }
        self.session.project.layouts.iter().position(|candidate| candidate.instance_id() == layout)
    }

    /// Opens one path returned by the desktop's asynchronous picker for `purpose`.
    #[cfg(not(target_arch = "wasm32"))]
    fn path_picked(&mut self, purpose: &str, path: &str, ctx: &egui::Context) -> Result<Value, String> {
        match purpose {
            "startupProject" => self.run("ui.startup", json!({"project": {"path": path}})),
            "project" => self.open_project_by_path(path),
            "data" => layerchooser::add_file(self, path),
            "shapefile" => {
                let options =
                    self.ui.pending_shapefile.take().ok_or(tl!("Choose the source coordinate system before importing").to_string())?;
                let crs =
                    options.get("crs").and_then(Value::as_str).ok_or(tl!("Source coordinate system is required").to_string())?.to_string();
                self.remember_crs_if_listed(&crs);
                readjob::run(self, "layer.addData", json!({"path": path, "crs": crs}))
            }
            "text" => match self.ui.pending_csv.take() {
                Some(Value::Null) => dialogs::open_csv(self, path, dialogs::CsvSource::Path(path.to_string())),
                Some(mut q) => {
                    q["path"] = json!(path);
                    readjob::run(self, "layer.addData", q)
                }
                None => Ok(Value::Null),
            },
            p if p.starts_with("dxf:") => {
                let id = p.strip_prefix("dxf:").and_then(|s| s.parse::<u64>().ok()).ok_or(tl!("Invalid DXF picker request").to_string())?;
                let options = self.ui.pending_dxf.remove(&id).ok_or(tl!("DXF picker request is no longer available").to_string())?;
                if options.is_null() {
                    dialogs::open_dxf_path(self, path)
                } else {
                    let mut q = options;
                    q["path"] = json!(path);
                    dialogs::add_dxf_file(self, q)
                }
            }
            "item" | "geolibre" | "qgisProject" | "ramp" => {
                let Some(cmd) = self.ui.pending_open.take() else { return Ok(Value::Null) };
                if cmd == "model.import" {
                    modeldesigner::import_path(self, path);
                    return Ok(Value::Null);
                }
                let r = self.run_by_user(cmd, json!({"path": path}));
                self.map.invalidate();
                r
            }
            "layout" => self.run("layout.import", json!({"path": path})),
            "picture" => {
                if self.ui.pending_picture.is_some() {
                    return self.add_picture(json!({"path": path}));
                }
                if self.ui.pending_layout_picture {
                    let Some(li) = self.take_layout_picture_target() else { return Ok(Value::Null) };
                    let v = self.run("layout.addElement", json!({"layout": li, "kind": "picture", "path": path}))?;
                    if self.session.active_layout == Some(li) {
                        self.layout.selected = v["element"].as_u64().map(|v| v as u32);
                    }
                    return Ok(Value::Null);
                }
                if let Some(cmd) = self.ui.pending_open.take() {
                    let r = self.run_by_user(cmd, json!({"path": path}));
                    self.map.invalidate();
                    return r;
                }
                Ok(Value::Null)
            }
            "video" => {
                let cmd = self.ui.pending_open.take().unwrap_or("presentation.videoPage");
                self.run(cmd, json!({"source": path}))
            }
            p if p.starts_with("marker:") => {
                let id = p.strip_prefix("marker:").unwrap_or("");
                markerpick::picked_path(self, id, path);
                Ok(Value::Null)
            }
            "plugin" => {
                pluginsui::install_from_file(self, Some(path));
                Ok(Value::Null)
            }
            "shortcuts" => shortcutfile::run(self, "ui.shortcuts.import", &json!({"path": path})),
            "script" => {
                analysispane::open_script_path(self, ctx, path.to_string());
                Ok(Value::Null)
            }
            p if p.starts_with("georefPoints:") => {
                analysispane::georef_points_path(self, p.strip_prefix("georefPoints:").unwrap_or_default(), path);
                Ok(Value::Null)
            }
            p if p.starts_with(TOOL_FILE_PURPOSE) => {
                panes::picked_path(self, path);
                Ok(Value::Null)
            }
            _ => Err(format!("unknown file picker purpose '{purpose}'")),
        }
    }

    /// Downloads the project as `file` (web), naming the project after it as Save As does
    /// natively. A name without the `.rgis` extension gets it. Existing unsaved changes stay
    /// unsaved, and a rename makes a clean project unsaved: the browser doesn't say whether
    /// it wrote the file (the save prompt can be cancelled, the download blocked).
    pub(crate) fn save_download(&mut self, file: &str) -> Result<(), String> {
        let file = file.trim();
        let stem = if file.to_ascii_lowercase().ends_with(".rgis") { file.get(..file.len() - 5).unwrap_or(file) } else { file }.trim();
        if stem.is_empty() || stem.contains(['/', '\\']) {
            return Err(tl!("type a file name").into());
        }
        if self.services.download.is_none() {
            return Err(tl!("this build saves projects with Save As").into());
        }
        // As long as a project's name may be, which the command takes from the file's.
        let file = format!("{}.rgis", stem.chars().take(200).collect::<String>());
        let old = self.session.project.name.clone();
        let offered = crate::i18n::fmt("Download offered: {name}. The browser doesn't say whether it saved the file.", &[("name", &file)]);
        self.run_offering("project.saveAs", &file, json!({}), Some(offered))?;
        if self.session.project.name != old {
            // Save As changed the document even when it began clean.
            self.ui.history_jump = None;
        }
        self.ui.web_file = Some(file);
        Ok(())
    }

    /// Runs `command` (a save, export or share that takes a path) and offers its file as the
    /// download `name`, where the app downloads (the browser, a phone): the command a script runs,
    /// so its file is the same and, in the browser, held to what a download may be. `offered` is
    /// what is said once the host has taken it, else that it was offered.
    pub(crate) fn run_offering(&mut self, command: &str, name: &str, mut params: Value, offered: Option<String>) -> Result<Value, String> {
        // The file's name is offered in logical order; the parameters are a command's, as in `run`.
        i18n::logical_params(&mut params);
        // A name is one file's: a `/` in a layer's isn't a folder.
        let name = i18n::outgoing(name).replace(['/', '\\'], "_");
        // Of something without a name: an extension alone isn't read as one.
        let name = if name.rfind('.') == Some(0) { format!("untitled{name}") } else { name };
        params.as_object_mut().ok_or(tl!("parameters are an object"))?.insert("path".into(), json!(name));
        let offered = offered.unwrap_or_else(|| Self::offered(&name));
        // A phone's file goes to the system to save: nothing limits it but memory, as before.
        let most = if cfg!(any(target_os = "android", target_os = "ios")) {
            rustgis_engine::cmd::exports::NO_DOWNLOAD_LIMIT
        } else {
            rustgis_engine::cmd::exports::MAX_DOWNLOAD_BYTES
        };
        #[cfg(test)]
        let most = self.offer_most.unwrap_or(most);
        // A file another command left waiting goes first, saying what it says: this one's notice is
        // for its own file.
        let _ = self.deliver_gp_files(Ok(Value::Null));
        let outer = (self.session.offer_files(Some(most)), self.offering.replace(offered));
        // Run here, not on another thread: its file is offered as it ends.
        let ran = self.run_with_prepared(command, params, AppDispatch::Direct);
        self.session.offer_files(outer.0);
        self.offering = outer.1;
        ran
    }

    /// Says that the host took the download `name`.
    fn offered(name: &str) -> String {
        if cfg!(any(target_os = "android", target_os = "ios")) {
            crate::i18n::fmt("Choose where to save {name}.", &[("name", name)])
        } else {
            crate::i18n::fmt("Download offered: {name}", &[("name", name)])
        }
    }

    /// Offers bytes as a download (web), and says whether the browser accepted the offer.
    /// A failure is notified; acceptance does not confirm that a file was saved.
    pub(crate) fn download_bytes(&mut self, name: &str, bytes: Vec<u8>) -> bool {
        self.download(name, bytes)
    }

    /// Offers bytes as a download (web) and reports whether a download hook exists.
    fn download(&mut self, name: &str, bytes: Vec<u8>) -> bool {
        let name = &*i18n::outgoing(name);
        match &self.services.download {
            Some(d) => {
                if let Err(e) = d(name, Arc::new(bytes)) {
                    self.session.notify(e, true);
                    return false;
                }
                let offered = Self::offered(name);
                self.session.notify(offered, false);
                true
            }
            None => false,
        }
    }

    /// Reports acknowledgment failures even when the engine refuses before command dispatch.
    fn acknowledge_gp_file(&mut self, id: u64, error: Option<&str>) -> Result<Value, String> {
        let mark = self.session.notice_mark();
        let completed = self.session.acknowledge_gp_file(id, error);
        if let Err(error) = &completed {
            self.command_failed("gp.fileDelivered", error, mark);
        }
        completed
    }

    /// Delivers exports from all command entry points, including scripts and the assistant.
    /// The engine records success only after the service submits the file to the host.
    fn deliver_gp_files(&mut self, mut requested: Result<Value, String>) -> Result<Value, String> {
        for (id, name, bytes) in self.session.take_gp_files() {
            let delivered = match &self.services.download {
                Some(download) => download(&name, bytes),
                None => Err(tl!("this build has no download service").into()),
            };
            if delivered.is_ok()
                && let Some(offered) = self.offering.take()
            {
                self.session.notify(offered, false);
            }
            // gp.fileDelivered reports delivery failures itself. The app also reports
            // acknowledgment failures before dispatch, without repeating engine notices.
            // Asked before the acknowledgment forgets the file.
            let export = self.session.is_export_file(id);
            let completed = self.acknowledge_gp_file(id, delivered.as_ref().err().map(String::as_str));
            let result = delivered.and(completed);
            // An export isn't a tool run: the Geoprocessing pane keeps showing the last one.
            if !export {
                self.gp.last = Some(match &result {
                    Ok(_) => (true, self.session.project.gp_history.last().map(|h| h.messages.clone()).unwrap_or_default()),
                    Err(error) => (false, vec![error.clone()]),
                });
            }
            requested = complete_gp_file(requested, id, &result);
        }
        requested
    }

    /// The RustGIS logo as a texture (rasterised once from `rustgis_render::logo`).
    pub fn logo(&mut self, ctx: &egui::Context) -> Option<egui::TextureId> {
        if self.logo.is_none()
            && let Some(pm) = rustgis_engine::render::logo::pixmap(256)
        {
            let img = egui::ColorImage::from_rgba_premultiplied([pm.width() as usize, pm.height() as usize], pm.data());
            self.logo = Some(ctx.load_texture("rustgis-logo", img, egui::TextureOptions::LINEAR));
        }
        self.logo.as_ref().map(|t| t.id())
    }

    /// Paints the logo into `rect`.
    pub fn paint_logo(&mut self, ui: &egui::Ui, rect: egui::Rect) {
        if let Some(id) = self.logo(ui.ctx()) {
            ui.painter().image(id, rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
        }
    }

    /// Whether a layout page is being drawn on its own thread.
    pub fn page_drawing(&self) -> bool {
        self.layout.page_drawing()
    }

    /// The sample "World Atlas" project.
    pub fn with_sample() -> Self {
        // Tests don't depend on the machine's time zone and locale.
        rustgis_engine::sample::apply_view(if cfg!(test) { "default" } else { i18n::AUTO }, "");
        let mut s = Session::new(Project::default());
        let _ = s.run("project.sample", &Value::Null);
        s.mark_saved();
        RustGisApp::new(s)
    }

    /// [`Self::with_sample`] without its disputed areas: tests that list the layers don't depend on
    /// the worldview, which every test in the process shares.
    #[cfg(test)]
    pub(crate) fn with_four_layer_sample() -> Self {
        let mut app = Self::with_sample();
        let ids: Vec<u32> = app.session.map().layers.iter().filter(|l| l.name == "Disputed areas").map(|l| l.id).collect();
        app.session.map_mut().remove_layers(&ids);
        app
    }

    /// Applies the worldview preference, downloading its countries if they aren't at hand; an
    /// untouched sample project's countries follow it.
    fn apply_worldview(&mut self) {
        worldviewui::apply(self);
    }

    /// Reloads available theme files from the user folder, retaining built-ins when it is absent.
    fn load_themes(&mut self) {
        self.load_themes_from(theme::Theme::user_dir().as_deref());
    }

    /// Reads the folder; the stamp is taken first, so a save during the read is picked up next time.
    fn load_themes_from(&mut self, dir: Option<&std::path::Path>) {
        self.themes_stamp = theme::Theme::folder_signature(dir);
        self.themes_revision = self.themes_revision.wrapping_add(1);
        let (themes, errors) = theme::Theme::available_in(dir);
        let notes: Vec<String> = themes.iter().flat_map(|t| t.notes.iter().cloned()).collect();
        // Said before the new lists are kept, so only what the last read did not report is said.
        self.announce_theme_errors(&errors);
        let fresh: Vec<String> = notes.iter().filter(|note| !self.theme_notes.contains(note)).cloned().collect();
        self.announce_theme_notes(&fresh);
        self.themes = themes;
        self.theme_errors = errors;
        self.theme_notes = notes;
        // The choice outlives the file: a theme that stopped loading keeps its name.
        self.sync_named_brightness();
        // Reset so a file that reads differently is applied again on the next frame.
        self.applied_theme = None;
    }

    /// A refused file is said once, with a count; the menu keeps the reason for each.
    fn announce_theme_errors(&mut self, errors: &[String]) {
        let fresh = errors.iter().filter(|e| !self.theme_errors.contains(*e)).count();
        if fresh == 0 {
            return;
        }
        let text = if fresh == 1 {
            tl!("A theme file was refused. Open Settings > Theme for the reason.").to_string()
        } else {
            i18n::fmt("{n} theme files were refused. Open Settings > Theme for the reason.", &[("n", &fresh.to_string())])
        };
        self.session.notify(text, true);
    }

    /// Reports this read's adjustments; folder refreshes filter unchanged notes before calling.
    fn announce_theme_notes(&mut self, notes: &[String]) {
        if !notes.is_empty() {
            let details = notes.iter().take(8).map(String::as_str).collect::<Vec<_>>().join("; ");
            self.session.notify(
                i18n::fmt(
                    "{n} theme adjustment notice(s): {details}. Open Settings > Theme for all details.",
                    &[("n", &notes.len().to_string()), ("details", &details)],
                ),
                false,
            );
        }
    }

    /// Notes `code` as the latest coordinate system used, for the coordinate system boxes, and
    /// keeps the list.
    fn remember_crs(&mut self, code: &str) {
        if crspicker::remember(&mut self.ui.recent_crs, code) {
            self.save_pref(crspicker::RECENT_PREF, &self.ui.recent_crs.join("\n"));
        }
    }

    /// Stars `code`, or takes its star off, and keeps the list.
    pub(crate) fn toggle_favorite_crs(&mut self, code: &str) {
        crsexplorer::toggle(&mut self.ui.favorite_crs, code);
        self.save_pref(crsexplorer::FAVORITES_PREF, &self.ui.favorite_crs.join("\n"));
    }

    /// Forgets the recently used coordinate systems.
    pub(crate) fn clear_recent_crs(&mut self) {
        self.ui.recent_crs.clear();
        self.save_pref(crspicker::RECENT_PREF, "");
    }

    /// [`Self::remember_crs`] for a code the catalog lists (`EPSG:2056`), not a preset or a
    /// PROJ string, which the coordinate system boxes offer otherwise or can't name.
    pub(crate) fn remember_crs_if_listed(&mut self, code: &str) {
        // As the catalog spells it, so `epsg: 2056` and `EPSG:2056` are one system.
        if let Some(found) = rustgis_engine::data::raster::crs_search::lookup(code) {
            let code = found.code.clone();
            self.remember_crs(&code);
        }
    }

    fn save_pref(&self, key: &str, value: &str) {
        if !self.embedded
            && let Some(save) = &self.services.save_pref
        {
            save(key, value);
        }
    }

    /// A file saved as the other brightness takes the interface with it, so name and look agree.
    fn sync_named_brightness(&mut self) {
        if self.ui.theme_name.is_empty() {
            return;
        }
        if let Some(dark) = self.themes.iter().find(|t| t.name == self.ui.theme_name).map(|t| t.dark) {
            if self.ui.dark != dark {
                self.ui.dark = dark;
                self.save_pref("dark", if dark { "true" } else { "false" });
            }
            // The loaded theme owns its brightness; following the platform would overwrite it.
            self.ui.dark_follows_system = false;
        }
    }

    /// Reloads when file names, sizes or modification times change, at most once a second.
    /// A save preserving size and timestamp needs Reload Themes.
    fn refresh_themes(&mut self, ctx: &egui::Context) {
        let Some(dir) = theme::Theme::user_dir() else { return };
        let now = ctx.input(|i| i.time);
        if now >= self.themes_checked + 1.0 {
            self.themes_checked = now;
            if theme::Theme::folder_signature(Some(&dir)) != self.themes_stamp {
                self.load_themes();
            }
        }
        // Zero means no readable folder. Without one, let the app sleep until another event.
        if self.themes_stamp != 0 {
            ctx.request_repaint_after(web_time::Duration::from_secs(1));
        }
    }

    /// The theme drawn: the one named while it loads, else the nearest of the brightness in force.
    fn drawn(&self) -> Option<&theme::Theme> {
        self.themes.iter().find(|t| t.name == self.ui.theme_name).or_else(|| self.themes.iter().find(|t| t.dark == self.ui.dark))
    }

    /// The theme in use: the one named, else the first loaded theme of the current brightness,
    /// which can be a user theme, else the built-in of that brightness.
    pub fn current_theme(&self) -> theme::Theme {
        self.drawn().cloned().unwrap_or_else(|| {
            let builtin = theme::Theme::builtin();
            let wanted = builtin.iter().find(|t| t.dark == self.ui.dark).or_else(|| builtin.first());
            wanted.cloned().unwrap_or(theme::Theme {
                name: "Light".to_string(),
                dark: false,
                tokens: theme::Tokens::light(),
                metrics: theme::Metrics::standard(),
                notes: Vec::new(),
            })
        })
    }

    /// Reads again the settings `keys` the window keeps in memory from the preferences, after a
    /// change made here was dropped because another copy of the app saved them meanwhile
    /// (`Services::overtaken_prefs`), so what the window shows and saves next is that copy's:
    /// the single values the engine drops (`rustgis_engine::prefs::DROPPED_WHEN_OVERTAKEN`), with
    /// what changing each does (the language's fonts, sharp tiles redrawn, grids got) but no save.
    pub(crate) fn reload_prefs(&mut self, keys: &[String]) {
        let load = |app: &Self, key: &str| app.services.load_pref.as_ref().and_then(|load| load(key));
        let mut look = false;
        for key in keys {
            match key.as_str() {
                // Once for both, and without saying again an interface scale held at start.
                "theme" | "dark" | "dark_fallback" | "ui_scale" => look = true,
                "language" => {
                    let lang = load(self, key).unwrap_or_else(|| i18n::AUTO.into());
                    if lang != self.ui.language {
                        self.ui.language = lang;
                        self.language_changed();
                    }
                }
                "start_project" => {
                    self.ui.start_with = load(self, key).map_or(StartWith::Sample, |v| StartWith::from_pref(&v));
                    // A shell without file paths (the web app) can't open a file at start.
                    if self.ui.start_with.opens_a_file() && !self.opens_files() {
                        self.ui.start_with = StartWith::Sample;
                    }
                }
                "last_project" => self.ui.last_project = load(self, key).filter(|p| !p.trim().is_empty()),
                "ask_file_layers" => self.ui.ask_layers = load(self, key).is_none_or(|v| v != "off"),
                "ask_packages_folder" => self.ui.ask_packages_folder = load(self, key).is_some_and(|v| v == "on"),
                "download_datum_grids" => {
                    self.ui.download_grids = load(self, key).is_some_and(|v| v == "on");
                    self.datum_grids_changed();
                }
                rustgis_engine::READ_BUDGET_KEY => readbudgetui::load(self, readbudgetui::OnMissing::Reset),
                pointscaleui::PREF => pointscaleui::load(self),
                scalelistui::PREF => scalelistui::load(self),
                "sharp_tiles" => {
                    self.ui.sharp_tiles = load(self, key).is_none_or(|v| v != "off");
                    self.sharp_tiles_changed();
                }
                "start_projection" => {
                    self.ui.start_projection = load(self, key)
                        .and_then(|code| rustgis_engine::map::Projection::from_code(&code).ok())
                        .map_or_else(String::new, |projection| projection.code());
                }
                "start_extent" => self.ui.start_extent = load(self, key).and_then(|v| parse_extent(&v)),
                _ => {}
            }
        }
        if look {
            self.take_saved_look_with(false);
        }
    }

    /// What a new interface language needs: the fonts for its scripts asked again (those that
    /// failed too) and the map drawn in it.
    fn language_changed(&mut self) {
        let failed_fonts = std::mem::take(&mut self.fonts_failed);
        self.language_coverage = None;
        self.other_scripts_handled.clear();
        self.fonts_requested
            .retain(|n| n.strip_prefix("download-").is_none_or(|script| !failed_fonts.contains(&format!("script-{script}"))));
        self.retry_data_fonts(&failed_fonts);
        self.map.invalidate();
    }

    /// Datum grid downloads switched as `ui.download_grids` says; turned on, the grids the
    /// systems in use already lack are got now, not only those a note says later.
    fn datum_grids_changed(&mut self) {
        rustgis_engine::grids::set_enabled(self.ui.download_grids);
        if self.ui.download_grids {
            self.session.want_grids_in_use();
        }
    }

    /// Raster tiles as sharp as `ui.sharp_tiles` says: the map and an open layout page are drawn
    /// again with tiles at the new detail.
    fn sharp_tiles_changed(&mut self) {
        rustgis_engine::render::rustgis_tiles::template::set_sharp(self.ui.sharp_tiles);
        self.map.invalidate();
        self.layout.redraw();
    }

    /// A saved theme name wins; one that no longer loads follows the system.
    fn take_saved_look(&mut self) {
        self.take_saved_look_with(true);
    }

    /// [`Self::take_saved_look`]; `say_held_scale` says an interface scale held to its range.
    fn take_saved_look_with(&mut self, say_held_scale: bool) {
        let pref = |app: &Self, key: &str| -> Option<String> {
            app.services.load_pref.as_ref().and_then(|load| load(key)).filter(|v| !v.is_empty())
        };
        let wanted = pref(self, "theme");
        let picked = wanted.as_ref().and_then(|name| self.themes.iter().find(|t| t.name == *name).cloned());
        if let Some(picked) = picked {
            self.ui.theme_name = picked.name;
            self.ui.dark = picked.dark;
            self.ui.dark_follows_system = false;
        } else {
            // A saved theme keeps its name until its file loads, so a fixed file is drawn again.
            self.ui.theme_name = wanted.unwrap_or_default();
            if let Some(dark) = pref(self, "dark") {
                // "auto" was Follow the System; a toggle stores the brightness it left.
                self.ui.dark_follows_system = dark == "auto";
                self.ui.dark = if self.ui.dark_follows_system {
                    pref(self, "dark_fallback").map_or(self.ui.dark, |value| value == "true")
                } else {
                    dark == "true"
                };
            } else if !say_held_scale {
                self.ui.dark_follows_system = true;
                self.ui.dark = false;
            }
        }
        let saved = pref(self, "ui_scale");
        let scale = saved.as_deref().and_then(|v| v.parse::<f32>().ok());
        self.ui.interface_scale = scale.map_or(1.0, theme::clamp_scale);
        if say_held_scale && saved.is_some() && scale.is_none_or(|factor| factor != self.ui.interface_scale) {
            i18n::set_current(self.chosen_lang());
            self.session.notify(
                i18n::fmt("Interface scale held to {percent}%", &[("percent", &format!("{:.0}", self.ui.interface_scale * 100.0))]),
                false,
            );
        }
    }

    /// Selects a loaded theme and saves its name and brightness; unknown names leave the choice unchanged.
    fn use_theme(&mut self, name: &str) -> Result<(), String> {
        let Some(picked) = self.themes.iter().find(|t| t.name == name).cloned() else {
            return Err(i18n::fmt("No theme is named {name}.", &[("name", &theme::clip(name))]));
        };
        self.ui.theme_name = picked.name.clone();
        self.ui.dark = picked.dark;
        self.ui.dark_follows_system = false;
        self.save_pref("theme", &picked.name);
        self.save_pref("dark", if picked.dark { "true" } else { "false" });
        Ok(())
    }

    /// Validates a bounded theme file, preserves its source in the user folder, then selects it.
    fn load_theme_file(&mut self, path: &std::path::Path) -> Result<(), String> {
        let said = |reason: &str| i18n::fmt("{path}: {reason}", &[("path", &path.display().to_string()), ("reason", reason)]);
        let text = match theme::read_text(path) {
            Ok(text) => text,
            Err(theme::Over::TooBig) => return Err(theme::too_big(path)),
            Err(theme::Over::Reason(reason)) => return Err(said(&reason)),
        };
        let stem = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        let theme = theme::Theme::parse(&stem, &text).map_err(|e| said(&e))?;
        // Keep the original file text. Remember its notes before reloading so they are announced once.
        let kept = theme.save_user(&text)?;
        self.announce_theme_notes(&theme.notes);
        for note in &theme.notes {
            if !self.theme_notes.contains(note) {
                self.theme_notes.push(note.clone());
            }
        }
        self.load_themes();
        self.use_theme(&theme.name)?;
        let kept = kept.display().to_string();
        let name = theme.name.clone();
        let text = i18n::fmt("Theme {name} loaded and kept at {path}", &[("name", &name), ("path", &kept)]);
        self.session.notify(text, false);
        Ok(())
    }

    fn theme_basemap(&self) -> rustgis_engine::map::Basemap {
        use rustgis_engine::map::Basemap;
        if self.ui.dark { Basemap::Midnight } else { Basemap::Paper }
    }

    /// Sets up the project the app opens with, from the Settings › Start-up preferences; a shell
    /// passes its own overrides (the web app's `?blank`, `?projection=` and `?extent=`). Call it
    /// once, after [`Self::with_services`] and before opening files. The start is not an edit to
    /// undo or save.
    pub fn start(&mut self, overrides: &Start) -> Result<(), String> {
        // Notices written here are shown as written: in the chosen language, not the first
        // frame's default.
        i18n::set_current(self.chosen_lang());
        // A shell's `blank` wins (a file on the command line, `--sample`, the web app's `?blank`).
        let opened = match (overrides.blank, self.ui.start_with.clone()) {
            (Some(true), _) | (None, StartWith::Blank) => {
                self.run("project.new", Value::Null)?;
                if self.ui.dark_follows_system && self.applied_theme.is_none() {
                    self.startup_theme_project = Some((self.session.opened, self.session.basemap_choices()));
                }
                false
            }
            (Some(false), _) | (None, StartWith::Sample) => false,
            // Only when there is a project to skip: Last Project with none yet starts the sample anyway.
            (None, StartWith::Last | StartWith::File(_))
                if overrides.after_crash && (self.ui.last_project.is_some() || self.ui.start_with != StartWith::Last) =>
            {
                let text = i18n::fmt(
                    "RustGIS didn't close properly last time, so it started with the World Atlas instead of your start-up project. Open the project from the Project menu when you're ready.",
                    &[],
                );
                self.session.notify(text, true);
                false
            }
            (None, StartWith::Last) => self.ui.last_project.clone().is_some_and(|path| self.start_project(&path)),
            (None, StartWith::File(path)) => self.start_project(&path),
        };
        // Read on its own thread once the window shows, the start-up project's view and history set
        // first: anything that changed it after the open was asked for would leave the open. The
        // shell's own view is for the project opened, so it is set as that one lands. Read here
        // (tests, the browser), it is opened first, as before.
        let start_path = match (&self.ui.start_with, opened) {
            (StartWith::Last, true) => self.ui.last_project.clone(),
            (StartWith::File(path), true) => Some(path.clone()),
            _ => None,
        };
        let queued = start_path.is_some() && self.reads_off_frame;
        let opened = match &start_path {
            Some(path) if !queued => self.open_start_project(path),
            _ => opened,
        };
        let (mut result, deferred) = self.start_view(overrides, opened, queued);
        if queued && let Some(path) = &start_path {
            if self.open_start_project(path) {
                #[cfg(not(target_arch = "wasm32"))]
                for (command, p) in deferred {
                    readjob::start_view_after_open(self, command, p);
                }
                #[cfg(target_arch = "wasm32")]
                let _ = deferred;
            } else {
                // Refused as it was asked (moved, deleted): the start-up project's own view, then.
                result = self.start_view(overrides, false, false).0;
            }
        }
        result
    }

    /// Sets the start's projection and extent, those for a project `opened` at start or the
    /// Start-up ones, and clears the history: the start is not an edit to undo. A shell's view
    /// for a project still being read (`queued`) is given back to be set once it lands.
    fn start_view(&mut self, overrides: &Start, opened: bool, queued: bool) -> (Result<(), String>, Vec<(&'static str, Value)>) {
        let mut deferred: Vec<(&'static str, Value)> = Vec::new();
        // A project opened at start keeps its own projection and view: the Start-up projection and
        // extent are for the sample and a blank map. A shell's own still apply.
        let code = overrides.projection.clone().unwrap_or_else(|| if opened { String::new() } else { self.ui.start_projection.clone() });
        let mut result = Ok(());
        let mut projected = false;
        if !code.trim().is_empty() {
            let p = serde_json::json!({"type": code});
            if queued {
                deferred.push(("map.projection", p));
                projected = true;
            } else {
                match self.run("map.projection", p) {
                    Ok(_) => projected = true,
                    Err(e) => result = Err(e),
                }
            }
        }
        let extent = match &overrides.extent {
            Some(text) => match parse_extent(text) {
                Some(e) => Some(e),
                None => {
                    result = result.and(Err(format!("extent '{text}' is minLon,minLat,maxLon,maxLat")));
                    self.ui.start_extent
                }
            },
            None if opened => None,
            None => self.ui.start_extent,
        };
        if let Some(e) = extent {
            deferred.push(("map.zoomToExtent", serde_json::json!({"extent": e})));
            // The map view fits it to its size on its first draw: only for the project shown now,
            // not one still being read, whose view is set as it lands.
            if !queued {
                self.ui.start_view = Some(e);
            }
        } else if projected {
            deferred.push(("map.zoomFull", Value::Null));
        }
        if !queued {
            for (command, p) in deferred.drain(..) {
                let _ = self.run(command, p);
            }
        }
        self.session.clear_history();
        self.map.invalidate();
        (result, deferred)
    }

    /// Whether the Start With project at `path` is one to open: only a project file is (a
    /// preference edited by hand can name anything), and one that isn't is said.
    fn start_project(&mut self, path: &str) -> bool {
        if rustgis_engine::project::is_project_file(path) {
            return true;
        }
        let text = i18n::fmt("The start-up project {path} isn't a RustGIS project file.", &[("path", path)]);
        self.session.notify(text, true);
        false
    }

    /// Opens the Start With project. One that doesn't open (moved, deleted, unreadable) leaves
    /// what the app started with and says why; the next start tries again.
    fn open_start_project(&mut self, path: &str) -> bool {
        // Read on its own thread once the window shows, with progress and Cancel; a failure is said
        // as it lands.
        match self.run("project.open", serde_json::json!({"path": path})) {
            Ok(_) => true,
            Err(e) => {
                let text = i18n::fmt("The start-up project {path} didn't open: {error}", &[("path", path), ("error", &e)]);
                self.session.notify(text, true);
                false
            }
        }
    }

    /// Starts command recovery after the desktop shell has opened its startup project.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_recovery_journal(&mut self) {
        autosave::start_journal(self);
    }

    /// As the app closes (the desktop app's `on_exit`): the data sources and other settings left
    /// to save are tried once more, all within `wait` (a second and a half on the desktop) while
    /// another copy of the app keeps the preferences busy. What still isn't saved is logged with
    /// why and said in this session's messages; with the window closing, only the log keeps it.
    pub fn save_prefs_at_exit(&mut self, wait: std::time::Duration) {
        sourcespane::save_prefs_at_exit(self, wait);
    }

    /// Enables foreground recovery for a phone. The store must be in the app's private storage
    /// and must be installed before the first frame, so it can offer the last run's copy.
    /// Call this after [`Self::with_services`], which replaces the entire service bundle.
    pub fn with_edit_recovery(mut self, store: Box<dyn RecoveryStore>) -> Self {
        self.services.recovery = Some(store);
        self.autosave.phone = true;
        autosave::next_offer(&mut self);
        self
    }

    /// A clean exit (the desktop app's `on_exit`): the recovery copy of this run's unsaved work
    /// is removed, as recovery is for a run that didn't close. Call it once, as the app closes.
    pub fn end_autosave(&mut self) {
        autosave::end(self);
    }

    /// The phone's activity ending (Back): submit the latest edit and give the writer a short
    /// chance to finish. The last complete copy stays available for the next launch.
    pub fn finish_recovery_copy(&mut self) {
        autosave::finish(self);
    }

    /// The app closing (the desktop app's `on_exit`): an export still writing is cancelled and
    /// given a moment to stop, so it leaves no temporary file beside its destination.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn end_exports(&mut self) {
        exportjob::stop(self, std::time::Duration::from_secs(5));
        readjob::stop(self, std::time::Duration::from_secs(5));
    }

    /// Draws the map into `ui`, with its compass and scale bar: for a shell that lays out its own
    /// interface ([`RustGisApp::chrome`]). With one in place, the map has no zoom buttons and no
    /// view tabs: the shell offers what it needs of them.
    pub fn map_view(&mut self, ui: &mut egui::Ui) {
        mapview::show(self, ui);
    }

    /// Where a longitude and latitude is on screen (points), in the map as it was last drawn: for
    /// a shell that draws over the map ([`RustGisApp::chrome`]). `None` before the map is drawn,
    /// and for a place the view doesn't show (behind the globe, off the projection).
    pub fn lonlat_to_screen(&self, lon: f64, lat: f64) -> Option<egui::Pos2> {
        let (rect, _) = self.map.view_rect?;
        mapview::lonlat_to_screen(self, rect, rustgis_engine::geom::Coord::new(lon, lat))
    }

    /// Whether background work is running that the user is shown, with its Cancel: an export, a
    /// tool run, a file or a layer being read, a download. A shell that draws its own interface
    /// ([`RustGisApp::chrome`]) shows [`RustGisApp::background_status`] while it is.
    pub fn background_busy(&self) -> bool {
        chrome::background_busy(self)
    }

    /// Whether any work a command started runs on in the background: what [`background_busy`]
    /// shows, except a sort of the table's rows, a tool run or a raster made in the background. The
    /// desktop's run marker keeps the command that started it until then, as that work is what
    /// most often runs out of memory.
    ///
    /// [`background_busy`]: RustGisApp::background_busy
    pub fn work_under_way(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.gp.tool_run.is_some() || self.workflow.job.is_some() {
            return true;
        }
        chrome::command_work_busy(self)
    }

    /// Draws that work's progress and Cancel into `ui`, as the desktop's status bar does; with a
    /// shell's interface in place ([`RustGisApp::chrome`]), at a finger's size.
    pub fn background_status(&mut self, ui: &mut egui::Ui) {
        chrome::background_status(self, ui);
    }

    /// How many rows need attention, open and needs rechecking alike (the count the desktop's
    /// status-bar badge shows), for a shell's own badge ([`RustGisApp::chrome`]). Called each
    /// frame, as that badge is, so the list's Resolved group sees what was fixed.
    pub fn needs_attention_count(&mut self) -> usize {
        diagnosticlog::observe(self)
    }

    /// The badge's words for `count` rows that need attention.
    pub fn needs_attention_label(count: usize) -> String {
        diagnosticlog::badge_label(count)
    }

    /// The Needs attention list, with the rows' actions, for a shell's own sheet: every control at
    /// least `finger` points on a side, and no action that opens a pane the shell doesn't draw.
    pub fn needs_attention_sheet(&mut self, ui: &mut egui::Ui, finger: f32) {
        diagnosticlog::sheet(self, ui, finger);
    }

    /// Opens the reason form of the Exclude on the geometry row of the active map's layer named
    /// `layer`, as its Exclude… does: for the phone's layout check.
    #[cfg(any(test, feature = "testing"))]
    pub fn open_exclude_form(&mut self, layer: &str) {
        // A project just opened clears the forms of the one before it as it is first seen.
        self.ui.resolved_attention.observe(&self.session);
        if let Some(layer) = self.session.map().layer_by_name(layer) {
            self.ui.resolved_attention.excluding =
                Some(diagnosticlog::Excluding::new(layer.instance_id(), diagnosticlog::ExcludeTarget::Row));
        }
    }

    /// Whether an Exclude is asking for its reason: for the phone's layout check.
    #[cfg(any(test, feature = "testing"))]
    pub fn exclude_form_open(&self) -> bool {
        self.ui.resolved_attention.excluding.is_some()
    }

    /// Takes what the system's text field sent back for the reason of an Exclude in
    /// [`Self::needs_attention_sheet`], and gives back the rest.
    pub fn take_typed_reason(&mut self, typed: Vec<rustgis_engine::platform::Typed>) -> Vec<rustgis_engine::platform::Typed> {
        diagnosticlog::take_typed(self, typed)
    }

    /// Whether this shell opens files by path (the desktop app; the web app picks them in the
    /// browser instead).
    pub(crate) fn opens_files(&self) -> bool {
        !cfg!(target_arch = "wasm32") && (self.services.open_async.is_none() || self.services.path_picker)
    }

    /// Settings › Start-up › Last Project: once the open project's file changes, whoever opened
    /// or saved it (the user, the assistant, an attached MCP client), it's the last project, by
    /// its full path (a relative one would depend on where the next start runs from), and first
    /// in the Start page's Recent Projects.
    fn note_last_project(&mut self) {
        if self.session.path == self.seen_project {
            return;
        }
        self.seen_project = self.session.path.clone();
        self.note_recent_project();
        let Some(p) = self.session.path.as_ref().filter(|_| self.opens_files()) else { return };
        let path = std::path::absolute(p).unwrap_or_else(|_| p.clone()).display().to_string();
        if !rustgis_engine::project::is_project_file(&path) || self.ui.last_project.as_deref() == Some(path.as_str()) {
            return;
        }
        if let Some(save) = &self.services.save_pref {
            save("last_project", &path);
        }
        self.ui.last_project = Some(path);
    }

    /// Adds a map feature, delivering its actual outcome to `completed` even when heights read
    /// in the background. A queued acknowledgement is not an edit result. Tables use their own
    /// worker path and are not accepted here.
    pub fn add_map_feature_by_user(&mut self, params: Value, completed: Slot<Landed>) -> Result<Value, String> {
        self.run_surface_edit_by_user("edit.addFeature", params, completed)
    }
    /// Only map feature creation commands may use this completion path; table workers differ.
    pub(crate) fn run_surface_edit_by_user(
        &mut self,
        command: &'static str,
        mut params: Value,
        completed: Slot<Landed>,
    ) -> Result<Value, String> {
        i18n::logical_params(&mut params);
        if !rustgis_engine::cmd::surface::COMMANDS.contains(&command) {
            let error = tl!("This completion path needs a map feature creation command.").to_string();
            *completed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Landed::NotRun(error.clone()));
            return Err(error);
        }
        if params.get("table").is_some_and(|v| !v.is_null()) {
            let error = tl!("This addition needs a map layer, not a table.").to_string();
            *completed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Landed::NotRun(error.clone()));
            return Err(error);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.session.statistics_need_read_ahead(self.reads_off_frame);
        if rustgis_engine::cmd::surface::reads_in_place(&self.session, command, &params)
            && (cfg!(target_arch = "wasm32") || self.reads_off_frame)
        {
            #[cfg(not(target_arch = "wasm32"))]
            let result = readjob::run_with_reply(self, command, params, completed.clone());
            #[cfg(target_arch = "wasm32")]
            let result = surfaceui::start_with_reply(self, command, params, completed.clone());
            if let Err(error) = &result {
                let mut slot = completed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if slot.is_none() {
                    *slot = Some(Landed::NotRun(error.clone()));
                }
            }
            result
        } else {
            let result = self.run_by_user(command, params);
            *completed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Landed::Ran(result.clone()));
            result
        }
    }

    /// Puts the open project first in the Start page's Recent Projects, by its full path. A project
    /// opened or saved by a command run here counts at once, even at the path already open (a
    /// project taken off the list returns); one a script or an agent opened or saved on the session
    /// directly counts once its path is seen, by [`Self::note_last_project`].
    fn note_recent_project(&mut self) {
        let Some(p) = self.session.path.as_ref().filter(|_| self.opens_files()) else { return };
        let path = std::path::absolute(p).unwrap_or_else(|_| p.clone()).display().to_string();
        if backstage::remember_project(&mut self.ui.recent_projects, &path) {
            self.save_recent_projects();
        }
    }

    /// Runs a command the user asked for in the interface (a button, a menu, a shortcut, Command
    /// Search, a file dropped on the window): one that would replace a project with unsaved
    /// changes asks to save them first, and runs once answered; a plugin command with a dialog,
    /// asked for without parameters (`null` or `{}`), opens it. Scripts, the AI Assistant and attached agents run
    /// commands without asking ([`Self::run`]).
    pub fn run_by_user(&mut self, id: &str, params: Value) -> Result<Value, String> {
        // Text still being typed in the Format pane is an unsaved change too: saved first, so the
        // replacement asks about it rather than dropping it (#4062). A shell that doesn't ask
        // (the browser) leaves it as before: a map text's is dropped with a notice.
        if saveprompt::replaces(id) && saveprompt::can_ask(self) {
            graphicformat::commit_drafts(self);
        }
        if saveprompt::asks(self, id) {
            // The dialog already asks about another replacement: this one isn't queued behind
            // it, and says so rather than going nowhere.
            if saveprompt::waiting(self) {
                let e = tl!("Not opened: answer about the unsaved changes first, then open it again.").to_string();
                self.session.notify(e.clone(), true);
                return Err(e);
            }
            let opening_file = self.ui.opening_file;
            // A downloaded project is read, once answered, as received from where it came from.
            let reach = self.session.received_reach();
            saveprompt::ask(self, saveprompt::Discard::Replace(id.to_string(), params, opening_file, reach));
            return Ok(Value::Null);
        }
        // A plugin command with a dialog opens it, from the ribbon, a panel button, Command Search
        // or a shortcut alike (#1547): its Run gives the parameters. `{}` is no parameters too, as
        // for shortcuts (`keymap::Binding::runs`).
        if (params.is_null() || params.as_object().is_some_and(|o| o.is_empty()))
            && let Some(c) = rustgis_engine::plugins::command(id).filter(|c| !c.decl.form.is_empty())
        {
            return plugindialog::open(self, &json!({"plugin": c.plugin.manifest.id, "command": c.decl.id}));
        }
        if id.starts_with(rustgis_engine::plugins::PREFIX) {
            return self.ask_plugin(id, params).map(|()| Value::Null);
        }
        // Calculate Geometry's work grows with the features: on a thread of its own on the desktop,
        // with progress and Cancel; its count said once it lands, or at once where it runs here (#4568).
        if id == "edit.calculateGeometry" {
            // While a project opens, the run below refuses it at once, as before, so the dialog keeps
            // what was entered.
            #[cfg(not(target_arch = "wasm32"))]
            if self.reads_off_frame && !readjob::opening(self) {
                let mut params = params;
                i18n::logical_params(&mut params);
                return readjob::run_then(self, "edit.calculateGeometry", params, Some(geometry_said));
            }
            let result = self.run(id, params);
            geometry_said(self, Landed::Ran(result.clone()));
            return result;
        }
        if id == "raster.imageGrid" {
            #[cfg(not(target_arch = "wasm32"))]
            if self.reads_off_frame {
                return readjob::run_then(self, "raster.imageGrid", params, Some(annotation::show_grid_result));
            }
            let result = self.run(id, params);
            annotation::show_grid_result(self, Landed::Ran(result.clone()));
            return result;
        }
        self.run(id, params)
    }

    /// Asks for plugin command `id`, which may wait for a server: the window says so first
    /// (#1319). Errors before it starts are notices too.
    pub(crate) fn ask_plugin(&mut self, id: &str, mut params: Value) -> Result<(), String> {
        // Kept and run later, past `run`: its parameters are put back in logical order here.
        i18n::logical_params(&mut params);
        let notice_mark = self.session.notice_mark();
        pluginstart::ask(self, id, params).inspect_err(|e| self.command_failed(id, e, notice_mark))
    }

    /// Imports a peer's project without going through User command dispatch or restore memory.
    pub fn open_peer_text(&mut self, text: &str) -> Result<(), String> {
        let report = self.session.open_peer_text(rustgis_engine::Peer::Embedder, text)?;
        assistant::peer_replaced(self);
        self.reset_replaced_project();
        self.sync_after_session_change();
        layoutview::follow_project(self);
        for notice in report.notices() {
            self.session.notify(notice, false);
        }
        Ok(())
    }

    /// Reconciles UI handles (active edit drags, annotations, pending symbology pick, table views)
    /// with the current session after a command or peer project replacement.
    fn sync_after_session_change(&mut self) {
        // Nested commands (including scripts) can replace rows too; never retarget a chosen
        // vertex or held gesture to the replacement feature at the same row.
        crate::vertexedit::cancel_stale_drag(self);
        annotation::sync(self);
        crate::boxedit::cancel_stale(self);
        crate::circleedit::cancel_stale(self);
        // Commands can replace the project, switch maps or change the renderer while the pane
        // is closed. A field picked for the old context must not overwrite the new renderer.
        if self.ui.symbology_pending.as_ref().is_some_and(|pending| !pending.is_current(&self.session)) {
            self.ui.symbology_pending = None;
        }
        // Fields and layers can go while the table is closed: its column views follow them.
        table::prune_views(self);
    }

    /// Clears UI state bound to the previous project after either ordinary or peer replacement.
    fn reset_replaced_project(&mut self) {
        self.ui.web_file = None;
        self.class_color_drag = None;
        self.label_color_drag = None;
        self.label_size_drag = None;
        // A deletion asked for in the old project never reaches a namesake in the new one.
        self.map.deleting = None;
        self.map.cancel_sketch();
        pluginpanel::cancel_pick(self);
        // Nor are a spectral profile's points read on a namesake raster of the new one.
        self.workflow.spectral.clear();
        self.workflow.spectral.clear_zone();
        crate::analysispane::forget_similar(&mut self.workflow);
        crate::analysispane::forget_route(&mut self.workflow);
        crate::analysispane::forget_simulation(&mut self.workflow);
        crate::analysispane::forget_rows(&mut self.workflow);
        (self.workflow.result, self.workflow.error) = (None, None);
        self.ws.task_edit = None;
        self.ws.task_step = 0;
        // A recording's steps name the old project's layers: it ends here, and says so.
        if let Some(steps) = self.ws.recording.take() {
            self.report_skipped_renewals();
            let n = steps.len().to_string();
            let text =
                crate::i18n::fmt("Recording stopped: another project opened, and its {n} steps were for the previous one.", &[("n", &n)]);
            self.session.notify(text, true);
        }
        // A probe still under way is for an address added to the old project: dropped, so
        // its layer never lands in the new one, and said, as a download landing late is. A plugin
        // command waiting for it went with the old project's waits.
        self.retire_reads_of_replaced_project();
    }

    /// Retires the off-frame reads ([`Self::retire_cog_probes`]) of a project an agent or a script
    /// replaced (the MCP relay, the file bridge, a plugin's session), which skips
    /// [`Self::reset_replaced_project`].
    fn follow_project_reads(&mut self) {
        if self.ui.reads_opened != self.session.opened {
            // A profile or an exploration, shown or under way, is of the old project's layer: one under
            // way whatever section is shown now.
            analysispane::forget_rows(&mut self.workflow);
            if matches!(self.workflow.section, "profile" | "explore") {
                (self.workflow.result, self.workflow.error) = (None, None);
            }
            self.retire_reads_of_replaced_project();
        }
    }

    /// Retires the off-frame reads of the project just replaced, noting the one now open.
    fn retire_reads_of_replaced_project(&mut self) {
        self.ui.reads_opened = self.session.opened;
        self.ui.data_links.clear();
        self.ui.starting_link = None;
        self.ui.recorded_downloads.clear();
        self.ui.recorded_url_requests.clear();
        self.retire_cog_probes();
        // A window being read stops at once, its header or tiles not yet asked for never asked
        // for: a window no download claims has no `Still` of its own to say its project is gone,
        // and the next frame's look at its download may come after them. It ends, and is said,
        // as one given up during its read.
        for (.., left, _) in &self.ui.window_reads {
            left.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Reports pending header reads, and Parquet tables being read by range, retired by either
    /// ordinary or peer project replacement: dropped, a table's fetches stop at their next round.
    fn retire_cog_probes(&mut self) {
        self.ui.probed_tables.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let ending = &mut self.ui.table_reads_ending;
        let tables = std::mem::take(&mut self.ui.table_reads).into_iter().map(|t| {
            rustgis_engine::data::source::remote::forget_file(&t.url);
            ending.push(std::sync::Arc::downgrade(&t.slot));
            t.params
        });
        let probes: Vec<Value> = std::mem::take(&mut self.ui.cog_probes).into_iter().map(|(p, ..)| p).chain(tables).collect();
        for p in probes {
            let url = p.get("url").and_then(Value::as_str).unwrap_or("");
            let url = rustgis_engine::sources::address_in_message(url);
            let why = i18n::fmt("{url}: its project was closed while it was read, so it wasn't added", &[("url", &url)]);
            self.landed_in_dialog(&p, Err(&why));
            self.session.notify(why, false);
        }
    }

    /// Says that the open field package's rows couldn't be kept (`offline.keepRows` was refused,
    /// for `why`), and what that means for its return, and lets go of the rows it held for them.
    #[cfg(not(target_arch = "wasm32"))]
    fn keep_refused(&mut self, why: &str) {
        let name = self.session.project.name.clone();
        self.session.forget_field_rows();
        let text = i18n::fmt(
            "The rows field package '{name}' gave couldn't be kept on this device ({why}): Send Field Package sends its whole map, which Bring Back refuses if its offline area has been brought back or synced since the package was made",
            &[("name", &name), ("why", why)],
        );
        self.session.notify(text, true);
    }

    /// Whether Undo does something now: a step to undo, or on the desktop a Move Scan of the Georeference section's scan to leave
    /// (which has no step yet: the shortcut and the buttons are not inert for it).
    pub fn can_undo(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((_, (_, layer), _)) = analysispane::georef_scan_movable(self)
            && self.reads.would_leave_scan_move(layer, &self.session)
        {
            return true;
        }
        self.session.can_undo()
    }

    /// An Undo jump leaves every Move Scan of the Georeference section's scan before its first step: one that landed in the middle of
    /// it would clear Redo and stop the jump short of its state.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn leave_scan_moves_for_jump(&mut self) {
        if let Some((_, (_, layer), _)) = analysispane::georef_scan_movable(self) {
            self.reads.cancel_scan_moves(layer, &self.session, true);
        }
    }

    /// Runs a command by id: `ui.*` here, everything else in the engine.
    pub fn run(&mut self, id: &str, params: Value) -> Result<Value, String> {
        #[cfg(not(target_arch = "wasm32"))]
        if id == "edit.undo"
            && let Some((_, (_, layer), _)) = analysispane::georef_scan_movable(self)
            && self.reads.cancel_scan_moves(layer, &self.session, false)
        {
            // A Move Scan still queued has no step to undo: leaving it was the undo (the status bar says it was cancelled).
            return Ok(json!({"cancelled": chrome::LEFT_MOVE_SCAN}));
        }
        let started = self.holds.start();
        // What a layout command says after reading its element's layers comes with the page's
        // drawing, off this thread (#6128). A script's, model's or notebook's steps say it at once.
        let with_page = if id.starts_with("layout.") { layoutview::checks_with(self) } else { None };
        let before = self.session.check_elements_with_page(with_page);
        let out = panes::without_drag_previews(self, !matches!(id, "edit.undo" | "edit.redo"), |app| app.run_inner(id, params));
        self.session.check_elements_with_page(before);
        if id == "map.selectTiles" && out.is_ok() {
            graphicformat::picked_tile(self);
        }
        if id == "labels.lock" && out.is_ok() {
            // Pressed by hand, Lock takes the view as it is: initialise a newly opened project's
            // waits first so only this map's is forgotten, and keep its camera as pressed (#5115).
            mapview::follow_opened(self);
            let map = self.session.map();
            let (map_id, camera, locked) = (map.instance_id(), map.camera, map.label_display.locked);
            self.map.forget_lock_wait(map_id);
            if locked {
                self.map.note_lock_pressed(map_id, self.session.revision, camera);
            } else {
                self.map.clear_lock_pressed();
            }
        }
        if let Some(text) = self.holds.finish(started, || i18n::fmt_raw("command {id}", &[("id", id)])) {
            self.say_hold(&text);
        }
        out
    }

    /// Warns of a frame, or a command run on this thread, that holds the interface thread past a
    /// limit, naming its slowest steps (see `holdwatch`): at 100 ms in a development build, and at
    /// `RUSTGIS_UI_HOLD_MS` milliseconds when that is set (`0` turns it off). The warnings go to
    /// the standard error and the Messages pane. For the desktop app; the browser has one thread.
    pub fn watch_interface_thread(&mut self) {
        // A value that isn't Unicode is read lossily, so it is refused with a notice, not taken as unset.
        let value = match std::env::var("RUSTGIS_UI_HOLD_MS") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(raw)) => Some(raw.to_string_lossy().into_owned()),
        };
        let (limit, unread) = holdwatch::limit_from(value.as_deref(), cfg!(debug_assertions));
        self.holds.set_limit(limit);
        if let Some(text) = unread {
            self.say_hold(&text);
        }
    }

    /// A `holdwatch` warning, where a developer looks.
    pub(crate) fn say_hold(&self, text: &str) {
        // The desktop app installs no logger, so `log` would reach no one. A failed write to the
        // standard error is ignored (`eprintln!` would panic), and the Messages pane still has it.
        let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("rustgis: {text}\n"));
        self.session.diagnostics.push(rustgis_engine::data::diagnostics::Severity::Warning, "interface", text, "");
    }

    fn run_inner(&mut self, id: &str, mut params: Value) -> Result<Value, String> {
        // Names and values made from interface text are data from here on.
        i18n::logical_params(&mut params);
        // Opened again while it is in a window of its own, the table's window comes forward.
        if id == "table.open" {
            self.table.window.forward = true;
        }
        // So does the layout's, the same layout opened again while it is in its window (another
        // one opened brings it forward too: `layoutview::show_window`).
        if id == "layout.activate" {
            self.layout.window.forward = true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.session.statistics_need_read_ahead(self.reads_off_frame);
        if rustgis_engine::cmd::surface::reads_in_place(&self.session, id, &params)
            && (cfg!(target_arch = "wasm32") || self.reads_off_frame)
            && let Some(command) = rustgis_engine::cmd::surface::COMMANDS.iter().find(|c| **c == id)
        {
            #[cfg(not(target_arch = "wasm32"))]
            return readjob::run(self, command, params);
            #[cfg(target_arch = "wasm32")]
            return surfaceui::start(self, command, params);
        }
        #[cfg(target_arch = "wasm32")]
        if id == "raster.spectral" && rustgis_engine::cmd::imagery::spectral_reads_in_place(&self.session, &params) {
            return spectralui::start(self, params, None);
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(answer) = self.browser_identify(id, &params) {
            return answer;
        }

        #[cfg(not(target_arch = "wasm32"))]
        if id == "identify" && self.reads_off_frame && params.get("defer").and_then(rustgis_engine::cmd::bool_value) != Some(true) {
            return self.identify_in_popup(&params);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.reads_off_frame {
            // Data asked for while a project opens waits for it, to go into it. Repairing a source,
            // adding a service's layer or importing a QGIS project changes the project the open
            // replaces: refused.
            if readjob::opening(self) {
                if matches!(id, "layer.addData" | "layer.addDataBytes" | "layer.addDataText" | "layer.addDatabase" | "layer.addPhotos") {
                    return readjob::hold_for_open(self, id, params);
                }
                // Before the routes below start them (an export, a queued read or table edit, a
                // workflow tool): each would change the project the open replaces. Selecting by
                // radius is declared to change it but only selects, which is fine meanwhile.
                if matches!(id, "service.add" | "layer.repairSource" | "project.importQgis")
                    || (id != "select.byRadius" && rustgis_engine::cmd::spec(id).is_some_and(changes_project))
                {
                    return Err(self.refused_while_opening(id));
                }
            }
            if id == "raster.spectral" && rustgis_engine::cmd::imagery::spectral_reads_in_place(&self.session, &params) {
                return spectralui::start(self, params, None);
            }
            if id == "service.layers" {
                return readjob::run(self, "service.layers", params);
            }
            // An ArcGIS package is unpacked and its datasets listed off the frame (#4650), as the
            // layer picker lists it on a thread of its own.
            if id == "info.fileLayers" && rustgis_engine::cmd::layer::lists_package_ahead(&params) {
                return readjob::run(self, "info.fileLayers", params);
            }
            if id == "service.add" {
                return readjob::run(self, "service.add", params);
            }
            if id == "layer.repairSource" {
                return readjob::run(self, "layer.repairSource", params);
            }
            // Add and reload use the same queue as their pickers, and so does a georeference, one to a file too (#4735).
            // A scan turned by Move Scan makes new pixels from its file (#5932); a move with no turn copies none.
            if let Some(command) = ["layer.addData", "layer.reloadData", "raster.gcpFit", "raster.georeference", "raster.moveScan"]
                .into_iter()
                .find(|command| *command == id)
                // A move asked while a read is under way waits behind it too, so it isn't applied under a turn still running.
                && (command != "raster.moveScan" || params.get("turn").is_some_and(|t| !t.is_null())
                        || rustgis_engine::cmd::imagery::move_scan_makes_pixels(&self.session, &params)
                        || readjob::busy(self))
            {
                return readjob::run(self, command, params);
            }
            // Loading a whole layer and keeping field-package rows both grow with the data.
            if let Some(command) = ["layer.loadAll", "offline.keepRows"].into_iter().find(|command| *command == id) {
                let params = if params.is_null() { json!({}) } else { params };
                return readjob::run(self, command, params);
            }
            // A script with no worker plan keeps its synchronous dispatch. The plan check
            // doesn't admit the command or run any of its lines.
            if id == "script.run" && rustgis_engine::cmd::workflows::script_has_worker(&self.session, &params) {
                return readjob::run(self, "script.run", params);
            }
            // The model worker prepares its tools on a copy. Service-account sign-in reads a
            // key and waits for a token. Browser sign-in still returns the URL synchronously.
            if let Some(command) = ["model.run", "ee.signIn"].into_iter().find(|command| *command == id)
                && (command == "model.run" || rustgis_engine::cmd::ee::service_key_to_read(&params).is_some())
            {
                let params = if params.is_null() { json!({}) } else { params };
                return readjob::run(self, command, params);
            }
            // Earth Engine computes for minutes at a time (#5550).
            if id == "ee.add" {
                return readjob::run(self, "ee.add", params);
            }
            if id == "ee.composite" {
                return readjob::run(self, "ee.composite", params);
            }
            if id == "ee.renew" {
                let params = if params.is_null() { json!({}) } else { params };
                return readjob::run(self, "ee.renew", params);
            }
            // Reading a raster again in its other units reads its whole source.
            if id == "raster.scaled" {
                return readjob::run(self, "raster.scaled", params);
            }
            // Geotagged photos are listed, hashed, parsed and thumbnailed off the frame.
            if id == "layer.addPhotos" {
                return readjob::run(self, "layer.addPhotos", params);
            }
            // A PostGIS database is connected to and its tables probed off the frame, and a DuckDB
            // file's tables converted there (#4605).
            if id == "layer.addDatabase" && rustgis_engine::cmd::layer::reads_database_ahead(&params) {
                return readjob::run(self, "layer.addDatabase", params);
            }
            // SQL queries run DuckDB off the frame unless the SQL pane already ran them (#4846).
            if id == "layer.addSql" && params.get("ran").is_none_or(Value::is_null) {
                return readjob::run(self, "layer.addSql", params);
            }
            // Tasks and notebooks work out their tools and queries off the frame (#4846, #5670).
            if id == "task.run" && rustgis_engine::cmd::items::task_reads_ahead(&self.session, &params) {
                return readjob::run(self, "task.run", params);
            }
            if id == "notebook.run" && rustgis_engine::cmd::notebook::notebook_reads_ahead(&self.session, &params) {
                return readjob::run(self, "notebook.run", params);
            }
            // Parquet files and point clouds are decoded, opened and read off the frame.
            if id == "layer.addDataBytes" && rustgis_engine::cmd::raster::reads_bytes_ahead(&params) {
                return readjob::run(self, "layer.addDataBytes", params);
            }
            // An ASCII grid's text is read off the frame too, as its bytes are.
            if id == "layer.addDataText" && rustgis_engine::cmd::raster::reads_text_ahead(&params) {
                return readjob::run(self, "layer.addDataText", params);
            }
            let archive = match id {
                "map.reloadTiles" => Some("map.reloadTiles"),
                "map.repairTiles" => Some("map.repairTiles"),
                _ => None,
            };
            if let Some(command) = archive {
                return readjob::run(self, command, params);
            }
            if (matches!(id, "edit.convertField" | "edit.addField") || params.get("table").is_some_and(|t| !t.is_null()))
                && let Some((command, _)) = rustgis_engine::cmd::edit::table_edit_in_background(id)
            {
                return readjob::run(self, command, params);
            }
            // Checking a field's clock times against its new time zone goes over every row.
            if id == "edit.fieldTimeZone" {
                return readjob::run(self, "edit.fieldTimeZone", params);
            }
            // Calculate Geometry asked by the Assistant or an attached agent: on a thread of its own
            // as well (#4568). Its reply is theirs; only the user's run says the count, as before.
            if id == "edit.calculateGeometry" {
                return readjob::run(self, "edit.calculateGeometry", params);
            }
            // The topology check's work grows with the layers: on a thread of its own (#1291).
            if id == "topology.validate" {
                let params = if params.is_null() { json!({}) } else { params };
                return readjob::run(self, "topology.validate", params);
            }
            // Comparing a layer with its file hashes the file: on a thread of its own, and what
            // it found said once it lands (Command Search shows no answer).
            if id == "source.syncState" {
                return readjob::run_then(self, "source.syncState", params, Some(sync_state_said));
            }
            // Direct desktop callers receive a queue acknowledgement; callbacks receive the frame.
            // Script lines use engine dispatch and consume their prepared worker results instead.
            if id == "raster.imageGrid" {
                return readjob::run(self, "raster.imageGrid", params);
            }
            if id == "edit.previewShapeConversion" {
                return readjob::run_shape_conversion(self, params);
            }
            // Counting a column goes over every row: the Statistics window shows the landed answer.
            if id == "table.statistics" {
                return readjob::run_then(self, "table.statistics", params, Some(table::statistics_landed));
            }
            // A chart of a layer goes over every row too: the Infographics pane shows the landed answer.
            if id == "info.chart" {
                return readjob::run_info_chart(self, params, infocharts::asking(self));
            }
            // Profiles over a raster read in place show the chart as their file read lands.
            if id.starts_with("profile.")
                && let Some(command) = rustgis_engine::cmd::spec(id).filter(|command| command.declares_background_work())
                && rustgis_engine::cmd::workspace::profile_reads_ahead(&self.session, command.id, &params)
            {
                return workspacepanes::start_profile_read(self, command.id, params);
            }
            if id == "data.similar" {
                return readjob::run(self, "data.similar", params);
            }
            // Profiling or exploring a layer goes over every row of its fields (#5768).
            if let Some(command) = ["data.profile", "data.explore"].into_iter().find(|command| *command == id) {
                return readjob::run(self, command, params);
            }
            // A volume scans its cells, and a layer read in place has its file read (#5183).
            if id == "raster.measure" && rustgis_engine::cmd::imagery::measure_reads_ahead(&self.session, &params) {
                return readjob::run(self, "raster.measure", params);
            }
            if id == "layer.sizeBy" {
                return readjob::run(self, "layer.sizeBy", params);
            }
            // A line of sight over a raster read in place reads its file along the line (#4597).
            if id == "analysis.lineOfSight" && rustgis_engine::cmd::workflows::line_of_sight_reads_ahead(&self.session, &params) {
                return readjob::run(self, "analysis.lineOfSight", params);
            }
            // Routing builds and searches the line network off the window thread, with progress and Cancel.
            if id == "analysis.route" {
                return readjob::run(self, "analysis.route", params);
            }
            // Simulation tries random places in every polygon, so it runs there too (#5622).
            if id == "analysis.simulate" {
                return readjob::run(self, "analysis.simulate", params);
            }
            // Zooming to a layer read in place measures the features its definition query shows
            // (#4301): the database asked, on a thread of its own.
            if let Some(command) = rustgis_engine::cmd::shown::COMMANDS.into_iter().find(|c| *c == id)
                && rustgis_engine::cmd::shown::measures(&self.session, command, &params)
            {
                return readjob::run(self, command, params);
            }
            // Applying or pasting a symbology that reads `$area` on a layer whose counts aren't
            // cached yet scans off the window thread, with Cancel (#4381).
            if let Some(command) = rustgis_engine::cmd::design::AREA_COMMANDS.into_iter().find(|c| *c == id)
                && rustgis_engine::cmd::design::measures_ambiguous_areas(&self.session, command, &params)
            {
                let params = if params.is_null() { json!({}) } else { params };
                return readjob::run(self, command, params);
            }
            // Selecting by radius measures every drawn feature: on a thread of its own (#3241).
            if id == "select.byRadius" {
                return readjob::run(self, "select.byRadius", params);
            }
            // Attribute selection and filtered Select All / Switch Selection evaluate expressions
            // per row: on a thread of their own when needed, inline when unfiltered or on a
            // standalone table / invalid clause (#5847). A large selection is copied there too.
            if let Some(command) =
                ["select.byAttributes", "select.all", "select.switch", "select.layerFromSelection"].into_iter().find(|c| *c == id)
            {
                if params.is_null() {
                    params = json!({});
                }
                if rustgis_engine::cmd::select::reads_ahead(&self.session, command, &params) {
                    return readjob::run(self, command, params);
                }
            }
            // Reading a style's file and its images' files: on a thread of its own, with Cancel.
            if id == "style.importQgis" {
                return readjob::run(self, "style.importQgis", params);
            }
            // Importing a project reads its files and asks its services for their layers: on a copy
            // of the session on a thread of its own, with progress and Cancel (#2476).
            if id == "project.importQgis" {
                return readjob::run(self, "project.importQgis", params);
            }
            // Opening a project reads and parses its file, up to a gigabyte, on a thread of its own,
            // with progress and Cancel; the project is put in place as it lands.
            if id == "project.open" {
                return readjob::run(self, "project.open", params);
            }
            // Publishing to GeoLens exports the layer and talks to the server: on a thread of its
            // own, with progress and Cancel, the connection's login opened first as the command
            // opens it when it runs here.
            if let Some(command) = ["share.analyzeGeoLens", "share.publishGeoLens"].into_iter().find(|c| *c == id) {
                return self.dispatch_background_start(command, params, |app, command, params| {
                    rustgis_engine::cmd::geolens::open_login(&mut app.session, &params)?;
                    exportjob::start(app, command, params)
                });
            }
            // The same writer the export dialogs use. Save offered to a download service and
            // conversion returning text need their inline answers. A map export waits inline
            // for a pending style view, which must move the map before the export captures it.
            let export_inline = match id {
                "project.save" | "project.saveAs" => self.services.download.is_some(),
                // Without a path these answer with the text, on this thread and without Cancel: a
                // text answer has no background path to take it, and a mesh is capped at a million
                // vertices.
                "data.convert" | "imagery.mesh" => params.get("path").and_then(Value::as_str).is_none(),
                "share.exportMap" if self.session.style_view.is_some() => {
                    if let Err(error) = exportjob::idle(self) {
                        let mark = self.session.notice_mark();
                        self.command_failed(id, &error, mark);
                        return Err(error);
                    }
                    true
                }
                _ => false,
            };
            if !export_inline && let Some((command, _)) = rustgis_engine::cmd::exports::runs_in_background(id) {
                let params = if params.is_null() && matches!(command, "source.publish" | "pg.exportLayer") { json!({}) } else { params };
                return self.dispatch_background_start(command, params, exportjob::start);
            }
            // A command that makes a raster grows with its input: on a thread of its own, its
            // progress and Cancel in the Workflows pane, when asked here (Command Search; the
            // Assistant runs its commands on the session). Run again with what it made (`ran`),
            // it adds the raster here.
            if params.get("ran").is_none_or(Value::is_null)
                && let Some((command, name)) = rustgis_engine::cmd::workflows::runs_in_background(id)
            {
                return self.dispatch_background_start(command, params, |app, command, params| {
                    analysispane::start_from_dispatch(app, command, name, params)
                });
            }
            // Placing labels and building annotations can hold the window even when all
            // features are already in memory (#4601).
            if id == "labels.convert" {
                return readjob::run(self, "labels.convert", params);
            }
            // Counting placed/unplaced labels draws a frame of vector layers (#4950).
            if id == "labels.report" {
                let params = if params.is_null() { json!({}) } else { params };
                return readjob::run_then(self, "labels.report", params, Some(label_report_said));
            }
        }
        // While a project is read to open, the one it replaces doesn't change: what changed would
        // be lost, or keep the open from landing. Looking around, Add Data (which waits for the
        // open and goes into its project) and replacing it again are fine.
        if reading_a_project(self) && rustgis_engine::cmd::spec(id).is_some_and(changes_project) {
            return Err(self.refused_while_opening(id));
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        if self.probe_background_dispatch {
            return Ok(Value::Null);
        }
        self.run_with_prepared(id, params, AppDispatch::Direct)
    }

    /// Lets the dispatch test observe the starter reached without preparing or running a job.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    fn probed_background_start(&self, command: &str) -> Option<Result<Value, String>> {
        self.probe_background_dispatch.then(|| Ok(json!(command)))
    }

    /// Generic browser Identify uses the popup's asynchronous pixel reader, just as Explore does.
    /// Explicitly deferred calls keep returning candidates without starting a read.
    #[cfg(any(target_arch = "wasm32", test))]
    fn browser_identify(&mut self, id: &str, params: &Value) -> Option<Result<Value, String>> {
        if id != "identify" || params.get("defer").and_then(rustgis_engine::cmd::bool_value) == Some(true) {
            return None;
        }
        Some(self.identify_in_popup(params))
    }

    fn identify_in_popup(&mut self, params: &Value) -> Result<Value, String> {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        if let Some(answer) = self.probed_background_start("identify") {
            return answer;
        }
        let mark = self.session.notice_mark();
        let ahead = rustgis_engine::cmd::reads::read_ahead(&mut self.session, "identify", params).inspect_err(|error| {
            // The last click's answer isn't this one's: it closes, as Explore's does.
            self.map.popup = None;
            self.command_failed("identify", error, mark);
        })?;
        let info = ahead.identify_candidates().cloned().unwrap_or(Value::Null);
        let coord = |key| params.get(key).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())));
        if let (false, Some(lon), Some(lat)) = (info.is_null(), coord("lon"), coord("lat")) {
            let map = self.session.project.active_map;
            let mut popup = mapview::Popup::new(info.clone(), rustgis_engine::geom::Coord::new(lon, lat), map, self.session.opened);
            popup.capture_layers(self.session.map());
            self.map.popup = Some(popup);
            mapview::start_pixel_read(self, ahead);
        } else {
            self.map.popup = None;
        }
        Ok(info)
    }

    /// `id` refused as it would change the project another replaces as it opens: said, as the
    /// controls that ask for it (the Format pane's) don't say what they're answered.
    fn refused_while_opening(&mut self, id: &str) -> String {
        let error = tl!("A project is opening: wait for it, or cancel it, then try again.").to_string();
        let mark = self.session.notice_mark();
        self.command_failed(id, &error, mark);
        error
    }

    /// Reports a start refusal in Messages and the failure toast, with what it left.
    #[cfg(not(target_arch = "wasm32"))]
    fn dispatch_background_start(
        &mut self,
        command: &'static str,
        params: Value,
        start: impl FnOnce(&mut Self, &'static str, Value) -> rustgis_engine::CmdResult,
    ) -> rustgis_engine::CmdResult {
        #[cfg(test)]
        if let Some(answer) = self.probed_background_start(command) {
            return answer;
        }
        let mark = self.session.begin_background_start(command, &params);
        let result = start(self, command, params);
        if let Err(error) = &result {
            let text = rustgis_engine::Session::redacted(error);
            log::info!("{command}: {}", text.as_str());
        }
        self.session.end_background_start(mark, &result);
        result
    }

    /// Keeps a window (`ui.*`) command's own failure with its notice, as a command's is kept, so
    /// its toast names it, and the layer its parameters name. Only for one with a name to say
    /// (Command Search lists it), and only when no command it ran has said what failed already.
    /// What it left isn't said: a window command can write files and run commands of its own.
    fn keep_window_failure(&mut self, id: &str, params: &Value, error: &str, mark: u64) {
        let Some(command) = uicmds::ui_command(id).filter(|command| command.label.is_some()) else { return };
        if self.session.notices_since(mark).iter().any(|notice| notice.error && notice.failed().is_some()) {
            return;
        }
        let map = self.session.map().instance_id();
        let layer = params
            .get("layer")
            .filter(|layer| !layer.is_null())
            .and_then(|_| self.session.layer_id(params).ok())
            .and_then(|layer| self.session.map().layer(layer))
            .map(|layer| layer.instance_id());
        let on = self.session.started_on(self.session.opened, map, layer);
        self.session.keep_failure_as(mark, command.id, error, on, None, rustgis_engine::data::cmd_error::Outcome::NotStated);
    }

    /// Runs `id` for a control that shows no answer (a map tool, the map's menu): a failure is
    /// said once, as the dispatch said it, with what it left, and one refused before it ran too.
    pub(crate) fn run_said(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let mark = self.session.notice_mark();
        let result = self.run(id, params);
        if let Err(error) = &result {
            self.command_failed(id, error, mark);
        }
        result
    }

    /// Reports failures before engine dispatch as well as execution, without repeating its notice.
    fn command_failed(&mut self, id: &str, error: &str, notice_mark: u64) {
        let text = rustgis_engine::Session::redacted(error);
        log::info!("{id}: {}", text.as_str());
        if !self.session.notices_since(notice_mark).iter().any(|notice| notice.error && notice.text == text.as_str()) {
            self.session.notify_redacted(text, true);
        }
    }

    /// Runs an engine-admitted delayed command with the app's usual delivery and recording.
    fn run_prepared(&mut self, id: &str, params: Value, prepared: rustgis_engine::policy::PreparedCommand) -> Result<Value, String> {
        self.run_with_prepared(id, params, AppDispatch::Prepared(Box::new(prepared)))
    }

    /// Lands an admitted read through the same notices, recording and preferences as a command.
    /// `map` is the map (its identity) its layer is in when that need not be the active one (a Zoom
    /// Frame's frame map): its recorded step names the layer there.
    /// `file` is the file it adds, as its failure names it (see [`diagnosticlog::added_file`]), and
    /// `layer` the layer (its live identity) it was asked for.
    fn run_read(
        &mut self,
        id: &str,
        params: Value,
        read: rustgis_engine::cmd::reads::Read,
        map: Option<u64>,
        file: Option<String>,
        layer: Option<u64>,
    ) -> Result<Value, String> {
        self.run_with_prepared(id, params, AppDispatch::Read(Box::new(read), map, file, layer))
    }

    /// Keeps direct, prepared and resolved-service dispatch within the same UI lifecycle.
    fn run_with_prepared(&mut self, id: &str, params: Value, dispatch: AppDispatch) -> Result<Value, String> {
        panes::without_drag_previews(self, !matches!(id, "edit.undo" | "edit.redo"), |app| {
            app.run_with_prepared_inner(id, params, dispatch)
        })
    }

    fn run_with_prepared_inner(&mut self, id: &str, mut params: Value, dispatch: AppDispatch) -> Result<Value, String> {
        if id == "edit.addPoint"
            && let AppDispatch::Read(read, ..) = &dispatch
            && read.creates_point_layer()
            && let Some(params) = params.as_object_mut()
        {
            params.insert("newLayer".into(), Value::Bool(true));
        }
        let _diagnostics = self.session.diagnostics.enter();
        if !matches!(id, "ui.menu" | "ui.ribbon" | "ui.language" | "ui.worldview") {
            self.ui.ribbon_peek = false;
        }
        // Read before the command runs: removing or renaming the active layer changes it.
        let active = match &dispatch {
            _ if self.ws.recording.is_none() => None,
            // A Zoom Frame's layer is in its frame's map, kept by its identity, which need not be
            // the active one (nor the open layout's) when it lands.
            AppDispatch::Read(_, Some(map), ..) => {
                self.session.project.maps.iter().find(|m| m.instance_id() == *map).and_then(|m| Self::layer_named_in(m, &params))
            }
            // A read on a thread bound to its layer's id (`readjob`): the step names the layer, as
            // every step does, so it replays on that layer by name. One given no layer names the
            // layer it acts on, as a command run here does.
            AppDispatch::Read(_, None, ..) => self.layer_named(&params).or_else(|| self.layer_acted_on(id, &params)),
            _ => self.layer_acted_on(id, &params),
        };
        // A step being edited is known by its place in the task: Undo or Redo of a move or a
        // deletion would leave that place naming another step.
        // What is compared: the task's length and the step at the edit's place (its words and
        // command, not its parameters, which may be large).
        let task_steps = |app: &Self| {
            let task = app.session.project.tasks.iter().find(|t| t.name == app.ws.task)?;
            let at = app.ws.task_edit.as_ref().and_then(|e| task.steps.get(e.0));
            Some((task.steps.len(), at.map(|s| (s.title.clone(), s.instructions.clone(), s.command.clone()))))
        };
        let steps_before = (matches!(id, "edit.undo" | "edit.redo") && self.ws.task_edit.is_some()).then(|| task_steps(self)).flatten();
        // Element ids are per layout: keep the selection while the same layout is open.
        let open_layout =
            |app: &Self| app.session.active_layout.and_then(|at| app.session.project.layouts.get(at)).map(|layout| layout.instance_id());
        let layout_before = open_layout(self);
        let notice_mark = self.session.notice_mark();
        // A plugin's command that adds data by address doesn't freeze the app: the download is
        // left for the frame loop (`ui.addUrl`), as in the browser.
        let in_place = matches!(&dispatch, AppDispatch::InPlace(_));
        let resolved_lineage = match &dispatch {
            AppDispatch::ResolvedTiles { crossed_origin, .. } => Some(*crossed_origin),
            _ => None,
        };
        // What a watched file a save or export writes holds just before it does.
        #[cfg(not(target_arch = "wasm32"))]
        let before_write = diskwatch::before_write(self, id, &params);
        // Discard Edits reads its table as it runs: what the file holds now is what it reads.
        #[cfg(not(target_arch = "wasm32"))]
        if id == "gpkg.discardEdits" {
            diskwatch::reading(self, id, &params);
        }
        self.session.new_map_basemap = Some(self.theme_basemap());
        let before_url_keys: Option<(Option<Vec<u64>>, std::collections::HashSet<u64>)> =
            self.ws.recording.is_some().then(|| (self.session.track_url_requests(), self.session.queued_url_keys().into_iter().collect()));
        // Work started in the background lands as the command asked for (a download as the
        // command that asked for it, not the step that adds what came), its failure kept with
        // what it left and what it was to add, as a command's run here is.
        let asked = rustgis_engine::cmd::spec(id).map(|spec| spec.id);
        let land = |app: &mut Self,
                    asked: Option<&'static str>,
                    file: Option<String>,
                    layer: Option<u64>,
                    f: &mut dyn FnMut(&mut Session) -> Result<Value, String>| {
            match asked {
                Some(asked) => app.session.land_detailed(id, &params, asked, file, layer, |s| f(s)).map_err(String::from),
                None => f(&mut app.session),
            }
        };
        let mut r = match dispatch {
            AppDispatch::Prepared(prepared) => self.session.run_prepared_detailed(*prepared).map_err(String::from),
            AppDispatch::InPlace(n) => {
                // Asked before landing takes the claim: a STAC asset is said as Add STAC Asset.
                let by = match self.session.download_asked(n) {
                    Some((command, _)) => command,
                    None => asked,
                };
                land(self, by, diagnosticlog::added_file(id, &params), None, &mut |s| s.add_in_place_for(n, &params))
            }
            AppDispatch::Download(n) => {
                // A download no claim holds is the window's own Add Data From URL's.
                let by = match self.session.download_asked(n) {
                    Some((command, _)) => command,
                    None => rustgis_engine::cmd::spec("layer.addUrl").map(|spec| spec.id),
                };
                land(self, by, diagnosticlog::added_file(id, &params), None, &mut |s| s.complete_download(n, &params))
            }
            AppDispatch::Read(read, _, file, layer) => {
                let mut read = Some(*read);
                land(self, asked, file, layer, &mut |s| match read.take() {
                    Some(read) => rustgis_engine::cmd::reads::read_land(s, read),
                    None => Err(tl!("This read was already started").to_string()),
                })
            }
            AppDispatch::ResolvedTiles { template, crossed_origin } => {
                land(self, asked, diagnosticlog::added_file(id, &params), None, &mut |s| {
                    rustgis_engine::cmd::service::add_resolved_tiles(s, &params, &template, crossed_origin)
                })
            }
            AppDispatch::Direct if id.starts_with("ui.") => {
                let result = self.run_ui(id, &params);
                // A relay can create a map directly in the session before the next frame.
                self.session.new_map_basemap = Some(self.theme_basemap());
                if let Err(error) = &result {
                    self.keep_window_failure(id, &params, error, notice_mark);
                }
                result
            }
            AppDispatch::Direct if id.starts_with(rustgis_engine::plugins::PREFIX) => {
                self.session.run_detailed_leaving_downloads(id, &params).map_err(String::from)
            }
            // What the failure left and what it was about go with its notice, for its toast and
            // History entry; the error itself is its text, as from every other path.
            AppDispatch::Direct => self.session.run_detailed(id, &params).map_err(String::from),
        };
        r = self.deliver_gp_files(r);
        // A reload acknowledges what it read; a save into a watched file is RustGIS's own write.
        #[cfg(not(target_arch = "wasm32"))]
        match &r {
            Ok(answer) => diskwatch::ran(self, id, &params, answer, before_write),
            Err(_) if matches!(id, "layer.reloadData" | "map.reloadTiles" | "gpkg.discardEdits") => diskwatch::not_read(self, id, &params),
            Err(_) => {}
        }
        if r.is_ok() && id == "tool.set" {
            self.map.cancel_sketch();
            // Esc chooses Explore: a plugin's pick stops waiting for the map, as for any tool.
            pluginpanel::cancel_pick(self);
            // And so does a row's Edit in the Georeference section: the key never reaches that pane.
            analysispane::georef_end_edit_and_selection(&mut self.workflow);
        }
        if let Err(e) = &r {
            self.command_failed(id, e, notice_mark);
        }
        // A field package from home opened: the rows it gave are kept on a thread of their own,
        // with progress and Cancel, rather than as it opens.
        #[cfg(not(target_arch = "wasm32"))]
        if r.is_ok()
            && id == "project.open"
            && self.reads_off_frame
            && self.session.field_rows_waiting()
            && let Err(e) = readjob::run(self, "offline.keepRows", json!({}))
        {
            self.keep_refused(&e);
        }
        // A project replacing this one hasn't been saved in the browser yet (opening a file
        // names it again, including when deferred through the save prompt).
        if r.is_ok() && matches!(id, "project.new" | "project.sample" | "project.open" | "project.openText" | "project.fromTemplate") {
            self.reset_replaced_project();
            // Only a file the user opened names the browser file, not project text a script,
            // Command Search or the Assistant opened.
            if id == "project.openText" && self.ui.opening_file {
                self.ui.web_file = Some(format!("{}.rgis", self.session.project.name));
            }
        }
        self.sync_after_session_change();
        // Undo and redo can move vertices: an index chosen before may now name another vertex.
        // A step moved or deleted, from the pane, Command Search, the assistant or a script: the
        // step being edited (and the current one) follow it, so Save writes where it was typed.
        if r.is_ok() && matches!(id, "task.moveStep" | "task.removeStep") {
            let tasks = &self.session.project.tasks;
            // The task it acted on, as the command reads it: named, else the last one.
            let acted = match params.get("task").and_then(Value::as_str) {
                Some(n) => tasks.iter().find(|t| t.name.eq_ignore_ascii_case(n)),
                None => tasks.last(),
            };
            let index = |k: &str| params.get(k).and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok());
            if acted.is_some_and(|t| t.name == self.ws.task)
                && let Some(step) = index("step")
            {
                match index("to") {
                    Some(to) if id == "task.moveStep" => workspacepanes::follow_move(self, step, to),
                    _ if id == "task.removeStep" => workspacepanes::follow_delete(self, step),
                    _ => {}
                }
            }
        }
        if open_layout(self) != layout_before {
            self.layout.selected = None;
        }
        // A project this command opened: a layout element's selection and the text typed into its
        // fields stay with the old one.
        layoutview::follow_project(self);
        if r.is_ok() && matches!(id, "edit.undo" | "edit.redo") {
            crate::vertexedit::choose(self, None);
            // What is held while history is undone (a shape, a text, a label) is no longer what was
            // grabbed. (An undo run by a relay, a plugin or a script ends it where those run.)
            self.map.cancel_graphic_drags();
            self.map.cancel_label_drag();
            if let Some(before) = steps_before
                && task_steps(self).is_none_or(|now| now != before)
            {
                self.ws.task_edit = None;
                self.session.notify(tl!("The task's steps changed, so the step being edited was closed: edit it again."), false);
            }
            let n = self.session.project.tasks.iter().find(|t| t.name == self.ws.task).map_or(0, |t| t.steps.len());
            self.ws.task_step = self.ws.task_step.min(n.saturating_sub(1));
        }
        // Choosing a tool, Text included, drops a value picked under Dynamic Text
        // (`ui.dynamicText` picks it after choosing the tool).
        if r.is_ok() && id == "tool.set" {
            self.ui.dynamic_text = None;
        }
        // A queued window or vector-area import records its step when layer.addDownload adds the
        // result (covering both vector `bbox` reads and deferred raster `bbox` reads in the
        // browser or `leave_downloads`).
        let queued_window = id == "layer.addUrl"
            && r.as_ref().is_ok_and(|answer| answer["pending"] == true)
            && params.get("bbox").is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        let (before_url_keys, touched_requests) = match before_url_keys {
            Some((prev, before)) => (Some(before), self.session.take_last_url_requests(prev)),
            None => (None, Vec::new()),
        };
        if let (Some(before), Some(rec_gen)) = (before_url_keys, self.current_recording_gen()) {
            for key in self.session.queued_url_keys() {
                if !before.contains(&key) {
                    self.ui.recorded_url_requests.insert(key, rec_gen);
                }
            }
            // Also track a recording that joins an existing queued or in-flight request (same
            // URL + params re-issued after recording started, #5114).
            for number in touched_requests {
                if let Some(key) = self.session.queued_url_key_for_request(number) {
                    self.ui.recorded_url_requests.insert(key, rec_gen);
                }
                for (dl_id, _, p, _, _, _) in &self.ui.window_reads {
                    if p.get("request").and_then(Value::as_u64) == Some(number) {
                        self.ui.recorded_downloads.insert(*dl_id, rec_gen);
                    }
                }
                for t in &self.ui.table_reads {
                    if t.params.get("request").and_then(Value::as_u64) == Some(number) {
                        self.ui.recorded_downloads.insert(t.id, rec_gen);
                    }
                }
            }
        }
        if r.is_ok() && !queued_window {
            if resolved_lineage == Some(true) {
                if self.ws.recording.is_some() {
                    self.session.notify(
                        tl!(
                            "This service layer isn't recorded: its tile discovery crossed origins, and a task could use a different login."
                        ),
                        false,
                    );
                }
            } else if resolved_lineage == Some(false) {
                // A saved connection can replay its same-origin discovery with its current login;
                // runtime bearer wrappers themselves must never become recorded parameters.
                let mut replay = params.clone();
                if params.get("connection").and_then(Value::as_str).is_some_and(|id| !id.is_empty()) {
                    for key in ["url", "source_url", "tiles"] {
                        if let Some(url) = params.get(key).and_then(Value::as_str) {
                            replay[key] = json!(rustgis_engine::render::rustgis_tiles::logins::inner(url));
                        }
                    }
                }
                self.record_step(id, &replay, active);
            } else if in_place {
                // The request number correlates this delivery; replay starts a fresh request.
                let mut replay = params.clone();
                if let Some(object) = replay.as_object_mut() {
                    object.remove("request");
                }
                self.record_step(id, &replay, active);
            } else if id == "ee.renew" && self.ws.recording.is_some() {
                if let Ok(answer) = &r
                    && let Some(replay) = self.recorded_ee_renew_params(&params, answer)
                {
                    self.record_step(id, &replay, active);
                }
            } else {
                self.record_step(id, &params, active);
            }
        }
        if r.is_ok() && matches!(id, "project.open" | "project.save" | "project.saveAs") {
            self.note_recent_project();
        }
        self.note_last_project();
        // Sources added, saved or made favourites are kept with the preferences.
        sourcespane::save(self);
        sourcespane::save_connections(self);
        self.save_raster_defaults();
        self.save_layout_favourite();
        self.save_relief_presets();
        r
    }

    /// The first skip was reported immediately so the user could rename the layer and retry.
    /// Count further skips only when the recording really ends, including on project replacement.
    fn report_skipped_renewals(&mut self) {
        let n = std::mem::take(&mut self.ws.recording_skipped_renewals);
        if n > 1 {
            self.session.notify(
                crate::i18n::fmt(
                    "Recording skipped {n} Earth Engine renewals because the requested layers could not be identified uniquely.",
                    &[("n", &n.to_string())],
                ),
                false,
            );
        }
    }

    /// Record the layer that actually received the map. Even an explicit index can be
    /// stale after a reorder while Earth Engine was making the map.
    fn recorded_ee_renew_params(&mut self, params: &Value, answer: &Value) -> Option<Value> {
        let tiles = &self.session.map().tiles;
        let index = usize::try_from(answer.get("index")?.as_u64()?).ok()?;
        let tile = tiles.get(index)?;
        // Keep a positional request positional, even when another layer has the same name.
        if params
            .get("index")
            .is_some_and(|v| v.is_number() || v.as_str().is_some_and(|n| n.trim().parse::<f64>().is_ok_and(f64::is_finite)))
        {
            return Some(json!({"index": index}));
        }
        // Follow the engine's name-before-ID precedence. Only an implicit selection may
        // switch between ID and name: a saved task can run in a different project.
        let by_name = params.get("name").is_some_and(Value::is_string);
        let by_id = !by_name && params.get("id").is_some_and(Value::is_string);
        if !by_name && !tile.id.is_empty() && tiles.iter().filter(|t| t.id == tile.id).count() == 1 {
            return Some(json!({"id": tile.id}));
        }
        let name = &tile.name;
        if !by_id && !name.is_empty() && name.trim() == name && tiles.iter().filter(|t| t.name.eq_ignore_ascii_case(name)).count() == 1 {
            return Some(json!({"name": name}));
        }
        self.ws.recording_skipped_renewals = self.ws.recording_skipped_renewals.saturating_add(1);
        if self.ws.recording_skipped_renewals == 1 {
            self.session.notify(
                tl!("Renewal wasn't recorded because the layer could not be identified uniquely. Renew it by a unique name or index."),
                false,
            );
        }
        None
    }

    /// The name of the active layer, when command `id` would act on it for want of a `layer`
    /// (an `enabled` predicate gets the session shared, `&Session`, so asking twice changes
    /// nothing; what it says when disabled doesn't matter here):
    /// it takes a `layer` and needs an active one to be enabled, or is one of those that
    /// default to it while enabled without one. Elsewhere `layer` names something else (a file's
    /// layer for Add Data, a service's), and a layer the command names is its own.
    /// Also whether another layer has that name, so the step would replay on the first of them.
    fn layer_acted_on(&mut self, id: &str, params: &Value) -> Option<(String, bool)> {
        // Terrain with nothing named, while none is on, takes the active raster: named, so the
        // step replays on that DEM (a change of exaggeration on a terrain already on names none).
        if id == "map.terrain" {
            let named = ["layer", "tiles"].iter().any(|k| params.get(*k).is_some_and(|v| !v.is_null()))
                || params.get("off").and_then(serde_json::Value::as_bool) == Some(true);
            let map = self.session.map();
            if named || map.view.terrain.is_some() {
                return None;
            }
            let name = self.session.active_layer.and_then(|l| map.layer(l)).filter(|l| l.raster.is_some()).map(|l| l.name.clone())?;
            let shared = map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(&name)).count() > 1;
            return Some((name, shared));
        }
        // A STAC search reads the active layer only to take its selection as the search area
        // (`intersects: "selection"`, compared as the engine does), so a bbox or GeoJSON search
        // names none.
        if id == "stac.search"
            && !params.get("intersects").and_then(Value::as_str).is_some_and(|v| v.trim().eq_ignore_ascii_case("selection"))
        {
            return None;
        }
        // A data cube's trend or summary reads the active layer only when nothing else names its
        // data: a catalogue's entry (`cube`, which refuses a `layer` beside it when it runs again),
        // layers, a STAC collection or a Zarr store (#4510).
        if matches!(id, "cube.trend" | "cube.reduce")
            && ["cube", "layers", "collection", "path", "url"].iter().any(|k| params.get(*k).is_some_and(|v| !v.is_null()))
        {
            return None;
        }
        // An edit of a standalone table acts on the table, not the active layer: a step naming
        // both would be refused when it runs again.
        if id.starts_with("edit.") && params.get("table").is_some_and(|t| !t.is_null()) {
            return None;
        }
        // Coordinate entry uses only a loaded point layer; a fallback must not record the
        // incompatible selection as an explicit target that replay would refuse.
        if id == "edit.addPoint" && params.get("newLayer").and_then(rustgis_engine::cmd::bool_value) == Some(true) {
            return None;
        }
        if id == "edit.addPoint"
            && !self
                .session
                .active_layer
                .and_then(|id| self.session.map().layer(id))
                .is_some_and(rustgis_engine::cmd::edit::accepts_coordinate_point)
        {
            return None;
        }
        // A tone (#5200) given a tile layer's `index` is that layer's, and with no layer active one
        // given neither is the tile layer's picked in the Layers pane.
        if id == "layer.tone" && params.get("layer").is_none_or(Value::is_null) {
            if params.get("index").is_some_and(|i| !i.is_null()) {
                return None;
            }
            let map = self.session.map();
            if self.session.active_layer.is_none() {
                let name = map.tiles.iter().find(|t| t.selected).map(|t| t.name.clone())?;
                let rasters = map.layers.iter().filter(|l| l.is_raster()).map(|l| &l.name);
                let shared = map.tiles.iter().map(|t| &t.name).chain(rasters).filter(|n| n.eq_ignore_ascii_case(&name)).count() > 1;
                return Some((name, shared));
            }
        }
        let spec = self.session.registry.get(id).filter(|c| c.mutates && params.get("layer").is_none_or(Value::is_null)).copied()?;
        if !spec.param_keys().is_some_and(|k| k.contains(&"layer")) {
            return None;
        }
        let defaults = DEFAULTS_TO_ACTIVE_LAYER.contains(&id);
        let active = self.session.active_layer.take();
        let needs = (spec.enabled)(&self.session).is_some();
        self.session.active_layer = active;
        if !(defaults || needs && (spec.enabled)(&self.session).is_none()) {
            return None;
        }
        let map = self.session.map();
        let name = active.and_then(|l| map.layer(l)).map(|l| l.name.clone())?;
        let shared = map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(&name)).count() > 1;
        Some((name, shared))
    }

    /// The name of the layer `params` gives by id, and whether another layer shares it.
    fn layer_named(&self, params: &Value) -> Option<(String, bool)> {
        Self::layer_named_in(self.session.map(), params)
    }

    /// The name of the layer `params` gives by id in `map`, and whether another layer shares it.
    fn layer_named_in(map: &rustgis_engine::map::Map, params: &Value) -> Option<(String, bool)> {
        let id = params.get("layer").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok())?;
        let name = map.layer(id)?.name.clone();
        let shared = map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(&name)).count() > 1;
        Some((name, shared))
    }

    /// Applies the engine-held background tool owner, then records the completed operation in the
    /// recording it was started in, if that is still the one open.
    pub(crate) fn finish_gp(&mut self, id: u64, recording: Option<u64>) -> rustgis_engine::CmdResult {
        // A tool landing mid-drag records the committed colour in its Undo step, as any command
        // does: the drag preview is taken out first (#4604).
        panes::without_drag_previews(self, true, |app| {
            let result = app.session.finish_gp(id);
            if result.is_ok() {
                app.record_step_of(recording, "gp.finish", &json!({"id":id}));
            }
            result
        })
    }

    /// Applies a workflow's admitted raster completion, checked against the parameters it was
    /// `admitted` with, and records its replayable command with its `params` as given, in the
    /// recording it was started in.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn finish_raster(
        &mut self,
        command: &str,
        id: u64,
        admitted: &Value,
        params: &Value,
        recording: Option<u64>,
    ) -> rustgis_engine::CmdResult {
        let result = self.session.finish_raster(command, id, admitted);
        if result.is_ok() {
            let mut recorded = params.clone();
            recorded["ran"] = json!(id);
            self.record_step_of(recording, command, &recorded);
        }
        result
    }

    /// [`Self::record_step`] for what was started in `recording` and lands now: it adds nothing to
    /// another recording (#5806).
    fn record_step_of(&mut self, recording: Option<u64>, id: &str, params: &Value) {
        let outer = self.ui.landing_read_recording.replace(recording);
        self.record_step(id, params, None);
        self.ui.landing_read_recording = outer;
    }

    /// The name of a tool or workflow running in the background that will add a step to the active
    /// recording when it lands. A cancelled one won't. A GeoLibre run in the browser is left to
    /// [`Self::recorded_web_run_name`].
    fn recorded_tool_run_name(&self) -> Option<&'static str> {
        let current = self.current_recording_gen()?;
        let name = Self::gp_tool_name;
        let own = |recording: Option<u64>| recording == Some(current);
        let plugin = self.gp.plugin_run.as_ref().filter(|job| own(job.recording) && !job.control.is_cancelled()).map(|job| name(job.tool));
        #[cfg(not(target_arch = "wasm32"))]
        let here = (self.gp.tool_run.as_ref().filter(|job| own(job.recording) && !job.control.is_cancelled()).map(|job| name(job.tool)))
            .or_else(|| self.workflow.job.as_ref().and_then(|job| job.recorded_name(self)));
        #[cfg(target_arch = "wasm32")]
        let here = self.gp.worker.as_ref().filter(|job| own(job.recording)).map(|job| name(job.tool));
        here.or(plugin)
    }

    /// The name of a GeoLibre run in the browser started in the active recording. Stop Recording
    /// doesn't wait for it: it has no Cancel, so one that never answers would keep the recording
    /// from stopping.
    fn recorded_web_run_name(&self) -> Option<&'static str> {
        let current = self.current_recording_gen()?;
        self.gp.web_run.as_ref().filter(|(.., recording)| *recording == Some(current)).map(|(_, tool, ..)| Self::gp_tool_name(tool))
    }

    fn gp_tool_name(tool: &'static str) -> &'static str {
        rustgis_engine::analysis::tool(tool).map_or(tool, |t| t.name)
    }

    /// A DuckDB file named by `key` in a recorded step, as the full path the layer keeps. A
    /// connection string stays as given, so the secret check still sees it in the step; it is
    /// told apart without `database_param`, which would remember a password it holds.
    fn record_full_file_database(params: &mut Value, key: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use rustgis_engine::data::source::duckdb::Database;
            let Some(database) = params.get(key).and_then(Value::as_str).filter(|d| !d.trim().is_empty()) else { return };
            if !matches!(Database::parse_secret(database).0, Database::File(_)) {
                return;
            }
            let database_params = json!({"database": database});
            if let Some(database) = rustgis_engine::cmd::layer::database_param(&database_params)
                && let Some(o) = params.as_object_mut()
            {
                o.insert(key.into(), json!(database.label()));
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (params, key);
    }

    /// Whether a recorded step names a DuckDB file in its `path` parameter.
    fn path_is_duckdb(params: &Value) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return params.get("path").and_then(Value::as_str).is_some_and(rustgis_engine::data::source::duckdb::is_duckdb_name);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = params;
            false
        }
    }

    /// Remaps a window/bbox `layer.addDownload` parameter payload into the replayable
    /// `layer.addUrl` parameter payload recorded by Record Task (shared by [`Self::records_command`]
    /// and [`Self::record_step`] so both agree on window/bbox downloads, #5104).
    fn remap_window_download(params: &Value) -> Option<Value> {
        if !(params.get("window").is_some_and(Value::is_object) || params.get("bbox").is_some_and(Value::is_array)) {
            return None;
        }
        let mut again = params.clone();
        if let Some(o) = again.as_object_mut() {
            let window = o.remove("window");
            o.remove("id");
            o.remove("request");
            if let Some(Value::Object(window)) = window {
                o.extend(window);
            }
            // The rows of a box of a GRIB record (#3055): the range marked on the address is its
            // `"bytes"` again, and an address whose name doesn't say GRIB is one by `"format"`, as
            // it was asked.
            let marked = o.get("url").and_then(Value::as_str).map(rustgis_engine::render::rustgis_tiles::cache::split_range);
            if let Some((url, Some((first, last)))) = marked.map(|(u, r)| (u.to_string(), r)) {
                let named = rustgis_engine::data::raster::grib::is_grib_name(url.split(['?', '#']).next().unwrap_or(&url));
                o.insert("url".into(), json!(url));
                o.insert("bytes".into(), json!([first, last]));
                if !named {
                    o.insert("format".into(), json!("grib"));
                }
            }
        }
        Some(again)
    }

    /// Active recording generation (`ws.recording_gen`), or `None` when not recording.
    /// `None` too while a read asked for outside this recording lands: its step isn't the recording's.
    pub(crate) fn current_recording_gen(&self) -> Option<u64> {
        let active = self.ws.recording.is_some().then_some(self.ws.recording_gen);
        active.filter(|_| self.ui.landing_read_recording.is_none_or(|asked_in| asked_in == active))
    }

    /// Whether `id` with `params` will append a step to an active task recording when it succeeds.
    /// Keep aligned with the skip rules in [`Self::record_step`] (except the 200-step cap, which
    /// still notifies once in `record_step`).
    pub(crate) fn records_command(&self, id: &str, params: &Value) -> bool {
        let remapped;
        let (id, params) = if id == "layer.addDownload"
            && let Some(again) = Self::remap_window_download(params)
        {
            remapped = again;
            ("layer.addUrl", &remapped)
        } else {
            (id, params)
        };
        if id.starts_with("ui.")
            || id.starts_with("task.")
            || id.starts_with("project.")
            || matches!(id, "edit.undo" | "edit.redo" | "layer.select" | "edit.applyShapeConversion" | "layer.addDownload")
            || rustgis_engine::cmd::clipboard::pastes_session_clipboard(id, params)
        {
            return false;
        }
        if !self.session.registry.get(id).is_some_and(|c| c.mutates || id == "share.exportTable") {
            return false;
        }
        if self.ui.landing_summary && matches!(id, "cube.trend" | "cube.reduce") {
            return false;
        }
        if params.get("ran").is_some_and(|r| !r.is_null()) && !Self::runs_again_without_ran(id) {
            return false;
        }
        let private_filter = id == "layer.addUrl" && params.get("where").is_some_and(rustgis_engine::sources::private_filter);
        if private_filter || rustgis_engine::sources::holds_secret(params) {
            return false;
        }
        serde_json::to_vec(params).map_or(0, |b| b.len()) <= MAX_STEP_BYTES
    }

    /// Label of an in-flight or same-frame queued window/area read (`ui.window_reads`,
    /// `ui.table_reads`, or queued `layer.addUrl` requests) started during the active recording
    /// session that will append a `layer.addUrl` step when it lands (#5104, #5114).
    fn recorded_window_read_name(&self) -> Option<&'static str> {
        let current_gen = self.current_recording_gen()?;
        let records = |url: &str, p: &Value| {
            let mut params = p.clone();
            if params.is_object() {
                params["url"] = json!(url);
            }
            self.records_command("layer.addDownload", &params)
        };
        let owns = |id: u64| self.ui.recorded_downloads.get(&id) == Some(&current_gen);
        let window_pending = self.ui.window_reads.iter().any(|(id, url, p, _, left, _)| {
            owns(*id) && !left.load(std::sync::atomic::Ordering::Relaxed) && self.session.download_under_way(*id) && records(url, p)
        });
        let table_pending =
            self.ui.table_reads.iter().any(|t| owns(t.id) && self.session.download_under_way(t.id) && records(&t.url, &t.params));
        let queued_pending = self.session.has_queued_url_request(|key, p| {
            if self.ui.recorded_url_requests.get(&key) != Some(&current_gen) {
                return false;
            }
            if p.get("window").is_some_and(Value::is_object) {
                self.records_command("layer.addDownload", p)
            } else {
                let has_bbox =
                    p.get("bbox").is_some_and(|v| v.is_array() || v.as_str().is_some_and(|s| s.trim().eq_ignore_ascii_case("view")));
                has_bbox && self.records_command("layer.addUrl", p)
            }
        });
        (window_pending || table_pending || queued_pending)
            .then(|| self.session.registry.get("layer.addUrl").map_or(tl_raw!("Add Layer from URL"), |c| c.label))
    }

    /// Whether `id` runs again from its other parameters when the `ran` the app handed it is
    /// dropped: a raster command that also runs in the background, and the SQL pane's query. Any
    /// other `ran` is something this session read or worked out, which a task couldn't find.
    fn runs_again_without_ran(id: &str) -> bool {
        rustgis_engine::cmd::workflows::runs_in_background(id).is_some() || id == "layer.addSql"
    }

    /// Record Task: adds a command that changed the project or exported a table as a step. Not
    /// panes and dialogs (`ui.*`), tasks themselves, or what only moves the view. A colour, outline
    /// or transparency set again on the same layer (dragged in its picker) updates the step it just
    /// made. Keep the skip rules aligned with `records_command` (desktop Stop Recording guard).
    /// `active` is the active layer's name from [`Self::layer_acted_on`], read before it ran.
    fn record_step(&mut self, id: &str, params: &Value, active: Option<(String, bool)>) {
        if self.current_recording_gen().is_none() {
            return;
        }
        // A tool run in the background is applied by `gp.finish`, whose run id means nothing to a
        // replay: the step is the run itself, `gp.run` with its tool and parameters, from the
        // history entry it has just added.
        let finished;
        let (id, params) = if id == "gp.finish" {
            let Some(h) = self.session.project.gp_history.last().filter(|h| !h.id.is_empty()) else { return };
            finished = json!({"tool": h.id, "params": h.params});
            ("gp.run", &finished)
        } else if rustgis_engine::cmd::workflows::runs_in_background(id).is_some() && params.get("ran").is_some() {
            // A raster an Analysis workflow made on a thread (`ran`): the step is the command
            // itself, which a replay runs again from its parameters.
            let mut again = params.clone();
            if let Some(o) = again.as_object_mut() {
                o.remove("ran");
            }
            finished = again;
            (id, &finished)
        } else if id == "layer.addSql" {
            // The SQL pane's result is used up when its layer is added. A replay runs the query
            // again from the SQL and database kept in the step.
            let mut again = params.clone();
            if let Some(o) = again.as_object_mut() {
                o.remove("ran");
            }
            Self::record_full_file_database(&mut again, "database");
            finished = again;
            (id, &finished)
        } else if id == "layer.addDatabase" {
            // The layer keeps a file database as a full path; keep the same one in the step, so
            // replaying from another working folder does not query another file. A connection
            // string stays as given, so the secret check below still sees it in the step.
            let mut again = params.clone();
            Self::record_full_file_database(&mut again, "database");
            finished = again;
            (id, &finished)
        } else if id == "layer.addData" && Self::path_is_duckdb(params) {
            // A DuckDB file added as data goes through the same database-table reader and its
            // layer keeps the full path. Other Add Data paths stay exactly as supplied.
            let mut again = self.session.command_paths(id, params).into_owned();
            Self::record_full_file_database(&mut again, "path");
            finished = again;
            (id, &finished)
        } else if matches!(id, "raster.reliefPreset" | "labels.placement" | "select.byAttributes") {
            // A relief preset is named: a saved one lives in this app's preferences, and a
            // built-in one may change between versions. The step holds the settings it applied (those
            // given with it, as they are), so a replay elsewhere lights the layer the same.
            let mut again = params.clone();
            if id == "raster.reliefPreset" && params.get("settings").is_none_or(Value::is_null) {
                let name = params.get("preset").and_then(Value::as_str).unwrap_or_default();
                let settings = rustgis_engine::cmd::relief_presets::settings_of(&self.session, name);
                if let (Some(o), Some(settings)) = (again.as_object_mut(), settings) {
                    o.insert("settings".into(), Value::Object(settings));
                }
            }
            // The Label Weights window and Select By Attributes name their layer by id, which another
            // map's layer can have: the step names it by its name, unless another layer of the map
            // shares that name (case aside).
            // Then a name would replay on the first of them, so the id is kept and that is said, once a
            // recording for each name (on another map the id may be another layer's).
            match Self::layer_named_in(self.session.map(), params) {
                Some((name, false)) => {
                    if let Some(o) = again.as_object_mut() {
                        o.insert("layer".into(), json!(name));
                    }
                }
                Some((name, true)) if !self.ws.recording_shared_said.contains(&name) => {
                    let text = crate::i18n::fmt(
                        "Two layers are named {name}: the step names this one by its number, which may be another layer's when it replays on another map. Rename one to tell them apart.",
                        &[("name", &name)],
                    );
                    self.session.notify(text, false);
                    self.ws.recording_shared_said.push(name);
                }
                _ => {}
            }
            finished = again;
            (id, &finished)
        } else if id == "layer.addDownload"
            && let Some(again) = Self::remap_window_download(params)
        {
            // Only record a landed window/area download into the recording session that started it
            // (#5114); pre-existing or earlier-session reads do not enter an unrelated recording.
            if let Some(owner) = self.ui.landing_download_recording
                && owner != self.current_recording_gen()
            {
                return;
            }
            // A window read on a thread: the step is the command that reads it, which a replay
            // runs again from its address.
            finished = again;
            ("layer.addUrl", &finished)
        } else {
            (id, params)
        };
        let Some(steps) = self.ws.recording.as_mut() else { return };
        // Undo doesn't take back a recorded step (the undo history and the recording don't line
        // up step for step): say how to.
        if id == "edit.undo" && !steps.is_empty() {
            if !self.ws.recording_undo_said {
                self.ws.recording_undo_said = true;
                self.session.notify(tl!("Undo doesn't remove the recorded step: delete it in Edit Steps once you stop recording."), false);
            }
            return;
        }
        // Not steps of an exercise: panes, tasks, opening or saving the project, undo and redo,
        // and picking the layer to work on (a click in the Layers pane).
        if id.starts_with("ui.")
            || id.starts_with("task.")
            || id.starts_with("project.")
            || matches!(id, "edit.undo" | "edit.redo" | "layer.select")
        {
            return;
        }
        // Export Table writes a file without changing the project, but remains a replayable
        // task step. Other exports keep their existing recording behavior.
        let Some(spec) = self.session.registry.get(id).filter(|c| c.mutates || id == "share.exportTable").copied() else { return };
        if id == "edit.applyShapeConversion" {
            self.session.notify(tl!("Shape conversion isn't recorded: its preview belongs to this session. Convert the polygon explicitly after reopening the project."), false);
            return;
        }
        // Pasting uses what was copied earlier in this session, which a task doesn't keep: replayed
        // after a restart it fails, and after another copy it pastes that instead (#4606). The
        // journal stops at the same commands. Said once.
        if rustgis_engine::cmd::clipboard::pastes_session_clipboard(id, params) {
            let layers = id.starts_with("layer.");
            let said = if layers { &mut self.ws.recording_paste_said } else { &mut self.ws.recording_feature_paste_said };
            if !*said {
                *said = true;
                let text = if layers {
                    crate::i18n::fmt(
                        "{command} isn't recorded: what was copied belongs to this session. Apply a saved style or add the layer again instead.",
                        &[("command", tl_raw!(spec.label))],
                    )
                } else {
                    crate::i18n::fmt(
                        "{command} isn't recorded: what was copied belongs to this session, so a task couldn't paste it again.",
                        &[("command", tl_raw!(spec.label))],
                    )
                };
                self.session.notify(text, false);
            }
            return;
        }
        // A summary the web app read, added once it landed (#3883): the call that started it is
        // the step (when it was made here), and a replay reads it again, so adding it records
        // nothing and says nothing.
        if self.ui.landing_summary && matches!(id, "cube.trend" | "cube.reduce") {
            return;
        }
        // Downloaded data is kept for this session only, and adding it uses it up: a task
        // couldn't add it again.
        // A result handed over by the app (`ran`: a summary worked out on a thread, embeddings
        // read) is used up the same way. The commands that can run again from their other
        // parameters have dropped it above, so any `ran` left here is one a replay couldn't find.
        if id == "layer.addDownload" || params.get("ran").is_some_and(|r| !r.is_null()) {
            let text = if id == "layer.addDownload" {
                crate::i18n::fmt(
                    "{command} isn't recorded: the downloaded data is kept for this session only, so a task couldn't add it again.",
                    &[("command", tl_raw!(spec.label))],
                )
            } else {
                crate::i18n::fmt(
                    "{command} isn't recorded: what it read or worked out is kept for this session only, so a task couldn't run it again.",
                    &[("command", tl_raw!(spec.label))],
                )
            };
            self.session.notify(text, false);
            return;
        }
        // A task is saved with the project and shared as a file: a command holding a password,
        // key or token (a database connection, a signed address) isn't recorded.
        // An area read's filter naming a password's field compares it with what may be one.
        let private_filter = id == "layer.addUrl" && params.get("where").is_some_and(rustgis_engine::sources::private_filter);
        if private_filter || rustgis_engine::sources::holds_secret(params) {
            let text = crate::i18n::fmt(
                "{command} isn't recorded: its parameters may hold a password, key or token (one is named like it, an address carries one, or they nest too deep to check), and a task would keep it.",
                &[("command", tl_raw!(spec.label))],
            );
            self.session.notify(text, false);
            return;
        }
        // A task keeps its steps' parameters in the project: one carrying megabytes (a file's
        // contents added from the app) would swell every save of it.
        if serde_json::to_vec(params).map_or(0, |b| b.len()) > MAX_STEP_BYTES {
            let text = crate::i18n::fmt(
                "{command} isn't recorded: its parameters are over 4 MB, too much for a task to keep. Add that data to the project before recording.",
                &[("command", tl_raw!(spec.label))],
            );
            self.session.notify(text, false);
            return;
        }
        // A plain `key` is kept (a field or a lookup key, as often as not), but it might be an
        // access key: said once a recording.
        if rustgis_engine::sources::holds_plain_key(params) && !self.ws.recording_key_said {
            self.ws.recording_key_said = true;
            let text = crate::i18n::fmt(
                "{command}'s step keeps its key parameter. If that is an access key, delete the step (Edit Steps) before sharing the task.",
                &[("command", tl_raw!(spec.label))],
            );
            self.session.notify(text, false);
        }
        // The ribbon, the symbol editor and the panes run a command on the active layer without
        // naming it: the step names it (`active`, from `layer_acted_on`), so it replays on that
        // layer, not on whichever is active then, and a colour dragged merges into one step.
        let mut params = params.clone();
        if let Some((name, shared)) = active {
            // Steps name layers, and a name two layers share replays on the first: say so, once
            // a recording for each name.
            if shared && !self.ws.recording_shared_said.contains(&name) {
                let text = crate::i18n::fmt(
                    "Two layers are named {name}: the step names it, so it replays on the first of them. Rename one to tell them apart.",
                    &[("name", &name)],
                );
                self.session.notify(text, false);
                self.ws.recording_shared_said.push(name.clone());
            }
            if params.is_null() {
                params = json!({});
            }
            if let Some(object) = params.as_object_mut() {
                object.insert("layer".into(), json!(name));
            }
        }
        let params = &params;
        // Only a setting adjusted again and again on one layer (a colour dragged in its picker)
        // updates its step; anything else, a second selection on the same layer included, is a
        // step of its own.
        if let Some(last) = steps.last_mut()
            && matches!(id, "layer.color" | "layer.outline" | "layer.lineStrokes" | "layer.fillLayers" | "layer.transparency")
            && last.command == id
            && params.get("layer").is_some()
            && last.params.get("layer") == params.get("layer")
            && ["value", "index", "other"].iter().all(|k| last.params.get(*k) == params.get(*k))
        {
            last.params = params.clone();
            return;
        }
        // A tool's step is titled with the tool's name ("Buffer"), not "Run Tool".
        let title = match params.get("tool").and_then(Value::as_str).and_then(rustgis_engine::analysis::tool) {
            Some(tool) if id == "gp.run" => tl!(tool.name).to_string(),
            _ => tl!(spec.label).to_string(),
        };
        if steps.len() >= 200 {
            // A task holds at most 200 steps: say so once, when the first one is left out.
            if !self.ws.recording_full {
                self.ws.recording_full = true;
                self.session
                    .notify(tl!("A task holds at most 200 steps: stop recording to make it, then record the rest as another task."), true);
            }
            return;
        }
        steps.push(rustgis_engine::project::TaskStep {
            title,
            instructions: String::new(),
            command: id.to_string(),
            params: params.clone(),
        });
    }

    /// Saves the favourite arrangement of publication layouts, and those saved by name, when
    /// `layout.arrangement` changed them.
    fn save_layout_favourite(&mut self) {
        if self.session.layout_arrangements != self.ui.layout_arrangements_saved && !self.ui.layout_arrangements_unreadable {
            // An arrangement removed, saved or replaced here takes with it the entries passed over
            // beside it under the same name but for case: one removed doesn't come back at the next
            // start, and one saved isn't passed over then for the older entry.
            let (kept, before) = (&self.session.layout_arrangements, &self.ui.layout_arrangements_saved);
            let removed: Vec<String> =
                before.keys().chain(kept.keys()).filter(|k| before.get(*k) != kept.get(*k)).map(|k| k.to_lowercase()).collect();
            // Only those this version would use: one it can't read stays as it was.
            let passed = self.ui.layout_arrangements_unread.len();
            self.ui.layout_arrangements_unread.retain(|name, corners| {
                !removed.contains(&name.to_lowercase()) || !rustgis_engine::cmd::layout::usable_saved_arrangement(name, corners)
            });
            let dropped = passed - self.ui.layout_arrangements_unread.len();
            if dropped > 0 {
                self.session.notify(
                    crate::i18n::fmt(
                        "Saved arrangements of publication layouts passed over under a name saved or removed now are dropped: {count}.",
                        &[("count", &dropped.to_string())],
                    ),
                    false,
                );
            }
            self.ui.layout_arrangements_saved = self.session.layout_arrangements.clone();
            // Those this version couldn't use go back as they were, but where one saved here took
            // their very name.
            let mut all = self.ui.layout_arrangements_unread.clone();
            all.extend(self.session.layout_arrangements.clone());
            if let Some(save) = &self.services.save_pref {
                save(LAYOUT_ARRANGEMENTS_PREF, &Value::Object(all).to_string());
            }
        }
        if self.session.layout_favourite == self.ui.layout_favourite_saved {
            return;
        }
        self.ui.layout_favourite_saved = self.session.layout_favourite.clone();
        if let Some(save) = &self.services.save_pref {
            save(LAYOUT_FAVOURITE_PREF, &self.session.layout_favourite.to_string());
        }
    }

    /// Keeps the relief presets saved by name with the preferences when `raster.saveReliefPreset`
    /// changed them (#3150), with the entries this version passed over as they were. Not for an
    /// embedded session, which leaves the host's preferences alone.
    fn save_relief_presets(&mut self) {
        if self.session.relief_presets == self.ui.relief_presets_saved
            && self.session.relief_presets_unread == self.ui.relief_presets_unread_saved
        {
            return;
        }
        // The preference couldn't be read, so it is never written over: a preset saved or removed
        // now lasts until the app closes, and that is said as it happens, not only at launch.
        if self.ui.relief_presets_unreadable {
            self.ui.relief_presets_saved = self.session.relief_presets.clone();
            self.ui.relief_presets_unread_saved = self.session.relief_presets_unread.clone();
            self.session.notify(
                tl!("The saved relief presets couldn't be read when the app started, so this change isn't kept with the preferences: it lasts until the app closes.").to_string(),
                false,
            );
            return;
        }
        // Entries passed over are written back as they were: `raster.saveReliefPreset` refuses a
        // name one holds and a save past the limit, so none is replaced or dropped here.
        self.ui.relief_presets_saved = self.session.relief_presets.clone();
        self.ui.relief_presets_unread_saved = self.session.relief_presets_unread.clone();
        let text = rustgis_engine::cmd::relief_presets::to_saved(&self.session);
        self.save_pref(RELIEF_PRESETS_PREF, &text);
    }

    /// Keeps the default raster style with the preferences when one was chosen, even the one in use:
    /// the preference may hold another, past its ranges.
    fn save_raster_defaults(&mut self) {
        if self.session.raster_defaults_chosen == self.ui.raster_defaults_saved {
            return;
        }
        self.ui.raster_defaults_saved = self.session.raster_defaults_chosen;
        if let (Some(save), Ok(text)) = (&self.services.save_pref, serde_json::to_string(&self.session.raster_defaults)) {
            save(RASTER_DEFAULTS_PREF, &text);
        }
    }

    /// Runs a `ui.*` command: panes, dialogs and the app's own settings.
    fn run_ui(&mut self, id: &str, p: &Value) -> Result<Value, String> {
        // A pane of an extension that is off says so, as its other commands do (#1752).
        if let Some(why) = self.session.extensions().blocks(id) {
            return Err(why);
        }
        // A pane's command toggles it; `{"close": true}` closes it, in view or not (a tab's ✕),
        // whatever else the command is given (SQL to run, a question to ask).
        if p.get("close").and_then(Value::as_bool) == Some(true) && panes::close_pane_of(self, id) {
            return Ok(Value::Null);
        }
        // What is saved holds the text still being typed in the Format pane (#4062): a shortcut or
        // the ribbon runs before the pane is drawn, and so before its field could end the edit.
        // The project, an item made from it (a package, a template, a map file), or the layout.
        if matches!(id, "ui.save" | "ui.saveAs" | "ui.saveItem" | "ui.saveLayout" | "ui.exportLayout" | "ui.printLayout") {
            graphicformat::commit_drafts(self);
        }
        let toggle_right = |ui: &mut UiState, pane: RightPane| ui.toggle_right(pane);
        match id {
            "ui.reloadData" => {
                #[cfg(not(target_arch = "wasm32"))]
                return reloaddata::request(self, p);
                #[cfg(target_arch = "wasm32")]
                return Err(tl!("Reload Data from local files requires the desktop app.").into());
            }
            "ui.pane.contents" => self.ui.left = if self.ui.left == Some(LeftPane::Contents) { None } else { Some(LeftPane::Contents) },
            "ui.pane.catalog" => self.ui.left = if self.ui.left == Some(LeftPane::Catalog) { None } else { Some(LeftPane::Catalog) },
            "ui.pane.sources" => self.ui.left = if self.ui.left == Some(LeftPane::Sources) { None } else { Some(LeftPane::Sources) },
            "ui.pane.geoprocessing" => toggle_right(&mut self.ui, RightPane::Geoprocessing),
            "ui.pane.symbology" => {
                // Showing its tab already open needs no layer.
                if self.session.active_layer.is_none() && !self.ui.tab_or_window(RightPane::Symbology) {
                    return Err("select a layer in the Layers pane first".into());
                }
                toggle_right(&mut self.ui, RightPane::Symbology)
            }
            "ui.pane.history" => toggle_right(&mut self.ui, RightPane::History),
            // The Layer Properties pane on its Source tab (#1803), for the layer given (`{"layer"}`)
            // or the selected one; with neither, it hides the pane when it is in view on Source.
            "ui.pane.details" => {
                let layer = p.get("layer").filter(|l| !l.is_null());
                if layer.is_none() && layerprops::source_in_view(&self.ui) {
                    self.ui.close_right(RightPane::LayerProperties);
                } else {
                    return self.run_ui("ui.pane.layerProperties", &json!({"tab": "source", "layer": layer}));
                }
            }
            "ui.pane.annotation" => {
                if self.ui.right == Some(RightPane::Annotation) {
                    self.ui.close_right(RightPane::Annotation);
                } else {
                    annotation::open(self)?;
                }
            }
            "ui.annotationImage" => annotation::select_image(self, p)?,
            "ui.annotationFilename" => {
                annotation::filename_option(self, p.get("on").and_then(Value::as_bool).ok_or_else(|| tl!("on is required").to_string())?)
            }
            "ui.annotationGrid" => annotation::select_grid(
                self,
                p.get("pixels").and_then(Value::as_bool).ok_or_else(|| tl!("pixels is required").to_string())?,
            )?,
            "ui.annotationCancel" => annotation::cancel_read(self),
            "ui.annotationLayer" => annotation::select_layer(self, p)?,
            "ui.annotationClassField" => annotation_classes::select_field(self, p)?,
            "ui.annotationClass" => annotation_classes::select_class(self, p)?,
            "ui.annotationCreateClassField" => annotation_classes::create_field(self)?,
            "ui.annotationAssignClass" => annotation_classes::assign(self, p)?,
            "ui.annotationClassColours" => annotation_classes::colours(self)?,
            "ui.pane.editing" => toggle_right(&mut self.ui, RightPane::Editing),
            "ui.pane.design" => toggle_right(&mut self.ui, RightPane::Design),
            "ui.pane.script" => {
                toggle_right(&mut self.ui, RightPane::Script);
                self.workflow.script_window.forward = self.ui.right == Some(RightPane::Script);
            }
            "ui.script.window" => scriptwindow::command(self, p)?,
            // The touch interface draws no attribute table, nor a window for it.
            "ui.table.window" if self.chrome.is_some() => {
                return Err(tl!("The attribute table goes to a window of its own only in the desktop interface.").to_string());
            }
            // With nothing to show, a window asked for would only be saved, and the next table
            // would open in it with nothing saying why; putting it back is still taken.
            "ui.table.window"
                if self.session.table_layer.is_none()
                    && self.session.table_standalone.is_none()
                    && detach::target::<table::Window>(self, p) == Ok(true) =>
            {
                return Err(tl!("Open an attribute table first.").to_string());
            }
            "ui.table.window" => detach::command::<table::Window>(self, p)?,
            // The touch interface shows a layout in its own view, with no window for it.
            "ui.layout.window" if self.chrome.is_some() => {
                return Err(tl!("A layout goes to a window of its own only in the desktop interface.").to_string());
            }
            "ui.layout.window" if self.session.active_layout.is_none() && detach::target::<layoutview::Window>(self, p) == Ok(true) => {
                return Err(tl!("Open a layout first.").to_string());
            }
            "ui.layout.window" => detach::command::<layoutview::Window>(self, p)?,
            "ui.pane.window" => panewindow::command(self, p)?,
            // The Directions pane; with "from"/"to" (and "via", "mode"), opened on that route.
            "ui.pane.directions" if p.get("from").is_some() || p.get("to").is_some() => navui::open_with(self, p),
            "ui.pane.directions" => toggle_right(&mut self.ui, RightPane::Directions),
            "ui.pane.webData" => toggle_right(&mut self.ui, RightPane::WebData),
            "ui.pane.bookmarks" => toggle_right(&mut self.ui, RightPane::Bookmarks),
            // Opened from Web Layer's menu (`"open": true`), toggled from View › Windows.
            #[cfg(not(target_arch = "wasm32"))]
            "ui.pane.geolens" if p.get("open").and_then(Value::as_bool) == Some(true) => self.ui.open_right(RightPane::GeoLens),
            #[cfg(not(target_arch = "wasm32"))]
            "ui.pane.geolens" => toggle_right(&mut self.ui, RightPane::GeoLens),
            #[cfg(target_arch = "wasm32")]
            "ui.pane.geolens" => return Err(tl!("Publishing to GeoLens runs in the desktop app.").into()),
            "ui.pane.format" => toggle_right(&mut self.ui, RightPane::Format),
            // The Georeference section on a raster layer, from its right-click menu; asks before dropping
            // the points of another.
            "ui.georeference" => analysispane::open_georeference(self, p)?,
            // The Labeling pane, on `{"layer": id}` when given (a layer's right-click menu).
            "ui.pane.labeling" => {
                // The layer given, else the selected one; checked before it is selected, so a
                // refusal leaves the selection as it was.
                let given = match p.get("layer").filter(|l| !l.is_null()) {
                    Some(_) => Some(self.session.layer_id(p)?),
                    None => None,
                };
                // Showing its tab already open needs no layer.
                if given.is_some() || !self.ui.tab_or_window(RightPane::Labeling) {
                    match given.or(self.session.active_layer).and_then(|id| self.session.map().layer(id)) {
                        None => return Err("select a layer in the Layers pane first".into()),
                        Some(l) if l.is_raster() => return Err("labels are drawn for feature layers, not rasters".into()),
                        Some(_) => {}
                    }
                }
                if let Some(id) = given {
                    self.session.run("layer.select", &json!({"layer": id}))?;
                }
                // A layer's menu asks for that layer's labels: shown, even when already in view.
                if given.is_some() { self.ui.open_right(RightPane::Labeling) } else { toggle_right(&mut self.ui, RightPane::Labeling) }
            }
            // The Layer Properties pane (#1803), on `{"layer": id}` when given (a layer's
            // right-click menu), as the Labeling pane is; feature and raster layers alike. With
            // `{"tab": "general"|"source"|"display"|"query"|"time"}` it shows that tab (Data ›
            // Definition Query asks for "query"; "query" and "time" are a feature layer's only).
            "ui.pane.layerProperties" => {
                let given = match p.get("layer").filter(|l| !l.is_null()) {
                    Some(_) => Some(self.session.layer_id(p)?),
                    None => None,
                };
                let tab = match p.get("tab").filter(|t| !t.is_null()) {
                    Some(t) => Some(
                        t.as_str().and_then(layerprops::Topic::parse).ok_or("unknown tab: give general, source, display, query or time")?,
                    ),
                    None => None,
                };
                let layer = given.or(self.session.active_layer).and_then(|id| self.session.map().layer(id));
                // Showing its tab already open needs no layer.
                let open = self.ui.tab_or_window(RightPane::LayerProperties);
                if (given.is_some() || tab.is_some() || !open) && layer.is_none() {
                    return Err("select a layer in the Layers pane first".into());
                }
                if tab.is_some_and(layerprops::Topic::feature_only) && layer.is_some_and(|l| l.is_raster()) {
                    return Err(
                        "a raster layer has no definition query or time binding: the Query and Time tabs are a feature layer's".into()
                    );
                }
                if let Some(id) = given {
                    self.session.run("layer.select", &json!({"layer": id}))?;
                }
                if let Some(tab) = tab {
                    self.ui.layer_properties_tab = tab;
                }
                // Asked for a layer or a tab, it is shown, even when already in view.
                if given.is_some() || tab.is_some() {
                    self.ui.open_right(RightPane::LayerProperties)
                } else {
                    toggle_right(&mut self.ui, RightPane::LayerProperties)
                }
            }
            // A plugin's panel: `{"id": plugin}`.
            "ui.pane.plugin" => return pluginpanel::open(self, p),
            // A plugin command's dialog: `{"plugin": id, "command": id}`.
            "ui.pluginForm" => return plugindialog::open(self, p),
            // The SQL pane; with "sql" (and "database"), opened on that query, run with "run".
            "ui.pane.sql" => match p.get("sql").and_then(Value::as_str) {
                Some(sql) => {
                    self.ui.open_right(RightPane::Sql);
                    self.ui.sql.text = sql.chars().take(12_000).collect();
                    if let Some(d) = p.get("database").and_then(Value::as_str) {
                        self.ui.sql.database = d.to_string();
                    }
                    if p.get("run").and_then(Value::as_bool) == Some(true) {
                        sqlpane::run_now(self);
                    }
                }
                None => toggle_right(&mut self.ui, RightPane::Sql),
            },
            "ui.spectral.clearZone" => self.workflow.spectral.clear_zone(),
            // Opens the Workflows pane at a section (staying open when switching sections).
            "ui.pane.workflows" => {
                let section = p.get("section").and_then(Value::as_str);
                // A section of an extension that is off is refused before anything changes.
                if let Some(why) = section.and_then(|s| analysispane::section_blocked(&self.session, s)) {
                    return Err(why);
                }
                // A map pick started in another section (or before the pane closes) ends here.
                self.workflow.pick = None;
                match section.and_then(|s| analysispane::SECTIONS.iter().find(|x| x.0 == s)) {
                    Some((id, _)) => {
                        // Opening the same Similar, Network, Simulation, Data Engineering or Exploratory
                        // Analysis section preserves its pending/completed result, including when the pane
                        // was hidden while the worker finished.
                        if !matches!(*id, "similar" | "network" | "simulation" | "profile" | "explore") || self.workflow.section != *id {
                            analysispane::forget_similar(&mut self.workflow);
                            analysispane::forget_route(&mut self.workflow);
                            self.workflow.result = None;
                            self.workflow.error = None;
                        }
                        self.workflow.section = id;
                        self.ui.open_right(RightPane::Workflows);
                    }
                    None => toggle_right(&mut self.ui, RightPane::Workflows),
                }
            }
            "ui.gp.open" => {
                let tool = p.get("tool").and_then(Value::as_str).and_then(rustgis_engine::analysis::tool);
                self.gp.open(tool.map(|t| t.id), &self.session);
                // The values to start from, by parameter name (a run opened again from the History
                // pane, #539): over the form's own.
                if let Some(given) = p.get("values").and_then(Value::as_object) {
                    self.gp.fill(given);
                }
                // A standalone table to run the tool on, by its id.
                if let Some(id) = p.get("table").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok()) {
                    self.gp.pick_table(id, &self.session);
                }
                self.ui.open_right(RightPane::Geoprocessing);
            }
            "ui.language" => {
                let code = p.get("code").and_then(Value::as_str).unwrap_or(i18n::AUTO);
                if code != i18n::AUTO && i18n::Lang::from_code(code).is_none() {
                    return Err(format!("unknown language '{code}'"));
                }
                self.ui.language = code.to_ascii_lowercase();
                self.language_changed();
                self.save_pref("language", &self.ui.language);
            }
            "ui.worldview" => {
                // `detail` alone (a missing or null worldview) keeps the worldview; no parameters at
                // all mean `auto`.
                let detail_only = p.get("worldview").is_none_or(Value::is_null) && p.get("detail").is_some_and(|d| !d.is_null());
                let code = match p.get("worldview") {
                    _ if detail_only => None,
                    None | Some(Value::Null) => Some(i18n::AUTO.to_string()),
                    Some(Value::String(c)) => Some(c.trim().to_ascii_lowercase()),
                    Some(other) => return Err(format!("worldview must be a worldview's code, not {other}")),
                };
                let detail = match p.get("detail") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(d)) => Some(
                        rustgis_engine::sample::Detail::from_code(d)
                            .ok_or_else(|| format!("unknown worldview detail '{d}': original or simplified"))?,
                    ),
                    Some(other) => return Err(format!("detail must be original or simplified, not {other}")),
                };
                if let Some(code) = code {
                    // Kept as the worldview's own code, so `China` and `chn` are saved alike.
                    self.ui.worldview = if code == i18n::AUTO {
                        code
                    } else {
                        let w = rustgis_engine::sample::Worldview::from_code(&code).ok_or_else(|| format!("unknown worldview '{code}'"))?;
                        w.code().to_string()
                    };
                    if let Some(save) = &self.services.save_pref {
                        save("worldview", &self.ui.worldview);
                    }
                }
                if let Some(d) = detail {
                    self.ui.worldview_detail = d.code().to_string();
                    if let Some(save) = &self.services.save_pref {
                        save("worldview_detail", &self.ui.worldview_detail);
                    }
                }
                self.apply_worldview();
            }
            "ui.autosave" => return autosave::command(self, p),
            "ui.threads" => return threadsui::command(self, p),
            "ui.readBudget" => return readbudgetui::command(self, p),
            "ui.pointScale" => return pointscaleui::command(self, p),
            "ui.scaleList" => return scalelistui::command(self, p),
            // Adds a file as a drop or Add Data does: one holding several layers asks which (#934).
            "ui.addFile" => {
                let path = p.get("path").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).ok_or("path is required")?;
                // The file `layer.addData` will read (#3390), so the layers listed are that file's.
                // Data asked for while a project opens goes to that one, so its path is kept as
                // given and resolved once it has (#5992).
                let given = json!({"path": path});
                let path = if reading_a_project(self) && layerchooser::waits_for_the_open(path) {
                    path.to_string()
                } else {
                    self.session.command_paths("layer.addData", &given)["path"].as_str().unwrap_or(path).to_string()
                };
                return layerchooser::add_file(self, &path);
            }
            // Whether a file holding several layers asks which to add.
            "ui.askLayers" => {
                // Without `on` it toggles; a value that isn't true or false is refused.
                self.ui.ask_layers = match p.get("on") {
                    None | Some(Value::Null) => !self.ui.ask_layers,
                    Some(v) => v.as_bool().ok_or("on must be true or false")?,
                };
                if let Some(save) = &self.services.save_pref {
                    save("ask_file_layers", if self.ui.ask_layers { "on" } else { "off" });
                }
                return Ok(json!({"on": self.ui.ask_layers}));
            }
            // Whether adding an ArcGIS package asks for the folder to unpack it in (#5086).
            "ui.askPackagesFolder" => {
                // Without `on` it toggles; a value that isn't true or false is refused.
                self.ui.ask_packages_folder = match p.get("on") {
                    None | Some(Value::Null) => !self.ui.ask_packages_folder,
                    Some(v) => v.as_bool().ok_or("on must be true or false")?,
                };
                if let Some(save) = &self.services.save_pref {
                    save("ask_packages_folder", if self.ui.ask_packages_folder { "on" } else { "off" });
                }
                return Ok(json!({"on": self.ui.ask_packages_folder}));
            }
            // Whether datum grids are downloaded from PROJ's grid server (#2032 A4).
            "ui.datumGrids" => {
                // Without `on` it toggles; a value that isn't true or false is refused.
                self.ui.download_grids = match p.get("on") {
                    None | Some(Value::Null) => !self.ui.download_grids,
                    Some(v) => v.as_bool().ok_or("on must be true or false")?,
                };
                self.datum_grids_changed();
                if let Some(save) = &self.services.save_pref {
                    save("download_datum_grids", if self.ui.download_grids { "on" } else { "off" });
                }
                return Ok(json!({"on": self.ui.download_grids}));
            }
            // Whether raster tiles are sharp on a HiDPI display (#2390).
            "ui.sharpTiles" => {
                // Without `on` it toggles; a value that isn't true or false is refused.
                self.ui.sharp_tiles = match p.get("on") {
                    None | Some(Value::Null) => !self.ui.sharp_tiles,
                    Some(v) => v.as_bool().ok_or("on must be true or false")?,
                };
                if let Some(save) = &self.services.save_pref {
                    save("sharp_tiles", if self.ui.sharp_tiles { "on" } else { "off" });
                }
                self.sharp_tiles_changed();
                return Ok(json!({"on": self.ui.sharp_tiles}));
            }
            "ui.recover" => return autosave::recover(self, p),
            "ui.startup" => {
                // `project` (#377) or, as before, `blank`; `project` wins when both are given.
                let start_with = match p.get("project") {
                    None => p.get("blank").and_then(Value::as_bool).map(|b| if b { StartWith::Blank } else { StartWith::Sample }),
                    Some(v) => {
                        // A shell without file paths refuses a file before looking at one.
                        if (v.as_str() == Some("last") || v.is_object()) && !self.opens_files() {
                            return Err("starting with a project file needs the desktop app".into());
                        }
                        Some(StartWith::from_json(v)?)
                    }
                };
                // Validate before changing anything; `mercator` is stored as the default.
                let projection = match p.get("projection").and_then(Value::as_str) {
                    Some(code) => Some(rustgis_engine::map::Projection::from_code(code)?),
                    None => None,
                };
                // `"extent": "view"` takes the map's view, `null` the full extent.
                let extent = match p.get("extent") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(Value::String(v)) if v == "view" => {
                        let r = self.session.run("map.extent", &Value::Null)?;
                        Some(Some(rustgis_engine::cmd::navigate::lonlat_extent(r.get("extent")).ok_or("the view has no extent")?))
                    }
                    Some(v) => Some(Some(
                        rustgis_engine::cmd::navigate::lonlat_extent(Some(v))
                            .ok_or("extent is [minLon, minLat, maxLon, maxLat], \"view\" or null")?,
                    )),
                };
                if let Some(e) = extent {
                    self.ui.start_extent = e.map(|e| [e.min_x, e.min_y, e.max_x, e.max_y]);
                    if let Some(save) = &self.services.save_pref {
                        let text = self.ui.start_extent.map(|e| e.map(|x| format!("{x:.6}")).join(",")).unwrap_or_default();
                        save("start_extent", &text);
                    }
                }
                if let Some(w) = start_with {
                    if let Some(save) = &self.services.save_pref {
                        save("start_project", &w.pref());
                    }
                    self.ui.start_with = w;
                }
                if let Some(proj) = projection {
                    self.ui.start_projection =
                        if proj == rustgis_engine::map::Projection::WebMercator { String::new() } else { proj.code() };
                    if let Some(save) = &self.services.save_pref {
                        save("start_projection", &self.ui.start_projection);
                    }
                }
                return Ok(serde_json::json!({
                    "blank": self.ui.start_with == StartWith::Blank,
                    "project": self.ui.start_with.json(),
                    "lastProject": self.ui.last_project,
                    "projection": if self.ui.start_projection.is_empty() { "mercator" } else { self.ui.start_projection.as_str() },
                    "extent": self.ui.start_extent,
                }));
            }
            "ui.ribbon" => {
                self.ui.ribbon_minimized = p.get("minimized").and_then(Value::as_bool).unwrap_or(!self.ui.ribbon_minimized);
                self.ui.ribbon_peek = false;
                self.save_pref("ribbon_minimized", if self.ui.ribbon_minimized { "true" } else { "false" });
            }
            // The theme list in Settings is the one control for brightness; this picks its entry.
            "ui.theme" => {
                if !p.is_null() && !p.as_object().is_some_and(|params| params.keys().all(|key| key == "dark")) {
                    return Err(i18n::fmt("ui.theme accepts only the dark parameter", &[]));
                }
                let dark = match p.get("dark") {
                    None => !self.ui.dark,
                    Some(Value::Bool(dark)) => *dark,
                    Some(_) => return Err(i18n::fmt("ui.theme needs true or false at dark", &[])),
                };
                // The brightness asked for wins: a user file may rework Light or Dark.
                self.ui.dark = dark;
                let wanted = if dark { "Dark" } else { "Light" };
                // The name is the theme that will be drawn, so the button and the menu agree.
                self.ui.theme_name = self
                    .themes
                    .iter()
                    .find(|t| t.name == wanted && t.dark == dark)
                    .or_else(|| self.themes.iter().find(|t| t.dark == dark))
                    .map(|t| t.name.clone())
                    .unwrap_or_default();
                self.ui.dark_follows_system = false;
                self.save_pref("theme", &self.ui.theme_name);
                self.save_pref("dark", if dark { "true" } else { "false" });
            }
            // Picks a theme by name; no name follows the system again.
            "ui.themeFile" => {
                if !p.is_null() && !p.as_object().is_some_and(|params| params.keys().all(|key| key == "name")) {
                    return Err(i18n::fmt("ui.themeFile accepts only the name parameter", &[]));
                }
                let name = match p.get("name") {
                    Some(given) => given.as_str().ok_or_else(|| i18n::fmt("ui.themeFile needs a name string", &[]))?.trim().to_string(),
                    None => String::new(),
                };
                if name.is_empty() {
                    self.ui.theme_name.clear();
                    self.ui.dark_follows_system = true;
                    self.save_pref("theme", "");
                    self.save_pref("dark_fallback", if self.ui.dark { "true" } else { "false" });
                    self.save_pref("dark", "auto");
                } else {
                    self.use_theme(&name)?;
                }
            }
            "ui.themeLoad" => {
                if cfg!(target_arch = "wasm32") {
                    return Err(i18n::fmt("Loading a theme file needs the desktop app", &[]));
                }
                return self.ask_open_file(None, &["json"], Some(tl!("A theme file")), |app, picked| {
                    if let Some(path) = picked {
                        app.load_theme_file(std::path::Path::new(&path))?;
                    }
                    Ok(Value::Null)
                });
            }
            "ui.scale" => {
                if !p.is_null() && !p.as_object().is_some_and(|params| params.keys().all(|key| key == "factor")) {
                    return Err(i18n::fmt("ui.scale accepts only the factor parameter", &[]));
                }
                let factor = match p.get("factor") {
                    Some(given) => given
                        .as_f64()
                        .ok_or_else(|| i18n::fmt("ui.scale needs a number at factor", &[]))?
                        .clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32,
                    None => 1.0,
                };
                self.ui.interface_scale = theme::clamp_scale(factor);
                if self.ui.interface_scale != factor {
                    self.session.notify(
                        i18n::fmt("Interface scale held to {percent}%", &[("percent", &format!("{:.0}", self.ui.interface_scale * 100.0))]),
                        false,
                    );
                }
                self.save_pref("ui_scale", &self.ui.interface_scale.to_string());
            }
            "ui.themeReload" => self.load_themes(),
            "ui.measurementUnits" => {
                let imperial = match p.get("units") {
                    None => !self.ui.measurement_imperial,
                    Some(Value::String(v)) if v.eq_ignore_ascii_case("metric") => false,
                    Some(Value::String(v)) if v.eq_ignore_ascii_case("imperial") => true,
                    _ => return Err(tl!("Measurement units must be metric or imperial").into()),
                };
                self.ui.measurement_imperial = imperial;
                self.save_pref("measurement_units", if imperial { "imperial" } else { "metric" });
            }
            "ui.coordinateFormat" => {
                let format = match p.get("format") {
                    None | Some(Value::Null) => self.map.coord_format.next(),
                    Some(Value::String(v)) => CoordReadout::from_code(v)
                        .ok_or_else(|| tl!("The coordinate format must be map, layer, decimal, dms, utm or mgrs").to_string())?,
                    _ => return Err(tl!("The coordinate format must be map, layer, decimal, dms, utm or mgrs").into()),
                };
                self.map.coord_format = format;
                self.save_pref(coordreadout::PREF, format.code());
            }
            "ui.moveSharedVertices" => {
                let on = match p.get("on") {
                    None => !self.map.move_shared_vertices,
                    Some(Value::Bool(on)) => *on,
                    _ => return Err(tl!("Shared vertices must be on or off").into()),
                };
                if on != self.map.move_shared_vertices {
                    self.map.cancel_vertex_drag();
                    self.map.move_shared_vertices = on;
                }
                return Ok(serde_json::json!({"on": on}));
            }
            "ui.traceEdges" => {
                let on = match p.get("on") {
                    None => !self.map.trace_edges,
                    Some(Value::Bool(on)) => *on,
                    _ => return Err(tl!("Trace must be on or off").into()),
                };
                self.map.trace_edges = on;
                return Ok(serde_json::json!({"on": on}));
            }
            "ui.map.gpu" => {
                self.map.gpu_enabled = p.get("on").and_then(Value::as_bool).unwrap_or(!self.map.gpu_enabled);
                self.map.gpu_turned_off = !self.map.gpu_enabled;
                // Replace the flag and drop any retained placer so an upload from before this
                // click cannot undo turning the GPU on, and a mesh marked failed on the old
                // placer is tried again.
                if self.map.gpu_enabled {
                    self.map.reset_tilt_placement();
                }
                // `"remember": false` turns it on or off for this visit only (a `?gpu` link).
                if p.get("remember").and_then(Value::as_bool) != Some(false) {
                    self.save_pref("ui.map.gpu", if self.map.gpu_enabled { "1" } else { "0" });
                }
                // Turned off, what the map holds on the card is let go (the tilted map's placed
                // mesh too), even while a layout is shown instead of the map.
                if self.map.gpu_enabled {
                    self.map.invalidate();
                } else {
                    self.map.drop_gpu();
                }
            }
            "ui.commandSearch" => self.ui.command_search = Some(String::new()),
            "ui.about" => self.ui.about = true,
            "ui.reportProblem" => self.open_problem_report(),
            // Back from the desktop interface to the phone's, which the shell left in `touch`.
            "ui.touchInterface" => match (self.chrome, self.touch) {
                (Some(_), _) => {}
                (None, Some(touch)) => self.chrome = Some(touch),
                (None, None) => return Err(tl!("There is no touch interface to go back to: it is on phones.").into()),
            },
            "ui.checkUpdate" => self.update.check(),
            // The MCP relay for `rustgis-cli mcp --attach`: starts a loopback listener off until
            // asked. Running the command again reports its address; the app owns its lifetime.
            #[cfg(not(target_arch = "wasm32"))]
            "ui.mcpRelay" => {
                if p.get("stop").and_then(Value::as_bool).unwrap_or(false) {
                    // Idempotent: stopping an already stopped relay is not an error.
                    connectui::stopped(self);
                    if let Some(relay) = self.relay.take() {
                        relay.stop();
                        self.session.notify(tl!("MCP relay stopped").to_string(), false);
                    }
                } else if let Some(relay) = &self.relay {
                    // A named port is a request to listen there; silently ignoring it would hide
                    // the mistake, so it is refused with the way out instead of rebinding.
                    if let Some(asked) = p.get("port").and_then(Value::as_u64).and_then(|n| u16::try_from(n).ok())
                        && asked != relay.port()
                    {
                        return Err(i18n::fmt(
                            "MCP relay is already listening on 127.0.0.1:{port}; stop it first to use port {asked}",
                            &[("port", &relay.port().to_string()), ("asked", &asked.to_string())],
                        ));
                    }
                    let text = i18n::fmt("MCP relay listening on 127.0.0.1:{port}", &[("port", &relay.port().to_string())]);
                    self.session.notify(text, false);
                } else {
                    // A port asked for that isn't one is an error, as RUSTGIS_MCP_PORT's is.
                    let port = match p.get("port") {
                        None | Some(Value::Null) => rustgis_assistant::relay::default_port()?,
                        Some(v) => v.as_u64().and_then(|n| u16::try_from(n).ok()).ok_or_else(|| {
                            i18n::fmt("ui.mcpRelay: port {port} is not a port number (0 to 65535)", &[("port", &v.to_string())])
                        })?,
                    };
                    let relay = rustgis_assistant::relay::Relay::start_connected(port, connectui::relay_access(self))?;
                    // Where it is, for clients and setup scripts; the relay works without it.
                    if let Err(e) = relay.publish_endpoint() {
                        log::warn!("MCP relay: could not publish its endpoint file: {e}");
                    }
                    relay.set_audit_dir(rustgis_assistant::audit::dir());
                    // The relay only queues; the frame runs the messages, so a queued message
                    // asks for the frame that will run it. Before the first frame there is no
                    // context yet; `logic` gives the relay its wake once one exists.
                    if let Some(ctx) = &self.frame_ctx {
                        let ctx = ctx.clone();
                        relay.set_wake(Box::new(move || ctx.request_repaint()));
                    } else {
                        self.relay_wake_pending = true;
                    }
                    let text = i18n::fmt("MCP relay listening on 127.0.0.1:{port}", &[("port", &relay.port().to_string())]);
                    self.session.notify(text, false);
                    self.relay = Some(relay);
                }
            }
            "ui.plugins" => {
                self.plugins.open = p.get("open").and_then(Value::as_bool).unwrap_or(!self.plugins.open);
                if let Some(url) = p.get("registry").and_then(Value::as_str) {
                    self.plugins.url = url.to_string();
                    self.plugins.set_registry(None);
                }
                if let Some(filter) = p.get("filter").and_then(Value::as_str) {
                    self.plugins.filter = filter.chars().take(200).collect();
                }
                if let Some(tab) = p.get("tab").and_then(Value::as_str) {
                    self.plugins.tab = match tab {
                        "browse" => pluginsui::Tab::Browse,
                        "settings" => pluginsui::Tab::Settings,
                        _ => pluginsui::Tab::Installed,
                    };
                }
            }
            "ui.extensions" => {
                self.extensions.open = p.get("open").and_then(Value::as_bool).unwrap_or(!self.extensions.open);
            }
            "ui.installPlugin" => pluginsui::install_from_file(self, p.get("path").and_then(Value::as_str)),
            // What a click with Explore does: identify there and show the popup.
            "ui.identify" => {
                // The engine checks the coordinates; the popup reuses them.
                let (lon, lat) = (p.get("lon").cloned().unwrap_or(Value::Null), p.get("lat").cloned().unwrap_or(Value::Null));
                let params = json!({"lon": lon, "lat": lat, "tolerancePx": 5});
                self.identify_in_popup(&params)?;
            }
            "ui.shortcuts.set" | "ui.shortcuts.reset" | "ui.shortcuts.export" | "ui.shortcuts.import" => {
                return shortcutfile::run(self, id, p);
            }
            "ui.shortcuts" => self.ui.shortcuts = true,
            "ui.customizeShortcuts" => self.ui.shortcut_editor.open = true,
            "ui.labelWeights" => self.ui.label_weights = true,
            // Copy, cut and copy path also put their text on the system clipboard.
            "ui.copy" | "ui.cut" | "ui.copyPath" => {
                let cmd = match id {
                    "ui.copy" => "edit.copy",
                    "ui.cut" => "edit.cut",
                    _ => "layer.copyPath",
                };
                let v = self.run(cmd, p.clone())?;
                if let Some(t) = v.get("text").and_then(Value::as_str) {
                    self.ui.copy_out = Some(t.to_string());
                }
                if id == "ui.copyPath" {
                    self.session
                        .notify(i18n::fmt("Copied {path}", &[("path", v.get("text").and_then(Value::as_str).unwrap_or(""))]), false);
                }
                return Ok(v);
            }
            "ui.backstage" => self.ui.backstage = p.get("open").and_then(Value::as_bool).unwrap_or(!self.ui.backstage),
            "ui.tab" => {
                if let Some(t) = p.get("tab").and_then(Value::as_str) {
                    self.ui.tab = ribbon::current_tab(t).to_string();
                }
            }
            // Delimited text: the file, then the dialog to pick its columns. With options (a
            // script's), the file is read with them instead.
            "ui.addDelimited" => {
                let opts = p.is_object().then(|| p.clone());
                if let Some(open) = &self.services.open_async {
                    self.ui.pending_layout_picture = false;
                    self.ui.pending_picture = None;
                    self.ui.pending_open = None;
                    // `null`: the dialog, for the file picked.
                    self.ui.pending_csv = Some(opts.unwrap_or(Value::Null));
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    if cfg!(target_arch = "wasm32") {
                        self.ui.csv_request = self.ui.csv_request.wrapping_add(1);
                        open(&format!("text:{}", self.ui.csv_request));
                    } else {
                        open("text");
                    }
                } else if let Some(path) = dialogs::pick_open(
                    &["csv", "tsv", "txt", "dat", "gz", "xlsx", "xlsm", "xlsb", "xls", "ods"],
                    tl!("Delimited text and spreadsheets"),
                ) {
                    return match opts {
                        Some(mut q) => {
                            q["path"] = json!(path);
                            #[cfg(not(target_arch = "wasm32"))]
                            let added = readjob::run(self, "layer.addData", q);
                            #[cfg(target_arch = "wasm32")]
                            let added = self.run("layer.addData", q);
                            added
                        }
                        None => dialogs::open_csv(self, &path.clone(), dialogs::CsvSource::Path(path)),
                    };
                }
            }
            // A DXF drawing: the file, then Import DXF to pick its coordinate system and whether
            // its blocks are drawn. With options (a script's), the file is read with them instead.
            "ui.addDxf" => {
                let opts = p.is_object().then(|| p.clone());
                if let Some(open) = &self.services.open_async {
                    self.ui.pending_layout_picture = false;
                    self.ui.pending_picture = None;
                    self.ui.pending_open = None;
                    self.ui.pending_csv = None;
                    // `null`: the dialog, for the file picked.
                    if self.ui.pending_dxf.len() >= 64 {
                        return Err(tl!("Too many DXF pickers are open; close one before choosing another drawing").into());
                    }
                    self.ui.next_dxf = self.ui.next_dxf.checked_add(1).ok_or(tl!("DXF picker request limit reached"))?;
                    let id = self.ui.next_dxf;
                    self.ui.pending_dxf.insert(id, opts.unwrap_or(Value::Null));
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open(&format!("dxf:{id}"));
                } else if let Some(path) = dialogs::pick_open(&["dxf"], tl!("DXF drawing")) {
                    return match opts {
                        Some(mut q) => {
                            q["path"] = json!(path);
                            dialogs::add_dxf_file(self, q)
                        }
                        None => dialogs::open_dxf_path(self, &path),
                    };
                }
            }
            // A project by its web address (a `?project=` link): downloaded off the frame, opened
            // when it lands: native projects replace it; GeoLibre imports add a map (see `poll_downloads`).
            "ui.openUrl" => {
                if self.embedded {
                    return Err(tl!("Embedded sessions receive projects from the host page").into());
                }
                let url = p.get("url").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty()).ok_or("url is required")?;
                let url = rustgis_engine::map::geolibre::download_url(url);
                let url = url.as_str();
                let slot: Slot<Result<(Vec<u8>, Reach), String>> = Slot::default();
                let land = slot.clone();
                // With where it was read: what the project names reaches no wider.
                rustgis_engine::render::rustgis_tiles::cache::download_detailed_with_origin(
                    url,
                    if rustgis_engine::map::geolibre::is_project_file(url) {
                        rustgis_engine::map::geolibre::MAX_TEXT
                    } else {
                        rustgis_engine::render::rustgis_tiles::cache::MAX_DOWNLOAD
                    },
                    Box::new(move |r| {
                        let r = r.map(|fetched| (fetched.bytes, fetched.origin.reach())).map_err(|failure| failure.coded_message());
                        *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                    }),
                );
                self.session.notify(i18n::fmt("Opening {url}…", &[("url", &rustgis_engine::sources::address_in_message(url))]), false);
                let id = self.session.download_started();
                if let Some((old, ..)) = self.ui.project_download.replace((id, url.to_string(), slot)) {
                    self.session.download_failed(old);
                }
            }
            // A STAC item's or collection's address (a `?stac=` link): STAC Search opens on it,
            // and an item's default asset is added.
            "ui.stacLink" => {
                let url = p.get("url").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty()).ok_or("url is required")?;
                stacui::open_link(self, url)?;
            }
            // STAC Search (`ui.stac`), or a Web Data service that is STAC Search on one API or
            // catalog (`ui.stac.planet`, `ui.stac.portolan`, `ui.stac.sentinel2`, `ui.stac.vantor`,
            // `ui.stac.usgsLidar`); `{"search": true}` finds items at once.
            "ui.stac" => stacui::open_preset(self, None, p)?,
            other if other.starts_with("ui.stac.") => {
                let preset = other
                    .strip_prefix("ui.stac.")
                    .and_then(stacui::Preset::from_id)
                    .ok_or_else(|| rustgis_engine::data::error::ErrorCode::UnknownCommand.message(format!("unknown command '{other}'")))?;
                stacui::open_preset(self, Some(preset), p)?;
            }
            // Search Open Data: the dialog, then (with a query) the search, off the frame.
            "ui.searchOpenData" => {
                self.run("ui.dialog", json!({"name": "opendata"}))?;
                opendataui::start(self, p);
            }
            // Data by its web address: the dialog, then (with an address) the download, off the
            // frame; it's added when it lands. A PMTiles archive is a tile layer, never downloaded.
            "ui.addUrl" => return self.add_url(p, None, None),
            "ui.connection" => {
                // The form's keys are for a SQL Server geodatabase form only: given anywhere else
                // they would be ignored without a word.
                let form = p.get("form").and_then(Value::as_bool) == Some(true);
                let kind = match p.get("id").and_then(Value::as_str) {
                    Some(id) => self.session.connections.find(id).map(|c| c.kind.clone()),
                    None => Some(p.get("kind").and_then(Value::as_str).unwrap_or("service").to_owned()),
                };
                let form_keys = ["sdeFile", "server", "database"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null()));
                if (form_keys && !form) || (form && kind.as_deref().is_some_and(|k| k != "sqlserver")) {
                    return Err(tl!(
                        "form, server, database and sdeFile are for a SQL Server geodatabase form: give \"kind\": \"sqlserver\" and \"form\": true"
                    )
                    .into());
                }
                if let Some(id) = p.get("id").and_then(Value::as_str) {
                    connectionui::open_edit(self, id)?;
                } else {
                    connectionui::open_new(self, p.get("kind").and_then(Value::as_str).unwrap_or("service"))?;
                }
                // An enterprise geodatabase: SQL Server's form (server, sign-in, database), filled
                // with what is given, or from a .sde file. A file that is refused says why in the
                // form, which stays open to enter the connection by hand.
                if p.get("form").and_then(Value::as_bool) == Some(true) && self.ui.connection.kind == "sqlserver" {
                    let text = |key: &str| p.get(key).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
                    if let Err(e) = connectionui::use_form(&mut self.ui.connection, text("server"), text("database")) {
                        self.dialogs.error = Some(e);
                    } else if let Some(file) = text("sdeFile")
                        && let Err(e) = connectionui::fill_from_sde(self, file)
                    {
                        self.dialogs.error = Some(e);
                    }
                }
                if p.get("test").and_then(Value::as_bool) == Some(true) {
                    connectionui::start_test(self);
                }
            }
            // Choose S3 connection: the saved connection that reads the project's S3 sources
            // waiting for a choice (`connection.resolveS3` does it).
            "ui.s3Connections" => connectionui::open_chooser(self)?,
            // A map or feature service: the dialog, then (with an address) its capabilities,
            // fetched off the frame; the dialog lists its layers when they land.
            "ui.importService" => serviceui::start(self, p, false)?,
            "ui.refreshService" => serviceui::start(self, p, true)?,
            "ui.addService" => {
                let Some(url) = p.get("url").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty()) else {
                    return self.run("ui.dialog", json!({"name": "addService"}));
                };
                // An address a document read from the internet named (`fromDocument`, below) may not
                // point into the local network: refused before anything opens.
                let from_document = p.get("fromDocument").and_then(Value::as_bool) == Some(true);
                if from_document {
                    rustgis_engine::render::rustgis_tiles::address::check_reach(url, Reach::Public)
                        .map_err(|e| connectionui::translated(&e))?;
                }
                let connection = p
                    .get("connection")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| serviceui::connection_for(self, self.dialogs.connection.as_deref(), url).map(str::to_string));
                // A catalogue: the dialog's search, run for the words given.
                if p.get("type").and_then(Value::as_str) == Some("csw") {
                    if self.dialogs.open != Some("addService") {
                        self.run("ui.dialog", json!({"name": "addService"}))?;
                    }
                    self.dialogs.mode = "csw";
                    self.dialogs.connection = connection;
                    // A catalogue a document read from the internet named is searched only there
                    // (its requests follow its record, `cswui::search`).
                    if from_document {
                        cache::restrict_to_public(url);
                    }
                    self.ui.csw.url = url.to_string();
                    self.ui.csw.query = p.get("query").and_then(Value::as_str).unwrap_or("").to_string();
                    self.ui.csw.use_view = p.get("bbox").and_then(Value::as_str) == Some("view");
                    cswui::search(self, 1);
                    return Ok(Value::Null);
                }
                let kind: &'static str = match p.get("type").and_then(Value::as_str).unwrap_or("auto") {
                    "wms" => "wms",
                    "wmts" => "wmts",
                    "wfs" => "wfs",
                    "wcs" => "wcs",
                    "ogcapi" => "ogcapi",
                    "arcgis" => "arcgis",
                    _ => "auto",
                };
                // Opened from a menu (Home › Add › Web Data): the dialog with it.
                if self.dialogs.open != Some("addService") {
                    self.run("ui.dialog", json!({"name": "addService"}))?;
                }
                // The Type shown is the connection's.
                self.dialogs.mode = kind;
                // Another service: its own list, unfiltered and unmasked (Open keeps the way back).
                self.ui.service_browse.filter.clear();
                self.ui.service_browse.back.clear();
                self.ui.service_browse.mask = None;
                let mut source = json!({"url":url});
                if let Some(connection) = &connection {
                    source["connection"] = json!(connection);
                }
                let bound =
                    rustgis_engine::service_logins::request_params(&mut self.session, &source).map_err(|e| connectionui::translated(&e))?;
                let resolved_connection = bound.get("connection").and_then(Value::as_str).map(str::to_string);
                let url = bound.get("url").and_then(Value::as_str).unwrap_or(url);
                let caps = rustgis_engine::data::ogc::capabilities_url(url, (kind != "auto").then_some(kind));
                // An address a document read from the internet named (a catalogue's or a portal's
                // entry, `fromDocument`) leads only there: its capabilities, the documents they
                // link to and the layers they list (`service.layers` reads the address's record).
                // It can only narrow what the address may reach.
                if from_document {
                    cache::restrict_to_public(url);
                    cache::restrict_to_public(&caps);
                }
                // A refusal is told with what the server said (#509).
                let slot = fetch_detailed_into(&caps);
                // The dialog shows the address connected to, however the connection was asked for.
                self.dialogs.text = rustgis_engine::data::login_address::inner(url).to_string();
                self.dialogs.connection = connection;
                self.ui.service = Some(ServiceConn {
                    url: url.to_string(),
                    connection: resolved_connection,
                    kind,
                    slot,
                    reading: None,
                    text: None,
                    documents: Vec::new(),
                    pending: Some(caps),
                    listing: None,
                    added: None,
                    error: None,
                    failure: None,
                    typed: None,
                    search: None,
                });
            }
            "ui.importShapefile" => {
                let text = p.get("crs").and_then(Value::as_str).ok_or(tl!("Source coordinate system is required"))?;
                rustgis_engine::data::raster::Crs::parse_typed(text)?;
                if let Some(open) = &self.services.open_async {
                    self.ui.pending_layout_picture = false;
                    self.ui.pending_picture = None;
                    self.ui.pending_open = None;
                    self.ui.pending_csv = None;
                    self.ui.pending_shapefile = Some(json!({"crs": text}));
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("shapefile");
                } else if let Some(path) = dialogs::pick_open(&["shp", "zip"], tl!("Shapefile")) {
                    let text = text.to_string();
                    self.remember_crs_if_listed(&text);
                    // Read on a thread of its own, as Add Data's other files are.
                    #[cfg(not(target_arch = "wasm32"))]
                    return readjob::run(self, "layer.addData", json!({"path": path, "crs": text}));
                    #[cfg(target_arch = "wasm32")]
                    return self.run("layer.addData", json!({"path": path, "crs": text}));
                }
            }
            "ui.addData" => {
                if let Some(open) = &self.services.open_async {
                    // A picker cancelled earlier mustn't claim this file.
                    self.ui.pending_layout_picture = false;
                    self.ui.pending_picture = None;
                    self.ui.pending_open = None;
                    self.ui.pending_csv = None;
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("data");
                } else if let Some(path) = dialogs::pick_open(&add_data_extensions(), tl!("Vector and raster data")) {
                    return layerchooser::add_file(self, &path);
                }
            }
            "ui.open" => {
                if let Some(open) = &self.services.open_async {
                    // A picker cancelled earlier mustn't claim this file.
                    self.ui.pending_layout_picture = false;
                    self.ui.pending_picture = None;
                    self.ui.pending_open = None;
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("project");
                    if !self.services.path_picker {
                        self.ui.backstage = false;
                    }
                } else if let Some(path) = dialogs::pick_open(&open_extensions(), &open_filter()) {
                    return self.open_project_by_path(&path);
                }
            }
            // Save writes back to the document the project came from, where the phone allows it;
            // Save As, and a project with no such document, ask where.
            "ui.save" | "ui.saveAs" if self.services.save_project.is_some() => {
                saveprompt::start_project_save(self, id == "ui.save")?;
            }
            // The browser can't write a file in place: Save downloads the project again under the
            // file name it was saved or opened as, and Save As (or a first Save) asks for one.
            "ui.save" | "ui.saveAs" if self.services.download.is_some() => {
                let name = format!("{}.rgis", self.session.project.name);
                if id == "ui.save" && self.ui.web_file.as_deref() == Some(name.as_str()) {
                    self.save_download(&name)?;
                } else {
                    self.dialogs.open("saveProject", &self.session)?;
                }
            }
            "ui.save" => {
                if self.session.path.is_some() {
                    return self.run("project.save", Value::Null);
                }
                return self.run("ui.saveAs", Value::Null);
            }
            "ui.saveAs" => {
                let name = format!("{}.rgis", self.session.project.name);
                let opened = self.session.opened;
                let owns_after_save = std::mem::take(&mut self.save_prompt.save_as_for_prompt);
                if self.save_prompt.save_as_picker {
                    if owns_after_save {
                        self.save_prompt.after_save = None;
                        self.save_prompt.after_save_picker = false;
                        self.save_prompt.save_as_for_prompt = false;
                    }
                    return Err(tl!("A Save As picker is already open.").to_string());
                }
                self.save_prompt.save_as_picker = true;
                let result = self.ask_save(&name, &["rgis"], tl!("RustGIS project"), move |app, picked| {
                    app.save_prompt.save_as_picker = false;
                    let clear = |app: &mut RustGisApp| {
                        if owns_after_save {
                            app.save_prompt.after_save = None;
                            app.save_prompt.after_save_picker = false;
                        }
                    };
                    let Some(path) = picked else {
                        if owns_after_save {
                            clear(app);
                        } else {
                            crate::saveprompt::save_as_ended(app);
                        }
                        return Ok(Value::Null);
                    };
                    if app.session.opened != opened {
                        stale_pick(app, tl!("the project"));
                        if owns_after_save {
                            clear(app);
                        } else {
                            crate::saveprompt::save_as_ended(app);
                        }
                        return Ok(Value::Null);
                    }
                    let r = app.run("project.saveAs", json!({"path": path}));
                    if owns_after_save {
                        if r.is_ok() {
                            app.save_prompt.after_save_picker = false;
                            #[cfg(not(target_arch = "wasm32"))]
                            if !exportjob::saving(app) {
                                crate::saveprompt::saved_off_frame(app, true);
                            }
                        } else {
                            clear(app);
                        }
                    } else if r.is_ok() {
                        crate::saveprompt::save_as_started(app);
                    } else {
                        crate::saveprompt::save_as_ended(app);
                    }
                    r
                });
                if result.is_err() && self.save_prompt.save_as_picker {
                    self.save_prompt.save_as_picker = false;
                    crate::saveprompt::save_as_ended(self);
                }
                return result;
            }
            // Layouts: export (PDF/PNG/SVG), print, save and import layout files, draw frames.
            "ui.exportLayout" | "ui.printLayout" => {
                let li = self.session.active_layout.ok_or("open a layout first")?;
                let name = self.session.project.layouts.get(li).map(|l| l.name.clone()).unwrap_or_default();
                let opened = self.session.opened;
                let layout_instance = self.session.project.layouts.get(li).map(|l| l.instance_id());
                let print = id == "ui.printLayout";
                // Print is always a PDF at 300 dpi; Export takes a format and a resolution.
                let format = match p.get("format").filter(|v| !v.is_null()) {
                    _ if print => Some("pdf"),
                    None => None,
                    Some(v) => Some(
                        ["pdf", "png", "svg"].into_iter().find(|f| v == f).ok_or_else(|| tl!("format is pdf, png or svg").to_string())?,
                    ),
                };
                // Passed on as given: `layout.export` reads it, a number in text too.
                let dpi = p.get("dpi").filter(|v| !v.is_null() && !print).cloned();
                if self.services.download.is_some() {
                    let dpi = dpi.unwrap_or_else(|| json!(if print { 300 } else { 150 }));
                    let params = json!({"layout": li, "dpi": dpi, "georeference": self.ui.pdf_georeference});
                    let file = format!("{name}.{}", format.unwrap_or("pdf"));
                    return self.run_offering("layout.export", &file, params, None);
                } else if print {
                    #[cfg(target_arch = "wasm32")]
                    return Err(tl!("printing needs the desktop app").into());
                    #[cfg(not(target_arch = "wasm32"))]
                    return exportjob::print_layout(self, li, &name);
                } else {
                    let (exts, kinds): (&[&str], _) = match format {
                        Some("png") => (&["png"], tl!("PNG")),
                        Some("svg") => (&["svg"], tl!("SVG")),
                        Some(_) => (&["pdf"], tl!("PDF")),
                        None => (&["pdf", "png", "svg"], tl!("PDF, PNG or SVG")),
                    };
                    let suggested = format!("{name}.{}", exts[0]);
                    let dpi = dpi.unwrap_or_else(|| json!(200));
                    let georeference = self.ui.pdf_georeference;
                    return self.ask_save(&suggested, exts, kinds, move |app, picked| {
                        if let Some(path) = picked {
                            let current = (app.session.opened == opened)
                                .then(|| app.session.project.layouts.iter().position(|l| Some(l.instance_id()) == layout_instance))
                                .flatten();
                            let Some(current) = current else {
                                stale_pick(app, tl!("the project or layout"));
                                return Ok(Value::Null);
                            };
                            // Drawn on a thread of its own, with progress and Cancel in the status bar.
                            let params = json!({"layout": current, "path": path, "dpi": dpi, "georeference": georeference});
                            #[cfg(not(target_arch = "wasm32"))]
                            return exportjob::start(app, "layout.export", params);
                            #[cfg(target_arch = "wasm32")]
                            return app.run("layout.export", params);
                        }
                        Ok(Value::Null)
                    });
                }
            }
            "ui.newReport" => {
                let r = self.run("report.new", Value::Null);
                if r.is_ok() {
                    self.ui.open_right(RightPane::Report);
                }
                return r;
            }
            "ui.reportLayoutFile" => {
                if let Some(open) = &self.services.open_async {
                    self.ui.pending_open = Some("report.existingTemplate");
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("item");
                } else if let Some(path) = dialogs::pick_open(&["rgislayout"], tl!("RustGIS layout")) {
                    return self.run("report.existingTemplate", json!({"path": path}));
                }
            }
            // Reports: export as PDF (or PNG, the first page).
            "ui.exportReport" => {
                let i = rustgis_engine::cmd::report::index(&self.session, p)?;
                let name = self.session.project.reports.get(i).map(|r| r.name.clone()).unwrap_or_default();
                let opened = self.session.opened;
                let report_instance = self.session.project.reports.get(i).map(|r| r.instance_id());
                if self.services.download.is_some() {
                    return self.run_offering("report.export", &format!("{name}.pdf"), json!({"report": i, "dpi": 150}), None);
                } else {
                    let suggested = format!("{name}.pdf");
                    return self.ask_save(&suggested, &["pdf", "png"], tl!("PDF or PNG"), move |app, picked| {
                        if let Some(path) = picked {
                            let current = (app.session.opened == opened)
                                .then(|| app.session.project.reports.iter().position(|r| Some(r.instance_id()) == report_instance))
                                .flatten();
                            let Some(current) = current else {
                                stale_pick(app, tl!("the project or report"));
                                return Ok(Value::Null);
                            };
                            // Drawn on a thread of its own, with progress and Cancel in the status bar: a
                            // layer read in place is read whole for it.
                            let params = json!({"report": current, "path": path, "dpi": 200});
                            #[cfg(not(target_arch = "wasm32"))]
                            return exportjob::start(app, "report.export", params);
                            #[cfg(target_arch = "wasm32")]
                            return app.run("report.export", params);
                        }
                        Ok(Value::Null)
                    });
                }
            }
            "ui.saveLayout" => {
                let li = self.session.active_layout.ok_or("open a layout first")?;
                let l = self.session.project.layouts.get(li).cloned().ok_or("open a layout first")?;
                let opened = self.session.opened;
                let layout_instance = l.instance_id();
                if self.services.download.is_some() {
                    return self.run_offering("layout.save", &format!("{}.rgislayout", l.name), json!({"layout": li}), None);
                } else {
                    let suggested = format!("{}.rgislayout", l.name);
                    return self.ask_save(&suggested, &["rgislayout"], tl!("RustGIS layout"), move |app, picked| {
                        if let Some(path) = picked {
                            let current = (app.session.opened == opened)
                                .then(|| app.session.project.layouts.iter().position(|l| l.instance_id() == layout_instance))
                                .flatten();
                            let Some(current) = current else {
                                stale_pick(app, tl!("the project or layout"));
                                return Ok(Value::Null);
                            };
                            return app.run("layout.save", json!({"layout": current, "path": path}));
                        }
                        Ok(Value::Null)
                    });
                }
            }
            "ui.importLayout" => {
                if let Some(open) = &self.services.open_async {
                    // A picker cancelled earlier mustn't claim this file.
                    self.ui.pending_layout_picture = false;
                    self.ui.pending_picture = None;
                    self.ui.pending_open = None;
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("layout");
                } else if let Some(path) = dialogs::pick_open(&["rgislayout"], tl!("RustGIS layout")) {
                    return self.run("layout.import", json!({"path": path}));
                }
            }
            "ui.layoutPicture" => {
                let li = self.session.active_layout.ok_or("open a layout first")?;
                if let Some(open) = &self.services.open_async {
                    self.ui.pending_layout_picture = true;
                    self.ui.pending_layout_picture_for =
                        self.session.project.layouts.get(li).map(|layout| (self.session.opened, layout.instance_id()));
                    self.ui.pending_picture = None;
                    self.ui.pending_open = None;
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("picture");
                } else if let Some(path) = dialogs::pick_open(&["png", "jpg", "jpeg"], tl!("Pictures")) {
                    let v = self.run("layout.addElement", json!({"layout": li, "kind": "picture", "path": path}))?;
                    self.layout.selected = v["element"].as_u64().map(|v| v as u32);
                }
            }
            // Project items: save (a file dialog, or a download on the web) and open.
            "ui.previewShapeConversion" => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    return readjob::run_shape_conversion(self, p.clone());
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let result = self.run("edit.previewShapeConversion", p.clone());
                    shapeconvert::landed(self, p.get("request").and_then(Value::as_u64), Landed::Ran(result.clone()));
                    return result;
                }
            }
            "ui.convertShape" => {
                shapeconvert::open(self, p)?;
            }
            "ui.saveItem" => {
                let kind = p.get("kind").and_then(Value::as_str).ok_or("kind is required")?;
                #[cfg(not(target_arch = "wasm32"))]
                if kind == "fieldPackage" && self.reads_off_frame && self.services.download.is_none() {
                    exportjob::idle(self)?;
                    let name = rustgis_engine::cmd::field::suggested_name(&self.session, p);
                    let p = p.clone();
                    let owner = dialogs::MapOwner::of(&self.session);
                    return self.ask_save(&name, &["rgisfield"], tl!("RustGIS field package"), move |app, picked| {
                        let Some(path) = picked else { return Ok(Value::Null) };
                        if !owner.holds(&app.session) {
                            stale_pick(app, tl!("the project or map"));
                            return Ok(Value::Null);
                        }
                        let mut params = p;
                        if let Some(fields) = params.as_object_mut() {
                            fields.remove("kind");
                            fields.insert("path".into(), json!(path));
                        }
                        app.run("offline.package", params)
                    });
                }
                // One that holds layers' features or is drawn is made once its file is chosen, by the
                // command that saves it, on a thread of its own with progress and Cancel.
                #[cfg(not(target_arch = "wasm32"))]
                if self.reads_off_frame
                    && self.services.download.is_none()
                    && let Some(saved) = rustgis_engine::cmd::items::saved_by(&self.session, kind, p)
                {
                    exportjob::idle(self)?;
                    let (command, params, name) = saved.inspect_err(|e| self.session.notify(e.clone(), true))?;
                    let (ext, label) =
                        rustgis_engine::cmd::items::ITEMS.iter().find(|i| i.0 == kind).map_or(("json", "File"), |i| (i.1, i.2));
                    return self.ask_export(command, params, &name, (ext, tl!(label)), |_, ran| ran);
                }
                // A field package makes an offline area first: one not saved after all goes again.
                let areas = self.session.project.offline_areas.len();
                let opened = self.session.opened;
                let session = &mut self.session;
                let (name, bytes, notes) =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rustgis_engine::cmd::items::item_output(session, kind, p)))
                        .unwrap_or_else(|payload| Err(crate::bug("saving", payload.as_ref())))
                        .inspect_err(|e| {
                            // An area a field package made before it failed goes too.
                            rustgis_engine::cmd::field::forget_new_areas(&mut self.session, areas);
                            self.session.notify(e.clone(), true);
                        })?;
                let made_areas: Vec<String> = self.session.project.offline_areas.iter().skip(areas).map(|a| a.id.clone()).collect();
                if self.services.download.is_some() {
                    // Not handed over (the failure is said): the area made for it goes too.
                    if self.download(&name, bytes) {
                        for note in notes {
                            self.session.say(note);
                        }
                    } else {
                        rollback_offline_areas(self, &made_areas);
                    }
                    // An offline area made for the package is a change to the project, to be saved:
                    // Bring Back needs it. (Saving here runs no command, so nothing else marks it.)
                    if made_areas.iter().any(|id| self.session.project.offline_areas.iter().any(|a| a.id == *id)) {
                        self.session.mark_unsaved();
                    }
                } else {
                    let (ext, label) =
                        rustgis_engine::cmd::items::ITEMS.iter().find(|i| i.0 == kind).map_or(("json", "File"), |i| (i.1, i.2));
                    let label = tl!(label).to_string();
                    return self.ask_save(&name, &[ext], &label, move |app, picked| {
                        let Some(path) = picked else {
                            if app.session.opened == opened {
                                rollback_offline_areas(app, &made_areas);
                            }
                            return Ok(Value::Null);
                        };
                        if app.session.opened != opened {
                            stale_pick(app, tl!("the project"));
                            return Ok(Value::Null);
                        }
                        if let Err(e) = rustgis_engine::data::io::write_atomic(std::path::Path::new(&path), &bytes) {
                            rollback_offline_areas(app, &made_areas);
                            return Err(e.to_string());
                        }
                        for note in notes {
                            app.session.say(note);
                        }
                        app.session.notify(i18n::fmt("Saved {name}", &[("name", &path)]), false);
                        if made_areas.iter().any(|id| app.session.project.offline_areas.iter().any(|a| a.id == *id)) {
                            app.session.mark_unsaved();
                        }
                        Ok(Value::Null)
                    });
                }
            }
            "ui.openItem" => {
                let kind = p.get("kind").and_then(Value::as_str).ok_or("kind is required")?;
                let (cmd, exts, label, purpose) = OPEN_ITEMS
                    .iter()
                    .find(|(k, ..)| *k == kind)
                    .map(|&(_, cmd, exts, label, purpose)| (cmd, exts, label, purpose))
                    .ok_or_else(|| format!("unknown item '{kind}'"))?;
                if let Some(open) = &self.services.open_async {
                    self.ui.pending_open = Some(cmd);
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open(purpose);
                } else if let Some(path) = dialogs::pick_open(exts, tl!(label)) {
                    let r = self.run_by_user(cmd, json!({"path": path}));
                    self.map.invalidate();
                    return r;
                }
            }
            "ui.addFolder" => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let opened = self.session.opened;
                    return self.ask_folder(None, move |app, picked| {
                        if let Some(dir) = picked {
                            if app.session.opened != opened {
                                stale_pick(app, tl!("the project"));
                                return Ok(Value::Null);
                            }
                            return app.run("project.addFolder", json!({"path": dir}));
                        }
                        Ok(Value::Null)
                    });
                }
                #[cfg(target_arch = "wasm32")]
                return Err("folder connections need the desktop app".into());
            }
            "ui.captureMap" => {
                let session = &mut self.session;
                let png =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rustgis_engine::cmd::share::map_png_fitted(session, 192.0)))
                        .unwrap_or_else(|payload| Err(crate::bug("the capture", payload.as_ref())))?;
                let pm = rustgis_engine::render::decode_png(&png).ok_or("could not draw the map")?;
                let size = [pm.width() as usize, pm.height() as usize];
                self.ui.copy_image = Some(egui::ColorImage::from_rgba_premultiplied(size, pm.data()));
                self.session.notify(tl!("Copied the map to the clipboard"), false);
            }
            // Copies the open layout's page as an image: at 192 dpi, lower for a page that would
            // pass the app's own pixel budget or the renderer's largest side (and says so). A page
            // that would be copied below 36 dpi is an error.
            "ui.captureLayout" => {
                let li = self.session.active_layout.ok_or_else(|| tl!("open a layout first").to_string())?;
                // Text still being typed into the Format pane is part of the page.
                layoutview::commit_drafts(self);
                let (w_mm, h_mm) = self
                    .session
                    .project
                    .layouts
                    .get(li)
                    .map(|l| (l.width, l.height))
                    .ok_or_else(|| tl!("open a layout first").to_string())?;
                let area = (w_mm / 25.4) * (h_mm / 25.4);
                let side = rustgis_engine::render::layout::MAX_SIDE * 25.4 / w_mm.max(h_mm);
                let dpi = CAPTURE_DPI.min((CAPTURE_PIXELS / area).sqrt()).min(side);
                if dpi < CAPTURE_MIN_DPI {
                    return Err(tl!("the page is too large to copy to the clipboard: export it instead").into());
                }
                let session = &mut self.session;
                let png = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    rustgis_engine::cmd::layout::layout_bytes(session, li, false, dpi, false)
                }))
                .unwrap_or_else(|payload| Err(crate::bug(tl!("the capture"), payload.as_ref())))?;
                let pm = rustgis_engine::render::decode_png(&png).ok_or_else(|| tl!("could not draw the layout").to_string())?;
                let size = [pm.width() as usize, pm.height() as usize];
                self.ui.copy_image = Some(egui::ColorImage::from_rgba_premultiplied(size, pm.data()));
                // The dpi reported is the one the image has, on its smaller scale (a whole pixel
                // short is only rounding).
                let (px_w, px_h) = (f64::from(pm.width()), f64::from(pm.height()));
                let short = (w_mm / 25.4 * dpi).floor() - px_w > 1.0 || (h_mm / 25.4 * dpi).floor() - px_h > 1.0;
                if dpi < CAPTURE_DPI || short {
                    let got = (px_w * 25.4 / w_mm).min(px_h * 25.4 / h_mm).floor();
                    self.session.notify(
                        i18n::fmt(
                            "Copied the layout to the clipboard at {dpi} dpi, not {wanted}: the page is too large for a larger image",
                            &[("dpi", &format!("{got:.0}")), ("wanted", &format!("{CAPTURE_DPI:.0}"))],
                        ),
                        false,
                    );
                } else {
                    self.session.notify(tl!("Copied the layout to the clipboard"), false);
                }
            }
            // Drawn on the window's thread, as no export writes this PDF: `share.exportMap` gives an
            // image, and this one keeps the map as vectors.
            "ui.printMap" => {
                // Before an earlier print's folder, which may still be written, is removed.
                #[cfg(not(target_arch = "wasm32"))]
                if self.services.download.is_none()
                    && let Err(e) = exportjob::idle(self)
                {
                    self.session.notify(e.clone(), true);
                    return Err(e);
                }
                let session = &mut self.session;
                let pdf = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rustgis_engine::cmd::share::map_pdf(session, 300.0)))
                    .unwrap_or_else(|payload| Err(crate::bug("printing", payload.as_ref())))
                    .inspect_err(|e| self.session.notify(e.clone(), true))?;
                let name = format!("{}.pdf", self.session.map().name);
                if self.services.download.is_some() {
                    self.download(&name, pdf);
                } else {
                    let safe: String = self
                        .session
                        .map()
                        .name
                        .chars()
                        .map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { '_' })
                        .collect();
                    let path = print_dir()?.join(format!("{safe}.pdf"));
                    rustgis_engine::data::io::write_atomic(&path, &pdf).map_err(|e| e.to_string())?;
                    open_with_system(&path)?;
                    self.session.notify(i18n::fmt("Opened {name} for printing", &[("name", &path.display().to_string())]), false);
                }
            }
            "ui.pane.tasks" => toggle_right(&mut self.ui, RightPane::Tasks),
            // Show Me for a task step (`{"command", "params"?}`): where its command is.
            "ui.taskShowMe" => {
                let st: rustgis_engine::project::TaskStep = serde_json::from_value(json!({
                    "title": p.get("title").cloned().unwrap_or(json!("")),
                    "command": p.get("command").cloned().unwrap_or(Value::Null),
                    "params": p.get("params").cloned().unwrap_or(Value::Null),
                }))
                .map_err(|e| format!("a step needs a command: {e}"))?;
                return Ok(json!({"said": showme::start(self, &st)}));
            }
            // Record Task: starts recording, or stops and makes the task (named `name`, else
            // "Recorded Task"). Says whether it is recording and how many steps it has.
            "ui.taskRecord" => {
                #[cfg(not(target_arch = "wasm32"))]
                if self.ws.recording.is_none() && crate::readjob::earth_engine_pending(self) {
                    return Err(tl!("Wait for the Earth Engine request to finish before starting a recording.").into());
                }
                if self.ws.recording.is_some() {
                    #[cfg(not(target_arch = "wasm32"))]
                    let running = crate::exportjob::recorded_running_name(self)
                        .or_else(|| crate::readjob::recorded_running_name(self))
                        .or_else(|| self.recorded_window_read_name())
                        .or_else(|| self.recorded_tool_run_name());
                    #[cfg(target_arch = "wasm32")]
                    let running = self
                        .recorded_window_read_name()
                        .or_else(|| surfaceui::recorded_running_name(self))
                        .or_else(|| self.recorded_tool_run_name());
                    if let Some(tool) = running {
                        return Err(crate::i18n::fmt(
                            "{tool} is still running: wait for it, or cancel it, before stopping recording.",
                            &[("tool", tl_raw!(tool))],
                        ));
                    }
                }
                // Said once the recording has stopped: a task that can't be made keeps it going.
                let left_out = self.recorded_web_run_name().map(|tool| {
                    let text =
                        crate::i18n::fmt("{tool} is still running, so the recording stopped without its step.", &[("tool", tl_raw!(tool))]);
                    rustgis_engine::data::loss::Note::loss(rustgis_engine::data::loss::LossCode::DroppedRecordedStep, text)
                });
                match self.ws.recording.take() {
                    None => {
                        self.ws.recording = Some(Vec::new());
                        self.ws.recording_gen = self.ws.recording_gen.wrapping_add(1);
                        self.ws.recording_full = false;
                        self.ws.recording_undo_said = false;
                        self.ws.recording_shared_said.clear();
                        self.ws.recording_skipped_renewals = 0;
                        self.ws.recording_key_said = false;
                        self.ws.recording_paste_said = false;
                        self.ws.recording_feature_paste_said = false;
                        self.ws.record_name.clear();
                        return Ok(json!({"recording": true, "steps": 0}));
                    }
                    Some(steps) if steps.is_empty() => {
                        self.report_skipped_renewals();
                        if let Some(left_out) = left_out {
                            self.session.say(left_out);
                        }
                        self.session.notify(tl!("Nothing was recorded, so no task was made."), false);
                        return Ok(json!({"recording": false, "steps": 0}));
                    }
                    Some(steps) => {
                        let name =
                            p.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Recorded Task");
                        let n = steps.len();
                        let r = match self.session.run("task.new", &json!({"name": name, "steps": &steps})) {
                            Ok(r) => r,
                            Err(e) => {
                                // The exercise stays recorded: stopping again tries again.
                                self.ws.recording = Some(steps);
                                return Err(e);
                            }
                        };
                        self.report_skipped_renewals();
                        if let Some(left_out) = left_out {
                            self.session.say(left_out);
                        }
                        if let Some(task) = r.get("task").and_then(Value::as_str) {
                            self.ws.task = task.to_string();
                            self.ws.task_step = 0;
                            self.ws.task_edit = None;
                            self.ws.task_editing = true;
                        }
                        self.ui.open_right(RightPane::Tasks);
                        return Ok(json!({"recording": false, "steps": n, "task": r.get("task")}));
                    }
                }
            }
            "ui.pane.jobs" => toggle_right(&mut self.ui, RightPane::Jobs),
            "ui.pane.profile" => toggle_right(&mut self.ui, RightPane::Profile),
            "ui.pane.timeSeries" => toggle_right(&mut self.ui, RightPane::TimeSeries),
            "ui.pane.diagnostics" => toggle_right(&mut self.ui, RightPane::Diagnostics),
            "ui.pane.diagnosticLog" => toggle_right(&mut self.ui, RightPane::DiagnosticLog),
            "ui.pane.infographics" => toggle_right(&mut self.ui, RightPane::Infographics),
            "ui.pane.report" => toggle_right(&mut self.ui, RightPane::Report),
            "ui.pane.presentation" => toggle_right(&mut self.ui, RightPane::Presentation),
            "ui.pane.notebook" => toggle_right(&mut self.ui, RightPane::Notebook),
            // `{"ask": text}` opens the pane and sends the text.
            "ui.pane.assistant" => {
                let ask = p.get("ask").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
                let connect = match p.get("connect") {
                    None | Some(Value::Bool(false)) => false,
                    Some(Value::Bool(true)) => true,
                    Some(_) => return Err(tl!("ui.pane.assistant's connect is true or false").to_string()),
                };
                match ask {
                    Some(_) if connect => return Err(tl!("ui.pane.assistant takes ask or connect, not both").to_string()),
                    Some(text) => {
                        // Sent on the next frame, as a suggestion is, where the conversation shows.
                        self.assistant.ask(text)?;
                        #[cfg(not(target_arch = "wasm32"))]
                        {
                            agentthreads::use_builtin_from_command(self);
                            self.connect.view = false;
                        }
                        self.ui.open_right(RightPane::Assistant);
                    }
                    // "Connect my agent", the pane's view for an agent the user already has.
                    None if connect => {
                        #[cfg(target_arch = "wasm32")]
                        return Err(tl!("Connecting your own agent needs the desktop app: a web page can't be reached by it.").to_string());
                        #[cfg(not(target_arch = "wasm32"))]
                        {
                            agentthreads::use_builtin_from_command(self);
                            connectui::open_view(self);
                            self.ui.open_right(RightPane::Assistant);
                        }
                    }
                    None => toggle_right(&mut self.ui, RightPane::Assistant),
                }
            }
            "ui.pane.shares" => toggle_right(&mut self.ui, RightPane::Shares),
            // Share As: to a file (recorded under Status › Jobs), or a download in the browser.
            "ui.share" => {
                let kind = p.get("kind").and_then(Value::as_str).ok_or("kind is required")?;
                let cmd = match kind {
                    "webMap" => "share.webMap",
                    "webLayer" => "share.webLayer",
                    "webStyle" => "share.webStyle",
                    "locator" => "share.locator",
                    "geodataService" => "share.geodataService",
                    "webTool" => "share.webTool",
                    "webScene" => "share.webScene",
                    "linkChart" => "share.linkChart",
                    k => return Err(format!("unknown share '{k}'")),
                };
                if self.services.download.is_some() {
                    return self.run("ui.saveItem", json!({"kind": kind}));
                }
                let (ext, label) = rustgis_engine::cmd::sharing::KINDS.iter().find(|k| k.0 == kind).map_or(("bin", "File"), |k| (k.1, k.2));
                let layer_kind = matches!(kind, "webLayer" | "webStyle" | "locator");
                let layer =
                    self.session.active_layer.and_then(|id| self.session.map().layer(id)).map(|l| (l.id, l.instance_id(), l.name.clone()));
                if layer_kind && layer.is_none() {
                    return Err(tl!("select a layer in the Layers pane first").to_string());
                }
                let name = if layer_kind { layer.as_ref().map(|(_, _, name)| name.clone()) } else { Some(self.session.map().name.clone()) }
                    .unwrap_or_else(|| "shared".into());
                let suggested = format!("{name}.{ext}");
                let owner = dialogs::MapOwner::of(&self.session);
                return self.ask_save(&suggested, &[ext], tl!(label), move |app, picked| {
                    if let Some(path) = picked {
                        if !owner.holds(&app.session) {
                            stale_pick(app, tl!("the project or map"));
                            return Ok(Value::Null);
                        }
                        let mut params = json!({"path": path});
                        // Only a layer's kinds depend on the active layer; a map-level share doesn't.
                        if layer_kind {
                            let alive = layer
                                .as_ref()
                                .filter(|(id, instance, _)| app.session.map().layer(*id).is_some_and(|l| l.instance_id() == *instance));
                            let Some((id, _, _)) = alive else {
                                stale_pick(app, tl!("the layer"));
                                return Ok(Value::Null);
                            };
                            params["layer"] = json!(id);
                        }
                        return app.run(cmd, params);
                    }
                    Ok(Value::Null)
                });
            }
            "ui.newPresentation" | "ui.newNotebook" => {
                let (cmd, pane) = if id == "ui.newPresentation" {
                    ("presentation.new", RightPane::Presentation)
                } else {
                    ("notebook.new", RightPane::Notebook)
                };
                let r = self.run(cmd, Value::Null);
                if r.is_ok() {
                    self.ui.open_right(pane);
                }
                return r;
            }
            "ui.presentationPicture" => {
                if let Some(open) = &self.services.open_async {
                    self.ui.pending_layout_picture = false;
                    self.ui.pending_layout_picture_for = None;
                    self.ui.pending_picture = None;
                    self.ui.pending_open = Some("presentation.imagePage");
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("picture");
                } else if let Some(path) = dialogs::pick_open(&["png", "jpg", "jpeg"], tl!("Pictures")) {
                    return self.run("presentation.imagePage", json!({"path": path}));
                }
            }
            "ui.presentationVideo" => {
                // In the browser a video is a web address, typed in the pane.
                if !self.opens_files() {
                    self.ui.open_right(RightPane::Presentation);
                } else if let Some(open) = &self.services.open_async {
                    self.ui.pending_open = Some("presentation.videoPage");
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("video");
                } else if let Some(path) = dialogs::pick_open(&["mp4", "webm", "ogv", "mov"], tl!("Videos")) {
                    return self.run("presentation.videoPage", json!({"source": path}));
                }
            }
            "ui.exportPresentation" => {
                let i = rustgis_engine::cmd::presentation::index(&self.session, p)?;
                let name = self.session.project.presentations.get(i).map(|r| r.name.clone()).unwrap_or_default();
                let opened = self.session.opened;
                let presentation_instance = self.session.project.presentations.get(i).map(|r| r.instance_id());
                if self.services.download.is_some() {
                    return self.run_offering("presentation.export", &format!("{name}.html"), json!({"presentation": i, "dpi": 110}), None);
                } else {
                    let suggested = format!("{name}.html");
                    return self.ask_save(&suggested, &["html", "pdf", "png"], tl!("Slideshow, PDF or PNG"), move |app, picked| {
                        if let Some(path) = picked {
                            let current = (app.session.opened == opened)
                                .then(|| {
                                    app.session.project.presentations.iter().position(|r| Some(r.instance_id()) == presentation_instance)
                                })
                                .flatten();
                            let Some(current) = current else {
                                stale_pick(app, tl!("the project or presentation"));
                                return Ok(Value::Null);
                            };
                            return app.run("presentation.export", json!({"presentation": current, "path": path}));
                        }
                        Ok(Value::Null)
                    });
                }
            }
            // `ui.modelBuilder` is its old id, which scripts may still call.
            "ui.modelDesigner" | "ui.modelBuilder" => modeldesigner::command(self, p)?,
            "ui.importModel" => modeldesigner::import(self),
            "ui.catalogView" => self.ws.catalog_view = p.get("on").and_then(Value::as_bool).unwrap_or(!self.ws.catalog_view),
            "ui.itemPopups" => self.ws.item_popups = p.get("on").and_then(Value::as_bool).unwrap_or(!self.ws.item_popups),
            "ui.linkCursors" => self.ws.link_cursors = p.get("on").and_then(Value::as_bool).unwrap_or(!self.ws.link_cursors),
            // A second map beside the active one (for linked views and cursors).
            "ui.splitView" => {
                // With "window", the second map is shown, beside the active one or in its window.
                let window = splitwindow::asked(self, p)?;
                // On while its map is there: a name left by a deleted or renamed map counts as off.
                let on = mapview::split_map(self).is_some();
                let (maps, active) = (&self.session.project.maps, self.session.project.active_map);
                let split = match (on, p.get("map").and_then(Value::as_str)) {
                    (_, Some(n)) => {
                        Some(maps.iter().find(|m| m.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no map '{n}'"))?.name.clone())
                    }
                    (true, None) if window.is_some() => self.ws.split.clone(),
                    (true, None) => None,
                    (false, None) => Some(
                        maps.iter()
                            .enumerate()
                            .find(|(i, _)| *i != active)
                            .map(|(_, m)| m.name.clone())
                            .ok_or("add a second map first (Home › New Map)")?,
                    ),
                };
                // Asked for where it goes, the second map is to be shown: the active one isn't.
                if window.is_some() && split.as_deref().is_some_and(|n| maps.get(active).is_some_and(|m| m.name.eq_ignore_ascii_case(n))) {
                    return Err(tl!("The second map is the active map: name another one with \"map\".").to_string());
                }
                self.ws.split = split;
                if let Some(window) = window {
                    splitwindow::go(self, window)?;
                }
                // Shown again, or another map, while it is in its window: the window comes forward,
                // unless it is going back beside the active one.
                self.ws.split_window.forward |= window != Some(false) && self.ws.split_window.out && splitwindow::other(self).is_some();
            }
            "ui.paneSet" => {
                if let Some(n) = p.get("save").and_then(Value::as_str) {
                    self.ui.pane_sets.retain(|x| x.0 != n);
                    let open = self.ui.right_open.clone();
                    self.ui.pane_sets.push((n.to_string(), self.ui.left, self.ui.right, self.ui.tab.clone(), open));
                } else if let Some(n) = p.get("load").and_then(Value::as_str) {
                    let set = self.ui.pane_sets.iter().find(|x| x.0 == n).cloned().ok_or_else(|| format!("no pane set '{n}'"))?;
                    (self.ui.left, self.ui.right, self.ui.tab) = (set.1, set.2, ribbon::current_tab(&set.3).to_string());
                    // A pane in its window keeps it: no tab for it too.
                    self.ui.right_open = set.4.into_iter().filter(|p| !self.ui.pane_out(*p)).collect();
                    // The pane in view is one of the tabs.
                    if let Some(pane) = set.2 {
                        self.ui.open_right(pane);
                    }
                } else {
                    return Err("save or load a pane set by name".into());
                }
            }
            "ui.learn" => {
                // Only web pages: the URL can come from a script or command search.
                let url = p.get("url").and_then(Value::as_str).unwrap_or("https://rustgis.app/user-guide/").to_string();
                if !(url.starts_with("https://") || url.starts_with("http://")) {
                    return Err("ui.learn opens web pages (http or https) only".into());
                }
                self.ui.open_url = Some(url);
            }
            "ui.customizeRibbon" => {
                let tab = p.get("tab").and_then(Value::as_str).ok_or("tab is required")?.to_string();
                if ribbon::FIXED_TABS.contains(&tab.as_str()) {
                    return Err(format!("the {tab} tab always shows"));
                }
                if self.ui.hidden_tabs.contains(&tab) {
                    self.ui.hidden_tabs.retain(|t| *t != tab);
                } else {
                    self.ui.hidden_tabs.push(tab);
                }
                if let Some(save) = &self.services.save_pref {
                    save("hidden_tabs", &self.ui.hidden_tabs.join(","));
                }
            }
            "ui.quickAccess" => {
                let id = p.get("command").and_then(Value::as_str).ok_or("command is required")?;
                let id = keymap::current_id(id).to_string();
                if self.ui.quick_access.contains(&id) {
                    self.ui.quick_access.retain(|c| *c != id);
                } else if self.session.registry.get(&id).is_some() || id.starts_with("ui.") {
                    self.ui.quick_access.push(id);
                } else {
                    return Err(rustgis_engine::data::error::ErrorCode::UnknownCommand.message(format!("unknown command '{id}'")));
                }
                if let Some(save) = &self.services.save_pref {
                    save("quick_access", &self.ui.quick_access.join(","));
                }
            }
            "ui.importThumbnail" => {
                let cmd = if p.get("map").and_then(Value::as_bool) == Some(true) { "map.thumbnail" } else { "project.thumbnail" };
                if let Some(open) = &self.services.open_async {
                    self.ui.pending_layout_picture = false;
                    self.ui.pending_layout_picture_for = None;
                    self.ui.pending_picture = None;
                    self.ui.pending_open = Some(cmd);
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("picture");
                } else if let Some(path) = dialogs::pick_open(&["png", "jpg", "jpeg"], tl!("Pictures")) {
                    return self.run(cmd, json!({"path": path}));
                }
            }
            "ui.timeSlider" => return timebar::toggle(self),
            "ui.timePlay" => return timebar::play(self),
            "ui.timeExport" => return timebar::export(self),
            "ui.animationPlay" => {
                if self.session.map().animation.len() < 2 {
                    return Err("add at least two keyframes".into());
                }
                self.ws.playing = if self.ws.playing.is_some() { None } else { Some((0.0, 0)) };
                self.ws.play_held = mapview::PlayHeld::now(&self.session);
            }
            "ui.exportAnimation" => {
                if self.services.download.is_some() {
                    return Err("exporting animations needs the desktop app".into());
                }
                // Another export still running refuses it before the file is picked. The frames are
                // drawn on a thread of their own, as Export Orbit's are.
                #[cfg(not(target_arch = "wasm32"))]
                exportjob::idle(self)?;
                let name = format!("{} animation.zip", self.session.map().name);
                let owner = dialogs::MapOwner::of(&self.session);
                return self.ask_save(&name, &["zip"], tl!("PNG frames (zip)"), move |app, picked| {
                    if let Some(path) = picked {
                        if !owner.holds(&app.session) {
                            stale_pick(app, tl!("the project or map"));
                            return Ok(Value::Null);
                        }
                        return app.run("animation.export", json!({"path": path}));
                    }
                    Ok(Value::Null)
                });
            }
            // Export Orbit's dialog, its parameters in `p`: the file picked, then the frames drawn
            // on a thread of their own, with progress and Cancel in the status bar.
            // The browser has no file to write to (its stub picker answers none): said, not left
            // as a click that does nothing.
            #[cfg(target_arch = "wasm32")]
            "ui.exportOrbit" => return Err("exporting an orbit needs the desktop app".into()),
            #[cfg(not(target_arch = "wasm32"))]
            "ui.exportOrbit" => {
                // Refused before the file is picked: parameters that aren't an object, a number
                // out of its range, or another export still running.
                let mut args = match p {
                    Value::Null => json!({}),
                    Value::Object(_) => p.clone(),
                    _ => return Err("Export Orbit takes an object of parameters".into()),
                };
                rustgis_engine::cmd::view::check_orbit_params(&args)?;
                exportjob::idle(self)?;
                if self.dialogs.orbit_picking {
                    return Err(tl!("A file picker is already open.").to_string());
                }
                let name = format!("{} orbit.gif", self.session.map().name);
                // No file picked answers null, and the dialog stays open.
                let dialog = self.dialogs.open == Some("exportOrbit");
                let opened = self.dialogs.opened;
                let owner = dialogs::MapOwner::of(&self.session);
                let request = self.orbit_request_next;
                self.orbit_request_next = self.orbit_request_next.wrapping_add(1);
                if dialog {
                    self.dialogs.orbit_picking = true;
                    self.dialogs.orbit_request = Some(request);
                }
                return self.ask_save(&name, &["gif", "zip"], tl!("Animated GIF or PNG frames (zip)"), move |app, picked| {
                    if !dialog {
                        let Some(path) = picked else { return Ok(Value::Null) };
                        if !owner.holds(&app.session) {
                            stale_pick(app, tl!("the project or map"));
                            return Ok(Value::Null);
                        }
                        args["path"] = json!(path);
                        return exportjob::start(app, "map.exportOrbit", args);
                    }
                    if app.dialogs.orbit_request == Some(request) {
                        app.dialogs.orbit_picking = false;
                        app.dialogs.orbit_request = None;
                    }
                    let Some(path) = picked else { return Ok(Value::Null) };
                    if app.dialogs.opened != opened || app.dialogs.open != Some("exportOrbit") || !owner.holds(&app.session) {
                        stale_pick(app, tl!("the project, map or Export Orbit dialog"));
                        return Ok(Value::Null);
                    }
                    args["path"] = json!(path);
                    match exportjob::start(app, "map.exportOrbit", args) {
                        Ok(answer) => {
                            app.dialogs.open = None;
                            Ok(answer)
                        }
                        Err(e) => {
                            app.dialogs.error = Some(e);
                            Ok(Value::Null)
                        }
                    }
                });
            }
            "ui.magnifier" => self.map.magnifier = p.get("on").and_then(Value::as_bool).unwrap_or(!self.map.magnifier),
            "ui.layoutSelect" => {
                // An id, or a name, of an element of the open layout (names resolve as `layout.*` resolves them, #4398); null, or no `element`, selects nothing.
                self.layout.selected = match p.get("element") {
                    None | Some(Value::Null) => None,
                    Some(v) => {
                        let layout = self.session.active_layout.and_then(|i| self.session.project.layouts.get(i));
                        let layout = layout.ok_or_else(|| tl!("Open a layout first.").to_string())?;
                        match v {
                            Value::String(name) => Some(rustgis_engine::cmd::layout::element_named(layout, name)?),
                            _ => {
                                let id = v.as_u64().and_then(|n| u32::try_from(n).ok());
                                let id = id.ok_or_else(|| tl!("element must be an element's id or name").to_string())?;
                                if layout.element(id).is_none() {
                                    return Err(i18n::fmt("no element {id}", &[("id", &id.to_string())]));
                                }
                                Some(id)
                            }
                        }
                    }
                }
            }
            "ui.layoutTool" => {
                self.layout.tool = match p.get("shape").and_then(Value::as_str) {
                    Some("polygon") => Some("polygon"),
                    Some("lasso") => Some("lasso"),
                    _ => None,
                };
            }
            "ui.exportMap" if self.services.download.is_some() => {
                let name = format!("{}.png", self.session.map().name);
                return self.run_offering("share.exportMap", &name, json!({"dpi": 192, "fit": true}), None);
            }
            // Without a format, the Export Features dialog asks for one.
            "ui.exportLayer" if p.get("format").and_then(Value::as_str).is_none() => {
                self.dialogs.open("exportLayer", &self.session)?;
            }
            // Without a format, the Export Table dialog asks for one, opened on the table named,
            // else the one in the attribute table, else the last added.
            "ui.exportTable" if p.get("format").and_then(Value::as_str).is_none() => {
                let tables = &self.session.project.tables;
                let id = match self.export_table_target(p) {
                    Err(_) if p.get("table").is_none_or(Value::is_null) => {
                        tables.last().map(|t| t.id).ok_or_else(|| tl!("the project has no standalone tables").to_string())?
                    }
                    target => target?,
                };
                self.dialogs.open_on_table("exportTable", &self.session, id)?;
            }
            "ui.exportLayer" | "ui.annotationExport" | "ui.exportTable" if self.services.download.is_some() => {
                let annotation_export = id == "ui.annotationExport";
                let table = id == "ui.exportTable";
                let id = if table { self.export_table_target(p)? } else { self.export_target(p)? };
                // A Shapefile is downloaded as a zip containing all its component files.
                let ext = p.get("format").and_then(Value::as_str).unwrap_or("geojson").to_ascii_lowercase();
                rustgis_engine::cmd::share::gpkg_table(p, &ext)?;
                rustgis_engine::cmd::share::parquet_layout(p, &ext)?;
                if table {
                    rustgis_engine::cmd::share::refuse_parquet_keys_for_table(p)?;
                }
                let name = self.export_file_name(id, if ext == "shp" { "zip" } else { &ext }, table, annotation_export)?;
                let (command, target) = if table { ("share.exportTable", "table") } else { ("share.exportLayer", "layer") };
                let mut args = json!({target: id});
                for key in PARQUET_KEYS {
                    if let Some(v) = p.get(key).filter(|v| !v.is_null()) {
                        args[key] = v.clone();
                    }
                }
                return self.run_offering(command, &name, args, None);
            }
            "ui.exportRaster" if self.services.download.is_some() => {
                // The web app: encode once and download. A tile layer is fetched on a thread of
                // its own, which the browser hasn't: the export says so.
                if p.get("tiles").is_some_and(|t| !t.is_null()) || self.session.selected_tile().is_some() {
                    let tiles = p.get("tiles").cloned().unwrap_or(Value::Null);
                    return self.run("share.exportRaster", json!({"path": "tiles.tif", "tiles": tiles}));
                }
                let layer = self.session.active_layer.and_then(|id| self.session.map().layer(id));
                let name = layer.map(|l| format!("{}.tif", l.name)).unwrap_or_else(|| ".tif".into());
                return self.run_offering("share.exportRaster", &name, json!({}), None);
            }
            "ui.exportRaster" => {
                // A tile layer (the one its menu names, else the one picked) is written over the
                // view at the zoom it shows.
                // A tile layer asked for by name or index is that one or none, never another.
                let tile = match p.get("tiles").filter(|t| !t.is_null()) {
                    Some(v) => {
                        let all = &self.session.map().tiles;
                        let named = v.as_str().and_then(|n| all.iter().position(|t| t.name.eq_ignore_ascii_case(n.trim())));
                        match v.as_u64().and_then(|i| usize::try_from(i).ok()).or(named).filter(|i| *i < all.len()) {
                            Some(i) => Some(i),
                            None => {
                                let why = tl!("No such tile layer").to_string();
                                self.session.notify(why.clone(), true);
                                return Err(why);
                            }
                        }
                    }
                    None => self.session.selected_tile(),
                };
                let tiles = self.session.map().tiles.get(tile.unwrap_or(usize::MAX)).map(|t| t.name.clone());
                let name = match &tiles {
                    Some(t) => format!("{t}.tif"),
                    None => self
                        .session
                        .active_layer
                        .and_then(|id| self.session.map().layer(id))
                        .map(|l| format!("{}.tif", l.name))
                        .unwrap_or_default(),
                };
                // Neither a tile layer nor a raster: said before the save dialog, not after it.
                let raster = self.session.active_layer.and_then(|id| self.session.map().layer(id)).is_some_and(|l| l.is_raster());
                if tiles.is_none() && !raster {
                    let why = tl!("Select a raster or tile layer in the Layers pane first").to_string();
                    self.session.notify(why.clone(), true);
                    return Err(why);
                }
                let tile = tile.filter(|_| tiles.is_some());
                let owner = dialogs::MapOwner::of(&self.session);
                let tile_target = tile.and_then(|i| self.session.map().tiles.get(i).map(|t| (i, t.id.clone(), t.kind)));
                let layer_target = if tile_target.is_none() {
                    self.session.active_layer.and_then(|id| self.session.map().layer(id)).map(|l| (l.id, l.instance_id()))
                } else {
                    None
                };
                return self.ask_save(&name, &["tif", "tiff"], tl!("GeoTIFF"), move |app, picked| {
                    if let Some(path) = picked {
                        if !owner.holds(&app.session) {
                            stale_pick(app, tl!("the project or map"));
                            return Ok(Value::Null);
                        }
                        let alive = if let Some((i, id, kind)) = &tile_target {
                            app.session.map().tiles.get(*i).is_some_and(|t| t.id == *id && t.kind == *kind)
                        } else if let Some((id, instance)) = layer_target {
                            app.session.map().layer(id).is_some_and(|l| l.instance_id() == instance)
                        } else {
                            false
                        };
                        if !alive {
                            stale_pick(app, tl!("the layer or tile layer"));
                            return Ok(Value::Null);
                        }
                        let params = match tile {
                            Some(i) => json!({"path": path, "tiles": i}),
                            None => match layer_target {
                                Some((id, _)) => json!({"path": path, "layer": id}),
                                None => json!({"path": path}),
                            },
                        };
                        // Written on a thread of its own, with progress and Cancel in the status bar.
                        #[cfg(not(target_arch = "wasm32"))]
                        return exportjob::start(app, "share.exportRaster", params);
                        #[cfg(target_arch = "wasm32")]
                        return app.run("share.exportRaster", params);
                    }
                    Ok(Value::Null)
                });
            }
            "ui.exportMap" => {
                let name = format!("{}.png", self.session.map().name);
                let owner = dialogs::MapOwner::of(&self.session);
                // A .tif is the view placed on the ground (a GeoTIFF), without the scale bar.
                return self.ask_save(&name, &["png", "tif", "tiff"], tl!("PNG image or GeoTIFF"), move |app, picked| {
                    if let Some(path) = picked {
                        if !owner.holds(&app.session) {
                            stale_pick(app, tl!("the project or map"));
                            return Ok(Value::Null);
                        }
                        // 192 DPI, or the most a view too large for it holds (the export says so).
                        let args = json!({"path": path, "dpi": 192, "fit": true});
                        // Drawn on a thread of its own, with progress and Cancel in the status bar;
                        // here while a style added with its own view loads, as the command waits for
                        // it to move the map there first.
                        #[cfg(not(target_arch = "wasm32"))]
                        if app.session.style_view.is_none() {
                            return exportjob::start(app, "share.exportMap", args);
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        exportjob::idle(app)?;
                        return app.run("share.exportMap", args);
                    }
                    Ok(Value::Null)
                });
            }
            "ui.exportLayer" | "ui.annotationExport" | "ui.exportTable" => {
                let annotation_export = id == "ui.annotationExport";
                let table = id == "ui.exportTable";
                let (command, target_key) = if table { ("share.exportTable", "table") } else { ("share.exportLayer", "layer") };
                let ext = p.get("format").and_then(Value::as_str).unwrap_or("geojson").to_ascii_lowercase();
                let label = dialogs::export_formats(false)
                    .find(|(_, e)| *e == ext)
                    .map(|(l, _)| l)
                    .ok_or_else(|| format!("unknown format '{ext}'"))?;
                // Into a GeoPackage that exists: picked to open, as it is kept, not replaced.
                // Checked as the command checks them, before a file is asked for; then passed on.
                let gpkg = rustgis_engine::cmd::share::gpkg_table(p, &ext)?;
                rustgis_engine::cmd::share::parquet_layout(p, &ext)?;
                if table {
                    rustgis_engine::cmd::share::refuse_parquet_keys_for_table(p)?;
                }
                let id = if table { self.export_table_target(p)? } else { self.export_target(p)? };
                let name = self.export_file_name(id, &ext, table, annotation_export)?;
                let opened = self.session.opened;
                let owner = dialogs::MapOwner::of(&self.session);
                let target_instance = if table {
                    self.session.project.table(id).map(|t| t.instance_id())
                } else {
                    self.session.map().layer(id).map(|l| l.instance_id())
                };
                let dialog_name = if table && self.dialogs.open == Some("exportTable") {
                    Some("exportTable")
                } else if !table && !annotation_export && self.dialogs.open == Some("exportLayer") {
                    Some("exportLayer")
                } else {
                    None
                };
                if dialog_name.is_some() && self.dialogs.export_picking {
                    return Err(tl!("A file picker is already open.").to_string());
                }
                let dialog = dialog_name.map(|name| {
                    let request = self.export_request_next;
                    self.export_request_next = self.export_request_next.wrapping_add(1);
                    self.dialogs.export_picking = true;
                    self.dialogs.export_request = Some(request);
                    (self.dialogs.opened, name, request)
                });
                let base = json!({
                    "mode": p.get("mode").cloned(),
                    "tableName": p.get("tableName").cloned(),
                    "geoparquet": p.get("geoparquet").cloned(),
                    "covering": p.get("covering").cloned(),
                    "spatialOrder": p.get("spatialOrder").cloned(),
                });
                if gpkg.mode != rustgis_engine::data::io::GpkgMode::NewFile {
                    let base = base.clone();
                    let owner = owner.clone();
                    return self.ask_open_file(None, &["gpkg"], Some(label), move |app, picked| {
                        let dialog_ok = export_dialog_answered(app, dialog);
                        let Some(path) = picked else { return Ok(Value::Null) };
                        if !dialog_ok {
                            stale_pick(app, tl!("the export dialog"));
                            return Ok(Value::Null);
                        }
                        if !export_target_alive(app, table, id, target_instance, opened, &owner) {
                            stale_pick(app, if table { tl!("the project or table") } else { tl!("the project, map or layer") });
                            return Ok(Value::Null);
                        }
                        let mut args = json!({"path": path});
                        args[target_key] = json!(id);
                        for key in ["mode", "tableName"].into_iter().chain(PARQUET_KEYS) {
                            if let Some(v) = base.get(key).filter(|v| !v.is_null()) {
                                args[key] = v.clone();
                            }
                        }
                        export_pick_started(app, command, args, dialog.is_some())
                    });
                }
                let ext_for_path = ext.clone();
                return self.ask_save(&name, &[ext.as_str()], label, move |app, picked| {
                    let dialog_ok = export_dialog_answered(app, dialog);
                    let Some(path) = picked else { return Ok(Value::Null) };
                    if !dialog_ok {
                        stale_pick(app, tl!("the export dialog"));
                        return Ok(Value::Null);
                    }
                    if !export_target_alive(app, table, id, target_instance, opened, &owner) {
                        stale_pick(app, if table { tl!("the project or table") } else { tl!("the project, map or layer") });
                        return Ok(Value::Null);
                    }
                    // The format chosen decides: its extension is added unless it was typed (a dot
                    // in the name, as in "U.S. Cities", isn't taken for one).
                    let typed = std::path::Path::new(&path).extension().is_some_and(|e| e.eq_ignore_ascii_case(&ext_for_path));
                    let path = if typed { path } else { format!("{path}.{ext_for_path}") };
                    let mut args = json!({"path": path});
                    args[target_key] = json!(id);
                    for key in ["mode", "tableName"].into_iter().chain(PARQUET_KEYS) {
                        if let Some(v) = base.get(key).filter(|v| !v.is_null()) {
                            args[key] = v.clone();
                        }
                    }
                    // Written on a thread of its own, with progress and Cancel in the status bar.
                    export_pick_started(app, command, args, dialog.is_some())
                });
            }
            // Add Zarr Variable, connected to a store (a link, a script).
            "ui.addZarr" => {
                self.dialogs.open("zarr", &self.session)?;
                if let Some(a) = p.get("address").and_then(Value::as_str) {
                    // The dialog opened above says why too.
                    zarrui::connect(self, a.to_string()).inspect_err(|e| self.ui.zarr.error = Some(e.clone()))?;
                }
            }
            // Edit › Dynamic Text: the text tool, the text it places starting with one of the map's
            // values.
            "ui.dynamicText" => {
                let text = p.get("text").and_then(Value::as_str).unwrap_or("");
                let token = rustgis_engine::map::graphics::TOKENS
                    .iter()
                    .map(|(t, _)| *t)
                    .find(|t| *t == text)
                    .ok_or_else(|| format!("no dynamic text '{text}' (one of {{map}}, {{scale}}, {{date}}, …)"))?;
                self.run("tool.set", json!({"tool": "graphicText"}))?;
                self.ui.dynamic_text = Some(token);
            }
            // A text graphic has no dialog any more (#516): by its layer and row it opens in the
            // Format pane; at `lon`/`lat` it is placed there (with `text`, else "Text") and opens.
            "ui.dialog" if p.get("name").and_then(Value::as_str) == Some("graphicText") => {
                let num = |k: &str| p.get(k).and_then(Value::as_f64);
                match (p.get("layer").and_then(Value::as_u64), p.get("row").and_then(Value::as_u64), num("lon"), num("lat")) {
                    (Some(layer), Some(row), ..) => {
                        let (layer, row) = (u32::try_from(layer).unwrap_or(u32::MAX), usize::try_from(row).unwrap_or(usize::MAX));
                        graphicformat::edit(self, layer, row)?;
                    }
                    (.., Some(lon), Some(lat)) => {
                        let text: Option<String> = p.get("text").and_then(Value::as_str).map(|t| t.chars().take(2000).collect());
                        graphicformat::place(self, lon, lat, text.as_deref())?;
                    }
                    _ => return Err("give the text's layer and row, or the lon and lat to place one".into()),
                }
            }
            "ui.dialog" => {
                let which = p.get("name").and_then(Value::as_str).unwrap_or("");
                if which == "calculateGeometry" {
                    let id = self.session.layer_id(p)?;
                    let form = geometrycalc::Form::new(&self.session, id)?;
                    self.dialogs.replace_with(dialogs::Dialogs {
                        open: Some("calculateGeometry"),
                        geometry: Some(form),
                        ..Default::default()
                    });
                    return Ok(Value::Null);
                }
                if which == "publicationWizard" {
                    // Opened again while open, it keeps what was entered.
                    if self.dialogs.open != Some("publicationWizard") || self.dialogs.publication.is_none() {
                        let draft = publicationwizard::Draft::new(&self.session);
                        self.dialogs.replace_with(dialogs::Dialogs {
                            open: Some("publicationWizard"),
                            publication: Some(draft),
                            ..Default::default()
                        });
                    }
                    return Ok(Value::Null);
                }
                if which == "offlineConflicts" {
                    let area = p.get("area").and_then(Value::as_str).ok_or_else(|| tl!("Name the offline area.").to_string())?;
                    let form = conflictsui::Form::new(&self.session, area)?;
                    self.dialogs.replace_with(dialogs::Dialogs {
                        open: Some("offlineConflicts"),
                        conflicts: Some(form),
                        ..Default::default()
                    });
                    return Ok(Value::Null);
                }
                if matches!(which, "repairSource" | "repairTiles") {
                    let form = (|| {
                        let target = if which == "repairSource" {
                            repairsource::Target::Layer(self.session.layer_id(p)?)
                        } else {
                            let tiles = &self.session.map().tiles;
                            let index = if let Some(index) = p.get("index") {
                                index
                                    .as_u64()
                                    .and_then(|i| usize::try_from(i).ok())
                                    .ok_or_else(|| tl!("Give a valid tile archive index.").to_string())?
                            } else {
                                tiles
                                    .iter()
                                    .position(|t| t.archive_file().is_some() && t.error.is_some())
                                    .or_else(|| tiles.iter().position(|t| t.archive_file().is_some()))
                                    .ok_or_else(|| tl!("The map has no tile archive read from a file.").to_string())?
                            };
                            repairsource::Target::Tiles(index)
                        };
                        repairsource::Form::new(&self.session, target)
                    })();
                    let form = match form {
                        Ok(form) => form,
                        Err(e) => {
                            self.session.notify(e.clone(), true);
                            return Err(e);
                        }
                    };
                    self.dialogs.replace_with(dialogs::Dialogs { open: Some("repairSource"), repair: Some(form), ..Default::default() });
                    return Ok(Value::Null);
                }
                // A Web Data service opens in the right pane, beside the map it searches.
                if let Some(name) = panes::web_data_name(which) {
                    // A Web Data panel opened on a search.
                    if let Some(words) = p.get("search").and_then(Value::as_str) {
                        webdataui::set_search(self, which, words);
                    }
                    // Natural Earth is Source Cooperative's browser locked to its product; Source
                    // Cooperative opened after it starts from the products again.
                    // A panel reopened asks again for what failed.
                    webdataui::forget_failed(self);
                    if which == "naturalEarth" {
                        catalogsui::natural_earth(self);
                    } else if which == "sourcecoop" && self.ui.catalogs.locked {
                        catalogsui::unlock(self);
                    }
                    self.ui.web_data = name;
                    self.ui.open_right(RightPane::WebData);
                    // Satellite Embeddings opens on a dataset, when given one.
                    if name == "embeddings"
                        && let Some(d) = p.get("dataset").and_then(Value::as_str)
                    {
                        embeddingsui::pick(self, d)?;
                    }
                    return Ok(Value::Null);
                }
                // Add Field and Calculate Field from a standalone table's view act on that table.
                if p.get("table").is_some_and(|t| !t.is_null()) {
                    let i = self.session.table_index(p)?;
                    let id = self.session.project.tables.get(i).map(|t| t.id).ok_or("no such table")?;
                    if self.dialogs.asked_again(which, &self.session, Some(id), None) {
                        return Ok(Value::Null);
                    }
                    self.dialogs.open_on_table(which, &self.session, id)?;
                    return Ok(Value::Null);
                }
                // Add Field, Calculate Field and Select By Attributes opened from a layer table act on
                // its layer, like Calculate Geometry; the dialog keeps it while it is open. Select By
                // Attributes opened as a failure's fix targets the layer that failed.
                if matches!(which, "addField" | "calculateField" | "selectByAttributes") && p.get("layer").is_some_and(|v| !v.is_null()) {
                    let id = self.session.layer_id(p)?;
                    if self.dialogs.asked_again(which, &self.session, None, Some(id)) {
                        return Ok(Value::Null);
                    }
                    self.dialogs.open_on_layer(which, &self.session, id)?;
                    return Ok(Value::Null);
                }
                self.dialogs.open(which, &self.session)?;
                // Rename Map / Rename Layout remember which one (`target`, by name; default the
                // one in view), so renaming another from the Browser leaves the view alone.
                // Rename finds it again by its live instance: names repeat from project to project.
                if matches!(which, "renameMap" | "renameLayout") {
                    let target = p.get("target").and_then(Value::as_str);
                    let pr = &self.session.project;
                    let found = if which == "renameMap" {
                        match target {
                            Some(n) => pr.maps.iter().find(|m| m.name.eq_ignore_ascii_case(n)),
                            None => pr.maps.get(pr.active_map),
                        }
                        .map(|m| (m.name.clone(), m.instance_id()))
                    } else {
                        match target {
                            Some(n) => pr.layouts.iter().find(|l| l.name.eq_ignore_ascii_case(n)),
                            None => self.session.active_layout.and_then(|i| pr.layouts.get(i)),
                        }
                        .map(|l| (l.name.clone(), l.instance_id()))
                    };
                    let Some((name, instance)) = found else {
                        self.dialogs.open = None;
                        // With no target, only Rename Layout can miss: no layout is open.
                        return Err(match target {
                            Some(n) => i18n::fmt("Nothing named {name} to rename", &[("name", n)]),
                            None => tl!("open a layout first").to_string(),
                        });
                    };
                    self.dialogs.renamed_instance = Some(instance);
                    self.dialogs.a = name.clone();
                    self.dialogs.text = name;
                }
            }
            // Picks the image for a picture graphic whose corners were just dragged.
            "ui.addPicture" => {
                if self.ui.pending_picture.is_none() {
                    return Err("drag the picture's rectangle on the map first".into());
                }
                if let Some(open) = &self.services.open_async {
                    self.ui.pending_layout_picture = false;
                    self.ui.pending_layout_picture_for = None;
                    self.ui.pending_open = None;
                    if let Some(snapshot) = &self.services.open_options {
                        snapshot(&self.ui);
                    }
                    open("picture");
                } else if let Some(path) = dialogs::pick_open(&["png", "jpg", "jpeg"], tl!("Pictures")) {
                    return self.add_picture(json!({"path": path}));
                } else {
                    self.ui.pending_picture = None;
                }
            }
            "ui.quit" => self.quit_requested = true,
            // Buttons that act through their own click handler (menus, layout inserts).
            "ui.menu" => {}
            other => return Err(rustgis_engine::data::error::ErrorCode::UnknownCommand.message(format!("unknown command '{other}'"))),
        }
        Ok(Value::Null)
    }

    /// Adds the data downloads that have landed (Home › Add › Add Data › From URL). The bytes go to the session
    /// as they are; a download of a project that has since been closed is dropped.
    fn poll_downloads(&mut self) {
        let landed = self.ui.project_download.as_ref().and_then(|(id, url, slot)| {
            let r = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            r.map(|r| (*id, url.clone(), r))
        });
        if let Some((id, url, r)) = landed {
            self.ui.project_download = None;
            // Another project opened while this one downloaded: it stays.
            if !self.session.download_done(id) {
                if r.is_ok() {
                    self.session.notify(
                        i18n::fmt(
                            "{url}: downloaded after another project was opened, so it wasn't opened",
                            &[("url", &rustgis_engine::sources::address_in_message(&url))],
                        ),
                        false,
                    );
                }
                return self.poll_data_downloads();
            }
            // Opened as received from where it was read: what it names reaches no wider.
            if let Err(e) = r.and_then(|(bytes, reach)| {
                let was = self.session.receiving(Some(reach));
                let r = self.open_project_bytes(project_file_name(&url), &bytes);
                self.session.receiving(was);
                r
            }) {
                self.session.notify(rustgis_engine::sources::message_with_address(&url, &e), true);
            }
        }
        self.poll_data_downloads();
    }

    /// Opens a downloaded project: a `.rgispkg` package, or project JSON named after its file (or
    /// keeping its own name when the address has none). Unlike [`Self::open_bytes`], it never takes
    /// a picker's pending item: the download isn't the file the user is picking.
    fn open_project_bytes(&mut self, file: Option<&str>, bytes: &[u8]) -> Result<Value, String> {
        if self.embedded {
            if file.is_some_and(rustgis_engine::map::geolibre::is_project_file)
                || file.is_some_and(|f| {
                    let f = f.to_ascii_lowercase();
                    f.ends_with(".rgispkg") || is_qgis_project_file(&f)
                })
            {
                return Err(tl!("Embedded sessions open peer project JSON only").into());
            }
            let text = std::str::from_utf8(bytes).map_err(|_| tl!("Not a RustGIS project").to_string())?;
            self.open_peer_text(text)?;
            self.map.invalidate();
            return Ok(Value::Null);
        }
        if file.is_some_and(rustgis_engine::map::geolibre::is_project_file) {
            let text = std::str::from_utf8(bytes).map_err(|_| tl!("Not a GeoLibre project").to_string())?;
            let result = self.run("project.importGeolibre", json!({"text":text}));
            self.map.invalidate();
            return result;
        }
        if file.is_some_and(|f| f.to_ascii_lowercase().ends_with(".rgisfield")) {
            return Err(tl!("A field package opens on a computer or a phone, which have a folder for its basemaps: open it there. Bring Back (Data › Offline) takes its edits into the project here.").to_string());
        }
        let package = file.is_some_and(|f| f.to_ascii_lowercase().ends_with(".rgispkg"));
        let text = if package {
            rustgis_engine::cmd::items::package_text(bytes)?
        } else {
            std::str::from_utf8(bytes).map_err(|_| tl!("Not a RustGIS project").to_string())?.to_string()
        };
        let mut p = json!({"text": text, "package": package});
        if let Some(f) = file.filter(|_| !package) {
            p["fileName"] = json!(f);
        }
        // While the dialog asks about another replacement, it isn't opened (the caller says so,
        // with its address).
        if saveprompt::waiting(self) && saveprompt::asks(self, "project.openText") {
            return Err(tl!("Not opened: answer about the unsaved changes first, then open it again.").to_string());
        }
        // Unsaved changes are asked about first, as for a file opened; a downloaded project file
        // names the browser file once it has replaced this one (a package doesn't).
        self.ui.opening_file = !package;
        let r = self.run_by_user("project.openText", p);
        self.ui.opening_file = false;
        self.map.invalidate();
        r
    }

    /// Starts one web link's data files. A map position supplied by the link takes precedence.
    pub fn add_link_data(&mut self, urls: Vec<String>, zoom: bool) {
        self.follow_project_reads();
        if zoom && !urls.is_empty() {
            self.ui.starting_link = Some(self.ui.data_links.len());
            self.ui.data_links.push(DataLink::default());
        }
        for url in urls {
            if let Err(e) = self.run("ui.addUrl", json!({"url": url, "zoom": zoom})) {
                self.session.notify(format!("?data={}", rustgis_engine::sources::message_with_address(&url, &e)), true);
            }
        }
        self.ui.starting_link = None;
    }

    fn start_url_download(&mut self) -> u64 {
        let id = self.session.download_started();
        if let Some(link) = self.ui.starting_link.and_then(|i| self.ui.data_links.get_mut(i)) {
            link.downloads.push(id);
        }
        id
    }

    /// A native dialog or an engine-issued deferred request. The claim rides outside JSON.
    fn add_url(&mut self, p: &Value, request: Option<&rustgis_engine::UrlRequest>, existing: Option<u64>) -> Result<Value, String> {
        // A project replaced past the app since the last frame retires its reads first: the lists
        // hold only the open project's reads, so the next frame keeps what this one starts.
        self.follow_project_reads();
        let paged = rustgis_engine::cmd::layer::paged_params(p);
        let p = paged.as_ref();
        let claim = match request {
            Some(request) => Some(self.session.download_started_for(request)?),
            None => existing,
        };
        if let Some(id) = claim {
            self.session.download_continues(id)?;
        }
        let still = claim.and_then(|id| self.session.download_still(id));
        rustgis_engine::render::rustgis_tiles::cache::with_optional_still(still, || {
            if p.get("geolibreZarr").and_then(Value::as_bool) == Some(true) {
                if let Err(e) = geolibreui::start(self, p, claim) {
                    rustgis_engine::cmd::geolibre::discard_pending(&mut self.session, p);
                    if let Some(id) = claim {
                        self.session.download_failed(id);
                    }
                    return Err(e);
                }
                return Ok(Value::Null);
            }
            // The connection a Connections tree add is for (named in Recent once it is added).
            let origin = connectiontree::take_origin(self);
            let Some(raw_url) = p.get("url").and_then(Value::as_str).filter(|u| !u.trim().is_empty()) else {
                return self.run("ui.dialog", json!({"name": "addUrl"}));
            };
            let url = raw_url.trim();
            let (check_origin, public) = rustgis_engine::cmd::layer::request_origin_for(&self.session, p)?;
            if check_origin.is_some() || public {
                rustgis_engine::render::rustgis_tiles::address::check_reach(
                    url,
                    rustgis_engine::cmd::layer::origin_ceiling(check_origin, public),
                )?;
            }
            // Claimed work keeps its exact admitted address and connection. Only direct native
            // UI ingress chooses a login here; a continuation never acquires a new default.
            let bound = if claim.is_some() {
                std::borrow::Cow::Borrowed(p)
            } else {
                let mut normalized = std::borrow::Cow::Borrowed(p);
                if url.len() != raw_url.len() {
                    normalized.to_mut()["url"] = json!(url);
                }
                std::borrow::Cow::Owned(
                    rustgis_engine::cmd::layer::asset_request_params(&mut self.session, normalized.as_ref())
                        .map_err(|e| connectionui::translated(&e))?
                        .into_owned(),
                )
            };
            let p = bound.as_ref();
            let (bound_origin, bound_public) = rustgis_engine::cmd::layer::request_origin_for(&self.session, p)?;
            let check_origin = bound_origin.or(check_origin);
            let public = public || bound_public;
            let bound_url = p.get("url").and_then(Value::as_str).unwrap_or(url);
            if check_origin.is_some() || public {
                rustgis_engine::render::rustgis_tiles::address::check_reach(
                    bound_url,
                    rustgis_engine::cmd::layer::origin_ceiling(check_origin, public),
                )?;
            }
            let url = rustgis_engine::data::login_address::inner(bound_url);
            if public || check_origin.is_some() || claim.is_none() {
                rustgis_engine::cmd::layer::mark_url_reach(bound_url, check_origin, public);
            }
            // A byte range of a GRIB file (`"bytes"`), checked as the command checks it: only that
            // range is downloaded (below), never probed, and read as the file.
            // A GrADS data file with its descriptor given as text (#3888), checked as the command
            // checks it so invalid or conflicting options are refused before anything is probed or
            // fetched, and an extensionless address isn't probed as a COG.
            let given =
                rustgis_engine::cmd::layer::grads_given(p, url).map_err(|e| rustgis_engine::sources::message_with_address(url, &e))?;
            // It has no area (its "bbox" is refused): a "where" given is said ignored when it is read.
            let area = if given.is_some() {
                None
            } else {
                rustgis_engine::cmd::layer::vector_url_extent(p, bound_url).map_err(|e| connectionui::translated(&e))?
            };
            let range = rustgis_engine::cmd::layer::byte_range(p, url)?;
            // "fields" (#3539), checked as the command checks it, so one it would refuse is
            // refused before anything is probed or fetched.
            rustgis_engine::cmd::layer::url_fields_heard(p, url)?;
            // A window of a cloud-optimised GeoTIFF is read off the frame (below), with no
            // probe: it is refused unless it is one. In the browser the command refuses it.
            // With a range, the rows of the box of a GRIB record are read off the frame the same
            // way (#3055), the range marked on the address. A `false` box is no box, as the
            // command reads it.
            let window = p.get("bbox").is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
            if !window && url.to_ascii_lowercase().split(['?', '#']).next().is_some_and(|u| u.ends_with(".pmtiles")) {
                let before = self.session.sources.changes();
                let result = if let Some(id) = claim {
                    self.run_with_prepared("layer.addUrl", p.clone(), AppDispatch::InPlace(id))
                } else {
                    self.run("layer.addUrl", p.clone())
                };
                if result.is_ok() {
                    connectiontree::name_recent(self, before, origin.as_deref());
                } else if let Err(error) = &result {
                    self.session.request_failed(p, error);
                }
                return result;
            }
            let address = p.get("url").and_then(Value::as_str).unwrap_or(url).to_string();
            // A GeoTIFF, FlatGeobuf or GeoParquet: its header (or footer) first, off the
            // frame; one that can be read in place is, another is downloaded (see
            // `poll_downloads`). An address without a file name (an API answering with a
            // file, such as Vantor's `…/geotiff?…`) is probed as a GeoTIFF too, and downloaded
            // as before when it doesn't answer as one.
            let remote = rustgis_engine::data::source::is_remote_name(url);
            let tiff = rustgis_engine::cmd::layer::is_tiff_url(url);
            // A scan (`"as"`, a plugin's or a script's) keeps only the pixels: downloaded
            // whole.
            let scan = p.get("as").and_then(Value::as_str) == Some("scan");
            let unnamed = given.is_none()
                && !remote
                && !tiff
                && rustgis_engine::cmd::layer::is_unnamed_url(url)
                && ["service", "coverage"].iter().all(|k| p.get(*k).and_then(Value::as_bool) != Some(true));
            if range.is_none() && !window && (remote || tiff || unnamed) && !scan && p.get("whole").and_then(Value::as_bool) != Some(true) {
                let slot: Slot<Result<bool, String>> = Slot::default();
                let land = slot.clone();
                if remote {
                    use rustgis_engine::data::source::{
                        parquet,
                        remote::{own_words, reads_whole},
                    };
                    let tell = move |r| *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                    // A Parquet table: read by range once the probe lands, with only the columns
                    // asked for (#3539).
                    let (table, tables) = (std::sync::Arc::downgrade(&slot), self.ui.probed_tables.clone());
                    // A GeoParquet in the system given it, so one it declares that RustGIS refuses
                    // doesn't stop it; a system that can't be read is left to the command to refuse.
                    let crs = rustgis_engine::cmd::layer::given_parquet_crs(p, url).ok().flatten();
                    rustgis_engine::data::source::open_url_in(
                        &address,
                        crs,
                        Box::new(move |r| match r {
                            Ok(_) => tell(Ok(true)),
                            Err(e) if own_words(&e.to_string()).contains(parquet::TABLE_BY_ADDRESS) => {
                                tables.lock().unwrap_or_else(|e| e.into_inner()).push(table);
                                tell(Ok(true));
                            }
                            Err(e) if reads_whole(&e.to_string()) => tell(Ok(false)),
                            Err(e) => tell(Err(e.to_string())),
                        }),
                    );
                } else {
                    rustgis_engine::render::rustgis_tiles::cog::probe(
                        &address,
                        Box::new(move |r| {
                            let r = if unnamed { Ok(r.unwrap_or(false)) } else { r };
                            *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                        }),
                    );
                }
                // An address read through a saved S3 connection is said as the address it wraps.
                let shown = rustgis_engine::sources::address_in_message(url);
                self.session.notify(i18n::fmt("Reading {url}…", &[("url", &shown)]), false);
                let mut probe = p.clone();
                probe["url"] = json!(address);
                if let Some(o) = probe.as_object_mut() {
                    o.remove(connectiontree::ORIGIN);
                    if let Some(origin) = &origin {
                        o.insert(connectiontree::ORIGIN.into(), json!(origin));
                    }
                }
                if let Some(link) = self.ui.starting_link.and_then(|i| self.ui.data_links.get_mut(i)) {
                    link.probes.push(Arc::downgrade(&slot));
                }
                self.ui.cog_probes.push((probe, claim, slot));
                return Ok(Value::Null);
            }
            let url = match range {
                Some(r) => rustgis_engine::cmd::layer::ranged_address(&address, r),
                None => address,
            };
            // The request receipt is correlation only; its admitted claim stays outside JSON.
            let mut q = json!({"url": url});
            for k in ["name", "layer", "connection", "from"] {
                if let Some(v) = p.get(k).filter(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())) {
                    q[k] = v.clone();
                }
            }
            // A PDF's page may be given as a number too (#2336): any other value is passed on as
            // given, for `layer.addDownload` to refuse rather than open the first page.
            if let Some(v) = p.get("layer").filter(|v| !v.is_null() && !v.is_string()) {
                q["layer"] = v.clone();
            }
            // How the bytes are read, as `layer.addData` takes it (a command asking by
            // address, such as a plugin's: the dialog gives none of these).
            // "fields": a Parquet table's columns read (#3539); "columns": a GeoParquet's nested
            // columns (#3889); "scaled": a raster's values as stored; "undef": a GrADS grid's UNDEF
            // cells kept as values, and "ctl": the descriptor a GrADS data file is read with (#3888).
            for k in [
                "x",
                "y",
                "wkt",
                "crs",
                "encoding",
                "delimiter",
                "paperSpace",
                "blocks",
                "stream",
                "as",
                "fields",
                "columns",
                "scaled",
                "undef",
                "ctl",
            ] {
                if let Some(v) = p.get(k).filter(|v| !v.is_null()) {
                    q[k] = v.clone();
                }
            }
            // With "ctl", the read options it doesn't read go on as given, for the command adding
            // the download to say them ignored.
            if given.is_some() {
                for k in rustgis_engine::cmd::raster::GRADS_CTL_IGNORES {
                    if let Some(v) = p.get(*k).filter(|v| !v.is_null()) {
                        q[*k] = v.clone();
                    }
                }
            }
            if claim.is_some() {
                // A claimed request keeps its original JSON value through completion.
                if let Some(zoom) = p.get("zoom") {
                    q["zoom"] = zoom.clone();
                }
            } else if let Some(zoom) = p.get("zoom").filter(|v| !v.is_null()) {
                // Read as the engine reads a true/false parameter; a value it can't read goes on
                // as given, for the command adding the download to read as false and say so (#1600).
                q["zoom"] = rustgis_engine::cmd::bool_value(zoom).map_or_else(|| zoom.clone(), |z| json!(z));
            }
            if let Some(number) = p.get("request").filter(|v| v.is_u64()) {
                q["request"] = number.clone();
            }
            for k in rustgis_engine::cmd::READ_FLAGS {
                if rustgis_engine::cmd::read_flag(p, k) {
                    q[k] = json!(true);
                }
            }
            // A coverage's own system it was asked for in (`service.coverage`'s "crs"), for an
            // answer that doesn't say it.
            if let Some(crs) = p.get("coverageCrs").filter(|v| v.is_string()) {
                q["coverageCrs"] = crs.clone();
            }
            if let Some(from_document) = p.get("fromDocument").and_then(Value::as_bool) {
                q["fromDocument"] = json!(from_document);
            }
            for key in ["geolibreProject", "geolibreLayer"] {
                if let Some(value) = p.get(key) {
                    q[key] = value.clone();
                }
            }
            // A service layer's bounds, which its features' axes are checked against.
            if let Some(b) = p.get("bounds").filter(|b| b.is_array()) {
                q["bounds"] = b.clone();
            }
            if let Some(origin) = &origin {
                q[connectiontree::ORIGIN] = json!(origin);
            }
            if window && area.is_none() {
                return self.start_window_read(p, url, q, claim, request.and_then(rustgis_engine::UrlRequest::view_asked));
            }
            // A Parquet table its probe found (#3539): read by range off the frame instead, a few
            // at a time (each may fetch one read budget).
            if std::mem::take(&mut self.ui.read_table) || area.is_some() {
                // A cancelled or retired read keeps its place until it ends.
                self.ui.table_reads_ending.retain(|read| read.strong_count() > 0);
                if self.ui.table_reads.len() + self.ui.table_reads_ending.len() >= MAX_TABLE_READS {
                    if let Some(id) = claim {
                        self.session.download_failed(id);
                    }
                    return Err(i18n::fmt(
                        if area.is_some() {
                            "{url}: {count} range reads are already under way, counting cancelled ones until their fetches end: ask again once one has ended"
                        } else {
                            "{url}: {count} tables are being read already, counting cancelled ones until their fetches end: ask again once one has ended"
                        },
                        &[("url", &rustgis_engine::sources::address_in_message(&url)), ("count", &MAX_TABLE_READS.to_string())],
                    ));
                }
                let id = claim.unwrap_or_else(|| self.start_url_download());
                if area.is_some() {
                    q["bbox"] = p["bbox"].clone();
                    if let Some(filter) = p.get("where") {
                        q["where"] = filter.clone();
                    }
                    let shown = rustgis_engine::sources::address_in_message(&url);
                    self.session.notify(i18n::fmt("Reading {url}…", &[("url", &shown)]), false);
                }
                return self.start_range_read(id, url, p.clone(), q, area);
            }
            let shown = rustgis_engine::sources::address_in_message(&url);
            self.session.notify(i18n::fmt("Downloading {url}…", &[("url", &shown)]), false);
            let id = claim.unwrap_or_else(|| self.start_url_download());
            // A service's features: read page by page from the start, off the frame (an ArcGIS
            // layer's description first).
            if q.get("service").and_then(Value::as_bool) == Some(true) {
                let origin = connectiontree::take_origin_key(&mut q);
                serviceui::read_pages(self, serviceui::Landed { id, url, params: q, origin });
                return Ok(Value::Null);
            }
            let slot: Slot<Result<Vec<u8>, String>> = Slot::default();
            let land = slot.clone();
            // Wanted while `UiState::downloads` holds its slot: Cancel (or the app gone) stops its
            // transfer at the next bytes that come (natively; the browser's fetch runs on).
            let watch = std::sync::Arc::downgrade(&slot);
            let wanted: rustgis_engine::render::rustgis_tiles::cache::Still = std::sync::Arc::new(move || watch.strong_count() > 1);
            let progress = std::sync::Arc::<rustgis_engine::render::rustgis_tiles::cache::Progress>::default();
            let reach: Slot<Reach> = Slot::default();
            let read_at = reach.clone();
            let project = q.get("geolibreProject").and_then(Value::as_bool) == Some(true);
            // A Shapefile address brings its companion parts under the same download owner.
            rustgis_engine::render::rustgis_tiles::cache::with_still(wanted, || {
                rustgis_engine::render::rustgis_tiles::cache::with_progress(Some(progress.clone()), || {
                    // A GeoLibre project, with where it was read: what it names reaches no wider.
                    if project && !public {
                        return rustgis_engine::render::rustgis_tiles::cache::download_detailed_with_origin(
                            &url,
                            rustgis_engine::map::geolibre::MAX_TEXT,
                            Box::new(move |r| {
                                let r = r
                                    .map(|fetched| {
                                        *read_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(fetched.origin.reach());
                                        fetched.bytes
                                    })
                                    .map_err(|failure| failure.coded_message());
                                *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                            }),
                        );
                    }
                    if project {
                        *read_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Reach::Public);
                    }
                    // Of a zip, only the members "layer" picks, by range where the server answers
                    // ranges (#5084); not for a byte range asked for, nor with "whole": true.
                    let whole = p.get("whole").and_then(rustgis_engine::cmd::bool_value) == Some(true);
                    let layer = p.get("layer").and_then(Value::as_str).filter(|_| range.is_none() && !project && !whole);
                    rustgis_engine::cmd::layer::download_data_picking(
                        &url,
                        public,
                        layer,
                        if q.get("geolibreProject").and_then(Value::as_bool) == Some(true) {
                            rustgis_engine::map::geolibre::MAX_TEXT
                        } else if let Some((first, last)) = range {
                            // A range's answer may be no longer than the range.
                            usize::try_from(last - first + 1).unwrap_or(usize::MAX)
                        } else {
                            rustgis_engine::render::rustgis_tiles::cache::MAX_DOWNLOAD
                        },
                        Box::new(move |r| *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r)),
                    )
                })
            });
            self.ui.downloads.push(Download { id, url, params: q, slot, progress, reach });

            Ok(Value::Null)
        })
    }

    /// Consumes completed probes and downloads on the app frame, finalizing imports in their
    /// reserved map or discarding failed reservations even when another map is active.
    fn poll_data_downloads(&mut self) {
        // GeoTIFFs, FlatGeobufs and GeoParquets whose headers are in: read in place, or
        // downloaded whole.
        let mut probed = Vec::new();
        self.ui.cog_probes.retain(|(p, claim, slot)| match slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(r) => {
                // The slot itself, held until its probe is looked at: its address is then no other's.
                probed.push((p.clone(), *claim, r, slot.clone()));
                false
            }
            None => true,
        });
        for (mut p, claim, r, probe) in probed {
            if let Some(id) = claim
                && let Err(e) = self.session.download_continues(id)
            {
                self.session.request_failed(&p, &e);
                self.landed_in_dialog(&p, Err(&e));
                self.session.notify(e, true);
                continue;
            }
            let origin = connectiontree::take_origin_key(&mut p);
            let url = p.get("url").and_then(Value::as_str).unwrap_or("").to_string();
            // A Parquet table, this probe found: read by range instead of downloaded (`add_url`).
            let table = {
                let mut tables = self.ui.probed_tables.lock().unwrap_or_else(|e| e.into_inner());
                tables.iter().position(|at| at.as_ptr() == std::sync::Arc::as_ptr(&probe)).map(|i| tables.remove(i)).is_some()
            };
            match r {
                Ok(true) if !table => {
                    // A GeoTIFF by its first bytes, whatever its address is named.
                    if !rustgis_engine::data::source::is_remote_name(&url) {
                        p["cog"] = json!(true);
                    }
                    let before = self.session.sources.changes();
                    let pending = p.clone();
                    let added = if let Some(id) = claim {
                        self.run_with_prepared("layer.addUrl", p, AppDispatch::InPlace(id))
                    } else {
                        self.run("layer.addUrl", p)
                    };
                    match added {
                        Ok(_) => {
                            connectiontree::name_recent(self, before, origin.as_deref());
                            self.map.invalidate();
                            self.landed_in_dialog(&pending, Ok(()));
                        }
                        Err(e) => {
                            self.session.request_failed(&pending, &e);
                            self.landed_in_dialog(&pending, Err(&e));
                        }
                    }
                }
                // Downloaded whole, or (`table`) read by range.
                Ok(false) | Ok(true) => {
                    p["whole"] = json!(true);
                    let pending = p.clone();
                    // Downloaded whole: the line waits for the download (`add_download`).
                    let notice_mark = self.session.notice_mark();
                    self.ui.starting_link =
                        self.ui.data_links.iter().position(|link| link.probes.iter().any(|p| p.as_ptr() == Arc::as_ptr(&probe)));
                    self.ui.read_table = table;
                    let started = if claim.is_some() {
                        self.add_url(&p, None, claim)
                    } else {
                        connectiontree::run_add_url(self, p, origin.as_deref())
                    };
                    self.ui.read_table = false;
                    self.ui.starting_link = None;
                    if let Err(e) = started {
                        self.session.request_failed(&pending, &e);
                        self.landed_in_dialog(&pending, Err(&e));
                        self.command_failed("layer.addUrl", &e, notice_mark);
                    }
                }
                Err(e) => {
                    // Asked before the claim is given up below; an unclaimed probe is the window's
                    // own Add Data From URL.
                    let asked = match claim {
                        Some(id) => self.session.download_asked(id),
                        None => Some((
                            rustgis_engine::cmd::spec("layer.addUrl").map(|spec| spec.id),
                            self.session.started_on(self.session.opened, self.session.map().instance_id(), None),
                        )),
                    };
                    // A waiting command's error names the address, as the notice does: sanitized
                    // on its own first, so a key in its query doesn't take the reason with it.
                    let e = rustgis_engine::sources::message_with_address(&url, &e);
                    self.session.request_failed(&p, &e);
                    if let Some(id) = claim {
                        self.session.download_failed(id);
                    }
                    self.landed_in_dialog(&p, Err(&e));
                    let mark = self.session.notice_mark();
                    self.session.notify(e.clone(), true);
                    self.keep_download_failure(mark, asked, &url, &e);
                }
            }
        }
        // A table found by a probe that no longer waits (its project closed) is let go.
        self.ui.probed_tables.lock().unwrap_or_else(|e| e.into_inner()).retain(|at| at.strong_count() > 0);
        self.poll_table_reads();
        let mut landed = Vec::new();
        let mut read_at = Vec::new();
        self.ui.downloads.retain(|d| match d.slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(r) => {
                landed.push((d.id, d.url.clone(), d.params.clone(), r));
                if let Some(reach) = d.reach.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    read_at.push((d.id, reach));
                }
                false
            }
            None => true,
        });
        for (id, reach) in read_at {
            self.session.download_read_at(id, reach);
        }
        for (id, url, mut p, r) in landed {
            let origin = connectiontree::take_origin_key(&mut p);
            // A range's answer shorter than the range is refused, never read as the record.
            let r = r
                .map_err(|e| rustgis_engine::cmd::layer::range_failed(&url, e))
                .and_then(|bytes| rustgis_engine::cmd::layer::check_range_answer(&url, &bytes).map(|()| bytes));
            match r {
                Ok(bytes) => {
                    let landed = serviceui::Landed { id, url, params: p, origin };
                    // Draw pages and read supported file formats off the window thread.
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(page) = rustgis_engine::cmd::raster::download_page(&landed.url, &landed.params, &bytes) {
                        self.draw_page(landed, bytes, page);
                        continue;
                    }
                    self.add_landed(landed, bytes);
                }
                Err(e) => self.landed_failed(id, &url, &p, e),
            }
        }
        // Worker reads, added with their downloads' bytes.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut drawn = Vec::new();
            for (landed, slot, left) in std::mem::take(&mut self.ui.page_reads) {
                let read = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                match read {
                    Some(r) => drawn.push((landed, r)),
                    None => {
                        left.store(!self.session.download_under_way(landed.id), std::sync::atomic::Ordering::Relaxed);
                        self.ui.page_reads.push((landed, slot, left));
                    }
                }
            }
            for (landed, r) in drawn {
                match r {
                    Ok((bytes, name, page)) => {
                        let current = self.session.download_landed_page(landed.id, bytes, name, &landed.params, page);
                        self.add_download(landed, current);
                    }
                    Err(e) => self.landed_failed(landed.id, &landed.url, &landed.params, e),
                }
            }
            // One waiting whose project was closed meanwhile is given up, and said, rather than
            // drawn for nothing while it holds the turn.
            let (waiting, gone): (Vec<_>, Vec<_>) =
                std::mem::take(&mut self.ui.page_queue).into_iter().partition(|(l, ..)| self.session.download_under_way(l.id));
            self.ui.page_queue = waiting;
            for (landed, ..) in gone {
                let why = tl!("given up before it was read: its project was closed, or more than 64 downloads started after it");
                self.landed_failed(landed.id, &landed.url, &landed.params, why.to_string());
            }
            // Those waiting take the places freed in their share, oldest first (#4965).
            while !self.ui.page_queue.is_empty() && self.page_place_free() {
                let (landed, bytes, page) = self.ui.page_queue.remove(0);
                // Not started (no thread to be had): it waits at the front for a later frame.
                if !self.draw_page(landed, bytes, page) {
                    break;
                }
            }
        }
        // Windows read off the frame (on threads, or with callbacks in the browser), added as a
        // download is.
        {
            let mut read = Vec::new();
            let session = &self.session;
            self.ui.window_reads.retain(|(id, url, p, slot, left, _)| match slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                Some(r) => {
                    read.push((*id, url.clone(), p.clone(), r));
                    false
                }
                None => {
                    left.store(!session.download_under_way(*id), std::sync::atomic::Ordering::Relaxed);
                    true
                }
            });
            for (id, url, mut p, r) in read {
                let origin = connectiontree::take_origin_key(&mut p);
                let owner = self.ui.recorded_downloads.remove(&id);
                match r {
                    Ok(window) => {
                        let current = self.session.download_landed_window(id, window);
                        let prev = self.ui.landing_download_recording.replace(owner);
                        self.add_download(serviceui::Landed { id, url, params: p, origin }, current);
                        self.ui.landing_download_recording = prev;
                    }
                    Err(e) => self.landed_failed(id, &url, &p, e),
                }
            }
            // The browser's next window starts once the one before has let its turn go, and those
            // cancelled while they waited end.
            #[cfg(target_arch = "wasm32")]
            self.ui.window_turns.pass();
        }
        // Failed, cancelled and completed files no longer need their link. A header probe
        // may still start another download on a later frame.
        self.ui.data_links.retain_mut(|link| {
            link.downloads.retain(|id| self.session.download_under_way(*id));
            link.probes.retain(|probe| probe.strong_count() > 0);
            !link.downloads.is_empty() || !link.probes.is_empty()
        });
    }

    /// The downloads and windows' reads under way off the frame, oldest first.
    pub(crate) fn downloads_under_way(&self) -> Vec<UnderWay> {
        let shown = |id: u64, url: &str, progress: Option<&std::sync::Arc<_>>| UnderWay {
            id,
            shown: rustgis_engine::sources::address_in_message(url),
            progress: progress.cloned(),
            rows: None,
        };
        let downloads = self.ui.downloads.iter().map(|d| shown(d.id, &d.url, Some(&d.progress)));
        let downloads = downloads.chain(
            self.ui
                .table_reads
                .iter()
                .map(|t| UnderWay { rows: t.rows.as_ref().and_then(|rows| rows.progress()), ..shown(t.id, &t.url, None) }),
        );
        let downloads = downloads.chain(self.ui.window_reads.iter().map(|(id, url, _, _, _, progress)| shown(*id, url, progress.as_ref())));
        #[cfg(not(target_arch = "wasm32"))]
        let downloads = downloads
            .chain(self.ui.page_reads.iter().map(|(l, ..)| shown(l.id, &l.url, None)))
            .chain(self.ui.page_queue.iter().map(|(l, ..)| shown(l.id, &l.url, None)));
        let mut under_way: Vec<_> = downloads.collect();
        under_way.sort_by_key(|d| d.id);
        under_way
    }

    /// Cancels a download or a window's read under way (the status bar's Cancel): it is dropped
    /// and said, and the command waiting for it answered, as one that failed is. A window gives up
    /// its turn, or its place in the queue for one, within a moment. A whole file's transfer stops
    /// at the next bytes that come, as its download is no longer wanted (`add_url`); in the
    /// browser it runs to its end, and what it brings is thrown away.
    pub(crate) fn cancel_download(&mut self, id: u64) {
        let cancelled = self.ui.downloads.iter().position(|d| d.id == id).map(|i| {
            let d = self.ui.downloads.remove(i);
            (d.url, d.params)
        });
        // A table read by range: its fetches stop at the next round, as it is no longer wanted.
        let cancelled = cancelled.or_else(|| {
            let i = self.ui.table_reads.iter().position(|t| t.id == id)?;
            let t = self.ui.table_reads.remove(i);
            rustgis_engine::data::source::remote::forget_file(&t.url);
            self.ui.table_reads_ending.push(std::sync::Arc::downgrade(&t.slot));
            Some((t.url, t.params))
        });
        let cancelled = cancelled.or_else(|| {
            let i = self.ui.window_reads.iter().position(|d| d.0 == id)?;
            let (_, url, p, slot, left, _) = self.ui.window_reads.remove(i);
            left.store(true, std::sync::atomic::Ordering::Relaxed);
            self.ui.windows_ending.push(std::sync::Arc::downgrade(&slot) as std::sync::Weak<dyn std::any::Any + Send + Sync>);
            Some((url, p))
        });
        // A PDF page or GRIB file waiting for its turn gives it up; a GRIB file being read stops
        // once the message or band under way is done ([`read_download`]), and a page being drawn
        // is left to finish, its page dropped (drawing a page is one step that can't be stopped).
        #[cfg(not(target_arch = "wasm32"))]
        let cancelled = cancelled.or_else(|| {
            let i = self.ui.page_reads.iter().position(|(l, ..)| l.id == id)?;
            let (landed, slot, left) = self.ui.page_reads.remove(i);
            left.store(true, std::sync::atomic::Ordering::Relaxed);
            self.ui.windows_ending.push(std::sync::Arc::downgrade(&slot) as std::sync::Weak<dyn std::any::Any + Send + Sync>);
            Some((landed.url, landed.params))
        });
        #[cfg(not(target_arch = "wasm32"))]
        let cancelled = cancelled.or_else(|| {
            let i = self.ui.page_queue.iter().position(|(l, ..)| l.id == id)?;
            let (landed, ..) = self.ui.page_queue.remove(i);
            Some((landed.url, landed.params))
        });
        let Some((url, mut p)) = cancelled else { return };
        self.ui.recorded_downloads.remove(&id);
        connectiontree::take_origin_key(&mut p);
        let e = tl!("cancelled");
        self.session.request_failed(&p, e);
        self.session.download_failed(id);
        rustgis_engine::cmd::geolibre::discard_pending(&mut self.session, &p);
        let why = rustgis_engine::sources::message_with_address(&url, e);
        self.landed_in_dialog(&p, Err(&why));
        self.session.notify(why, false);
    }

    /// Reads a table or vector area on a worker (or with browser callbacks), for
    /// `layer.addDownload` with the original download id. Cancel stops its next fetch round
    /// and the vector readers also check while decoding.
    fn start_range_read(
        &mut self,
        id: u64,
        url: String,
        probe: Value,
        params: Value,
        area: Option<rustgis_engine::geom::Extent>,
    ) -> Result<Value, String> {
        use rustgis_engine::data::source::remote;
        let session = &mut self.session;
        let parsed = (|| {
            let fields = rustgis_engine::cmd::layer::chosen_fields(&params)?;
            // A GeoParquet's nested columns, read as fields of the features in a box.
            let columns = rustgis_engine::cmd::layer::chosen_columns(&params)?.unwrap_or_default();
            // A GeoParquet's coordinates read in the system given, whatever the file declares; a
            // Parquet table has none, and ignores it (said when it lands).
            let crs = match area {
                Some(_) => rustgis_engine::cmd::layer::said_parquet_crs(session, &params, &url)?,
                None => None,
            };
            Ok::<_, String>((fields, columns, crs))
        })();
        // Refused before it starts, the download claimed for it is ended, not left pending.
        let (fields, columns, crs) = match parsed {
            Ok(parsed) => parsed,
            Err(e) => {
                self.session.download_failed(id);
                return Err(e);
            }
        };
        // No "Reading" notice here: its probe gave one already.
        let slot: Slot<TableReadResult> = Slot::default();
        let land = slot.clone();
        // Wanted while `table_reads` holds its slot, and while the request it was claimed under
        // stands (a thread of its own doesn't inherit it). The slot's only other holder is the
        // read's own callback (`land`), so more than one strong count means it is still listed.
        let watch = std::sync::Arc::downgrade(&slot);
        let claim = remote::current_still();
        let wanted: remote::Still = std::sync::Arc::new(move || watch.strong_count() > 1 && claim.as_ref().is_none_or(|still| still()));
        let anonymous = rustgis_engine::cmd::asks_anonymous(&params);
        let address = rustgis_engine::service_logins::fetch_url(area.is_some() && anonymous, &url);
        let rows = area.map(|_| rustgis_engine::analysis::control::Control::new());
        let probe_rows = rows.clone();
        let filter = params.get("where").and_then(Value::as_str).map(str::to_string);
        let read = move || {
            remote::with_still(wanted, || {
                let _progress = rustgis_engine::data::progress::install(
                    probe_rows.map(|p| p as std::sync::Arc<dyn rustgis_engine::data::progress::Probe>),
                );
                let done = move |r| {
                    *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                };
                if let Some(extent) = area {
                    let fetched = address.clone();
                    rustgis_engine::cmd::layer::read_vector_url_extent(
                        &address,
                        extent,
                        filter,
                        columns,
                        crs,
                        Box::new(move |r| {
                            if anonymous {
                                remote::forget_file(&fetched);
                            }
                            done(r.map(Some));
                        }),
                    );
                } else {
                    rustgis_engine::data::source::read_table_url(&address, fields, Box::new(move |r| done(r.map_err(|e| e.to_string()))));
                }
            })
        };
        // Parts fetched already are decoded at once: on a thread of its own, not the frame.
        #[cfg(not(target_arch = "wasm32"))]
        if let Err(e) = std::thread::Builder::new().name("table read".into()).spawn(read) {
            self.session.download_failed(id);
            let why = i18n::fmt("couldn't start reading it: {error}", &[("error", &e.to_string())]);
            return Err(rustgis_engine::sources::message_with_address(&url, &why));
        }
        #[cfg(target_arch = "wasm32")]
        read();
        let owner = self.ui.starting_recording_gen.unwrap_or_else(|| self.current_recording_gen());
        if let Some(rec_gen) = owner {
            self.ui.recorded_downloads.insert(id, rec_gen);
        } else {
            self.ui.recorded_downloads.remove(&id);
        }
        self.ui.table_reads.push(TableRead { id, url, probe, params, slot, rows });
        Ok(Value::Null)
    }

    /// Drains queued `UrlRequest`s from the session into `add_url`, transferring each request's
    /// recording ownership (`recorded_url_requests` -> `starting_recording_gen`) and pruning any
    /// revoked keys (#5114).
    fn drain_url_requests(&mut self) {
        for request in self.session.take_url_requests() {
            let notice_mark = self.session.notice_mark();
            let recorded_gen = self.ui.recorded_url_requests.remove(&request.key());
            let prev = self.ui.starting_recording_gen.replace(recorded_gen);
            let r = self.add_url(request.params(), Some(&request), None);
            self.ui.starting_recording_gen = prev;
            if let Err(e) = r {
                self.command_failed("layer.addUrl", &e, notice_mark);
            }
        }
        if !self.ui.recorded_url_requests.is_empty() {
            let live: std::collections::HashSet<u64> = self.session.queued_url_keys().into_iter().collect();
            self.ui.recorded_url_requests.retain(|k, _| live.contains(k));
        }
    }

    /// Adds the tables and vector areas that landed. A Parquet table that cannot be read by range
    /// is handed to the normal download path. The vector reader applies its own bounded fallback.
    fn poll_table_reads(&mut self) {
        use rustgis_engine::data::source::{
            parquet::OVER_BUDGET,
            remote::{own_words, reads_whole},
        };
        // Cancelled reads that ended give their places back.
        self.ui.table_reads_ending.retain(|read| read.strong_count() > 0);
        let mut landed = Vec::new();
        self.ui.table_reads.retain_mut(|t| match t.slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(r) => {
                landed.push((t.id, std::mem::take(&mut t.url), t.probe.take(), t.params.take(), r));
                false
            }
            None => true,
        });
        for (id, url, probe, mut params, r) in landed {
            // Its parts are let go however it ended: the table is read, or downloaded whole.
            rustgis_engine::data::source::remote::forget_file(&url);
            // The connection it was added from, named in Recent however it lands.
            let origin = connectiontree::take_origin_key(&mut params);
            let owner = self.ui.recorded_downloads.remove(&id);
            let area = params.get("bbox").is_some_and(Value::is_array);
            let why = match r {
                Err(e) if area => {
                    self.landed_failed(id, &url, &params, e);
                    continue;
                }
                Ok(Some((dataset, report))) => {
                    if !area {
                        rustgis_engine::cmd::layer::parquet_table_crs_ignored(&mut self.session, &params, &url);
                    }
                    let prev = self.ui.landing_download_recording.replace(owner);
                    self.add_landed_read(serviceui::Landed { id, url, params, origin }, dataset, report);
                    self.ui.landing_download_recording = prev;
                    continue;
                }
                Ok(None) => tl_raw!("it has a geometry column"),
                Err(e) if own_words(&e).contains(OVER_BUDGET) => tl_raw!("the columns read are more than one read takes"),
                Err(e) if reads_whole(&e) => tl_raw!("its server stopped answering byte ranges"),
                Err(e) => {
                    self.landed_failed(id, &url, &params, e);
                    continue;
                }
            };
            // Said, then downloaded whole with the same download id.
            let said = i18n::fmt("downloading the whole file instead of reading it by range: {why}", &[("why", why)]);
            self.session.notify(rustgis_engine::sources::message_with_address(&url, &said), false);
            if let Err(e) = connectiontree::with_origin(self, origin.as_deref(), |app| app.add_url(&probe, None, Some(id))) {
                self.landed_failed(id, &url, &params, e);
            }
        }
    }

    /// The places taken under [`MAX_WINDOW_READS`]: windows being read, pages being drawn, and
    /// those cancelled whose threads haven't ended yet (those that have give their places back).
    fn windows_held(&mut self) -> usize {
        self.ui.windows_ending.retain(|read| read.strong_count() > 0);
        #[cfg(not(target_arch = "wasm32"))]
        let pages = self.ui.page_reads.len();
        #[cfg(target_arch = "wasm32")]
        let pages = 0;
        self.ui.window_reads.len() + pages + self.ui.windows_ending.len()
    }

    /// Whether a whole-file download worker may start without crowding out COG window reads
    /// (#4965): total held places must stay below [`MAX_WINDOW_READS`] and page workers (running
    /// [`UiState::page_reads`] plus cancelled page threads still ending in
    /// [`UiState::windows_ending`]) must stay below
    /// `MAX_WINDOW_READS - WINDOW_READS_KEPT_FOR_WINDOWS`, keeping at least
    /// [`WINDOW_READS_KEPT_FOR_WINDOWS`] places open for windows.
    #[cfg(not(target_arch = "wasm32"))]
    fn page_place_free(&mut self) -> bool {
        if self.windows_held() >= MAX_WINDOW_READS {
            return false;
        }
        let ending_pages = self
            .ui
            .windows_ending
            .iter()
            .filter(|read| read.upgrade().is_some_and(|slot| slot.is::<std::sync::Mutex<Option<PageReadValue>>>()))
            .count();
        self.ui.page_reads.len() + ending_pages < MAX_WINDOW_READS - WINDOW_READS_KEPT_FOR_WINDOWS
    }

    /// Says why a download or a window's read failed, and answers the command waiting for it.
    /// Its toast says it as the command that asked for the download: what it was to add, and that
    /// nothing was added when that is all the command does.
    fn landed_failed(&mut self, id: u64, url: &str, p: &Value, e: String) {
        // Asked before the claim is given up below.
        let asked = self.session.download_asked(id);
        self.ui.recorded_downloads.remove(&id);
        self.session.request_failed(p, &e);
        self.session.download_failed(id);
        rustgis_engine::cmd::geolibre::discard_pending(&mut self.session, p);
        let why = rustgis_engine::sources::message_with_address(url, &e);
        self.landed_in_dialog(p, Err(&why));
        let mark = self.session.notice_mark();
        self.session.notify(why.clone(), true);
        self.keep_download_failure(mark, asked, url, &why);
    }

    fn keep_download_failure(&mut self, mark: u64, asked: Option<(Option<&'static str>, rustgis_engine::StartedOn)>, url: &str, why: &str) {
        if let Some((Some(command), on)) = asked {
            let file = diagnosticlog::added_file("layer.addDownload", &json!({ "url": url }));
            let outcome = diagnosticlog::pre_land_outcome(command);
            self.session.keep_failure_as(mark, command, why, on, file, outcome);
        }
    }

    /// Starts reading a window of a cloud-optimised GeoTIFF (`p`, a `ui.addUrl` with `"bbox"`) on a
    /// thread, to add it with `q` when it lands (#1330). The command line waits for it in
    /// `layer.addUrl` instead; a plugin's command or a script the app runs leaves it to the app.
    /// What's wrong with what was asked is refused here, on the frame.
    fn start_window_read(
        &mut self,
        p: &Value,
        url: String,
        mut q: Value,
        claim: Option<u64>,
        seen: Option<[f64; 4]>,
    ) -> Result<Value, String> {
        let held = self.windows_held();
        let asked = rustgis_engine::cmd::layer::window_asked_in(&self.session, p, seen).and_then(|asked| {
            // Whole-file download workers take at most MAX_WINDOW_READS - WINDOW_READS_KEPT_FOR_WINDOWS
            // places, so reaching MAX_WINDOW_READS means window reads themselves fill the rest (#4965).
            if held >= MAX_WINDOW_READS {
                return Err(i18n::fmt(
                    "{url}: {count} windows are being read already: ask again once one has been added",
                    &[("url", &rustgis_engine::sources::address_in_message(&url)), ("count", &MAX_WINDOW_READS.to_string())],
                ));
            }
            Ok(asked)
        });
        // A refused window answers the command waiting for it and gives back the download it
        // was claimed under.
        let asked = asked.inspect_err(|e| {
            self.session.request_failed(p, e);
            if let Some(id) = claim {
                self.session.download_failed(id);
            }
        })?;
        // What a task needs to read it again, as the download itself can't be (`record_step`).
        let mut window = json!({});
        for k in rustgis_engine::policy::WINDOW_KEYS {
            if let Some(v) = p.get(k).filter(|v| !v.is_null()) {
                window[k] = v.clone();
            }
        }
        q["window"] = window;
        let slot: Slot<Result<rustgis_engine::cmd::layer::CogWindow, String>> = Slot::default();
        let land = slot.clone();
        let left = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        #[cfg(not(target_arch = "wasm32"))]
        let progress = {
            let leaving = left.clone();
            // A GRIB record's rows (#3055), and a GrADS grid's (#3888), are whole requests on this
            // thread: counted, as a download is, and stopped at their next bytes once cancelled or no
            // longer wanted by their claim (a window's tiles look at `left` themselves).
            let rows = rustgis_engine::cmd::layer::asks_rows(p) || rustgis_engine::cmd::layer::asks_grads_box(p);
            let progress = rows.then(std::sync::Arc::<rustgis_engine::render::rustgis_tiles::cache::Progress>::default);
            let counted = progress.clone();
            let claimed = claim.and_then(|id| self.session.download_still(id)).filter(|_| rows);
            let watched = left.clone();
            let wanted: Option<rustgis_engine::render::rustgis_tiles::cache::Still> =
                rows.then(|| std::sync::Arc::new(move || !watched.load(std::sync::atomic::Ordering::Relaxed)) as _);
            // Its requests stay in the session's diagnostics.
            let diagnostics = self.session.diagnostics.capture();
            let spawned = std::thread::Builder::new().name("cog-window".into()).spawn(move || {
                let _diagnostics = diagnostics.enter();
                let turn = window_turn(&leaving);
                let read = if turn.is_some() {
                    use rustgis_engine::render::rustgis_tiles::cache;
                    window_read(&leaving, || {
                        // On a thread no command's catch reaches: a bug must not leave it running forever.
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            cache::with_optional_still(claimed, || {
                                cache::with_optional_still(wanted, || {
                                    cache::with_progress(counted, || rustgis_engine::cmd::layer::read_cog_window_until(&asked, &leaving))
                                })
                            })
                        }))
                        .unwrap_or_else(|payload| Err(crate::bug(tl!("Reading the window"), payload.as_ref())))
                    })
                } else {
                    Err(tl!("given up before its read began: its project was closed, or more than 64 downloads started after it")
                        .to_string())
                };
                *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(read);
                // The next read waits for the frame to take this one, or for the app to be gone.
                while std::sync::Arc::strong_count(&land) > 1 && land.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                drop(turn);
            });
            if let Err(e) = spawned {
                // Answered and given back as a refused window is.
                let e = i18n::fmt(
                    "{url}: its read didn't start: {error}",
                    &[("url", &rustgis_engine::sources::address_in_message(&url)), ("error", &e.to_string())],
                );
                self.session.request_failed(p, &e);
                if let Some(id) = claim {
                    self.session.download_failed(id);
                }
                return Err(e);
            }
            progress
        };
        // In the browser it is read with callbacks on later turns of the page (#3881), one window
        // at a time ([`WindowTurns`]), under its download's Cancel; `left`, set once it is cancelled
        // or its project closed, stops it too.
        #[cfg(target_arch = "wasm32")]
        let progress = {
            let claimed = claim.and_then(|id| self.session.download_still(id));
            // What the address may reach as the window is asked for: its read keeps to it, however
            // long it waits, the address named directly meanwhile or not.
            let ceiling = rustgis_engine::render::rustgis_tiles::cog::window_ceiling(asked.address());
            let stopped = left.clone();
            // The page may have nothing else to draw: the read landing asks for the frame that takes it.
            let wake = self.frame_ctx.clone();
            let landed = move |read: Result<rustgis_engine::cmd::layer::CogWindow, String>| {
                *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(read);
                if let Some(ctx) = &wake {
                    ctx.request_repaint();
                }
            };
            let start: WindowStart = Box::new(move |turn| {
                let Some(turn) = turn else {
                    return landed(Err(tl!(
                        "given up before its read began: its project was closed, or more than 64 downloads started after it"
                    )
                    .to_string()));
                };
                rustgis_engine::render::rustgis_tiles::cache::with_optional_still(claimed, || {
                    rustgis_engine::cmd::layer::read_cog_window_async(
                        asked,
                        ceiling,
                        stopped.clone(),
                        Box::new(move |read| {
                            let read = read.map_err(|e| {
                                if stopped.load(std::sync::atomic::Ordering::Relaxed)
                                    && e.contains(rustgis_engine::render::rustgis_tiles::cog::STOPPED)
                                {
                                    tl!("given up during its read: its project was closed, or more than 64 downloads started after it")
                                        .to_string()
                                } else {
                                    e
                                }
                            });
                            landed(read);
                            // The turn passes once what it read is in its slot.
                            drop(turn);
                        }),
                    );
                });
            });
            self.ui.window_turns.wait(left.clone(), start);
            self.ui.window_turns.pass();
            None
        };
        // Named redacted, and by the address an S3 connection's wraps.
        let shown = rustgis_engine::sources::address_in_message(&url);
        self.session.notify(i18n::fmt("Reading {url}…", &[("url", &shown)]), false);
        let id = claim.unwrap_or_else(|| self.start_url_download());
        let owner = self.ui.starting_recording_gen.unwrap_or_else(|| self.current_recording_gen());
        if let Some(rec_gen) = owner {
            self.ui.recorded_downloads.insert(id, rec_gen);
        } else {
            self.ui.recorded_downloads.remove(&id);
        }
        self.ui.window_reads.push((id, url, q, slot, left, progress));
        Ok(Value::Null)
    }

    /// Draws a downloaded PDF's page, or reads a downloaded whole-file raster/table, on a thread
    /// ([`rustgis_engine::cmd::raster::read_download_shared_page`]),
    /// to be added with its bytes once drawn ([`UiState::page_reads`]). `page`: its file name, page
    /// and whether it is placed ([`download_page`]). Drawn one at a time with the windows' reads;
    /// once [`MAX_WINDOW_READS`] total reads or `MAX_WINDOW_READS - WINDOW_READS_KEPT_FOR_WINDOWS`
    /// page workers are under way (#4965), or where the OS gives no thread, it waits in
    /// [`UiState::page_queue`] and is tried again each frame: held, listed under way and
    /// cancellable, until a place and thread can be had (never drawn on the frame, and the download
    /// isn't lost). Returns false only while the read is waiting to retry. Cancel takes it
    /// off the list and gives up its turn; a GRIB file's read under way stops once the message or
    /// band it is on is done ([`read_download`]), and a drawing under way (one step the renderer
    /// can't stop) finishes, its page dropped.
    ///
    /// [`download_page`]: rustgis_engine::cmd::raster::download_page
    #[cfg(not(target_arch = "wasm32"))]
    fn draw_page(
        &mut self,
        landed: serviceui::Landed,
        bytes: Vec<u8>,
        (name, page, place, layers): (String, Option<String>, bool, bool),
    ) -> bool {
        if let Err(error) = self.session.download_continues(landed.id) {
            self.landed_failed(landed.id, &landed.url, &landed.params, error);
            return true;
        }
        if !self.page_place_free() {
            self.ui.page_queue.push((landed, bytes, (name, page, place, layers)));
            return false;
        }
        let asked = (name.clone(), page.clone(), place, layers);
        let slot: PageRead = Slot::default();
        let land = slot.clone();
        let left = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let leaving = left.clone();
        // The worker reads the source as the add requests it.
        let params = landed.params.clone();
        // Kept here too, so a thread the OS refuses doesn't take the download with it.
        let bytes = std::sync::Arc::new(bytes);
        let mine = bytes.clone();
        let spawned = std::thread::Builder::new().name("download-read".into()).spawn(move || {
            let turn = window_turn(&leaving);
            let read = match turn {
                // On a thread no command's catch reaches: a bug must not leave it running forever.
                Some(_) => read_download(&name, &bytes, (page.as_deref(), place, layers), &params, &leaving),
                None => Err(tl!("given up before it was read: it was cancelled, or its project was closed").to_string()),
            };
            *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(read.map(|r| (bytes, name, r)));
            // As a window's read: the next read waits for the frame to take this one (or for it to
            // be cancelled, or the app to be gone), so one read raster at most waits to be added.
            while std::sync::Arc::strong_count(&land) > 1 && land.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            drop(turn);
        });
        match spawned {
            Ok(_) => {
                drop(mine);
                self.ui.page_reads.push((landed, slot, left));
            }
            Err(_) => {
                let bytes = std::sync::Arc::try_unwrap(mine).unwrap_or_else(|shared| (*shared).clone());
                self.ui.page_queue.insert(0, (landed, bytes, asked));
                return false;
            }
        }
        true
    }

    /// Adds a download that landed (`layer.addDownload`), named in Recent after the connection it
    /// came from; one whose project was closed meanwhile is said and dropped.
    pub(crate) fn add_landed(&mut self, landed: serviceui::Landed, bytes: Vec<u8>) {
        let current = self.session.download_landed(landed.id, bytes);
        self.add_download(landed, current);
    }

    /// Adds a decoded vector area or a service's joined feature pages, as [`Self::add_landed`]
    /// adds a download.
    pub(crate) fn add_landed_read(
        &mut self,
        landed: serviceui::Landed,
        dataset: rustgis_engine::data::Dataset,
        report: rustgis_engine::data::ReadReport,
    ) {
        let current = self.session.download_landed_read(landed.id, dataset, report);
        self.add_download(landed, current);
    }

    /// Adds a download handed to the session (`current`: it still belongs to this project).
    fn add_download(&mut self, landed: serviceui::Landed, current: bool) {
        let serviceui::Landed { id, url, params: mut p, origin } = landed;
        if !current {
            let shown = rustgis_engine::sources::address_in_message(&url);
            let why = i18n::fmt("{url}: downloaded after its project was closed, so it wasn't added", &[("url", &shown)]);
            self.session.request_failed(&p, &why);
            self.landed_in_dialog(&p, Err(&why));
            self.session.notify(why, false);
            return;
        }
        p["id"] = json!(id);
        p["url"] = json!(url);
        let zoom = p.get("zoom").and_then(rustgis_engine::cmd::bool_value) == Some(true);
        let link = self.ui.data_links.iter().position(|link| link.downloads.contains(&id));
        if zoom && link.is_some_and(|i| self.ui.data_links[i].zoomed) {
            p["zoom"] = json!(false);
        }
        let before = self.session.sources.changes();
        let pending = p.clone();
        match self.run_with_prepared("layer.addDownload", p, AppDispatch::Download(id)) {
            Ok(r) => {
                connectiontree::name_recent(self, before, origin.as_deref());
                if let Some(i) = link
                    && r.get("zoomed").and_then(Value::as_bool) == Some(true)
                    && let Some(link) = self.ui.data_links.get_mut(i)
                {
                    link.zoomed = true;
                }
                self.map.invalidate();
                self.landed_in_dialog(&pending, Ok(()));
            }
            Err(e) => {
                self.session.request_failed(&pending, &e);
                rustgis_engine::cmd::geolibre::discard_pending(&mut self.session, &pending);
                // Running it said the error already; the dialog alone needs the address.
                let why = rustgis_engine::sources::message_with_address(&url, &e);
                self.landed_in_dialog(&pending, Err(&why));
            }
        }
    }

    /// Says in the add-service dialog's line how a download it showed on its way went (#1453):
    /// the layer added, or why not, scrubbed and redacted as the notices are (a login's address or
    /// a token in the URL never shows). Only while the line still says that layer is downloading,
    /// so a line another dialog or a later add has taken over is left alone; the notices say it
    /// either way.
    pub(crate) fn landed_in_dialog(&mut self, params: &Value, r: Result<(), &str>) {
        let Some(name) = params.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) else {
            return;
        };
        if self.dialogs.info.as_deref() != Some(serviceui::downloading(name).as_str()) {
            return;
        }
        match r {
            // As a layer added at once says it.
            Ok(()) => {
                self.dialogs.info = Some(serviceui::added(name));
                self.dialogs.error = None;
            }
            Err(e) => {
                self.dialogs.info = None;
                self.dialogs.error = Some(i18n::shaped(&connectionui::translated(rustgis_engine::Session::redacted(e).as_str())));
            }
        }
    }

    /// Reports query losses once when discovery finishes, including a refused next document.
    fn notice_service_query_loss(&mut self, count: u32) {
        if count > 0 {
            self.session.notify(i18n::fmt(rustgis_engine::data::ogc::QUERY_WITHHELD_NOTICE, &[("n", &count.to_string())]), false);
        }
    }

    /// Tells how a service layer added outside the add-service dialog (or in it) went: in the
    /// dialog's own line, or as a notice for the Connections tree.
    /// `shown` is the line the step put in the dialog: the dialog is told only while it still
    /// shows that line (a failure clears it), so a late step never overwrites a newer add's line
    /// and is told as a notice instead.
    fn report_step(&mut self, dialog: bool, shown: Option<&str>, r: Result<String, String>) {
        let in_dialog = dialog && self.dialogs.open == Some("addService") && shown.is_some() && self.dialogs.info.as_deref() == shown;
        match (in_dialog, r) {
            (true, Ok(m)) => self.dialogs.info = Some(m),
            (true, Err(e)) => {
                self.dialogs.info = None;
                self.dialogs.error = Some(connectionui::translated(&e));
            }
            (false, Ok(m)) => self.session.notify(m, false),
            (false, Err(e)) => self.session.notify(connectionui::translated(&e), true),
        }
    }

    /// Refuses answers from a replaced project and reports the retired read without starting follow-up work.
    fn service_read_current(&mut self, opened: u64, address: &str, pending: Option<&str>) -> bool {
        if opened == self.session.opened {
            return true;
        }
        let url = rustgis_engine::sources::address_in_message(address);
        let why = i18n::fmt("{url}: its project was closed while it was read, so it wasn't added", &[("url", &url)]);
        if pending.is_some() && self.dialogs.info.as_deref() == pending {
            self.dialogs.info = None;
        }
        self.session.notify(why, false);
        false
    }

    /// Moves the service layers waiting on a document along: an OGC API layer's tile template
    /// (read from its tileset list, then the tileset when the list doesn't carry it; the layer is
    /// added with the template read, or the usual path) and a WCS coverage's description (the
    /// coverage is then asked for the view and downloaded as From URL… does).
    fn poll_service_steps(&mut self) {
        use rustgis_engine::data::ogc::{TilesStep, resolve_tiles};
        let steps = std::mem::take(&mut self.ui.service_steps);
        // A read in the new project can display the same title as a retired read. Preserve
        // progress belonging to that live generation, even before its answer has landed.
        let current: std::collections::HashSet<String> = steps
            .iter()
            .filter(|step| match step {
                ServiceStep::Tiles { opened, .. } | ServiceStep::Coverage { opened, .. } => *opened == self.session.opened,
            })
            .filter_map(ServiceStep::pending_message)
            .collect();
        for step in steps {
            let pending = step.pending_message();
            match step {
                ServiceStep::Tiles { mut resolve, dialog, origin, opened } => {
                    if !self.service_read_current(opened, &resolve.doc, pending.as_deref().filter(|message| !current.contains(*message))) {
                        continue;
                    }
                    let Some(r) = resolve.slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                        self.ui.service_steps.push(ServiceStep::Tiles { resolve, dialog, origin, opened });
                        continue;
                    };
                    // Where the document was read, as its fetch observed it (one that failed: what
                    // it was asked within). Recorded again for one read from the internet, so
                    // `service.add` sees it whatever the record says by now.
                    let read_at = r.as_ref().map_or_else(|_| cache::ceiling_for(&resolve.doc), |(_, reach)| *reach);
                    if read_at == Reach::Public {
                        cache::restrict_to_public(&resolve.doc);
                    }
                    let next = r.ok().and_then(|(body, _)| resolve_tiles(&resolve.list, &resolve.doc, &body, resolve.vector));
                    let next = next.map(|resolved| {
                        resolve.withheld_addresses = resolve.withheld_addresses.saturating_add(resolved.withheld_addresses);
                        resolved.step
                    });
                    let template = match next {
                        Some(TilesStep::Next(next)) if resolve.read < 2 => {
                            resolve.read += 1;
                            // The resolver already carried the current document's binding, or
                            // its absence. A saved connection must not restore it after a hop.
                            // Judged by where the list was read (its record), not by how its
                            // address is spelled: a public-looking name may connect on the local network.
                            match rustgis_engine::render::rustgis_tiles::address::check_reach(&next, read_at) {
                                Ok(()) => {
                                    resolve.crossed_origin |= rustgis_engine::render::rustgis_tiles::logins::origin(&resolve.doc)
                                        != rustgis_engine::render::rustgis_tiles::logins::origin(&next);
                                    // A tile set document read from the internet leads only there.
                                    if read_at == Reach::Public {
                                        cache::restrict_to_public(&next);
                                    }
                                    resolve.doc = next;
                                    resolve.slot = fetch_document_reaching(&resolve.doc);
                                }
                                Err(e) => {
                                    self.notice_service_query_loss(resolve.withheld_addresses);
                                    self.report_step(dialog, pending.as_deref(), Err(e));
                                    continue;
                                }
                            }
                            self.ui.service_steps.push(ServiceStep::Tiles { resolve, dialog, origin, opened });
                            continue;
                        }
                        Some(TilesStep::Template(t)) => t,
                        _ => rustgis_engine::render::rustgis_tiles::logins::inherit(
                            &resolve.doc,
                            rustgis_engine::render::rustgis_tiles::logins::inner(&resolve.fallback),
                        ),
                    };
                    // After a tile set document read from the internet, the tiles come only from
                    // there: the template it names, or the usual one in its place.
                    if read_at == Reach::Public {
                        cache::restrict_to_public(&template);
                    }
                    resolve.crossed_origin |= rustgis_engine::render::rustgis_tiles::logins::origin(&resolve.doc)
                        != rustgis_engine::render::rustgis_tiles::logins::origin(&template);
                    self.notice_service_query_loss(resolve.withheld_addresses);
                    let mut p = resolve.params;
                    let title = p["name"].as_str().unwrap_or("").to_string();
                    if resolve.owner.is_some_and(|owner| !owner.holds(&self.session)) {
                        let e = i18n::fmt(
                            "{name}: the map in view changed while its tileset was read, so it wasn't added with that map's mask",
                            &[("name", &title)],
                        );
                        self.report_step(dialog, pending.as_deref(), Err(e));
                        continue;
                    }
                    p["tiles"] = json!(template);
                    let before = self.session.sources.changes();
                    let r = self.run_with_prepared(
                        "service.add",
                        p,
                        AppDispatch::ResolvedTiles { template, crossed_origin: resolve.crossed_origin },
                    );
                    if r.is_ok() {
                        connectiontree::name_recent(self, before, origin.as_deref());
                    }
                    let r = r.map(|_| serviceui::added(&title));
                    self.report_step(dialog, pending.as_deref(), r);
                    self.map.invalidate();
                }
                ServiceStep::Coverage { mut params, describe, slot, dialog, origin, opened } => {
                    if !self.service_read_current(
                        opened,
                        params.get("url").and_then(Value::as_str).unwrap_or(""),
                        pending.as_deref().filter(|message| !current.contains(*message)),
                    ) {
                        continue;
                    }
                    let Some(r) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                        self.ui.service_steps.push(ServiceStep::Coverage { params, describe, slot, dialog, origin, opened });
                        continue;
                    };
                    let title = params["name"].as_str().unwrap_or("").to_string();
                    let r = r.and_then(|(bytes, reach)| {
                        // Recorded again for one read from the internet, so `service.coverage`
                        // holds the request built from it there whatever the record says by now.
                        if reach == Reach::Public {
                            cache::restrict_to_public(&describe);
                        }
                        params["describe"] = json!(String::from_utf8_lossy(&bytes));
                        // Not `self.run`: an error belongs where the step reports, not the notices.
                        let c = self.session.run("service.coverage", &params)?;
                        let connection = params.as_object_mut().and_then(|p| p.remove("connection"));
                        let get = c.get("url").and_then(Value::as_str).unwrap_or("").to_string();
                        let mut p = json!({"url": get, "name": title, "coverage": true});
                        // The system it was asked in, for an answer that doesn't say it.
                        if let Some(crs) = c.get("coverageCrs").and_then(Value::as_str) {
                            p["coverageCrs"] = json!(crs);
                        }
                        // Its service's document came from the internet: so does the coverage.
                        if cache::ceiling_for(&get) == Reach::Public {
                            p["fromDocument"] = json!(true);
                        }
                        if rustgis_engine::cmd::asks_anonymous(&params) || rustgis_engine::cmd::asks_anonymous(&c) {
                            p["anonymous"] = json!(true);
                        } else if let Some(connection) = connection {
                            p["connection"] = connection;
                        }
                        connectiontree::run_add_url(self, p, origin.as_deref())
                    });
                    self.report_step(dialog, pending.as_deref(), r.map(|_| serviceui::downloading(&title)));
                }
            }
        }
    }

    /// Lists a service's layers once its capabilities have arrived.
    fn poll_service(&mut self) {
        self.poll_service_steps();
        let Some(conn) = &mut self.ui.service else { return };
        if let Some(reading) = &conn.reading {
            let done = reading.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            let Some(done) = done else { return };
            let cancelled = reading.control.is_cancelled();
            let filter = reading.filter.clone();
            conn.reading = None;
            let result = if cancelled {
                Err(tl!("Service discovery was cancelled").to_string())
            } else {
                done.and_then(|read| rustgis_engine::cmd::reads::read_land(&mut self.session, read))
            };
            serviceui::listed(conn, result, filter);
            return;
        }
        let Some(r) = conn.slot.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        let document = conn.pending.take().unwrap_or_else(|| conn.url.clone());
        match r {
            Ok(bytes) => {
                let text = match service_text(bytes) {
                    Ok(text) => text,
                    Err(_) => {
                        conn.error = Some(tl!("The service's answer isn't UTF-8 text").into());
                        return;
                    }
                };
                if conn.text.is_none() {
                    conn.text = Some(text);
                } else {
                    conn.documents.push(json!({"url": document, "text": text}));
                }
                let mut p = json!({"url": conn.url, "text": conn.text, "documents": conn.documents});
                if conn.kind != "auto" {
                    p["type"] = json!(conn.kind);
                }
                if let Some(connection) = &conn.connection {
                    p["connection"] = json!(connection);
                }
                #[cfg(not(target_arch = "wasm32"))]
                if self.reads_off_frame {
                    match serviceui::ListingRead::start(&mut self.session, &p) {
                        Ok(reading) => {
                            conn.reading = Some(reading);
                            conn.pending = Some(document);
                        }
                        Err(error) => conn.error = Some(error),
                    }
                    return;
                }
                // Not `self.run`: an error belongs in the dialog, not the notices.
                let result = self.session.run("service.layers", &p);
                serviceui::listed(conn, result, None);
            }
            Err(f) => conn.failure = Some(f),
        }
    }

    /// Per-frame work that doesn't draw (theme, fonts, files that arrived).
    pub fn logic(&mut self, ctx: &egui::Context) {
        // A pass egui asks to repeat is the same frame.
        if ctx.current_pass_index() == 0
            && self.holds.on()
            && let Some(text) = self.holds.begin_frame(web_time::Instant::now())
        {
            self.say_hold(&text);
        }
        holdwatch::step(self, || tl_raw!("frame logic"), |app| app.frame_logic(ctx));
    }

    fn frame_logic(&mut self, ctx: &egui::Context) {
        mapview::follow_pixels(self, ctx);
        spectralui::follow(self, ctx);
        if ctx.plugin_opt::<i18n::LogicalOutput>().is_none() {
            ctx.add_plugin(i18n::LogicalOutput);
        }
        annotation::sync(self);
        #[cfg(not(target_arch = "wasm32"))]
        self.session.statistics_need_read_ahead(self.reads_off_frame);
        // Folders left from unpacking an ArcGIS package that couldn't be removed, by a read or a
        // picker's listing that was cancelled or failed: said here, as no command lands for them.
        #[cfg(not(target_arch = "wasm32"))]
        self.session.say_packages_left_behind();
        // A field package opened by a way other than `run` (a script on the file bridge) has its
        // rows kept as one opened here does: the read takes them, so this starts it once.
        #[cfg(not(target_arch = "wasm32"))]
        if self.reads_off_frame
            && self.session.field_rows_waiting()
            && let Err(e) = readjob::run(self, "offline.keepRows", json!({}))
        {
            self.keep_refused(&e);
        }
        let _diagnostics = self.session.diagnostics.enter();
        // What this thread draws (an image, a print, a page, a preview, an agent's snapshot)
        // never waits for cast shadows still being worked out: it says they were (Never hold the
        // window). Exports drawn off it wait for them.
        rustgis_engine::render::on_the_interface_thread();
        // Layers landed from a background read meanwhile learn their map's system too.
        self.session.note_shown_systems();
        // A pass egui asks to repeat is the same frame: `ui` sets the delay once, from the first pass.
        if ctx.current_pass_index() == 0 {
            self.frame_start = Some(web_time::Instant::now());
        }
        // An extension turned off while the last frame was drawn stops its work first: the AI
        // Assistant's agent threads lose their relay access before the relay runs anything.
        extensionsui::persist(self);
        // Apply the frame's theme before relay and bridge commands can create maps.
        self.refresh_themes(ctx);
        let system_theme = ctx.system_theme();
        if self.ui.dark_follows_system
            && let Some(system) = system_theme
        {
            self.ui.dark = system == egui::Theme::Dark;
        }
        let basemap = self.theme_basemap();
        self.session.new_map_basemap = Some(basemap);
        if (!self.ui.dark_follows_system || system_theme.is_some())
            && self.startup_theme_project.take() == Some((self.session.opened, self.session.basemap_choices()))
            && let Some(map) = self.session.project.maps.first_mut()
            && matches!(map.basemap, rustgis_engine::map::Basemap::Paper | rustgis_engine::map::Basemap::Midnight)
            && map.basemap != basemap
        {
            map.basemap = basemap;
            self.session.revision = self.session.revision.wrapping_add(1);
        }
        self.frame_ctx = Some(ctx.clone());
        // The MCP relay: what attached agents sent runs here, on this session, before the frame
        // draws (Session lives on this thread; the listener only queues messages).
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Agents the user turned on last time: the relay starts with the app.
            connectui::resume(self);
            // The Earthdata token remembered on this computer is read now, off the frame, so a
            // command started later binds it instead of meeting it mid-run (#1626). This runs every
            // frame; after the first call it returns at once.
            earthaccessui::restore(self, ctx);
            let opened = self.session.opened;
            agentthreads::stop_unavailable_pane(self);
            if let Some(relay) = self.relay.clone() {
                // A relay started before the first frame has no wake yet; now there is a context
                // to ask for repaints with.
                if self.relay_wake_pending {
                    let ctx = ctx.clone();
                    relay.set_wake(Box::new(move || ctx.request_repaint()));
                    self.relay_wake_pending = false;
                }
                // A snapshot can capture the screen while the map is on it.
                relay.set_screen(relayshot::map_shown(self, ctx));
                // Only a request that changed the project ends a label move: a read-only one leaves it.
                let state = self.session.state();
                holdwatch::step(
                    self,
                    || tl_raw!("MCP relay"),
                    |app| {
                        panes::without_drag_previews(app, true, |app| relay.poll(&mut app.session));
                    },
                );
                if self.session.state() != state {
                    self.map.cancel_edit_drags();
                }
                if let Some(ahead) = relay.take_archive_read() {
                    readjob::admitted(self, ahead, relay);
                }
            }
            relayshot::drive(self, ctx);
            // Session plugins' programs: what they asked, and what changed on the map for them.
            if !self.plugin_wake_set {
                let ctx = ctx.clone();
                rustgis_engine::plugins::session::set_wake(std::sync::Arc::new(move || ctx.request_repaint()));
                self.plugin_wake_set = true;
            }
            let state = self.session.state();
            if panes::without_drag_previews(self, true, |app| app.session.poll_plugin_sessions()) > 0 && self.session.state() != state {
                self.map.cancel_edit_drags();
            }
            // A program that exits without a last line (something it left running holds its output
            // open) wakes nothing: while one runs, the app looks at least once a second.
            if !rustgis_engine::plugins::session::running().is_empty() {
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
            }
            // A script an agent wrote to the file bridge.
            if let Some(bridge) = self.file_bridge.clone() {
                if !bridge.has_wake() {
                    let ctx = ctx.clone();
                    bridge.set_wake(Box::new(move || ctx.request_repaint()));
                }
                // A script may replace the features a label move or a shape drag is for: one that changed
                // the project ends them; one that only read leaves them alone.
                let state = self.session.state();
                let ran = panes::without_drag_previews(self, true, |app| bridge.poll(&mut app.session));
                if ran.is_some() && self.session.state() != state {
                    self.map.cancel_edit_drags();
                }
                match ran {
                    Some(o) if o.success => self.session.notify(tl!("File bridge: the script ran").to_string(), false),
                    Some(o) => {
                        let text = i18n::fmt("File bridge: {error}", &[("error", o.error.as_deref().unwrap_or(""))]);
                        self.session.notify(text, true);
                    }
                    None => {}
                }
            }
            if self.session.opened != opened {
                self.reset_replaced_project();
                self.sync_after_session_change();
            }
        }
        // A project an agent or a script opened, before the frame draws the old one's fields.
        layoutview::follow_project(self);
        self.follow_project_reads();
        // A project's S3 sources waiting for a choice of saved connection: asked once.
        connectionui::follow_project(self);
        // Fonts installed last frame are active now.
        self.fonts_pending = false;
        i18n::set_current(self.lang());
        rustgis_engine::plugins::set_language(self.lang().code());
        panes::poll_geolibre_install(self, ctx);
        panes::poll_geolibre(self, ctx);
        panes::poll_plugin_run(self, ctx);
        #[cfg(not(target_arch = "wasm32"))]
        panes::poll_tool_run(self, ctx);
        self.poll_downloads();
        let _ = self.deliver_gp_files(Ok(Value::Null));
        // A value picked under Dynamic Text lasts while the text tool does, however the tool
        // changes (Esc, another tool, a text placed without Keep Tool, a command).
        if self.session.tool != rustgis_engine::Tool::Graphic("text") {
            self.ui.dynamic_text = None;
        }
        pluginstart::run_next(self, ctx);
        // Addresses commands asked for where they couldn't download themselves (the browser):
        // fetched off the frame and added when they land, as Home › Add › Add Data › From URL does.
        self.drain_url_requests();
        // Plugin commands that waited for `host.fetch` answers (the browser) run again once
        // they are in; their errors are notices already.
        pluginstart::run_again(self, ctx);
        // Data cube summaries asked for directly in the browser add their layers once read.
        cubeland::land(self);
        // A raster read in place whose overview couldn't be read is read again once its wait is over.
        self.session.read_in_place_again();
        // Started just now, or by a command since the last frame.
        if std::mem::take(&mut self.session.in_place_retried) {
            // A page drawn from a copy of the maps doesn't have the new read.
            self.layout.redraw();
        }
        // Rasters read in place whose pixels landed since (the browser) say what they lost.
        self.session.notice_landed_rasters();
        // A project's database layers opened off the frame say how they opened once landed.
        #[cfg(not(target_arch = "wasm32"))]
        self.session.notice_landed_databases();
        // A frame may not come until the user moves: look again while commands wait.
        if self.session.plugin_retries_waiting() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        // A window's read, a PDF page's drawing or a table's read lands with nothing to wake the
        // frame.
        #[cfg(not(target_arch = "wasm32"))]
        if !self.ui.window_reads.is_empty() || !self.ui.page_reads.is_empty() || !self.ui.page_queue.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if !self.ui.table_reads.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        // Zarr steps the time slider moved to, read off the frame, show once they land.
        if self.session.follow_time_landed() {
            self.map.invalidate();
            // A layout page showing the map draws the step too.
            self.layout.redraw();
        }
        // A style added with `"view": true` moves the map once it has loaded.
        if self.session.style_view.is_some() {
            if self.session.follow_style_view() {
                self.map.invalidate();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        sqlpane::poll(self, ctx);
        self.poll_service();
        serviceui::poll(self, ctx);
        serviceui::poll_pages(self, ctx);
        // Sources the AI Assistant or a background add brought in (not through `run`) are kept
        // too: a generation compared each frame. So is a default raster style it set.
        sourcespane::save(self);
        if let Some(retry) = sourcespane::retry_in(self) {
            ctx.request_repaint_after(retry);
        }
        sourcespane::save_connections(self);
        self.save_raster_defaults();
        self.save_layout_favourite();
        self.save_relief_presets();
        // After the frame's other saves, so one that found another copy saving is tried again.
        if let Some(retry) = sourcespane::retry_prefs(self) {
            ctx.request_repaint_after(retry);
        }
        if let Some(retry) = shortcutui::retry_save(self) {
            ctx.request_repaint_after(retry);
        }
        cswui::poll(self);
        stacui::poll(self, ctx);
        s3ui::poll(self, ctx);
        connectionui::poll(self, ctx);
        connectiontree::poll(self, ctx);
        portalsui::poll(self, ctx);
        worldviewui::poll(self, ctx);
        catalogsui::poll(self, ctx);
        opendataui::poll(self, ctx);
        embeddingsui::poll(self, ctx);
        earthaccessui::poll(self, ctx);
        nldiui::poll(self, ctx);
        geocodeui::poll(self, ctx);
        navui::poll(self, ctx);
        zarrui::poll(self, ctx);
        geolibreui::poll(self, ctx);
        pluginsui::poll(self, ctx);
        extensionsui::persist(self);
        panes::without_drag_previews(self, true, |app| assistant::poll(app, ctx));
        // A project the MCP relay, the assistant or a plugin opened or saved this frame (they run
        // on the session directly) becomes Last Project now, not a frame later the app may not
        // reach.
        self.note_last_project();
        saveprompt::close_requested(self, ctx);
        if !self.autosave.phone {
            autosave::tick(self, ctx);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.watch_files {
            diskwatch::tick(self, ctx);
        }
        #[cfg(not(target_arch = "wasm32"))]
        syncmark::tick(self);
        // On native apps this final fallback observes missing text in tables, plugin panels
        // and language pickers. Web eframe's earlier canvas fallback can draw UI-only misses.
        // This observer queues work only; no network or file I/O runs in shaping.
        ctx.add_glyph_rasterizer(egui::epaint::text::GlyphRasterizer::new("rustgis::missing-font", |request| {
            for c in request.cluster.chars() {
                rustgis_engine::render::fonts::note_missing_script(c);
            }
            None
        }));
        // Reconcile a completed off-thread Linux CJK folder scan before requesting script fonts.
        if !self.cjk_roots_applied && self.cjk_roots_ready() {
            self.cjk_roots_applied = true;
            if self.cjk_fallback_deferred {
                self.cjk_fallback_deferred = false;
                if self.add_cjk_fallback() {
                    self.fonts_dirty = true;
                }
            }
            self.map.invalidate();
            self.layout.redraw();
        }
        self.ensure_script_font();
        self.ensure_data_cjk_font(ctx);
        self.ensure_other_script_fonts(ctx);
        // Fonts downloaded by the web app.
        let fonts: Vec<(String, Vec<u8>)> = match &self.services.font_inbox {
            Some(inbox) => std::mem::take(&mut *inbox.lock().unwrap_or_else(|e| e.into_inner())),
            None => Vec::new(),
        };
        for (url, bytes) in fonts {
            use rustgis_engine::render::fonts::{ScriptFont, script_font_url};
            let region = ScriptFont::ALL.into_iter().find(|r| script_font_url(*r) == Some(url.as_str()));
            let Some(known) = region else { continue };
            if !valid_script_download(&bytes, known) {
                // A failed download: say so; picking the language again retries.
                log::error!("{url}: no usable font downloaded");
                // Name the language whose font failed (not the current one), in English: its own
                // script has no font yet.
                let chosen = self.chosen_lang();
                let language = if Self::script_region(chosen.script()) == region {
                    chosen
                } else {
                    i18n::Lang::all().find(|l| region.is_some_and(|r| Self::script_region(l.script()) == Some(r))).unwrap_or(chosen)
                };
                let for_data = self.fonts_for_data.contains(&known);
                let msg = if for_data {
                    i18n::fmt(
                        "Couldn't download or validate the font for the {script} text, so those characters cannot be displayed or exported; pick a language in Settings › Language to retry.",
                        &[("script", fallback_script_name(known))],
                    )
                } else {
                    i18n::fmt(
                        "Couldn't download or validate the font for {language}; pick the language again to retry.",
                        &[("language", language.english())],
                    )
                };
                self.session.notify(msg, true);
                if let Some(r) = region {
                    let name = format!("script-{r:?}");
                    self.fonts_requested.retain(|n| *n != name);
                    self.fonts_failed.push(name);
                }
                continue;
            }
            // The renderer (exported images and PDFs, the layout view) has no installed CJK
            // font in the browser either: it draws CJK text with this face too. It keeps the
            // face for good, and the interface shares those bytes rather than a second copy.
            let face = match rustgis_engine::render::fonts::add_downloaded_script_font(known, bytes) {
                Ok(kept) => egui::FontData::from_static(kept),
                Err(bytes) => egui::FontData::from_owned(bytes),
            };
            let name = format!("web-{}", url.rsplit('/').next().unwrap_or("font"));
            self.extra_fonts.retain(|(n, _, _)| *n != name);
            self.extra_fonts.push((name, std::sync::Arc::new(face), region));
            self.fonts_dirty = true;
        }
        if self.fonts_dirty {
            self.fonts_dirty = false;
            self.installed_region = self.current_region();
            // Ideographs in exports and the layout view take the interface's regional forms when
            // its face was downloaded, though another region's was downloaded before; with another
            // interface language, those of the region the map's ideographs were downloaded in
            // (`han_region`), so a face downloaded for kana or Hangul doesn't take them over.
            if self.services.fetch_font.is_some() {
                let han = self.han_region();
                rustgis_engine::render::fonts::prefer_downloaded_cjk(Some(han));
                // The interface falls back to the extra faces in order: that region's first, so
                // the ideographs it draws take the same forms, whichever face arrived first.
                put_first(&mut self.extra_fonts, rustgis_engine::render::fonts::ScriptFont::Cjk(han));
            }
            self.language_coverage = None;
            self.other_scripts_handled.clear();
            theme::install_fonts(ctx, &self.extra_fonts, self.installed_region);
            self.fonts_pending = true;
            self.map.invalidate();
            // A page drawn before a downloaded CJK face reached the renderer left its CJK text
            // out: draw it again with the face.
            self.layout.redraw();
        }
        // The label fonts the last frame's labels asked for (after the interface fonts, which
        // would replace them). Not in a frame that set the interface fonts: those take effect on
        // the next, and setting fonts now, from the definitions in effect, would undo them.
        if self.fonts_pending {
            ctx.request_repaint();
        } else {
            labelfonts::install_pending(ctx);
        }
        // Labels and layout texts in a named family draw in the label font, or the text's
        // fallback, until the installed fonts are indexed (`families::warm_up`); then the map and
        // the layout page are drawn again in theirs.
        if !self.label_fonts_indexed {
            if rustgis_engine::render::families::installed_now().is_some() {
                self.label_fonts_indexed = true;
                self.map.invalidate();
                self.layout.redraw();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
        // A picker the phone doesn't have was asked for: said, as the click did nothing.
        #[cfg(target_os = "android")]
        for what in filedialog::take_refused() {
            let text = match what {
                "choose a folder" => tl!("Choosing a folder isn't available on Android yet."),
                "save a file" => tl!("Saving to a file of your choice isn't available here on Android yet."),
                _ => tl!("Choosing a file isn't available here on Android yet."),
            };
            self.session.notify(text, false);
        }
        #[cfg(target_os = "ios")]
        for what in filedialog::take_refused() {
            let text = match what {
                "choose a folder" => tl!("Choosing a folder isn't available on iOS yet."),
                "save a file" => tl!("Saving to a file of your choice isn't available here on iOS yet."),
                _ => tl!("Choosing a file isn't available here on iOS yet."),
            };
            self.session.notify(text, false);
        }
        // Paths chosen by the desktop's asynchronous open picker.
        #[cfg(not(target_arch = "wasm32"))]
        self.take_picked_paths(ctx);
        // Files from the async picker or browser drops.
        let mut arrived: Vec<(String, Vec<u8>)> = match &self.services.inbox {
            Some(inbox) => std::mem::take(&mut *inbox.lock().unwrap_or_else(|e| e.into_inner())),
            None => Vec::new(),
        };
        // While the save prompt asks about replacing this project, the rest aren't opened into
        // the project about to be replaced: they're said, as held desktop drops are.
        // A project first, so the data that arrived with it goes into that project, not the one
        // it replaces, as for desktop drops.
        arrived.sort_by_key(|(name, _)| !replaces_project(name));
        // A picker waiting for its file (Import QGIS Style, a colour ramp, …) takes the batch's
        // files as they come, a `.qml` included: nothing is paired then.
        let styles = if self.ui.pending_open.is_some() { Default::default() } else { pair_picked_styles(&mut arrived) };
        // The base names whose style went with their file, or was held with it.
        let mut styled = std::collections::HashSet::new();
        let mut held = 0usize;
        for (name, bytes) in arrived {
            let base = std::path::Path::new(&name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .filter(|_| !name.starts_with('\u{1}') && adds_layers(&name));
            let style = base.as_ref().and_then(|base| styles.get(base));
            // A picker closed without a choice opens nothing, and still ends its request.
            let cancelled = name.starts_with('\u{1}') && name.ends_with(':');
            if saveprompt::waiting(self) && !cancelled {
                // A held drawing's request ends too, so it doesn't count toward the requests
                // still waiting for a file.
                if let Some(id) = name.strip_prefix(DXF_PICK).and_then(|p| p.split_once(':')).and_then(|(id, _)| id.parse::<u64>().ok()) {
                    self.ui.pending_dxf.remove(&id);
                }
                // So does an Add Delimited Text answer's request (its options aren't left for a
                // later, unrelated file), and a plain file's (its command isn't). The other held
                // kinds keep theirs: SCRIPT, SHAPEFILE, MARKER, ASSISTANT, TOOL_FILE and SHORTCUT
                // answers end no request, `pending_shapefile` is read without being taken, and
                // marker ids are checked when an answer lands.
                if name.starts_with(DELIMITED_PICK) || delimited_request(&name).is_some_and(|(id, _)| id == self.ui.csv_request) {
                    self.ui.pending_csv = None;
                } else if !name.starts_with('\u{1}') {
                    self.ui.pending_open = None;
                }
                held += 1;
                // The style picked with it waits with it, counted as a file of its own.
                if let (Some(base), Some(_)) = (&base, style)
                    && styled.insert(base.clone())
                {
                    held += 1;
                }
                continue;
            }
            self.ui.style_with_next = style.cloned();
            let opened = self.open_picked(&name, &bytes);
            // Taken by the file's Add Data, which added it; left when the file opened a dialog
            // first (a drawing, Add Delimited Text) or failed to open.
            if self.ui.style_with_next.take().is_none()
                && opened.is_ok()
                && let Some(base) = &base
                && style.is_some()
            {
                styled.insert(base.clone());
            }
        }
        // A style that went with none of its files is said, not dropped.
        let mut unapplied: Vec<&String> = styles.iter().filter(|(base, _)| !styled.contains(*base)).map(|(_, (file, _))| file).collect();
        unapplied.sort();
        for file in unapplied {
            let text = crate::i18n::fmt(
                "The QGIS style {file} picked with its file wasn't applied: once its file's layer is added, apply it with Import QGIS Style",
                &[("file", file)],
            );
            self.session.notify(text, false);
        }
        if held == 1 {
            self.session.notify(tl!("Another file wasn't opened: open it again once you've answered about the unsaved changes."), false);
        } else if held > 1 {
            let text = crate::i18n::fmt(
                "{n} other files weren't opened: open them again once you've answered about the unsaved changes.",
                &[("n", &held.to_string())],
            );
            self.session.notify(text, false);
        }
        // A script file for the Script pane's Load…, opened with the context its undo needs; said,
        // not dropped, if something in the inbox started a run meanwhile.
        if let Some(script) = self.workflow.script_picked.take() {
            if analysispane::script_running(self) {
                self.session.notify(tl!("Wait for the run to finish").to_string(), true);
            } else {
                analysispane::open_script(self, ctx, script);
            }
        }
        // Files dropped on the desktop window arrive as paths. (The web shell reads browser drops
        // asynchronously and passes them through the inbox instead.)
        if !cfg!(target_arch = "wasm32") {
            let mut dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
            // A project first, so the data dropped with it goes into that project, not the one
            // it replaces. While the save prompt asks about replacing this one, the rest wait.
            dropped.sort_by_key(|f| !replaces_project(&f.path().display().to_string()));
            let mut held = 0usize;
            for f in dropped {
                let p = f.path().display().to_string();
                if p.is_empty() {
                    continue;
                }
                if saveprompt::waiting(self) {
                    held += 1;
                    continue;
                }
                if p.to_ascii_lowercase().ends_with(".rgplugin") {
                    match rustgis_engine::plugins::package::read_file(f.path()) {
                        Ok(bytes) => pluginsui::received(self, bytes, None),
                        Err(e) => self.session.notify(e, true),
                    }
                    continue;
                }
                // A project is read on its own thread; the files dropped with it wait for it and go
                // into it.
                let _ = layerchooser::add_file(self, &p);
                self.map.invalidate();
            }
            if held == 1 {
                self.session.notify(
                    tl!("Another dropped file wasn't opened: drop it again once you've answered about the unsaved changes."),
                    false,
                );
            } else if held > 1 {
                let text = crate::i18n::fmt(
                    "{n} other dropped files weren't opened: drop them again once you've answered about the unsaved changes.",
                    &[("n", &held.to_string())],
                );
                self.session.notify(text, false);
            }
        }
        if self.fonts_frames == 0 {
            self.add_cjk_fallback();
            self.add_symbol_fallback();
            self.installed_region = self.current_region();
            self.language_coverage = None;
            self.other_scripts_handled.clear();
            theme::install_fonts(ctx, &self.extra_fonts, self.installed_region);
            self.fonts_pending = true;
        }
        if self.cjk_roots_pending() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        } else if !self.cjk_roots_applied && self.cjk_roots_ready() {
            ctx.request_repaint();
        }
        // Switch the drawn language once its font can draw it; until then keep the previous one.
        let chosen = self.chosen_lang();
        if self.shown_lang != chosen {
            if self.can_draw(ctx, chosen) {
                self.shown_lang = chosen;
                self.map.invalidate();
            } else if self.fonts_pending {
                ctx.request_repaint();
            }
        }
        self.flush_cjk_scan_notice();
        widgets::let_go_on_panel_press(ctx);
        widgets::note_escape(ctx);
        if self.applied_theme.as_ref() != Some(&(self.ui.theme_name.clone(), self.ui.dark)) {
            let chosen = self.current_theme();
            theme::apply(ctx, &chosen.tokens, &chosen.metrics);
            self.applied_theme = Some((self.ui.theme_name.clone(), self.ui.dark));
            self.map.invalidate();
        }
        // egui's own zoom keys would change the zoom behind the Interface Scale menu.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        // The menu is the only control, so a zoom from anywhere else is put back the same frame.
        if (ctx.zoom_factor() - self.ui.interface_scale).abs() > 0.001 {
            ctx.set_zoom_factor(self.ui.interface_scale);
            self.map.invalidate();
        }
    }

    /// The Theme button's entry: the drawn name, or Follow the System where the platform reports one.
    pub fn theme_shown(&self, system_reports: bool) -> (bool, String) {
        let follows = self.ui.theme_name.is_empty() && self.ui.dark_follows_system && system_reports;
        let name = if follows {
            tl!("Follow the System").to_string()
        } else if let Some(drawn) = self.drawn() {
            // The drawn theme is named: a file that stopped loading is not.
            theme::label(&drawn.name)
        } else if self.ui.dark {
            theme::label("Dark")
        } else {
            theme::label("Light")
        };
        (follows, name)
    }

    /// A number that changes when the theme files are read again, for a caller that caches a look.
    pub fn theme_revision(&self) -> u64 {
        self.themes_revision
    }

    /// Draws the current workspace and processes toolbar actions once the interface fonts are ready.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let _diagnostics = self.session.diagnostics.enter();
        // See `logic`.
        rustgis_engine::render::on_the_interface_thread();
        let ctx = ui.ctx().clone();
        // The graphics card's error handler, on the first frame with a device, whatever it shows.
        mapview::handle_gpu_errors_once(self, &ctx);
        // Fonts installed by `logic` take effect on the next frame.
        if self.fonts_frames < 2 {
            self.fonts_frames += 1;
            ctx.request_repaint();
            self.end_hold_frame(&ctx);
            return;
        }
        i18n::set_current(self.lang());
        let t = theme::Tokens::get(&ctx);
        // Before the shortcuts and the panes: the text being typed in the Format pane is saved
        // while the window is behind another.
        graphicformat::follow_focus(self, &ctx);
        // Before the shortcuts and the fields: the row picked in a text field's menu, as its keys.
        fieldmenu::play(self, &ctx);
        // Before the shortcuts: a key acts on the pane this frame's press is in.
        inuse::follow(self, &ctx);
        chrome::shortcuts(self, &ctx);
        panes::follow_layer_filter(self);
        // A Zarr summary or point series, a trend, a workflow, an export, a read or a preview the
        // Layout Wizard left, running on its thread, lands whatever is in view, the File menu's
        // backstage too, so a project saved there holds it (all are looked at: `|`, not `||`), and
        // the frames go on while one runs so it's taken when it ends.
        #[cfg(not(target_arch = "wasm32"))]
        if holdwatch::step(
            self,
            || tl_raw!("background results landed"),
            |app| {
                // Every landing of the frame: a step one makes is not a step made after a Move Scan still waiting.
                let before = app.session.undo_height();
                let more = workspacepanes::land_summary(app)
                    | workspacepanes::land_series(app)
                    | analysispane::land_trend(app)
                    | analysispane::land_job(app)
                    | exportjob::land(app)
                    | readjob::land(app)
                    | publicationwizard::land_left(app);
                readjob::follow_stack(app, before);
                more
            },
        ) {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        #[cfg(any(target_arch = "wasm32", test))]
        if surfaceui::follow(self) {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        dialogs::follow_point(self);
        // With the File menu's backstage open no view is drawn: once the card has run out of
        // memory, the map's GPU resources go now, not when the map is next shown. Every view
        // looks itself (`mapview::show`, after the status bar): looked at here first, a click on
        // the status bar's GPU switch in that frame would undo the switch to the CPU. The phone,
        // which has no such switch, looks here too.
        if self.ui.backstage || self.chrome.is_some() {
            mapview::leave_gpu_if_out_of_memory(self);
        }
        if self.ui.backstage {
            holdwatch::step(self, || tl_raw!("File menu"), |app| backstage::show(app, ui));
        } else if let Some(chrome) = self.chrome {
            holdwatch::step(self, || tl_raw!("phone interface"), |app| chrome(app, ui));
        } else {
            holdwatch::step(
                self,
                || tl_raw!("title bar, ribbon and status bar"),
                |app| {
                    chrome::header(app, ui);
                    ribbon::show(app, ui);
                    chrome::status_bar(app, ui);
                },
            );
            holdwatch::step(self, || tl_raw!("left and right panes"), |app| panes::show(app, ui));
            holdwatch::step(self, || tl_raw!("attribute table"), |app| table::show(app, ui));
            holdwatch::step(self, || tl_raw!("time bar"), |app| timebar::show(app, ui));
            let view: fn() -> &'static str = if self.mb.shown() {
                || tl_raw!("Model Designer")
            } else if self.session.active_layout.is_some() && !layoutview::detached(self) {
                || tl_raw!("layout page")
            } else if self.ws.catalog_view {
                || tl_raw!("catalog view")
            } else {
                || tl_raw!("map view")
            };
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.canvas)).show(ui, |ui| {
                holdwatch::step(self, view, |app| mapview::show(app, ui));
            });
        }
        // Text typed into a text graphic's field the Format pane no longer shows.
        graphicformat::save_draft(self);
        holdwatch::step(self, || tl_raw!("dialogs"), |app| dialogs::show(app, &ctx));
        // The Custom formula dialog of a STAC card: its own window, open while its listing is.
        #[cfg(not(target_arch = "wasm32"))]
        stacformula::dialog(self, &ctx);
        layerchooser::show(self, &ctx);
        labelweights::show(self, &ctx);
        if !scriptwindow::owns_details(self, &ctx) {
            analysispane::script_details(self, &ctx);
        }
        scriptwindow::show(self, &ctx);
        holdwatch::step(self, || tl_raw!("attribute table window"), |app| table::show_window(app, &ctx));
        holdwatch::step(self, || tl_raw!("layout window"), |app| layoutview::show_window(app, &ctx));
        holdwatch::step(self, || tl_raw!("pane windows"), |app| panewindow::show(app, &ctx));
        holdwatch::step(self, || tl_raw!("split map window"), |app| splitwindow::show(app, &ctx));
        // After every place the Layer Properties pane is drawn, its window included: a count no
        // pane drew this frame is dropped.
        if self.definition_query_count.as_ref().is_some_and(|(pass, _)| *pass != ctx.cumulative_pass_nr()) {
            self.definition_query_count = None;
        }
        // Text typed into a layout element's field the Format pane no longer shows: after the
        // layout's window, which draws that pane beside the sheet while the layout is in it.
        layoutview::save_drafts(self);
        layoutview::release(self, &ctx);
        reportpane::release(self, &ctx);
        workspacepanes::end_frame(self, &ctx);
        detach::end_frame(self, &ctx);
        mapview::confirm_delete(self, &ctx);
        analysispane::confirm_georeference(self, &ctx);
        analysispane::confirm_georef_crs(self, &ctx);
        analysispane::confirm_georef_load(self, &ctx);
        autosave::offer(self, &ctx);
        saveprompt::show(self, &ctx);
        #[cfg(not(target_arch = "wasm32"))]
        if self.watch_files {
            diskwatch::show(self, &ctx);
        }
        pluginsui::show(self, &ctx);
        extensionsui::show(self, &ctx);
        plugindialog::show(self, &ctx);
        update::show(self, &ctx);
        showme::tick(self, &ctx);
        chrome::command_search(self, &ctx);
        shortcutui::show(self, &ctx);
        chrome::about(self, &ctx);
        problemreport::show(self, &ctx);
        #[cfg(not(target_arch = "wasm32"))]
        {
            agentthreads::windows(self, &ctx);
            connectui::approval_window(self, &ctx);
        }
        // The keys that follow a click of this frame, now that the panes have taken it and the
        // dialogs it opened are up. Before the notices, which a key that can't run adds to.
        chrome::late_keys(self, &ctx);
        chrome::notices(self, &ctx);
        // After every field is drawn: one right-clicked opens its menu.
        fieldmenu::show(self, &ctx);
        if let Some(text) = self.ui.copy_out.take() {
            ctx.copy_text(text);
        }
        if let Some(img) = self.ui.copy_image.take() {
            ctx.copy_image(img);
        }
        if let Some(url) = self.ui.open_url.take() {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
        let title = format!("{}{} - RustGIS", self.session.project.name, if self.session.dirty() { " •" } else { "" });
        if title != self.sent_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.sent_title = title;
        }
        pluginstart::frame_drawn(self, &ctx);
        // Cancel, save prompts and any project changes from UI controls take effect first.
        chrome::advance_history_jump(self, &ctx);
        // Capture and photo attachment land during UI handling. Submit a due checkpoint
        // in the same frame, after those edits.
        if self.autosave.phone {
            autosave::tick(self, &ctx);
        }
        // Missing text first drawn this frame needs a next logic pass even without input.
        // Handled requests (or CJK misses waiting on an in-flight Linux folder scan) wait for
        // their result instead of keeping an idle window repainting every frame; if a scan
        // started (or completed) during `ui`, schedule the poll or immediate reconciliation.
        if self.cjk_roots_pending() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        } else if !self.cjk_roots_applied && self.cjk_roots_ready() {
            ctx.request_repaint();
        }
        if (!self.cjk_scan_in_flight()
            && rustgis_engine::render::fonts::peek_missing_cjk().iter().any(|s| !self.cjk_scripts_handled.contains(s)))
            || rustgis_engine::render::fonts::peek_missing_text()
                .iter()
                .any(|(s, _)| !matches!(s, rustgis_engine::render::fonts::ScriptFont::Cjk(_)) && !self.other_scripts_handled.contains(s))
        {
            ctx.request_repaint();
        }
        // What a save during `ui` left to save (the data sources, other settings) is tried again
        // on a later frame, which an idle window wouldn't otherwise draw.
        sourcespane::wake_after_ui(self, &ctx);
        shortcutui::wake_after_ui(self, &ctx);
        // egui times clicks by the frame they arrive in: at a slow frame rate the two clicks of a
        // double-click land too far apart for its default delay (#1321). It reads the delay when
        // the next frame begins, before that frame's `logic`, so it's set here, from this frame's
        // work so far (a map drawn on the CPU) and from egui's `stable_dt`. That is the last
        // frame's real length only when the frame before it asked for an immediate repaint, and
        // egui's `predicted_dt` otherwise, so a frame slow only in painting can go unseen.
        if let Some(start) = self.frame_start.take() {
            let dt = ctx.input(|i| i.stable_dt).max(start.elapsed().as_secs_f32());
            ctx.options_mut(|o| o.input_options.max_double_click_delay = double_click_delay(dt));
        }
        self.end_hold_frame(&ctx);
    }

    /// The last pass of the frame: what held the thread through it, if that was too long.
    fn end_hold_frame(&mut self, ctx: &egui::Context) {
        if self.holds.on()
            && !ctx.will_discard()
            && let Some(text) = self.holds.end_frame(web_time::Instant::now())
        {
            self.say_hold(&text);
        }
    }
}

/// The file name at the end of a project's web address, when it names a project or a project
/// package; the project is then opened as that file would be.
fn project_file_name(url: &str) -> Option<&str> {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("");
    (rustgis_engine::project::opens_as_project(last) || rustgis_engine::map::geolibre::is_project_file(last)).then_some(last)
}

/// The longest gap between the two clicks of a double-click, in seconds, for frames `dt` seconds
/// long. egui times a click by the frame it arrives in, so a gap of 0.3 s can be measured as up to
/// two frames more. At least 0.5 s, the Windows default; at most 1.2 s, so two separate clicks
/// still read as two.
fn double_click_delay(dt: f32) -> f64 {
    (0.3 + 2.0 * f64::from(dt)).clamp(0.5, 1.2)
}

/// Names a script without guessing a data string's language from the current UI preference.
fn fallback_script_name(script: rustgis_engine::render::fonts::ScriptFont) -> &'static str {
    use rustgis_engine::render::fonts::ScriptFont;
    match script {
        ScriptFont::Latin => tl!("Latin"),
        ScriptFont::Arabic => tl!("Arabic script"),
        ScriptFont::Bengali => tl!("Bengali"),
        ScriptFont::Lao => tl!("Lao"),
        ScriptFont::Cjk(region) => RustGisApp::cjk_language(region).english(),
    }
}

/// Missing reports can be one frame old. Recheck the small bounded sample against the active
/// UI and export stacks before downloading another face or announcing a terminal coverage gap.
fn text_still_missing(ctx: &egui::Context, chars: &[char]) -> bool {
    let ui_missing = ctx.fonts_mut(|fonts| {
        [egui::FontFamily::Proportional, egui::FontFamily::Name("semibold".into()), egui::FontFamily::Monospace].into_iter().any(|family| {
            // Before the first theme install a standalone host need not define semibold yet.
            if !fonts.definitions().families.contains_key(&family) {
                return false;
            }
            let font = egui::FontId::new(14.0, family);
            chars.iter().any(|c| !fonts.has_glyph(&font, *c))
        })
    });
    ui_missing || chars.iter().any(|c| !rustgis_engine::render::covers_quietly(&c.to_string(), false))
}

/// Validates the requested script against the shipped catalogs, not just one representative
/// character. Latin letters belonging to the base UI face aren't required in script-only fonts.
fn valid_script_download(bytes: &[u8], script: rustgis_engine::render::fonts::ScriptFont) -> bool {
    use rustgis_engine::render::fonts::{self, ScriptFont};
    if bytes.len() > fonts::MAX_FONT_BYTES || !fonts::draws_script(bytes, 0, script) {
        return false;
    }
    let chars = i18n::Lang::all()
        .filter(|lang| RustGisApp::script_region(lang.script()) == Some(script))
        .flat_map(|lang| lang.letters().iter().copied())
        .filter(|c| match script {
            ScriptFont::Cjk(_) => fonts::CjkScript::of(*c).is_some(),
            _ => ScriptFont::of(*c) == Some(script),
        });
    fonts::has_characters(bytes, 0, chars)
}

/// The CJK faces to download for the scripts the renderer had no face for: a Korean face for
/// Hangul, a Japanese one for kana, `han`'s for ideographs. A region already downloaded, asked
/// for or failed (`asked`) isn't asked for again, nor twice.
fn cjk_downloads(
    missing: &[rustgis_engine::render::fonts::CjkScript],
    han: rustgis_engine::render::fonts::CjkRegion,
    asked: impl Fn(rustgis_engine::render::fonts::CjkRegion) -> bool,
) -> Vec<rustgis_engine::render::fonts::CjkRegion> {
    use rustgis_engine::render::fonts::{CjkRegion, CjkScript};
    let mut wanted = Vec::new();
    for script in missing {
        let region = match script {
            CjkScript::Han => han,
            CjkScript::Kana => CjkRegion::Japanese,
            CjkScript::Hangul => CjkRegion::Korean,
        };
        if !asked(region) && !wanted.contains(&region) {
            wanted.push(region);
        }
    }
    wanted
}

/// Moves the extra face for `region` ahead of the others, the rest kept in order.
fn put_first(
    fonts: &mut Vec<(String, std::sync::Arc<egui::FontData>, Option<rustgis_engine::render::fonts::ScriptFont>)>,
    region: rustgis_engine::render::fonts::ScriptFont,
) {
    if let Some(i) = fonts.iter().position(|(_, _, r)| *r == Some(region)) {
        let face = fonts.remove(i);
        fonts.insert(0, face);
    }
}

/// [`RustGisApp::han_region`] for the interface's script face `current` and the system's preferred
/// language `tags`.
fn han_region_for(
    current: Option<rustgis_engine::render::fonts::ScriptFont>,
    tags: impl IntoIterator<Item = String>,
) -> rustgis_engine::render::fonts::CjkRegion {
    use rustgis_engine::render::fonts::{CjkRegion, ScriptFont};
    let cjk = |s: Option<ScriptFont>| match s {
        Some(ScriptFont::Cjk(r)) => Some(r),
        _ => None,
    };
    cjk(current)
        .or_else(|| tags.into_iter().find_map(|tag| cjk(i18n::lang_from_tag(&tag).and_then(|l| RustGisApp::script_region(l.script())))))
        .unwrap_or(CjkRegion::SimplifiedChinese)
}

#[cfg(test)]
mod language_coverage_tests {
    use super::*;

    /// Runs the app's real completion hook: only it can change `shown_lang`, and a second frame
    /// exercises the steady state rather than only inspecting a helper's result.
    fn frame(app: &mut RustGisApp, ctx: &egui::Context) {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx()));
        output.textures_delta.clear();
    }

    /// Even on a machine with fonts installed, emulate a missing or failed face deterministically:
    /// the normal request cache prevents host discovery, and egui starts with its bundled fonts.
    fn without_script_font(code: &str) -> (RustGisApp, egui::Context) {
        let mut app = RustGisApp::with_sample();
        app.run("ui.language", json!({"code": code})).unwrap();
        let region = RustGisApp::script_region(app.chosen_lang().script());
        if let Some(region) = region {
            let name = format!("script-{region:?}");
            app.fonts_requested.push(name.clone());
            app.fonts_failed.push(name);
        }
        app.installed_region = region;
        app.fonts_frames = 1;
        let ctx = egui::Context::default();
        let mut defs = egui::FontDefinitions::default();
        let regular = defs.families.get(&egui::FontFamily::Proportional).unwrap().clone();
        defs.families.insert(egui::FontFamily::Name("semibold".into()), regular);
        ctx.set_fonts(defs);
        (app, ctx)
    }

    /// An embedding host may lay out its own text before the app installs its font families.
    /// That install is deferred by egui, so startup must wait without a notice or cached failure.
    #[test]
    fn a_saved_alphabetic_language_waits_for_deferred_font_families() {
        for defined_but_incomplete in [false, true] {
            let mut app = RustGisApp::with_sample();
            app.run("ui.language", json!({"code": "de"})).unwrap();
            let ctx = egui::Context::default();
            if defined_but_incomplete {
                let mut fonts = egui::FontDefinitions::default();
                fonts.font_data.insert(
                    "partial".into(),
                    std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../render/testdata/test-cff.otf"))),
                );
                fonts.families.insert(egui::FontFamily::Name("semibold".into()), vec!["partial".into()]);
                ctx.set_fonts(fonts);
            }
            let mark = app.session.notice_mark();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label("Host text before RustGIS");
                app.logic(ui.ctx());
            });
            output.textures_delta.clear();
            assert_eq!(app.lang(), i18n::Lang::EN, "wait until the new families become active");
            assert!(app.language_coverage.is_none(), "deferred families are not a coverage failure");
            assert!(!app.session.notices_since(mark).iter().any(|n| n.text.contains("can't display")));
            frame(&mut app, &ctx);
            assert_eq!(app.lang().code(), "de", "activate once the font families are defined");
        }
    }

    #[test]
    fn missing_fonts_keep_the_previous_language_and_say_why_once() {
        for code in ["zh", "zh-tw", "ja", "ko", "fa", "bn", "lo", "vi", "az"] {
            let (mut app, ctx) = without_script_font(code);
            let mark = app.session.notice_mark();
            frame(&mut app, &ctx);
            frame(&mut app, &ctx);
            assert_eq!(app.lang(), i18n::Lang::EN, "{code}: activated a language with missing glyphs");
            assert_eq!(app.chosen_lang().code(), code, "preserve the requested preference for retry");
            let notices = app.session.notices_since(mark);
            assert_eq!(notices.iter().filter(|n| n.text.contains("The available fonts can't display")).count(), 1, "{code}: {notices:?}");
            app.run("ui.language", json!({"code": "de"})).unwrap();
            frame(&mut app, &ctx);
            assert_eq!(app.lang().code(), "de", "a covered language still activates");
        }
    }

    /// A real English UI widget, rather than a direct missing-font helper call, must ask for
    /// both scripts. A child process pins the installed-font override without mutating global
    /// environment state in the test process or depending on fonts installed on the CI host.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn missing_widget_glyphs_request_fonts_and_report_the_data_script() {
        if std::env::var_os("RUSTGIS_WIDGET_FONT_TEST").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "language_coverage_tests::missing_widget_glyphs_request_fonts_and_report_the_data_script", "--nocapture"])
                .env("RUSTGIS_WIDGET_FONT_TEST", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return;
        }
        // Exercise the real theme install under the child's built-in-font override.
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx, &[], None);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().fonts_mut(|fonts| {
                for family in [egui::FontFamily::Proportional, egui::FontFamily::Name("semibold".into()), egui::FontFamily::Monospace] {
                    let font = egui::FontId::new(14.0, family);
                    for lang in i18n::Lang::all().filter(|lang| matches!(lang.script(), i18n::Script::Alphabetic)) {
                        for c in lang.letters() {
                            assert!(fonts.has_glyph(&font, *c), "{} {:?}: missing U+{:04X}", lang.code(), font.family, u32::from(*c));
                        }
                    }
                }
            });
        });
        output.textures_delta.clear();
        use rustgis_engine::render::fonts::{ScriptFont, script_font_url};
        let (mut app, ctx) = without_script_font("en");
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = asked.clone();
        app.services.fetch_font = Some(Box::new(move |url| sink.lock().unwrap().push(url.to_string())));
        let inbox = Inbox::default();
        app.services.font_inbox = Some(inbox.clone());
        let mark = app.session.notice_mark();
        for _ in 0..3 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.logic(ui.ctx());
                ui.label("অệ");
            });
            output.textures_delta.clear();
        }
        let bengali = script_font_url(ScriptFont::Bengali).unwrap();
        let latin = script_font_url(ScriptFont::Latin).unwrap();
        let urls = asked.lock().unwrap().clone();
        assert_eq!(urls.iter().filter(|url| *url == bengali).count(), 1, "Bengali widget did not ask once: {urls:?}");
        assert_eq!(urls.iter().filter(|url| *url == latin).count(), 1, "Vietnamese widget did not ask once: {urls:?}");
        assert_eq!(app.lang(), i18n::Lang::EN);
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.text.contains("Downloading a fallback font")).count(), 2);
        let failure = app.session.notice_mark();
        inbox.lock().unwrap().push((latin.into(), Vec::new()));
        frame(&mut app, &ctx);
        let notices = app.session.notices_since(failure);
        assert!(notices.iter().any(|n| n.text.contains("Couldn't download or validate the font for the Latin text")), "{notices:?}");
        assert!(!notices.iter().any(|n| n.text.contains("Azerbaijani")), "a data string is not an Azerbaijani UI request");
        app.run("ui.language", json!({"code": "en"})).unwrap();
        assert_eq!(asked.lock().unwrap().iter().filter(|url| *url == latin).count(), 2, "retry includes non-CJK data fonts");
    }

    #[test]
    fn data_download_retry_is_not_blocked_by_a_partial_installed_face() {
        use rustgis_engine::render::fonts::{ScriptFont, script_font_url};
        let (mut app, ctx) = without_script_font("en");
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = asked.clone();
        app.services.fetch_font = Some(Box::new(move |url| sink.lock().unwrap().push(url.to_string())));
        app.extra_fonts.push((
            "installed-latin".into(),
            std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../render/testdata/test-fallback.otf"))),
            Some(ScriptFont::Latin),
        ));
        app.fonts_for_data.push(ScriptFont::Latin);
        app.fonts_failed.push("script-Latin".into());
        app.fonts_requested.push("download-Latin".into());
        app.run("ui.language", json!({"code": "vi"})).unwrap();
        assert_eq!(*asked.lock().unwrap(), vec![script_font_url(ScriptFont::Latin).unwrap().to_string()]);
        assert!(app.fonts_failed.is_empty());
        app.installed_region = Some(ScriptFont::Latin);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(!app.can_draw(ui.ctx(), app.chosen_lang()), "wait for the retried font");
        });
        output.textures_delta.clear();
        assert_eq!(asked.lock().unwrap().len(), 1, "language activation must reuse the data retry");
    }

    /// Selecting a language while a data fallback is still in flight must reuse that request.
    #[test]
    fn choosing_a_language_keeps_a_partial_face_download_in_flight() {
        use rustgis_engine::render::fonts::ScriptFont;
        let (mut app, ctx) = without_script_font("en");
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = asked.clone();
        app.services.fetch_font = Some(Box::new(move |url| sink.lock().unwrap().push(url.to_string())));
        app.extra_fonts.push((
            "installed-latin".into(),
            std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../render/testdata/test-fallback.otf"))),
            Some(ScriptFont::Latin),
        ));
        app.fonts_for_data.push(ScriptFont::Latin);
        app.fonts_requested.push("download-Latin".into());
        app.installed_region = Some(ScriptFont::Latin);
        app.run("ui.language", json!({"code": "vi"})).unwrap();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(!app.can_draw(ui.ctx(), app.chosen_lang()));
        });
        output.textures_delta.clear();
        assert!(asked.lock().unwrap().is_empty(), "the existing request must not start again");
    }

    /// Exercise the real end-of-UI wake after a widget first records non-CJK missing text.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn missing_script_text_wakes_the_next_frame_once() {
        if crate::isolate_account_test("language_coverage_tests::missing_script_text_wakes_the_next_frame_once") {
            return;
        }
        let (mut app, ctx) = without_script_font("en");
        app.fonts_frames = 2;
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0))),
            ..Default::default()
        };
        let wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sink = wakes.clone();
        ctx.set_repaint_observer(move |request| {
            if request.delay.is_zero() {
                sink.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        app.label_fonts_indexed = true;
        app.chrome = Some(|_, _| {});
        app.services.fetch_font = Some(Box::new(|_| {}));
        for _ in 0..8 {
            let mut output = ctx.run_ui(input(), |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            output.textures_delta.clear();
        }
        let mut output = ctx.run_ui(input(), |ui| {
            app.logic(ui.ctx());
            wakes.store(0, std::sync::atomic::Ordering::SeqCst);
            app.ui(ui);
            assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 0, "the UI must add no immediate wake before the missing text");
        });
        output.textures_delta.clear();
        let mut output = ctx.run_ui(input(), |ui| {
            app.logic(ui.ctx());
            ui.label("অ");
            wakes.store(0, std::sync::atomic::Ordering::SeqCst);
            app.ui(ui);
            assert!(wakes.load(std::sync::atomic::Ordering::SeqCst) > 0, "the new missing script must wake font loading");
        });
        output.textures_delta.clear();
        let mut output = ctx.run_ui(input(), |ui| {
            app.logic(ui.ctx());
            ui.label("অ");
            app.ui(ui);
        });
        output.textures_delta.clear();
        let mut output = ctx.run_ui(input(), |ui| {
            app.logic(ui.ctx());
            ui.label("অ");
            // A download notice has its own toast animation, independent of font scheduling.
            app.map.notices_seen = app.session.notice_mark();
            app.map.toasts.clear();
            wakes.store(0, std::sync::atomic::Ordering::SeqCst);
            app.ui(ui);
            assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 0, "a handled request must not keep the interface busy");
        });
        output.textures_delta.clear();
    }

    /// Reports survive a queued native-face install; readable text needs no redundant download.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn queued_fonts_preserve_reports_until_their_installation() {
        if crate::isolate_account_test("language_coverage_tests::queued_fonts_preserve_reports_until_their_installation") {
            return;
        }
        use rustgis_engine::render::fonts::{self, CjkRegion, CjkScript, ScriptFont};
        let (mut app, ctx) = without_script_font("en");
        app.fonts_frames = 2;
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = asked.clone();
        app.services.fetch_font = Some(Box::new(move |url| sink.lock().unwrap().push(url.to_string())));
        let bytes = include_bytes!("../../render/testdata/test-fallback.otf");
        let face = std::sync::Arc::new(egui::FontData::from_static(bytes));
        for script in [ScriptFont::Bengali, ScriptFont::Cjk(CjkRegion::Japanese)] {
            app.extra_fonts.push((format!("native-{script:?}"), face.clone(), Some(script)));
        }
        app.fonts_dirty = true;
        // Reports from a preceding widget frame, before these native faces became active.
        fonts::note_missing_script('অ');
        fonts::note_missing_script('あ');
        frame(&mut app, &ctx);
        assert!(asked.lock().unwrap().is_empty(), "queued native faces must be tried before downloading");
        assert!(fonts::peek_missing_text().iter().any(|(script, chars)| *script == ScriptFont::Bengali && chars.contains(&'অ')));
        assert!(fonts::peek_missing_cjk().contains(&CjkScript::Kana));
        // The renderer uses the same original face bytes, as it does with an installed font.
        for script in [ScriptFont::Bengali, ScriptFont::Cjk(CjkRegion::Japanese)] {
            fonts::add_downloaded_script_font(script, bytes.to_vec()).unwrap();
        }
        frame(&mut app, &ctx);
        assert!(asked.lock().unwrap().is_empty(), "the active native faces cover the reported characters");
        assert!(fonts::peek_missing_text().is_empty());
        assert!(fonts::peek_missing_cjk().is_empty());
    }

    /// Missing data in the same script must not block a catalog the active fonts already cover.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn data_downloads_do_not_block_a_covered_interface_in_the_same_script() {
        if crate::isolate_account_test("language_coverage_tests::data_downloads_do_not_block_a_covered_interface_in_the_same_script") {
            return;
        }
        use rustgis_engine::render::fonts::{ScriptFont, script_font_url};
        let (mut app, ctx) = without_script_font("az");
        app.fonts_frames = 2;
        app.fonts_failed.clear();
        app.extra_fonts.push((
            "script-Latin".into(),
            std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../render/testdata/test-latin-catalog.otf"))),
            Some(ScriptFont::Latin),
        ));
        theme::install_fonts(&ctx, &app.extra_fonts, Some(ScriptFont::Latin));
        app.fonts_for_data.push(ScriptFont::Latin);
        app.fonts_requested.push("download-Latin".into());
        app.services.fetch_font = Some(Box::new(|_| {}));
        let inbox = Inbox::default();
        app.services.font_inbox = Some(inbox.clone());
        frame(&mut app, &ctx);
        assert_eq!(app.lang().code(), "az", "data-only downloads must not delay a readable interface");
        let mark = app.session.notice_mark();
        inbox.lock().unwrap().push((script_font_url(ScriptFont::Latin).unwrap().into(), Vec::new()));
        frame(&mut app, &ctx);
        let notices = app.session.notices_since(mark);
        assert!(notices.iter().any(|n| n.error && n.text.contains(fallback_script_name(ScriptFont::Latin))), "{notices:?}");
        assert!(!notices.iter().any(|n| n.text.contains("Azerbaijani")), "{notices:?}");
        assert_eq!(app.lang().code(), "az");
    }

    /// A complete font delivered through the real inbox must release the activation guard.
    /// The isolated process keeps its permanent downloaded-font slot out of other tests.
    #[test]
    fn a_complete_download_activates_the_requested_language() {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::isolate_account_test("language_coverage_tests::a_complete_download_activates_the_requested_language") {
            return;
        }
        let (mut app, ctx) = without_script_font("vi");
        let inbox = Inbox::default();
        app.services.font_inbox = Some(inbox.clone());
        frame(&mut app, &ctx);
        assert_eq!(app.lang(), i18n::Lang::EN, "missing letters must keep the readable language");
        let bytes = include_bytes!("../../render/testdata/test-latin-catalog.otf");
        let url = rustgis_engine::render::fonts::script_font_url(rustgis_engine::render::fonts::ScriptFont::Latin).unwrap();
        inbox.lock().unwrap().push((url.into(), bytes.to_vec()));
        for _ in 0..3 {
            frame(&mut app, &ctx);
        }
        assert_eq!(app.lang().code(), "vi", "the admitted font must activate Vietnamese");
        app.run("ui.language", json!({"code": "az"})).unwrap();
        for _ in 0..3 {
            frame(&mut app, &ctx);
        }
        assert_eq!(app.lang().code(), "az", "the same complete fallback supports Azerbaijani");
    }

    #[test]
    fn a_download_must_cover_its_catalog_not_just_the_probe_character() {
        let bytes = include_bytes!("../../render/testdata/test-fallback.otf");
        for script in rustgis_engine::render::fonts::ScriptFont::ALL {
            assert!(rustgis_engine::render::fonts::draws_script(bytes, 0, script), "fixture should draw the probe for {script:?}");
            assert!(!super::valid_script_download(bytes, script), "{script:?}: a partial font must not fill the permanent slot/cache");
        }
    }

    #[test]
    fn wrong_script_downloads_are_rejected_and_the_language_can_be_retried() {
        let (mut app, ctx) = without_script_font("bn");
        let inbox = Inbox::default();
        app.services.font_inbox = Some(inbox.clone());
        let url = rustgis_engine::render::fonts::script_font_url(rustgis_engine::render::fonts::ScriptFont::Bengali).unwrap();
        let face = egui::FontDefinitions::default().font_data.get("Ubuntu-Light").unwrap().font.as_ref().as_ref().to_vec();
        inbox.lock().unwrap().push((url.into(), face));
        frame(&mut app, &ctx);
        assert_eq!(app.lang(), i18n::Lang::EN);
        assert!(!app.extra_fonts.iter().any(|(name, _, _)| name.starts_with("web-")), "never install a wrong-script font");
        assert!(app.fonts_failed.contains(&"script-Bengali".to_string()));
        app.run("ui.language", json!({"code": "bn"})).unwrap();
        assert!(app.fonts_failed.is_empty(), "explicit retry clears the failure");
        assert!(!app.fonts_requested.contains(&"script-Bengali".to_string()), "failed request must not suppress the retry");
    }

    #[test]
    fn a_region_tag_is_not_proof_that_its_font_draws_the_catalog() {
        let (mut app, ctx) = without_script_font("fa");
        app.extra_fonts.push((
            "wrong-face".into(),
            egui::FontDefinitions::default().font_data.get("Ubuntu-Light").unwrap().clone(),
            Some(rustgis_engine::render::fonts::ScriptFont::Arabic),
        ));
        // Preserve the deterministic bundled stack rather than the host's system UI font.
        app.fonts_dirty = false;
        frame(&mut app, &ctx);
        frame(&mut app, &ctx);
        assert_eq!(app.lang(), i18n::Lang::EN, "a valid font with no Persian must not activate Persian");
    }

    #[test]
    fn cjk_scan_notice_waits_for_selected_language_before_emitting() {
        use rustgis_engine::render::fonts::CjkRootScanSummary;

        let mut app = RustGisApp::with_sample();
        assert!(rustgis_engine::ui_owns_cjk_scan_notice(), "UI shell claims process-wide ownership of the CJK scan notice");
        app.run("ui.language", json!({"code": "de"})).unwrap();
        app.pending_cjk_scan_notice = Some(CjkRootScanSummary {
            truncated_dirs: 2,
            unreadable_dirs: 0,
            entry_errors: 1,
            thread_spawn_failed: false,
            sample_path: Some(std::path::PathBuf::from("/run/host/fonts")),
        });
        let ctx = egui::Context::default();
        let mark = app.session.notice_mark();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.label("Host text before RustGIS");
            app.logic(ui.ctx());
        });
        output.textures_delta.clear();
        assert_eq!(app.lang(), i18n::Lang::EN);
        assert!(app.pending_cjk_scan_notice.is_some(), "retain summary until shown_lang switches");
        assert!(
            !app.session.notices_since(mark).iter().any(|n| n.text.contains("/run/host/fonts")),
            "must not emit scan notice before shown_lang settles"
        );

        frame(&mut app, &ctx);
        assert_eq!(app.lang().code(), "de");
        assert!(app.pending_cjk_scan_notice.is_none());
        let matching: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.text.contains("/run/host/fonts")).collect();
        assert_eq!(matching.len(), 1, "{matching:?}");

        // If the chosen language cannot be drawn, flush the pending notice once coverage fails.
        let (mut missing_app, missing_ctx) = without_script_font("ja");
        missing_app.pending_cjk_scan_notice = Some(CjkRootScanSummary {
            truncated_dirs: 0,
            unreadable_dirs: 1,
            entry_errors: 0,
            thread_spawn_failed: false,
            sample_path: Some(std::path::PathBuf::from("/run/host/user-fonts")),
        });
        let missing_mark = missing_app.session.notice_mark();
        frame(&mut missing_app, &missing_ctx);
        assert_eq!(missing_app.lang(), i18n::Lang::EN);
        assert!(missing_app.pending_cjk_scan_notice.is_none(), "summary must flush once chosen language fails coverage");
        assert!(
            missing_app.session.notices_since(missing_mark).iter().any(|n| n.text.contains("/run/host/user-fonts")),
            "{:?}",
            missing_app.session.notices_since(missing_mark)
        );
    }

    #[test]
    fn cjk_language_waits_for_async_cjk_root_scan_before_reporting_unavailable() {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::isolate_account_test("language_coverage_tests::cjk_language_waits_for_async_cjk_root_scan_before_reporting_unavailable") {
            return;
        }
        let (mut app, ctx) = without_script_font("ja");
        // Keep `fonts_requested` populated so host macOS/Windows fonts are not pulled in, while
        // clearing `fonts_failed` so `can_draw` behaves as an in-flight Linux CJK scan.
        app.fonts_failed.clear();
        app.cjk_roots_applied = false;
        app.test_cjk_roots_state = Some((true, false));
        let mark = app.session.notice_mark();

        frame(&mut app, &ctx);
        assert_eq!(app.lang(), i18n::Lang::EN);
        assert!(app.language_coverage.is_none(), "must not cache failure while CJK root scan is pending");
        assert!(!app.cjk_roots_applied);
        assert!(
            !app.session.notices_since(mark).iter().any(|n| n.text.contains("can't display")),
            "must not emit missing-font notice before CJK root scan finishes: {:?}",
            app.session.notices_since(mark)
        );

        // Once the background scan finishes with no Japanese font found, coverage is evaluated
        // and the unavailability notice is emitted once.
        app.test_cjk_roots_state = Some((false, true));
        frame(&mut app, &ctx);
        assert!(app.cjk_roots_applied);
        assert_eq!(app.lang(), i18n::Lang::EN);
        assert_eq!(app.language_coverage, Some((app.chosen_lang(), false)));
        let unavailable: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.text.contains("can't display")).collect();
        assert_eq!(unavailable.len(), 1, "{unavailable:?}");

        // While a scan is pending, data-CJK downloads are also deferred even when fetch_font is set.
        let (mut dl_app, dl_ctx) = without_script_font("en");
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = asked.clone();
        dl_app.services.fetch_font = Some(Box::new(move |url| sink.lock().unwrap().push(url.to_string())));
        dl_app.cjk_roots_applied = false;
        dl_app.test_cjk_roots_state = Some((true, false));
        rustgis_engine::render::fonts::note_missing_cjk('か');
        let mut output = dl_ctx.run_ui(egui::RawInput::default(), |ui| dl_app.ensure_data_cjk_font(ui.ctx()));
        output.textures_delta.clear();
        assert!(asked.lock().unwrap().is_empty(), "must not start font download while CJK folder scan is in flight");

        // A scan started during `ui` (after `logic` already ran) must still schedule a delayed
        // repaint poll without busy-spinning, and completing during `ui` must wake immediately.
        let immediate = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let delayed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (imm_sink, del_sink) = (immediate.clone(), delayed.clone());
        dl_ctx.set_repaint_observer(move |req| {
            if req.delay.is_zero() {
                imm_sink.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            } else if req.delay <= std::time::Duration::from_millis(50) {
                del_sink.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        dl_app.fonts_frames = 2;
        dl_app.label_fonts_indexed = true;
        dl_app.chrome = Some(|_, _| {});
        dl_app.test_cjk_roots_state = Some((false, false));
        let _ = rustgis_engine::render::fonts::take_missing_cjk();
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 240.0))),
            ..Default::default()
        };
        for _ in 0..8 {
            let mut output = dl_ctx.run_ui(raw_input.clone(), |ui| {
                dl_app.logic(ui.ctx());
                dl_app.ui(ui);
            });
            output.textures_delta.clear();
        }
        dl_app.cjk_roots_applied = false;
        dl_app.test_cjk_roots_state = Some((true, false));
        rustgis_engine::render::fonts::note_missing_cjk('か');
        let mut output = dl_ctx.run_ui(raw_input.clone(), |ui| {
            immediate.store(0, std::sync::atomic::Ordering::SeqCst);
            delayed.store(0, std::sync::atomic::Ordering::SeqCst);
            dl_app.ui(ui);
        });
        output.textures_delta.clear();
        assert_eq!(immediate.load(std::sync::atomic::Ordering::SeqCst), 0, "in-flight scan must not busy-spin immediate repaints");
        assert!(delayed.load(std::sync::atomic::Ordering::SeqCst) > 0, "in-flight scan must schedule a delayed poll at end of ui");

        dl_app.test_cjk_roots_state = Some((false, true));
        let mut output = dl_ctx.run_ui(raw_input, |ui| {
            immediate.store(0, std::sync::atomic::Ordering::SeqCst);
            dl_app.ui(ui);
        });
        output.textures_delta.clear();
        assert!(immediate.load(std::sync::atomic::Ordering::SeqCst) > 0, "completed scan during ui must wake immediately");

        // Drain missing CJK bit cleanly so other tests start clean.
        let _ = rustgis_engine::render::fonts::take_missing_cjk();
    }
}

#[cfg(test)]
mod cjk_download_tests {
    /// Initializes the font stack before a poll can recheck actual missing characters.
    fn poll_cjk(app: &mut super::RustGisApp) {
        // Download tests emulate a browser/environment with no Linux CJK folder scan in flight.
        app.test_cjk_roots_state = Some((false, false));
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.ensure_data_cjk_font(ui.ctx()));
        output.textures_delta.clear();
    }

    use rustgis_engine::render::fonts::{CjkRegion, CjkScript};

    /// The map's ideographs take the interface's CJK region, else that of the first CJK language
    /// the browser prefers (a Taiwanese browser under an English interface gets Traditional
    /// Chinese, whatever other faces kana or Hangul bring), else Simplified Chinese.
    #[test]
    fn ideographs_follow_the_interface_then_the_browser() {
        use CjkRegion::{Japanese as Jp, SimplifiedChinese as Sc, TraditionalChinese as Tc};
        use rustgis_engine::render::fonts::ScriptFont;
        let tags = |t: &[&str]| t.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(super::han_region_for(None, tags(&["en-US", "zh-TW", "ja-JP"])), Tc);
        assert_eq!(super::han_region_for(None, tags(&["en-US", "ja-JP", "zh-TW"])), Jp);
        assert_eq!(super::han_region_for(None, tags(&["en-US", "de"])), Sc);
        assert_eq!(super::han_region_for(Some(ScriptFont::Cjk(Jp)), tags(&["zh-TW"])), Jp);
        assert_eq!(super::han_region_for(Some(ScriptFont::Arabic), tags(&["zh-TW"])), Tc);
    }

    /// Each script missing asks for its region's face once; ideographs for the region given, and
    /// nothing for a region already downloaded, asked for or failed.
    #[test]
    fn missing_scripts_ask_for_their_regions_once() {
        use CjkRegion::{Japanese as Jp, Korean as Kr, SimplifiedChinese as Sc, TraditionalChinese as Tc};
        let none = |_| false;
        assert_eq!(super::cjk_downloads(&[], Tc, none), vec![]);
        assert_eq!(super::cjk_downloads(&[CjkScript::Han], Tc, none), vec![Tc]);
        assert_eq!(super::cjk_downloads(&[CjkScript::Han], Sc, none), vec![Sc]);
        assert_eq!(super::cjk_downloads(&[CjkScript::Han, CjkScript::Kana, CjkScript::Hangul], Tc, none), vec![Tc, Jp, Kr]);
        // Japanese ideographs and kana need one face.
        assert_eq!(super::cjk_downloads(&[CjkScript::Han, CjkScript::Kana], Jp, none), vec![Jp]);
        assert_eq!(super::cjk_downloads(&[CjkScript::Han, CjkScript::Hangul], Tc, |r| r == Tc), vec![Kr]);
    }

    /// Never silent: CJK text the renderer had no face for is said once a script where nothing can
    /// be downloaded, and in the browser once its face is asked for; with nothing missing, nothing
    /// is said. In a process of its own, as the noted scripts are process-wide.
    #[test]
    fn missing_cjk_text_is_said_once_a_script() {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::isolate_account_test("cjk_download_tests::missing_cjk_text_is_said_once_a_script") {
            return;
        }
        use rustgis_engine::render::fonts::{cjk_font_url, note_missing_cjk, take_missing_cjk};
        let mut app = crate::RustGisApp::with_sample();
        let _ = take_missing_cjk();
        let said = |app: &crate::RustGisApp, mark| app.session.notices_since(mark).len();
        let mark = app.session.notice_mark();
        poll_cjk(&mut app);
        assert_eq!(said(&app, mark), 0, "nothing missing, nothing said");
        note_missing_cjk('臺');
        note_missing_cjk('北');
        poll_cjk(&mut app);
        assert_eq!(said(&app, mark), 1, "{:?}", app.session.notices_since(mark));
        assert!(app.session.notices_since(mark)[0].text.contains("Chinese (Simplified) text"));
        note_missing_cjk('市');
        poll_cjk(&mut app);
        assert_eq!(said(&app, mark), 1, "once a script");
        note_missing_cjk('한');
        poll_cjk(&mut app);
        assert_eq!(said(&app, mark), 2);

        // In the browser the face is asked for, once, and that is said.
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = std::sync::Arc::clone(&asked);
        app.services.fetch_font = Some(Box::new(move |url: &str| sink.lock().unwrap().push(url.to_string())));
        let mark = app.session.notice_mark();
        for _ in 0..2 {
            note_missing_cjk('か');
            poll_cjk(&mut app);
        }
        assert_eq!(*asked.lock().unwrap(), vec![cjk_font_url(CjkRegion::Japanese).to_string()]);
        assert_eq!(said(&app, mark), 1, "{:?}", app.session.notices_since(mark));

        // Its face loaded, characters it still lacks are said once, and the face isn't asked for
        // again.
        let face = std::sync::Arc::new(egui::FontData::from_static(&[]));
        app.extra_fonts.push(("web-test".into(), face, Some(rustgis_engine::render::fonts::ScriptFont::Cjk(CjkRegion::Japanese))));
        let mark = app.session.notice_mark();
        for _ in 0..2 {
            note_missing_cjk('か');
            poll_cjk(&mut app);
        }
        assert_eq!(said(&app, mark), 1, "{:?}", app.session.notices_since(mark));
        assert_eq!(asked.lock().unwrap().len(), 1);

        // A face the map's text asked for that failed is asked for again when a language is
        // picked, the retry its failure notice offers, though nothing notes it again.
        note_missing_cjk('한');
        poll_cjk(&mut app);
        let korean = cjk_font_url(CjkRegion::Korean).to_string();
        assert_eq!(asked.lock().unwrap().last(), Some(&korean));
        let name = format!("script-{:?}", rustgis_engine::render::fonts::ScriptFont::Cjk(CjkRegion::Korean));
        app.fonts_requested.retain(|n| *n != name);
        app.fonts_failed.push(name);
        let mark = app.session.notice_mark();
        app.run("ui.language", serde_json::json!({"code": "en"})).unwrap();
        let urls = asked.lock().unwrap().clone();
        assert_eq!(urls.iter().filter(|u| **u == korean).count(), 2, "{urls:?}");
        let retrying = app.session.notices_since(mark).iter().filter(|n| n.text.contains("Downloading the font for the Korean")).count();
        assert_eq!(retrying, 1, "the retry is said: {:?}", app.session.notices_since(mark));
    }

    /// The interface falls back to the face of the map's ideographs first, whichever face
    /// arrived first, the other faces kept in order.
    #[test]
    fn the_ideographs_face_falls_back_first_whichever_arrived_first() {
        use CjkRegion::{Japanese as Jp, TraditionalChinese as Tc};
        use rustgis_engine::render::fonts::ScriptFont;
        let face =
            |name: &str, region: Option<ScriptFont>| (name.to_string(), std::sync::Arc::new(egui::FontData::from_static(&[])), region);
        for (first, second) in [(Jp, Tc), (Tc, Jp)] {
            let mut fonts = vec![face("symbols", None), face("a", Some(ScriptFont::Cjk(first))), face("b", Some(ScriptFont::Cjk(second)))];
            super::put_first(&mut fonts, ScriptFont::Cjk(Tc));
            let order: Vec<_> = fonts.iter().map(|(_, _, r)| *r).collect();
            let other = if first == Tc { second } else { first };
            assert_eq!(order, vec![Some(ScriptFont::Cjk(Tc)), None, Some(ScriptFont::Cjk(other))]);
        }
    }
}

/// A test's click whose press and release arrive in one frame, as they do inside a slow one, `gap`
/// seconds on egui's clock after the frame before.
#[cfg(test)]
pub(crate) fn click_in_one_frame(h: &mut egui_kittest::Harness<'_, RustGisApp>, at: egui::Pos2, gap: f64) {
    let time = h.ctx.input(|i| i.time) + gap;
    let button =
        |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    let input = h.input_mut();
    input.time = Some(time);
    input.events.extend([egui::Event::PointerMoved(at), button(true), button(false)]);
    h.step();
    h.input_mut().time = None;
}

/// Runs a test that owns process-wide accounts, registrations or settings in its own executable process.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn isolate_account_test(name: &str) -> bool {
    if std::env::var("RUSTGIS_ACCOUNT_SCENARIO").as_deref() == Ok(name) {
        return false;
    }
    let output = std::env::current_exe().and_then(|executable| {
        std::process::Command::new(executable).args(["--exact", name]).env("RUSTGIS_ACCOUNT_SCENARIO", name).output()
    });
    assert!(output.is_ok(), "could not start isolated account scenario: {:?}", output.as_ref().err());
    let Ok(output) = output else { return true };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut summaries = stdout.lines().filter(|line| line.starts_with("test result:"));
    let ran_one = summaries.next().is_some_and(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
        && summaries.next().is_none();
    assert!(
        output.status.success() && ran_one,
        "isolated account scenario failed or ran no test:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

/// Tests that fetch through the tile cache take turns: it has one fetcher for the whole process,
/// and a test that replaces it (`set_fetcher`) would answer another's downloads. So do tests that
/// log in to a connection, as a login replaced or ended empties the cache (`cache::clear`), and
/// tests that wait for what it reads (tiles, an archive's header), which that would drop.
#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
pub(crate) mod fetching {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard};

    static TURN: Mutex<()> = Mutex::new(());

    /// A test's turn: when it ends, even by failing, addresses are fetched natively again.
    pub(crate) struct Turn {
        _held: MutexGuard<'static, ()>,
    }

    impl Drop for Turn {
        fn drop(&mut self) {
            rustgis_engine::render::rustgis_tiles::cache::clear_fetcher();
            rustgis_engine::render::rustgis_tiles::cache::clear_poster();
            rustgis_engine::render::rustgis_tiles::cache::clear_header();
            rustgis_engine::render::rustgis_tiles::cache::clear_public_restrictions();
        }
    }

    /// Waits for the tests fetching before this one to end.
    pub(crate) fn turn() -> Turn {
        Turn { _held: TURN.lock().unwrap_or_else(|e| e.into_inner()) }
    }

    /// A slow server of a file by range ([`slow_ranges`]).
    pub(crate) struct SlowRanges {
        pub origin: String,
        /// While unset, requests are held.
        pub open: Arc<AtomicBool>,
        /// How many requests it has held.
        pub held: Arc<AtomicUsize>,
    }

    /// Serves `file` by range, holding requests while `open` is unset. A frame waiting for one
    /// shows as a slow frame, not as a test that hangs: after 20 s it is answered anyway.
    pub(crate) fn slow_ranges(file: Vec<u8>) -> SlowRanges {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (open, held) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicUsize::new(0)));
        let (shut, count, file) = (open.clone(), held.clone(), Arc::new(file));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (Ok(mut stream), shut, count, file) = (stream, shut.clone(), count.clone(), file.clone()) else { continue };
                std::thread::spawn(move || {
                    let mut request = [0u8; 4096];
                    let read = stream.read(&mut request).unwrap_or(0);
                    if !shut.load(Ordering::Relaxed) {
                        count.fetch_add(1, Ordering::Relaxed);
                        let start = std::time::Instant::now();
                        while !shut.load(Ordering::Relaxed) && start.elapsed() < std::time::Duration::from_secs(20) {
                            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: hold range responses until the fixture release flag
                        }
                    }
                    let request = String::from_utf8_lossy(&request[..read]).to_ascii_lowercase();
                    let range = request.lines().find_map(|l| l.strip_prefix("range: bytes=")).and_then(|r| {
                        let (a, b) = r.trim().split_once('-')?;
                        // A suffix (`-n`): the last n bytes.
                        if a.is_empty() {
                            let n = b.parse::<usize>().ok()?.min(file.len());
                            return Some((file.len() - n, file.len().saturating_sub(1)));
                        }
                        Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?.min(file.len().saturating_sub(1))))
                    });
                    let (status, part) = match range {
                        Some((a, b)) if a <= b => ("206 Partial Content", &file[a..=b]),
                        _ => ("200 OK", &file[..]),
                    };
                    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", part.len());
                    let _ = stream.write_all(part);
                });
            }
        });
        SlowRanges { origin, open, held }
    }

    /// Waits at most ten seconds for a fixture's request, then restores blocking reads so
    /// its existing stream timeout remains effective. Missing sends fail instead of hanging CI.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn accept(server: &std::net::TcpListener) -> std::io::Result<std::net::TcpStream> {
        server.set_nonblocking(true)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match server.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false)?;
                    return Ok(stream);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "no request reached the test server"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: pace nonblocking accepts until a request or deadline
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod start_with_tests {
    use super::StartWith;
    use serde_json::json;

    #[test]
    fn start_with_reads_back_what_it_stores() {
        for w in [StartWith::Sample, StartWith::Blank, StartWith::Last, StartWith::File("C:/maps/a.rgis".into())] {
            assert_eq!(StartWith::from_pref(&w.pref()), w);
        }
        // Anything else is the sample; a stored path is trimmed.
        for v in ["", "nope", "file:", "file:   "] {
            assert_eq!(StartWith::from_pref(v), StartWith::Sample, "{v:?}");
        }
        assert_eq!(StartWith::from_pref("file:  /a/b.rgis "), StartWith::File("/a/b.rgis".into()));
    }

    #[test]
    fn start_with_takes_a_named_choice_or_a_project_that_is_there() {
        for (v, w) in [(json!("sample"), StartWith::Sample), (json!("blank"), StartWith::Blank), (json!("last"), StartWith::Last)] {
            assert_eq!(StartWith::from_json(&v), Ok(w));
        }
        /// Removes the folder when the test ends, a failed assertion included.
        struct TempDir(std::path::PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("rustgis-from-json-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let project = dir.join("p.rgis");
        std::fs::write(&project, "{}").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let shown = |name: &str| dir.join(name).display().to_string();
        assert_eq!(StartWith::from_json(&json!({"path": shown("p.rgis")})), Ok(StartWith::File(shown("p.rgis"))));
        for bad in [
            json!(null),
            json!(5),
            json!("nope"),
            json!({}),
            json!({"path": " "}),
            json!({"path": shown("notes.txt")}),
            json!({"path": shown("missing.rgis")}),
        ] {
            assert!(StartWith::from_json(&bad).is_err(), "{bad}");
        }
    }
}

#[cfg(test)]
mod service_text_tests {
    #[test]
    fn legacy_xml_decoding_does_not_relax_json_utf8() {
        for bytes in [b" \n<Title>Caf\xe9</Title>".as_slice(), b"\xef\xbb\xbf \n<Title>Caf\xe9</Title>".as_slice()] {
            assert!(super::service_text(bytes.to_vec()).is_ok_and(|s| s.contains("Caf\u{fffd}")));
        }
        for bytes in [b"{\"title\":\"Caf\xe9\"}".as_slice(), b"\xef\xbb\xbf{\"title\":\"Caf\xe9\"}".as_slice()] {
            assert!(super::service_text(bytes.to_vec()).is_err());
        }
        let valid = "{\"title\":\"Café\"}";
        assert!(super::service_text(valid.as_bytes().to_vec()).is_ok_and(|text| text == valid));
    }
}

/// The most a recorded step's parameters may hold, serialized.
const MAX_STEP_BYTES: usize = 4 << 20;

/// Commands that act on the active layer when given no `layer`, though they are enabled without
/// one (so [`RustGisApp::layer_acted_on`] can't tell from their `enabled`). A command added with
/// an optional `layer` that defaults to the active layer goes here, so a recorded step names it;
/// `record_tests::every_optional_layer_is_classified` fails until it is placed here or there.
const DEFAULTS_TO_ACTIVE_LAYER: &[&str] = &[
    "edit.addPoint",
    "select.byAttributes",
    "stac.search",
    "select.rows",
    "select.layerFromSelection",
    "data.similar",
    "layer.geocode",
    "layer.repairSource",
    // Enabled only while No Fill is on, which the sample has on no layer.
    "layer.restoreFill",
    "layer.reloadData",
    // Enabled with a tile layer on the map and no layer active.
    "layer.tone",
    "report.new",
    "report.open",
    "share.webLayer",
    "share.webStyle",
    "share.locator",
    "pg.saveEdits",
    "pg.discardEdits",
    "pg.exportLayer",
    "gpkg.saveEdits",
    "gpkg.discardEdits",
    "zarr.reduce",
    "cube.trend",
    "cube.reduce",
];

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod record_tests {
    use super::{DEFAULTS_TO_ACTIVE_LAYER, RustGisApp};
    use serde_json::{Value, json};

    /// A step never keeps a handle to what this session read or worked out (`ran`): replayed
    /// later, the handle finds nothing. Every registered command that takes one either drops it
    /// (one that runs again from its other parameters) or isn't recorded and says why, and Stop
    /// Recording's guard agrees (#4567, #5183).
    #[test]
    fn no_step_keeps_a_handle_to_this_session() {
        let ids: Vec<&'static str> = RustGisApp::with_sample()
            .session
            .registry
            .commands
            .iter()
            .filter(|c| c.param_keys().is_some_and(|k| k.contains(&"ran")))
            .map(|c| c.id)
            .collect();
        assert!(ids.contains(&"embeddings.add") && ids.contains(&"raster.index"), "{ids:?}");
        let mut wrong = Vec::new();
        for id in ids {
            let mut app = RustGisApp::with_sample();
            app.ws.recording = Some(Vec::new());
            let params = json!({"ran": 1});
            let guarded = app.records_command(id, &params);
            let said = app.session.notices.len();
            app.record_step(id, &params, None);
            let steps = app.ws.recording.clone().unwrap_or_default();
            let right = match steps.as_slice() {
                [] => !guarded && app.session.notices.len() == said + 1,
                [step] => guarded && step.params.get("ran").is_none(),
                _ => false,
            };
            if !right {
                wrong.push((id, steps.iter().map(|s| s.params.clone()).collect::<Vec<_>>(), guarded));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// A paste of what was copied in this session isn't recorded wherever the journal stops at it
    /// as clipboard input: Paste and Paste Special from the menu as well as Paste Layers and Paste
    /// Symbology (#4606, #5183). A paste that carries its text is recorded with it.
    #[test]
    fn a_paste_of_this_sessions_clipboard_is_not_recorded() {
        let ids: Vec<&'static str> = RustGisApp::with_sample()
            .session
            .registry
            .commands
            .iter()
            .filter(|c| rustgis_engine::cmd::clipboard::pastes_session_clipboard(c.id, &json!({})))
            .map(|c| c.id)
            .collect();
        assert!(ids.contains(&"edit.paste") && ids.contains(&"edit.pasteSpecial") && ids.contains(&"layer.paste"), "{ids:?}");
        for id in ids {
            let mut app = RustGisApp::with_sample();
            app.ws.recording = Some(Vec::new());
            assert!(!app.records_command(id, &json!({})), "{id}");
            let said = app.session.notices.len();
            app.record_step(id, &json!({}), None);
            assert!(app.ws.recording.as_deref().is_some_and(<[_]>::is_empty), "{id}");
            assert_eq!(app.session.notices.len(), said + 1, "{id}");
            assert!(app.session.notices.last().is_some_and(|n| n.text.contains("what was copied belongs to this session")), "{id}");
        }

        let text = r#"{"type":"FeatureCollection","features":[]}"#;
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        assert!(app.records_command("edit.pasteSpecial", &json!({"text": text})));
        app.record_step("edit.pasteSpecial", &json!({"text": text}), None);
        let steps = app.ws.recording.clone().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.get("text").cloned())).collect::<Vec<_>>(),
            [("edit.pasteSpecial", Some(json!(text)))]
        );

        // Text that is only whitespace pastes the clipboard too; after Paste Layers was said, a menu
        // Paste is still said, as its notice differs.
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        assert!(!app.records_command("edit.paste", &json!({"text": "  "})));
        let said = app.session.notices.len();
        app.record_step("layer.paste", &json!({}), None);
        app.record_step("edit.paste", &json!({"text": "  "}), None);
        app.record_step("edit.pasteSpecial", &json!({}), None);
        assert!(app.ws.recording.as_deref().is_some_and(<[_]>::is_empty));
        assert_eq!(app.session.notices.len(), said + 2, "{:?}", app.session.notices);
    }

    /// Terrain run with nothing named (from command search) records the DEM it took, so the
    /// step replays on it; a change of exaggeration on a terrain already on records none.
    #[test]
    fn a_terrain_step_names_the_dem_it_took() {
        let mut app = RustGisApp::with_sample();
        let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
        app.session.run("layer.addDataBytes", &json!({"fileName": "grid.asc", "data": grid})).unwrap();
        let dem = app.session.map().layers.iter().find(|l| l.raster.is_some()).map(|l| (l.id, l.name.clone())).unwrap();
        app.session.active_layer = Some(dem.0);
        app.ws.recording = Some(Vec::new());
        app.run("map.terrain", serde_json::Value::Null).unwrap();
        app.run("map.terrain", json!({"exaggeration": 2})).unwrap();
        let steps = app.ws.recording.clone().unwrap();
        let layers: Vec<Option<&serde_json::Value>> =
            steps.iter().filter(|s| s.command == "map.terrain").map(|s| s.params.get("layer")).collect();
        assert_eq!(layers, [Some(&json!(dem.1)), None]);
    }

    /// Only a renewal without an explicit index needs a unique catalog ID or name.
    #[test]
    fn an_ee_renew_step_names_the_tile_it_renewed() {
        let mut app = RustGisApp::with_sample();
        let mut first = rustgis_engine::map::TileLayer::new(
            "SRTM",
            rustgis_engine::map::TileKind::Raster,
            "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/m1/tiles/{z}/{x}/{y}",
        );
        first.id = "cat-srtm".into();
        let second = rustgis_engine::map::TileLayer::new(
            "NDVI",
            rustgis_engine::map::TileKind::Raster,
            "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/m2/tiles/{z}/{x}/{y}",
        );
        let duplicate = rustgis_engine::map::TileLayer::new(
            "NDVI",
            rustgis_engine::map::TileKind::Raster,
            "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/m3/tiles/{z}/{x}/{y}",
        );
        app.session.map_mut().tiles = vec![first, second, duplicate];
        app.ws.recording = Some(Vec::new());

        let first = json!({"index": 0});
        assert_eq!(app.recorded_ee_renew_params(&Value::Null, &first), Some(json!({"id": "cat-srtm"})));
        let named = json!({"name": "SRTM"});
        let catalog = json!({"id": "cat-srtm"});
        assert_eq!(app.recorded_ee_renew_params(&named, &first), Some(named.clone()));
        assert_eq!(app.recorded_ee_renew_params(&json!({"name": "srtm", "id": "other"}), &first), Some(named));
        assert_eq!(app.recorded_ee_renew_params(&catalog, &first), Some(catalog.clone()));
        app.session.map_mut().tiles[1].id = "cat-srtm".into();
        assert_eq!(app.recorded_ee_renew_params(&Value::Null, &first), Some(json!({"name": "SRTM"})));
        let moved = json!({"index": 1});
        assert_eq!(app.recorded_ee_renew_params(&first, &first), Some(first.clone()));
        assert_eq!(app.recorded_ee_renew_params(&first, &moved), Some(moved.clone()));
        // A requested ID that became ambiguous while the request ran must not turn into a name.
        assert_eq!(app.recorded_ee_renew_params(&catalog, &first), None);
        // One warning across all layers, but all four skipped steps count.
        for _ in 0..2 {
            assert_eq!(app.recorded_ee_renew_params(&Value::Null, &json!({"index": 1})), None);
        }
        assert_eq!(app.recorded_ee_renew_params(&Value::Null, &json!({"index": 2})), None);
        assert_eq!(app.session.notices.iter().filter(|n| n.text.contains("Renewal wasn't recorded")).count(), 1);
        app.run_by_user("ui.taskRecord", Value::Null).unwrap();
        assert_eq!(app.session.notices.iter().filter(|n| n.text.contains("skipped 4 Earth Engine renewals")).count(), 1);
        assert_eq!(app.ws.recording_skipped_renewals, 0);
    }

    /// A data cube's trend or summary records the active layer only when nothing else names its
    /// data (#4510): a step naming a catalogue's entry and a layer would be refused when it runs
    /// again, and one naming a collection, layers or a store doesn't read the layer.
    #[test]
    fn a_cube_step_names_the_active_layer_only_when_it_reads_it() {
        let mut app = RustGisApp::with_sample();
        let layer = app.session.map().layers.first().map(|l| l.id);
        app.session.active_layer = layer;
        for id in ["cube.reduce", "cube.trend"] {
            for (params, names) in [
                (json!({"cube": "bdc-mod13q1-ndvi", "bbox": "view", "start": "2024", "end": "2024"}), false),
                (json!({"collection": "s2", "url": "https://example.org/v1"}), false),
                (json!({"layers": ["a", "b"]}), false),
                (json!({"path": "air.zarr", "variable": "t2m"}), false),
                (json!({"stat": "mean"}), true),
                (json!({"cube": null, "test": "original"}), true),
            ] {
                assert_eq!(app.layer_acted_on(id, &params).is_some(), names, "{id} {params}");
            }
        }
    }

    /// A STAC search records the active layer only when its search area is that layer's selection.
    #[test]
    fn a_stac_search_names_the_active_layer_only_for_its_selection() {
        let mut app = RustGisApp::with_sample();
        let layer = app.session.map().layers.first().map(|l| l.id);
        app.session.active_layer = layer;
        for (params, names) in [
            (json!({"intersects": "selection"}), true),
            (json!({"intersects": " Selection "}), true),
            (json!({"bbox": [0, 0, 1, 1]}), false),
            (json!({"intersects": {"type": "Point", "coordinates": [0, 0]}}), false),
            (json!({}), false),
        ] {
            assert_eq!(app.layer_acted_on("stac.search", &params).is_some(), names, "{params}");
        }
    }

    /// A tone's step (#5200) names the layer it changed: the active raster, the tile layer picked
    /// in the Layers pane when none is active, and nothing beside an `index`, which it would be
    /// refused with.
    #[test]
    fn a_tones_step_names_the_layer_it_changed() {
        let mut app = RustGisApp::with_sample();
        for name in ["Streets", "Imagery"] {
            app.run(
                "map.addTiles",
                json!({"url": format!("https://example.org/{name}/{{z}}/{{x}}/{{y}}.png"), "name": name, "overlay": true}),
            )
            .unwrap();
        }
        let name = |app: &mut RustGisApp, params: serde_json::Value| app.layer_acted_on("layer.tone", &params).map(|(name, _)| name);
        app.session.active_layer = None;
        app.session.map_mut().tiles.iter_mut().for_each(|t| t.selected = t.name == "Streets");
        assert_eq!(name(&mut app, json!({"brightness": 25})).as_deref(), Some("Streets"));
        assert_eq!(name(&mut app, json!({"index": 0, "brightness": 25})), None);
        let layer = app.session.map().layers.first().map(|l| (l.id, l.name.clone())).unwrap();
        app.session.active_layer = Some(layer.0);
        assert_eq!(name(&mut app, json!({"brightness": 25})), Some(layer.1));
        assert_eq!(name(&mut app, json!({"index": 0, "brightness": 25})), None);
    }

    /// Every command with an optional `layer` either needs an active layer to be enabled, defaults
    /// to it (`DEFAULTS_TO_ACTIVE_LAYER`), or reads `layer` as something else: a recorded step
    /// names the active layer for the first two only.
    #[test]
    fn every_optional_layer_is_classified() {
        // `layer` is a file's or a service's, the graphics layer drawn on (the active one only if
        // it is a graphics layer), a layout element's, or the one a report or web layer had.
        // Needs a layer read in place from its file, which the sample has none of; it acts on it.
        const NEEDS_A_STREAMED_LAYER: &[&str] = &["layer.loadAll"];
        const SOMETHING_ELSE: &[&str] = &[
            // The DEM a terrain takes its heights from.
            "map.terrain",
            "service.refresh",
            "service.group",
            "layer.addData",
            "layer.addDatabase",
            "layer.addUrl",
            "layer.addDownload",
            "layer.addDataBytes",
            "layer.addDataText",
            "portal.add",
            "graphics.add",
            "layout.addElement",
            "layout.update",
            "layout.frameZoom",
            "report.update",
            "share.replaceWebLayer",
            // The layer selection, as layer.paste's destination: the Layers pane's menus name the
            // layers they paste on.
            "layer.pasteSymbology",
        ];
        let mut app = RustGisApp::with_sample();
        // A raster too, for the commands that need one active (a 2×2 ASCII grid).
        let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
        app.session.run("layer.addDataBytes", &json!({"fileName": "grid.asc", "data": grid})).unwrap();
        let layers: Vec<u32> = app.session.map().layers.iter().map(|l| l.id).collect();
        // As `layer_acted_on` tells, whatever its message says: enabled with some layer active,
        // and not with none.
        let mut needs_active = |c: &rustgis_engine::CommandSpec| {
            app.session.active_layer = None;
            if (c.enabled)(&app.session).is_none() {
                return false;
            }
            let some = layers.iter().any(|&l| {
                app.session.active_layer = Some(l);
                (c.enabled)(&app.session).is_none()
            });
            app.session.active_layer = None;
            some
        };
        let unplaced: Vec<_> = rustgis_engine::cmd::all()
            .into_iter()
            .filter(|c| c.mutates && c.params.contains(r#""layer"?"#))
            .filter(|c| !needs_active(c))
            .filter(|c| ![DEFAULTS_TO_ACTIVE_LAYER, SOMETHING_ELSE, NEEDS_A_STREAMED_LAYER].iter().any(|list| list.contains(&c.id)))
            .map(|c| c.id)
            .collect();
        assert!(unplaced.is_empty(), "say whether these act on the active layer: {unplaced:?}");
    }

    /// Undo or Redo that moves a task's steps closes the step being edited, so Save can't write
    /// its text into another step; one that leaves the steps alone keeps it open.
    #[test]
    fn undoing_a_step_move_closes_the_step_being_edited() {
        let mut app = RustGisApp::with_sample();
        let step = |t: &str| json!({"title": t, "command": "map.zoomFull", "params": {}});
        app.run("task.new", json!({"name": "Lesson", "steps": [step("One"), step("Two")]})).unwrap();
        app.ws.task = "Lesson".into();
        app.run("layer.color", json!({"layer": "Lakes", "color": "#123456"})).unwrap();
        app.ws.task_edit = Some((1, "Two".into(), "Typed".into()));
        app.run("edit.undo", json!(null)).unwrap();
        assert!(app.ws.task_edit.is_some(), "a colour undone leaves the steps alone");
        // Run from anywhere (here, as Command Search would), the move takes the edit with it.
        app.run("task.moveStep", json!({"task": "Lesson", "step": 1, "to": 0})).unwrap();
        assert_eq!(app.ws.task_edit.as_ref().map(|e| e.0), Some(0));
        app.run("edit.undo", json!(null)).unwrap();
        assert!(app.ws.task_edit.is_none(), "the edit's place now names another step");
        assert!(app.session.notices.iter().any(|n| n.text.contains("step being edited was closed")));
    }

    /// A step whose parameters would swell the task isn't recorded, and that is said.
    #[test]
    fn a_step_over_the_size_limit_isnt_recorded() {
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        let big = "A".repeat(super::MAX_STEP_BYTES + 1);
        app.record_step("layer.addDataBytes", &json!({"fileName": "big.geojson", "data": big}), None);
        assert_eq!(app.ws.recording.as_ref().map(Vec::len), Some(0));
        assert!(app.session.notices.iter().any(|n| n.text.contains("over 4 MB")));
        app.record_step("layer.addDataBytes", &json!({"fileName": "small.geojson", "data": "AAAA"}), None);
        assert_eq!(app.ws.recording.as_ref().map(Vec::len), Some(1));
    }

    /// A raster a workflow made on a thread is recorded as its command without `ran`, so a replay
    /// works it out again (#1291 step 3).
    #[test]
    fn a_raster_made_on_a_thread_is_recorded_as_its_command() {
        let mut app = RustGisApp::with_sample();
        for id in ["analysis.viewshed", "analysis.interpolate", "raster.classify", "dl.classify", "raster.function", "imagery.mosaic"] {
            app.ws.recording = Some(Vec::new());
            app.record_step(id, &json!({"layer": "Cities", "ran": 7}), None);
            let steps = app.ws.recording.as_deref().unwrap_or_default();
            assert_eq!(
                steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
                [(id, json!({"layer": "Cities"}))]
            );
        }
    }

    /// The SQL pane's result is kept only until it is added, so its task step reruns the query
    /// from the SQL and database rather than referring to that transient result (#4567).
    #[test]
    fn sql_pane_add_is_recorded_without_its_result() {
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        app.record_step("layer.addSql", &json!({"sql": "SELECT 1", "database": "places.duckdb", "name": "Places", "ran": 7}), None);
        let database = std::path::absolute("places.duckdb").unwrap_or_else(|_| "places.duckdb".into()).display().to_string();
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
            [("layer.addSql", json!({"sql": "SELECT 1", "database": database, "name": "Places"}))]
        );

        app.ws.recording = Some(Vec::new());
        app.record_step("layer.addSql", &json!({"sql": "SELECT 1", "database": "places.duckdb", "name": "Places"}), None);
        let database = std::path::absolute("places.duckdb").unwrap_or_else(|_| "places.duckdb".into()).display().to_string();
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
            [("layer.addSql", json!({"sql": "SELECT 1", "database": database, "name": "Places"}))]
        );

        app.ws.recording = Some(Vec::new());
        app.record_step("layer.addSql", &json!({"sql": "SELECT 2", "name": "Second", "ran": null}), None);
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
            [("layer.addSql", json!({"sql": "SELECT 2", "name": "Second"}))]
        );

        app.ws.recording = Some(Vec::new());
        app.record_step(
            "layer.addSql",
            &json!({"sql": "SELECT 3", "database": "postgres:host=x user=u password=y dbname=g", "name": "Third", "ran": 8}),
            None,
        );
        assert!(app.ws.recording.as_deref().unwrap_or_default().is_empty());

        app.ws.recording = Some(Vec::new());
        app.record_step(
            "layer.addSql",
            &json!({"sql": "SELECT 4", "database": "postgres:host=x user=u dbname=g", "name": "Fourth", "ran": 9}),
            None,
        );
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
            [("layer.addSql", json!({"sql": "SELECT 4", "database": "postgres:host=x user=u dbname=g", "name": "Fourth"}))]
        );
    }

    /// Adding a DuckDB file records the same full path the layer keeps, so replay from another
    /// working folder does not open another file.
    #[test]
    fn database_add_is_recorded_with_full_file_path() {
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        app.record_step("layer.addDatabase", &json!({"database": "places.duckdb", "layer": "places"}), None);
        let database = std::path::absolute("places.duckdb").unwrap_or_else(|_| "places.duckdb".into()).display().to_string();
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
            [("layer.addDatabase", json!({"database": database, "layer": "places"}))]
        );

        app.ws.recording = Some(Vec::new());
        app.record_step("layer.addDatabase", &json!({"database": "postgres:host=x user=u password=y dbname=g", "layer": "places"}), None);
        assert!(app.ws.recording.as_deref().unwrap_or_default().is_empty());
    }

    /// Add Data routes only DuckDB files through the database reader; those steps keep the same
    /// full path as their layers, while other Add Data paths stay as supplied.
    #[test]
    fn add_data_duckdb_is_recorded_with_full_file_path() {
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        app.record_step("layer.addData", &json!({"path": "places.duckdb"}), None);
        let path = std::path::absolute("places.duckdb").unwrap_or_else(|_| "places.duckdb".into()).display().to_string();
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
            [("layer.addData", json!({"path": path}))]
        );

        let project_folder = std::env::temp_dir().join("rustgis-recorded-add-data-project");
        app.session.path = Some(project_folder.join("map.rgis"));
        app.ws.recording = Some(Vec::new());
        app.record_step("layer.addData", &json!({"path": "project.ddb"}), None);
        let path = project_folder.join("project.ddb").display().to_string();
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
            [("layer.addData", json!({"path": path}))]
        );

        app.ws.recording = Some(Vec::new());
        app.record_step("layer.addData", &json!({"path": "places.db"}), None);
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
            [("layer.addData", json!({"path": "places.db"}))]
        );
    }

    /// Saved relief presets this version passes over (past the limit of 50, not an object) are
    /// written back as they were after a preset is removed, and read again after a restart (#3150).
    #[test]
    fn relief_presets_passed_over_survive_a_removal_and_a_restart() {
        use std::sync::{Arc, Mutex};
        let mut saved: serde_json::Map<String, serde_json::Value> =
            (0..50).map(|i| (format!("p{i:02}"), json!({"altitude": 30 + i}))).collect();
        saved.insert("zOver".into(), json!({"altitude": 20, "glow": 1}));
        saved.insert("Bad".into(), json!(3));
        let prefs = Arc::new(Mutex::new(std::collections::BTreeMap::from([(
            crate::RELIEF_PRESETS_PREF.to_string(),
            serde_json::Value::Object(saved).to_string(),
        )])));
        let start = |prefs: &Arc<Mutex<std::collections::BTreeMap<String, String>>>| {
            let (read, write) = (prefs.clone(), prefs.clone());
            let services = crate::Services {
                load_pref: Some(Box::new(move |key| read.lock().ok().and_then(|p| p.get(key).cloned()))),
                save_pref: Some(Box::new(move |key, value| {
                    if let Ok(mut p) = write.lock() {
                        p.insert(key.into(), value.into());
                    }
                })),
                ..crate::Services::default()
            };
            RustGisApp::with_sample().with_services(services)
        };
        let mut app = start(&prefs);
        assert_eq!(app.session.relief_presets.len(), 50);
        assert_eq!(app.session.relief_presets_unread.keys().cloned().collect::<Vec<_>>(), ["Bad", "zOver"]);
        app.run("raster.saveReliefPreset", json!({"remove": "p00"})).unwrap();
        app.save_relief_presets();
        let again = start(&prefs);
        let held: Vec<String> = again.session.relief_presets.keys().chain(again.session.relief_presets_unread.keys()).cloned().collect();
        assert_eq!(held.len(), 51, "50 kept (the one past the limit read in the room freed) and the unusable one: none dropped");
        assert!(again.session.relief_presets.contains_key("zOver"), "room now: the one past the limit is read");
        assert_eq!(again.session.relief_presets_unread.get("Bad"), Some(&json!(3)), "kept as it was");
        // Preferences that can't be read are never written over, and a change is said as it is made.
        if let Ok(mut p) = prefs.lock() {
            p.insert(crate::RELIEF_PRESETS_PREF.to_string(), "[1]".to_string());
        }
        let mut broken = start(&prefs);
        broken.session.relief_presets.insert("New".into(), json!({}));
        let mark = broken.session.notices.len();
        broken.save_relief_presets();
        assert!(broken.session.notices[mark..].iter().any(|n| n.text.contains("lasts until the app closes")));
        assert_eq!(prefs.lock().ok().and_then(|p| p.get(crate::RELIEF_PRESETS_PREF).cloned()), Some("[1]".to_string()), "left as it was");
    }

    /// A removal that promotes a preset passed over at the limit changes only the entries passed
    /// over once the kept presets are back as they were: the preference is written again all the
    /// same, so a preset removed doesn't return at the next start.
    #[test]
    fn relief_presets_passed_over_alone_changed_are_saved() {
        use std::sync::{Arc, Mutex};
        let mut saved: serde_json::Map<String, serde_json::Value> =
            (0..50).map(|i| (format!("p{i:02}"), json!({"altitude": 30 + i}))).collect();
        saved.insert("zOver".into(), json!({"altitude": 20, "glow": 1}));
        let prefs = Arc::new(Mutex::new(std::collections::BTreeMap::from([(
            crate::RELIEF_PRESETS_PREF.to_string(),
            serde_json::Value::Object(saved).to_string(),
        )])));
        let (read, write) = (prefs.clone(), prefs.clone());
        let services = crate::Services {
            load_pref: Some(Box::new(move |key| read.lock().ok().and_then(|p| p.get(key).cloned()))),
            save_pref: Some(Box::new(move |key, value| {
                if let Ok(mut p) = write.lock() {
                    p.insert(key.into(), value.into());
                }
            })),
            ..crate::Services::default()
        };
        let mut app = RustGisApp::with_sample().with_services(services);
        let written = || prefs.lock().ok().and_then(|p| p.get(crate::RELIEF_PRESETS_PREF).cloned()).unwrap_or_default();
        // Nothing changed: nothing written.
        if let Ok(mut p) = prefs.lock() {
            p.insert(crate::RELIEF_PRESETS_PREF.to_string(), "untouched".into());
        }
        app.save_relief_presets();
        assert_eq!(written(), "untouched");
        let first = app.session.relief_presets.get("p00").cloned().unwrap_or_default();
        // Run as one script would: the window saves once, after them all.
        app.session.run("raster.saveReliefPreset", &json!({"remove": "p00"})).unwrap();
        assert!(app.session.relief_presets.contains_key("zOver"), "the one past the limit takes the room");
        app.session.run("raster.saveReliefPreset", &json!({"remove": "zOver"})).unwrap();
        app.session.relief_presets.insert("p00".into(), first);
        assert_eq!(app.session.relief_presets, app.ui.relief_presets_saved, "the kept presets are as they were");
        app.save_relief_presets();
        let text = written();
        assert!(text.contains("p00") && !text.contains("zOver"), "{text}");
    }

    /// A relief preset is recorded with the settings it applied (#3150), so a replay doesn't
    /// depend on the presets saved where it runs; a step that holds them already is kept.
    #[test]
    fn a_relief_preset_is_recorded_with_its_settings() {
        let mut app = RustGisApp::with_sample();
        app.session.relief_presets.insert("Mine".into(), json!({"altitude": 30}));
        app.ws.recording = Some(Vec::new());
        app.record_step("raster.reliefPreset", &json!({"preset": "mine"}), None);
        app.record_step("raster.reliefPreset", &json!({"preset": "x", "settings": {"zFactor": 2}}), None);
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| s.params.clone()).collect::<Vec<_>>(),
            [json!({"preset": "mine", "settings": {"altitude": 30}}), json!({"preset": "x", "settings": {"zFactor": 2}})]
        );
        // Settings given with the step are kept as they are, and its layer is named all the same.
        let (first_id, first_name) = app.session.map().layers.first().map(|l| (l.id, l.name.clone())).unwrap_or_default();
        app.ws.recording = Some(Vec::new());
        app.record_step("raster.reliefPreset", &json!({"layer": first_id, "preset": "x", "settings": {"zFactor": 3}}), None);
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(steps.first().map(|s| s.params.clone()), Some(json!({"layer": first_name, "preset": "x", "settings": {"zFactor": 3}})));
        // A layer named by its id, which another map's layer can have, is recorded by its name.
        let (id, name) = app.session.map().layers.first().map(|l| (l.id, l.name.clone())).unwrap_or_default();
        app.ws.recording = Some(Vec::new());
        app.record_step("raster.reliefPreset", &json!({"layer": id, "preset": "alpine"}), None);
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(steps.first().map(|s| s.params["layer"].clone()), Some(json!(name)));
        // The second of two layers sharing a name (case aside) keeps its id: a name would replay
        // on the first.
        let second = app.session.map().layers.get(1).map(|l| l.id).unwrap_or_default();
        if let Some(l) = app.session.map_mut().layers.get_mut(1) {
            l.name = name.to_uppercase();
        }
        app.ws.recording = Some(Vec::new());
        app.record_step("raster.reliefPreset", &json!({"layer": second, "preset": "alpine"}), None);
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(steps.first().map(|s| s.params["layer"].clone()), Some(json!(second)));
        assert!(app.session.notices.iter().any(|n| n.text.contains("by its number")), "the id kept is said");
        // Replayed on another map, the id names whatever layer holds it there: none on a new map,
        // so the step is refused rather than applied elsewhere or passed over silently.
        let recorded = steps.first().map(|s| s.params.clone()).unwrap_or_default();
        app.session.run("map.new", &json!({"name": "Other"})).unwrap();
        assert!(app.session.map().layer(second).is_none());
        let e = app.session.run("raster.reliefPreset", &recorded).unwrap_err();
        assert_eq!(e, format!("[error.layer-not-found] no layer with id {second}"), "refused, not applied elsewhere");
        // Where another raster holds that id on the other map, the step applies to it: what the
        // notice at recording warns of.
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("other", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let first = app.session.map_mut().add_raster("other", rustgis_engine::map::RasterLayer::from_path(r.clone(), "other.tif"));
        app.session.active_layer = Some(first);
        if first != second {
            // A raster there, but none with that id: refused by the id.
            let e = app.session.run("raster.reliefPreset", &recorded).unwrap_err();
            assert_eq!(e, format!("[error.layer-not-found] no layer with id {second}"));
        }
        let mut held = first;
        while held != second {
            held = app.session.map_mut().add_raster("other", rustgis_engine::map::RasterLayer::from_path(r.clone(), "other.tif"));
            assert!(held <= second, "ids run past {second}");
        }
        app.session.run("raster.reliefPreset", &recorded).unwrap();
        assert!(matches!(
            app.session.map().layer(second).and_then(|l| l.raster.as_ref()).map(|r| &r.style.renderer),
            Some(rustgis_engine::map::RasterRenderer::ShadedRelief { altitude: 30.0, .. })
        ));
    }

    /// A background run's `gp.finish` is recorded as the `gp.run` it finished.
    #[test]
    fn a_tool_finished_in_the_background_is_recorded_as_its_run() {
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        app.session.project.gp_history.push(rustgis_engine::GpRecord {
            tool: "Buffer".into(),
            id: "buffer".into(),
            params: json!({"input": "Cities", "distance": 50}),
            command: None,
            at: 0,
            ok: true,
            messages: Vec::new(),
            millis: 0,
            outputs: Vec::new(),
        });
        app.record_step("gp.finish", &json!({"id": 7}), None);
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(
            steps.iter().map(|s| (s.command.as_str(), s.params.clone())).collect::<Vec<_>>(),
            [("gp.run", json!({"tool": "buffer", "params": {"input": "Cities", "distance": 50}}))]
        );
    }

    /// A step keeping a plain `key` is recorded, and that is said once a recording.
    #[test]
    fn a_kept_key_is_said_once() {
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        app.record_step("layer.color", &json!({"layer": "Lakes", "color": "#123456", "key": "a"}), None);
        app.record_step("layer.color", &json!({"layer": "Rivers", "color": "#123456", "key": "b"}), None);
        assert_eq!(app.ws.recording.as_ref().map(Vec::len), Some(2));
        assert_eq!(app.session.notices.iter().filter(|n| n.text.contains("keeps its key parameter")).count(), 1);
    }

    /// A step naming a layer whose name another layer shares says so, once for the name.
    #[test]
    fn a_shared_layer_name_is_said_once() {
        let mut app = RustGisApp::with_sample();
        let rivers = app.session.map().layer_by_name("Rivers").unwrap().id;
        app.session.map_mut().layers.iter_mut().find(|l| l.id == rivers).unwrap().name = "Lakes".into();
        app.run("layer.select", json!({"layer": rivers})).unwrap();
        app.run("ui.taskRecord", json!({})).unwrap();
        let said = |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text.contains("Two layers are named Lakes")).count();
        app.run("layer.color", json!({"color": "#123456"})).unwrap();
        app.run("layer.visibility", json!({})).unwrap();
        assert_eq!(app.ws.recording.as_ref().unwrap()[0].params["layer"], json!("Lakes"));
        assert_eq!(said(&app), 1);
    }

    /// Select By Attributes gives its layer by id: the step has the layer's name, for another map,
    /// unless another layer shares it.
    #[test]
    fn a_select_by_attributes_step_names_its_layer() {
        let mut app = RustGisApp::with_sample();
        let [rivers, lakes] = ["Rivers", "Lakes"].map(|name| app.session.map().layer_by_name(name).unwrap().id);
        app.ws.recording = Some(Vec::new());
        let select = json!({"layer": rivers, "where": "name IS NOT NULL", "mode": "new"});
        app.run("select.byAttributes", select.clone()).unwrap();
        app.session.map_mut().layers.iter_mut().find(|l| l.id == lakes).unwrap().name = "Rivers".into();
        app.run("select.byAttributes", select).unwrap();
        let layers: Vec<_> = app.ws.recording.iter().flatten().map(|s| s.params["layer"].clone()).collect();
        assert_eq!(layers, [json!("Rivers"), json!(rivers)]);
        assert_eq!(app.session.notices.iter().filter(|n| n.text.contains("Two layers are named Rivers")).count(), 1);
    }

    /// The actual URL completion receiver says when a successful download cannot be recorded.
    /// Failed and revoked deliveries neither add a layer nor claim a recording omission.
    #[test]
    fn downloaded_data_isnt_recorded() {
        use rustgis_engine::{policy, render::rustgis_tiles::cache};
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };
        struct Live(AtomicBool);
        impl policy::Revocation for Live {
            fn allows(&self, _: policy::Effects) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }
        let _turn = crate::fetching::turn();
        for outcome in ["added", "transport failed", "decode failed", "revoked"] {
            let held = Arc::new(Mutex::new(Vec::<cache::Done>::new()));
            let callbacks = held.clone();
            cache::set_fetcher(move |_, done| callbacks.lock().unwrap().push(done));
            let mut app = RustGisApp::with_sample();
            app.ws.recording = Some(Vec::new());
            let params = json!({"url":"https://recording.invalid/places.geojson", "name":"Recorded download"});
            let live = Arc::new(Live(AtomicBool::new(true)));
            if outcome == "revoked" {
                let scope = policy::Scope::agent(policy::AgentAccess::Allow, false, "record-download", None, live.clone());
                app.session.with_scope(scope, |s| s.request_url(&params)).unwrap().unwrap();
                let request = app.session.take_url_requests().pop().unwrap();
                app.add_url(request.params(), Some(&request), None).unwrap();
            } else {
                app.run("ui.addUrl", params).unwrap();
            }
            assert_eq!(app.ui.downloads.len(), 1, "the real UI download is pending");
            assert_eq!(held.lock().unwrap().len(), 1);
            assert!(app.ws.recording.as_ref().unwrap().is_empty());
            let mark = app.session.notice_mark();
            live.0.store(outcome != "revoked", Ordering::SeqCst);
            let result = match outcome {
                "transport failed" => Err("synthetic download failure".to_string()),
                "decode failed" => Ok(b"not a GeoJSON document".to_vec()),
                _ => Ok(br#"{"type":"Point","coordinates":[1,2]}"#.to_vec()),
            };
            held.lock().unwrap().pop().unwrap()(result);
            app.poll_data_downloads();
            let succeeded = outcome == "added";
            assert!(app.ui.downloads.is_empty());
            assert_eq!(app.session.map().layer_by_name("Recorded download").is_some(), succeeded);
            assert!(app.ws.recording.as_ref().unwrap().is_empty());
            let notices = app.session.notices_since(mark);
            let omitted = notices.iter().filter(|n| n.text.contains("isn't recorded") && n.text.contains("session only")).count();
            assert_eq!(omitted, usize::from(succeeded), "{outcome}: {notices:?}");
            assert_eq!(notices.iter().filter(|n| n.error).count(), usize::from(!succeeded), "{outcome}: {notices:?}");
        }
    }

    /// A download claimed on another map gives up before taking a worker slot.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_stale_geo_package_download_does_not_start_decoding() {
        let mut app = RustGisApp::with_sample();
        let url = "https://example.org/sites.gpkg";
        let params = json!({"url": url});
        app.session.request_url(&params).unwrap();
        let request = app.session.take_url_requests().pop().unwrap();
        let id = app.session.download_started_for(&request).unwrap();
        app.session.run("map.new", &json!({"name": "Other"})).unwrap();

        app.ui.downloads.push(crate::Download {
            id,
            url: url.to_string(),
            params,
            slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(vec![0; 16])))),
            progress: Default::default(),
            reach: Default::default(),
        });
        app.poll_data_downloads();

        assert!(app.ui.page_reads.is_empty(), "the stale download should not start decoding");
        assert!(app.ui.page_queue.is_empty());
        assert!(!app.session.download_under_way(id));
        assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("another map")));
    }

    /// A WCS coverage's download keeps the system it was asked for in (`coverageCrs`, from
    /// `service.coverage`), for `layer.addDownload` to read an answer that doesn't say its own in
    /// it (#2032); a value that isn't text isn't passed on.
    #[test]
    fn a_coverage_download_keeps_the_system_it_was_asked_in() {
        let _turn = crate::fetching::turn();
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, _| {});
        let mut app = RustGisApp::with_sample();
        let url = "https://wcs.invalid/wcs?SERVICE=WCS&VERSION=2.0.1&REQUEST=GetCoverage&COVERAGEID=dem";
        app.run("ui.addUrl", json!({"url": url, "name": "Terrain", "coverage": true, "coverageCrs": "EPSG:2056"})).unwrap();
        app.run("ui.addUrl", json!({"url": url, "name": "Other", "coverage": true, "coverageCrs": 2056})).unwrap();
        let kept: Vec<serde_json::Value> = app.ui.downloads.iter().map(|d| d.params["coverageCrs"].clone()).collect();
        assert_eq!(kept, [json!("EPSG:2056"), serde_json::Value::Null]);
        assert!(app.ui.downloads.iter().all(|d| d.params["coverage"] == true));
    }

    #[test]
    fn a_dbf_download_keeps_the_requested_encoding() {
        let _turn = crate::fetching::turn();
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, _| {});
        let mut app = RustGisApp::with_sample();
        let url = "https://encoding.invalid/places.dbf";
        let encodings = [json!(932), json!("Shift_JIS")];
        for encoding in &encodings {
            app.run("ui.addUrl", json!({"url": url, "encoding": encoding})).unwrap();
        }
        let kept: Vec<_> = app.ui.downloads.iter().map(|d| d.params["encoding"].clone()).collect();
        assert_eq!(kept, encodings);
    }

    /// Invalid explicit overrides must reach the format reader, which refuses them instead of
    /// silently assuming degrees for an ASCII grid whose coordinates fit longitude/latitude.
    #[test]
    fn ascii_grid_ui_download_preserves_crs_overrides_for_validation() {
        let _turn = crate::fetching::turn();
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|_, _| {});
        let mut app = RustGisApp::with_sample();
        let overrides = [json!(32630), json!(false), json!({}), json!([]), json!("EPSG:32630"), json!("not-a-crs")];
        for crs in &overrides {
            app.run("ui.addUrl", json!({"url": "https://crs.invalid/grid.asc", "crs": crs})).unwrap();
        }
        let kept: Vec<_> = app.ui.downloads.iter().map(|d| d.params["crs"].clone()).collect();
        assert_eq!(kept, overrides);
    }

    /// Paste Symbology and Paste Layers use what was copied in this session, which a task doesn't
    /// keep: they aren't recorded, and that is said once (#4606).
    #[test]
    fn pasting_what_was_copied_is_not_recorded() {
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        app.record_step("layer.copySymbology", &json!({"layer": 1}), None);
        let before = app.session.notices.len();
        app.record_step("layer.pasteSymbology", &json!({"layer": 2}), None);
        app.record_step("layer.paste", &json!({}), None);
        app.record_step("layer.pasteSymbology", &json!({"layer": 3}), None);
        let steps = app.ws.recording.as_ref().unwrap();
        assert!(steps.iter().all(|s| !s.command.starts_with("layer.paste")), "{steps:?}");
        assert_eq!(app.session.notices.len() - before, 1, "{:?}", app.session.notices);
        // Recording again says it again; a recording without a paste says nothing.
        app.ws.recording_paste_said = false;
        let quiet = app.session.notices.len();
        app.record_step("layer.copySymbology", &json!({"layer": 1}), None);
        assert_eq!(app.session.notices.len(), quiet);
    }

    /// A window read off the frame is a step all the same: the command that reads it, with its box,
    /// not the download that can't be added again (#1330).
    #[test]
    fn a_window_read_off_the_frame_is_recorded_as_the_command_reading_it() {
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        let window = json!({"bbox": "view", "cellSize": 30, "cog": true});
        let p = json!({"id": 1, "url": "https://example.com/data", "name": "W", "request": 7, "window": window});
        app.record_step("layer.addDownload", &p, None);
        let steps = app.ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 1, "{:?}", app.session.notices);
        assert_eq!(steps[0].command, "layer.addUrl");
        assert_eq!(steps[0].params, json!({"url": "https://example.com/data", "name": "W", "bbox": "view", "cellSize": 30, "cog": true}));
        // The rows of a box of a GRIB record (#3055): the range marked on the address goes back
        // to "bytes", so the step reads the same rows again.
        let url = "https://example.com/run/PREC.grb";
        let ranged = rustgis_engine::cmd::layer::ranged_address(url, (88, 4971));
        let p = json!({"id": 2, "url": ranged, "name": "Rain", "request": 8, "window": {"bbox": [-51, -23, -39, -14]}});
        app.record_step("layer.addDownload", &p, None);
        let steps = app.ws.recording.as_ref().unwrap();
        assert_eq!(steps[1].params, json!({"url": url, "bytes": [88, 4971], "name": "Rain", "bbox": [-51, -23, -39, -14]}));
        // An address whose name doesn't say GRIB keeps "format", without which its range is refused.
        let unnamed = "https://example.com/record?id=2";
        let p = json!({"id": 3, "url": rustgis_engine::cmd::layer::ranged_address(unnamed, (0, 87)), "window": {"bbox": [10, 59, 11, 60]}});
        app.record_step("layer.addDownload", &p, None);
        let step = &app.ws.recording.as_ref().unwrap()[2].params;
        assert_eq!(step, &json!({"url": unnamed, "bytes": [0, 87], "format": "grib", "bbox": [10, 59, 11, 60]}));
        assert_eq!(rustgis_engine::cmd::layer::byte_range(step, unnamed), Ok(Some((0, 87))), "replayed, the range is read");
    }

    /// Stopping Record Task while a recordable window/bbox download (`ui.window_reads`) is still
    /// in flight is refused until the read lands, after which the remapped `layer.addUrl` step is
    /// recorded cleanly (#5104).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn stop_recording_waits_for_pending_window_download_and_records_it() {
        use std::sync::atomic::Ordering;
        let _turn = crate::fetching::turn();
        let slow = crate::fetching::slow_ranges(rustgis_engine::data::raster::cog::example(1024, 256));
        let url = format!("{}/scene.tif", slow.origin);
        rustgis_engine::render::rustgis_tiles::cog::info_blocking(&url).unwrap();
        slow.open.store(false, Ordering::Relaxed);

        let mut app = RustGisApp::with_sample();
        app.run("ui.taskRecord", json!({})).unwrap();

        // Plain `layer.addDownload` without window/bbox and secret-bearing window URLs are not
        // recordable, while clean window/bbox downloads are.
        assert!(!app.records_command("layer.addDownload", &json!({"id": 1, "url": "https://example.com/a.geojson"})));
        assert!(app.records_command(
            "layer.addDownload",
            &json!({"url": "https://example.com/scene.tif", "window": {"bbox": "view", "cellSize": 30}})
        ));
        assert!(app.records_command("layer.addDownload", &json!({"url": "https://example.com/scene.tif", "bbox": [0, 0, 1, 1]})));
        assert!(!app.records_command(
            "layer.addDownload",
            &json!({"url": "https://example.com/scene.tif?token=secret", "window": {"bbox": "view"}})
        ));

        // Start a real window download and hold its tile read on the test server.
        app.run("ui.addUrl", json!({"url": url, "bbox": [10.25, 45.5, 10.5, 45.75], "name": "RecordedWindow"})).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while slow.held.load(Ordering::Relaxed) == 0 {
            assert!(std::time::Instant::now() < deadline, "no window range request held");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: wait for held window tile request
        }
        assert!(app.recorded_window_read_name().is_some());
        let err = app.run("ui.taskRecord", json!({"name": "Early"})).unwrap_err();
        assert!(err.contains("still running"), "unexpected stop error: {err}");
        assert!(app.ws.recording.is_some(), "recording must stay active after refused stop");

        // Release the window read and poll until it lands into the map.
        slow.open.store(true, Ordering::Relaxed);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.ui.window_reads.is_empty() {
            assert!(std::time::Instant::now() < deadline, "window read did not land");
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: wait for released window read to land
        }
        assert!(app.recorded_window_read_name().is_none());
        assert!(app.session.map().layer_by_name("RecordedWindow").is_some());

        // Stopping now succeeds and includes the remapped `layer.addUrl` step.
        let done = app.run("ui.taskRecord", json!({"name": "Window Task"})).unwrap();
        assert_eq!(done["recording"], json!(false));
        assert_eq!(done["steps"], json!(1));
        let task = app.session.project.tasks.last().expect("recorded task saved");
        assert_eq!(task.name, "Window Task");
        assert_eq!(task.steps.len(), 1);
        assert_eq!(task.steps[0].command, "layer.addUrl");
        assert_eq!(task.steps[0].params["url"], json!(url));
        assert_eq!(task.steps[0].params["bbox"], json!([10.25, 45.5, 10.5, 45.75]));

        // Cancelling an in-flight window download immediately unblocks stopping Record Task.
        app.run("ui.taskRecord", json!({})).unwrap();
        let cancel_id = app.start_url_download();
        app.ui.recorded_downloads.insert(cancel_id, app.ws.recording_gen);
        app.ui.window_reads.push((
            cancel_id,
            url.clone(),
            json!({"name": "CancelWindow", "window": {"bbox": [10.25, 45.5, 10.5, 45.75]}}),
            Default::default(),
            Default::default(),
            None,
        ));
        assert!(app.run("ui.taskRecord", json!({"name": "Blocked"})).is_err());
        app.cancel_download(cancel_id);
        assert!(app.recorded_window_read_name().is_none());
        let stopped = app.run("ui.taskRecord", json!({"name": "Empty"})).unwrap();
        assert_eq!(stopped["recording"], json!(false));

        // An in-flight vector bbox read (`ui.table_reads`) also blocks Stop Recording until it
        // lands or is cancelled, while a non-bbox or secret-bearing table read does not.
        app.run("ui.taskRecord", json!({})).unwrap();
        let plain_table = app.start_url_download();
        app.ui.recorded_downloads.insert(plain_table, app.ws.recording_gen);
        app.ui.table_reads.push(crate::TableRead {
            id: plain_table,
            url: "https://example.com/data.parquet".into(),
            probe: serde_json::Value::Null,
            params: json!({"name": "TableOnly"}),
            slot: Default::default(),
            rows: None,
        });
        assert!(app.recorded_window_read_name().is_none(), "non-bbox table read must not block Stop");
        app.cancel_download(plain_table);

        let bbox_table = app.start_url_download();
        app.ui.recorded_downloads.insert(bbox_table, app.ws.recording_gen);
        let bbox_slot: crate::Slot<crate::TableReadResult> = Default::default();
        app.ui.table_reads.push(crate::TableRead {
            id: bbox_table,
            url: "https://example.com/roads.fgb".into(),
            probe: serde_json::Value::Null,
            params: json!({"name": "Roads", "bbox": [10.0, 45.0, 11.0, 46.0]}),
            slot: bbox_slot.clone(),
            rows: None,
        });
        assert!(app.recorded_window_read_name().is_some());
        let err = app.run("ui.taskRecord", json!({"name": "EarlyBbox"})).unwrap_err();
        assert!(err.contains("still running"), "unexpected stop error for table_reads bbox: {err}");
        let mut ds = rustgis_engine::data::Dataset::new(
            "Roads",
            rustgis_engine::data::GeometryType::Point,
            vec![rustgis_engine::data::Field::new("n", rustgis_engine::data::FieldType::Integer)],
        );
        ds.push(
            Some(rustgis_engine::data::Geometry::Point(rustgis_engine::data::Coord::new(10.5, 45.5))),
            vec![rustgis_engine::data::Value::Int(1)],
        );
        *bbox_slot.lock().unwrap() = Some(Ok(Some((ds, rustgis_engine::data::ReadReport::default()))));
        app.poll_data_downloads();
        assert!(app.ui.table_reads.is_empty());
        assert!(app.recorded_window_read_name().is_none());
        let done = app.run("ui.taskRecord", json!({"name": "Bbox Task"})).unwrap();
        assert_eq!(done["recording"], json!(false));
        assert_eq!(done["steps"], json!(1));
        let task = app.session.project.tasks.last().expect("recorded bbox task");
        assert_eq!(task.steps[0].command, "layer.addUrl");
        assert_eq!(task.steps[0].params["url"], json!("https://example.com/roads.fgb"));
        assert_eq!(task.steps[0].params["bbox"], json!([10.0, 45.0, 11.0, 46.0]));

        // #5114 (1): A bbox `layer.addUrl` queued earlier in the same UI pass (before `logic()`
        // drains `take_url_requests`) blocks Stop Recording when queued during this recording,
        // transfers recording ownership through `drain_url_requests()` into `table_reads`, and a
        // pre-existing queued bbox request neither blocks Stop nor inherits recording ownership.
        let pre_url = format!("{}/pre.fgb", slow.origin);
        let active_url = format!("{}/active.fgb", slow.origin);
        slow.open.store(false, Ordering::Relaxed);
        let pre_queued = app.run("layer.addUrl", json!({"url": pre_url, "bbox": [1.0, 2.0, 3.0, 4.0]})).unwrap();
        assert_eq!(pre_queued["pending"], json!(true));
        app.run("ui.taskRecord", json!({})).unwrap();
        assert!(app.recorded_window_read_name().is_none(), "pre-existing queued bbox URL must not block Stop");

        let active_queued = app.run("layer.addUrl", json!({"url": active_url, "bbox": [10.0, 45.0, 11.0, 46.0]})).unwrap();
        assert_eq!(active_queued["pending"], json!(true));
        assert!(app.recorded_window_read_name().is_some());
        let err = app.run("ui.taskRecord", json!({"name": "EarlyQueued"})).unwrap_err();
        assert!(err.contains("still running"), "unexpected stop error for queued bbox layer.addUrl: {err}");

        // Exercise the production `drain_url_requests()` path used by `logic()`.
        app.drain_url_requests();
        assert!(app.ui.recorded_url_requests.is_empty());
        assert_eq!(app.ui.table_reads.len(), 2);
        let pre_id = app.ui.table_reads.iter().find(|t| t.url == pre_url).expect("drained pre table read").id;
        let active_id = app.ui.table_reads.iter().find(|t| t.url == active_url).expect("drained active table read").id;
        assert_eq!(app.ui.recorded_downloads.get(&pre_id), None, "pre-existing drained read must not inherit recording owner");
        assert_eq!(
            app.ui.recorded_downloads.get(&active_id),
            Some(&app.ws.recording_gen),
            "active drained read must transfer recording owner"
        );
        assert!(app.recorded_window_read_name().is_some(), "Stop must remain blocked after draining active queued read");
        assert!(app.run("ui.taskRecord", json!({"name": "StillRunning"})).is_err());

        // Cancelling only the active read unblocks Stop even while the pre-existing read remains.
        app.cancel_download(active_id);
        assert!(app.recorded_window_read_name().is_none(), "pre-existing drained read must not block Stop");
        let stopped = app.run("ui.taskRecord", json!({"name": "AfterQueuedDrain"})).unwrap();
        assert_eq!(stopped["recording"], json!(false));
        app.cancel_download(pre_id);

        // Re-issuing the same bbox `layer.addUrl` after recording starts joins the existing queued
        // request without creating a new key, and must still assign recording ownership (#5114).
        let join_url = format!("{}/join.fgb", slow.origin);
        let join_params = json!({"url": join_url, "bbox": [2.0, 3.0, 4.0, 5.0]});
        let first_join = app.run("layer.addUrl", join_params.clone()).unwrap();
        assert_eq!(first_join["pending"], json!(true));
        let keys_before_join = app.session.queued_url_keys();
        app.run("ui.taskRecord", json!({})).unwrap();
        assert!(app.recorded_window_read_name().is_none(), "unjoined pre-existing queued URL must not block Stop");
        let second_join = app.run("layer.addUrl", join_params).unwrap();
        assert_eq!(second_join["pending"], json!(true));
        assert_eq!(app.session.queued_url_keys(), keys_before_join, "same request joined without a new key");
        assert!(app.recorded_window_read_name().is_some(), "joining an existing queued request during recording must block Stop");
        app.drain_url_requests();
        assert_eq!(app.ui.table_reads.len(), 1);
        let joined_id = app.ui.table_reads[0].id;
        assert_eq!(app.ui.recorded_downloads.get(&joined_id), Some(&app.ws.recording_gen));
        assert!(app.recorded_window_read_name().is_some());
        app.cancel_download(joined_id);
        let stopped = app.run("ui.taskRecord", json!({"name": "AfterJoinedDrain"})).unwrap();
        assert_eq!(stopped["recording"], json!(false));
        slow.open.store(true, Ordering::Relaxed);

        // #5114 (2): A pre-existing or earlier-session bbox read neither blocks Stop Recording
        // nor appends a step into an unrelated recording when it lands.
        let pre_table = app.start_url_download();
        let pre_slot: crate::Slot<crate::TableReadResult> = Default::default();
        app.ui.table_reads.push(crate::TableRead {
            id: pre_table,
            url: "https://example.invalid/pre_existing.fgb".into(),
            probe: serde_json::Value::Null,
            params: json!({"name": "PreExisting", "bbox": [5.0, 5.0, 6.0, 6.0]}),
            slot: pre_slot.clone(),
            rows: None,
        });
        let stale_gen = app.ws.recording_gen;
        let stale_table = app.start_url_download();
        app.ui.recorded_downloads.insert(stale_table, stale_gen);
        let stale_slot: crate::Slot<crate::TableReadResult> = Default::default();
        app.ui.table_reads.push(crate::TableRead {
            id: stale_table,
            url: "https://example.invalid/earlier_session.fgb".into(),
            probe: serde_json::Value::Null,
            params: json!({"name": "EarlierSession", "bbox": [7.0, 7.0, 8.0, 8.0]}),
            slot: stale_slot.clone(),
            rows: None,
        });
        app.run("ui.taskRecord", json!({})).unwrap();
        assert_ne!(app.ws.recording_gen, stale_gen);
        assert!(app.recorded_window_read_name().is_none(), "pre-existing and earlier-session reads must not block Stop");
        for (name, slot) in [("PreExisting", pre_slot), ("EarlierSession", stale_slot)] {
            let mut ds = rustgis_engine::data::Dataset::new(
                name,
                rustgis_engine::data::GeometryType::Point,
                vec![rustgis_engine::data::Field::new("n", rustgis_engine::data::FieldType::Integer)],
            );
            ds.push(
                Some(rustgis_engine::data::Geometry::Point(rustgis_engine::data::Coord::new(5.5, 5.5))),
                vec![rustgis_engine::data::Value::Int(1)],
            );
            *slot.lock().unwrap() = Some(Ok(Some((ds, rustgis_engine::data::ReadReport::default()))));
        }
        app.poll_data_downloads();
        assert!(app.session.map().layer_by_name("PreExisting").is_some());
        assert!(app.session.map().layer_by_name("EarlierSession").is_some());
        assert!(app.ws.recording.as_ref().unwrap().is_empty(), "unrelated reads must not enter active recording");
        let stopped = app.run("ui.taskRecord", json!({"name": "UnrelatedEmpty"})).unwrap();
        assert_eq!(stopped["recording"], json!(false));
        assert_eq!(stopped["steps"], json!(0));
    }

    #[test]
    fn a_landed_vector_area_adds_its_layer_and_records_the_read() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, ReadReport, Value};
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        let url = "https://example.com/roads.fgb";
        let params = json!({"url": url, "bbox": [1, 2, 3, 4], "where": "kind = 2", "name": "Area"});
        let mut rows = Dataset::new("areas", GeometryType::Point, vec![Field::new("kind", FieldType::Integer)]);
        rows.push(Some(Geometry::Point(Coord::new(2.0, 3.0))), vec![Value::Int(2)]);
        let id = app.session.download_started();
        app.add_landed_read(
            crate::serviceui::Landed { id, url: url.into(), params: params.clone(), origin: None },
            rows,
            ReadReport::default(),
        );
        let layer = app.session.map().layer_by_name("Area").unwrap();
        assert_eq!(layer.dataset.features.value(0, 0), &Value::Int(2));
        let steps = app.ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 1);
        let step = &steps[0];
        assert_eq!(step.command, "layer.addUrl");
        assert_eq!(step.params, params);
        // A filter naming a password's field isn't recorded: the step is left out whole.
        let private = json!({"url": url, "bbox": [1, 2, 3, 4], "where": "\"Password\" = 'fixture'", "name": "Private"});
        let mut rows = Dataset::new("areas", GeometryType::Point, vec![Field::new("Password", FieldType::Text)]);
        rows.push(Some(Geometry::Point(Coord::new(2.0, 3.0))), vec![Value::Text("fixture".into())]);
        let mark = app.session.notice_mark();
        let id = app.session.download_started();
        app.add_landed_read(crate::serviceui::Landed { id, url: url.into(), params: private, origin: None }, rows, ReadReport::default());
        assert!(app.session.map().layer_by_name("Private").is_some());
        assert_eq!(app.ws.recording.as_ref().unwrap().len(), 1);
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("isn't recorded")));
    }

    /// A box of a GeoParquet by its address is read with the `"columns"` asked for, off the frame
    /// (#4632): the read says the path the file hasn't, and lands as a layer, which refuses
    /// `"columns"` for a table's rows only.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_vector_area_is_read_with_its_columns_off_the_frame() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
        let _turn = crate::fetching::turn();
        let mut points = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        points.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![Value::Text("a".into())]);
        points.push(Some(Geometry::Point(Coord::new(9.0, 9.0))), vec![Value::Text("b".into())]);
        let slow = crate::fetching::slow_ranges(rustgis_engine::data::source::parquet::write(&points).unwrap());
        let mut app = RustGisApp::with_sample();
        let mark = app.session.notice_mark();
        let p = json!({"url": format!("{}/pts.parquet", slow.origin), "bbox": [0, 0, 5, 5], "columns": ["nope"], "name": "Named"});
        app.add_url(&p, None, None).unwrap();
        assert_eq!(app.ui.table_reads.len(), 1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.session.map().layer_by_name("Named").is_none() {
            assert!(std::time::Instant::now() < deadline, "the area wasn't read: {:?}", app.session.notices_since(mark));
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the area is read off the frame
        }
        let layer = app.session.map().layer_by_name("Named").unwrap();
        assert_eq!(layer.dataset.features.len(), 1);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("1 column asked for isn't in the file: nope")), "{said:?}");
    }

    /// A GrADS data file by its address with its descriptor given as text (`"ctl"`, #3888): the
    /// app's download keeps the text, so the file is read with it off the frame and lands as a grid.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_grads_data_files_download_keeps_the_descriptor_given() {
        let _turn = crate::fetching::turn();
        let cells: [u16; 12] = [0, 603, 0, 1, 2, 0, 0, 9, 0, 0, 7, 0];
        let server = crate::fetching::slow_ranges(cells.iter().flat_map(|v| v.to_le_bytes()).collect());
        let ctl = "DSET ^S1.bin\nOPTIONS yrev\nUNDEF 0\nXDEF 4 LINEAR 278.00 0.5\nYDEF 3 LINEAR -44.95 0.25\n\
            ZDEF 1 LEVELS 1\nTDEF 1 LINEAR 00Z01JAN2000 1dy\nVARS 1\nrr 0 -1,40,2,1 rain\nENDVARS\n";
        let mut app = RustGisApp::with_sample();
        let mark = app.session.notice_mark();
        // Read options it doesn't read reach the command, which says them ignored once.
        let p = json!({"url": format!("{}/S1.bin", server.origin), "ctl": ctl, "name": "given", "where": "rr > 0", "cellSize": 2, "start": "2000-01-01"});
        app.add_url(&p, None, None).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.session.map().layer_by_name("given").is_none() {
            assert!(std::time::Instant::now() < deadline, "the file wasn't added: {:?}", app.session.notices_since(mark));
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the download lands and is read off the frame
        }
        let grid = app
            .session
            .map()
            .layer_by_name("given")
            .and_then(|l| l.raster.as_ref())
            .and_then(|r| r.preview_ok("test fixture").cloned())
            .unwrap();
        assert_eq!((grid.width, grid.height, grid.value(0, 1, 0)), (4, 3, Some(603.0)));
        let unread = "S1.bin: \"where\", \"cellSize\", \"start\" given aren't applied: a GrADS data file is read whole with the descriptor given (\"ctl\")";
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.iter().filter(|t| t.ends_with(unread)).count(), 1, "{said:?}");
        assert!(!said.iter().any(|t| t.contains("ignores ")), "{said:?}");

        // Direct ui.addUrl enforces the engine's ctl refusal rules before probing or downloading.
        for bad in [
            json!({"url": format!("{}/S1.bin", server.origin), "ctl": ctl, "cube": true, "whole": true}),
            json!({"url": format!("{}/S1.bin", server.origin), "ctl": ctl, "layers": ["a"]}),
            json!({"url": format!("{}/S1.bin", server.origin), "ctl": 5}),
            json!({"url": format!("{}/S1.ctl", server.origin), "ctl": ctl}),
        ] {
            assert!(app.add_url(&bad, None, None).is_err(), "{bad}");
        }
        assert!(app.ui.downloads.is_empty());
        assert!(app.ui.cog_probes.is_empty());
    }

    /// An area read asked anonymously in text (`"true"`, as the engine reads it) stays anonymous
    /// through the read off the frame.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_vector_area_keeps_anonymous_given_as_text() {
        // Its read starts on a worker: one fetching test at a time.
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::with_sample();
        let p = json!({"url": "http://127.0.0.1:1/roads.fgb", "bbox": [1, 2, 3, 4], "anonymous": "true"});
        app.add_url(&p, None, None).unwrap();
        assert_eq!(app.ui.table_reads.len(), 1);
        assert_eq!(app.ui.table_reads[0].params["anonymous"], true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.ui.table_reads[0].slot.lock().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for area read worker");
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: wait for area read worker to finish before releasing fetcher lock
        }
    }

    /// `ui.addUrl` with `"bbox"`: a slow server doesn't hold the
    /// frame, and the layer lands when the read does (#1330).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_window_is_read_off_the_frame_and_added_when_it_lands() {
        use std::sync::atomic::Ordering;
        let _turn = crate::fetching::turn();
        // With the header in hand only the window's tiles wait: those a read on the frame would hold
        // it for, for the server's 20 s. Without it, the header waits first.
        for header_read in [true, false] {
            let slow = crate::fetching::slow_ranges(rustgis_engine::data::raster::cog::example(1024, 256));
            let mut h = egui_kittest::Harness::builder().build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                },
                RustGisApp::with_sample(),
            );
            let url = format!("{}/scene.tif", slow.origin);
            if header_read {
                rustgis_engine::render::rustgis_tiles::cog::info_blocking(&url).unwrap();
            }
            slow.open.store(false, Ordering::Relaxed);
            let p = json!({"url": url, "bbox": [10.25, 45.5, 10.5, 45.75], "name": "Window"});
            let asked = std::time::Instant::now();
            h.state_mut().run("ui.addUrl", p).unwrap();
            assert!(asked.elapsed() < std::time::Duration::from_secs(5), "asking for it held the frame");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while slow.held.load(Ordering::Relaxed) == 0 {
                assert!(std::time::Instant::now() < deadline, "no request held");
                let frame = std::time::Instant::now();
                h.step();
                assert!(frame.elapsed() < std::time::Duration::from_secs(5), "the read held the frame");
                std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy pacing while the window read is held
            }
            let frame = std::time::Instant::now();
            h.step();
            assert!(frame.elapsed() < std::time::Duration::from_secs(5), "the read held the frame");
            assert!(h.state().session.map().layer_by_name("Window").is_none());
            assert_eq!(h.state().ui.window_reads.len(), 1);
            slow.open.store(true, Ordering::Relaxed);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while h.state().session.map().layer_by_name("Window").is_none() {
                assert!(std::time::Instant::now() < deadline, "timed out waiting: {:?}", h.state().session.notices);
                h.step();
                std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the window layer
            }
            let app = h.state();
            assert!(app.ui.window_reads.is_empty());
            let data =
                app.session.map().layer_by_name("Window").and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
            assert_eq!((data.width, data.height), (256, 256));
            assert!(app.session.notices.iter().any(|n| n.text.starts_with("Window: a 256 × 256 window")), "{:?}", app.session.notices);
        }
    }

    /// Windows under way are bounded, as each holds a thread (#1330).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn too_many_windows_under_way_are_refused() {
        let mut app = RustGisApp::with_sample();
        for _ in 0..crate::MAX_WINDOW_READS {
            app.ui.window_reads.push((0, String::new(), serde_json::Value::Null, Default::default(), Default::default(), None));
        }
        let e = app.run("ui.addUrl", json!({"url": "https://x.org/a.tif?token=hidden-1330", "bbox": [1, 2, 3, 4]})).unwrap_err();
        assert!(e.contains("x.org/a.tif") && e.contains("16 windows") && !e.contains("hidden-1330"), "{e}");
        assert_eq!(app.ui.window_reads.len(), crate::MAX_WINDOW_READS);
    }

    /// Whole-file download workers must leave at least `WINDOW_READS_KEPT_FOR_WINDOWS` places open
    /// for COG window reads instead of filling the shared pool and locking windows out (#4965).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn whole_file_reads_leave_places_for_windows() {
        use std::sync::atomic::Ordering;
        let reading = crate::WINDOW_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = RustGisApp::with_sample();
        let page_share = crate::MAX_WINDOW_READS - crate::WINDOW_READS_KEPT_FOR_WINDOWS;
        for i in 0..page_share {
            let id = app.session.download_started();
            let landed =
                crate::serviceui::Landed { id, url: format!("https://x.org/page-{i}.pdf"), params: serde_json::Value::Null, origin: None };
            app.ui.page_reads.push((landed, crate::PageRead::default(), Default::default()));
        }
        // Further whole-file downloads must queue rather than taking the places reserved for windows.
        for i in 0..crate::WINDOW_READS_KEPT_FOR_WINDOWS {
            let id = app.session.download_started();
            let landed =
                crate::serviceui::Landed { id, url: format!("https://x.org/extra-{i}.pdf"), params: serde_json::Value::Null, origin: None };
            app.draw_page(landed, Vec::new(), (format!("extra-{i}.pdf"), None, true, false));
        }
        let res = app.run("ui.addUrl", json!({"url": "https://x.org/a.tif", "bbox": [1, 2, 3, 4]}));
        let windows = app.ui.window_reads.len();
        // Cancel any spawned threads before dropping WINDOW_TURN so none touch the network or decode.
        for (_, _, _, _, left, _) in app.ui.window_reads.drain(..) {
            left.store(true, Ordering::Relaxed);
        }
        for (_, _, left) in app.ui.page_reads.drain(..) {
            left.store(true, Ordering::Relaxed);
        }
        drop(reading);
        assert!(res.is_ok(), "COG window read was refused: {res:?}");
        assert_eq!(windows, 1);
    }

    /// Once whole-file download workers reach their share, further landed downloads queue in
    /// `page_queue` (and stay listed under way) even while `windows_held()` is below
    /// `MAX_WINDOW_READS` (#4965).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_page_waits_when_its_share_is_taken() {
        use std::sync::atomic::Ordering;
        let reading = crate::WINDOW_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = RustGisApp::with_sample();
        let page_share = crate::MAX_WINDOW_READS - crate::WINDOW_READS_KEPT_FOR_WINDOWS;
        let mut kept_slot = None;
        let mut first_id = 0;
        for i in 0..page_share {
            let id = app.session.download_started();
            let slot = crate::PageRead::default();
            if i == 0 {
                first_id = id;
                kept_slot = Some(slot.clone());
            }
            let landed =
                crate::serviceui::Landed { id, url: format!("https://x.org/page-{i}.pdf"), params: serde_json::Value::Null, origin: None };
            app.ui.page_reads.push((landed, slot, Default::default()));
        }
        let queued_id = app.session.download_started();
        let landed = crate::serviceui::Landed {
            id: queued_id,
            url: "https://x.org/queued.pdf".into(),
            params: serde_json::Value::Null,
            origin: None,
        };
        let started = app.draw_page(landed, Vec::new(), ("queued.pdf".into(), None, true, false));
        let held_before = app.windows_held();
        let queued_before = app.ui.page_queue.iter().any(|(l, ..)| l.id == queued_id);
        let listed_before = app.downloads_under_way().iter().any(|d| d.id == queued_id);
        // Polling while still at the page share keeps it queued.
        app.poll_data_downloads();
        let still_queued_at_share = app.ui.page_queue.iter().any(|(l, ..)| l.id == queued_id);
        // Cancelling a page whose thread still runs keeps its page place until that thread ends.
        app.cancel_download(first_id);
        app.poll_data_downloads();
        let still_queued_while_ending = app.ui.page_queue.iter().any(|(l, ..)| l.id == queued_id);
        // Once the cancelled page's thread ends, the queued download takes the freed place.
        drop(kept_slot);
        app.poll_data_downloads();
        let drained_after_end = app.ui.page_queue.is_empty() && app.ui.page_reads.iter().any(|(l, ..)| l.id == queued_id);
        for (_, _, left) in app.ui.page_reads.drain(..) {
            left.store(true, Ordering::Relaxed);
        }
        drop(reading);
        assert!(!started, "draw_page should queue once the page share is full");
        assert!(held_before < crate::MAX_WINDOW_READS, "held={held_before}");
        assert!(queued_before, "landed download should be in page_queue");
        assert!(listed_before, "queued download should stay listed under way");
        assert!(still_queued_at_share, "poll should not drain page_queue while at page share");
        assert!(still_queued_while_ending, "cancelled ending page thread should still count toward page share");
        assert!(drained_after_end, "queued download should start once a page place frees");
    }

    /// A window or page cancelled while its thread goes on keeps its place until the thread ends
    /// (#3539): Cancel doesn't let more threads run than the limit.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_cancelled_window_holds_its_place_until_its_thread_ends() {
        let mut app = RustGisApp::with_sample();
        for _ in 0..crate::MAX_WINDOW_READS - 2 {
            app.ui.window_reads.push((0, String::new(), serde_json::Value::Null, Default::default(), Default::default(), None));
        }
        // Each thread holds its slot until it ends.
        let (window, page) = (app.session.download_started(), app.session.download_started());
        let window_slot: crate::Slot<Result<rustgis_engine::cmd::layer::CogWindow, String>> = Default::default();
        let window_thread = window_slot.clone();
        app.ui.window_reads.push((window, "https://x.org/b.tif".into(), serde_json::Value::Null, window_slot, Default::default(), None));
        let page_slot: crate::PageRead = Default::default();
        let page_thread = page_slot.clone();
        let landed =
            crate::serviceui::Landed { id: page, url: "https://x.org/c.pdf".into(), params: serde_json::Value::Null, origin: None };
        app.ui.page_reads.push((landed, page_slot, Default::default()));
        app.cancel_download(window);
        app.cancel_download(page);
        assert_eq!((app.ui.window_reads.len(), app.ui.page_reads.len()), (crate::MAX_WINDOW_READS - 2, 0));
        let e = app.run("ui.addUrl", json!({"url": "https://x.org/a.tif", "bbox": [1, 2, 3, 4]})).unwrap_err();
        assert!(e.contains("16 windows"), "{e}");
        // Their threads end: their places are given back.
        drop(window_thread);
        assert_eq!(app.windows_held(), crate::MAX_WINDOW_READS - 1);
        drop(page_thread);
        assert_eq!(app.windows_held(), crate::MAX_WINDOW_READS - 2);
    }

    /// A window still waiting for its turn when its project closes gives up its place at once, and
    /// isn't read (#1330).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_window_waiting_when_its_project_closes_isnt_read() {
        use std::sync::atomic::Ordering;
        let _turn = crate::fetching::turn();
        let slow = crate::fetching::slow_ranges(rustgis_engine::data::raster::cog::example(1024, 256));
        slow.open.store(false, Ordering::Relaxed);
        let mut app = RustGisApp::with_sample();
        // Another window's read has the turn, and keeps it throughout.
        let reading = crate::WINDOW_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let url = format!("{}/scene.tif", slow.origin);
        app.run("ui.addUrl", json!({"url": url, "bbox": [10.25, 45.5, 10.5, 45.75], "name": "Left"})).unwrap();
        app.run("project.new", json!({})).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.ui.window_reads.is_empty() {
            assert!(std::time::Instant::now() < deadline, "its place wasn't given up");
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for abandoned window cleanup
        }
        drop(reading);
        assert_eq!(slow.held.load(Ordering::Relaxed), 0, "nothing is asked of the server");
        let said = |n: &rustgis_engine::Notice| n.text.contains("scene.tif") && n.text.contains("before its read began");
        assert!(app.session.notices.iter().any(said), "{:?}", app.session.notices);
    }

    /// Cancel stops a window's read waiting on a slow server's tiles within a moment: the next
    /// read may take its turn, the read is said cancelled, and nothing is added when the tiles
    /// come in after all.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_cancelled_window_gives_up_its_turn_at_once() {
        use std::sync::atomic::Ordering;
        let _turn = crate::fetching::turn();
        let slow = crate::fetching::slow_ranges(rustgis_engine::data::raster::cog::example(1024, 256));
        let url = format!("{}/scene.tif", slow.origin);
        // The header in hand: only the tiles wait, for the server's 20 s.
        rustgis_engine::render::rustgis_tiles::cog::info_blocking(&url).unwrap();
        slow.open.store(false, Ordering::Relaxed);
        let mut app = RustGisApp::with_sample();
        app.run("ui.addUrl", json!({"url": url, "bbox": [10.25, 45.5, 10.5, 45.75], "name": "Cancelled"})).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while slow.held.load(Ordering::Relaxed) == 0 {
            assert!(std::time::Instant::now() < deadline, "no request held");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for a held range request
        }
        let under_way = app.downloads_under_way();
        assert!(under_way.len() == 1 && under_way[0].shown.contains("scene.tif") && under_way[0].progress.is_none(), "{under_way:?}");
        app.cancel_download(under_way[0].id);
        assert!(app.ui.window_reads.is_empty() && app.downloads_under_way().is_empty());
        let said = |n: &rustgis_engine::Notice| n.text.contains("scene.tif") && n.text.contains("cancelled") && !n.error;
        assert!(app.session.notices.iter().any(said), "{:?}", app.session.notices);
        // The server still holds the tiles, but the read's turn is free within a moment.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while crate::WINDOW_TURN.try_lock().is_err() {
            assert!(std::time::Instant::now() < deadline, "the cancelled read kept its turn");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the cancelled window turn
        }
        slow.open.store(true, Ordering::Relaxed);
        for _ in 0..25 {
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy settling delay after releasing cancelled window reads
        }
        assert!(app.session.map().layer_by_name("Cancelled").is_none());
    }

    /// The rows of a box of a GRIB record (`"bytes"` with `"bbox"`, #3055) are read off the frame
    /// as a window is, the range marked on the address: listed with how much of their requests has
    /// come, and Cancel drops them, said, with nothing added once the server answers after all.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn the_rows_of_a_grib_record_are_read_off_the_frame_and_cancelled() {
        use std::sync::atomic::Ordering;
        let _turn = crate::fetching::turn();
        let slow = crate::fetching::slow_ranges(vec![0; 8192]);
        slow.open.store(false, Ordering::Relaxed);
        let mut app = RustGisApp::with_sample();
        let url = format!("{}/run/PREC.grb", slow.origin);
        let asked = std::time::Instant::now();
        let p = json!({"url": url, "bytes": [0, 8191], "bbox": [10.6, 22.7, 12.4, 25.3], "name": "Rows"});
        app.run("ui.addUrl", p).unwrap();
        assert!(asked.elapsed() < std::time::Duration::from_secs(5), "asking for it held the frame");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while slow.held.load(Ordering::Relaxed) == 0 {
            assert!(std::time::Instant::now() < deadline, "no request held");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: polling for the held first read
        }
        let under_way = app.downloads_under_way();
        assert_eq!(under_way.len(), 1, "{under_way:?}");
        assert!(under_way[0].shown.contains("PREC.grb") && under_way[0].progress.is_some(), "{under_way:?}");
        assert!(app.ui.window_reads[0].1.contains(rustgis_engine::render::rustgis_tiles::cache::RANGE), "{}", app.ui.window_reads[0].1);
        app.cancel_download(under_way[0].id);
        assert!(app.ui.window_reads.is_empty() && app.downloads_under_way().is_empty());
        let said = |n: &rustgis_engine::Notice| n.text.contains("PREC.grb") && n.text.contains("cancelled") && !n.error;
        assert!(app.session.notices.iter().any(said), "{:?}", app.session.notices);
        // The server answers after all: the read's thread ends (its turn comes free once it has
        // landed whatever it read, or given up), and only then is nothing added looked for.
        slow.open.store(true, Ordering::Relaxed);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::WINDOW_TURN.try_lock().is_err() {
            assert!(std::time::Instant::now() < deadline, "the cancelled read never ended");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: polling for the cancelled read's thread to end
        }
        app.poll_data_downloads();
        assert!(app.ui.window_reads.is_empty() && app.downloads_under_way().is_empty());
        assert!(app.session.map().layer_by_name("Rows").is_none());
    }

    /// Cancel drops a whole file's download as one that failed: said, and not added when its
    /// bytes come in after all.
    #[test]
    fn a_cancelled_download_isnt_added_when_it_lands() {
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::sync::{Arc, Mutex};
        let _turn = crate::fetching::turn();
        // The fetcher is the process's: put back however the test ends.
        struct Fetcher;
        impl Drop for Fetcher {
            fn drop(&mut self) {
                cache::clear_fetcher();
            }
        }
        let held = Arc::new(Mutex::new(Vec::<cache::Done>::new()));
        let callbacks = held.clone();
        cache::set_fetcher(move |_, done| callbacks.lock().unwrap().push(done));
        let _fetcher = Fetcher;
        let mut app = RustGisApp::with_sample();
        app.run("ui.addUrl", json!({"url": "https://cancel.invalid/places.geojson", "name": "Cancelled download"})).unwrap();
        assert_eq!(held.lock().unwrap().len(), 1, "one fetch for the file");
        let under_way = app.downloads_under_way();
        assert!(under_way.len() == 1 && under_way[0].shown.contains("places.geojson") && under_way[0].progress.is_some(), "{under_way:?}");
        app.cancel_download(under_way[0].id);
        assert!(app.ui.downloads.is_empty() && app.downloads_under_way().is_empty());
        let said = |n: &rustgis_engine::Notice| n.text.contains("places.geojson") && n.text.contains("cancelled");
        assert!(app.session.notices.iter().any(said), "{:?}", app.session.notices);
        held.lock().unwrap().pop().unwrap()(Ok(br#"{"type":"Point","coordinates":[1,2]}"#.to_vec()));
        app.poll_data_downloads();
        assert!(app.session.map().layer_by_name("Cancelled download").is_none());
    }

    /// A GRIB download's read looks at its Cancel as it goes: once cancelled, it stops and says so
    /// rather than reading on to its end with the turn held.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_cancelled_grib_read_stops() {
        use std::sync::atomic::{AtomicBool, Ordering};
        // A GRIB2 message whose length runs past these bytes: read through, it is cut short.
        let mut bytes = b"GRIB\0\0\0\x02".to_vec();
        bytes.extend(1000u64.to_be_bytes());
        bytes.resize(64, 0);
        let bytes = std::sync::Arc::new(bytes);
        let left = std::sync::Arc::new(AtomicBool::new(false));
        let read = crate::read_download("t.grb", &bytes, (None, true, false), &serde_json::Value::Null, &left).err().unwrap();
        assert!(!read.contains("cancel"), "{read}");
        left.store(true, Ordering::Relaxed);
        let cancelled = crate::read_download("t.grb", &bytes, (None, true, false), &serde_json::Value::Null, &left).err().unwrap();
        assert!(cancelled.to_lowercase().contains("cancel"), "{cancelled}");
    }

    /// A window worker's data progress follows its Cancel, while success and another failure keep
    /// their own answers.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_window_read_installs_its_cancel_probe() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let leaving = Arc::new(AtomicBool::new(false));
        let address = "https://example.com/run.grb";
        let read = crate::window_read(&leaving, || Ok(7));
        assert_eq!(read, Ok(7));

        // A GRIB2 message whose length runs past these bytes: the real reader checks Cancel while
        // it searches the cut-short message.
        let mut bytes = b"GRIB\0\0\0\x02".to_vec();
        bytes.extend(1000u64.to_be_bytes());
        bytes.resize(64, 0);
        let stopped = crate::window_read(&leaving, || {
            leaving.store(true, Ordering::Relaxed);
            rustgis_engine::data::raster::grib::read_bytes(&bytes, "run.grb")
                .map(|_| ())
                .map_err(|e| rustgis_engine::sources::message_with_address(address, &e.to_string()))
        });
        assert_eq!(
            stopped,
            Err("given up during its read: its project was closed, or more than 64 downloads started after it".to_string())
        );

        let failed = crate::window_read(&leaving, || Err::<(), _>("the record is damaged".to_string()));
        assert_eq!(failed, Err("the record is damaged".to_string()));
    }

    /// A downloaded Parquet file is read on a thread before it is added, as a PDF's page is drawn
    /// (#3539): its table lands with the columns its add asked for.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_downloaded_parquet_table_is_read_off_the_frame() {
        use rustgis_engine::data::{Dataset, Feature, Field, FieldType, GeometryType, Value as V};
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("a", FieldType::Integer), Field::new("b", FieldType::Text)]);
        for i in 0..3u64 {
            ds.features.push_row(Feature::new(i + 1, None, vec![V::Int(i as i64), V::Text("x".into())]));
        }
        let bytes = rustgis_engine::data::source::parquet::write(&ds).unwrap();
        let mut app = RustGisApp::with_sample();
        let (id, url) = (app.session.download_started(), "https://x.org/t.parquet");
        app.ui.downloads.push(crate::Download {
            id,
            url: url.into(),
            params: json!({"url": url, "fields": ["a"]}),
            slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(bytes)))),
            progress: Default::default(),
            reach: Default::default(),
        });
        // The read waits for its turn while this test holds it, so it can't land before it is looked at.
        let reading = crate::WINDOW_TURN.lock().unwrap_or_else(|e| e.into_inner());
        app.poll_data_downloads();
        assert_eq!(app.ui.page_reads.len(), 1, "read off the frame");
        let tables = |app: &RustGisApp| app.session.project.tables.iter().filter(|t| t.dataset.name == "t").count();
        assert_eq!(tables(&app), 0);
        drop(reading);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.ui.page_reads.is_empty() {
            assert!(std::time::Instant::now() < deadline, "the table wasn't read");
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the read's thread result, which has no signal of its own
        }
        let table = app.session.project.tables.iter().find(|t| t.dataset.name == "t").expect("the table is added");
        let fields: Vec<&str> = table.dataset.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!((fields, table.dataset.features.len()), (vec!["a"], 3));
    }

    /// A PDF download's page waiting for its turn to be drawn is cancelled like a download: taken
    /// off the list at once, said cancelled, and not added when its turn comes (#2336).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_cancelled_pdf_page_isnt_added_when_its_turn_comes() {
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::sync::{Arc, Mutex};
        let _turn = crate::fetching::turn();
        struct Fetcher;
        impl Drop for Fetcher {
            fn drop(&mut self) {
                cache::clear_fetcher();
            }
        }
        let held = Arc::new(Mutex::new(Vec::<cache::Done>::new()));
        let callbacks = held.clone();
        cache::set_fetcher(move |_, done| callbacks.lock().unwrap().push(done));
        let _fetcher = Fetcher;
        // A one-page PDF of a 72 × 36 point page, with its cross-reference table.
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 36] >>",
        ];
        let mut pdf = String::from("%PDF-1.7\n");
        let mut at = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            at.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
        }
        let xref = pdf.len();
        pdf.push_str("xref\n0 4\n0000000000 65535 f \n");
        for a in at {
            pdf.push_str(&format!("{a:010} 00000 n \n"));
        }
        pdf.push_str(&format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"));
        let late = pdf.clone().into_bytes();
        let mut app = RustGisApp::with_sample();
        app.run("ui.addUrl", json!({"url": "https://cancel.invalid/sheet.pdf", "name": "Cancelled sheet"})).unwrap();
        // The page waits for its turn while this test holds it.
        let reading = crate::WINDOW_TURN.lock().unwrap_or_else(|e| e.into_inner());
        held.lock().unwrap().pop().unwrap()(Ok(pdf.into_bytes()));
        app.poll_data_downloads();
        assert_eq!(app.ui.page_reads.len(), 1, "drawn off the frame");
        let under_way = app.downloads_under_way();
        assert!(under_way.len() == 1 && under_way[0].shown.contains("sheet.pdf"), "{under_way:?}");
        app.cancel_download(under_way[0].id);
        assert!(app.ui.page_reads.is_empty() && app.downloads_under_way().is_empty());
        let said = |n: &rustgis_engine::Notice| n.text.contains("sheet.pdf") && n.text.contains("cancelled");
        assert!(app.session.notices.iter().any(said), "{:?}", app.session.notices);
        drop(reading);
        for _ in 0..10 {
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the given-up draw's thread lands into a slot no list holds
        }
        assert!(app.session.map().layer_by_name("Cancelled sheet").is_none());
        // A page drawn already when Cancel comes isn't added either.
        app.run("ui.addUrl", json!({"url": "https://cancel.invalid/late.pdf", "name": "Late sheet"})).unwrap();
        // Held again while the page is looked at, so its thread can't draw it and have this same poll take it.
        let reading = crate::WINDOW_TURN.lock().unwrap_or_else(|e| e.into_inner());
        held.lock().unwrap().pop().unwrap()(Ok(late));
        app.poll_data_downloads();
        assert_eq!(app.ui.page_reads.len(), 1, "drawn off the frame");
        drop(reading);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.ui.page_reads.first().is_some_and(|(_, slot, _)| slot.lock().unwrap().is_none()) {
            assert!(std::time::Instant::now() < deadline, "the page wasn't drawn");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the drawing thread's result, which has no signal of its own
        }
        app.cancel_download(app.downloads_under_way()[0].id);
        app.poll_data_downloads();
        assert!(app.session.map().layer_by_name("Late sheet").is_none() && app.ui.page_reads.is_empty());
        // A page asked for by number reaches the download as it was asked.
        app.run("ui.addUrl", json!({"url": "https://cancel.invalid/paged.pdf", "layer": 2})).unwrap();
        let asked = app.ui.downloads.last().map(|d| d.params.clone()).unwrap();
        assert_eq!(asked["layer"], json!(2), "{asked}");
        app.run("ui.addUrl", json!({"url": "https://cancel.invalid/odd.pdf", "layer": 2.5})).unwrap();
        let asked = app.ui.downloads.last().map(|d| d.params.clone()).unwrap();
        assert_eq!(asked["layer"], json!(2.5), "passed on, to be refused: {asked}");
    }

    /// The next window is read only once the frame has taken the last: a frame that stalls holds
    /// one window's values, not those of all that were asked for (#1330).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn the_next_window_waits_for_the_last_to_be_taken() {
        let _turn = crate::fetching::turn();
        let slow = crate::fetching::slow_ranges(rustgis_engine::data::raster::cog::example(1024, 256));
        let mut app = RustGisApp::with_sample();
        let url = format!("{}/scene.tif", slow.origin);
        for name in ["First", "Second"] {
            app.run("ui.addUrl", json!({"url": url, "bbox": [10.25, 45.5, 10.5, 45.75], "name": name})).unwrap();
        }
        let landed =
            |app: &RustGisApp| app.ui.window_reads.iter().filter(|r| r.3.lock().unwrap_or_else(|e| e.into_inner()).is_some()).count();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while landed(&app) == 0 {
            assert!(std::time::Instant::now() < deadline, "no read landed");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the first window result
        }
        // No frame takes it, so the other isn't read.
        std::thread::sleep(std::time::Duration::from_millis(500)); // test-wait: legacy delay before asserting the next window is still blocked
        assert_eq!(landed(&app), 1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !app.ui.window_reads.is_empty() {
            assert!(std::time::Instant::now() < deadline, "timed out waiting: {:?}", app.session.notices);
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for remaining window reads
        }
        assert!(app.session.map().layer_by_name("First").is_some() && app.session.map().layer_by_name("Second").is_some());
    }

    /// A window that can't be read is refused at once, one read that fails says so once, and one
    /// whose project was closed meanwhile isn't added (#1330).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_window_refused_failed_or_left_behind_is_said() {
        let until = |app: &mut RustGisApp| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !app.ui.window_reads.is_empty() {
                assert!(std::time::Instant::now() < deadline, "timed out waiting");
                app.poll_data_downloads();
                std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for window failure results
            }
        };
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::with_sample();
        let e = app.run("ui.addUrl", json!({"url": "https://x.org/a.tif", "bbox": "here"})).unwrap_err();
        assert!(e.contains("bbox is") && app.ui.window_reads.is_empty(), "{e}");
        // No probe first, either: a window is a GeoTIFF's or nothing.
        let e = app.run("ui.addUrl", json!({"url": "https://x.org/a.pmtiles", "bbox": [1, 2, 3, 4]})).unwrap_err();
        assert!(e.contains("names a .pmtiles file") && app.ui.cog_probes.is_empty(), "{e}");
        // Not a GeoTIFF: said once, without the address's keys.
        let slow = crate::fetching::slow_ranges(b"not a tiff at all".to_vec());
        let url = format!("{}/a.tif?token=hidden-1330", slow.origin);
        let mark = app.session.notice_mark();
        app.run("ui.addUrl", json!({"url": url, "bbox": [1, 2, 3, 4], "name": "Bad"})).unwrap();
        until(&mut app);
        let errors: Vec<String> = app.session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("/a.tif") && !errors[0].contains("hidden-1330"), "{errors:?}");
        let reading = app.session.notices_since(mark).iter().find(|n| n.text.starts_with("Reading")).map(|n| n.text.clone()).unwrap();
        assert!(reading.contains("/a.tif") && !reading.contains("hidden-1330"), "{reading}");
        assert!(app.session.map().layer_by_name("Bad").is_none());
        // Its project closed while it was read.
        let slow = crate::fetching::slow_ranges(rustgis_engine::data::raster::cog::example(1024, 256));
        let url = format!("{}/scene.tif", slow.origin);
        app.run("ui.addUrl", json!({"url": url, "bbox": [10.25, 45.5, 10.5, 45.75], "name": "Left"})).unwrap();
        app.run("project.new", json!({})).unwrap();
        until(&mut app);
        assert!(app.session.map().layer_by_name("Left").is_none());
        let said = |n: &rustgis_engine::Notice| n.text.contains("scene.tif") && n.text.contains("its project was closed");
        assert!(app.session.notices.iter().any(said), "{:?}", app.session.notices);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_anonymous_download_never_acquires_a_saved_login() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::{cache, logins};
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let reply = std::thread::spawn(move || {
            let mut stream = crate::fetching::accept(&server).unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let count = stream.read(&mut chunk).unwrap();
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..count]);
            }
            let body = br#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{}}]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/geo+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            String::from_utf8(request).unwrap()
        });
        let mut app = RustGisApp::with_sample();
        let id = app
            .run("connection.new", json!({"kind":"wms","address":format!("{origin}/wms"),"auth":"header","keyName":"X-Ui-Key"}))
            .unwrap()["id"]
            .clone();
        app.run("connection.login", json!({"id":id,"apiKey":"ui-sentinel-757","allowInsecure":true})).unwrap();
        app.run("ui.addUrl", json!({"url":format!("{origin}/roads.geojson"),"name":"Anonymous download","service":true,"anonymous":true}))
            .unwrap();
        cache::wait(std::time::Duration::from_secs(5));
        app.poll_data_downloads();
        crate::serviceui::poll_pages(&mut app, &egui::Context::default());
        assert!(!reply.join().unwrap().to_ascii_lowercase().contains("x-ui-key:"));
        app.run("connection.login", json!({"id":id,"apiKey":"ui-sentinel-757","allowInsecure":true})).unwrap();
        let layer = app.session.map().layers.iter().find(|layer| layer.name == "Anonymous download").unwrap();
        assert!(layer.connection.is_empty());
        assert!(logins::apply(layer.dataset.source.as_deref().unwrap()).unwrap().is_none());
    }

    /// The add-service dialog's "Downloading… {layer}" line says how the download went when it
    /// lands (#1453): the layer added, or why not in the error line; a line no longer about that
    /// layer is left alone.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_landed_download_says_how_it_went_in_the_dialog() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::io::{Read, Write};
        // A server answering one request with `status` and a point's GeoJSON.
        let serve = |status: &'static str| {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = format!("http://{}", server.local_addr().unwrap());
            let reply = std::thread::spawn(move || {
                let mut stream = crate::fetching::accept(&server).unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = stream.read(&mut chunk).unwrap();
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..count]);
                }
                let body = br#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{}}]}"#;
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/geo+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            });
            (origin, reply)
        };
        // Adds "Roads" from a server answering `status`, with `line` in the dialog meanwhile.
        let add = |status: &'static str, line: String| {
            let (origin, reply) = serve(status);
            let mut app = RustGisApp::with_sample();
            let url = format!("{origin}/roads.geojson?token=hidden-757");
            app.run("ui.addUrl", json!({"url": url, "name": "Roads", "service": true})).unwrap();
            app.dialogs.info = Some(line);
            cache::wait(std::time::Duration::from_secs(5));
            app.poll_data_downloads();
            crate::serviceui::poll_pages(&mut app, &egui::Context::default());
            reply.join().unwrap();
            app
        };
        let added = add("200 OK", crate::serviceui::downloading("Roads"));
        assert!(added.session.map().layers.iter().any(|l| l.name == "Roads"));
        assert_eq!(added.dialogs.info, Some(crate::serviceui::added("Roads")));
        assert_eq!(added.dialogs.error, None);
        let failed = add("404 Not Found", crate::serviceui::downloading("Roads"));
        assert!(!failed.session.map().layers.iter().any(|l| l.name == "Roads"));
        assert_eq!(failed.dialogs.info, None);
        // The failure's HTTP status survives redaction in the dialog as well as the notice.
        let why = failed.dialogs.error.as_deref().unwrap_or("");
        assert!(why.contains("roads.geojson") && why.contains("404") && !why.contains("hidden-757"), "{why}");
        assert!(
            failed.session.notices.iter().any(|notice| notice.error && notice.text.contains("404") && !notice.text.contains("hidden-757")),
            "{:?}",
            failed.session.notices
        );
        // The line has moved on to another layer (or another dialog): it stays as it is.
        let other = add("200 OK", crate::serviceui::downloading("Rivers"));
        assert_eq!(other.dialogs.info, Some(crate::serviceui::downloading("Rivers")));
        assert_eq!(other.dialogs.error, None);
        // Closing the originating project drops a late answer normally, with one informational notice.
        let mut late = RustGisApp::with_sample();
        let id = late.session.download_started();
        late.run("project.new", json!({})).unwrap();
        let mark = late.session.notice_mark();
        late.add_landed(
            crate::serviceui::Landed { id, url: "https://example.com/roads.geojson".into(), params: json!({"name":"Roads"}), origin: None },
            b"{}".to_vec(),
        );
        let notices = late.session.notices_since(mark);
        assert_eq!(notices.len(), 1, "a normal late drop must not also report a continuation error");
        assert!(!notices[0].error && notices[0].text.contains("project was closed"));
        assert!(late.session.map().layer_by_name("Roads").is_none());
    }

    /// Add Data From URL failing as its download lands says it as Add Data From URL, naming the
    /// file it was to add (never the address's query): a failed download says nothing was added,
    /// and a download that can't be read says what its landing left, not its decoding step.
    #[test]
    fn a_download_failing_as_it_lands_says_what_it_was_to_add() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::data::cmd_error::Outcome;
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::io::{Read, Write};
        let serve = |status: &'static str, body: &'static [u8]| {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = format!("http://{}", server.local_addr().unwrap());
            let reply = std::thread::spawn(move || {
                let mut stream = crate::fetching::accept(&server).unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let (mut request, mut chunk) = (Vec::new(), [0; 1024]);
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut chunk).unwrap() {
                        0 => break,
                        count => request.extend_from_slice(&chunk[..count]),
                    }
                }
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                stream.write_all(body).unwrap();
            });
            (origin, reply)
        };
        let fail = |status: &'static str, body: &'static [u8]| {
            let (origin, reply) = serve(status, body);
            let mut app = RustGisApp::with_sample();
            let layers = app.session.map().layers.len();
            let mark = app.session.notice_mark();
            app.run("ui.addUrl", json!({"url": format!("{origin}/roads.geojson?token=hidden-757")})).unwrap();
            cache::wait(std::time::Duration::from_secs(5));
            app.poll_data_downloads();
            reply.join().unwrap();
            assert_eq!(app.session.map().layers.len(), layers);
            let notice = app.session.notices_since(mark).iter().find(|n| n.failed().is_some()).cloned();
            let notice = notice.unwrap_or_else(|| panic!("{:?}", app.session.notices_since(mark)));
            let failed = notice.failed().cloned().unwrap();
            let heading = crate::diagnosticlog::failure_heading(&app.session, notice.command().unwrap_or(""), &failed, "");
            // Its History entry's run, by name: the landing step's, when one ran.
            let record = app.session.diagnostics.records().into_iter().find(|record| Some(record.id) == notice.record()).unwrap();
            let run = record.run.map(|run| crate::diagnosticlog::run_name(&app.session, &run, failed.asked).to_string());
            (notice.command().map(str::to_string), heading, failed.outcome, notice.text, run)
        };
        let (command, heading, outcome, text, _) = fail("404 Not Found", b"");
        assert_eq!((command.as_deref(), heading.as_str()), (Some("layer.addUrl"), "Couldn't add roads.geojson."));
        assert_eq!(outcome, Outcome::NotAdded);
        assert_eq!(crate::diagnosticlog::outcome_line(outcome), Some("Nothing was added."));
        assert!(text.contains("404") && !text.contains("hidden-757"), "{text}");
        let (command, heading, _, text, run) = fail("200 OK", b"{not json");
        assert_eq!((command.as_deref(), heading.as_str()), (Some("layer.addUrl"), "Couldn't add roads.geojson."), "{text}");
        let asked = rustgis_engine::cmd::spec("layer.addUrl").map(|spec| spec.label.to_string());
        assert_eq!(run, asked, "History names the command asked for, not the step that lands it");

        // A remote header probe (such as a `.tif` returning 404) also attributes its failure to
        // `layer.addUrl` in History with `Outcome::NotAdded`.
        let mut app = RustGisApp::with_sample();
        let mark = app.session.notice_mark();
        let probe: crate::Slot<Result<bool, String>> = std::sync::Arc::new(std::sync::Mutex::new(Some(Err("HTTP 404 Not Found".into()))));
        app.ui.cog_probes.push((json!({"url": "https://example.invalid/elevation.tif?token=hidden-757"}), None, probe));
        app.poll_data_downloads();
        let notice = app.session.notices_since(mark).iter().find(|n| n.failed().is_some()).cloned().expect("probe failure notice");
        let failed = notice.failed().cloned().unwrap();
        assert_eq!(notice.command(), Some("layer.addUrl"));
        assert_eq!(failed.asked, Some("layer.addUrl"));
        assert_eq!(failed.file.as_deref(), Some("elevation.tif"));
        assert_eq!(failed.outcome, Outcome::NotAdded);
        assert!(notice.text.contains("404") && !notice.text.contains("hidden-757"), "{}", notice.text);
        let record = app.session.diagnostics.records().into_iter().find(|r| Some(r.id) == notice.record()).unwrap();
        assert_eq!(record.failed.as_ref().and_then(|f| f.asked), Some("layer.addUrl"));
    }

    /// A window command failing on its own is said once, named by its label; a plugin's command
    /// failing is kept as a command's is, named by its label.
    #[test]
    fn window_and_plugin_command_failures_name_what_failed() {
        use rustgis_engine::data::cmd_error::Outcome;
        let mut app = RustGisApp::with_sample();
        let failure = |app: &RustGisApp, mark| {
            let errors: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.error).cloned().collect();
            assert_eq!(errors.len(), 1, "said once: {errors:?}");
            let failed = errors[0].failed().cloned().unwrap_or_else(|| panic!("{errors:?}"));
            let command = errors[0].command().unwrap_or("").to_string();
            (crate::diagnosticlog::failure_heading(&app.session, &command, &failed, &errors[0].text), command, failed)
        };
        let mark = app.session.notice_mark();
        app.run("ui.shortcuts.import", json!({"text": "not a shortcut file", "confirm": true})).unwrap_err();
        let (heading, command, failed) = failure(&app, mark);
        assert_eq!((heading.as_str(), command.as_str()), ("Couldn't run Import Keyboard Shortcuts.", "ui.shortcuts.import"));
        assert_eq!((failed.outcome, failed.subject), (Outcome::NotStated, None));

        struct Unload(&'static str);
        impl Drop for Unload {
            fn drop(&mut self) {
                rustgis_engine::plugins::unload(self.0);
            }
        }
        let id = "ui-failing-plugin";
        let cmd_id = rustgis_engine::plugins::command_id(id, "e");
        let pkg = rustgis_engine::plugins::Package::from_zip(&rustgis_engine::plugins::testing::package(id, &[])).unwrap();
        rustgis_engine::plugins::load(pkg, "test").unwrap();
        let _unload = Unload(id);
        let mark = app.session.notice_mark();
        app.run(&cmd_id, serde_json::Value::Null).unwrap_err();
        let (heading, _, _) = failure(&app, mark);
        assert_eq!(heading, "Couldn't run Error.");

        // Prepared dispatch (normal queued plugin clicks via `pluginstart::run_next`).
        let prepared = app.session.prepare_command(&cmd_id, &serde_json::Value::Null).unwrap();
        let mark = app.session.notice_mark();
        app.run_prepared(&cmd_id, serde_json::Value::Null, prepared).unwrap_err();
        let (heading, _, _) = failure(&app, mark);
        assert_eq!(heading, "Couldn't run Error.");
    }

    /// A `ui.addUrl` the app runs that fails is said once, by running it: after a probe found a
    /// file to download whole, and for a request a command queued.
    #[test]
    fn a_failed_ui_add_url_the_app_runs_is_said_once() {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::isolate_account_test("record_tests::a_failed_ui_add_url_the_app_runs_is_said_once") {
            return;
        }
        let mut app = RustGisApp::with_sample();
        let p = json!({"url": "https://x.org/a.csv", "connection": "no such connection"});
        let errors = |app: &RustGisApp, mark| app.session.notices_since(mark).iter().filter(|n| n.error).count();
        let mark = app.session.notice_mark();
        let probe: crate::Slot<Result<bool, String>> = Default::default();
        *probe.lock().unwrap() = Some(Ok(false));
        app.ui.cog_probes.push((p.clone(), None, probe));
        app.poll_data_downloads();
        assert_eq!(errors(&app, mark), 1, "{:?}", app.session.notices_since(mark));
        // A valid admitted request can still fail to start when all claim slots are occupied.
        let mut claims = Vec::new();
        for number in 0..64 {
            app.session.request_url(&json!({"url":format!("https://x.org/held-{number}.csv")})).unwrap();
            let request = app.session.take_url_requests().pop().unwrap();
            claims.push(app.session.download_started_for(&request).unwrap());
        }
        let mark = app.session.notice_mark();
        app.session.request_url(&json!({"url":"https://x.org/queued.csv"})).unwrap();
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
            },
            app,
        );
        h.step();
        let app = h.state();
        assert_eq!(errors(app, mark), 1, "{:?}", app.session.notices_since(mark));
        for claim in claims {
            assert!(h.state().session.download_is_pending(claim), "another request keeps its claim");
            h.state_mut().session.download_failed(claim);
        }
    }

    #[test]
    fn a_probe_dropped_by_another_project_says_so() {
        let mut app = RustGisApp::with_sample();
        let url = "https://example.com/elevation.tif?token=hidden-758";
        app.ui.cog_probes.push((json!({"url": url, "name": "Elevation"}), None, Default::default()));
        app.ui.cog_probes.push((json!({"url": "https://example.com/slope.tif", "name": "Slope"}), None, Default::default()));
        app.dialogs.info = Some(crate::serviceui::downloading("Elevation"));
        app.run("project.new", json!({})).unwrap();
        assert!(app.ui.cog_probes.is_empty());
        assert_eq!(app.dialogs.info, None);
        let why = app.dialogs.error.as_deref().unwrap_or("");
        // The reason stays, though the address's query names a secret.
        assert!(why.contains("elevation.tif") && why.contains("project was closed") && !why.contains("hidden-758"), "{why}");
        // The new project's notices: the one for each dropped probe comes after it opened.
        for file in ["elevation.tif", "slope.tif"] {
            let said = |n: &rustgis_engine::Notice| n.text.contains(file) && n.text.contains("project was closed");
            assert!(app.session.notices.iter().any(said), "{file}: {:?}", app.session.notices);
        }
        assert!(app.session.notices.iter().all(|n| !n.text.contains("hidden-758")));
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn whitespace_downloads_keep_their_login_choice_and_read_options() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::{cache, logins};
        use std::io::{Read, Write};
        for anonymous in [false, true] {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = format!("http://{}", server.local_addr().unwrap());
            let reply = std::thread::spawn(move || {
                let mut stream = crate::fetching::accept(&server).unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = stream.read(&mut chunk).unwrap();
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..count]);
                }
                let body = b"name;east;north\nCentral Park;992000;220000\n";
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                    .unwrap();
                stream.write_all(body).unwrap();
                String::from_utf8(request).unwrap()
            });
            let mut app = RustGisApp::with_sample();
            let id = app
                .run("connection.new", json!({"kind":"wms","address":format!("{origin}/wms"),"auth":"header","keyName":"X-Ui-Key"}))
                .unwrap()["id"]
                .clone();
            app.run("connection.login", json!({"id":id,"apiKey":"ui-whitespace-757","allowInsecure":true})).unwrap();
            let mut params = json!({
                "url":format!(" \t{origin}/parks.csv \r\n"), "name":"Downloaded parks",
                "anonymous":anonymous, "x":"east", "y":"north", "delimiter":";", "crs":"EPSG:2263", "zoom":false
            });
            if !anonymous {
                params["connection"] = id.clone();
            }
            app.run("ui.addUrl", params).unwrap();
            cache::wait(std::time::Duration::from_secs(5));
            app.poll_data_downloads();
            let request = reply.join().unwrap().to_ascii_lowercase();
            assert!(request.starts_with("get /parks.csv http/1.1\r\n"), "{request}");
            assert_eq!(request.contains("\r\nx-ui-key: ui-whitespace-757\r\n"), !anonymous, "{request}");
            // Reacquiring the same saved login must not authenticate an anonymous layer.
            app.run("connection.login", json!({"id":id,"apiKey":"ui-whitespace-757","allowInsecure":true})).unwrap();
            let layer = app.session.map().layer_by_name("Downloaded parks").unwrap();
            assert_eq!(layer.dataset.features.len(), 1);
            let extent = layer.extent();
            assert!((extent.min_x + 73.96).abs() < 0.05 && (extent.min_y - 40.78).abs() < 0.05, "{extent:?}");
            if anonymous {
                assert!(layer.anonymous);
                assert!(layer.connection.is_empty());
                assert!(layer.dataset.source.as_deref().is_none_or(|source| logins::apply(source).unwrap().is_none()));
            } else {
                assert_eq!(layer.connection, id.as_str().unwrap());
            }
        }
    }

    /// A Parquet table the app downloads whole keeps the columns asked for ("fields", #3539): the
    /// download is added with them, not with every column.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_downloaded_parquet_table_keeps_the_fields_asked_for() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::data::{Dataset, Feature, Field, FieldType, GeometryType, Value as Cell};
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::io::{Read, Write};
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("a", FieldType::Integer), Field::new("b", FieldType::Text)]);
        ds.features.push_row(Feature::new(1, None, vec![Cell::Int(7), Cell::Text("x".into())]));
        let body = rustgis_engine::data::source::parquet::write(&ds).unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let reply = std::thread::spawn(move || {
            let mut stream = crate::fetching::accept(&server).unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut chunk = [0; 1024];
            let _ = stream.read(&mut chunk).unwrap();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(&body).unwrap();
        });
        let mut app = RustGisApp::with_sample();
        app.run("ui.addUrl", json!({"url": format!("{origin}/kept.parquet"), "whole": true, "fields": ["b"]})).unwrap();
        cache::wait(std::time::Duration::from_secs(5));
        app.poll_data_downloads();
        reply.join().unwrap();
        // Read on a thread first, as a PDF's page is drawn (#3539).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.ui.page_reads.is_empty() {
            assert!(std::time::Instant::now() < deadline, "the table wasn't read");
            app.poll_data_downloads();
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the read's thread result, which has no signal of its own
        }
        let table = app.session.project.tables.iter().find(|t| t.name == "kept").expect("the table");
        let names: Vec<&str> = table.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["b"]);
    }

    /// A table of 8,000 rows with a column "a" of numbers and a column "b" of long text, served
    /// by range, with the app that asked for it by address with `"fields": ["a"]`, its probe
    /// landed and polled: its read by range started (the server holding its requests, `hold`).
    /// With `live`, an agent's request asked for it, as long as `live` allows.
    #[cfg(not(target_arch = "wasm32"))]
    fn table_read_started(
        hold: bool,
        live: Option<std::sync::Arc<dyn rustgis_engine::policy::Revocation>>,
    ) -> (crate::fetching::SlowRanges, RustGisApp) {
        use rustgis_engine::data::{Dataset, Feature, Field, FieldType, GeometryType, Value as Cell};
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("a", FieldType::Integer), Field::new("b", FieldType::Text)]);
        let mut seed = 7u64;
        for i in 1..=8_000u64 {
            // Text that doesn't compress, past the footer's first fetch (256 KiB), so the columns'
            // chunks are fetched apart.
            let b: String = (0..64)
                .map(|_| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                    char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[(seed >> 58) as usize])
                })
                .collect();
            ds.features.push_row(Feature::new(i, None, vec![Cell::Int(i as i64), Cell::Text(b)]));
        }
        let slow = crate::fetching::slow_ranges(rustgis_engine::data::source::parquet::write(&ds).unwrap());
        let mut app = RustGisApp::with_sample();
        let p = json!({"url": format!("{}/ranged.parquet", slow.origin), "fields": ["a"]});
        if let Some(live) = live {
            let scope = rustgis_engine::policy::Scope::agent(rustgis_engine::policy::AgentAccess::Allow, false, "table-read", None, live);
            app.session.with_scope(scope, |s| s.request_url(&p)).unwrap().unwrap();
            let request = app.session.take_url_requests().pop().unwrap();
            app.add_url(request.params(), Some(&request), None).unwrap();
        } else {
            app.run("ui.addUrl", p).unwrap();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.ui.cog_probes.iter().any(|(_, _, slot)| slot.lock().unwrap_or_else(|e| e.into_inner()).is_none()) {
            assert!(std::time::Instant::now() < deadline, "the probe didn't land");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the probe's fetches land off the frame
        }
        // Held while the read is looked at, so it can't land before.
        slow.open.store(false, std::sync::atomic::Ordering::Relaxed);
        app.poll_data_downloads();
        assert_eq!(app.ui.table_reads.len(), 1, "{:?}", app.session.notices);
        // Under way as a download is, and nothing downloaded.
        assert_eq!(app.downloads_under_way().len(), 1);
        assert!(app.ui.downloads.is_empty());
        slow.open.store(!hold, std::sync::atomic::Ordering::Relaxed);
        (slow, app)
    }

    /// A Parquet table by its web address is read by range off the frame (#3539): the columns
    /// asked for are fetched and decoded on another thread, and the frame adds the table as read,
    /// asking the server for nothing more and downloading nothing.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_parquet_table_by_address_is_read_off_the_frame() {
        use std::sync::atomic::Ordering;
        let _turn = crate::fetching::turn();
        let (slow, mut app) = table_read_started(false, None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.ui.table_reads.iter().any(|t| t.slot.lock().unwrap_or_else(|e| e.into_inner()).is_none()) {
            assert!(std::time::Instant::now() < deadline, "the table wasn't read");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the table is read off the frame
        }
        // Read already, before the frame looks: decoded where the fetches landed.
        let read = app.ui.table_reads.first().expect("the read").slot.clone();
        let rows = match read.lock().unwrap().as_ref() {
            Some(Ok(Some((ds, _)))) => Some(ds.features.len()),
            _ => None,
        };
        assert_eq!(rows, Some(8_000));
        // The worker may have reached the server while it was held at startup. Count only
        // requests held after the decoded table is ready for the frame to add.
        let held_before_landing = slow.held.load(Ordering::Relaxed);
        slow.open.store(false, Ordering::Relaxed);
        app.poll_data_downloads();
        let table = app.session.project.tables.iter().find(|t| t.name == "ranged").expect("the table");
        let names: Vec<&str> = table.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!((names, table.features.len()), (vec!["a"], 8_000));
        assert_eq!(slow.held.load(Ordering::Relaxed), held_before_landing, "nothing more is asked of the server");
        assert!(app.ui.downloads.is_empty() && app.ui.table_reads.is_empty() && app.downloads_under_way().is_empty());
        // Read by range, as asked: no word of downloading it whole.
        assert!(app.session.notices.iter().all(|n| !n.text.contains("downloading the whole file")), "{:?}", app.session.notices);
        slow.open.store(true, Ordering::Relaxed);
    }

    /// A table read by range under way keeps the frame coming, as a window's read does, so it
    /// is added when it lands even with nothing else on screen asking for frames (#3539).
    #[test]
    fn a_table_read_under_way_wakes_the_frame() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut app = RustGisApp::with_sample();
        app.ui.backstage = true;
        // The search for the system's CJK fonts runs on a thread of its own and asks for a frame
        // every 50 ms until it ends, which can be after the frames below: held as over (#3755).
        app.test_cjk_roots_state = Some((false, false));
        let ctx = egui::Context::default();
        let asked = std::sync::Arc::new(AtomicBool::new(false));
        let soon = asked.clone();
        ctx.set_request_repaint_callback(move |info| {
            if info.delay <= std::time::Duration::from_millis(100) {
                soon.store(true, Ordering::Relaxed);
            }
        });
        let frame = |app: &mut RustGisApp| {
            asked.store(false, Ordering::Relaxed);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx()));
            output.textures_delta.clear();
            asked.load(Ordering::Relaxed)
        };
        // Settled first: nothing under way asks for a frame.
        let settled = (0..20).any(|_| !frame(&mut app));
        assert!(settled, "the app settles with nothing under way");
        let url = "https://example.com/t.parquet".to_string();
        let params = json!({"url": url});
        let id = app.session.download_started();
        app.ui.table_reads.push(crate::TableRead { id, url, probe: params.clone(), params, slot: Default::default(), rows: None });
        assert!(frame(&mut app), "a frame comes soon while the table is read");
    }

    /// Table reads under way when another project opens are dropped and said, so they don't keep
    /// the new project's reads past the cap (#3539).
    #[test]
    fn table_reads_of_a_closed_project_leave_room_for_the_next() {
        let mut app = RustGisApp::with_sample();
        for n in 0..crate::MAX_TABLE_READS {
            let url = format!("https://example.com/old{n}.parquet");
            let params = json!({"url": url});
            let id = app.session.download_started();
            app.ui.table_reads.push(crate::TableRead { id, url, probe: params.clone(), params, slot: Default::default(), rows: None });
        }
        let held = std::sync::Arc::downgrade(&app.ui.table_reads.first().expect("a read").slot);
        let ids: Vec<u64> = app.ui.table_reads.iter().map(|t| t.id).collect();
        app.run("project.new", json!({})).unwrap();
        assert!(app.ui.table_reads.is_empty());
        assert!(ids.iter().all(|id| !app.session.download_is_pending(*id)), "their downloads are over");
        assert_eq!(held.strong_count(), 0, "the read is no longer wanted");
        let said = "https://example.com/old0.parquet: its project was closed while it was read, so it wasn't added";
        assert!(app.session.notices.iter().any(|n| n.text == said), "{said:?} in {:?}", app.session.notices);
        // The new project's table is read, not refused.
        let url = "https://example.com/new.parquet";
        let table: crate::Slot<Result<bool, String>> = std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(true))));
        app.ui.probed_tables.lock().unwrap().push(std::sync::Arc::downgrade(&table));
        app.ui.cog_probes.push((json!({"url": url}), None, table));
        let _turn = crate::fetching::turn();
        // Its read's fetches are held: nothing connects.
        let fetches = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold = fetches.clone();
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |_, done| hold.lock().unwrap().push(done));
        app.poll_data_downloads();
        assert_eq!(app.ui.table_reads.len(), 1, "{:?}", app.session.notices);
        // Its held fetches are let go, so its read ends with the test.
        fetches.lock().unwrap().drain(..).for_each(|done| done(Err("the test ended".into())));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_bridge_project_replacement_retires_pending_table_reads() {
        let mut app = RustGisApp::with_sample();
        let url = "https://example.invalid/old.parquet".to_string();
        let id = app.session.download_started();
        let params = json!({"url": url});
        app.ui.table_reads.push(crate::TableRead { id, url, probe: params.clone(), params, slot: Default::default(), rows: None });
        let held = std::sync::Arc::downgrade(&app.ui.table_reads[0].slot);
        let opened = app.session.opened;

        let folder = tempfile::tempdir().unwrap();
        let bridge = rustgis_assistant::filebridge::FileBridge::start_in(folder.path().into()).unwrap();
        bridge.set_access(rustgis_assistant::AssistantAccess::Ask);
        let (wake, changed) = std::sync::mpsc::channel();
        bridge.set_wake(Box::new(move || {
            let _ = wake.send(());
        }));
        std::fs::write(bridge.command_path(), "project.new {}").unwrap();
        changed.recv_timeout(std::time::Duration::from_secs(5)).expect("the bridge published the settled script");
        app.file_bridge = Some(bridge.clone());

        let ctx = egui::Context::default();
        let frame = |app: &mut RustGisApp| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx()));
            output.textures_delta.clear();
        };
        frame(&mut app);
        let (approval, _) = bridge.pending().expect("replacing the project needs approval");
        assert_eq!(app.session.opened, opened);
        assert_eq!(app.ui.table_reads.len(), 1);
        bridge.decide(approval, true);
        frame(&mut app);
        assert_ne!(app.session.opened, opened);
        assert!(app.ui.table_reads.is_empty());
        assert!(held.upgrade().is_none(), "the old project's read is no longer wanted");
        assert!(!app.session.download_is_pending(id));
    }

    /// A project an agent or a script opened (the MCP relay runs commands on the session, past
    /// the app's own replacement) retires the table reads of the old one too (#3539).
    #[test]
    fn table_reads_of_a_project_replaced_past_the_app_are_retired() {
        let mut app = RustGisApp::with_sample();
        app.follow_project_reads();
        let url = "https://example.com/old.parquet".to_string();
        let params = json!({"url": url});
        let id = app.session.download_started();
        app.ui.table_reads.push(crate::TableRead { id, url, probe: params.clone(), params, slot: Default::default(), rows: None });
        app.follow_project_reads();
        assert_eq!(app.ui.table_reads.len(), 1, "kept while its project is open");
        app.session.run("project.new", &json!({})).unwrap();
        app.follow_project_reads();
        assert!(app.ui.table_reads.is_empty());
        let said = "https://example.com/old.parquet: its project was closed while it was read, so it wasn't added";
        assert!(app.session.notices.iter().any(|n| n.text == said), "{said:?} in {:?}", app.session.notices);
    }

    /// The browser's windows take turns, as the desktop's threads do (#3928): the second starts
    /// once the first lets its turn go (its read landed, or, cancelled, its requests answered),
    /// never while the first reads; one cancelled while it waits ends at once, without a turn.
    #[test]
    fn browser_windows_read_one_at_a_time() {
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
        use std::sync::{Arc, Mutex};
        type Turns = Arc<Mutex<Vec<(usize, Option<Arc<()>>)>>>;
        let started: Turns = Arc::default();
        let mut turns = crate::WindowTurns::default();
        let window = |n: usize| -> crate::WindowStart {
            let started = started.clone();
            Box::new(move |turn| started.lock().unwrap().push((n, turn)))
        };
        let lefts: Vec<Arc<AtomicBool>> = (0..4).map(|_| Arc::default()).collect();
        for (n, left) in lefts.iter().enumerate() {
            turns.wait(left.clone(), window(n));
        }
        turns.pass();
        let taken = |started: &Turns| started.lock().unwrap().iter().map(|(n, t)| (*n, t.is_some())).collect::<Vec<_>>();
        assert_eq!(taken(&started), [(0, true)], "one window reads at a time");
        turns.pass();
        assert_eq!(taken(&started), [(0, true)], "the second waits while the first reads");
        // The first is cancelled: it keeps the turn until its requests have answered.
        lefts[0].store(true, Relaxed);
        // The third is cancelled while it waits: it ends at once, without a turn.
        lefts[2].store(true, Relaxed);
        turns.pass();
        assert_eq!(taken(&started), [(0, true), (2, false)], "a window cancelled while it waits ends");
        // The first's last request answers: its turn goes to the second.
        let first = started.lock().unwrap()[0].1.take();
        drop(first);
        turns.pass();
        assert_eq!(taken(&started), [(0, false), (2, false), (1, true)]);
        // The second lands: the fourth starts.
        let second = started.lock().unwrap()[2].1.take();
        drop(second);
        turns.pass();
        assert_eq!(taken(&started), [(0, false), (2, false), (1, false), (3, true)]);
        // A window that ends as it starts (read before) lets the next start at once.
        let fourth = started.lock().unwrap()[3].1.take();
        drop(fourth);
        let (left, at_once) = (Arc::new(AtomicBool::new(false)), started.clone());
        turns.wait(
            left,
            Box::new(move |turn| {
                assert!(turn.is_some(), "started with the turn, which it lets go as it ends");
                at_once.lock().unwrap().push((4, None));
            }),
        );
        turns.wait(Arc::default(), window(5));
        turns.pass();
        assert_eq!(taken(&started)[4..], [(4, false), (5, true)], "the next starts once one ends at once");
    }

    /// A window being read when its project is replaced, even one no download claims (`ui.addUrl`
    /// with a box), stops asking for its header and tiles at once, not at the next frame (#3881).
    #[test]
    fn window_reads_of_a_replaced_project_stop_at_once() {
        let mut app = RustGisApp::with_sample();
        app.follow_project_reads();
        let left = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        app.ui.window_reads.push((
            0,
            "https://example.com/old.tif".into(),
            serde_json::Value::Null,
            Default::default(),
            left.clone(),
            None,
        ));
        app.follow_project_reads();
        assert!(!left.load(std::sync::atomic::Ordering::Relaxed), "read on while its project is open");
        app.session.run("project.new", &json!({})).unwrap();
        app.follow_project_reads();
        assert!(left.load(std::sync::atomic::Ordering::Relaxed), "stopped as its project is replaced");
    }

    /// An app started on a session whose project was replaced before (as a sample's is) keeps a
    /// read registered before its first frame (#3539).
    #[test]
    fn reads_registered_before_the_first_frame_are_kept() {
        let mut session = rustgis_engine::Session::new(rustgis_engine::Project::default());
        session.run("project.new", &json!({})).unwrap();
        assert!(session.opened > 0);
        let mut app = RustGisApp::new(session);
        let url = "https://example.com/early.parquet".to_string();
        let params = json!({"url": url});
        let id = app.session.download_started();
        app.ui.table_reads.push(crate::TableRead { id, url, probe: params.clone(), params, slot: Default::default(), rows: None });
        app.follow_project_reads();
        assert_eq!(app.ui.table_reads.len(), 1, "{:?}", app.session.notices);
    }

    /// A read asked for right after a project replaced past the app, before the next frame,
    /// belongs to the new project: only the old project's reads are retired (#3539).
    #[test]
    fn a_read_asked_for_right_after_a_replacement_is_kept() {
        let _turn = crate::fetching::turn();
        // Its probe's fetches are held: nothing connects.
        let fetches = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold = fetches.clone();
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |_, done| hold.lock().unwrap().push(done));
        let mut app = RustGisApp::with_sample();
        let url = "https://example.com/old.parquet".to_string();
        let params = json!({"url": url});
        let id = app.session.download_started();
        app.ui.table_reads.push(crate::TableRead { id, url, probe: params.clone(), params, slot: Default::default(), rows: None });
        app.session.run("project.new", &json!({})).unwrap();
        app.run("ui.addUrl", json!({"url": "https://example.com/new.tif"})).unwrap();
        app.follow_project_reads();
        assert!(app.ui.table_reads.is_empty(), "the old project's read is retired");
        let probes: Vec<&serde_json::Value> = app.ui.cog_probes.iter().map(|(p, ..)| &p["url"]).collect();
        assert_eq!(probes, [&json!("https://example.com/new.tif")], "{:?}", app.session.notices);
        let closed: Vec<&str> =
            app.session.notices.iter().filter(|n| n.text.contains("its project was closed")).map(|n| n.text.as_str()).collect();
        assert_eq!(closed, ["https://example.com/old.parquet: its project was closed while it was read, so it wasn't added"]);
        fetches.lock().unwrap().drain(..).for_each(|done| done(Err("the test ended".into())));
    }

    /// Two probes of one address that found different things each go their own way: the one that
    /// found a table reads it by range, the other downloads the file whole (#3539).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn two_probes_of_one_address_keep_their_own_findings() {
        use rustgis_engine::data::{Dataset, Feature, Field, FieldType, GeometryType, Value as Cell};
        let _turn = crate::fetching::turn();
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("a", FieldType::Integer)]);
        ds.features.push_row(Feature::new(1, None, vec![Cell::Int(7)]));
        let slow = crate::fetching::slow_ranges(rustgis_engine::data::source::parquet::write(&ds).unwrap());
        // Held: nothing lands while what was started is looked at.
        slow.open.store(false, std::sync::atomic::Ordering::Relaxed);
        let url = format!("{}/twice.parquet", slow.origin);
        let mut app = RustGisApp::with_sample();
        // The first polled downloads whole (its probe said so); the second found a table.
        let whole: crate::Slot<Result<bool, String>> = std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(false))));
        let table: crate::Slot<Result<bool, String>> = std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(true))));
        app.ui.probed_tables.lock().unwrap().push(std::sync::Arc::downgrade(&table));
        app.ui.cog_probes.push((json!({"url": url, "name": "whole"}), None, whole));
        app.ui.cog_probes.push((json!({"url": url, "name": "table"}), None, table));
        app.poll_data_downloads();
        let reads: Vec<&serde_json::Value> = app.ui.table_reads.iter().map(|t| &t.params["name"]).collect();
        assert_eq!(reads, [&json!("table")], "{:?}", app.session.notices);
        let downloads: Vec<&serde_json::Value> = app.ui.downloads.iter().map(|d| &d.params["name"]).collect();
        assert_eq!(downloads, [&json!("whole")], "{:?}", app.session.notices);
        slow.open.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Past a few tables read by range at once, another is refused with a way out, starting
    /// nothing (#3539).
    #[test]
    fn a_table_read_past_the_cap_is_refused() {
        let mut app = RustGisApp::with_sample();
        for n in 0..crate::MAX_TABLE_READS {
            let url = format!("https://example.com/t{n}.parquet");
            let params = json!({"url": url});
            let id = app.session.download_started();
            app.ui.table_reads.push(crate::TableRead { id, url, probe: params.clone(), params, slot: Default::default(), rows: None });
        }
        let url = "https://example.com/more.parquet";
        let table: crate::Slot<Result<bool, String>> = std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(true))));
        app.ui.probed_tables.lock().unwrap().push(std::sync::Arc::downgrade(&table));
        app.ui.cog_probes.push((json!({"url": url}), None, table));
        app.poll_data_downloads();
        let said = format!(
            "{url}: {} tables are being read already, counting cancelled ones until their fetches end: ask again once one has ended",
            crate::MAX_TABLE_READS
        );
        assert!(app.session.notices.iter().any(|n| n.text == said), "{said:?} in {:?}", app.session.notices);
        assert_eq!(app.ui.table_reads.len(), crate::MAX_TABLE_READS);
        assert!(app.ui.downloads.is_empty());
    }

    /// Cancel stops a Parquet table's read by range as it stops a download (#3539): it is said not
    /// done, nothing is added when its fetches come in after all, and it keeps its place under the
    /// cap until then.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_parquet_table_read_by_range_can_be_cancelled() {
        use std::sync::atomic::Ordering;
        let _turn = crate::fetching::turn();
        // Held from the start of the read, so Cancel comes while its chunks are fetched.
        let (slow, mut app) = table_read_started(true, None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while slow.held.load(Ordering::Relaxed) == 0 {
            assert!(std::time::Instant::now() < deadline, "no chunk was asked for");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the read asks for its chunks
        }
        let id = app.downloads_under_way().first().expect("the read under way").id;
        let read = std::sync::Arc::downgrade(&app.ui.table_reads.first().expect("the read").slot);
        app.cancel_download(id);
        assert!(app.ui.table_reads.is_empty() && app.downloads_under_way().is_empty());
        let said = rustgis_engine::sources::message_with_address(&format!("{}/ranged.parquet", slow.origin), "cancelled");
        assert!(app.session.notices.iter().any(|n| n.text == said), "{said:?} in {:?}", app.session.notices);
        // While its fetches are under way it keeps its place: with the others, another is refused.
        for n in 1..crate::MAX_TABLE_READS {
            let (url, params) = (format!("https://example.com/t{n}.parquet"), json!({"url": "https://example.com/t.parquet"}));
            let id = app.session.download_started();
            app.ui.table_reads.push(crate::TableRead { id, url, probe: params.clone(), params, slot: Default::default(), rows: None });
        }
        let next = |app: &mut RustGisApp| {
            let table: crate::Slot<Result<bool, String>> = std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(true))));
            app.ui.probed_tables.lock().unwrap().push(std::sync::Arc::downgrade(&table));
            app.ui.cog_probes.push((json!({"url": format!("{}/ranged.parquet", slow.origin), "name": "next"}), None, table));
            app.poll_data_downloads();
        };
        next(&mut app);
        assert_eq!(app.ui.table_reads.len(), crate::MAX_TABLE_READS - 1);
        let refused = format!(
            "{}/ranged.parquet: {} tables are being read already, counting cancelled ones until their fetches end: ask again once one has ended",
            slow.origin,
            crate::MAX_TABLE_READS
        );
        assert!(app.session.notices.iter().any(|n| n.text == refused), "{refused:?} in {:?}", app.session.notices);
        // The held fetches come in, and the read lets go of where it would have landed.
        slow.open.store(true, Ordering::Relaxed);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while read.strong_count() > 0 {
            assert!(std::time::Instant::now() < deadline, "the cancelled read didn't end");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the cancelled read ends at its next round
        }
        app.poll_data_downloads();
        assert!(app.session.project.tables.iter().all(|t| t.name != "ranged"), "nothing is added");
        // Ended, it gives its place back.
        next(&mut app);
        assert_eq!(app.ui.table_reads.len(), crate::MAX_TABLE_READS, "{:?}", app.session.notices);
        // The new read lands before the test ends.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.ui.table_reads.last().is_some_and(|t| t.slot.lock().unwrap_or_else(|e| e.into_inner()).is_none()) {
            assert!(std::time::Instant::now() < deadline, "the next read didn't end");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the next read lands off the frame
        }
    }

    /// A table read whose columns are more than one read takes is said and downloaded whole
    /// instead, under the same download and for the same connection (#3539).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_table_read_past_its_budget_is_said_and_downloaded_whole() {
        let _turn = crate::fetching::turn();
        // Its download is held: nothing is fetched, nor lands before it is looked at.
        let held = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold = held.clone();
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |_, done| hold.lock().unwrap().push(done));
        let mut app = RustGisApp::with_sample();
        let url = "http://127.0.0.1:9/big.parquet".to_string();
        let id = app.session.download_started();
        let over =
            format!("big: the columns read are 300 MB of the file, {}: name fewer", rustgis_engine::data::source::parquet::OVER_BUDGET);
        app.ui.table_reads.push(crate::TableRead {
            id,
            url: url.clone(),
            probe: json!({"url": url, "whole": true, "fields": ["a"]}),
            params: json!({"url": url, "fields": ["a"], "_origin": "Open Data"}),
            slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Err(over)))),
            rows: None,
        });
        app.poll_data_downloads();
        let said = rustgis_engine::sources::message_with_address(
            &url,
            "downloading the whole file instead of reading it by range: the columns read are more than one read takes",
        );
        assert!(app.session.notices.iter().any(|n| n.text == said), "{said:?} in {:?}", app.session.notices);
        let downloads: Vec<(u64, &str)> = app.ui.downloads.iter().map(|d| (d.id, d.url.as_str())).collect();
        assert_eq!(downloads, [(id, url.as_str())], "{:?}", app.session.notices);
        // Named in Recent under its connection once it lands.
        let origin = app.ui.downloads.first().map(|d| &d.params[crate::connectiontree::ORIGIN]);
        assert_eq!(origin, Some(&json!("Open Data")));
        assert!(app.ui.table_reads.is_empty());
        assert_eq!(held.lock().unwrap().len(), 1, "its download asked for the file");
    }

    /// A table read by range that fails, or whose whole download can't start, says so, and the
    /// connection it came from goes no further: the next file added isn't named under it (#3539).
    #[test]
    fn a_failed_table_read_leaves_its_connection_behind() {
        let mut app = RustGisApp::with_sample();
        let url = "https://example.com/t.parquet".to_string();
        let failed = app.session.download_started();
        let params = json!({"url": url, "fields": ["a"], "_origin": "Open Data"});
        let read = |id, probe: serde_json::Value, error: &str| crate::TableRead {
            id,
            url: url.clone(),
            probe,
            params: params.clone(),
            slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Err(error.to_string())))),
            rows: None,
        };
        app.ui.table_reads.push(read(failed, params.clone(), "t: the file is broken"));
        // Past the read's budget, its whole download is asked for with an address that is refused.
        let refused = app.session.download_started();
        let over = format!("t: the columns read are 300 MB of the file, {}", rustgis_engine::data::source::parquet::OVER_BUDGET);
        app.ui.table_reads.push(read(refused, json!({"url": "ftp://example.com/t.parquet"}), &over));
        app.poll_data_downloads();
        let errors: Vec<&str> = app.session.notices.iter().filter(|n| n.error).map(|n| n.text.as_str()).collect();
        assert!(errors.iter().any(|e| e.contains("t: the file is broken")), "{errors:?}");
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(app.ui.table_reads.is_empty() && app.ui.downloads.is_empty());
        assert_eq!(crate::connectiontree::take_origin(&mut app), None);
    }

    /// A table read by range is shown in the status bar with its Cancel, as a download is (#3539).
    #[test]
    fn a_table_read_shows_in_the_status_bar() {
        let mut app = RustGisApp::with_sample();
        assert!(!app.background_busy());
        let url = "https://example.com/t.parquet".to_string();
        let id = app.session.download_started();
        let params = json!({"url": url, "fields": ["a"]});
        app.ui.table_reads.push(crate::TableRead { id, url, probe: params.clone(), params, slot: Default::default(), rows: None });
        assert!(app.background_busy());
    }

    /// An agent's request for a table read by range stops its fetches once the agent's grant is
    /// revoked, as its download would, and nothing is added (#3539).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_revoked_request_stops_its_table_read() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Live(AtomicBool);
        impl rustgis_engine::policy::Revocation for Live {
            fn allows(&self, _: rustgis_engine::policy::Effects) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }
        let _turn = crate::fetching::turn();
        let live = std::sync::Arc::new(Live(AtomicBool::new(true)));
        let (slow, mut app) = table_read_started(true, Some(live.clone()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while slow.held.load(Ordering::Relaxed) == 0 {
            assert!(std::time::Instant::now() < deadline, "no chunk was asked for");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the read asks for its chunks
        }
        let read = app.ui.table_reads.first().expect("the read").slot.clone();
        live.0.store(false, Ordering::SeqCst);
        slow.open.store(true, Ordering::Relaxed);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while read.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            assert!(std::time::Instant::now() < deadline, "the read didn't end");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the read ends at its next round
        }
        let ended = read.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(Result::is_err);
        assert_eq!(ended, Some(true), "stopped, not read to its end");
        app.poll_data_downloads();
        assert!(app.session.project.tables.iter().all(|t| t.name != "ranged"), "nothing is added");
    }

    /// `"fields"` is read by the app as the command reads it (#3539): a value that isn't a list of
    /// names is refused before anything is probed or fetched, and a null one is no choice.
    #[test]
    fn a_parquet_address_with_malformed_fields_is_refused_before_its_probe() {
        let _turn = crate::fetching::turn();
        // The probe of the null one is held: nothing is fetched.
        let held = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold = held.clone();
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher(move |_, done| hold.lock().unwrap().push(done));
        let mut app = RustGisApp::with_sample();
        let url = "http://127.0.0.1:9/t.parquet";
        for bad in [json!("a"), json!(false), json!([1])] {
            let e = app.run("ui.addUrl", json!({"url": url, "fields": bad})).unwrap_err();
            assert_eq!(e, format!("{url}: \"fields\" is a list of column names"), "{bad}");
            assert!(app.ui.cog_probes.is_empty(), "{bad}");
        }
        app.run("ui.addUrl", json!({"url": url, "fields": null})).unwrap();
        assert_eq!(app.ui.cog_probes.len(), 1);
    }

    /// `"fields"` with a key that sends the address to another reader, or on a file that isn't
    /// Parquet, is refused as `layer.addUrl` refuses it, before anything is probed (#3539).
    #[test]
    fn parquet_fields_another_reader_would_leave_unheard_are_refused_before_the_probe() {
        let mut app = RustGisApp::with_sample();
        let refused = |url: &str| format!("{url}: \"fields\" reads chosen columns of a Parquet file with no geometry column only");
        let url = "http://127.0.0.1:9/t.parquet";
        for key in ["service", "cog", "cube", "coverage"] {
            let mut p = json!({"url": url, "fields": ["a"]});
            p[key] = json!(true);
            let e = app.run("ui.addUrl", p).unwrap_err();
            assert_eq!(e, refused(url), "{key}");
        }
        let other = "http://127.0.0.1:9/t.fgb";
        let e = app.run("ui.addUrl", json!({"url": other, "fields": ["a"]})).unwrap_err();
        assert_eq!(e, refused(other), "a FlatGeobuf");
        assert!(app.ui.cog_probes.is_empty());
        assert!(app.downloads_under_way().is_empty());
    }
}

#[cfg(test)]
mod vertex_undo_tests {
    use super::RustGisApp;
    use rustgis_engine::data::VertexId;
    use serde_json::{Value, json};

    /// An undone vertex insertion leaves no vertex chosen: its index would name the next vertex,
    /// and Delete would remove that one (#428).
    #[test]
    fn undo_and_redo_clear_the_chosen_vertex() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.template", json!({"template": "lines", "name": "Paths"})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        let geometry = json!({"type": "LineString", "coordinates": [[0, 0], [1, 0], [2, 0]]});
        let row = app.run("edit.addFeature", json!({"layer": "Paths", "geometry": geometry})).unwrap()["row"].as_u64().unwrap() as usize;
        let id = app.session.map().layer_by_name("Paths").unwrap().id;
        let insert = json!({"layer": id, "row": row, "action": "insert", "index": 0, "lon": 0.5, "lat": 0});
        app.run("edit.vertex", insert).unwrap();
        let chosen = Some((id, row, VertexId::new(0, 0, 1)));
        crate::vertexedit::choose(&mut app, chosen);
        assert_eq!(app.map.vertex, chosen, "chosen before undo");
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(app.map.vertex, None, "undo");
        crate::vertexedit::choose(&mut app, chosen);
        assert_eq!(app.map.vertex, chosen, "chosen before redo");
        app.run("edit.redo", Value::Null).unwrap();
        assert_eq!(app.map.vertex, None, "redo");
    }
}

#[cfg(test)]
mod download_service_tests {
    use super::{RustGisApp, Services, complete_gp_file};
    use serde_json::json;

    /// The real asynchronous completion receiver owns the forwarding notice, even when the
    /// layer is added successfully. Input is already downloaded into the usual completion slot.
    #[test]
    fn tile_resolver_completion_reports_query_settings_it_withheld() {
        let mut missing_notices = Vec::new();
        for (query, destination, expected, count) in [
            ("collections=roads", "", "?collections=roads", 0),
            ("token=RGSYNTH_ui_20261103&collections=roads", "", "?collections=roads", 1),
            ("collections=roads", "?collections=z", "?collections=z", 1),
            ("collections=roads", "?collections=roads", "?collections=roads", 0),
        ] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let list = format!("https://h.invalid/svc/tiles?{query}");
            let capabilities = json!({"title":"roads", "links":[{"rel":"tilesets-map", "href":list}]}).to_string();
            let body = json!({"links":[{"rel":"item", "type":"image/png",
                "href":format!("https://elsewhere.invalid/{{tileMatrix}}/{{tileRow}}/{{tileCol}}{destination}")}]})
            .to_string()
            .into_bytes();
            let resolve = super::TilesResolve {
                owner: None,
                params: json!({"url":"https://h.invalid/svc", "type":"ogcapi", "layer":"map", "text":capabilities}),
                list: list.clone(),
                doc: list,
                crossed_origin: false,
                read: 0,
                withheld_addresses: 0,
                vector: false,
                fallback: "https://h.invalid/svc/tiles/{z}/{y}/{x}".into(),
                slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok((body, super::Reach::Local))))),
            };
            app.ui.service_steps.push(super::ServiceStep::Tiles { resolve, dialog: true, origin: None, opened: app.session.opened });
            app.poll_service_steps();
            assert!(app.ui.service_steps.is_empty());
            let notices: Vec<_> = app.session.notices.iter().filter(|n| n.text.contains("address(es) the service listed")).collect();
            if notices.len() != count {
                missing_notices.push(format!("{query} -> {destination}: expected {count} notices, got {}", notices.len()));
            }
            if let Some(notice) = notices.first() {
                assert!(notice.text.starts_with("1 address(es)"), "{notices:?}");
            }
            assert_eq!(app.session.map().tiles.len(), 1);
            assert_eq!(app.session.map().tiles[0].url, format!("https://elsewhere.invalid/{{z}}/{{y}}/{{x}}{expected}"));
            assert!(app.session.map().tiles.iter().all(|t| !t.url.contains("RGSYNTH_")));
            assert!(app.dialogs.error.is_none(), "{:?}", app.dialogs.error);
        }
        // Refusing the advertised next document still reports the loss already counted.
        // This is the existing receiver slot: no fetch starts, and polling it again says nothing.
        for (query, count) in [("collections=roads", 0), ("token=RGSYNTH_ui_refused&collections=roads", 1)] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let list = format!("https://h.invalid/svc/tiles?{query}");
            // The list was read from the internet, as its fetch observed it; its record may since
            // have been cleared (a direct add of the same address), which changes nothing.
            let body = json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad",
                "links":[{"rel":"self", "href":"http://127.0.0.1/tiles"}]}]})
            .to_string()
            .into_bytes();
            let resolve = super::TilesResolve {
                owner: None,
                params: json!({"url":"https://h.invalid/svc", "type":"ogcapi", "layer":"map"}),
                list: list.clone(),
                doc: list,
                crossed_origin: false,
                read: 0,
                withheld_addresses: 0,
                vector: false,
                fallback: "https://h.invalid/svc/tiles/{z}/{y}/{x}".into(),
                slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok((body, super::Reach::Public))))),
            };
            app.ui.service_steps.push(super::ServiceStep::Tiles { resolve, dialog: false, origin: None, opened: app.session.opened });
            app.poll_service_steps();
            assert!(app.ui.service_steps.is_empty() && app.session.map().tiles.is_empty());
            let notices: Vec<_> = app.session.notices.iter().filter(|n| n.text.contains("address(es) the service listed")).collect();
            if notices.len() != count {
                missing_notices.push(format!("refused next for {query}: expected {count} notices, got {}", notices.len()));
            }
            assert_eq!(app.session.notices.iter().filter(|n| n.error).count(), 1);
            assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("local network")));
            let before = app.session.notices.len();
            app.poll_service_steps();
            assert_eq!(app.session.notices.len(), before, "no repeated refusal or loss notice");
        }
        assert!(missing_notices.is_empty(), "{missing_notices:?}");
    }

    /// Real UI discovery never restores a login after a foreign hop, while a public saved
    /// connection on a same-origin chain can still gain its legitimate login later.
    /// Empty supplied collections retain the legacy map offer and its UI tile-resolver path.
    #[test]
    fn tile_discovery_keeps_foreign_lineage_and_same_origin_connections() {
        use rustgis_engine::render::rustgis_tiles::{cache, logins};
        use std::sync::{Arc, Mutex};
        let _turn = crate::fetching::turn();
        let a = "https://ui-tile-lineage-a.invalid";
        let b = "https://ui-tile-lineage-b.invalid";
        for (foreign, returns, login) in [(true, true, true), (true, false, true), (false, false, true), (false, false, false)] {
            let middle = format!("{}/set", if foreign { b } else { a });
            let last = format!("{}/final", if foreign && !returns { b } else { a });
            let next = |url: &str| json!({"tilesets":[{"tileMatrixSetURI":"WebMercatorQuad", "links":[{"rel":"self","href":url}]}]});
            let documents = [
                (format!("{a}/list"), next(&middle).to_string().into_bytes()),
                (middle.clone(), next(&last).to_string().into_bytes()),
                (last.clone(), json!({"links":[{"rel":"item","type":"image/png", "href":format!("{a}/tiles/{{tileMatrix}}/{{tileRow}}/{{tileCol}}.png")}]}).to_string().into_bytes()),
            ];
            let requests = Arc::new(Mutex::new(Vec::new()));
            let seen = requests.clone();
            cache::set_fetcher(move |url, done| {
                let (url, _) = cache::split_download_limit(&url);
                let plain = logins::inner(url).split('?').next().unwrap();
                if ![a, b].iter().any(|origin| plain == *origin || plain.starts_with(&format!("{origin}/"))) {
                    done(Err("outside the lineage fixture".into()));
                    return;
                }
                seen.lock().unwrap().push((plain.to_string(), logins::apply(url).unwrap().is_some()));
                done(Ok(documents.iter().find(|(at, _)| at == plain).map(|(_, body)| body.clone()).unwrap_or_default()));
            });
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let mut connection = String::new();
            for (origin, authenticated) in [(a, login), (b, true)] {
                let c = app
                    .run(
                        "connection.new",
                        json!({"kind":"ogcapi","address":origin,
                    "auth":if authenticated {"header"} else {"none"}, "keyName":if authenticated {"X-Key"} else {""}}),
                    )
                    .unwrap();
                if authenticated {
                    app.run("connection.login", json!({"id":c["id"],"apiKey":"synthetic-ui-lineage"})).unwrap();
                }
                if origin == a {
                    connection = c["id"].as_str().unwrap().to_string();
                }
            }
            let text = json!({"title":"Lineage","links":[
                {"rel":"tilesets-map","href":format!("{a}/list")},
                {"rel":"data","type":"application/json","href":format!("{a}/collections")}
            ]})
            .to_string();
            let documents = vec![json!({"url":format!("{a}/collections"),"text":"{\"collections\":[]}"})];
            let source =
                crate::serviceui::ServiceSource { url: a.into(), kind: "ogcapi", text: text.clone(), documents: documents.clone() };
            let listing = app
                .session
                .run("service.layers", &json!({"url":a,"type":"ogcapi","text":text,"documents":documents,"connection":connection}))
                .unwrap();
            crate::serviceui::add_layer_from(&mut app, &source, &listing["layers"][0], "", None, false, None, Some(&connection), None)
                .unwrap();
            app.ws.recording = Some(Vec::new());
            for _ in 0..3 {
                app.poll_service_steps();
            }
            assert!(app.ui.service_steps.is_empty());
            assert_eq!(
                app.session.map().tiles.len(),
                1,
                "foreign={foreign}, returns={returns}, login={login}: {:?}",
                app.session.notices.iter().map(|n| &n.text).collect::<Vec<_>>()
            );
            let steps = app.ws.recording.take().unwrap();
            assert_eq!(steps.len(), usize::from(!foreign));
            assert_eq!(
                app.session.notices.iter().filter(|n| n.text.contains("tile discovery crossed origins")).count(),
                usize::from(foreign),
                "foreign={foreign}, returns={returns}, login={login}: {:?}",
                app.session.notices.iter().map(|n| &n.text).collect::<Vec<_>>()
            );
            if !foreign {
                assert_eq!(steps[0].command, "service.add");
                assert_eq!(steps[0].params["connection"], connection);
                assert!(!steps[0].params.to_string().contains(rustgis_engine::data::login_address::PREFIX));
            }
            assert_eq!(*requests.lock().unwrap(), [(format!("{a}/list"), login), (middle, login && !foreign), (last, login && !foreign),]);
            let tile = app.session.map().tiles.first().unwrap();
            assert_eq!(tile.anonymous, foreign);
            assert_eq!(tile.connection, if foreign { "" } else { &connection });
            assert_eq!(logins::apply(&tile.url).unwrap().is_some(), login && !foreign);
            app.run("connection.edit", json!({"id":connection,"auth":"header","keyName":"X-Key"})).unwrap();
            app.run("connection.login", json!({"id":connection,"apiKey":"synthetic-ui-lineage-later"})).unwrap();
            let (saved, _) = app.session.project.saved_text(None).unwrap();
            app.run("project.openText", json!({"text":saved})).unwrap();
            app.run("connection.login", json!({"id":connection,"apiKey":"synthetic-ui-lineage-reopened"})).unwrap();
            let tile = app.session.map().tiles.first().unwrap();
            assert_eq!(tile.anonymous, foreign);
            assert_eq!(tile.connection, if foreign { "" } else { &connection });
            assert_eq!(logins::apply(&tile.url).unwrap().is_some(), !foreign);
            let url = tile.url.replace("{z}", "0").replace("{y}", "0").replace("{x}", "0");
            cache::get(&url, cache::Want::Image);
            assert_eq!(
                requests.lock().unwrap().last(),
                Some(&(logins::inner(&url).to_string(), !foreign)),
                "render fetch preserves lineage after reload"
            );
        }
    }

    /// The dialog schedules supplied-document parsing and polls its result on a later frame.
    /// Cancel also wins over a completed result that has not yet been installed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ogc_dataset_dialog_listing_runs_off_frame_and_cancels() {
        let wait = |app: &mut RustGisApp| {
            let started = std::time::Instant::now();
            while app.ui.service.as_ref().unwrap().reading.is_some() && started.elapsed() < std::time::Duration::from_secs(5) {
                app.poll_service();
                std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for service listing completion
            }
            assert!(app.ui.service.as_ref().unwrap().reading.is_none());
        };
        let text = br#"{"collections":[{"id":"roads"},{"id":"water"}]}"#;
        for cancel in [false, true] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.reads_off_frame = true;
            app.ui.service = Some(super::ServiceConn {
                url: "https://maps.example.org/dataset".into(),
                connection: None,
                kind: "ogcapi",
                slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(text.to_vec())))),
                reading: None,
                text: None,
                documents: Vec::new(),
                pending: None,
                listing: None,
                added: None,
                typed: None,
                search: None,
                error: None,
                failure: None,
            });
            app.poll_service();
            let conn = app.ui.service.as_ref().unwrap();
            assert!(conn.reading.is_some(), "parsing is scheduled, not run on this frame");
            assert!(conn.listing.is_none());
            if cancel {
                let started = std::time::Instant::now();
                let reading = conn.reading.as_ref().unwrap();
                while reading.slot.lock().unwrap().is_none() && started.elapsed() < std::time::Duration::from_secs(5) {
                    std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for the connection result slot
                }
                assert!(reading.slot.lock().unwrap().is_some(), "the result is ready but has not landed");
                conn.reading.as_ref().unwrap().control.cancel();
            }
            wait(&mut app);
            let conn = app.ui.service.as_ref().unwrap();
            assert!(conn.reading.is_none());
            assert!(conn.pending.is_none());
            if cancel {
                assert!(conn.error.as_ref().is_some_and(|e| e.contains("cancelled")));
                assert!(conn.listing.is_none());
                let conn = app.ui.service.as_mut().unwrap();
                super::serviceui::listed(conn, Ok(json!({"count":0,"layers":[]})), None);
                assert!(conn.error.is_none(), "a successful retry clears the cancellation error");
            } else {
                assert!(conn.error.is_none(), "{:?}", conn.error);
                assert_eq!(conn.listing.as_ref().unwrap()["count"], 2);
                let params = json!({"url":conn.url,"type":"ogcapi","text":String::from_utf8_lossy(text),"filter":"roads"});
                let reading = super::serviceui::ListingRead::start(&mut app.session, &params).unwrap();
                let conn = app.ui.service.as_mut().unwrap();
                conn.reading = Some(reading);
                conn.pending = Some(conn.url.clone());
                app.ui.service_browse.filter = "water".into();
                wait(&mut app);
                let conn = app.ui.service.as_ref().unwrap();
                let search = conn.search.as_ref().unwrap();
                assert_eq!(search.filter, "roads", "an earlier search retains its own key");
                assert_eq!(search.listing.as_ref().unwrap()["count"], 1);
                assert_eq!(conn.listing.as_ref().unwrap()["count"], 2, "a search never replaces the root listing");
            }
        }
    }

    /// A failed step clears its own "still working" line beside the error; one that lands after a
    /// newer add leaves that add's line alone and is told as a notice.
    #[test]
    fn a_failed_service_step_clears_only_its_own_line() {
        for (newer, open) in [(false, true), (true, true), (false, false)] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let params = json!({"url":"https://h.invalid/wcs", "name":"Heights"});
            let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(Err("the server is down".to_string()))));
            let opened = app.session.opened;
            app.ui.service_steps.push(super::ServiceStep::Coverage {
                params,
                describe: String::new(),
                slot,
                dialog: true,
                origin: None,
                opened,
            });
            app.dialogs.info = Some(if newer { "Reading the tileset of Roads" } else { "Describing Heights" }.into());
            app.dialogs.open = open.then_some("addService");
            app.poll_service_steps();
            if !open {
                // Closed, the dialog would keep the error unseen: it is told as a notice.
                assert!(app.dialogs.error.is_none(), "{:?}", app.dialogs.error);
                assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("the server is down")));
            } else if newer {
                assert_eq!(app.dialogs.info.as_deref(), Some("Reading the tileset of Roads"), "the newer line stays");
                assert!(app.dialogs.error.is_none(), "{:?}", app.dialogs.error);
                assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("the server is down")));
            } else {
                assert!(app.dialogs.info.is_none(), "the step's own line is cleared: {:?}", app.dialogs.info);
                assert!(app.dialogs.error.as_deref().is_some_and(|e| e.contains("the server is down")), "{:?}", app.dialogs.error);
            }
        }
    }

    #[test]
    fn retired_service_steps_clear_only_their_own_pending_dialog() {
        for coverage in [false, true] {
            for newer in 0..3 {
                let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
                let opened = app.session.opened;
                let params = json!({"url":"https://retired.invalid/service", "name":"Old read"});
                let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
                let step = |opened, slot: std::sync::Arc<std::sync::Mutex<Option<Result<(Vec<u8>, super::Reach), String>>>>| {
                    if coverage {
                        super::ServiceStep::Coverage {
                            params: params.clone(),
                            describe: String::new(),
                            slot,
                            dialog: true,
                            origin: None,
                            opened,
                        }
                    } else {
                        super::ServiceStep::Tiles {
                            resolve: super::TilesResolve {
                                owner: None,
                                params: params.clone(),
                                list: "https://retired.invalid/list".into(),
                                doc: "https://retired.invalid/list".into(),
                                crossed_origin: false,
                                read: 0,
                                withheld_addresses: 0,
                                vector: false,
                                fallback: "https://retired.invalid/{z}/{y}/{x}".into(),
                                slot: slot.clone(),
                            },
                            dialog: true,
                            origin: None,
                            opened,
                        }
                    }
                };
                app.ui.service_steps.push(step(opened, slot.clone()));
                app.session.run("project.new", &json!({})).unwrap();
                let pending = if coverage { "Describing Old read" } else { "Reading the tileset of Old read" };
                if newer == 2 {
                    app.ui.service_steps.push(step(app.session.opened, Default::default()));
                }
                app.dialogs.info = Some(if newer == 1 { "New operation" } else { pending }.into());
                *slot.lock().unwrap() = Some(Ok((b"late completion".to_vec(), super::Reach::Local)));
                app.poll_service_steps();
                assert_eq!(app.ui.service_steps.len(), usize::from(newer == 2));
                assert!(app.session.map().tiles.is_empty() && app.session.map().layers.is_empty());
                assert!(app.session.notices.iter().any(|n| n.text.contains("its project was closed while it was read")));
                assert_eq!(
                    app.dialogs.info.as_deref(),
                    match newer {
                        1 => Some("New operation"),
                        2 => Some(pending),
                        _ => None,
                    }
                );
            }
        }
    }

    #[test]
    fn rejected_download_does_not_announce_success_or_rename_project() {
        let mut app = RustGisApp::with_sample()
            .with_services(Services { download: Some(Box::new(|_, _| Err("browser rejected download".into()))), ..Default::default() });
        let name = app.session.project.name.clone();
        let saved_name = app.ui.web_file.clone();
        assert!(app.save_download("renamed.rgis").is_err());
        assert_eq!(app.session.project.name, name);
        assert_eq!(app.ui.web_file, saved_name);
        assert!(!app.session.notices.iter().any(|n| n.text.contains("Download offered")));
        assert!(!app.download("archive.pmtiles", vec![1, 2, 3]));
        assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("browser rejected download")));
        assert!(!app.session.notices.iter().any(|n| n.text.contains("Download offered")));
    }

    /// Every button that downloads a file holds it to what a download may be, as the same command
    /// in a script does: past it nothing is offered, and the refusal says what to do. Within it, or
    /// with no limit (a phone), one file is offered under the button's name.
    #[test]
    fn a_button_over_the_download_limit_offers_nothing() {
        let taken: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let names = taken.clone();
        let mut app = RustGisApp::with_sample().with_services(Services {
            download: Some(Box::new(move |name, bytes| {
                assert!(!bytes.is_empty(), "{name}");
                names.lock().unwrap().push(name.to_string());
                Ok(())
            })),
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let grid = dir.path().join("dem.asc");
        std::fs::write(&grid, "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2\n3 4\n").unwrap();
        app.run("layer.addData", json!({"path": grid, "name": "Dem"})).unwrap();
        let dem = app.session.active_layer;
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value};
        let mut totals = Dataset::new("Totals", GeometryType::None, vec![Field::new("population", FieldType::Integer)]);
        totals.push(None, vec![Value::Int(1_000_000)]);
        let totals = app.session.project.add_table(totals);
        app.run("layer.rename", json!({"layer": "Cities", "name": "Cities/Towns"})).unwrap();
        app.run("layout.new", json!({"name": "Page", "template": "blank"})).unwrap();
        app.run("report.new", json!({"layer": "Cities/Towns", "name": "List"})).unwrap();
        app.run("presentation.new", json!({"name": "Slides"})).unwrap();
        app.run("presentation.mapPage", json!({})).unwrap();
        let map = app.session.map().name.clone();
        app.session.project.name = "Atlas".into();
        app.ui.web_file = Some("Atlas.rgis".into());
        for (id, params, file) in [
            ("ui.exportLayer", json!({"layer": "Cities/Towns", "format": "geojson"}), "Cities_Towns.geojson".to_string()),
            ("ui.exportLayer", json!({"layer": "Cities/Towns", "format": "shp"}), "Cities_Towns.zip".into()),
            ("ui.exportTable", json!({"table": totals, "format": "csv"}), "Totals.csv".into()),
            ("ui.exportRaster", json!({}), "Dem.tif".into()),
            ("ui.exportMap", json!({}), format!("{map}.png")),
            ("ui.exportLayout", json!({}), "Page.pdf".into()),
            ("ui.exportLayout", json!({"format": "png"}), "Page.png".into()),
            ("ui.printLayout", json!({}), "Page.pdf".into()),
            ("ui.saveLayout", json!({}), "Page.rgislayout".into()),
            ("ui.exportReport", json!({}), "List.pdf".into()),
            ("ui.exportPresentation", json!({}), "Slides.html".into()),
            ("ui.save", json!({}), "Atlas.rgis".into()),
        ] {
            app.session.active_layer = dem;
            app.session.active_layout = Some(0);
            app.offer_most = Some(10);
            let mark = app.session.notice_mark();
            let e = app.run(id, params.clone()).unwrap_err();
            assert!(e.contains("MiB a command can download in the browser") && e.contains("desktop app"), "{id}: {e}");
            assert_eq!(taken.lock().unwrap().len(), 0, "{id}");
            assert!(!app.session.notices_since(mark).iter().any(|n| n.text.contains("offered")), "{id}");
            for most in [Some(usize::MAX), None] {
                app.offer_most = most;
                app.run(id, params.clone()).unwrap_or_else(|e| panic!("{id}: {e}"));
                assert_eq!(std::mem::take(&mut *taken.lock().unwrap()), [file.as_str()], "{id}");
                assert!(app.session.notices_since(mark).iter().any(|n| n.text.starts_with(&format!("Download offered: {file}"))), "{id}");
                assert!(!app.session.notices_since(mark).iter().any(|n| n.text.starts_with("Exported ")), "{id}");
            }
        }
        // A script on the same session writes to its path again.
        let path = dir.path().join("after.geojson");
        app.run("share.exportLayer", json!({"layer": "Cities/Towns", "path": path})).unwrap();
        assert!(path.exists());
    }

    /// The browser's Export Layout downloads the format and resolution asked for; without them, a
    /// PDF at 150 dpi (#3461).
    #[test]
    fn export_layout_downloads_the_format_and_dpi_asked_for() {
        let taken: std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<u8>)>>> = Default::default();
        let downloads = taken.clone();
        let mut app = RustGisApp::with_sample().with_services(Services {
            download: Some(Box::new(move |name, bytes| {
                downloads.lock().unwrap().push((name.to_string(), std::sync::Arc::unwrap_or_clone(bytes)));
                Ok(())
            })),
            ..Default::default()
        });
        let e = app.run("ui.exportLayout", json!({"format": "png"})).unwrap_err();
        assert!(e.contains("open a layout first"), "{e}");
        app.run("layout.new", json!({"name": "Page", "template": "blank"})).unwrap();
        let width = app.session.project.layouts[0].width;
        let mut export = |params: serde_json::Value| {
            app.run("ui.exportLayout", params).unwrap();
            let mut files = std::mem::take(&mut *taken.lock().unwrap());
            assert_eq!(files.len(), 1);
            files.pop().unwrap()
        };
        for (params, dpi) in [
            (json!({"format": "png"}), 150.0),
            (json!({"format": "png", "dpi": 96}), 96.0),
            (json!({"format": "png", "dpi": 300}), 300.0),
            (json!({"format": "png", "dpi": "96"}), 96.0),
        ] {
            let (name, bytes) = export(params);
            assert_eq!(name, "Page.png");
            let got = image::load_from_memory(&bytes).unwrap().width() as f64;
            assert!((got - width / 25.4 * dpi).abs() <= 1.0, "{got} px at {dpi} dpi");
        }
        let (name, bytes) = export(json!({"format": "svg"}));
        assert_eq!(name, "Page.svg");
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("<svg"), "{text:.80}");
        for params in [json!({}), json!({"format": "pdf", "dpi": 300})] {
            let (name, bytes) = export(params);
            assert_eq!(name, "Page.pdf");
            assert!(bytes.starts_with(b"%PDF"));
        }
        let e = app.run("ui.exportLayout", json!({"format": "tiff"})).unwrap_err();
        assert!(e.contains("format is pdf, png or svg"), "{e}");
        assert!(taken.lock().unwrap().is_empty());
    }

    /// On the desktop the same parameters reach the saved file, and a format that isn't one is
    /// refused before the save dialog (#3461).
    #[test]
    fn export_layout_on_the_desktop_takes_the_format_and_dpi() {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Page", "template": "blank"})).unwrap();
        let width = app.session.project.layouts[0].width;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("page.png");
        crate::dialogs::PICKED.with(|c| *c.borrow_mut() = Some(path.display().to_string()));
        let e = app.run("ui.exportLayout", json!({"format": "tiff"})).unwrap_err();
        assert!(e.contains("format is pdf, png or svg"), "{e}");
        assert!(crate::dialogs::PICKED.with(|c| c.borrow().is_some()), "refused before asking where to save");
        app.run("ui.exportLayout", json!({"format": "png", "dpi": 96})).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while crate::exportjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the export never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for background export completion
        }
        let got = image::open(&path).unwrap().width() as f64;
        assert!((got - width / 25.4 * 96.0).abs() <= 1.0, "{got} px at 96 dpi");
    }

    /// A file already waiting is delivered before a button's, so it says what it would have said and
    /// doesn't take the button's line: a button's file the host refuses isn't said to be offered.
    #[test]
    fn a_file_already_waiting_doesnt_take_a_buttons_notice() {
        let mut app = RustGisApp::with_sample().with_services(Services {
            download: Some(Box::new(|name, _| if name == "first.geojson" { Ok(()) } else { Err("browser rejected download".into()) })),
            ..Default::default()
        });
        app.session.offer_files(Some(usize::MAX));
        app.session.run("map.save", &json!({"path": "first.geojson"})).unwrap();
        app.session.offer_files(None);
        let mark = app.session.notice_mark();
        let e = app.run("ui.exportLayer", json!({"layer": "Cities", "format": "geojson"})).unwrap_err();
        assert!(e.contains("browser rejected download"), "{e}");
        assert!(!app.session.notices_since(mark).iter().any(|n| n.text.contains("Cities.geojson")), "{e}");
    }

    /// The browser's Save Layout File downloads what `layout.save` writes, its header included, so
    /// an older RustGIS refuses what the layout uses that it can't keep (#2277).
    #[test]
    fn layout_download_is_the_saved_layout_file() {
        let file = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let downloaded = file.clone();
        let mut app = RustGisApp::with_sample().with_services(Services {
            download: Some(Box::new(move |_, bytes| {
                *downloaded.lock().unwrap() = std::sync::Arc::unwrap_or_clone(bytes);
                Ok(())
            })),
            ..Default::default()
        });
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        app.run("layout.addElement", json!({"kind": "text", "text": "A", "background": {}})).unwrap();
        app.run("ui.saveLayout", serde_json::Value::Null).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.rgislayout");
        app.run("layout.save", json!({"path": path.display().to_string()})).unwrap();
        let downloaded = file.lock().unwrap().clone();
        assert_eq!(downloaded, std::fs::read(&path).unwrap());
        let header: serde_json::Value = serde_json::from_slice(&downloaded).unwrap();
        assert_eq!(header["format"], json!(rustgis_engine::project::FORMAT));
        assert_eq!(header["requires"], json!(["layout-element-background"]));
    }

    /// The web download encodes the filtered rows and reports the count once the bytes are accepted.
    #[test]
    fn feature_download_respects_the_definition_query() {
        let file = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let downloaded = file.clone();
        let mut app = RustGisApp::with_sample().with_services(Services {
            download: Some(Box::new(move |_, bytes| {
                *downloaded.lock().unwrap() = std::sync::Arc::unwrap_or_clone(bytes);
                Ok(())
            })),
            ..Default::default()
        });
        let layer = app.session.map().layer_by_name("Cities").unwrap();
        let (id, total) = (layer.id, layer.dataset.features.len());
        for (query, count) in [("@row_number = 1", 1), ("", total)] {
            app.run("layer.definitionQuery", json!({"layer": id, "where": query})).unwrap();
            let mark = app.session.notice_mark();
            app.run("ui.exportLayer", json!({"layer": id, "format": "geojson"})).unwrap();
            let data: serde_json::Value = serde_json::from_slice(&file.lock().unwrap()).unwrap();
            assert_eq!(data["features"].as_array().unwrap().len(), count);
            let notes: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.text.contains("definition query")).collect();
            assert_eq!(notes.len(), usize::from(!query.is_empty()));
            if let Some(note) = notes.first() {
                assert_eq!(
                    note.text,
                    format!("Cities.geojson: the definition query on Cities left out {} of the source features", total - 1)
                );
            }
        }
    }

    /// The web Export Table downloads a standalone table and says what the file lost, once the
    /// browser takes it: nothing for a clean table, a refused download, or contents that are gone.
    #[test]
    fn table_download_writes_the_table_and_says_what_is_lost() {
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value, loss::LossCode};
        use rustgis_engine::geom::Coord;
        let taken: std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<u8>)>>> = Default::default();
        let with = |accept: bool| {
            let taken = taken.clone();
            let mut app = RustGisApp::with_sample().with_services(Services {
                download: Some(Box::new(move |name, bytes| {
                    if !accept {
                        return Err("browser rejected download".into());
                    }
                    taken.lock().unwrap().push((name.to_string(), bytes.to_vec()));
                    Ok(())
                })),
                ..Default::default()
            });
            for (name, level) in [("Totals", 2.5), ("Gaps", f64::NAN)] {
                let mut ds = Dataset::new(name, GeometryType::None, vec![Field::new("level", FieldType::Double)]);
                ds.push(None, vec![Value::Float(level)]);
                app.session.project.add_table(ds);
            }
            let mut ds = Dataset::new("Sites", GeometryType::Point, vec![Field::new("population_2020", FieldType::Integer)]);
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(7)]);
            app.session.project.add_table(ds);
            app
        };
        let mut app = with(true);
        // What an export says besides that the download was offered.
        let export = |app: &mut RustGisApp, table: &str, format: &str| {
            let mark = app.session.notice_mark();
            app.run("ui.exportTable", json!({"table": table, "format": format})).unwrap();
            app.session
                .notices_since(mark)
                .iter()
                .filter(|n| !n.text.starts_with("Download offered"))
                .map(|n| (n.loss(), n.text.clone()))
                .collect::<Vec<_>>()
        };
        for format in ["csv", "geojson", "parquet"] {
            assert_eq!(export(&mut app, "Totals", format), [], "{format}");
            let (name, bytes) = taken.lock().unwrap().pop().unwrap();
            assert_eq!(name, format!("Totals.{format}"));
            if format == "csv" {
                assert_eq!(String::from_utf8(bytes).unwrap(), "level\n2.5\n");
            }
        }
        let said = export(&mut app, "Gaps", "geojson");
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0].0, Some(LossCode::DroppedValue));
        assert!(said[0].1.starts_with("Gaps.geojson: 1 attribute value(s)"), "{said:?}");
        let said = export(&mut app, "Sites", "shp");
        assert!(said.len() == 1 && said[0].1.contains("'population_2020' → 'population'"), "{said:?}");
        assert_eq!(taken.lock().unwrap().pop().unwrap().0, "Sites.zip");
        // Nothing the browser can't write, and no empty Shapefile: refused, nothing downloaded.
        for (table, format) in [("Totals", "gpkg"), ("Totals", "fgb"), ("Totals", "shp")] {
            taken.lock().unwrap().clear();
            assert!(app.run("ui.exportTable", json!({"table": table, "format": format})).is_err(), "{table}.{format}");
            assert!(taken.lock().unwrap().is_empty(), "{table}.{format}");
        }
        // A table is written as plain Parquet: the GeoParquet options are refused, not dropped.
        let e = app.run("ui.exportTable", json!({"table": "Totals", "format": "parquet", "geoparquet": "2.0"})).unwrap_err();
        assert!(e.contains("a table is written as plain Parquet"), "{e}");
        assert!(taken.lock().unwrap().is_empty());
        // Contents other than those the dialog was opened on, and no table at all.
        let e = app.run("ui.exportTable", json!({"table": "Totals", "format": "csv", "instance": 0})).unwrap_err();
        assert!(e.contains("is gone"), "{e}");
        assert!(app.run("ui.exportTable", json!({"format": "csv"})).unwrap_err().contains("open a standalone table"));
        assert!(taken.lock().unwrap().is_empty());
        // The table in the attribute table, when none is named.
        app.session.table_standalone = app.session.project.tables.first().map(|t| t.id);
        app.run("ui.exportTable", json!({"format": "csv"})).unwrap();
        assert_eq!(taken.lock().unwrap().pop().unwrap().0, "Totals.csv");
        let mut refused = with(false);
        let _ = refused.run("ui.exportTable", json!({"table": "Gaps", "format": "geojson"}));
        assert!(refused.session.notices.iter().any(|n| n.error && n.text.contains("browser rejected download")));
        assert!(!refused.session.notices.iter().any(|n| n.text.contains("written as null")), "nothing was downloaded");
    }

    /// The web download says the numbers GeoJSON can't hold, written as null, with their code, once
    /// the browser takes the file; a refused download says nothing of them.
    #[test]
    fn feature_download_says_numbers_written_as_null() {
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        use rustgis_engine::geom::Coord;
        // A NaN accepted, a NaN refused, and finite numbers only (nothing to say).
        for (accept, first) in [(true, f64::NAN), (false, f64::NAN), (true, 2.5)] {
            let download: Box<dyn Fn(&str, std::sync::Arc<Vec<u8>>) -> Result<(), String>> =
                if accept { Box::new(|_, _| Ok(())) } else { Box::new(|_, _| Err("browser rejected download".into())) };
            let mut app = RustGisApp::with_sample().with_services(Services { download: Some(download), ..Default::default() });
            let mut ds = Dataset::new("Gauges", GeometryType::Point, vec![Field::new("level", FieldType::Double)]);
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Float(first)]);
            ds.push(Some(Geometry::Point(Coord::new(3.0, 4.0))), vec![Value::Float(1.5)]);
            let id = app.session.map_mut().add_dataset(ds);
            let mark = app.session.notice_mark();
            let run = app.run("ui.exportLayer", json!({"layer": id, "format": "geojson"}));
            if accept {
                run.unwrap();
            }
            let said: Vec<_> =
                app.session.notices_since(mark).iter().filter(|n| n.text.contains("written as null")).map(|n| n.loss()).collect();
            let expected = if accept && first.is_nan() { vec![Some(rustgis_engine::data::loss::LossCode::DroppedValue)] } else { vec![] };
            assert_eq!(said, expected, "accepted: {accept}, first: {first}");
        }
    }

    /// The web app's Shapefile download says which field names it changed, once the browser takes
    /// the file; names that fit, other formats and a refused download say nothing of them.
    #[test]
    fn shapefile_download_says_which_field_names_it_changed() {
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        use rustgis_engine::geom::Coord;
        let changed = |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text.contains("changed to fit a Shapefile")).count();
        let with = |accept: bool| {
            let download: Box<dyn Fn(&str, std::sync::Arc<Vec<u8>>) -> Result<(), String>> =
                if accept { Box::new(|_, _| Ok(())) } else { Box::new(|_, _| Err("browser rejected download".into())) };
            let mut app = RustGisApp::with_sample().with_services(Services { download: Some(download), ..Default::default() });
            let mut ds = Dataset::new(
                "Sites",
                GeometryType::Point,
                vec![
                    Field::new("population_2020", FieldType::Integer),
                    Field::new("notes", FieldType::Text),
                    Field::new("big", FieldType::Integer),
                ],
            );
            ds.push(
                Some(Geometry::Point(Coord::new(1.0, 2.0))),
                vec![Value::Int(1), Value::Text("x".repeat(300)), Value::Int(9_007_199_254_740_993)],
            );
            let id = app.session.map_mut().add_dataset(ds);
            app.session.active_layer = Some(id);
            app
        };
        let mut app = with(true);
        // The browser's export refuses a GeoPackage mode for another format, as the desktop's does.
        assert!(app.run("ui.exportLayer", json!({"format": "geojson", "mode": "replaceTable"})).is_err());
        assert_eq!(changed(&app), 0);
        // As the command reads them: no table name given is none.
        app.run("ui.exportLayer", json!({"format": "geojson", "mode": " newFile ", "tableName": ""})).unwrap();
        assert_eq!(changed(&app), 0, "GeoJSON keeps the names");
        app.run("ui.exportLayer", json!({"format": "shp"})).unwrap();
        assert_eq!(changed(&app), 1);
        assert!(app.session.notices.iter().any(|n| n.text == "Sites.zip: 1 text value was cut to at most 254 bytes, in 'notes'"));
        assert!(
            app.session
                .notices
                .iter()
                .any(|n| n.text == "Sites.zip: 1 value couldn't be written to its dBase field and was left empty, in 'big'")
        );
        assert!(app.session.notices.iter().any(|n| n.text
            == "Sites.zip: 1 field name was changed to fit a Shapefile (10 bytes at most, unique ignoring case): \
                'population_2020' → 'population'"));
        app.run("ui.exportLayer", json!({"format": "geojson"})).unwrap();
        assert_eq!(changed(&app), 1, "GeoJSON keeps the name");
        let mut app = with(false);
        let _ = app.run("ui.exportLayer", json!({"format": "shp"}));
        assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("browser rejected download")));
        assert_eq!(changed(&app), 0, "nothing was downloaded");
        assert!(!app.session.notices.iter().any(|n| n.text.contains("254 bytes") || n.text.contains("left empty")));
        let mut app = with(true);
        let countries = app.session.map().layers.iter().find(|l| l.name == "Countries").map(|l| l.id);
        app.session.active_layer = countries;
        app.run("ui.exportLayer", json!({"format": "shp"})).unwrap();
        assert_eq!(changed(&app), 0, "the sample's names fit");
        assert!(!app.session.notices.iter().any(|n| n.text.contains("254 bytes") || n.text.contains("left empty")));
    }

    /// Browser layer export computes format-loss notes in the layer's export CRS and emits no
    /// export notices (including left-out features and missing `.prj`) when the download fails.
    #[test]
    fn browser_export_uses_layer_crs_and_suppresses_notes_on_failed_download() {
        use rustgis_engine::data::raster::Crs;
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        use rustgis_engine::geom::Coord;

        let gnomonic = Crs::parse("+proj=gnom +lat_0=51 +lon_0=9 +datum=WGS84 +units=m +no_defs").unwrap();
        assert!(rustgis_engine::data::raster::wkt::to_wkt(gnomonic).is_none());
        let make_app = |accept: bool| {
            let download: Box<dyn Fn(&str, std::sync::Arc<Vec<u8>>) -> Result<(), String>> =
                if accept { Box::new(|_, _| Ok(())) } else { Box::new(|_, _| Err("download blocked".into())) };
            let mut app = RustGisApp::with_sample().with_services(Services { download: Some(download), ..Default::default() });
            let mut ds = Dataset::new("Partial", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
            ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("ok".into())]);
            ds.push(None, vec![Value::Text("no geom".into())]);
            ds.crs = Some(gnomonic);
            ds.held_in = gnomonic;
            let id = app.session.map_mut().add_dataset(ds);
            app.session.active_layer = Some(id);
            app
        };

        // Accepted download emits both left-out and missing-.prj notices for the projected layer.
        let mut app = make_app(true);
        let mark = app.session.notice_mark();
        app.run("ui.exportLayer", json!({"format": "shp"})).unwrap();
        let notices = app.session.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("left out")), "expected left-out notice, got: {notices:?}");
        assert!(
            notices.iter().any(|n| n.text.contains("no .prj written") && n.text.contains(&gnomonic.label())),
            "expected missing-.prj notice, got: {notices:?}"
        );

        // Failed download must not emit left-out feature notices or missing-.prj notices.
        let mut app = make_app(false);
        let mark = app.session.notice_mark();
        let refused = app.run("ui.exportLayer", json!({"format": "shp"}));
        assert!(refused.as_ref().is_err_and(|e| e.contains("download blocked")), "{refused:?}");
        let notices = app.session.notices_since(mark);
        assert!(
            !notices.iter().any(|n| n.text.contains("left out") || n.text.contains("no .prj written")),
            "failed download emitted export notices: {notices:?}"
        );
    }

    /// Export Features into an existing GeoPackage: the file is picked to open, not to save over,
    /// and the layer goes in as the table named in the dialog, beside the file's others.
    #[test]
    fn export_features_adds_a_table_to_a_picked_geopackage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("county.gpkg");
        let mut app = RustGisApp::with_sample();
        app.run("share.exportLayer", json!({"layer": "Cities", "path": path})).unwrap();
        app.session.active_layer = app.session.map().layer_by_name("Countries").map(|l| l.id);
        app.run("ui.dialog", json!({"name": "exportLayer"})).unwrap();
        let (id, instance) = app.dialogs.export_layer.unwrap();
        // Another layer selected while the dialog is open: the dialog's is the one exported.
        app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(path.display().to_string()));
        let p = json!({"format": "gpkg", "mode": "addTable", "tableName": "borders", "layer": id, "instance": instance});
        app.run("ui.exportLayer", p).unwrap();
        // Written on a thread of its own: waits for it to land.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while crate::exportjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the export never landed");
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for GeoPackage export completion
        }
        assert_eq!(rustgis_engine::data::source::layers(&path).unwrap(), ["Cities", "borders"]);
        let countries = app.session.map().layer_by_name("Countries").map(|l| l.dataset.features.len() as u64);
        assert_eq!(rustgis_engine::data::source::open_path(&path, Some("borders")).unwrap().info().count, countries);
        // An unknown mode is refused before a file is asked for (the pick isn't taken).
        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(path.display().to_string()));
        assert!(app.run("ui.exportLayer", json!({"format": "gpkg", "mode": "append"})).unwrap_err().contains("unknown mode"));
        assert!(crate::dialogs::PICKED.with(|p| p.borrow_mut().take()).is_some());
        // A layer by name is that layer; one not there is refused, not taken for the active one.
        let e = app.run("ui.exportLayer", json!({"format": "gpkg", "mode": "addTable", "layer": "Nowhere"})).unwrap_err();
        assert!(e.contains("Nowhere"), "{e}");
        // A layer or instance of the wrong kind is refused, not taken for the active or a reused layer.
        let e =
            app.run("ui.exportLayer", json!({"format": "gpkg", "mode": "replaceTable", "tableName": "Cities", "layer": true})).unwrap_err();
        assert!(e.contains("\"layer\""), "{e}");
        let e = app
            .run("ui.exportLayer", json!({"format": "gpkg", "mode": "replaceTable", "tableName": "Cities", "layer": id, "instance": "7"}))
            .unwrap_err();
        assert!(e.contains("\"instance\""), "{e}");
        // Cancelling the pick writes nothing.
        let before = std::fs::read(&path).unwrap();
        app.run("ui.exportLayer", json!({"format": "gpkg", "mode": "replaceTable", "tableName": "Cities"})).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn direct_file_result_reports_delivery_instead_of_pending() {
        let pending = json!({"pending": true, "download": 7, "file": "cities.pmtiles"});
        let completed = json!({"file": "cities.pmtiles", "delivered": true, "messages": ["Exported cities"]});
        assert_eq!(complete_gp_file(Ok(pending.clone()), 7, &Ok(completed.clone())), Ok(completed));
        assert_eq!(complete_gp_file(Ok(pending), 7, &Err("browser rejected download".into())), Err("browser rejected download".into()));
    }

    #[test]
    fn delivered_script_and_model_results_keep_their_wrappers_and_other_outputs() {
        let script = json!({
            "ran": [
                {"line": 1, "command": "model.run", "result": {
                    "model": "Export cities",
                    "ran": [
                        {"step": 1, "node": "export", "tool": "vectorToPmtiles",
                            "result": {"pending": true, "download": 7, "file": "cities.pmtiles"}},
                        {"step": 2, "node": "buffer", "tool": "buffer", "result": {"layer": 42}}
                    ],
                    "outputs": [{"node": "buffer", "layer": 42}]
                }},
                {"line": 2, "command": "map.zoom", "result": {"zoom": 5}}
            ]
        });
        let completed = json!({"file": "cities.pmtiles", "delivered": true, "messages": ["Exported cities"]});
        let mut expected = script.clone();
        expected["ran"][0]["result"]["ran"][0]["result"] = completed.clone();
        assert_eq!(complete_gp_file(Ok(script), 7, &Ok(completed)), Ok(expected));
    }

    #[test]
    fn any_matching_failed_export_fails_the_compound_command() {
        let script = json!({"ran": [
            {"line": 1, "command": "gp.run", "result": {"pending": true, "download": 7, "file": "cities.pmtiles"}},
            {"line": 2, "command": "gp.run", "result": {"pending": true, "download": 8, "file": "roads.pmtiles"}}
        ]});
        let cities = Ok(json!({"file": "cities.pmtiles", "delivered": true, "messages": []}));
        let after_first = complete_gp_file(Ok(script), 7, &cities);
        assert_eq!(complete_gp_file(after_first, 8, &Err("roads download rejected".into())), Err("roads download rejected".into()));
    }

    #[test]
    fn unrelated_delivery_failures_do_not_change_the_command_result() {
        let script = json!({"ran": [
            {"line": 1, "command": "gp.run", "result": {"pending": true, "download": 7, "file": "cities.pmtiles"}},
            {"line": 2, "command": "layer.color", "params": {"download": 8}, "result": {"layer": 42}}
        ]});
        assert_eq!(complete_gp_file(Ok(script.clone()), 8, &Err("unrelated download failed".into())), Ok(script));
        assert_eq!(
            complete_gp_file(Err("script command failed".into()), 7, &Err("download failed".into())),
            Err("script command failed".into())
        );
    }

    #[test]
    fn acknowledgment_errors_still_have_one_error_notice() {
        let mut app = RustGisApp::with_sample();
        assert_eq!(app.run("gp.fileDelivered", json!({"id": u64::MAX})), Err("no pending file with that id".into()));
        assert_eq!(app.session.notices.iter().filter(|n| n.error && n.text == "no pending file with that id").count(), 1);
        let mark = app.session.notice_mark();
        let error = app.acknowledge_gp_file(u64::MAX, None).unwrap_err();
        assert_eq!(error, "no pending file with that id");
        // A surrounding command uses the same reporter; the helper's notice must not be repeated.
        app.command_failed("gp.fileDelivered", &error, mark);
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.error && n.text == error).count(), 1);
    }
}

#[cfg(test)]
mod peer_output_tests {
    use super::*;

    /// Completed rankings belong to the replaced project, through User and peer entry points.
    #[test]
    fn project_replacement_clears_similar_output() {
        for peer in [false, true] {
            let mut app = RustGisApp::new(Session::new(Project::default()));
            app.workflow.section = "similar";
            app.workflow.result = Some(json!({"similar":[{"row":1,"distance":0.5}]}));
            app.workflow.error = Some("old project error".into());
            assert!(app.open_peer_text("invalid project").is_err());
            assert!(app.workflow.result.is_some() && app.workflow.error.is_some(), "a refused replacement keeps current output");
            if peer {
                let (text, _) = Project::default().saved_text(None).unwrap();
                app.open_peer_text(&text).unwrap();
            } else {
                app.run("project.new", json!({})).unwrap();
            }
            assert!(app.workflow.result.is_none() && app.workflow.error.is_none(), "a replacement cannot show old row indices");
        }
    }

    /// Replacing the project (via command or peer text) clears any active task-step edit and step index.
    #[test]
    fn project_replacement_clears_task_edit_and_step() {
        for peer in [false, true] {
            let mut app = RustGisApp::with_sample();
            app.ws.task_edit = Some((1, "Old title".into(), "Old instructions".into()));
            app.ws.task_step = 3;
            if peer {
                let (text, _) = Project::default().saved_text(None).unwrap();
                app.open_peer_text(&text).unwrap();
            } else {
                app.run("project.new", json!({})).unwrap();
            }
            assert!(app.ws.task_edit.is_none(), "peer={peer}: task_edit must be cleared on project replace");
            assert_eq!(app.ws.task_step, 0, "peer={peer}: task_step must reset to 0 on project replace");
        }
    }

    /// Opening a project, package, or template via `open_bytes` when unsaved edits exist and
    /// `save_project` is present asks the save prompt instead of silently discarding edits, and
    /// sets `ui.web_file` once a deferred `.rgis` replacement completes.
    #[test]
    fn open_bytes_with_asks_to_save_unsaved_edits_before_replacing() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;

        let (other_text, _) = Project::default().saved_text(None).unwrap();
        let pkg_bytes = rustgis_engine::data::zip::write(&[("other.rgis".into(), other_text.as_bytes().to_vec())]).unwrap();

        for (file, bytes, expected_web_file) in [
            ("other.rgis", other_text.as_bytes(), Some("other.rgis")),
            ("other.rgispkg", pkg_bytes.as_slice(), None),
            ("other.rgistemplate", other_text.as_bytes(), None),
        ] {
            let mut app = RustGisApp::with_sample();
            app.services.open_async = Some(Box::new(|_| {}));
            app.services.save_project = Some(Box::new(|_, _, _| Ok(())));
            app.run("map.rename", json!({"name": "Unsaved Map"})).unwrap();
            assert!(app.session.dirty());

            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.state_mut().open_bytes(file, bytes).unwrap();
            assert!(saveprompt::waiting(h.state()), "{file}: expected save prompt to wait for user answer");
            assert_eq!(h.state().session.map().name, "Unsaved Map", "{file}: unsaved edits must not be discarded yet");
            assert!(h.state().ui.web_file.is_none(), "{file}: web_file must not be set while waiting on save prompt");

            for _ in 0..3 {
                h.step();
            }
            h.get_by_role_and_label(Role::Button, "Don't Save").click();
            for _ in 0..3 {
                h.step();
            }
            assert!(!saveprompt::waiting(h.state()), "{file}: replacement should complete after Don't Save");
            assert_ne!(h.state().session.map().name, "Unsaved Map", "{file}: project should be replaced after Don't Save");
            assert_eq!(h.state().ui.web_file.as_deref(), expected_web_file, "{file}: web_file after deferred replacement");
        }
    }

    /// A QGIS style picked or dropped together with a file of its base name (web, #882 piece 15) is
    /// applied to that file's layer, not opened as a file of its own; one picked alone, one of
    /// another name and files a picker marked for something else are left as they were.
    #[test]
    fn a_style_picked_with_its_file_is_applied_to_it() {
        let points = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{}}]}"#;
        let qml = r#"<qgis version="3.40.0"><layerOpacity>0.4</layerOpacity></qgis>"#;
        let file = |name: &str, text: &str| (name.to_string(), text.as_bytes().to_vec());
        let mut arrived = vec![
            file("Roads.QML", qml),
            file("roads.geojson", points),
            file("lone.qml", qml),
            file("other.geojson", points),
            file(&format!("{SCRIPT_PICK}rivers.qml"), qml),
            file("rivers.geojson", points),
            file("lakes.qml", qml),
            file("lakes.prj", "GEOGCS[]"),
            file("town.qml", qml),
            file("town.qgz", "PK"),
            file("parcels.qml", qml),
            file("parcels.json", points),
            file("work.qml", qml),
            file("work.rgislyr", "{}"),
        ];
        let styles = pair_picked_styles(&mut arrived);
        let mut paired: Vec<_> = styles.keys().collect();
        paired.sort();
        assert_eq!(paired, ["parcels", "roads"], "a plain .json is data; a RustGIS layer file isn't");
        assert_eq!(styles["roads"], ("Roads.QML".to_string(), qml.to_string()));
        let left: Vec<&str> = arrived.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            left,
            [
                "roads.geojson",
                "lone.qml",
                "other.geojson",
                &format!("{SCRIPT_PICK}rivers.qml"),
                "rivers.geojson",
                "lakes.qml",
                "lakes.prj",
                "town.qml",
                "town.qgz",
                "parcels.json",
                "work.qml",
                "work.rgislyr"
            ],
            "a companion (.prj), a project (.qgz) and a RustGIS item take no style"
        );

        let mut app = RustGisApp::with_sample();
        let inbox = Inbox::default();
        app.services.inbox = Some(inbox.clone());
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        let layers = h.state().session.map().layers.len();
        inbox.lock().unwrap().extend([file("sites.qml", qml), file("sites.geojson", points)]);
        h.step();
        let map = h.state().session.map();
        assert_eq!(map.layers.len(), layers + 1, "the style isn't opened as a file of its own");
        assert_eq!(map.layers.iter().find(|l| l.name == "sites").map(|l| l.transparency), Some(60.0));
        assert!(h.state().ui.style_with_next.is_none());

        // A drawing opens Import DXF first: its style isn't applied, and that is said.
        let mark = h.state().session.notice_mark();
        inbox.lock().unwrap().extend([file("plan.qml", qml), file("plan.dxf", "0\nEOF\n")]);
        h.step();
        let said: Vec<_> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("plan.qml picked with its file wasn't applied")), "{said:?}");
        assert!(h.state().ui.style_with_next.is_none());

        // A file that doesn't open: its style isn't applied either, and that is said.
        let mark = h.state().session.notice_mark();
        inbox.lock().unwrap().extend([file("broken.qml", qml), file("broken.geojson", "{not json")]);
        h.step();
        let said: Vec<_> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("broken.qml picked with its file wasn't applied")), "{said:?}");

        // Import QGIS Style waiting for its file takes the dropped `.qml`, paired with nothing.
        h.state_mut().ui.pending_open = Some("style.importQgis");
        inbox.lock().unwrap().extend([file("parks.qml", qml), file("parks.geojson", points)]);
        h.step();
        assert!(h.state().ui.pending_open.is_none(), "the waiting request took a file");
        assert!(h.state().session.map().layers.iter().any(|l| l.name == "parks"), "the data file is still added");

        // A style opened alone as data says how a style is applied.
        let error = h.state_mut().open_bytes("lone.qml", qml.as_bytes()).unwrap_err();
        assert!(error.contains("pick it together with its data file"), "{error}");
    }

    /// While the save prompt asks about replacing the project, a second project file opened is
    /// refused with a notice, and files arriving in the inbox aren't opened into the project
    /// about to be replaced: they're counted in a notice.
    #[test]
    fn files_opened_while_the_save_prompt_waits_are_said() {
        let (text, _) = Project::default().saved_text(None).unwrap();
        let mut app = RustGisApp::with_sample();
        app.services.open_async = Some(Box::new(|_| {}));
        app.services.save_project = Some(Box::new(|_, _, _| Ok(())));
        let inbox = Inbox::default();
        app.services.inbox = Some(inbox.clone());
        app.run("map.rename", json!({"name": "Unsaved Map"})).unwrap();
        let layers = app.session.map().layers.len();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.state_mut().open_bytes("first.rgis", text.as_bytes()).unwrap();
        assert!(saveprompt::waiting(h.state()));
        let mark = h.state().session.notice_mark();
        assert!(h.state_mut().open_bytes("second.rgis", text.as_bytes()).is_err());
        let points = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{}}]}"#;
        inbox
            .lock()
            .unwrap()
            .extend([("a.geojson".to_string(), points.as_bytes().to_vec()), ("b.geojson".to_string(), points.as_bytes().to_vec())]);
        h.step();
        let notices = h.state().session.notices_since(mark);
        assert!(notices.iter().any(|n| n.error && n.text.contains("answer about the unsaved changes")), "got: {notices:?}");
        assert!(notices.iter().any(|n| n.text.contains("2 other files weren't opened")), "got: {notices:?}");
        // A DXF picker cancelled, and one answered, while the prompt waits: both end their
        // requests, and only the answered one is said as held.
        h.state_mut().ui.pending_dxf.insert(7, Value::Null);
        h.state_mut().ui.pending_dxf.insert(8, Value::Null);
        let mark = h.state().session.notice_mark();
        inbox.lock().unwrap().extend([(format!("{DXF_PICK}7:"), Vec::new()), (format!("{DXF_PICK}8:plan.dxf"), b"0\nEOF\n".to_vec())]);
        h.step();
        assert!(h.state().ui.pending_dxf.is_empty(), "{:?}", h.state().ui.pending_dxf);
        let notices = h.state().session.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("Another file wasn't opened")), "got: {notices:?}");
        // A Shapefile picker cancelled while the prompt waits opens nothing and says nothing.
        let mark = h.state().session.notice_mark();
        inbox.lock().unwrap().push((SHAPEFILE_PICK.to_string(), Vec::new()));
        h.step();
        let notices = h.state().session.notices_since(mark);
        assert!(notices.is_empty(), "a cancelled Shapefile picker said: {notices:?}");
        assert_eq!(h.state_mut().open_picked(SHAPEFILE_PICK, &[]), Ok(Value::Null));
        assert!(h.state_mut().open_picked(&format!("{SHAPEFILE_PICK}roads.shp"), &[]).is_err(), "a non-zip name is still refused");
        // A cancelled Add Delimited Text picker opens nothing and ends its request.
        h.state_mut().ui.pending_csv = Some(Value::Null);
        let mark = h.state().session.notice_mark();
        inbox.lock().unwrap().push((DELIMITED_PICK.to_string(), Vec::new()));
        h.step();
        assert!(
            h.state().ui.pending_csv.is_none() && h.state().dialogs.open.is_none(),
            "a cancelled Add Delimited Text opened {:?}",
            h.state().dialogs.open
        );
        assert!(h.state().session.notices_since(mark).is_empty());
        // A picked file held while the prompt waits ends the picker's request: the command it
        // was for isn't left for the next file opened.
        h.state_mut().ui.pending_open = Some("project.fromTemplate");
        inbox.lock().unwrap().push(("other.rgistemplate".to_string(), b"{}".to_vec()));
        h.step();
        assert_eq!(h.state().ui.pending_open, None);
        h.state_mut().ui.pending_csv = Some(json!({"x": "lon", "y": "lat"}));
        let mark = h.state().session.notice_mark();
        inbox.lock().unwrap().push((format!("{DELIMITED_PICK}places.csv"), b"lon,lat\n1,2\n".to_vec()));
        h.step();
        assert!(h.state().ui.pending_csv.is_none(), "a held Add Delimited Text answer ends its request");
        // Held, not opened: no dialog, and said.
        assert!(h.state().dialogs.open.is_none(), "{:?}", h.state().dialogs.open);
        let notices = h.state().session.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("Another file wasn't opened")), "got: {notices:?}");
        assert_eq!(h.state().session.map().layers.len(), layers, "nothing is added to the project about to be replaced");
        assert_eq!(h.state().session.map().name, "Unsaved Map");
    }

    #[test]
    fn browser_delimited_picker_ignores_stale_files_and_refusals() {
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let options = json!({"x": "lon", "y": "lat"});
        app.ui.csv_request = 2;
        app.ui.pending_csv = Some(options.clone());
        let csv = b"lon,lat\n1,2\n";

        app.open_picked(&format!("{DELIMITED_REQUEST_PICK}1:"), &[]).unwrap();
        app.open_picked(&format!("{DELIMITED_REQUEST_PICK}1:stale.csv"), csv).unwrap();
        assert_eq!(app.ui.pending_csv, Some(options));
        assert!(app.session.map().layers.is_empty());

        app.open_picked(&format!("{DELIMITED_REQUEST_PICK}2:current.csv"), csv).unwrap();
        assert!(app.ui.pending_csv.is_none());
        assert_eq!(app.session.map().layers.len(), 1);
        assert_eq!(app.session.map().layers.first().map(|layer| layer.name.as_str()), Some("current"));

        app.ui.csv_request = 3;
        app.ui.pending_csv = Some(Value::Null);
        app.open_picked(&format!("{DELIMITED_REQUEST_PICK}3:"), &[]).unwrap();
        assert!(app.ui.pending_csv.is_none());
        assert!(app.dialogs.open.is_none());
    }

    /// A project arriving in the inbox after data opens first: the data isn't added to the
    /// project about to be replaced, and is said while the save prompt waits.
    #[test]
    fn an_inbox_project_opens_before_the_data_with_it() {
        let (text, _) = Project::default().saved_text(None).unwrap();
        let mut app = RustGisApp::with_sample();
        app.services.open_async = Some(Box::new(|_| {}));
        app.services.save_project = Some(Box::new(|_, _, _| Ok(())));
        let inbox = Inbox::default();
        app.services.inbox = Some(inbox.clone());
        app.run("map.rename", json!({"name": "Unsaved Map"})).unwrap();
        let layers = app.session.map().layers.len();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        let mark = h.state().session.notice_mark();
        let points = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{}}]}"#;
        inbox
            .lock()
            .unwrap()
            .extend([("a.geojson".to_string(), points.as_bytes().to_vec()), ("other.rgis".to_string(), text.into_bytes())]);
        h.step();
        assert!(saveprompt::waiting(h.state()), "the project asks about the unsaved changes");
        assert_eq!(h.state().session.map().layers.len(), layers, "the data isn't added to the project about to be replaced");
        let notices = h.state().session.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("Another file wasn't opened")), "got: {notices:?}");
        // A template and a package replace the project too, and sort first the same way.
        assert!(replaces_project("other.rgistemplate") && replaces_project("x.rgispkg") && !replaces_project("a.geojson"));
    }

    /// A downloaded project deferred by the save prompt keeps the reach it was received with,
    /// for that replacement only.
    #[test]
    fn a_deferred_download_keeps_its_reach() {
        use rustgis_engine::render::rustgis_tiles::address::Reach;
        let (text, _) = Project::default().saved_text(None).unwrap();
        let mut app = RustGisApp::with_sample();
        app.services.open_async = Some(Box::new(|_| {}));
        app.services.save_project = Some(Box::new(|_, _, _| Ok(())));
        app.run("map.rename", json!({"name": "Unsaved Map"})).unwrap();
        let was = app.session.receiving(Some(Reach::Public));
        app.ui.opening_file = true;
        app.run_by_user("project.openText", json!({"text": text, "fileName": "remote.rgis"})).unwrap();
        app.ui.opening_file = false;
        app.session.receiving(was);
        assert!(
            matches!(&app.save_prompt.asking, Some(saveprompt::Discard::Replace(_, _, true, Some(Reach::Public)))),
            "{:?}",
            app.save_prompt.asking
        );
    }

    /// Only a project file the user opened names the browser file: the same `project.openText`
    /// from a script, Command Search or the Assistant leaves Save asking where to save.
    #[test]
    fn only_an_opened_file_names_the_browser_file() {
        let (text, _) = Project::default().saved_text(None).unwrap();
        let mut app = RustGisApp::with_sample();
        app.run("project.openText", json!({"text": text, "fileName": "scripted.rgis"})).unwrap();
        assert!(app.ui.web_file.is_none(), "a scripted project.openText must not name the browser file");
        app.open_bytes("opened.rgis", text.as_bytes()).unwrap();
        assert_eq!(app.ui.web_file, Some(format!("{}.rgis", app.session.project.name)));
        assert!(!app.ui.opening_file);
    }

    /// Drives the actual receiving wrapper, including the UI state a direct Session call misses.
    #[test]
    fn peer_project_uses_import_authority_and_resets_old_ui_work() {
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::sync::{Arc, Mutex};
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::with_sample();
        app.session.project.maps[0].layers[0].dataset.source = Some("https://h.invalid/?token=RGSYNTH_4".into());
        let (text, _) = app.session.project.saved_text(None).unwrap();
        app.session.run("task.new", &json!({"name":"prior","steps":[]})).unwrap();
        app.assistant.input = "old project action".into();
        app.assistant.send_when_ready = true;
        app.ui.web_file = Some("prior.rgis".into());
        let generation = app.session.opened;
        app.ui.cog_probes.push((
            json!({"url":"https://peer-probe.invalid/elevation.tif?token=RGSYNTH_peer_probe","name":"Elevation"}),
            None,
            Default::default(),
        ));
        app.dialogs.info = Some(crate::serviceui::downloading("Elevation"));
        let probe_mark = app.session.notice_mark();
        app.open_peer_text(&text).unwrap();
        assert_ne!(app.session.opened, generation);
        assert!(app.ui.cog_probes.is_empty());
        assert!(app.dialogs.info.is_none(), "a retired peer probe cannot keep the reading message open");
        let retired = app
            .session
            .notices_since(probe_mark)
            .iter()
            .filter(|n| n.text.contains("peer-probe.invalid/elevation.tif") && n.text.contains("project was closed"))
            .count();
        assert_eq!(retired, 1, "the peer replacement must say which pending read was omitted");
        assert!(app.session.notices_since(probe_mark).iter().all(|n| !n.text.contains("RGSYNTH_peer_probe")));
        let clean_mark = app.session.notice_mark();
        app.open_peer_text(&text).unwrap();
        assert!(
            app.session.notices_since(clean_mark).iter().all(|n| !n.text.contains("project was closed")),
            "a clean peer replacement does not replay a retired read"
        );
        assert!(app.session.project.tasks.is_empty());
        assert!(app.ui.web_file.is_none() && !app.assistant.sending_when_ready());
        assert!(!serde_json::to_string(&app.session.project).unwrap().contains("RGSYNTH_4"));

        // Both replacement paths retire ready answers and reads still waiting for their document.
        for peer in [false, true] {
            for ready in [false, true] {
                let sent = Arc::new(Mutex::new(Vec::new()));
                let held = Arc::new(Mutex::new(Vec::<(String, cache::Done)>::new()));
                let (seen, callbacks) = (sent.clone(), held.clone());
                cache::set_fetcher(move |url, done| {
                    let plain = cache::split_download_limit(&url).0.to_string();
                    if !plain.starts_with("https://review29-service.invalid/") {
                        done(Err("outside the service fixture".into()));
                        return;
                    }
                    seen.lock().unwrap().push(plain.clone());
                    callbacks.lock().unwrap().push((plain, done));
                });
                let mut app = RustGisApp::with_sample();
                let (text, _) = app.session.project.saved_text(None).unwrap();
                let api = "https://review29-service.invalid/collections";
                let caps = json!({"collections":[
                    {"id":"next","links":[{"rel":"tilesets-map","href":format!("{api}/next/tiles")}]},
                    {"id":"ready","links":[{"rel":"tilesets-map","href":format!("{api}/ready/tiles")}]}
                ]})
                .to_string();
                let listing = app.session.run("service.layers", &json!({"url":api,"type":"ogcapi","text":caps})).unwrap();
                let source = crate::serviceui::ServiceSource { url: api.into(), kind: "ogcapi", text: caps, documents: Vec::new() };
                for layer in listing["layers"].as_array().unwrap() {
                    crate::serviceui::add_layer_from(&mut app, &source, layer, "", None, ready, None, None, None).unwrap();
                }
                let caps = r#"<wcs:Capabilities version="2.0.1" xmlns:wcs="http://www.opengis.net/wcs/2.0" xmlns:ows="http://www.opengis.net/ows/2.0">
                <wcs:Contents><wcs:CoverageSummary><wcs:CoverageId>soc</wcs:CoverageId><ows:Title>Old coverage</ows:Title>
                <ows:WGS84BoundingBox><ows:LowerCorner>5 49.2</ows:LowerCorner><ows:UpperCorner>5.8 50</ows:UpperCorner></ows:WGS84BoundingBox>
                </wcs:CoverageSummary></wcs:Contents></wcs:Capabilities>"#;
                let url = "https://review29-service.invalid/wcs";
                let listing = app.session.run("service.layers", &json!({"url":url,"type":"wcs","text":caps})).unwrap();
                let source = crate::serviceui::ServiceSource { url: url.into(), kind: "wcs", text: caps.into(), documents: Vec::new() };
                crate::serviceui::add_layer_from(&mut app, &source, &listing["layers"][0], "", None, ready, None, None, None).unwrap();
                assert_eq!(app.ui.service_steps.len(), 3);
                assert_eq!(sent.lock().unwrap().len(), 3);
                let finish = || {
                    for (url, done) in std::mem::take(&mut *held.lock().unwrap()) {
                        let body = if url.contains("/next/tiles") {
                            json!({"tilesets":[{"tileMatrixSetURI":"WebMercatorQuad","links":[{"rel":"self","href":"https://review29-service.invalid/next-document"}]}]}).to_string()
                        } else if url.contains("/ready/tiles") {
                            json!({"links":[{"rel":"item","type":"image/png","href":"https://review29-service.invalid/tiles/{tileMatrix}/{tileRow}/{tileCol}.png"}]}).to_string()
                        } else {
                            r#"<CoverageDescriptions><CoverageDescription><Envelope srsName="http://www.opengis.net/def/crs/EPSG/0/4326" axisLabels="Lat Long"><lowerCorner>49.2 5</lowerCorner><upperCorner>50 5.8</upperCorner></Envelope></CoverageDescription></CoverageDescriptions>"#.into()
                        };
                        done(Ok(body.into_bytes()));
                    }
                };
                if ready {
                    finish();
                }
                if peer {
                    app.open_peer_text(&text).unwrap();
                } else {
                    app.session.run("project.openText", &json!({"text":text})).unwrap();
                }
                let (layers, tiles) = (app.session.map().layers.len(), app.session.map().tiles.len());
                app.dialogs.info = Some("Current project info".into());
                app.dialogs.error = Some("Current project error".into());
                let mark = app.session.notice_mark();
                app.poll_service_steps();
                let drained = app.ui.service_steps.is_empty();
                if !ready {
                    finish();
                }
                app.poll_service_steps();
                // Drain any forbidden follow-up too, so a failing test leaves no in-flight fetch.
                for (_, done) in std::mem::take(&mut *held.lock().unwrap()) {
                    done(Err("stale service request".into()));
                }
                assert!(drained && app.ui.service_steps.is_empty(), "old steps must retire before inspecting their slots");
                assert_eq!(sent.lock().unwrap().len(), 3, "no old next-document or coverage request may start");
                assert_eq!((app.session.map().layers.len(), app.session.map().tiles.len()), (layers, tiles));
                assert!(app.ui.downloads.is_empty() && app.ui.cog_probes.is_empty());
                assert_eq!(app.dialogs.info.as_deref(), Some("Current project info"));
                assert_eq!(app.dialogs.error.as_deref(), Some("Current project error"));
                assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.text.contains("project was closed")).count(), 3);
            }
        }
    }

    /// Peer project replacement clears active map sketches, shape drags, plugin picks, pending
    /// symbology, attribute-table views and in-progress task step edits just like User replacement.
    #[test]
    fn peer_project_replacement_clears_editing_and_transient_ui_state() {
        let mut app = RustGisApp::with_sample();
        let (text, _) = Project::default().saved_text(None).unwrap();
        let shapes = app.session.map_mut().add_dataset(rustgis_engine::data::Dataset::new(
            "Shapes",
            rustgis_engine::data::GeometryType::Polygon,
            vec![rustgis_engine::data::Field::new("kind", rustgis_engine::data::FieldType::Text)],
        ));
        app.session.active_layer = Some(shapes);
        app.run("edit.enable", json!({"on": true})).unwrap();
        let layer_ref = app.session.map().layer(shapes).unwrap();
        let instance = layer_ref.instance_id();
        app.ui.symbology_pending = Some(PendingUniqueSymbology::new(&app.session, layer_ref, "kind".into()));
        app.ui.plugin_panel.set_picking_for_tests("demo", "extent");
        app.ws.task_edit = Some((0, "Step".into(), "Instructions".into()));
        app.table.seed_view_for_tests(app.session.opened, instance);

        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1000.0, 700.0)).with_max_steps(32).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(3);
        let view = h.state().map.view_rect.unwrap().0;
        let at = view.center();
        // Start an active rotated-box drag and a pending plugin pick, then verify peer replacement clears them.
        h.state_mut().run("tool.set", json!({"tool": "rotatedBox"})).unwrap();
        assert!(crate::boxedit::drag_start(h.state_mut(), view, at, true));
        crate::boxedit::drag_to(h.state_mut(), view, at + egui::vec2(40.0, 40.0), false);
        assert!(crate::boxedit::drawing(h.state()));
        // Re-set plugin pick since tool.set cleared it.
        h.state_mut().ui.plugin_panel.set_picking_for_tests("demo", "extent");
        assert!(h.state().ui.plugin_panel.is_picking_for_tests());

        h.state_mut().open_peer_text(&text).unwrap();
        assert!(!crate::boxedit::drawing(h.state()), "open_peer_text must cancel active box drag");
        assert!(!h.state().ui.plugin_panel.is_picking_for_tests(), "open_peer_text must cancel plugin panel pick");
        assert!(h.state().ui.symbology_pending.is_none(), "open_peer_text must clear stale symbology_pending");
        assert!(h.state().ws.task_edit.is_none(), "open_peer_text must clear ws.task_edit");
        assert!(!h.state().table.has_views_for_tests(), "open_peer_text must prune old table views");

        // Also verify an active map sketch is cancelled by open_peer_text.
        h.state_mut().run("tool.set", json!({"tool": "measure"})).unwrap();
        h.run_steps(2);
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        }
        h.run_steps(2);
        assert_eq!(h.state().map.sketch_len(), 1);
        h.state_mut().open_peer_text(&text).unwrap();
        assert_eq!(h.state().map.sketch_len(), 0, "open_peer_text must cancel active map sketch");
    }

    /// Every extension handled by `ui.openItem` (plus layout templates and models opened via
    /// `"item"`) must stay covered by `PROJECT_EXTS` and `ITEM_EXTS`.
    #[test]
    fn shared_picker_extension_lists_cover_all_open_item_specs() {
        for &(kind, _, exts, _, purpose) in OPEN_ITEMS {
            match purpose {
                "project" => {
                    for ext in exts {
                        assert!(PROJECT_EXTS.contains(ext), "PROJECT_EXTS is missing .{ext} for {kind}");
                    }
                }
                "item" => {
                    for ext in exts {
                        assert!(ITEM_EXTS.contains(ext), "ITEM_EXTS is missing .{ext} for {kind}");
                    }
                }
                "geolibre" => assert_eq!(exts, GEOLIBRE_EXTS, "the GeoLibre picker must offer what {kind} opens"),
                _ => {}
            }
        }
        for ext in std::iter::once(&"rgislayout").chain(modeldesigner::MODEL_EXTS.iter()) {
            assert!(ITEM_EXTS.contains(ext), "ITEM_EXTS is missing .{ext}");
        }
    }

    /// Opening a `.qgs` or `.qgz` file from bytes without a pending picker command (as browser
    /// Open Project and drag-and-drop do) routes directly to `project.importQgis`.
    #[test]
    fn open_bytes_routes_qgis_projects_to_import_qgis() {
        let qgs = r#"<qgis projectname="Browser QGIS"><title>Browser QGIS</title><projectlayers/></qgis>"#;
        let qgz = rustgis_engine::data::zip::write(&[("demo.qgs".into(), qgs.as_bytes().to_vec())]).unwrap();

        for (file_name, bytes) in [("demo.qgs", qgs.as_bytes()), ("demo.qgz", qgz.as_slice())] {
            let mut app = RustGisApp::new(Session::new(Project::default()));
            let maps_before = app.session.project.maps.len();
            assert!(app.ui.pending_open.is_none());
            app.open_bytes_with(file_name, bytes, None).unwrap_or_else(|e| panic!("{file_name}: {e}"));
            assert_eq!(app.session.project.maps.len(), maps_before + 1, "{file_name} must import a new map");
            assert_eq!(app.session.map().name, "Browser QGIS", "{file_name}");
        }
    }

    /// A Shapefile's `.shp` or `.shx` picked by itself in the browser says what to add it with (#1414).
    #[test]
    fn open_bytes_says_what_a_lone_shapefile_part_needs() {
        // The start of a .shp or .shx header: file code 9994, then version 1000, which isn't UTF-8.
        let mut header = vec![0u8; 100];
        header[2..4].copy_from_slice(&[0x27, 0x0a]);
        header[28..30].copy_from_slice(&[0xe8, 0x03]);
        for (file_name, said) in [("roads.shp", "together with its .dbf"), ("ROADS.SHX", "together with its .shp")] {
            let mut app = RustGisApp::new(Session::new(Project::default()));
            let error = app.open_bytes(file_name, &header).unwrap_err();
            assert!(error.contains(file_name) && error.contains(said), "{error}");
        }
    }
}

#[cfg(test)]
mod look_tests {
    use super::RustGisApp;
    use crate::theme;

    /// App whose preferences answer only these keys, with a theme no folder ships.
    fn app_with(prefs: &'static [(&'static str, &'static str)]) -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        app.themes.push(theme::Theme {
            name: "Mine".to_string(),
            dark: true,
            tokens: theme::Tokens::dark(),
            metrics: theme::Metrics::standard(),
            notes: Vec::new(),
        });
        app.services.load_pref = Some(Box::new(move |key: &str| prefs.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_string())));
        app
    }

    #[test]
    fn theme_startup_reads_after_the_saved_language_is_selected() {
        struct RestoreLanguage(crate::i18n::Lang);
        impl Drop for RestoreLanguage {
            /// Restores this test thread's caller language even if the startup assertion fails.
            fn drop(&mut self) {
                crate::i18n::set_current(self.0);
            }
        }
        let _restore = RestoreLanguage(crate::i18n::current());
        crate::i18n::set_current(crate::i18n::Lang::EN);
        let app = RustGisApp::with_sample();
        assert_eq!(app.themes_revision, 0, "construction must not read user themes or emit their notices");
        assert_eq!(app.themes.len(), 2, "built-in themes remain available before platform services");
        let services = super::Services {
            load_pref: Some(Box::new(|key| {
                if key == "language" {
                    return Some("de".to_string());
                }
                if key == "theme" {
                    assert_eq!(crate::i18n::current().code(), "de", "the theme folder was read in the chosen language");
                }
                None
            })),
            ..super::Services::default()
        };
        let app = app.with_services(services);
        assert_eq!(app.themes_revision, 1, "the folder is read once during preference restoration");
        assert_eq!(crate::i18n::current().code(), "de");
    }

    #[test]
    fn theme_basemap_for_new_projects_and_maps() {
        use rustgis_engine::map::Basemap;
        let mut app = app_with(&[]);
        for (dark, expected) in [(true, Basemap::Midnight), (false, Basemap::Paper)] {
            app.run("ui.theme", serde_json::json!({"dark": dark})).unwrap();
            app.session.run("map.new", &serde_json::Value::Null).unwrap();
            assert_eq!(app.session.map().basemap, expected, "direct session commands see the theme immediately");
            app.run("project.new", serde_json::Value::Null).unwrap();
            assert_eq!(app.session.map().basemap, expected);
            app.run("map.basemap", serde_json::json!({"name": "blank", "color": "#ffffff"})).unwrap();
            app.run("map.new", serde_json::Value::Null).unwrap();
            assert_eq!(app.session.map().basemap, expected);
            assert!(app.session.map().paper.is_none());
            assert_eq!(app.session.project.maps[0].basemap, Basemap::Blank);
            let saved = serde_json::to_string(&app.session.project).unwrap();
            app.run("ui.theme", serde_json::json!({"dark": !dark})).unwrap();
            app.run("project.openText", serde_json::json!({"text": saved})).unwrap();
            assert_eq!(app.session.map().basemap, expected);
        }
    }

    #[test]
    fn theme_basemap_at_start_uses_the_first_system_theme() {
        use rustgis_engine::map::Basemap;
        let ctx = egui::Context::default();
        let mut app = app_with(&[]);
        app.start(&super::Start { blank: Some(true), ..Default::default() }).unwrap();
        for (system_theme, expected) in
            [(None, Basemap::Paper), (Some(egui::Theme::Dark), Basemap::Midnight), (Some(egui::Theme::Light), Basemap::Midnight)]
        {
            let input = egui::RawInput { system_theme, ..Default::default() };
            let basemap_changed = app.session.map().basemap != expected;
            let revision = app.session.revision;
            let mut output = ctx.run_ui(input, |ui| app.logic(ui.ctx()));
            output.textures_delta.clear();
            assert_eq!(app.session.map().basemap, expected);
            assert_eq!(app.session.revision, revision.wrapping_add(u64::from(basemap_changed)));
        }
    }

    #[test]
    fn first_system_theme_preserves_an_explicit_basemap() {
        let ctx = egui::Context::default();
        let mut app = app_with(&[]);
        app.start(&super::Start { blank: Some(true), ..Default::default() }).unwrap();
        app.session.run("map.basemap", &serde_json::json!({"name": "paper"})).unwrap();
        let input = egui::RawInput { system_theme: Some(egui::Theme::Dark), ..Default::default() };
        ctx.run_ui(input, |ui| app.logic(ui.ctx())).textures_delta.clear();
        assert_eq!(app.session.map().basemap, rustgis_engine::map::Basemap::Paper);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn theme_basemap_for_a_bridge_map_uses_this_frames_system_theme() {
        use rustgis_engine::map::Basemap;
        let mut app = app_with(&[]);
        app.start(&super::Start { blank: Some(true), ..Default::default() }).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let bridge = rustgis_assistant::filebridge::FileBridge::start_in(folder.path().into()).unwrap();
        bridge.set_access(rustgis_assistant::AssistantAccess::Full);
        let (wake, changed) = std::sync::mpsc::channel();
        bridge.set_wake(Box::new(move || {
            let _ = wake.send(());
        }));
        std::fs::write(bridge.command_path(), "map.new {}").unwrap();
        changed.recv_timeout(std::time::Duration::from_secs(5)).expect("the bridge queued map.new");
        app.file_bridge = Some(bridge);
        let ctx = egui::Context::default();
        let input = egui::RawInput { system_theme: Some(egui::Theme::Dark), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| app.logic(ui.ctx()));
        output.textures_delta.clear();
        assert_eq!(app.session.project.maps.len(), 2);
        assert_eq!(app.session.map().basemap, Basemap::Midnight);
    }

    #[test]
    fn the_saved_theme_is_taken_at_start() {
        let mut app = app_with(&[("theme", "Mine"), ("ui_scale", "9")]);
        app.take_saved_look();
        assert_eq!(app.ui.theme_name, "Mine");
        assert!(app.ui.dark, "the theme brings its own brightness");
        assert!(!app.ui.dark_follows_system, "a chosen theme does not follow the system");
        assert_eq!(app.ui.interface_scale, 2.0, "the scale is held at 200 percent");
        assert_eq!(app.current_theme().name, "Mine");
    }

    #[test]
    fn a_platform_that_reports_no_theme_names_the_brightness() {
        crate::i18n::set_current(crate::i18n::Lang::EN);
        let mut app = app_with(&[]);
        app.take_saved_look();
        assert!(app.ui.dark_follows_system, "a fresh app follows the system");
        let (follows, name) = app.theme_shown(false);
        assert!(!follows, "a platform that reports no theme is not followed");
        assert_eq!(name, "Light");
        app.ui.dark = true;
        assert_eq!(app.theme_shown(false).1, "Dark");
        let (follows, name) = app.theme_shown(true);
        assert!(follows, "a reported theme is followed");
        assert_eq!(name, "Follow the System");
    }

    #[test]
    fn a_picked_theme_file_bigger_than_the_limit_is_refused_unread() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("huge.json");
        std::fs::write(&path, "x".repeat(70 * 1024)).expect("the file");
        let mut app = app_with(&[]);
        let why = app.load_theme_file(&path).expect_err("a 70 KB file is refused");
        assert!(why.contains("64 KB"), "{why}");
    }

    #[test]
    fn the_menu_owns_the_interface_scale() {
        let mut app = app_with(&[]);
        app.take_saved_look();
        let log = saved_by(&mut app);
        let ctx = egui::Context::default();
        // A zoom factor lands at the end of the pass that sets it.
        let settle = |ctx: &egui::Context| {
            let mut pass = ctx.run_ui(egui::RawInput::default(), |_| {});
            pass.textures_delta.clear();
        };
        app.logic(&ctx);
        settle(&ctx);
        assert!(!ctx.options(|o| o.zoom_with_keyboard), "the zoom keys are off, so the scale cannot move behind the menu");
        // A scale from the menu is drawn, and the next frame does not undo it.
        app.run("ui.scale", serde_json::json!({ "factor": 1.25 })).expect("the command");
        app.logic(&ctx);
        settle(&ctx);
        app.logic(&ctx);
        settle(&ctx);
        assert_eq!(app.ui.interface_scale, 1.25, "the menu scale is kept, not read back as the old zoom");
        assert!((ctx.zoom_factor() - 1.25).abs() < 0.001, "and the interface is drawn at it");
        assert!(log.lock().expect("the log").iter().any(|(k, v)| k == "ui_scale" && v == "1.25"));
        app.run("ui.scale", serde_json::json!({ "factor": 1.234 })).expect("a fractional scale");
        let kept = log.lock().expect("the log").iter().rev().find(|(k, _)| k == "ui_scale").unwrap().1.clone();
        assert_eq!(kept.parse::<f32>().expect("saved scale"), app.ui.interface_scale, "restart retains full precision");
        let before = app.ui.interface_scale;
        assert!(app.run("ui.scale", serde_json::json!({"factr": 1.5})).is_err());
        assert_eq!(app.ui.interface_scale, before, "an unknown parameter does not reset the scale");
        // Past the limit the command holds the scale.
        app.run("ui.scale", serde_json::json!({ "factor": 3.0 })).expect("the command");
        app.logic(&ctx);
        settle(&ctx);
        app.logic(&ctx);
        settle(&ctx);
        assert_eq!(app.ui.interface_scale, 2.0, "the scale is held at 200 percent");
        assert!((ctx.zoom_factor() - 2.0).abs() < 0.001, "the context is held too");
        // A zoom from anywhere else is put back, so the menu and the drawing never disagree.
        ctx.set_zoom_factor(1.0);
        settle(&ctx);
        app.logic(&ctx);
        settle(&ctx);
        assert_eq!(app.ui.interface_scale, 2.0, "the menu does not follow a zoom it did not make");
        assert!((ctx.zoom_factor() - 2.0).abs() < 0.001, "and the context is put back to the menu's value");
    }

    /// A persisted out-of-range scale reports its adjustment; a clean setting stays quiet.
    #[test]
    fn a_saved_scale_adjustment_is_reported() {
        crate::i18n::set_current(crate::i18n::Lang::EN);
        let mut held = app_with(&[("ui_scale", "9")]);
        held.session.notices.clear();
        held.take_saved_look();
        assert_eq!(held.ui.interface_scale, 2.0);
        assert_eq!(held.session.notices.iter().filter(|n| n.text == "Interface scale held to 200%").count(), 1);
        let mut clean = app_with(&[("ui_scale", "1.25")]);
        clean.session.notices.clear();
        clean.take_saved_look();
        assert_eq!(clean.ui.interface_scale, 1.25);
        assert!(clean.session.notices.is_empty());
        let mut malformed = app_with(&[("ui_scale", "1,25")]);
        malformed.session.notices.clear();
        malformed.take_saved_look();
        assert_eq!(malformed.ui.interface_scale, 1.0);
        assert_eq!(malformed.session.notices.iter().filter(|n| n.text == "Interface scale held to 100%").count(), 1);
    }

    #[test]
    fn a_choice_outlives_a_file_that_stops_loading() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("cobalt.json");
        let mut cobalt = builtin(true);
        cobalt.name = "Cobalt".to_string();
        let good = cobalt.to_json().expect("json");
        std::fs::write(&path, &good).expect("the file");
        let mut app = app_with(&[]);
        app.load_themes_from(Some(dir.path()));
        app.use_theme("Cobalt").expect("the file loads");
        assert_eq!(app.theme_shown(true).1, "Cobalt");
        // A save that does not parse: the folder drops the theme, the choice stays.
        std::fs::write(&path, "{\"schema\": 1, ").expect("the broken file");
        app.load_themes_from(Some(dir.path()));
        assert_eq!(app.ui.theme_name, "Cobalt", "the choice outlives the file");
        assert_eq!(app.current_theme().name, "Dark", "the nearest theme is drawn");
        assert_eq!(app.theme_shown(true).1, "Dark", "and the button names it");
        // The typo is fixed: the choice is drawn again without picking it again.
        std::fs::write(&path, &good).expect("the file");
        app.load_themes_from(Some(dir.path()));
        assert_eq!(app.current_theme().name, "Cobalt", "the choice is restored");
        assert_eq!(app.theme_shown(true).1, "Cobalt");
    }

    #[test]
    fn a_live_edit_that_changes_the_brightness_is_followed() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("cobalt.json");
        let mut cobalt = builtin(true);
        cobalt.name = "Cobalt".to_string();
        std::fs::write(&path, cobalt.to_json().expect("json")).expect("the file");
        let mut app = app_with(&[]);
        let log = saved_by(&mut app);
        app.load_themes_from(Some(dir.path()));
        app.use_theme("Cobalt").expect("the file loads");
        let stamp = app.themes_stamp;
        let revision = app.theme_revision();
        app.load_themes_from(Some(dir.path()));
        assert_eq!(app.themes_stamp, stamp, "metadata remains unchanged");
        assert_ne!(app.theme_revision(), revision, "an explicit reload invalidates a caller's cached appearance");
        // The same file saved as a light theme: the interface takes its brightness with it.
        cobalt.dark = false;
        cobalt.tokens = theme::Tokens::light();
        std::fs::write(&path, cobalt.to_json().expect("json")).expect("the file");
        app.load_themes_from(Some(dir.path()));
        assert!(!app.ui.dark, "the interface takes the brightness of the theme it names");
        assert!(
            log.lock().expect("the log").iter().any(|(key, value)| key == "dark" && value == "false"),
            "restart retains the adopted brightness"
        );
        assert_eq!(app.current_theme().name, "Cobalt", "the named theme is drawn");
        assert_eq!(app.theme_shown(true).1, "Cobalt");
    }

    #[test]
    fn the_fallback_takes_the_brightness_asked_for() {
        let mut app = app_with(&[]);
        // Only a light theme loads and the interface asks for dark: the built-in dark is drawn.
        app.themes = vec![builtin(false)];
        app.ui.dark = true;
        app.ui.theme_name = "Gone".to_string();
        assert!(app.current_theme().dark, "the drawn theme is a dark one, as asked");
    }

    #[test]
    fn the_theme_command_lands_on_the_brightness_it_is_given() {
        let mut app = app_with(&[]);
        app.take_saved_look();
        let log = saved_by(&mut app);
        // A user file reworks Light and reports itself dark: the request, not the name, decides.
        let mut reworked = builtin(false);
        reworked.dark = true;
        app.themes = vec![reworked, builtin(true)];
        app.run("ui.theme", serde_json::json!({ "dark": false })).expect("the command");
        assert!(!app.ui.dark, "the brightness asked for is the one in force");
        assert!(log.lock().expect("the log").iter().any(|(k, v)| k == "dark" && v == "false"));
    }

    #[test]
    fn following_the_system_survives_a_restart() {
        let mut app = app_with(&[("theme", ""), ("dark", "auto")]);
        app.take_saved_look();
        assert!(app.ui.dark_follows_system, "the choice to follow is remembered, not read as a toggle");
        app.ui.dark = true;
        let log = saved_by(&mut app);
        app.run("ui.themeFile", serde_json::json!({})).expect("follow the system");
        assert!(log.lock().expect("the log").iter().any(|(key, value)| key == "dark_fallback" && value == "true"));
        let mut restarted = app_with(&[("theme", ""), ("dark", "auto"), ("dark_fallback", "true")]);
        restarted.take_saved_look();
        assert!(restarted.ui.dark_follows_system);
        assert!(restarted.ui.dark, "no reported system theme retains the saved fallback brightness");
        let mut app = app_with(&[("theme", ""), ("dark", "false")]);
        app.take_saved_look();
        assert!(!app.ui.dark_follows_system, "a saved brightness is a brightness, not a follow");
        assert!(!app.ui.dark);
    }

    #[test]
    fn a_parameter_of_the_wrong_type_is_refused() {
        let mut app = app_with(&[]);
        let log = saved_by(&mut app);
        app.ui.dark = false;
        app.ui.theme_name = "Custom".to_string();
        app.ui.dark_follows_system = true;
        for dark in [serde_json::json!("false"), serde_json::json!(0), serde_json::Value::Null] {
            let why = app.run("ui.theme", serde_json::json!({ "dark": dark })).expect_err("dark must be a boolean");
            assert!(why.contains("ui.theme"), "{why}");
            assert!(!app.ui.dark);
            assert_eq!(app.ui.theme_name, "Custom");
            assert!(app.ui.dark_follows_system);
            assert!(log.lock().expect("the log").is_empty(), "rejection saves no preferences");
        }
        for params in [serde_json::json!({"nmae":"Mine"}), serde_json::json!("Mine"), serde_json::json!({"name":"Mine", "extra":true})] {
            assert!(app.run("ui.themeFile", params).is_err());
            assert_eq!(app.ui.theme_name, "Custom");
            assert!(!app.ui.dark);
            assert!(app.ui.dark_follows_system);
            assert!(log.lock().expect("the log").is_empty(), "malformed parameters save no preferences");
        }
        for params in [serde_json::json!({"drak":false}), serde_json::json!("Dark")] {
            assert!(app.run("ui.theme", params).is_err());
            assert_eq!(app.ui.theme_name, "Custom");
            assert!(!app.ui.dark);
            assert!(log.lock().expect("the log").is_empty());
        }
        app.run("ui.theme", serde_json::json!({})).expect("omitting dark still toggles");
        assert!(app.ui.dark);
        let why = app.run("ui.themeFile", serde_json::json!({ "name": 5 })).expect_err("a name must be a string");
        assert!(why.contains("ui.themeFile"), "{why}");
        let why = app.run("ui.scale", serde_json::json!({ "factor": "big" })).expect_err("a factor must be a number");
        assert!(why.contains("ui.scale"), "{why}");
        app.run("ui.scale", serde_json::json!({ "factor": 1.25 })).expect("a number is accepted");
        assert_eq!(app.ui.interface_scale, 1.25);
    }

    #[test]
    fn a_theme_saved_as_the_other_brightness_takes_the_interface_with_it() {
        let mut app = app_with(&[]);
        let mut file = builtin(true);
        file.name = "Mine".to_string();
        app.themes = vec![file];
        app.ui.theme_name = "Mine".to_string();
        app.ui.dark = true;
        // The file is saved as a light theme while the app shows the dark one.
        let mut file = builtin(true);
        file.name = "Mine".to_string();
        file.dark = false;
        app.themes = vec![file];
        app.sync_named_brightness();
        assert!(!app.ui.dark, "the interface takes the brightness of the theme it names");
    }

    #[test]
    fn a_saved_theme_that_is_gone_leaves_the_saved_brightness() {
        let mut app = app_with(&[("theme", "Deleted"), ("dark", "true")]);
        app.take_saved_look();
        assert_eq!(app.ui.theme_name, "Deleted", "the choice waits for a file of that name");
        assert!(app.ui.dark, "Dark Mode was on when it was last closed");
        assert!(!app.ui.dark_follows_system);
        assert_eq!(app.theme_shown(true).1, "Dark", "the button names the theme drawn");
        assert_eq!(app.ui.interface_scale, 1.0, "no scale saved is the normal one");
        // The file appears later: the saved choice is drawn without picking it again.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let mut saved = builtin(false);
        saved.name = "Deleted".to_string();
        std::fs::write(dir.path().join("deleted.json"), saved.to_json().expect("json")).expect("the file");
        app.load_themes_from(Some(dir.path()));
        assert_eq!(app.current_theme().name, "Deleted", "the saved choice is restored");
    }

    #[test]
    fn the_theme_command_names_the_theme_it_draws() {
        let mut app = app_with(&[]);
        app.take_saved_look();
        // The built-in Dark replaced by a light-flagged file, and a dark user theme beside it.
        let mut dark_named_light = builtin(false);
        dark_named_light.name = "Dark".to_string();
        let mut cobalt = builtin(true);
        cobalt.name = "Cobalt".to_string();
        app.themes = vec![builtin(false), dark_named_light, cobalt];
        app.run("ui.theme", serde_json::json!({ "dark": true })).expect("the command");
        assert_eq!(app.ui.theme_name, "Cobalt", "the name follows the theme drawn");
        assert_eq!(app.current_theme().name, "Cobalt");
        assert_eq!(app.theme_shown(true).1, "Cobalt");
    }

    #[test]
    fn a_refused_theme_file_is_said_once() {
        crate::i18n::set_current(crate::i18n::Lang::EN);
        let dir = tempfile::tempdir().expect("a temporary folder");
        std::fs::write(dir.path().join("half.json"), "{\"schema\": 1}").expect("the file");
        let mut app = app_with(&[]);
        let said = |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text.contains("refused")).count();
        let before = said(&app);
        app.load_themes_from(Some(dir.path()));
        assert_eq!(said(&app) - before, 1, "the refusal is said");
        app.load_themes_from(Some(dir.path()));
        assert_eq!(said(&app) - before, 1, "the same refusal is not repeated");
    }

    #[test]
    fn a_held_size_is_said_once() {
        crate::i18n::set_current(crate::i18n::Lang::EN);
        let dir = tempfile::tempdir().expect("a temporary folder");
        let text = r#"{"schema": 1, "name": "Mine", "extends": "Light", "metrics": {"body": 1e9}}"#;
        std::fs::write(dir.path().join("mine.json"), text).expect("the file");
        std::fs::write(dir.path().join("other.json"), text.replace("Mine", "Other")).expect("another file");
        let mut app = app_with(&[]);
        let said = |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text.contains("theme adjustment notice")).count();
        let before = said(&app);
        app.load_themes_from(Some(dir.path()));
        assert_eq!(said(&app) - before, 1, "the adjustments are reported together");
        assert!(app.session.notices.iter().any(|n| n.text.starts_with("2 theme adjustment notice")));
        app.load_themes_from(Some(dir.path()));
        assert_eq!(said(&app) - before, 1, "and not again on the next watch tick");
        let notes = app.themes.iter().find(|t| t.name == "Mine").expect("the lossy theme loaded").notes.clone();
        for expected in [2, 3] {
            app.announce_theme_notes(&notes);
            assert_eq!(said(&app) - before, expected, "an explicit read reports even previously held adjustments");
        }
        app.announce_theme_notes(&[]);
        app.load_themes_from(Some(dir.path()));
        assert_eq!(said(&app) - before, 3, "a clean read and unchanged folder refresh remain quiet");
    }

    fn builtin(dark: bool) -> theme::Theme {
        theme::Theme::builtin().into_iter().find(|t| t.dark == dark).expect("a built-in theme ships")
    }

    fn saved_by(app: &mut RustGisApp) -> std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>> {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = log.clone();
        app.services.save_pref =
            Some(Box::new(move |key: &str, value: &str| sink.lock().expect("the log").push((key.to_string(), value.to_string()))));
        log
    }

    /// Recent Projects is kept with the preferences, except in an embedded app, which writes no
    /// preference of the host's.
    #[test]
    fn recent_projects_are_saved_except_when_embedded() {
        let mut app = RustGisApp::with_sample();
        let log = saved_by(&mut app);
        app.ui.recent_projects = vec!["a.rgis".into(), "b.rgis".into()];
        app.save_recent_projects();
        let recent = |log: &std::sync::Mutex<Vec<(String, String)>>| {
            log.lock().expect("the log").iter().filter(|(k, _)| k == crate::backstage::RECENT_PREF).count()
        };
        assert_eq!(recent(&log), 1);
        app.embedded = true;
        app.save_recent_projects();
        assert_eq!(recent(&log), 1, "an embedded app saved Recent Projects");
    }

    #[test]
    fn choosing_a_theme_saves_the_choice() {
        let mut app = app_with(&[]);
        let log = saved_by(&mut app);
        app.use_theme("Mine").expect("the theme is in the list");
        assert_eq!(app.ui.theme_name, "Mine");
        assert!(app.ui.dark, "the theme brings its own brightness");
        assert!(!app.ui.dark_follows_system);
        let written = log.lock().expect("the log").clone();
        assert!(written.contains(&("theme".to_string(), "Mine".to_string())), "{written:?}");
        assert!(written.contains(&("dark".to_string(), "true".to_string())), "{written:?}");
        assert!(app.use_theme("Gone").is_err(), "a name the list does not hold");
    }

    #[test]
    fn ui_add_url_with_public_document_origin_blocks_private_targets_and_marks_public_reach() {
        use rustgis_engine::render::rustgis_tiles::{address, cache};
        use serde_json::json;
        let _turn = crate::fetching::turn();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<(String, address::Reach)>>> = std::sync::Arc::default();
        let log = seen.clone();
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            let clean = cache::split_download_limit(&url).0.split("#rustgis-range=").next().unwrap_or(&url).to_string();
            log.lock().unwrap().push((clean.clone(), ceiling));
            let origin = address::Origin::named(&clean);
            done(Ok(cache::Fetched {
                validators: Default::default(),
                bytes: br#"{"type":"FeatureCollection","features":[]}"#.to_vec(),
                origin,
            }));
        });
        cache::set_header(|_url, _ceiling, done| done(Ok(cache::Head::default())));

        let mut app = RustGisApp::with_sample();
        for bad in [
            "http://127.0.0.1:8080/a.geojson",
            "http://localhost:8080/a.geojson",
            "http://169.254.169.254/latest/meta-data",
            "http://172.16.0.1/a.geojson",
        ] {
            let r = app.run("ui.addUrl", json!({"url": bad, "from": "https://example.com/stac/item.json"}));
            assert!(r.is_err(), "{bad} should be refused when supplied by a public document");
        }
        assert!(seen.lock().unwrap().is_empty());

        app.run("ui.addUrl", json!({"url": "https://example.com/a.geojson", "from": "https://example.com/stac/item.json"}))
            .expect("public HTTPS asset is accepted");
        assert_eq!(seen.lock().unwrap().pop(), Some(("https://example.com/a.geojson".into(), address::Reach::Public)));

        app.run("ui.addUrl", json!({"url": "https://example.com/scene.tif", "from": "https://example.com/stac/item.json"}))
            .expect("public HTTPS COG probe is accepted");
        assert_eq!(cache::ceiling_for("https://example.com/scene.tif"), address::Reach::Public);
        assert!(seen.lock().unwrap().iter().all(|(u, r)| u == "https://example.com/scene.tif" && *r == address::Reach::Public));
        drop(_turn);
        assert_eq!(cache::ceiling_for("https://example.com/scene.tif"), address::Reach::Local);
    }

    #[test]
    fn embedded_app_contains_project_imports_to_peer_policy() {
        use serde_json::json;
        let mut app = RustGisApp::with_sample();
        let saved = saved_by(&mut app);
        app.embedded = true;
        app.ui.web_file = Some("before.rgis".into());
        assert!(app.run("ui.openUrl", json!({"url": "https://example.com/map.rgis"})).is_err());
        assert!(app.open_project_bytes(Some("map.geolibre.json"), b"{}").is_err());
        assert!(app.open_project_bytes(Some("map.rgispkg"), b"PK\x03\x04").is_err());
        // Picked and dropped files take the same gate.
        let before = app.session.notices.len();
        app.ui.pending_open = Some("project.importGeolibre");
        assert!(app.open_picked("map.rgispkg", b"PK\x03\x04").is_err());
        assert!(app.ui.pending_open.is_none());
        assert_eq!(app.session.notices.len(), before + 1);
        assert!(app.open_picked("map.geolibre.json", b"{}").is_err());
        // A GeoLibre or QGIS import picked under another name is refused by its command.
        for cmd in ["project.importGeolibre", "project.importQgis"] {
            let maps = app.session.project.maps.len();
            app.ui.pending_open = Some(cmd);
            assert!(app.open_picked("map.json", b"{}").is_err(), "{cmd}");
            assert!(app.ui.pending_open.is_none(), "{cmd}");
            assert_eq!(app.session.project.maps.len(), maps, "{cmd}");
        }
        // QGIS projects too: an embedding page can't import one through a pick or a drop.
        let qgs = br#"<qgis projectname="Embedded QGIS"><projectlayers/></qgis>"#;
        let maps = app.session.project.maps.len();
        for name in ["map.qgs", "MAP.QGZ"] {
            assert!(app.open_project_bytes(Some(name), qgs).is_err(), "{name}");
            assert!(app.open_picked(name, qgs).is_err(), "{name}");
        }
        assert_eq!(app.session.project.maps.len(), maps, "no QGIS project was imported");
        app.run("ui.theme", json!({"dark": true})).expect("in-memory theme toggle");
        assert!(app.ui.dark);
        assert!(saved.lock().expect("the log").is_empty(), "embedded UI commands must not persist preferences");

        let mut donor = RustGisApp::with_sample();
        donor.run("project.rename", json!({"name": "FromEmbedder"})).expect("rename donor");
        let (text, _) = donor.session.peer_text(rustgis_engine::Peer::Embedder).expect("peer project text");
        app.open_project_bytes(Some("peer.rgis"), text.as_bytes()).expect("peer JSON opens via open_peer_text");
        assert_eq!(app.session.project.name, "FromEmbedder");
        assert_eq!(app.ui.web_file, None, "open_peer_text clears web_file rather than running User project.openText");

        // A picked peer project opens the same way, not through User project.openText.
        donor.run("project.rename", json!({"name": "PickedFromEmbedder"})).expect("rename donor");
        let (text, _) = donor.session.peer_text(rustgis_engine::Peer::Embedder).expect("peer project text");
        app.open_picked("picked.rgis", text.as_bytes()).expect("a picked peer project opens via open_peer_text");
        assert_eq!(app.session.project.name, "PickedFromEmbedder");
        assert_eq!(app.ui.web_file, None, "a picked project also goes through open_peer_text");
    }
}

#[cfg(test)]
mod touch_tests {
    use super::RustGisApp;
    use serde_json::Value;

    /// A stand-in for a phone's touch interface.
    fn touch(_: &mut RustGisApp, _: &mut egui::Ui) {}

    /// After Use the Desktop Interface (the chrome cleared), `ui.touchInterface` brings back the
    /// one the shell kept; a computer, which has none, is told so.
    #[test]
    fn the_desktop_interface_goes_back_to_the_touch_one() {
        let mut app = RustGisApp::with_sample();
        // A computer has no touch interface to go back to.
        assert!(app.run("ui.touchInterface", Value::Null).is_err());
        assert!(app.chrome.is_none());
        // A phone: its shell sets both, and the More sheet's row clears the chrome.
        app.touch = Some(touch);
        app.chrome = app.touch;
        app.chrome = None;
        app.run("ui.touchInterface", Value::Null).unwrap();
        assert!(app.chrome.is_some_and(|c| std::ptr::fn_addr_eq(c, touch as super::Chrome)));
        // Already on it: nothing changes.
        app.run("ui.touchInterface", Value::Null).unwrap();
        assert!(app.chrome.is_some());
    }
}

#[cfg(test)]
mod datum_grid_setting_tests {
    use super::RustGisApp;
    use rustgis_engine::{Project, Session};
    use serde_json::json;

    /// Sharp tiles on HiDPI displays (#2390) are on by default, kept as a choice, read at start
    /// and turned off by it; a value that isn't true or false is refused.
    #[test]
    fn sharp_tiles_are_a_kept_choice_on_by_default() {
        let saved = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = saved.clone();
        let services = crate::Services {
            load_pref: Some(Box::new(|k| (k == "sharp_tiles").then(|| "off".to_string()))),
            save_pref: Some(Box::new(move |k, v| log.lock().unwrap().push((k.to_string(), v.to_string())))),
            ..crate::Services::default()
        };
        let mut app = RustGisApp::new(Session::new(Project::default())).with_services(services);
        // The setting itself is shared by the tests running beside this one: only the choice is
        // looked at, and it is left on.
        assert!(!app.ui.sharp_tiles, "read at start");
        assert_eq!(app.run("ui.sharpTiles", json!({"on": true})).unwrap(), json!({"on": true}));
        assert_eq!(saved.lock().unwrap().last().cloned(), Some(("sharp_tiles".to_string(), "on".to_string())));
        for junk in [json!({"on": "false"}), json!({"on": 0})] {
            assert!(app.run("ui.sharpTiles", junk).is_err());
            assert!(app.ui.sharp_tiles);
        }
        // Without a choice kept: on.
        assert!(RustGisApp::new(Session::new(Project::default())).ui.sharp_tiles);
    }

    /// Downloading datum grids is off unless turned on (it reaches a server), and the choice is
    /// kept as a preference. Turned on only by `rustgis-engine`'s own test, which reaches no
    /// network: here, where other tests run beside it, it stays off.
    #[test]
    fn downloading_datum_grids_is_a_kept_choice_off_by_default() {
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let saved = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = saved.clone();
        app.services.save_pref = Some(Box::new(move |k, v| log.lock().unwrap().push((k.to_string(), v.to_string()))));
        assert!(!app.ui.download_grids);
        assert!(!rustgis_engine::grids::enabled());
        assert_eq!(app.run("ui.datumGrids", json!({"on": false})).unwrap(), json!({"on": false}));
        assert_eq!(saved.lock().unwrap().last().cloned(), Some(("download_datum_grids".to_string(), "off".to_string())));
        // A value that isn't true or false is refused and changes nothing.
        for junk in [json!({"on": "true"}), json!({"on": 1}), json!({"on": [true]})] {
            assert!(app.run("ui.datumGrids", junk).is_err());
            assert!(!app.ui.download_grids && !rustgis_engine::grids::enabled());
        }
        assert_eq!(saved.lock().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod desktop_path_picker_tests {
    use super::*;

    fn app_with_path_picker() -> (RustGisApp, PathInbox, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        let mut app = RustGisApp::with_sample();
        app.services.path_picker = true;
        app.services.open_async = Some(Box::new(move |purpose| log.lock().unwrap().push(purpose.to_string())));
        let inbox: PathInbox = Default::default();
        app.services.path_inbox = Some(inbox.clone());
        (app, inbox, asked)
    }

    fn add_test_rasters(app: &mut RustGisApp) -> (u32, u32) {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let mut add = |name: &str| {
            let raster = Raster::new(name, 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            app.session.map_mut().add_raster(name, rustgis_engine::map::RasterLayer::from_path(raster, "x.tif"))
        };
        (add("scan A"), add("scan B"))
    }

    #[test]
    fn the_desktop_shell_installs_an_async_path_picker_and_keeps_opening_by_path() {
        let mut app = RustGisApp::with_sample();
        app.enable_desktop_file_pickers(&egui::Context::default());
        assert!(app.services.path_picker);
        assert!(app.services.path_inbox.is_some());
        assert!(app.services.open_async.is_some());
        assert!(app.opens_files(), "the desktop still opens local files by path");
    }

    #[test]
    fn an_opened_project_path_opens_without_the_byte_inbox() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("from-picker.rgis");
        let mut project = Project::default();
        project.name = "From Picker".into();
        let (text, _) = project.saved_text(None).unwrap();
        std::fs::write(&path, text).unwrap();
        let (mut app, inbox, asked) = app_with_path_picker();
        app.run("ui.open", Value::Null).unwrap();
        assert_eq!(*asked.lock().unwrap(), ["project"]);
        assert_eq!(app.session.project.name, "World Atlas", "nothing opens until the picker answers");
        inbox.lock().unwrap().push(PickedPaths::new("project", vec![path.clone()]));
        app.take_picked_paths(&egui::Context::default());
        assert_eq!(app.session.project.name, "from-picker");
        assert_eq!(app.session.path.as_ref().and_then(|p| p.file_name()), path.file_name());
    }

    #[test]
    fn a_cancelled_path_picker_clears_its_waiting_state() {
        let (mut app, inbox, asked) = app_with_path_picker();
        let ctx = egui::Context::default();
        app.run("ui.addDelimited", Value::Null).unwrap();
        assert!(app.ui.pending_csv.is_some());
        let kept = PickKept::of(&app.ui);
        inbox.lock().unwrap().push(PickedPaths { purpose: "text".into(), paths: Vec::new(), kept });
        app.take_picked_paths(&ctx);
        assert!(app.ui.pending_csv.is_none());
        app.run("ui.addDxf", Value::Null).unwrap();
        assert_eq!(app.ui.pending_dxf.len(), 1);
        let purpose = asked.lock().unwrap().last().cloned().unwrap();
        let kept = PickKept::of(&app.ui);
        inbox.lock().unwrap().push(PickedPaths { purpose, paths: Vec::new(), kept });
        app.take_picked_paths(&ctx);
        assert!(app.ui.pending_dxf.is_empty());
    }

    #[test]
    fn data_paths_open_through_add_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.csv");
        let points = "name,lon,lat\nA,1,2\n";
        std::fs::write(&path, points).unwrap();
        let (mut app, inbox, asked) = app_with_path_picker();
        app.run("ui.addData", Value::Null).unwrap();
        assert_eq!(*asked.lock().unwrap(), ["data"]);
        inbox.lock().unwrap().push(PickedPaths::new("data", vec![path]));
        app.take_picked_paths(&egui::Context::default());
        assert!(app.session.map().layers.iter().any(|layer| layer.name == "points"), "{:?}", app.session.notices);
    }

    #[test]
    fn the_desktop_video_picker_stays_a_path_picker() {
        let (mut app, _inbox, asked) = app_with_path_picker();
        app.run("ui.presentationVideo", Value::Null).unwrap();
        assert_eq!(*asked.lock().unwrap(), ["video"]);
        assert_ne!(app.ui.right, Some(RightPane::Presentation));
    }

    #[test]
    fn overlapping_browse_requests_keep_their_own_parameter() {
        let (mut app, inbox, _asked) = app_with_path_picker();
        app.gp.tool = Some("buffer");
        app.ui.pending_tool_file = Some(("buffer", "first"));
        let first = PickKept::of(&app.ui);
        app.ui.pending_tool_file = Some(("buffer", "second"));
        let second = PickKept::of(&app.ui);
        inbox.lock().unwrap().push(PickedPaths { purpose: "toolfile:".into(), paths: vec!["first.nc".into()], kept: first });
        inbox.lock().unwrap().push(PickedPaths { purpose: "toolfile:".into(), paths: vec!["second.nc".into()], kept: second });
        app.take_picked_paths(&egui::Context::default());
        assert_eq!(app.gp.values.get("first").map(String::as_str), Some("first.nc"));
        assert_eq!(app.gp.values.get("second").map(String::as_str), Some("second.nc"));
    }

    #[test]
    fn overlapping_open_items_keep_their_own_command() {
        let mut app = RustGisApp::with_sample();
        app.ui.pending_open = Some("style.add");
        let first = PickKept::of(&app.ui);
        app.ui.pending_open = Some("ramp.add");
        let second = PickKept::of(&app.ui);
        first.restore_for("item", &mut app.ui);
        assert_eq!(app.ui.pending_open, Some("style.add"));
        second.restore_for("item", &mut app.ui);
        assert_eq!(app.ui.pending_open, Some("ramp.add"));
    }

    #[test]
    fn a_replaced_project_clears_a_stale_model_question_before_a_project_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replacement.rgis");
        let mut project = Project::default();
        project.name = "Replacement".into();
        let (text, _) = project.saved_text(None).unwrap();
        std::fs::write(&path, text).unwrap();
        let (mut app, inbox, _asked) = app_with_path_picker();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.graph.nodes.push(Default::default());
        modeldesigner::import_path(&mut app, "/first.model.json");
        assert!(app.mb.asking());
        // Another route replaces the project while the canvas still asks about the old one.
        app.run("project.new", Value::Null).unwrap();
        inbox.lock().unwrap().push(PickedPaths::new("project", vec![path]));
        app.take_picked_paths(&egui::Context::default());
        assert_eq!(app.session.project.name, "replacement");
        assert!(!app.mb.asking(), "the old project's model question is gone");
    }

    #[test]
    fn a_save_path_runs_its_own_continuation_and_cancel_runs_none() {
        let (mut app, inbox, asked) = app_with_path_picker();
        let ctx = egui::Context::default();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        app.ask_save("out.csv", &["csv"], "CSV", move |_app, picked| {
            log.lock().unwrap().push(picked);
            Ok(Value::Null)
        })
        .unwrap();
        let purpose = asked.lock().unwrap().last().cloned().unwrap();
        assert!(purpose.starts_with("save:"));
        assert!(seen.lock().unwrap().is_empty(), "no continuation runs until the picker answers");
        // Two save pickers can be open together and each answer reaches its own continuation.
        let seen_second = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log_second = seen_second.clone();
        app.ask_save("other.csv", &["csv"], "CSV", move |_app, picked| {
            log_second.lock().unwrap().push(picked);
            Ok(Value::Null)
        })
        .unwrap();
        let purpose_second = asked.lock().unwrap().last().cloned().unwrap();
        inbox.lock().unwrap().push(PickedPaths::new(purpose_second, vec!["/tmp/other.csv".into()]));
        inbox.lock().unwrap().push(PickedPaths::new(purpose, Vec::new()));
        app.take_picked_paths(&ctx);
        assert_eq!(*seen.lock().unwrap(), [None], "cancelling one save leaves it unrun");
        assert_eq!(*seen_second.lock().unwrap(), [Some("/tmp/other.csv".to_string())]);
    }

    #[test]
    fn an_orbit_picker_keeps_its_dialog_open_on_cancel_and_closes_on_a_path() {
        let (mut app, inbox, asked) = app_with_path_picker();
        let ctx = egui::Context::default();
        app.run("ui.dialog", json!({"name": "exportOrbit"})).unwrap();
        app.run("ui.exportOrbit", json!({"frames": 3, "turn": 90, "width": 96, "height": 64})).unwrap();
        assert!(app.dialogs.orbit_picking, "the dialog's button waits for the picker");
        let purpose = asked.lock().unwrap().last().cloned().unwrap();
        inbox.lock().unwrap().push(PickedPaths::new(purpose, Vec::new()));
        app.take_picked_paths(&ctx);
        assert!(!app.dialogs.orbit_picking);
        assert_eq!(app.dialogs.open, Some("exportOrbit"), "cancelling leaves the dialog open");
    }

    #[test]
    fn a_folder_path_and_a_plain_open_path_run_their_continuations() {
        let (mut app, inbox, asked) = app_with_path_picker();
        let ctx = egui::Context::default();
        app.ask_folder(Some("Pick a folder"), |app, picked| {
            if let Some(path) = picked {
                app.gp.values.insert("folder", path);
            }
            Ok(Value::Null)
        })
        .unwrap();
        let folder_purpose = asked.lock().unwrap().last().cloned().unwrap();
        assert!(folder_purpose.starts_with("folder:"));
        app.ask_open_file(Some("Pick a file"), &["txt"], Some("Text"), |app, picked| {
            if let Some(path) = picked {
                app.gp.values.insert("file", path);
            }
            Ok(Value::Null)
        })
        .unwrap();
        let file_purpose = asked.lock().unwrap().last().cloned().unwrap();
        assert!(file_purpose.starts_with("openfile:"));
        inbox.lock().unwrap().push(PickedPaths::new(folder_purpose, vec!["/tmp/folder".into()]));
        inbox.lock().unwrap().push(PickedPaths::new(file_purpose, vec!["/tmp/file.txt".into()]));
        app.take_picked_paths(&ctx);
        assert_eq!(app.gp.values.get("folder").map(String::as_str), Some("/tmp/folder"));
        assert_eq!(app.gp.values.get("file").map(String::as_str), Some("/tmp/file.txt"));
    }

    #[test]
    fn a_project_path_waits_while_a_model_import_asks() {
        let (mut app, inbox, _asked) = app_with_path_picker();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.graph.nodes.push(Default::default());
        modeldesigner::import_path(&mut app, "/first.model.json");
        assert!(app.mb.asking());
        let before = app.session.project.name.clone();
        inbox.lock().unwrap().push(PickedPaths::new("project", vec!["/missing.rgis".into()]));
        app.take_picked_paths(&egui::Context::default());
        assert_eq!(app.session.project.name, before, "the project path waits for the model question");
        assert!(app.session.notices.iter().any(|notice| notice.text.contains("Another file wasn't opened")), "{:?}", app.session.notices);
    }

    #[test]
    fn a_project_path_waits_while_georeference_asks() {
        let (mut app, inbox, _asked) = app_with_path_picker();
        let (a, b) = add_test_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        analysispane::type_georef_point_for_test(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        assert!(app.workflow.georef_asking());
        let path = std::path::PathBuf::from("/missing-georef-project.rgis");
        inbox.lock().unwrap().push(PickedPaths::new("project", vec![path.clone()]));
        app.take_picked_paths(&egui::Context::default());
        assert_eq!(app.session.project.name, "World Atlas", "the project path waits for the Georeference question");
        assert!(app.workflow.georef_asking(), "the question stays up");
        assert!(
            app.session.notices.iter().any(|notice| notice.text.contains("answered about the control points")),
            "{:?}",
            app.session.notices
        );
        assert!(!app.session.notices.iter().any(|notice| notice.error && notice.text.contains("missing-georef-project")));

        // One answer of the picker may hold several files: each is counted.
        let pictures = vec!["a.png".into(), "b.png".into(), "c.png".into()];
        inbox.lock().unwrap().push(PickedPaths::new("assistantPicture", pictures));
        app.take_picked_paths(&egui::Context::default());
        assert!(
            app.session
                .notices
                .iter()
                .any(|n| { n.text == "3 other files weren't opened: open them again once you've answered about the control points." }),
            "{:?}",
            app.session.notices
        );

        // Returning to the owner is the same as cancelling the question; the same path is then taken.
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        assert!(!app.workflow.georef_asking());
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        assert!(app.workflow.georef_asking(), "the typed point was kept");
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        inbox.lock().unwrap().push(PickedPaths::new("project", vec![path.clone()]));
        app.take_picked_paths(&egui::Context::default());
        assert!(app.session.notices.iter().any(|notice| notice.error && notice.text.contains("missing-georef-project")));

        // A question for a raster removed meanwhile does not hold a path.
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        app.session.map_mut().remove_layers(&[b]);
        let gone_path = std::path::PathBuf::from("/missing-gone-georef-project.rgis");
        inbox.lock().unwrap().push(PickedPaths::new("project", vec![gone_path]));
        app.take_picked_paths(&egui::Context::default());
        assert!(!app.workflow.georef_asking());
        assert!(app.session.notices.iter().any(|notice| notice.error && notice.text.contains("missing-gone-georef-project")));
        let (_, c) = add_test_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": c})).unwrap();
        assert!(app.workflow.georef_asking(), "the typed point was kept when the stale question was dropped");
    }

    #[test]
    fn a_thumbnail_picker_clears_other_picture_requests() {
        let (mut app, _inbox, asked) = app_with_path_picker();
        app.ui.pending_layout_picture = true;
        app.ui.pending_layout_picture_for = Some((app.session.opened, 7));
        app.ui.pending_picture = Some(Vec::new());
        app.run("ui.importThumbnail", json!({"map": true})).unwrap();
        assert_eq!(asked.lock().unwrap().last().map(String::as_str), Some("picture"));
        assert!(!app.ui.pending_layout_picture);
        assert!(app.ui.pending_layout_picture_for.is_none());
        assert!(app.ui.pending_picture.is_none());
        assert_eq!(app.ui.pending_open, Some("map.thumbnail"));
    }

    #[test]
    fn a_byte_picture_for_a_layout_that_left_is_rejected() {
        let mut app = RustGisApp::with_sample();
        app.ui.pending_layout_picture = true;
        app.ui.pending_layout_picture_for = Some((app.session.opened, 999_999));
        app.open_bytes_with("missing.png", b"not a picture", None).unwrap();
        assert!(app.ui.pending_layout_picture_for.is_none());
        assert!(
            app.session.notices.iter().any(|notice| notice.text.contains("layout the picture was for is no longer open")),
            "{:?}",
            app.session.notices
        );
    }

    #[test]
    fn a_layout_picture_for_a_layout_that_left_is_rejected() {
        let (mut app, inbox, _asked) = app_with_path_picker();
        app.ui.pending_layout_picture = true;
        app.ui.pending_layout_picture_for = Some((app.session.opened, 999_999));
        let kept = PickKept::of(&app.ui);
        inbox.lock().unwrap().push(PickedPaths { purpose: "picture".into(), paths: vec!["missing.png".into()], kept });
        app.take_picked_paths(&egui::Context::default());
        assert!(app.ui.pending_layout_picture_for.is_none());
        assert_eq!(app.layout.selected, None);
        assert!(
            app.session.notices.iter().any(|notice| notice.text.contains("layout the picture was for is no longer open")),
            "{:?}",
            app.session.notices
        );
    }

    #[test]
    fn a_direct_save_as_cancel_keeps_another_waiting_prompt() {
        let (mut app, inbox, asked) = app_with_path_picker();
        app.save_prompt.after_save = Some(saveprompt::Discard::Quit);
        app.run("ui.saveAs", Value::Null).unwrap();
        let purpose = asked.lock().unwrap().last().cloned().unwrap();
        inbox.lock().unwrap().push(PickedPaths::new(purpose, Vec::new()));
        app.take_picked_paths(&egui::Context::default());
        assert_eq!(app.save_prompt.after_save, Some(saveprompt::Discard::Quit), "another request's waiting action is kept");
        assert!(!app.quit_requested);
    }

    #[test]
    fn a_layout_export_answer_after_a_project_replacement_is_dropped() {
        let (mut app, inbox, asked) = app_with_path_picker();
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        app.run("ui.exportLayout", json!({"format": "png", "dpi": 96})).unwrap();
        let purpose = asked.lock().unwrap().last().cloned().unwrap();
        assert!(purpose.starts_with("save:"));
        app.run("project.new", Value::Null).unwrap();
        inbox.lock().unwrap().push(PickedPaths::new(purpose, vec!["/tmp/stale-layout.png".into()]));
        app.take_picked_paths(&egui::Context::default());
        assert!(app.export_job.is_none(), "a replaced project's layout is not exported");
        assert!(
            app.session
                .notices
                .iter()
                .any(|notice| notice.text.contains("Not used: the project or layout changed while the picker was open")),
            "{:?}",
            app.session.notices
        );
    }

    #[test]
    fn a_stale_orbit_answer_does_not_clear_a_newer_picker() {
        let (mut app, inbox, asked) = app_with_path_picker();
        let ctx = egui::Context::default();
        app.run("ui.dialog", json!({"name": "exportOrbit"})).unwrap();
        app.run("ui.exportOrbit", json!({"frames": 3, "turn": 90, "width": 96, "height": 64})).unwrap();
        let old = asked.lock().unwrap().last().cloned().unwrap();
        // The dialog is reopened and a second picker starts before the first answers.
        app.run("ui.dialog", json!({"name": "exportOrbit"})).unwrap();
        assert!(!app.dialogs.orbit_picking);
        app.run("ui.exportOrbit", json!({"frames": 3, "turn": 90, "width": 96, "height": 64})).unwrap();
        let new = asked.lock().unwrap().last().cloned().unwrap();
        assert!(app.dialogs.orbit_picking);
        inbox.lock().unwrap().push(PickedPaths::new(old, vec!["/tmp/old.gif".into()]));
        app.take_picked_paths(&ctx);
        assert!(app.dialogs.orbit_picking, "the newer picker still owns the disabled button");
        assert_eq!(app.dialogs.open, Some("exportOrbit"));
        assert!(
            app.session.notices.iter().any(|notice| notice.text.contains("Not used: the project, map or Export Orbit dialog")),
            "{:?}",
            app.session.notices
        );
        inbox.lock().unwrap().push(PickedPaths::new(new, Vec::new()));
        app.take_picked_paths(&ctx);
        assert!(!app.dialogs.orbit_picking);
    }

    #[test]
    fn an_export_dialog_stays_open_while_its_picker_is_pending() {
        let (mut app, inbox, asked) = app_with_path_picker();
        app.session.active_layer = app.session.map().layers.first().map(|l| l.id);
        app.run("ui.dialog", json!({"name": "exportLayer"})).unwrap();
        app.dialogs.mode = "geojson";
        app.run("ui.exportLayer", json!({"format": "geojson"})).unwrap();
        assert!(app.dialogs.export_picking);
        assert_eq!(app.dialogs.open, Some("exportLayer"));
        assert!(
            app.run("ui.exportLayer", json!({"format": "geojson"})).unwrap_err().contains("already open"),
            "a second Export click waits for the picker"
        );
        let purpose = asked.lock().unwrap().last().cloned().unwrap();
        inbox.lock().unwrap().push(PickedPaths::new(purpose, Vec::new()));
        app.take_picked_paths(&egui::Context::default());
        assert!(!app.dialogs.export_picking);
        assert_eq!(app.dialogs.open, Some("exportLayer"), "cancelling keeps the settings");
    }

    #[test]
    fn an_export_target_must_still_be_the_same_layer_in_the_same_map() {
        let (mut app, _inbox, _asked) = app_with_path_picker();
        let layer = app.session.map().layers[0].id;
        let instance = app.session.map().layer(layer).unwrap().instance_id();
        let opened = app.session.opened;
        let owner = dialogs::MapOwner::of(&app.session);
        assert!(export_target_alive(&app, false, layer, Some(instance), opened, &owner));
        app.run("map.new", json!({"name": "Other"})).unwrap();
        assert!(!export_target_alive(&app, false, layer, Some(instance), opened, &owner));
    }
}

#[cfg(test)]
mod surface_recording_tests {
    use super::*;
    #[test]
    fn new_layer_recording_accepts_the_engines_true_values() {
        for value in [json!(1), json!("true"), json!(true)] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.run("layer.template", json!({"template":"points","name":"Existing"})).unwrap();
            let existing = app.session.active_layer.unwrap();
            app.ws.recording = Some(Vec::new());
            app.run("edit.addPoint", json!({"x":1,"y":2,"newLayer":value})).unwrap();
            let step = app.ws.recording.as_ref().unwrap().last().unwrap();
            assert!(step.params.get("layer").is_none(), "{:?}", step.params);
            let params = step.params.clone();
            app.session.active_layer = Some(existing);
            app.run("edit.addPoint", params).unwrap();
            assert!(app.session.map().layer(existing).unwrap().dataset.features.is_empty());
        }
    }
}
